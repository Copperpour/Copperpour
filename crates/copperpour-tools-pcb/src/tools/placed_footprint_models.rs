//! Live, revision-aware edits to 3D models on placed footprints (#305).

use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    BoardAccess, BoardBinding, ToolContext, ToolDef, get_path, invalid_arg,
    ipc_target_error_result, require_str, with_bound_board_ipc_classified,
};
use anyhow::Error;
use copperpour_ipc::client::FootprintTargetError;
use copperpour_ipc::{
    IpcFootprint3DModel, IpcFootprint3DModelEdit, IpcFootprint3DModelEditOutcome,
    IpcFootprint3DModelSnapshot, IpcVector3,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "set_placed_footprint_models",
        "Inspect, append, replace, or remove one exact 3D-model entry on a placed footprint. \
         Requires the requested board open in KiCad and uses one native undo transaction; it \
         never rewrites an open board file. Inspect first, then pass its exact models_revision \
         for every mutation. Results come from a fresh live readback.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string" },
                "reference": { "type": "string", "description": "Exact reference designator, e.g. U1" },
                "mode": { "type": "string", "enum": ["inspect", "append", "replace", "remove"] },
                "model_index": { "type": "integer", "minimum": 0, "description": "Exact zero-based entry index; required for replace/remove" },
                "expected_models_revision": { "type": "string", "description": "Exact revision from inspect; required for append/replace/remove" },
                "model": {
                    "type": "object",
                    "description": "Complete replacement model; required for append/replace",
                    "properties": {
                        "path": { "type": "string" },
                        "offset_mm": { "$ref": "#/$defs/vector3Zero" },
                        "rotation_degrees": {
                            "$ref": "#/$defs/vector3Zero",
                            "description": "Rotation in degrees as stored in the KiCad file/API; KiCad's 3D model dialog shows and edits these values with the opposite sign (-value)"
                        },
                        "scale": { "$ref": "#/$defs/vector3One" },
                        "visible": { "type": "boolean", "default": true },
                        "opacity": { "type": "number", "minimum": 0.0, "maximum": 1.0, "default": 1.0 }
                    },
                    "required": ["path"]
                }
            },
            "required": ["board", "reference", "mode"],
            "$defs": {
                "vector3Zero": {
                    "type": "object",
                    "properties": {
                        "x": { "type": "number", "default": 0.0 },
                        "y": { "type": "number", "default": 0.0 },
                        "z": { "type": "number", "default": 0.0 }
                    }
                },
                "vector3One": {
                    "type": "object",
                    "properties": {
                        "x": { "type": "number", "default": 1.0 },
                        "y": { "type": "number", "default": 1.0 },
                        "z": { "type": "number", "default": 1.0 }
                    }
                }
            }
        }),
        |args, ctx| async move { handle_set_placed_footprint_models(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

enum LiveResult {
    Snapshot(Result<IpcFootprint3DModelSnapshot, Error>),
    Conflict(IpcFootprint3DModelSnapshot),
    Edited(Result<IpcFootprint3DModelEditOutcome, Error>),
    /// Refused before any edit: the footprint owns groups, which the edit
    /// would drop (#701), or a locked zone, which it would unlock (#1792), or
    /// `model_index` names no entry.
    Refused(CallToolResult),
}

async fn handle_set_placed_footprint_models(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match require_str(args, "reference") {
        Ok(value) => value.to_string(),
        Err(result) => return Ok(result),
    };
    if reference.trim().is_empty() {
        return Ok(invalid_arg("reference", "must not be empty"));
    }
    let mode = match require_str(args, "mode") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };
    let edit = match parse_edit(args, mode) {
        Ok(edit) => edit,
        Err(result) => return Ok(result),
    };
    let expected_revision = if edit.is_some() {
        match args.get("expected_models_revision").and_then(Value::as_str) {
            Some(value) if !value.is_empty() => Some(value.to_string()),
            _ => {
                return Ok(invalid_arg(
                    "expected_models_revision",
                    "is required for append, replace, and remove; inspect first",
                ));
            }
        }
    } else {
        None
    };
    let live_reference = reference.clone();
    let revision_board = board.clone();
    let live = with_bound_board_ipc_classified(ctx, &board, move |client, document| {
        let Some(edit) = edit else {
            return Ok(LiveResult::Snapshot(client.footprint_3d_model_snapshot_in(
                document.clone(),
                &live_reference,
            )));
        };
        // A footprint that owns groups (#701) or a locked zone (#1792) is
        // never edited here, whatever its models revision, so this comes
        // before the snapshot.
        match super::pcb_footprint_update::refuse_owned_groups(
            client,
            &document,
            "set_placed_footprint_models",
            "change the 3D models of",
            Some(&[live_reference.as_str()]),
        ) {
            Ok(Some(refused)) => return Ok(LiveResult::Refused(refused)),
            Ok(None) => {}
            Err(error) => return Ok(LiveResult::Edited(Err(error))),
        }
        let snapshot =
            match client.footprint_3d_model_snapshot_in(document.clone(), &live_reference) {
                Ok(snapshot) => snapshot,
                Err(error) => return Ok(LiveResult::Snapshot(Err(error))),
            };
        if expected_revision.as_deref()
            != Some(models_revision(&revision_board, &snapshot).as_str())
        {
            return Ok(LiveResult::Conflict(snapshot));
        }
        if let IpcFootprint3DModelEdit::Replace { index, .. }
        | IpcFootprint3DModelEdit::Remove { index } = &edit
            && *index >= snapshot.models.len()
        {
            return Ok(LiveResult::Refused(invalid_arg(
                "model_index",
                format!(
                    "{index} is out of range, footprint {live_reference}'s 3D-model count is \
                     {}; use an index from the inspected models list, or append",
                    snapshot.models.len()
                ),
            )));
        }
        Ok(LiveResult::Edited(client.edit_footprint_3d_models_in(
            document,
            &live_reference,
            snapshot,
            edit,
        )))
    })
    .await?;

    let live = match live {
        Ok(BoardBinding::Bound(value)) => value,
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(copperpour_ipc::IpcFailure::Target { error, .. }) => {
            return Ok(ipc_target_error_result(&error));
        }
        Err(
            error @ (copperpour_ipc::IpcFailure::Rejected { .. }
            | copperpour_ipc::IpcFailure::Preflight(_)),
        ) => {
            let message = format!("Could not identify the requested live board: {error}");
            return Ok(crate::tools::editor_unavailable_with_recovery(
                &error, message,
            ));
        }
        Err(error) => return Ok(crate::tools::ipc_failure_result(error)),
    };

    match live {
        LiveResult::Refused(refused) => Ok(refused),
        LiveResult::Snapshot(Ok(snapshot)) => {
            Ok(snapshot_result("inspected", false, &board, &snapshot))
        }
        LiveResult::Snapshot(Err(error)) | LiveResult::Edited(Err(error)) => {
            Ok(footprint_error(error, &reference))
        }
        LiveResult::Conflict(snapshot) => {
            let actual = models_revision(&board, &snapshot);
            Ok(CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: format!("{} footprint {reference}", board.display()),
                    reason: format!("3D-model revision is now {actual}"),
                },
                format!(
                    "The placed footprint's 3D-model list changed after inspection. Re-inspect and retry with revision {actual}."
                ),
            ))
        }
        LiveResult::Edited(Ok(IpcFootprint3DModelEditOutcome::Applied {
            after, changed, ..
        })) => Ok(snapshot_result(
            if changed { "applied" } else { "unchanged" },
            changed,
            &board,
            &after,
        )),
        LiveResult::Edited(Ok(IpcFootprint3DModelEditOutcome::Conflict { observed, .. })) => {
            let actual = models_revision(&board, &observed);
            Ok(CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: format!("{} footprint {reference}", board.display()),
                    reason: format!(
                        "3D-model list changed immediately before mutation; revision is now {actual}"
                    ),
                },
                format!(
                    "The model list changed before KiCad could apply the edit. Re-inspect and retry with revision {actual}."
                ),
            ))
        }
        LiveResult::Edited(Ok(IpcFootprint3DModelEditOutcome::Uncertain { reason, .. })) => {
            Ok(CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: "set_placed_footprint_models".to_string(),
                    path: board.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "KiCad may have changed footprint {reference}, but fresh readback did not prove the requested model list. Inspect before retrying. {reason}"
                ),
            ))
        }
    }
}

