//! #312 end to end: the served `apply_specctra_ses` writes the candidate in
//! another directory, and its DRC still runs under the source project's
//! custom rules and netclasses.
use super::*;

use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::{
    ItemStore, item_responder, spawn_kicad_holding_board_with_reply_override,
    spawn_kicad_holding_items,
};
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::{IpcEffectiveRoutingRules, IpcRoutingRules};
use std::sync::{Arc, Mutex};

const SAVED: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
const RULES: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n";
/// A session that repeats a point, as Freerouting 2.6.0 does (#2115).
const SES: &str = r#"(session board
  (base_design board)
  (placement
    (resolution um 10)
    (component copperpour_image_R1 (place R1 1000000 -500000 front 0))
    (component copperpour_image_R2 (place R2 1100000 -500000 front 0))
  )
  (was_is)
  (routes
    (resolution um 10)
    (parser (host_cad KiCad) (host_version 10.0.5))
    (library_out
      (padstack copperpour_via_0001
        (shape (circle F.Cu 6000 0 0))
        (shape (circle B.Cu 6000 0 0))
        (attach off)
      )
    )
    (network_out
      (net GND
        (wire (path F.Cu 2500 995000 -500000 1050000 -500000 1050000 -500000 1050000 -510000))
        (via copperpour_via_0001 1050000 -510000 (net GND) (type protect))
      )
    )
  )
)"#;

fn routing_rules() -> IpcEffectiveRoutingRules {
    ["GND", "VCC"]
        .into_iter()
        .map(|net| {
            (
                net.to_string(),
                IpcRoutingRules {
                    class_name: "Default".to_string(),
                    constituents: vec!["Default".to_string()],
                    track_width_mm: Some(0.25),
                    clearance_mm: Some(0.2),
                    via_diameter_mm: Some(0.6),
                    via_drill_mm: Some(0.3),
                },
            )
        })
        .collect()
}

use copperpour_tool_api::test_support::result_json as response_json;

/// What one served `apply_specctra_ses` call returned and what kicad-cli
/// was given.
struct Applied {
    result: CallToolResult,
    body: serde_json::Value,
    reports: usize,
    /// The board path kicad-cli checked, and the rules beside it.
    checked: Option<std::path::PathBuf>,
    rules: Option<String>,
    writes: Vec<String>,
    candidate_written: bool,
}

#[derive(Clone, Copy)]
enum ItemFailure {
    None,
    Create,
    Cleanup {
        acknowledge_drop: bool,
    },
    /// KiCad answers `AS_BUSY` to everything but the board lookup.
    Busy,
    BusyBegin,
    PendingDrop,
    MissingBeginId,
    MissingCleanupReply,
    MissingPreflightRead,
    MissingPublishedRead,
    /// KiCad serves the live board as text that does not parse.
    UnreadableBoard,
}

/// Serves `apply_specctra_ses` on a source project whose `.kicad_dru`
/// holds `rules`, the candidate written in another directory, with
/// `extra` merged into the arguments.
async fn apply_in_project(rules: &str, extra: serde_json::Value) -> Applied {
    apply_with_item_failure(rules, extra, ItemFailure::None).await
}

async fn apply_with_item_failure(
    rules: &str,
    extra: serde_json::Value,
    failure: ItemFailure,
) -> Applied {
    apply_in_project_with_report_and_failure(
        rules,
        extra,
        r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
        failure,
    )
    .await
}

async fn apply_in_project_with_report(
    rules: &str,
    extra: serde_json::Value,
    drc_report_json: &str,
) -> Applied {
    apply_in_project_with_report_and_failure(rules, extra, drc_report_json, ItemFailure::None).await
}

async fn apply_in_project_with_report_and_failure(
    rules: &str,
    extra: serde_json::Value,
    drc_report_json: &str,
    failure: ItemFailure,
) -> Applied {
    apply_with_manifest_edit(rules, extra, drc_report_json, failure, |_| {}).await
}

/// Serves `apply_specctra_ses` as [`apply_in_project`] does, with `edit`
/// applied to the exported reverse manifest first.
async fn apply_with_manifest_edit(
    rules: &str,
    extra: serde_json::Value,
    drc_report_json: &str,
    failure: ItemFailure,
    edit: fn(&mut serde_json::Value),
) -> Applied {
    serve_with_manifest_edit(
        "apply_specctra_ses",
        rules,
        Some(rules),
        extra,
        drc_report_json,
        failure,
        edit,
        true,
    )
    .await
}

