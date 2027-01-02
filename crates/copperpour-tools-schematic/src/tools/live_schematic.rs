//! What the `live_schematic` of a tool needs: the open schematic in KiCad 11,
//! the refusals when there is none, and the source of the answer (#1883).

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::{board_source, ipc_recovery};
use copperpour_ipc::client::{ApiStatusError, KiCadIpcClient};
use copperpour_ipc::proto::kiapi::common::types::{
    DocumentSpecifier, SheetPath, document_specifier::Identifier,
};
use copperpour_ipc::types::IpcKiCadVersion;
use copperpour_ipc::{IpcEditorKind, IpcFailure};
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What a tool asks of the open schematic, in the words of its refusals.
pub(super) struct Request {
    pub operation: &'static str,
    pub does: &'static str,
    pub not_done: &'static str,
    pub instead: &'static str,
    pub result: &'static str,
}

/// Where the answer comes from, `domain` being what KiCad worked out.
pub(super) fn provenance(body: &mut Value, schematic: &Path, domain: &str, detail: &str) {
    let ipc = board_source::FROM_IPC;
    body["source"] = json!(ipc);
    board_source::provenance(
        body,
        json!({ "schematic": ipc, domain: ipc }),
        json!({
            "schematic": schematic,
            "schematic_state": ipc,
            "excludes_unsaved_editor_state": false,
            "reason": null,
            "detail": detail,
        }),
    );
}

/// The open document of the project whose root sheet is `schematic`, and the
/// version of the KiCad that has it.
pub(super) fn open(
    client: &KiCadIpcClient,
    schematic: &Path,
    request: &Request,
) -> anyhow::Result<Result<(IpcKiCadVersion, DocumentSpecifier), CallToolResult>> {
    let Request {
        operation,
        does,
        not_done,
        instead,
        ..
    } = request;
    let version = client.get_kicad_version()?;
    if (version.major, version.minor) < (10, 99) {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: (*operation).into(),
                kicad_version: Some(version.full_version),
            },
            format!(
                "The running KiCad cannot {does} over its API, which needs KiCad 11. Save the \
                 schematic and {does} without live_schematic."
            ),
        )));
    }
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
        // The editor names the sheet it shows; the request covers all of them.
        let document = DocumentSpecifier {
            identifier: None,
            ..document
        };
        return Ok(Ok((version, document)));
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
        "KiCad does not have {requested} open. It has {has_open} open. {not_done} Open the \
         requested schematic in the Schematic Editor and retry, or {instead} without \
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

/// A sheet's place as its symbols record it, such as `/<root>/<sheet>`.
pub(super) fn instance(path: &SheetPath) -> String {
    let ids: Vec<&str> = path.path.iter().map(|id| id.value.as_str()).collect();
    format!("/{}", ids.join("/"))
}

/// The open sheet at `path`, or else the first one, as KiCad would save it.
pub(super) fn read_sheet(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    path: Option<SheetPath>,
) -> anyhow::Result<SexpNode> {
    let text = client.save_document_to_string_in(DocumentSpecifier {
        identifier: path.map(Identifier::SheetPath),
        ..document.clone()
    })?;
    Ok(parse_sexp(&text)?)
}

/// The request changes nothing, so a lost reply leaves nothing to reconcile.
pub(super) fn failed(failure: &IpcFailure, request: &Request) -> CallToolResult {
    if let Some((status, message)) = crate::tools::unready_status(failure) {
        return crate::tools::ipc_unready_result(request.operation, status, message);
    }
    let reason = failure.message().to_owned();
    let message = format!(
        "KiCad gave no {}: {reason}. The schematic was not changed.",
        request.result
    );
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
