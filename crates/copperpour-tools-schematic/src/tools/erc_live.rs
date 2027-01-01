//! `live_schematic` of `run_erc`: KiCad 11's own ERC on the schematic it has
//! open, unsaved changes included (#1883).
//!
//! Nothing is saved. KiCad replaces the ERC markers in the editor with the
//! ones it finds, as a run from its ERC dialog does.

use super::cli::{self, ErcCoordinateStatus, ErcCoordinates, ErcReport, ErcViolation};
use super::cli::{ReportItem, ReportPos};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{
    ToolContext, board_source, handler_error_result, ipc_recovery, with_ipc_classified,
};
use copperpour_ipc::builders::nm_to_mm;
use copperpour_ipc::client::{ApiStatusError, CheckTaskEnded, CheckUnfinished, KiCadIpcClient};
use copperpour_ipc::proto::kiapi::{
    common::types::{DocumentSpecifier, RuleSeverity, SheetPath, document_specifier::Identifier},
    schematic::{ErcErrorType, ErcMarker},
};
use copperpour_ipc::{IpcEditorKind, IpcFailure};
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const OPERATION: &str = "live_erc";
/// In place of the words for an item that was deleted since the ERC, or that
/// this module does not look for, such as a field, whose UUID is not saved.
const NOT_FOUND: &str = "not found on its sheet after the check";

/// KiCad's ERC of the project whose root sheet is `schematic`, as it is open.
pub(super) async fn check(
    ctx: &ToolContext,
    schematic: &Path,
) -> anyhow::Result<Result<ErcReport, CallToolResult>> {
    let path = schematic.to_path_buf();
    let checked =
        with_ipc_classified(ctx.ipc_endpoint(), move |client| check_open(client, &path)).await?;
    Ok(checked.unwrap_or_else(|failure| Err(failed(&failure))))
}

/// Where the answer of a live check comes from.
pub(super) fn provenance(body: &mut Value, schematic: &Path) {
    let ipc = board_source::FROM_IPC;
    body["source"] = json!(ipc);
    board_source::provenance(
        body,
        json!({ "schematic": ipc, "erc": ipc }),
        json!({
            "schematic": schematic,
            "schematic_state": ipc,
            "excludes_unsaved_editor_state": false,
            "reason": null,
            "detail": "KiCad checked the schematic it has open, over its IPC API. Items are worded \
                       from its sheets as read after the check.",
        }),
    );
}

fn check_open(
    client: &KiCadIpcClient,
    schematic: &Path,
) -> anyhow::Result<Result<ErcReport, CallToolResult>> {
    let version = client.get_kicad_version()?;
    if (version.major, version.minor) < (10, 99) {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: OPERATION.into(),
                kicad_version: Some(version.full_version),
            },
            "The running KiCad cannot run ERC over its API, which needs KiCad 11. Save the \
             schematic and run ERC without live_schematic.",
        )));
    }
    let document = match open_schematic(client, schematic)? {
        Ok(document) => document,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let result = match client.run_erc_in(document.clone(), cli::long_timeout()) {
        Ok(result) => result,
        Err(error) => return ended(error),
    };
    let mut sheets = OpenSheets {
        client,
        document,
        read: HashMap::new(),
    };
    let mut violations = Vec::new();
    for marker in &result.violations {
        violations.extend(violation(marker, &mut sheets)?);
    }
    Ok(Ok(ErcReport {
        violations,
        coordinates: ErcCoordinates {
            status: ErcCoordinateStatus::Verbatim,
            kicad_version: Some(version.full_version),
            scale_applied: None,
            reason: "KiCad's API gave these positions, which the scaling fault of its ERC \
                     report never touched"
                .into(),
        },
    }))
}