/// Serves `tool` (`plan_specctra_ses_import` or `apply_specctra_ses`) as
/// [`apply_with_manifest_edit`] does, with the project's rules file
/// replaced by `rules_at_call` (or removed, for `None`) after the export.
/// With `schematic`, the project has a root schematic beside the board,
/// so the canned empty parity array reads as a checked zero.
#[allow(clippy::too_many_arguments)]
async fn serve_with_manifest_edit(
    tool: &str,
    rules: &str,
    rules_at_call: Option<&str>,
    extra: serde_json::Value,
    drc_report_json: &str,
    failure: ItemFailure,
    edit: fn(&mut serde_json::Value),
    schematic: bool,
) -> Applied {
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let seen = tempfile::tempdir().unwrap();
    let board = project.path().join("board.kicad_pcb");
    std::fs::write(&board, SAVED).unwrap();
    std::fs::write(board.with_extension("kicad_dru"), rules).unwrap();
    std::fs::write(board.with_extension("kicad_pro"), "{}").unwrap();
    if schematic {
        // kicad-cli is a stub here: only the file's presence matters.
        std::fs::write(board.with_extension("kicad_sch"), "").unwrap();
    }
    let board = board.canonicalize().unwrap();
    let export = crate::specctra::export_dsn(&board, SAVED, &routing_rules()).unwrap();
    let manifest = elsewhere.path().join("board.dsn.copperpour.json");
    let ses = elsewhere.path().join("board.ses");
    let mut manifest_json: serde_json::Value = serde_json::from_str(&export.manifest).unwrap();
    edit(&mut manifest_json);
    std::fs::write(&manifest, manifest_json.to_string()).unwrap();
    std::fs::write(&ses, SES).unwrap();
    match rules_at_call {
        Some(text) => std::fs::write(board.with_extension("kicad_dru"), text).unwrap(),
        None => std::fs::remove_file(board.with_extension("kicad_dru")).unwrap(),
    }
    let candidate = elsewhere.path().join("board.freerouted.kicad_pcb");
    let report_file = seen.path().join("drc-report.json");
    std::fs::write(&report_file, drc_report_json).unwrap();

    // Records the board path it was given and the rules beside it, then
    // copies the canned DRC report.
    let cli = cli::test_support::write_script(
        seen.path(),
        "drc-candidate-probe",
        &format!(
            "#!/bin/sh\nprev=\nfor a; do [ \"$prev\" = --output ] && out=\"$a\"; prev=\"$a\"; last=\"$a\"; done\n\
                 printf '%s' \"$last\" > '{seen}/board'\n\
                 cp \"${{last%.kicad_pcb}}.kicad_dru\" '{seen}/rules' 2>/dev/null\n\
                 cp '{report}' \"$out\"\nexit 0\n",
            seen = seen.path().display(),
            report = report_file.display(),
        ),
        "@exit /b 1\r\n",
    );

    let store = Arc::new(Mutex::new(ItemStore::default()));
    let writes = Arc::new(Mutex::new(Vec::new()));
    let observed_writes = writes.clone();
    let respond = item_responder(
        vec!["", "GND", "VCC"],
        store.clone(),
        |_| {},
        move |command, held| {
            use copperpour_ipc::builders::pack_any;
            use kiapi::common::{commands as cmd, types::ItemRequestStatus};
            let name = command.type_url.rsplit('.').next().unwrap();
            match name {
                "BeginCommit" | "CreateItems" | "DeleteItems" => {
                    observed_writes.lock().unwrap().push(name.to_string());
                }
                "EndCommit" => {
                    let request = cmd::EndCommit::decode(command.value.as_slice()).unwrap();
                    observed_writes
                        .lock()
                        .unwrap()
                        .push(request.action().as_str_name().into());
                    if request.action() == cmd::CommitAction::CmaDrop
                        && matches!(
                            failure,
                            ItemFailure::Create
                                | ItemFailure::Cleanup {
                                    acknowledge_drop: false
                                }
                        )
                    {
                        return Some(pack_any(
                            &cmd::EndCommitResponse {},
                            "test.UnrelatedResponse",
                        ));
                    }
                }
                _ => {}
            }
            if name == "BeginCommit" && matches!(failure, ItemFailure::MissingBeginId) {
                return Some(pack_any(
                    &cmd::BeginCommitResponse::default(),
                    "kiapi.common.commands.BeginCommitResponse",
                ));
            }
            if name == "CreateItems" && matches!(failure, ItemFailure::Create) {
                let request = cmd::CreateItems::decode(command.value.as_slice()).unwrap();
                assert!(request.items.len() > 1);
                return Some(pack_any(
                    &cmd::CreateItemsResponse {
                        status: ItemRequestStatus::IrsOk as i32,
                        created_items: request
                            .items
                            .into_iter()
                            .enumerate()
                            .map(|(i, item)| {
                                let code = if i == 1 {
                                    cmd::ItemStatusCode::IscInvalidData
                                } else {
                                    cmd::ItemStatusCode::IscOk
                                };
                                cmd::ItemCreationResult {
                                    status: Some(cmd::ItemStatus {
                                        code: code as i32,
                                        error_message: String::new(),
                                    }),
                                    item: (i != 1).then_some(item),
                                }
                            })
                            .collect(),
                        ..Default::default()
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                ));
            }
            if matches!(
                failure,
                ItemFailure::Cleanup { .. } | ItemFailure::MissingCleanupReply
            ) && held.creates != 0
            {
                if name == "GetItems" {
                    return Some(prost_types::Any {
                        type_url: "type.googleapis.com/kiapi.common.commands.GetItemsResponse"
                            .into(),
                        value: vec![0xff],
                    });
                }
                if name == "DeleteItems" {
                    let request = cmd::DeleteItems::decode(command.value.as_slice()).unwrap();
                    assert_eq!(request.item_ids.len(), 3);
                    return Some(pack_any(
                        &cmd::DeleteItemsResponse {
                            status: ItemRequestStatus::IrsOk as i32,
                            deleted_items: request
                                .item_ids
                                .into_iter()
                                .enumerate()
                                .map(|(i, id)| {
                                    let status = if i == 1 {
                                        cmd::ItemDeletionStatus::IdsImmutable
                                    } else {
                                        cmd::ItemDeletionStatus::IdsOk
                                    };
                                    cmd::ItemDeletionResult {
                                        id: Some(id),
                                        status: status as i32,
                                    }
                                })
                                .collect(),
                            ..Default::default()
                        },
                        "kiapi.common.commands.DeleteItemsResponse",
                    ));
                }
            }
            if !command.type_url.ends_with("SaveDocumentToString") {
                return None;
            }
            // The live board, with the routed items once they exist.
            let contents = if matches!(failure, ItemFailure::UnreadableBoard) {
                "(kicad_pcb".to_string()
            } else if held.items.is_empty() {
                SAVED.to_string()
            } else {
                format!("{SAVED}\n")
            };
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::SavedDocumentResponse {
                    contents,
                    document: None,
                },
                "kiapi.common.commands.SavedDocumentResponse",
            ))
        },
    );
    use crate::tools::pcb_routing_items::tests::{busy_reply, leave_busy_drop};
    let busy_drop = std::cell::Cell::new(matches!(failure, ItemFailure::PendingDrop));
    let cleanup = writes.clone();
    let server = spawn_kicad_holding_board_with_reply_override(
        &board,
        Vec::new(),
        move |command| {
            let name = &command.type_url;
            if name.ends_with("GetItems")
                && (matches!(failure, ItemFailure::MissingPreflightRead)
                    || (matches!(failure, ItemFailure::MissingPublishedRead)
                        && store.lock().unwrap().creates != 0))
            {
                return Some(kiapi::common::ApiResponse::default());
            }
            if name.ends_with("BeginCommit") {
                let mut sent = cleanup.lock().unwrap();
                if matches!(failure, ItemFailure::BusyBegin) {
                    sent.push("BeginCommit".into());
                    return Some(busy_reply());
                }
                if matches!(failure, ItemFailure::MissingCleanupReply) && !sent.is_empty() {
                    sent.push("BeginCommit".into());
                    return Some(kiapi::common::ApiResponse::default());
                }
            }
            ((matches!(failure, ItemFailure::Busy) && !name.ends_with("GetOpenDocuments"))
                || (name.ends_with("EndCommit") && busy_drop.replace(false)))
            .then(busy_reply)
        },
        respond,
    );
    if matches!(failure, ItemFailure::PendingDrop) {
        leave_busy_drop(&server, &board);
        writes.lock().unwrap().clear();
    }
    let handler = crate::test_handler(ServerConfig {
        kicad_cli: cli.to_string_lossy().into_owned(),
        kicad_binary: String::new(),
        ipc_address: server.address().to_string(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: false,
        eager_toolsets: true,
    })
    .await
    .unwrap();
    let reporter = crate::test_support::RecordingCaptureSink::install(&handler);
    let mut args = json!({
        "board": board,
        "ses_path": ses,
        "manifest_path": manifest,
    });
    if tool == "apply_specctra_ses" {
        args["candidate_output_path"] = json!(candidate);
    }
    if let serde_json::Value::Object(extra) = extra {
        args.as_object_mut().unwrap().extend(extra);
    }
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 589,
            "method": "tools/call",
            "params": {"name": tool, "arguments": args},
        }))
        .await
        .unwrap();
    let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
    let body = response_json(&result);
    let checked = std::fs::read_to_string(seen.path().join("board"))
        .ok()
        .map(std::path::PathBuf::from);
    let rules_seen = std::fs::read_to_string(seen.path().join("rules")).ok();
    if !result.is_error && tool == "apply_specctra_ses" {
        assert!(candidate.is_file(), "the candidate stays");
    } else if !matches!(failure, ItemFailure::None) {
        assert!(!candidate.exists());
    }
    assert_eq!(std::fs::read_to_string(&board).unwrap(), SAVED);
    assert_eq!(
        std::fs::read_to_string(board.with_extension("kicad_dru")).ok(),
        rules_at_call.map(str::to_string),
        "the project's rules are never written"
    );
    let writes = writes.lock().unwrap().clone();
    Applied {
        result,
        body,
        reports: reporter.captured().len(),
        checked,
        rules: rules_seen,
        writes,
        candidate_written: candidate.exists(),
    }
}

