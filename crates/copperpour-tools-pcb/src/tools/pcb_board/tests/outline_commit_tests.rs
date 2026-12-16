//! `add_board_outline` over live IPC sends its primitives inside one KiCad
//! commit, so a primitive KiCad rejects drops the whole outline instead of
//! leaving the accepted ones on the live board (#1482).

use super::mounting_hole_tests::blank_board;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board;
use crate::tools::ServerConfig;
use copperpour_ipc::builders::pack_any as pack;
use copperpour_ipc::proto::kiapi::common::commands as cmd;
use copperpour_ipc::proto::kiapi::common::types::{ItemRequestStatus, Kiid};
use copperpour_tool_api::test_support::{result_json, served_call};
use prost::Message;
use serde_json::json;
use std::sync::{Arc, Mutex};

/// What a KiCad double saw of one served `add_board_outline` call.
#[derive(Default)]
struct Seen {
    /// The commit and create commands, in the order they arrived.
    commands: Vec<&'static str>,
    end_actions: Vec<i32>,
    requested: usize,
}

/// Call `add_board_outline` for a 20 x 15 mm outline with 3 mm corners (four
/// lines, four arcs) against a KiCad that rejects the `CreateItems` entry at
/// `reject`, if any. Returns the served result body, what KiCad saw, and
/// whether the saved board is unchanged.
async fn outline_over_kicad(reject: Option<usize>) -> (serde_json::Value, bool, Seen, bool) {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let log = seen.clone();
    let double = spawn_kicad_holding_board(&board, move |command| {
        let mut log = log.lock().unwrap();
        if command.type_url.ends_with("BeginCommit") {
            log.commands.push("BeginCommit");
            let id = Some(Kiid {
                value: "mock-commit".to_string(),
            });
            let reply = cmd::BeginCommitResponse { id };
            return Some(pack(&reply, "kiapi.common.commands.BeginCommitResponse"));
        }
        if command.type_url.ends_with("EndCommit") {
            log.commands.push("EndCommit");
            let end = cmd::EndCommit::decode(command.value.as_slice()).unwrap();
            log.end_actions.push(end.action);
            let reply = cmd::EndCommitResponse {};
            return Some(pack(&reply, "kiapi.common.commands.EndCommitResponse"));
        }
        if !command.type_url.ends_with("CreateItems") {
            return None;
        }
        log.commands.push("CreateItems");
        let request = cmd::CreateItems::decode(command.value.as_slice()).unwrap();
        log.requested = request.items.len();
        let created_items = request
            .items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                // KiCad echoes every item, the rejected one included.
                let (code, message) = if Some(index) == reject {
                    (cmd::ItemStatusCode::IscInvalidData, "invalid arc")
                } else {
                    (cmd::ItemStatusCode::IscOk, "")
                };
                cmd::ItemCreationResult {
                    status: Some(cmd::ItemStatus {
                        code: code as i32,
                        error_message: message.to_string(),
                    }),
                    item: Some(item),
                }
            })
            .collect();
        let reply = cmd::CreateItemsResponse {
            header: None,
            status: ItemRequestStatus::IrsOk as i32,
            created_items,
        };
        Some(pack(&reply, "kiapi.common.commands.CreateItemsResponse"))
    });
    let handler = crate::test_handler(ServerConfig {
        ipc_address: double.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let call = served_call(
        &handler,
        "add_board_outline",
        json!({
            "board": board, "x1": 10.0, "y1": 10.0, "x2": 30.0, "y2": 25.0,
            "corner_radius": 3.0
        }),
    );
    let result = tokio::time::timeout(std::time::Duration::from_secs(60), call)
        .await
        .expect("tools/call answers within 60 s");
    let seen = std::mem::take(&mut *seen.lock().unwrap());
    let unchanged = std::fs::read(&board).unwrap() == before;
    (result_json(&result), result.is_error, seen, unchanged)
}

#[tokio::test]
async fn an_accepted_outline_is_published_as_one_commit() {
    let (body, is_error, seen, unchanged) = outline_over_kicad(None).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["source"], "ipc");
    assert_eq!(body["line_count"], 4);
    assert_eq!(body["arc_count"], 4);
    assert_eq!(seen.requested, 8);
    assert_eq!(seen.commands, ["BeginCommit", "CreateItems", "EndCommit"]);
    assert_eq!(seen.end_actions, [cmd::CommitAction::CmaCommit as i32]);
    assert!(unchanged, "a live write must not edit the saved file");
}

#[tokio::test]
async fn a_rejected_primitive_drops_the_whole_outline() {
    let (body, is_error, seen, unchanged) = outline_over_kicad(Some(1)).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("KiCad created 7 of 8 requested items")
            && reason.contains("invalid arc")
            && reason.contains("changes dropped"),
        "{reason}"
    );
    let evidence = &body["recovery"]["evidence"];
    assert_eq!(evidence["rollback"], "confirmed", "{body}");
    assert_eq!(evidence["commit_id"], "mock-commit", "{body}");
    assert_eq!(seen.commands, ["BeginCommit", "CreateItems", "EndCommit"]);
    assert_eq!(seen.end_actions, [cmd::CommitAction::CmaDrop as i32]);
    assert!(
        unchanged,
        "a refused live write must not fall back to the file"
    );
}