fn parse_edit(args: &Value, mode: &str) -> Result<Option<IpcFootprint3DModelEdit>, CallToolResult> {
    let index = || {
        args.get("model_index")
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
            .ok_or_else(|| invalid_arg("model_index", "is required for replace and remove"))
    };
    let model = || {
        args.get("model")
            .ok_or_else(|| invalid_arg("model", "is required for append and replace"))
            .and_then(parse_model)
    };
    match mode {
        "inspect" => Ok(None),
        "append" => Ok(Some(IpcFootprint3DModelEdit::Append { model: model()? })),
        "replace" => Ok(Some(IpcFootprint3DModelEdit::Replace {
            index: index()?,
            model: model()?,
        })),
        "remove" => Ok(Some(IpcFootprint3DModelEdit::Remove { index: index()? })),
        _ => Err(invalid_arg(
            "mode",
            "must be inspect, append, replace, or remove",
        )),
    }
}

fn parse_model(value: &Value) -> Result<IpcFootprint3DModel, CallToolResult> {
    let path = value
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if path.trim().is_empty() || path.contains('\0') {
        return Err(invalid_arg(
            "model.path",
            "must be non-empty and contain no NUL",
        ));
    }
    let offset_mm = parse_vector(value.get("offset_mm"), 0.0);
    let rotation_degrees = parse_vector(value.get("rotation_degrees"), 0.0);
    let scale = parse_vector(value.get("scale"), 1.0);
    let opacity = value.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
    if !(0.0..=1.0).contains(&opacity) {
        return Err(invalid_arg(
            "model.opacity",
            "must be finite and between 0 and 1",
        ));
    }
    Ok(IpcFootprint3DModel {
        filename: path.to_string(),
        offset_mm,
        rotation_degrees,
        scale,
        visible: value
            .get("visible")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        opacity,
    })
}