/// The segment of no length is not created, and both tools say so (#2115).
#[tokio::test]
async fn ses_plan_and_apply_report_the_segment_they_drop() {
    for tool in ["plan_specctra_ses_import", "apply_specctra_ses"] {
        let served = serve_with_manifest_edit(
            tool,
            RULES,
            Some(RULES),
            json!({}),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::None,
            |_| {},
            true,
        )
        .await;
        let body = &served.body;
        assert!(!served.result.is_error, "{tool}: {body}");
        assert_eq!(body["track_count"], 2, "{tool}: {body}");
        assert_eq!(body["dropped_track_count"], 1, "{tool}: {body}");
        if tool == "plan_specctra_ses_import" {
            assert_eq!(
                body["dropped_tracks"],
                json!([{"net_name": "GND", "layer": "F.Cu", "width_mm": 0.25,
                    "x1_mm": 105.0, "y1_mm": 50.0, "x2_mm": 105.0, "y2_mm": 50.0}])
            );
        } else {
            // Two tracks and the via.
            assert_eq!(body["created_count"], 3, "{body}");
        }
    }
}

/// A candidate folder that takes no file is refused before the import, which
/// would otherwise be committed and then deleted again.
#[tokio::test]
async fn a_candidate_folder_that_takes_no_file_is_refused_before_the_import() {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir().unwrap();
    std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root writes to a folder whatever its permission bits say.
    if std::fs::write(folder.path().join("probe"), "").is_ok() {
        return;
    }
    let candidate = folder.path().join("candidate.kicad_pcb");
    let applied = apply_in_project(RULES, json!({ "candidate_output_path": candidate })).await;
    assert!(applied.result.is_error);
    let body = &applied.body;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "candidate_output_path");
    let message = body["message"].as_str().unwrap();
    assert!(message.ends_with("Nothing was imported."), "{message}");
    assert_eq!(applied.reports, 0, "{body}");
    assert!(applied.writes.is_empty(), "{:?}", applied.writes);
}

