//! `live_board` of the DRC tools: KiCad 11's own DRC on the board open in the
//! PCB Editor, unsaved changes included (#1896).
//!
//! Nothing is saved. KiCad replaces the DRC markers in the editor with the
//! ones it finds, as a run from its DRC dialog does.
//!
//! The schematic parity test is left out: for it the editor asks Eeschema for
//! a netlist, which can stop at a question to the user (11.0.0-rc1,
//! `PCB_EDIT_FRAME::FetchNetlistFromSchematic`).

use super::drc::{bool_option, handler_error, target_failure};
use super::drc_exclusions::kicad_11_check;
use super::{BoardBinding, ToolContext, cli, invalid_arg, with_bound_board_ipc_classified};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use cli::{DrcReport, DrcViolation, IgnoredCheck, ReportItem, ReportPos};
use copperpour_ipc::builders::nm_to_mm;
use copperpour_ipc::client::{ApiStatusError, DrcTaskEnded, DrcUnfinished, KiCadIpcClient};
use copperpour_ipc::proto::kiapi::{
    board::{BoardDesignRules, DrcMarker, tasks::DrcTaskResult},
    common::types::{DocumentSpecifier, RuleSeverity},
};
use serde_json::Value;
use std::path::Path;

const OPERATION: &str = "live_drc";
const PARITY_LEFT_OUT: &str = "The live check leaves the schematic parity test out. Save the \
     board and run DRC without live_board for it.";

/// Refuses the options that only the check of the saved file has.
fn refuse_saved_file_options(args: &Value) -> Result<(), CallToolResult> {
    for (field, reason) in [
        (
            "sync_live_board",
            "saves the board for a kicad-cli DRC, and live_board checks it unsaved; pass one",
        ),
        (
            "refill_zones",
            "is not part of a live_board check; call the refill_zones tool first",
        ),
        (
            "skip_creepage",
            "needs a kicad-cli DRC, so it cannot be combined with live_board",
        ),
    ] {
        if bool_option(args, field)? {
            return Err(invalid_arg(field, reason));
        }
    }
    Ok(())
}

/// KiCad's DRC of `board` as it is open in the PCB Editor.
pub(super) async fn check(
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    board: &Path,
    args: &Value,
) -> anyhow::Result<Result<DrcReport, CallToolResult>> {
    if let Err(refusal) = refuse_saved_file_options(args) {
        return Ok(Err(refusal));
    }
    let path = board.to_path_buf();
    let checked = with_bound_board_ipc_classified(ctx, board, move |client, document| {
        check_bound(client, &document, &path)
    })
    .await?;
    Ok(match checked {
        Ok(BoardBinding::Bound(checked)) => checked,
        Ok(BoardBinding::Unserved { absence, message }) => {
            Err(crate::tools::ipc_unserved_result(absence, &message))
        }
        Err(failure) => Err(target_failure(
            OPERATION,
            "check",
            "No DRC result was accepted",
            failure,
        )),
    })
}

fn check_bound(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    path: &Path,
) -> anyhow::Result<Result<DrcReport, CallToolResult>> {
    let before = client.save_document_to_string_in(document.clone())?;
    let result = match client.run_drc_in(document.clone(), false, cli::long_timeout()) {
        Ok(result) => result,
        Err(error) => return refused(client, error),
    };
    let rules = client.get_board_design_rules_in(document.clone())?;
    // The findings name items by UUID only, so they need the board they are of.
    if client.save_document_to_string_in(document.clone())? != before {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![path.display().to_string()],
            },
            "The board open in KiCad changed during the DRC. No DRC result was accepted. Finish \
             other edits, then retry.",
        )));
    }
    let mut report = report(&result, &rules)?;
    cli::enrich_drc_items(&mut report, &before);
    Ok(Ok(report))
}