fn parse_vector(value: Option<&Value>, default: f64) -> IpcVector3 {
    let component = |name| {
        value
            .and_then(|value| value.get(name))
            .and_then(Value::as_f64)
            .unwrap_or(default)
    };
    IpcVector3 {
        x: component("x"),
        y: component("y"),
        z: component("z"),
    }
}

fn models_revision(board: &std::path::Path, snapshot: &IpcFootprint3DModelSnapshot) -> String {
    let mut hasher = Sha256::new();
    hasher.update(board.to_string_lossy().as_bytes());
    hasher.update([0]);
    hasher.update(snapshot.reference.as_bytes());
    hasher.update([0]);
    hasher.update(snapshot.kiid.as_bytes());
    hasher.update([0]);
    hasher.update(serde_json::to_vec(&snapshot.models).expect("model snapshots serialize"));
    encode_hex(&hasher.finalize())
}

fn snapshot_result(
    status: &str,
    applied: bool,
    board: &std::path::Path,
    snapshot: &IpcFootprint3DModelSnapshot,
) -> CallToolResult {
    let models = snapshot
        .models
        .iter()
        .enumerate()
        .map(|(index, model)| json!({ "index": index, "model": model }))
        .collect::<Vec<_>>();
    CallToolResult::json(&json!({
        "status": status,
        "source": "ipc",
        "applied": applied,
        "reference": snapshot.reference,
        "kiid": snapshot.kiid,
        "models_revision": models_revision(board, snapshot),
        "models": models,
        "model_count": models.len(),
        "undo": if applied { Value::String("one KiCad undo step".to_string()) } else { Value::Null }
    }))
}