/// KiCad answering `AS_BUSY` before the import took any change is
/// `plan_blocked` for the tool, with nothing sent to write (#1282).
#[tokio::test]
async fn a_busy_kicad_blocks_the_ses_plan_and_apply() {
    for tool in ["plan_specctra_ses_import", "apply_specctra_ses"] {
        let applied = serve_with_manifest_edit(
            tool,
            RULES,
            Some(RULES),
            json!({}),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::Busy,
            |_| {},
            true,
        )
        .await;
        assert!(applied.result.is_error, "{tool}");
        assert_eq!(
            applied.body["error"]["kind"], "plan_blocked",
            "{}",
            applied.body
        );
        assert_eq!(applied.body["error"]["operation"], tool);
        assert!(
            applied.body["message"]
                .as_str()
                .unwrap()
                .starts_with("KiCad is busy (AS_BUSY), so nothing was applied: "),
            "{}",
            applied.body
        );
        assert_eq!(applied.body["recovery"]["mutation_outcome"], "none");
        assert_eq!(applied.reports, 0, "{tool}: {}", applied.body);
        assert!(applied.writes.is_empty(), "{tool}");
        assert!(applied.checked.is_none(), "{tool}");
    }
    let applied = apply_with_item_failure(RULES, json!({}), ItemFailure::BusyBegin).await;
    assert!(applied.result.is_error);
    assert_eq!(applied.writes, ["BeginCommit"]);
    assert_eq!(applied.body["error"]["kind"], "plan_blocked");
    assert!(
        applied.body["message"]
            .as_str()
            .unwrap()
            .contains("AS_BUSY")
    );
    assert_eq!(applied.reports, 0);
}

#[tokio::test]
async fn ses_import_distinguishes_a_blocked_plan_from_a_lost_commit_id() {
    for (failure, writes, diagnostic, reports) in [
        (
            ItemFailure::PendingDrop,
            vec!["CMA_DROP"],
            "staged changes",
            0,
        ),
        (
            ItemFailure::MissingBeginId,
            vec!["BeginCommit"],
            "without a commit identifier",
            1,
        ),
        (
            ItemFailure::MissingCleanupReply,
            vec!["BeginCommit", "CreateItems", "CMA_COMMIT", "BeginCommit"],
            "compensating deletion also failed",
            1,
        ),
    ] {
        let applied = apply_with_item_failure(RULES, json!({}), failure).await;
        assert!(applied.result.is_error, "{}", applied.body);
        assert_eq!(applied.writes, writes);
        assert!(applied.checked.is_none() && !applied.candidate_written);
        assert_eq!(
            applied.body["error"]["kind"], "ipc_outcome_unknown",
            "{}",
            applied.body
        );
        assert_eq!(applied.body["recovery"]["retry_safe"], false);
        assert!(
            applied.body["message"]
                .as_str()
                .unwrap()
                .contains(diagnostic),
            "{}",
            applied.body
        );
        assert_eq!(applied.reports, reports);
    }
}

#[tokio::test]
async fn ses_read_failures_before_import_and_after_verified_restoration_are_reported() {
    for (failure, writes, diagnostic) in [
        (
            ItemFailure::MissingPreflightRead,
            vec![],
            "missing its status",
        ),
        (
            ItemFailure::MissingPublishedRead,
            vec![
                "BeginCommit",
                "CreateItems",
                "CMA_COMMIT",
                "BeginCommit",
                "DeleteItems",
                "CMA_COMMIT",
            ],
            "compensating deletion restored the pre-import board",
        ),
    ] {
        let applied = apply_with_item_failure(RULES, json!({}), failure).await;
        assert!(applied.result.is_error, "{}", applied.body);
        assert_eq!(applied.writes, writes);
        assert!(applied.checked.is_none() && !applied.candidate_written);
        assert_eq!(
            applied.body["error"]["kind"], "handler_error",
            "{}",
            applied.body
        );
        let message = applied.body["message"].as_str().unwrap();
        assert!(
            message.contains("GetItems") && message.contains(diagnostic),
            "{message}"
        );
        assert_eq!(applied.reports, 1);
    }
}

#[tokio::test]
async fn ses_create_rejection_with_unconfirmed_drop_keeps_item_evidence() {
    let applied = apply_with_item_failure(RULES, json!({}), ItemFailure::Create).await;
    assert!(applied.result.is_error);
    assert!(applied.checked.is_none());
    assert_eq!(applied.writes, ["BeginCommit", "CreateItems", "CMA_DROP"]);
    assert_eq!(applied.body["error"]["kind"], "ipc_outcome_unknown");
    let evidence = &applied.body["recovery"]["evidence"];
    assert_eq!(evidence["rollback"], "unconfirmed");
    assert_eq!(evidence["rejected_items"][0]["reply_index"], 1);
    assert_eq!(evidence["rejected_items"][0]["status"], "ISC_INVALID_DATA");
}