/// The open document of the project whose root sheet is `schematic`.
fn open_schematic(
    client: &KiCadIpcClient,
    schematic: &Path,
) -> anyhow::Result<Result<DocumentSpecifier, CallToolResult>> {
    let open = match client.get_open_documents_for(IpcEditorKind::Schematic) {
        Ok(open) => open,
        // KiCad without a schematic open has nothing that answers this.
        Err(error)
            if ApiStatusError::from_error(&error).is_some_and(ApiStatusError::is_unsupported) =>
        {
            Vec::new()
        }
        Err(error) => return Err(error),
    };
    let root = |document: &DocumentSpecifier| -> Option<PathBuf> {
        let project = document.project.as_ref()?;
        Some(Path::new(&project.path).join(format!("{}.kicad_sch", project.name)))
    };
    let requested = crate::tools::canonical_or_raw(schematic);
    let roots: Vec<PathBuf> = open.iter().filter_map(root).collect();
    if let Some(document) = open.into_iter().find(|document| {
        root(document).is_some_and(|root| crate::tools::canonical_or_raw(&root) == requested)
    }) {
        // The editor names the sheet it shows; the ERC covers all of them.
        return Ok(Ok(DocumentSpecifier {
            identifier: None,
            ..document
        }));
    }
    let open_documents: Vec<String> = roots
        .iter()
        .map(|root| root.display().to_string())
        .collect();
    let has_open = if open_documents.is_empty() {
        "no schematic".to_owned()
    } else {
        open_documents.join(", ")
    };
    let requested = schematic.display().to_string();
    let message = format!(
        "KiCad does not have {requested} open. It has {has_open} open. No ERC was run. Open the \
         requested schematic in the Schematic Editor and retry, or check the saved file without \
         live_schematic."
    );
    Ok(Err(CallToolResult::error_kind(
        ToolErrorKind::WrongDocument {
            requested,
            open_documents,
        },
        message,
    )))
}

/// The answer when KiCad did not complete the ERC.
fn ended(error: anyhow::Error) -> anyhow::Result<Result<ErcReport, CallToolResult>> {
    if let Some(ended) = error.downcast_ref::<CheckTaskEnded>() {
        let reason = format!(
            "KiCad did not finish its ERC: {}.",
            ended.message.trim_end_matches('.')
        );
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: OPERATION.into(),
                reasons: vec![reason.clone()],
            },
            format!("{reason} The schematic was not changed."),
        )));
    }
    if error.is::<CheckUnfinished>() {
        return Ok(Err(handler_error_result(format!(
            "KiCad may still be running the ERC, which does not change the schematic: {error:#}"
        ))));
    }
    Err(error)
}

/// An ERC changes nothing, so a lost reply leaves nothing to reconcile.
fn failed(failure: &IpcFailure) -> CallToolResult {
    if let Some((status, message)) = crate::tools::unready_status(failure) {
        return crate::tools::ipc_unready_result(OPERATION, status, message);
    }
    let reason = failure.message().to_owned();
    let message = format!("KiCad gave no ERC result: {reason}. The schematic was not changed.");
    match failure {
        IpcFailure::Unreachable { .. } => CallToolResult::error_kind_with_recovery(
            ToolErrorKind::EditorUnavailable {
                editor: "schematic".into(),
                reason,
            },
            message,
            ipc_recovery::for_ipc_failure(failure),
        ),
        _ => CallToolResult::error_kind(ToolErrorKind::HandlerError { reason }, message),
    }
}

/// The sheets of the open schematic that findings are on, read as needed.
struct OpenSheets<'a> {
    client: &'a KiCadIpcClient,
    document: DocumentSpecifier,
    read: HashMap<String, SexpNode>,
}

impl OpenSheets<'_> {
    /// What the item `uuid` on the sheet at `path`, or else the first sheet,
    /// is. `None` for one that is not there, as when deleted since the ERC.
    fn describe(&mut self, path: Option<&SheetPath>, uuid: &str) -> anyhow::Result<Option<String>> {
        let ids = path.into_iter().flat_map(|path| &path.path);
        let ids: Vec<&str> = ids.map(|id| id.value.as_str()).collect();
        let instance = format!("/{}", ids.join("/"));
        if !self.read.contains_key(&instance) {
            let text = self.client.save_document_to_string_in(DocumentSpecifier {
                identifier: path.cloned().map(Identifier::SheetPath),
                ..self.document.clone()
            })?;
            self.read.insert(instance.clone(), parse_sexp(&text)?);
        }
        Ok(describe(&self.read[&instance], &instance, uuid))
    }
}

fn describe(sheet: &SexpNode, instance: &str, uuid: &str) -> Option<String> {
    let is_it = |node: &SexpNode| node.find_str("uuid") == Some(uuid);
    sheet.children()?.iter().find_map(|item| {
        let pin = item.find_all("pin").into_iter().find(|pin| is_it(pin));
        if pin.is_none() && !is_it(item) {
            return None;
        }
        let kind = item.head()?.replace('_', " ");
        let name = match kind.as_str() {
            "symbol" => Some(reference(item, instance)?.to_owned()),
            "sheet" => item
                .property_value("Sheetname")
                .map(|name| format!("'{name}'")),
            _ => item
                .get(1)
                .and_then(SexpNode::as_str)
                .map(|text| format!("'{text}'")),
        };
        let mut words = vec![kind];
        words.extend(name);
        words.extend(pin.and_then(|pin| Some(format!("pin {}", pin.get(1)?.as_str()?))));
        Some(words.join(" "))
    })
}

