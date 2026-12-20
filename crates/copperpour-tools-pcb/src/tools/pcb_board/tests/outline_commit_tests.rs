//! `add_board_outline` over live IPC sends its primitives inside one KiCad
//! commit, so a primitive KiCad rejects drops the whole outline instead of
//! leaving the accepted ones on the live board (#1482).

use super::mounting_hole_tests::blank_board;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override;
use copperpour_ipc::builders::pack_any as pack;
use copperpour_ipc::proto::kiapi::common::commands::{self as cmd, CommitAction};
use copperpour_ipc::proto::kiapi::common::types::{ItemRequestStatus, Kiid};
use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
use copperpour_tool_api::test_support::{result_json, served_call};
use prost::Message;
use serde_json::json;
use std::sync::{Arc, Mutex};

/// How the KiCad double answers the outline's commands.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// Reject the second `CreateItems` entry, accepting the rest.
    RejectItem,
    /// Refuse the whole command with `AS_BAD_REQUEST`.
    RefuseBegin,
    RefuseCreate,
    RefusePublish,
    /// Refuse the publish and then the drop.
    RefusePublishAndDrop,
    /// Answer the publish with `AS_OK` but a reply of the wrong type.
    MistypedPublish,
}

/// What a KiCad double saw of one served `add_board_outline` call.
#[derive(Default)]
struct Seen {
    /// The commit and create commands, in the order they arrived.
    commands: Vec<&'static str>,
    end_actions: Vec<i32>,
    requested: usize,
}

fn answer(status: ApiStatusCode, message: Option<prost_types::Any>) -> Option<ApiResponse> {
    Some(ApiResponse {
        status: Some(ApiResponseStatus {
            status: status as i32,
            error_message: if message.is_none() {
                "mock refusal"
            } else {
                ""
            }
            .to_string(),
        }),
        header: None,
        message,
    })
}

/// Call `add_board_outline` for a 20 x 15 mm outline with 3 mm corners (four
/// lines, four arcs) against a KiCad answering as `fault` says, and check the
/// saved board is unchanged: every outcome here is a live write or a refusal.
/// Returns the served result body, whether it is an error, and what KiCad saw.
async fn outline_over_kicad(fault: Fault) -> (serde_json::Value, bool, Seen) {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let log = seen.clone();
    let double = spawn_kicad_holding_board_with_reply_override(
        &board,
        Vec::new(),
        move |command| {
            let mut log = log.lock().unwrap();
            if command.type_url.ends_with("BeginCommit") {
                log.commands.push("BeginCommit");
                if fault == Fault::RefuseBegin {
                    return answer(ApiStatusCode::AsBadRequest, None);
                }
                let id = Some(Kiid {
                    value: "mock-commit".to_string(),
                });
                let reply = cmd::BeginCommitResponse { id };
                let reply = pack(&reply, "kiapi.common.commands.BeginCommitResponse");
                return answer(ApiStatusCode::AsOk, Some(reply));
            }
            if command.type_url.ends_with("EndCommit") {
                log.commands.push("EndCommit");
                let end = cmd::EndCommit::decode(command.value.as_slice()).unwrap();
                log.end_actions.push(end.action);
                let publish = end.action == CommitAction::CmaCommit as i32;
                if (fault == Fault::RefusePublish && publish)
                    || fault == Fault::RefusePublishAndDrop
                {
                    return answer(ApiStatusCode::AsBadRequest, None);
                }
                if fault == Fault::MistypedPublish && publish {
                    let reply = cmd::BeginCommitResponse { id: None };
                    let reply = pack(&reply, "kiapi.common.commands.BeginCommitResponse");
                    return answer(ApiStatusCode::AsOk, Some(reply));
                }
                let reply = pack(
                    &cmd::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                );
                return answer(ApiStatusCode::AsOk, Some(reply));
            }
            if !command.type_url.ends_with("CreateItems") {
                return None;
            }
            log.commands.push("CreateItems");
            let request = cmd::CreateItems::decode(command.value.as_slice()).unwrap();
            log.requested = request.items.len();
            if fault == Fault::RefuseCreate {
                return answer(ApiStatusCode::AsBadRequest, None);
            }
            let created_items = request
                .items
                .into_iter()
                .enumerate()
                .map(|(index, item)| {
                    // KiCad echoes every item, the rejected one included.
                    let (code, message) = if fault == Fault::RejectItem && index == 1 {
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
            let reply = pack(&reply, "kiapi.common.commands.CreateItemsResponse");
            answer(ApiStatusCode::AsOk, Some(reply))
        },
        |_| None,
    );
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
    let body = result_json(&result);
    assert_eq!(
        std::fs::read(&board).unwrap(),
        before,
        "saved file edited: {body}"
    );
    (body, result.is_error, seen)
}

#[tokio::test]
async fn an_accepted_outline_is_published_as_one_commit() {
    let (body, is_error, seen) = outline_over_kicad(Fault::None).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["source"], "ipc");
    assert_eq!(body["line_count"], 4);
    assert_eq!(body["arc_count"], 4);
    assert_eq!(seen.requested, 8);
    assert_eq!(seen.commands, ["BeginCommit", "CreateItems", "EndCommit"]);
    assert_eq!(seen.end_actions, [CommitAction::CmaCommit as i32]);
}

#[tokio::test]
async fn a_rejected_primitive_drops_the_whole_outline() {
    let (body, is_error, seen) = outline_over_kicad(Fault::RejectItem).await;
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
    assert_eq!(seen.end_actions, [CommitAction::CmaDrop as i32]);
}

/// Check one failed commit step: the served kind and diagnostic, and the
/// commit commands KiCad received.
async fn fails_with(
    fault: Fault,
    commands: &[&str],
    end_actions: &[i32],
    kind: &str,
    diagnostic: &str,
) {
    let (body, is_error, seen) = outline_over_kicad(fault).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], kind, "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.contains(diagnostic), "{reason}");
    assert_eq!(seen.commands, commands, "{body}");
    assert_eq!(seen.end_actions, end_actions, "{body}");
}

/// A refusal before the batch, of the whole batch, or of its publication
/// fails, after a drop request once the commit is open. A publish whose drop
/// is refused too, or one answered with a reply of the wrong type, is
/// uncertain; the latter is not dropped blindly.
#[tokio::test]
async fn a_failed_commit_step_fails_without_touching_the_file() {
    let commit = CommitAction::CmaCommit as i32;
    let drop = CommitAction::CmaDrop as i32;
    let created = ["BeginCommit", "CreateItems", "EndCommit"];
    fails_with(
        Fault::RefuseBegin,
        &["BeginCommit"],
        &[],
        "handler_error",
        "mock refusal",
    )
    .await;
    fails_with(
        Fault::RefuseCreate,
        &created,
        &[drop],
        "handler_error",
        "KiCad batch failed; changes dropped",
    )
    .await;
    let published_then_dropped = ["BeginCommit", "CreateItems", "EndCommit", "EndCommit"];
    fails_with(
        Fault::RefusePublish,
        &published_then_dropped,
        &[commit, drop],
        "handler_error",
        "failed to publish KiCad commit; changes dropped",
    )
    .await;
    fails_with(
        Fault::RefusePublishAndDrop,
        &published_then_dropped,
        &[commit, drop],
        "ipc_outcome_unknown",
        "publish failed; rollback also failed",
    )
    .await;
    fails_with(
        Fault::MistypedPublish,
        &created,
        &[commit],
        "ipc_outcome_unknown",
        "publish outcome unknown",
    )
    .await;
}