#[tokio::test]
async fn ses_cleanup_drop_does_not_prove_that_the_import_was_rolled_back() {
    for acknowledge_drop in [true, false] {
        let applied =
            apply_with_item_failure(RULES, json!({}), ItemFailure::Cleanup { acknowledge_drop })
                .await;
        assert!(applied.result.is_error);
        assert!(applied.checked.is_none());
        assert_eq!(
            applied.writes,
            [
                "BeginCommit",
                "CreateItems",
                "CMA_COMMIT",
                "BeginCommit",
                "DeleteItems",
                "CMA_DROP",
            ]
        );
        assert_eq!(applied.body["error"]["kind"], "ipc_outcome_unknown");
        let recovery = &applied.body["recovery"];
        assert_eq!(recovery["mutation_outcome"], "unknown");
        let reason = recovery["evidence"]["reason"].as_str().unwrap();
        assert!(
                reason.contains("Failed to decode protobuf Any body: failed to decode Protobuf message: invalid varint"),
                "{reason}"
            );
        let cleanup = &recovery["evidence"]["compensating_deletion"];
        assert_eq!(
            cleanup["rollback"],
            if acknowledge_drop {
                "confirmed"
            } else {
                "unconfirmed"
            }
        );
        assert_eq!(
            cleanup["rejected_items"],
            json!([{"kiid": "created-2", "status": "IDS_IMMUTABLE"}])
        );
        assert_eq!(
            cleanup["reported_deleted_kiids"],
            json!(["created-1", "created-3"])
        );
    }
}

/// #75: a manifest that records custom rules is refused before any
/// route transaction, candidate or DRC, with the reason that the rules
/// never reached the router: `malformed_file` on the manifest, not
/// reported (#1621).
#[tokio::test]
async fn a_manifest_recording_custom_rules_is_refused_before_apply() {
    let applied = apply_with_manifest_edit(
        RULES,
        json!({}),
        r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
        ItemFailure::None,
        |manifest| manifest["supported_profile"]["custom_rules"] = true.into(),
    )
    .await;
    let body = &applied.body;
    assert!(applied.result.is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    let path = body["error"]["path"].as_str().unwrap();
    assert!(path.ends_with("board.dsn.copperpour.json"), "{body}");
    assert_eq!(applied.reports, 0, "{body}");
    for text in [&body["message"], &body["error"]["reason"]] {
        let text = text.as_str().unwrap();
        assert!(
            text.contains(
                "custom DRC rules are not carried to the router, so Copperpour cannot \
                     vouch for routes against them: the manifest records custom rules"
            ),
            "{body}"
        );
        assert!(!text.contains("routing profile"), "{body}");
    }
    assert!(applied.writes.is_empty(), "{:?}", applied.writes);
    assert!(!applied.candidate_written);
    assert!(applied.checked.is_none(), "kicad-cli never ran");
}

/// A manifest that names a padstack twice, and a session that does not
/// parse, are `malformed_file` on that file for the plan and the apply,
/// before any route transaction, candidate or DRC, and neither is
/// reported (#1621).
#[tokio::test]
async fn a_malformed_manifest_or_session_is_malformed_file_on_that_file() {
    let dir = tempfile::tempdir().unwrap();
    let broken = dir.path().join("broken.ses");
    std::fs::write(&broken, "(session board").unwrap();
    for tool in ["plan_specctra_ses_import", "apply_specctra_ses"] {
        let repeated = serve_with_manifest_edit(
            tool,
            RULES,
            Some(RULES),
            json!({}),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::None,
            |manifest| manifest["padstacks"][1]["name"] = manifest["padstacks"][0]["name"].clone(),
            true,
        )
        .await;
        let body = &repeated.body;
        assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
        let path = body["error"]["path"].as_str().unwrap();
        assert!(
            path.ends_with("board.dsn.copperpour.json"),
            "{tool}: {body}"
        );
        assert_eq!(
            body["error"]["reason"], "manifest contains an empty or duplicate padstack name",
            "{tool}: {body}"
        );

        let unparsed = serve_with_manifest_edit(
            tool,
            RULES,
            Some(RULES),
            json!({ "ses_path": broken }),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::None,
            |_| {},
            true,
        )
        .await;
        let body = &unparsed.body;
        assert_eq!(body["error"]["kind"], "malformed_file", "{tool}: {body}");
        assert_eq!(body["error"]["path"], broken.display().to_string());
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(reason.starts_with("parse Specctra SES: "), "{tool}: {body}");

        for served in [repeated, unparsed] {
            let body = &served.body;
            assert!(served.result.is_error, "{tool}: {body}");
            let message = body["message"].as_str().unwrap();
            assert!(
                message.starts_with("Specctra SES import refused: "),
                "{tool}: {body}"
            );
            assert_eq!(served.reports, 0, "{tool}: {body}");
            assert!(served.writes.is_empty(), "{tool}: {:?}", served.writes);
            assert!(!served.candidate_written, "{tool}");
            assert!(served.checked.is_none(), "{tool}: kicad-cli never ran");
        }
    }
}

/// A live board KiCad serves that does not parse is no refusal of an
/// input: it stays `handler_error`, reported, for the plan and the apply
/// (#1621).
#[tokio::test]
async fn an_unreadable_live_board_stays_a_reported_handler_error() {
    for tool in ["plan_specctra_ses_import", "apply_specctra_ses"] {
        let served = serve_with_manifest_edit(
            tool,
            RULES,
            Some(RULES),
            json!({}),
            r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
            ItemFailure::UnreadableBoard,
            |_| {},
            true,
        )
        .await;
        let body = &served.body;
        assert!(served.result.is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{tool}: {body}");
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("parse KiCad board for locked-routing inventory"),
            "{tool}: {body}"
        );
        assert_eq!(served.reports, 1, "{tool}: {body}");
        assert!(served.writes.is_empty(), "{tool}: {:?}", served.writes);
        assert!(served.checked.is_none(), "{tool}: kicad-cli never ran");
    }
}

/// Pad-only custom rules, as `export_specctra_dsn` accepts them.
const PAD_ONLY_RULES: &str = "(version 1)\n(rule \"jlc_silk_to_pad\"\n\t(condition \"A.Type == 'Pad'\")\n\t(constraint silk_clearance (min 0.15mm)))\n";

/// The manifest edit `export_specctra_dsn` makes when it accepts
/// `PAD_ONLY_RULES`.
fn record_pad_only_rules(manifest: &mut serde_json::Value) {
    manifest["router_invariant_rules"] = json!({
        "rules_sha256": crate::hex::sha256_hex(PAD_ONLY_RULES.as_bytes()),
        "rules": ["jlc_silk_to_pad"],
    });
}

/// Serves `tool` on a project whose export accepted `PAD_ONLY_RULES`,
/// with the rules file as `rules_at_call` by then.
async fn serve_pad_only(tool: &str, rules_at_call: Option<&str>) -> Applied {
    serve_with_manifest_edit(
        tool,
        PAD_ONLY_RULES,
        rules_at_call,
        json!({}),
        r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
        ItemFailure::None,
        record_pad_only_rules,
        true,
    )
    .await
}

/// With the rules file the export hashed, the session plans, applies,
/// and the candidate DRC still runs under that rules file.
#[tokio::test]
async fn recorded_pad_only_rules_plan_and_apply_with_the_full_candidate_drc() {
    let planned = serve_pad_only("plan_specctra_ses_import", Some(PAD_ONLY_RULES)).await;
    assert!(!planned.result.is_error, "{}", planned.body);
    assert!(planned.writes.is_empty(), "{:?}", planned.writes);

    let applied = serve_pad_only("apply_specctra_ses", Some(PAD_ONLY_RULES)).await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["drc"]["project_rules_applied"], true, "{body}");
    assert_eq!(
        applied.rules.as_deref(),
        Some(PAD_ONLY_RULES),
        "the candidate DRC reads the rules the export accepted"
    );
}