/// The answer when KiCad did not complete the DRC. A busy KiCad or an error
/// about the connection stays an error, which [`target_failure`] classifies.
pub(super) fn refused(
    client: &KiCadIpcClient,
    error: anyhow::Error,
) -> anyhow::Result<Result<DrcReport, CallToolResult>> {
    if let Some(ended) = error.downcast_ref::<DrcTaskEnded>() {
        let reason = format!(
            "KiCad did not finish its DRC: {}.",
            ended.message.trim_end_matches('.')
        );
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: OPERATION.into(),
                reasons: vec![reason.clone()],
            },
            format!("{reason} The board was not changed."),
        )));
    }
    if ApiStatusError::from_error(&error).is_some_and(ApiStatusError::is_unsupported) {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: OPERATION.into(),
                kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
            },
            "The running KiCad cannot run DRC over its API, which needs KiCad 11. Use \
             sync_live_board instead: it saves the open board and checks the saved file.",
        )));
    }
    if error.is::<DrcUnfinished>() {
        return Ok(Err(handler_error(&error.context(
            "KiCad may still be running the DRC, which does not change the board",
        ))));
    }
    Err(error)
}

/// KiCad's result in the form of a kicad-cli report. Like that report, it
/// leaves excluded and ignored findings out. KiCad returns ignored ones for a
/// custom rule of severity `ignore`, for example on an assertion (11.0.0-rc1).
fn report(result: &DrcTaskResult, rules: &BoardDesignRules) -> anyhow::Result<DrcReport> {
    let (mut violations, mut unconnected) = (Vec::new(), Vec::new());
    for marker in &result.violations {
        // KiCad sets `excluded` exactly when the severity is an exclusion.
        if matches!(
            marker.severity(),
            RuleSeverity::RsExclusion | RuleSeverity::RsIgnore
        ) {
            continue;
        }
        let finding = finding(marker)?;
        if finding.rule == "unconnected_items" {
            unconnected.push(finding);
        } else {
            violations.push(finding);
        }
    }
    let ignored: Vec<IgnoredCheck> = rules
        .severities
        .iter()
        .filter(|setting| setting.severity() == RuleSeverity::RsIgnore)
        .filter_map(|setting| kicad_11_check(setting.rule_type().as_str_name()))
        .map(|key| IgnoredCheck {
            key: key.into(),
            description: String::new(),
        })
        .collect();
    let counted = usize::try_from(result.ignored_count).unwrap_or_default();
    let diagnostic = (ignored.len() != counted).then(|| {
        format!(
            "KiCad's DRC ignored {counted} checks, and {} of them could be named",
            ignored.len()
        )
    });
    Ok(DrcReport {
        violations,
        unconnected_items: Some(unconnected),
        schematic_parity_diagnostic: Some(PARITY_LEFT_OUT.into()),
        ignored_checks: diagnostic.is_none().then_some(ignored),
        ignored_checks_diagnostic: diagnostic,
        ..Default::default()
    })
}

/// One marker as a finding. Its items have no wording yet: KiCad's API gives
/// their UUIDs only.
fn finding(marker: &DrcMarker) -> anyhow::Result<DrcViolation> {
    // A later KiCad can have more checks. Their findings count all the same.
    let rule = kicad_11_check(marker.error_type().as_str_name()).map_or_else(
        || format!("unknown_check_{}", marker.error_type),
        str::to_owned,
    );
    let severity = match marker.severity() {
        RuleSeverity::RsError => "error",
        RuleSeverity::RsWarning => "warning",
        RuleSeverity::RsInfo => "info",
        RuleSeverity::RsAction => "action",
        RuleSeverity::RsDebug => "debug",
        other => anyhow::bail!(
            "KiCad reports a finding of severity {}: {}",
            other.as_str_name(),
            marker.description
        ),
    };
    let items = marker
        .items
        .iter()
        .map(|item| ReportItem {
            uuid: Some(item.value.clone()),
            ..Default::default()
        })
        .collect();
    Ok(DrcViolation {
        severity: severity.into(),
        description: marker.description.clone(),
        rule,
        pos: marker.position.as_ref().map(|at| ReportPos {
            x: nm_to_mm(at.x_nm),
            y: nm_to_mm(at.y_nm),
        }),
        items,
        exclusion_comment: None,
    })
}