/// The reference of `symbol` where its sheet is placed at `instance`: a sheet
/// placed twice has two, and `Reference` is that of one of them.
fn reference<'a>(symbol: &'a SexpNode, instance: &str) -> Option<&'a str> {
    let placed = symbol.find("instances").and_then(|instances| {
        let projects = instances.find_all("project").into_iter();
        projects
            .flat_map(|project| project.find_all("path"))
            .find(|path| path.get(1).and_then(SexpNode::as_str) == Some(instance))
    });
    placed
        .and_then(|path| path.find_str("reference"))
        .or_else(|| symbol.property_value("Reference"))
}

/// One marker as kicad-cli reports it, or `None` for an excluded or ignored
/// one, which its report leaves out.
fn violation(marker: &ErcMarker, sheets: &mut OpenSheets) -> anyhow::Result<Option<ErcViolation>> {
    let severity = match marker.severity() {
        RuleSeverity::RsError => "error",
        RuleSeverity::RsWarning => "warning",
        RuleSeverity::RsExclusion | RuleSeverity::RsIgnore => return Ok(None),
        other => anyhow::bail!(
            "KiCad reports a finding of severity {}: {}",
            other.as_str_name(),
            marker.description
        ),
    };
    // As KiCad's report does, which puts a finding without either on the first
    // sheet (11.0.0-rc1, `ERC_REPORT`).
    let own = marker.main_item_sheet_path.as_ref();
    let sheet = own.or(marker.sheet_specific_path.as_ref());
    let mut description = marker.description.clone();
    let mut items = Vec::new();
    for (index, id) in marker.items.iter().enumerate() {
        // Only the first item is sure to be on the finding's own sheet.
        let other = marker.aux_item_sheet_path.as_ref().filter(|_| index > 0);
        let words = sheets.describe(other.or(sheet), &id.value)?;
        // The answer for a saved file names the first item here as well.
        if let Some(words) = words.as_ref().filter(|_| index == 0) {
            description = format!("{description}: {words}");
        }
        // KiCad gives one position, that of its marker: on the first item, or
        // on the field for a finding about a field.
        let at = marker.position.as_ref().filter(|_| index == 0);
        items.push(ReportItem {
            description: words.unwrap_or_else(|| NOT_FOUND.into()),
            uuid: Some(id.value.clone()),
            pos: at.map(|at| ReportPos {
                x: nm_to_mm(at.x_nm),
                y: nm_to_mm(at.y_nm),
            }),
            ..Default::default()
        });
    }
    Ok(Some(ErcViolation {
        severity: severity.into(),
        description,
        rule: rule(marker.error_type),
        sheet: Some(sheet.map_or("/", |path| &path.path_human_readable).into()),
        items,
    }))
}

/// KiCad's key for a check, as in its reports and `.kicad_pro`
/// (11.0.0-rc1, `ERC_ITEM` and `ToProtoEnum<ERCE_T>`).
fn rule(error_type: i32) -> String {
    use ErcErrorType::*;
    let Ok(check) = ErcErrorType::try_from(error_type) else {
        // A later KiCad can have more checks. Their findings count all the same.
        return format!("unknown_check_{error_type}");
    };
    let key = match check {
        ErcetDuplicateSheetName => "duplicate_sheet_names",
        ErcetPowerpinNotDriven => "power_pin_not_driven",
        ErcetHierarchicalLabel => "hier_label_mismatch",
        ErcetNoconnectConnected => "no_connect_connected",
        ErcetNoconnectNotConnected => "no_connect_dangling",
        ErcetLabelNotConnected => "label_dangling",
        ErcetDifferentUnitFp => "different_unit_footprint",
        ErcetMissingPowerInputPin => "missing_power_pin",
        ErcetBusAliasConflict => "bus_definition_conflict",
        ErcetDriverConflict => "multiple_net_names",
        ErcetBusEntryConflict => "net_not_bus_member",
        ErcetLabelSinglePin => "isolated_pin_label",
        ErcetSimulationModel => "simulation_model_issue",
        ErcetFootprintFilters => "footprint_filter",
        ErcetDifferentUnitValue => "unit_value_mismatch",
        ErcetStackedPinSyntax => "stacked_pin_name",
        ErcetDuplicatePinError => "duplicate_pins",
        ErcetPinToPinWarning | ErcetPinToPinError => "pin_to_pin",
        ErcetGenericWarning => "generic-warning",
        ErcetGenericError => "generic-error",
        // KiCad's API names the other checks as the key does.
        _ => return check.as_str_name()["ERCET_".len()..].to_lowercase(),
    };
    key.into()
}

#[cfg(test)]
#[path = "erc_live_tests.rs"]
mod tests;