/// A rules file changed since the export, or gone, refuses the plan and
/// the apply before any route transaction, candidate or DRC: `stale_target`
/// on the board, not reported (#1621).
#[tokio::test]
async fn recorded_pad_only_rules_refuse_a_changed_or_missing_rules_file() {
    let changed = format!("{PAD_ONLY_RULES}(rule \"wide\" (constraint clearance (min 0.3mm)))\n");
    for tool in ["plan_specctra_ses_import", "apply_specctra_ses"] {
        for rules_at_call in [Some(changed.as_str()), None] {
            let served = serve_pad_only(tool, rules_at_call).await;
            let body = &served.body;
            assert!(served.result.is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "stale_target", "{tool}: {body}");
            let target = body["error"]["target"].as_str().unwrap();
            assert!(target.ends_with("board.kicad_pcb"), "{tool}: {body}");
            assert_eq!(served.reports, 0, "{tool}: {body}");
            for text in [&body["message"], &body["error"]["reason"]] {
                let text = text.as_str().unwrap();
                assert!(
                    text.contains(
                        "changed or is gone since the export, which accepted only rules \
                             [jlc_silk_to_pad]"
                    ),
                    "{tool}: {body}"
                );
            }
            assert!(served.writes.is_empty(), "{tool}: {:?}", served.writes);
            assert!(!served.candidate_written, "{tool}");
            assert!(served.checked.is_none(), "{tool}: kicad-cli never ran");
        }
    }
}

/// A rules file a route can break, as `export_specctra_dsn` records it for
/// `route_specctra_dsn` to hand to Freerouting.
const ROUTER_RULES: &str = "(version 1)\n(rule \"wide\"\n\t(constraint clearance (min 0.3mm)))\n";

/// With the rules file the export recorded for the router, the session
/// applies, and the candidate DRC still runs under that rules file.
#[tokio::test]
async fn recorded_router_rules_apply_with_the_full_candidate_drc() {
    let applied = serve_with_manifest_edit(
        "apply_specctra_ses",
        ROUTER_RULES,
        Some(ROUTER_RULES),
        json!({}),
        r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
        ItemFailure::None,
        |manifest| {
            manifest["custom_rules_for_router"] = json!({
                "rules_sha256": crate::hex::sha256_hex(ROUTER_RULES.as_bytes()),
                "rules": ["wide"],
            });
        },
        true,
    )
    .await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["drc"]["project_rules_applied"], true, "{body}");
    assert_eq!(
        applied.rules.as_deref(),
        Some(ROUTER_RULES),
        "the candidate DRC reads the rules the export recorded"
    );
}