fn footprint_error(error: Error, reference: &str) -> CallToolResult {
    if error.is::<copperpour_ipc::client::IpcOutcomeUnknown>() {
        return crate::tools::ipc_failure_result(crate::tools::classify_ipc_error(error));
    }
    if let Some(target) = error.downcast_ref::<FootprintTargetError>() {
        return match target {
            FootprintTargetError::Missing { .. } => CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: reference.to_string(),
                    reason: "no placed footprint has this exact reference".to_string(),
                },
                target.to_string(),
            ),
            FootprintTargetError::Ambiguous { matches, .. } => CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: reference.to_string(),
                    candidates: (0..*matches)
                        .map(|index| format!("match {index}"))
                        .collect(),
                },
                target.to_string(),
            ),
        };
    }
    let reason = format!("{error:#}");
    // KiCad busy or still starting is `editor_unavailable`, as when it
    // refuses the board lookup (#1468).
    super::pcb_routing::unready_result(
        "set_placed_footprint_models",
        "complete",
        copperpour_ipc::IpcFailure::from_error(error),
    )
    .unwrap_or_else(|_| {
        let message = format!("Placed-footprint 3D-model operation failed: {reason}");
        CallToolResult::error_kind(ToolErrorKind::HandlerError { reason }, message)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{MockIpcServer, RecordingCaptureSink, served_call, text_of};
    use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override;
    use copperpour_ipc::builders::{any_type_name, pack_any};
    use copperpour_ipc::proto::kiapi;
    use prost::Message;
    use std::cell::Cell;
    use std::sync::{Arc, Mutex};

    fn snapshot(path: &str) -> IpcFootprint3DModelSnapshot {
        IpcFootprint3DModelSnapshot {
            reference: "U1".to_string(),
            kiid: "abc".to_string(),
            models: vec![IpcFootprint3DModel {
                filename: path.to_string(),
                offset_mm: IpcVector3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                rotation_degrees: IpcVector3 {
                    x: 0.0,
                    y: 0.0,
                    z: 0.0,
                },
                scale: IpcVector3 {
                    x: 1.0,
                    y: 1.0,
                    z: 1.0,
                },
                visible: true,
                opacity: 1.0,
            }],
        }
    }

    #[test]
    fn revision_tracks_exact_ordered_model_state() {
        assert_eq!(
            models_revision(std::path::Path::new("board.kicad_pcb"), &snapshot("a.step")),
            models_revision(std::path::Path::new("board.kicad_pcb"), &snapshot("a.step"))
        );
        assert_ne!(
            models_revision(std::path::Path::new("board.kicad_pcb"), &snapshot("a.step")),
            models_revision(std::path::Path::new("board.kicad_pcb"), &snapshot("b.step"))
        );
    }

    #[test]
    fn rotation_degrees_schema_clarifies_opposite_dialog_sign() {
        let def = tool::<crate::tools::Standalone>();
        let desc = def.input_schema["properties"]["model"]["properties"]["rotation_degrees"]
            ["description"]
            .as_str()
            .unwrap();
        assert!(desc.contains("opposite sign"), "{desc}");
    }

    #[test]
    fn mutation_modes_require_their_exact_arguments() {
        assert!(parse_edit(&json!({}), "inspect").unwrap().is_none());
        assert!(parse_edit(&json!({}), "append").is_err());
        assert!(parse_edit(&json!({ "model": { "path": "x.step" } }), "replace").is_err());
        assert!(parse_edit(&json!({}), "remove").is_err());
    }

    #[test]
    fn model_defaults_are_complete_and_invalid_values_are_refused() {
        let model = parse_model(&json!({ "path": "x.step" })).unwrap();
        assert_eq!(
            model.scale,
            IpcVector3 {
                x: 1.0,
                y: 1.0,
                z: 1.0
            }
        );
        assert_eq!(model.opacity, 1.0);
        assert!(parse_model(&json!({ "path": "x.step", "opacity": 2.0 })).is_err());
        assert!(parse_model(&json!({ "path": "" })).is_err());
    }

    /// KiCad 10.0.8's `GetItems` answer for the #96 board's footprints: R1
    /// and R2, each with one 3D model (`issue_96_ipc.README.md`).
    const FOOTPRINTS: &[u8] =
        include_bytes!("../../../copperpour-core/tests/fixtures/issue_96_footprints.ipc.bin");

    /// KiCad 10's own text for `AS_BUSY` (`API_HANDLER_EDITOR::checkForBusy`).
    const BUSY: &str = "KiCad is busy and cannot respond to API requests right now";

    /// A KiCad holding one board, answering each command `reply` names by
    /// its short name; every command it receives is logged by that name.
    struct Kicad {
        _dir: tempfile::TempDir,
        board: std::path::PathBuf,
        sent: Arc<Mutex<Vec<String>>>,
        handler: crate::mcp::handler::McpHandler,
        reports: Arc<RecordingCaptureSink>,
        _server: MockIpcServer,
    }

    impl Kicad {
        async fn answering(
            reply: impl Fn(&str, &prost_types::Any) -> Option<kiapi::common::ApiResponse>
            + Send
            + 'static,
        ) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::write(&board, "").unwrap();
            let sent = Arc::new(Mutex::new(Vec::new()));
            let log = sent.clone();
            let server = spawn_kicad_holding_board_with_reply_override(
                &board,
                Vec::new(),
                move |command| {
                    let name = any_type_name(command).rsplit('.').next().unwrap();
                    log.lock().unwrap().push(name.to_string());
                    reply(name, command)
                },
                |_| None,
            );
            let handler = crate::test_handler(crate::tools::ServerConfig {
                ipc_address: server.address().to_string(),
                eager_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            let reports = RecordingCaptureSink::install(&handler);
            Self {
                _dir: dir,
                board,
                sent,
                handler,
                reports,
                _server: server,
            }
        }

        async fn call(&self, mut arguments: Value) -> (bool, Value) {
            arguments["board"] = json!(self.board);
            let result = served_call(&self.handler, "set_placed_footprint_models", arguments).await;
            (
                result.is_error,
                serde_json::from_str(text_of(&result)).unwrap(),
            )
        }

        fn sent(&self) -> Vec<String> {
            std::mem::take(&mut self.sent.lock().unwrap())
        }
    }

    fn footprints() -> kiapi::common::ApiResponse {
        ok_reply(
            &kiapi::common::commands::GetItemsResponse::decode(FOOTPRINTS).unwrap(),
            "kiapi.common.commands.GetItemsResponse",
        )
    }

    fn ok_reply(message: &impl Message, name: &str) -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            message: Some(pack_any(message, name)),
            ..kicad_reply(kiapi::common::ApiStatusCode::AsOk, "")
        }
    }

    fn kicad_reply(
        status: kiapi::common::ApiStatusCode,
        error: &str,
    ) -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: status as i32,
                error_message: error.to_string(),
            }),
            header: None,
            message: None,
        }
    }

    /// #1468: KiCad answers `AS_BUSY` while a dialog, interactive tool or
    /// zone fill holds the editor, and `AS_NOT_READY` while it starts. Both
    /// are the kind the board lookup gives, not failures to report; any
    /// other KiCad rejection still is one.
    #[tokio::test]
    async fn kicad_busy_or_starting_is_editor_unavailable_and_not_reported() {
        use kiapi::common::ApiStatusCode::{AsBadRequest, AsBusy, AsNotReady};
        // KiCad 10's own text for `AS_NOT_READY` (`KICAD_API_SERVER`).
        let starting = "KiCad is not ready to reply";
        for (status, text, typed) in [
            (AsBusy, BUSY, Some("KiCad is busy (AS_BUSY)")),
            (
                AsNotReady,
                starting,
                Some("KiCad is not ready (AS_NOT_READY)"),
            ),
            (AsBadRequest, "unexpected", None),
        ] {
            let kicad = Kicad::answering(move |name, _| {
                (name == "GetItems").then(|| kicad_reply(status, text))
            })
            .await;
            for arguments in [
                json!({ "reference": "R1", "mode": "inspect" }),
                json!({
                    "reference": "R1",
                    "mode": "remove",
                    "model_index": 0,
                    "expected_models_revision": "any",
                }),
            ] {
                let (is_error, body) = kicad.call(arguments.clone()).await;
                assert!(is_error, "{arguments}: {body:#}");
                assert!(
                    body["error"]["reason"].as_str().unwrap().contains(text),
                    "{body:#}"
                );
                let Some(typed) = typed else {
                    assert_eq!(body["error"]["kind"], "handler_error", "{body:#}");
                    continue;
                };
                assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");
                let message = body["message"].as_str().unwrap();
                assert!(
                    message.starts_with(&format!(
                        "{typed}, so set_placed_footprint_models could not complete"
                    )),
                    "{body:#}"
                );
                assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body:#}");
                assert_eq!(body["recovery"]["retry_safe"], true, "{body:#}");
            }
            let captured = kicad.reports.captured();
            assert_eq!(
                captured.len(),
                if typed.is_some() { 0 } else { 2 },
                "{captured:?}"
            );
        }
    }

    /// An index past the last model is the caller's to fix, found on the
    /// inspected list before any edit starts.
    #[tokio::test]
    async fn an_index_past_the_last_model_is_refused_before_any_edit() {
        let kicad = Kicad::answering(|name, _| (name == "GetItems").then(footprints)).await;
        let (is_error, inspected) = kicad
            .call(json!({ "reference": "R1", "mode": "inspect" }))
            .await;
        assert!(!is_error, "{inspected:#}");
        assert_eq!(inspected["model_count"], 1, "{inspected:#}");
        kicad.sent();
        let edit = |mode: &str, index: usize| {
            json!({
                "reference": "R1",
                "mode": mode,
                "model_index": index,
                "model": { "path": "x.step" },
                "expected_models_revision": inspected["models_revision"],
            })
        };

        for (mode, index) in [("remove", 1), ("replace", 2)] {
            let (is_error, body) = kicad.call(edit(mode, index)).await;
            assert!(is_error, "{body:#}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body:#}");
            assert_eq!(body["error"]["field"], "model_index", "{body:#}");
            assert_eq!(
                body["message"],
                format!(
                    "Argument 'model_index' is invalid: {index} is out of range, footprint R1's \
                     3D-model count is 1; use an index from the inspected models list, or append"
                )
            );
            assert_eq!(
                kicad.sent(),
                ["GetOpenDocuments", "SaveDocumentToString", "GetItems"]
            );
        }
        assert!(
            kicad.reports.captured().is_empty(),
            "{:?}",
            kicad.reports.captured()
        );

        // A stale revision is reported first: the index is checked against
        // the list the caller inspected, not one that changed since.
        let mut stale = edit("remove", 1);
        stale["expected_models_revision"] = json!("stale");
        let (_, body) = kicad.call(stale).await;
        assert_eq!(body["error"]["kind"], "stale_target", "{body:#}");
        kicad.sent();

        // The last model's own index gets past the check to KiCad.
        kicad.call(edit("remove", 0)).await;
        assert!(kicad.sent().contains(&"BeginCommit".to_string()));
    }

    /// KiCad can also answer `AS_BUSY` to the edit's commit. With a fresh
    /// readback showing the footprint unchanged, that is the same refusal.
    #[tokio::test]
    async fn kicad_busy_at_the_edit_is_editor_unavailable_when_nothing_changed() {
        let kicad = Kicad::answering(|name, _| match name {
            "GetItems" => Some(footprints()),
            "BeginCommit" => Some(kicad_reply(kiapi::common::ApiStatusCode::AsBusy, BUSY)),
            _ => None,
        })
        .await;
        let (_, inspected) = kicad
            .call(json!({ "reference": "R1", "mode": "inspect" }))
            .await;
        kicad.sent();
        let (is_error, body) = kicad
            .call(json!({
                "reference": "R1",
                "mode": "remove",
                "model_index": 0,
                "expected_models_revision": inspected["models_revision"],
            }))
            .await;
        assert!(is_error, "{body:#}");
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body:#}");
        assert!(
            body["message"].as_str().unwrap().starts_with(
                "KiCad is busy (AS_BUSY), so set_placed_footprint_models could not complete"
            ),
            "{body:#}"
        );
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body:#}");
        let sent = kicad.sent();
        assert!(sent.contains(&"BeginCommit".to_string()), "{sent:?}");
        assert!(!sent.contains(&"UpdateItems".to_string()), "{sent:?}");
        assert!(
            kicad.reports.captured().is_empty(),
            "{:?}",
            kicad.reports.captured()
        );
    }

    #[tokio::test]
    async fn busy_board_snapshot_refuses_before_checking_models() {
        let kicad = Kicad::answering(|name, _| {
            (name == "SaveDocumentToString")
                .then(|| kicad_reply(kiapi::common::ApiStatusCode::AsBusy, BUSY))
        })
        .await;
        let (is_error, body) = kicad
            .call(json!({
                "reference": "R1",
                "mode": "append",
                "model": {"path": "x.step"},
                "expected_models_revision": "any",
            }))
            .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
        assert!(body["message"].as_str().unwrap().contains(BUSY), "{body}");
        assert_eq!(body["recovery"]["mutation_outcome"], "none");
        assert_eq!(kicad.sent(), ["GetOpenDocuments", "SaveDocumentToString"]);
        assert!(kicad.reports.captured().is_empty());
    }

    #[tokio::test]
    async fn busy_transaction_requires_confirmed_rollback_and_readback_for_retry() {
        use kiapi::common::ApiStatusCode::AsBusy;
        use kiapi::common::commands::{
            BeginCommitResponse, CommitAction, EndCommit, EndCommitResponse, ItemStatus,
            ItemStatusCode, ItemUpdateResult, UpdateItemsResponse,
        };
        use kiapi::common::types::{ItemRequestStatus, Kiid};
        for (busy_at, drop_fails, readback_fails, kind) in [
            ("UpdateItems", false, false, "editor_unavailable"),
            ("EndCommit", false, false, "editor_unavailable"),
            ("EndCommit", true, false, "mutation_outcome_uncertain"),
            ("UpdateItems", true, false, "ipc_outcome_unknown"),
            ("UpdateItems", true, true, "mutation_outcome_uncertain"),
        ] {
            let drop_attempted = Cell::new(false);
            let staged = std::cell::RefCell::new(None);
            let kicad = Kicad::answering(move |name, command| {
                let busy = || kicad_reply(AsBusy, BUSY);
                Some(match name {
                    "GetItems" if drop_attempted.get() && readback_fails => busy(),
                    "GetItems" if drop_attempted.get() && drop_fails && busy_at == "EndCommit" => {
                        ok_reply(
                            &kiapi::common::commands::GetItemsResponse {
                                items: staged.take().unwrap(),
                                status: ItemRequestStatus::IrsOk as i32,
                                ..Default::default()
                            },
                            "kiapi.common.commands.GetItemsResponse",
                        )
                    }
                    "GetItems" => footprints(),
                    "BeginCommit" => ok_reply(
                        &BeginCommitResponse {
                            id: Some(Kiid {
                                value: "commit".into(),
                            }),
                        },
                        "kiapi.common.commands.BeginCommitResponse",
                    ),
                    "UpdateItems" if busy_at == name => busy(),
                    "UpdateItems" => {
                        staged.replace(Some(
                            kiapi::common::commands::UpdateItems::decode(command.value.as_slice())
                                .unwrap()
                                .items,
                        ));
                        ok_reply(
                            &UpdateItemsResponse {
                                status: ItemRequestStatus::IrsOk as i32,
                                updated_items: vec![ItemUpdateResult {
                                    status: Some(ItemStatus {
                                        code: ItemStatusCode::IscOk as i32,
                                        ..Default::default()
                                    }),
                                    ..Default::default()
                                }],
                                ..Default::default()
                            },
                            "kiapi.common.commands.UpdateItemsResponse",
                        )
                    }
                    "EndCommit" => {
                        let end = EndCommit::decode(command.value.as_slice()).unwrap();
                        match CommitAction::try_from(end.action).unwrap() {
                            CommitAction::CmaCommit if busy_at == name => busy(),
                            CommitAction::CmaDrop => {
                                let first = !drop_attempted.replace(true);
                                if first && drop_fails {
                                    busy()
                                } else {
                                    ok_reply(
                                        &EndCommitResponse {},
                                        "kiapi.common.commands.EndCommitResponse",
                                    )
                                }
                            }
                            action => panic!("unexpected commit action: {action:?}"),
                        }
                    }
                    _ => return None,
                })
            })
            .await;
            let (is_error, inspected) = kicad
                .call(json!({"reference": "R1", "mode": "inspect"}))
                .await;
            assert!(!is_error, "{inspected}");
            kicad.sent();
            let edit = json!({
                "reference": "R1",
                "mode": "remove",
                "model_index": 0,
                "expected_models_revision": inspected["models_revision"],
            });
            let (is_error, body) = kicad.call(edit.clone()).await;
            assert!(is_error, "{busy_at}: {body}");
            assert_eq!(body["error"]["kind"], kind, "{busy_at}: {body}");
            assert!(body["message"].as_str().unwrap().contains(BUSY), "{body}");
            let sent = kicad.sent();
            let sent: Vec<_> = sent.iter().map(String::as_str).collect();
            let mut expected = vec!["BeginCommit", "UpdateItems", "EndCommit"];
            if busy_at == "EndCommit" {
                expected.push("EndCommit");
            }
            expected.push("GetItems");
            assert!(sent.ends_with(&expected), "{sent:?}");
            if drop_fails {
                assert_ne!(body["recovery"]["retry_safe"], true, "{body}");
                let message = body["message"].as_str().unwrap();
                assert!(
                    !message.contains("KiCad rejected the 3D-model edit"),
                    "{body}"
                );
                if busy_at == "EndCommit" && !readback_fails {
                    assert!(
                        message.contains("matched the requested 3D-model list")
                            && message.contains("does not confirm publication or rollback")
                            && !message.contains("did not prove either"),
                        "{body}"
                    );
                }
                let reports = kicad.reports.captured();
                let expected_reports = usize::from(kind == "mutation_outcome_uncertain");
                assert_eq!(reports.len(), expected_reports, "{reports:?}");
                if expected_reports == 1 {
                    assert_eq!(reports[0].error_kind, kind);
                }
                if busy_at == "UpdateItems" && !readback_fails {
                    let mut model = inspected["models"][0]["model"].clone();
                    model["path"] = model.as_object_mut().unwrap().remove("filename").unwrap();
                    let (blocked, result) = kicad
                        .call(json!({
                            "reference":"R1", "mode":"replace", "model_index":0, "model":model,
                            "expected_models_revision": inspected["models_revision"],
                        }))
                        .await;
                    assert!(blocked, "{result}");
                    assert_eq!(result["error"]["kind"], "ipc_outcome_unknown", "{result}");
                    assert!(
                        result["message"]
                            .as_str()
                            .unwrap()
                            .contains("staged changes")
                    );
                    assert_eq!(result["recovery"]["retry_safe"], false);
                    // The next call reads the same model list before cleanup.
                    let (blocked, result) = kicad.call(edit).await;
                    assert!(blocked, "{result}");
                    assert_eq!(result["error"]["kind"], "ipc_outcome_unknown", "{result}");
                    let message = result["message"].as_str().unwrap();
                    assert!(
                        message.contains("staged changes") && !message.contains("KiCad rejected"),
                        "{message}"
                    );
                    assert_eq!(result["recovery"]["retry_safe"], false);
                    let writes: Vec<_> = kicad
                        .sent()
                        .into_iter()
                        .filter(|cmd| !cmd.starts_with("Get") && cmd != "SaveDocumentToString")
                        .collect();
                    assert_eq!(writes, ["EndCommit"]);
                    assert!(kicad.reports.captured().is_empty());
                }
            } else {
                assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
                assert_eq!(body["recovery"]["retry_safe"], true, "{body}");
                assert!(kicad.reports.captured().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn wrong_type_publish_with_old_model_readback_stays_ipc_outcome_unknown_and_reports() {
        use kiapi::common::commands::{
            BeginCommitResponse, ItemStatus, ItemStatusCode, ItemUpdateResult, UpdateItemsResponse,
        };
        use kiapi::common::types::{ItemRequestStatus, Kiid};
        let kicad = Kicad::answering(|name, _| {
            Some(match name {
                "GetItems" => footprints(),
                "BeginCommit" => ok_reply(
                    &BeginCommitResponse {
                        id: Some(Kiid {
                            value: "commit".into(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                ),
                "UpdateItems" => ok_reply(
                    &UpdateItemsResponse {
                        status: ItemRequestStatus::IrsOk as i32,
                        updated_items: vec![ItemUpdateResult {
                            status: Some(ItemStatus {
                                code: ItemStatusCode::IscOk as i32,
                                ..Default::default()
                            }),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                ),
                "EndCommit" => ok_reply(
                    &kiapi::common::commands::GetVersionResponse::default(),
                    "kiapi.common.commands.GetVersionResponse",
                ),
                _ => return None,
            })
        })
        .await;
        let (is_error, inspected) = kicad
            .call(json!({"reference": "R1", "mode": "inspect"}))
            .await;
        assert!(!is_error, "{inspected}");
        let (is_error, body) = kicad
            .call(json!({
                "reference": "R1",
                "mode": "remove",
                "model_index": 0,
                "expected_models_revision": inspected["models_revision"],
            }))
            .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
        assert_eq!(body["recovery"]["retry_safe"], false, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains("publish reply did not carry")
                && !message.contains("KiCad rejected the 3D-model edit"),
            "{body}"
        );
        let reports = kicad.reports.captured();
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].error_kind, "ipc_outcome_unknown");
    }
}