#[tokio::test]
async fn the_candidate_drc_runs_under_the_source_projects_rules() {
    let applied = apply_in_project(RULES, json!({})).await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["drc"]["project_rules_applied"], true, "{body}");
    assert_eq!(body["drc"]["creepage_skipped"], false, "{body}");
    // No zone on the board: nothing to refill.
    assert_eq!(
        body["zone_refill"],
        json!({"required": false, "zones": [], "remedy": null}),
        "{body}"
    );

    let checked = applied.checked.expect("kicad-cli ran");
    assert_eq!(
        checked.file_name().unwrap(),
        "board.kicad_pcb",
        "kicad-cli checks the candidate under the source board's name: {}",
        checked.display()
    );
    assert_eq!(
        applied.rules.unwrap_or_default(),
        RULES,
        "the candidate DRC reads the source project's custom rules"
    );
}

/// `skip_creepage` end to end: the candidate DRC reads the project's
/// rules without the creepage constraints, every other rule kept, and
/// the response says so.
#[tokio::test]
async fn skip_creepage_leaves_out_only_the_projects_creepage() {
    const WITH_CREEPAGE: &str = "(version 1)\n(rule \"mains\"\n\t(constraint clearance (min 40mm)))\n(rule \"hv\"\n\t(constraint creepage (min 8mm)))\n";
    let applied = apply_in_project(WITH_CREEPAGE, json!({"skip_creepage": true})).await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["drc"]["project_rules_applied"], true, "{body}");
    assert_eq!(body["drc"]["creepage_skipped"], true, "{body}");
    let rules = applied.rules.expect("kicad-cli saw rules");
    assert!(
        rules.contains("(constraint clearance (min 40mm))"),
        "{rules}"
    );
    assert!(!rules.contains("creepage"), "{rules}");

    let applied = apply_in_project(WITH_CREEPAGE, json!({"skip_creepage": false})).await;
    assert_eq!(
        applied.body["drc"]["creepage_skipped"], false,
        "{}",
        applied.body
    );
    assert_eq!(applied.rules.as_deref(), Some(WITH_CREEPAGE));
}

#[tokio::test]
async fn warning_only_drc_is_clean_and_lists_the_warning() {
    let report = json!({
        "violations": [{
            "type": "via_dangling",
            "severity": "warning",
            "description": "Via connected on one layer only",
            "items": [{
                "description": "Via [GND] on F.Cu - B.Cu",
                "pos": { "x": 12.5, "y": 8.0 },
                "uuid": "11111111-1111-1111-1111-111111111111"
            }]
        }],
        "unconnected_items": [],
        "schematic_parity": []
    })
    .to_string();
    let applied = apply_in_project_with_report(RULES, json!({}), &report).await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["drc"]["clean"], true, "{body}");
    assert_eq!(body["drc"]["schematic_parity_violations"], 0, "{body}");
    assert_eq!(
        body["drc"].get("schematic_parity_diagnostic"),
        Some(&json!(null)),
        "{body}"
    );
    assert_eq!(body["drc"]["errors"], 0, "{body}");
    assert_eq!(body["drc"]["warnings"], 1, "{body}");
    assert_eq!(body["drc"]["violations"], 1, "{body}");
    assert_eq!(body["drc"]["shown"], 1, "{body}");
    assert_eq!(body["drc"]["truncated"], false, "{body}");
    assert_eq!(body["drc"]["findings"][0]["rule"], "via_dangling", "{body}");
    assert_eq!(body["drc"]["findings"][0]["severity"], "warning", "{body}");
    assert_eq!(
        body["drc"]["findings"][0]["pos"],
        json!({ "x": 12.5, "y": 8.0 }),
        "{body}"
    );
    assert_eq!(
        body["drc"]["findings"][0]["items"].as_array().map(Vec::len),
        Some(1),
        "{body}"
    );
}

/// #1373: without a schematic beside the board, kicad-cli writes an empty
/// parity array without comparing anything. The import still succeeds;
/// its DRC is not clean and says that parity did not run.
#[tokio::test]
async fn parity_that_did_not_run_is_null_and_not_clean() {
    let applied = serve_with_manifest_edit(
        "apply_specctra_ses",
        RULES,
        Some(RULES),
        json!({}),
        r#"{"violations":[],"unconnected_items":[],"schematic_parity":[]}"#,
        ItemFailure::None,
        |_| {},
        false,
    )
    .await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["success"], true, "{body}");
    assert_eq!(body["drc"]["clean"], false, "{body}");
    assert_eq!(
        body["drc"].get("schematic_parity_violations"),
        Some(&json!(null)),
        "{body}"
    );
    let diagnostic = body["drc"]["schematic_parity_diagnostic"]
        .as_str()
        .unwrap_or_else(|| panic!("{body}"));
    assert!(
        diagnostic.contains("did not run the schematic parity test"),
        "{body}"
    );
}

#[tokio::test]
async fn error_drc_is_not_clean_and_lists_errors_before_warnings() {
    let report = json!({
            "violations": [
                {
                    "type": "via_dangling",
                    "severity": "warning",
                    "description": "Via connected on one layer only",
                    "items": [{
                        "description": "Via [GND] on F.Cu - B.Cu",
                        "pos": { "x": 12.5, "y": 8.0 },
                        "uuid": "11111111-1111-1111-1111-111111111111"
                    }]
                },
                {
                    "type": "clearance",
                    "severity": "error",
                    "description": "Clearance violation (netclass 'Default' clearance 0.2000 mm; actual 0.1200 mm)",
                    "items": [{
                        "description": "Track [VCC] on F.Cu",
                        "pos": { "x": 20.0, "y": 10.0 },
                        "uuid": "22222222-2222-2222-2222-222222222222"
                    }]
                }
            ],
            "unconnected_items": [],
            "schematic_parity": []
        })
        .to_string();
    let applied = apply_in_project_with_report(RULES, json!({}), &report).await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["drc"]["clean"], false, "{body}");
    assert_eq!(body["drc"]["errors"], 1, "{body}");
    assert_eq!(body["drc"]["warnings"], 1, "{body}");
    assert_eq!(body["drc"]["violations"], 2, "{body}");
    assert_eq!(body["drc"]["findings"][0]["rule"], "clearance", "{body}");
    assert_eq!(body["drc"]["findings"][0]["severity"], "error", "{body}");
    assert_eq!(body["drc"]["findings"][1]["rule"], "via_dangling", "{body}");
    assert_eq!(body["drc"]["findings"][1]["severity"], "warning", "{body}");
}

#[tokio::test]
async fn unconnected_item_is_not_clean_and_listed_in_findings() {
    let report = json!({
        "violations": [],
        "unconnected_items": [{
            "type": "unconnected_items",
            "severity": "error",
            "description": "Items have unrouted net",
            "items": [{
                "description": "Pad 1 [VCC] of R1",
                "pos": { "x": 5.0, "y": 6.0 },
                "uuid": "33333333-3333-3333-3333-333333333333"
            }]
        }],
        "schematic_parity": []
    })
    .to_string();
    let applied = apply_in_project_with_report(RULES, json!({}), &report).await;
    let body = &applied.body;
    assert!(!applied.result.is_error, "{body}");
    assert_eq!(body["drc"]["clean"], false, "{body}");
    assert_eq!(body["drc"]["errors"], 1, "{body}");
    assert_eq!(body["drc"]["warnings"], 0, "{body}");
    assert_eq!(body["drc"]["violations"], 0, "{body}");
    assert_eq!(body["drc"]["unconnected_items"], 1, "{body}");
    assert_eq!(
        body["drc"]["findings"][0]["rule"], "unconnected_items",
        "{body}"
    );
}

/// The four-layer board with copper zones: the served dry run says the
/// import leaves their fills to be refilled, zone by layer and net, as the
/// manifest and the live board both count them (#430).
#[tokio::test]
async fn a_board_with_zones_is_told_to_refill_them() {
    const ZONES: &str =
        include_str!("../../../../../copperpour-core/tests/fixtures/specctra_zones.kicad_pcb");
    const NATIVE: &str = include_str!(
        "../../../../../copperpour-core/tests/fixtures/specctra_zones.native-kicad-10.dsn"
    );
    const ZONES_SES: &str = include_str!(
        "../../../../../copperpour-core/tests/fixtures/specctra_zones.native-kicad-10.freerouting-2.3.0.ses"
    );
    let project = tempfile::tempdir().unwrap();
    let board = project.path().join("board.kicad_pcb");
    std::fs::write(&board, ZONES).unwrap();
    let board = board.canonicalize().unwrap();
    let mut rules = routing_rules();
    for rule in rules.values_mut() {
        rule.track_width_mm = Some(0.2);
    }
    let export = crate::specctra::adopt_native_dsn(
        crate::specctra::export_dsn(&board, ZONES, &rules).unwrap(),
        NATIVE.to_string(),
    )
    .unwrap();
    let manifest = project.path().join("board.dsn.copperpour.json");
    let ses = project.path().join("board.ses");
    std::fs::write(&manifest, export.manifest).unwrap();
    std::fs::write(&ses, ZONES_SES).unwrap();

    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(
        &board,
        vec!["", "GND", "VCC"],
        store,
        |_| {},
        |command, _| {
            command.type_url.ends_with("SaveDocumentToString").then(|| {
                copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        contents: ZONES.to_string(),
                        document: None,
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                )
            })
        },
    );
    let ctx = ToolContext::<crate::tools::Standalone>::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    );
    let args = json!({"board": board, "ses_path": ses, "manifest_path": manifest});
    let result = handle_plan_specctra_ses_import(&args, &ctx).await.unwrap();
    let body = response_json(&result);
    assert!(!result.is_error, "{body}");
    assert_eq!(body["mutated"], false, "{body}");
    assert_eq!(body["zone_refill"]["required"], true, "{body}");
    assert_eq!(
        body["zone_refill"]["zones"],
        json!([
            {"layer": "B.Cu", "net": "GND", "count": 1},
            {"layer": "F.Cu", "net": "GND", "count": 1},
            {"layer": "In1.Cu", "net": "GND", "count": 1},
            {"layer": "In2.Cu", "net": "VCC", "count": 1}
        ]),
        "{body}"
    );
    assert_eq!(
        body["zone_refill"]["remedy"],
        "the import does not refill zones: refill them \
             (refill_zones, or run_drc with refill_zones and sync_live_board) before judging DRC",
        "{body}"
    );
}

/// A non-boolean `skip_creepage` is refused before KiCad or kicad-cli is
/// reached, and nothing is created.
#[tokio::test]
async fn a_non_boolean_skip_creepage_is_refused() {
    for value in [json!("yes"), json!(1), json!(null)] {
        let applied = apply_in_project(RULES, json!({"skip_creepage": value})).await;
        assert!(applied.result.is_error, "{value}: {}", applied.body);
        assert_eq!(
            applied.body["error"]["kind"], "invalid_argument",
            "{}",
            applied.body
        );
        assert_eq!(
            applied.body["error"]["field"], "skip_creepage",
            "{}",
            applied.body
        );
        assert!(applied.checked.is_none(), "{value}: kicad-cli must not run");
    }
}
