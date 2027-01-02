//! #1282: KiCad answering `AS_BUSY` before a live board write took any change
//! is `plan_blocked` and not reported, through the `ipc!` path (`move_via`,
//! and `delete_via` and `delete_component`, whose busy inventory read is
//! wrapped as Copperpour's own check). After KiCad took a change, the failure stays reported: on
//! `move_via`'s readback, and after `set_component_placements` published its
//! commit, through the board write gate.

use super::pcb_board::board_mock::{
    ItemStore, spawn_kicad_holding_board_with_reply_override, spawn_kicad_holding_items,
};
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_ipc::proto::kiapi;
use kiapi::common::ApiStatusCode;
use prost::Message;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const VIA: &str = "via-1282";

fn status(status: ApiStatusCode) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message: format!("{status:?}"),
        }),
        header: None,
        message: None,
    }
}

/// A KiCad holding `board` with one via, answering its `refused_read`-th
/// `GetItems` with `status` and counting the `UpdateItems` it applies.
fn kicad(
    board: &std::path::Path,
    refused_read: usize,
    refusal: ApiStatusCode,
    updates: Arc<Mutex<usize>>,
) -> crate::test_support::MockIpcServer {
    use copperpour_ipc::builders::pack_any;
    let reads = Mutex::new(0);
    let counted = updates.clone();
    let contents = std::fs::read_to_string(board).unwrap();
    spawn_kicad_holding_board_with_reply_override(
        board,
        Vec::new(),
        move |command| {
            if !command.type_url.ends_with("GetItems") {
                return None;
            }
            let mut reads = reads.lock().unwrap();
            *reads += 1;
            (*reads == refused_read).then(|| status(refusal))
        },
        move |command| {
            if command.type_url.ends_with("GetItems") {
                let mut via = copperpour_ipc::builders::build_via("GND", 1, 1.0, 1.0, 0.3, 0.6);
                via.id = Some(kiapi::common::types::Kiid { value: VIA.into() });
                let asked =
                    kiapi::common::commands::GetItems::decode(command.value.as_slice()).unwrap();
                let wanted = kiapi::common::types::KiCadObjectType::KotPcbVia as i32;
                Some(pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: (asked.types.contains(&wanted))
                            .then(|| pack_any(&via, "kiapi.board.types.Via"))
                            .into_iter()
                            .collect(),
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ))
            } else if command.type_url.ends_with("BeginCommit") {
                Some(pack_any(
                    &kiapi::common::commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "move".into(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                ))
            } else if command.type_url.ends_with("EndCommit") {
                Some(pack_any(
                    &kiapi::common::commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                ))
            } else if command.type_url.ends_with("UpdateItems") {
                *counted.lock().unwrap() += 1;
                let request =
                    kiapi::common::commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                Some(pack_any(
                    &kiapi::common::commands::UpdateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: request
                            .items
                            .into_iter()
                            .map(|item| kiapi::common::commands::ItemUpdateResult {
                                status: Some(kiapi::common::commands::ItemStatus {
                                    code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                                    error_message: String::new(),
                                }),
                                item: Some(item),
                            })
                            .collect(),
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                ))
            } else if command.type_url.ends_with("SaveDocumentToString") {
                let request =
                    kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice())
                        .unwrap();
                Some(pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        document: request.document,
                        contents: contents.clone(),
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ))
            } else {
                crate::tools::pcb_board::board_mock::copper_check_reads(command)
            }
        },
    )
}

/// `tool` with `arguments` (beside `board`) through served `tools/call`
/// against `address`, with an isolated report store: the parsed body and
/// how many reports the call left pending.
async fn served(
    address: &str,
    board: &std::path::Path,
    tool: &str,
    mut arguments: Value,
) -> (Value, usize) {
    let handler = McpHandler::new(ServerConfig {
        ipc_address: address.to_string(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
    arguments["board"] = json!(board);
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1282, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(response["isError"], true, "{tool}: {response}");
    assert_eq!(sent.load(Ordering::SeqCst), 0, "{tool}");
    let body: Value =
        serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    let reports = reporter.list_pending();
    for report in &reports {
        assert_eq!(report.payload.tool.as_deref(), Some(tool));
        assert_eq!(
            report.payload.error_kind.as_deref(),
            body["error"]["kind"].as_str()
        );
    }
    (body, reports.len())
}

#[tokio::test]
async fn a_busy_kicad_blocks_via_writes_before_any_change_and_is_reported_after() {
    for (case, tool, refused_read, refusal) in [
        ("move before the move", "move_via", 1, ApiStatusCode::AsBusy),
        (
            "delete before the delete",
            "delete_via",
            1,
            ApiStatusCode::AsBusy,
        ),
        // #1779's reported failure.
        (
            "delete before the delete",
            "delete_component",
            1,
            ApiStatusCode::AsBusy,
        ),
        // Six reads before the commit, four of them the copper check's (#2210),
        // and one inside it (#2154).
        ("move on the readback", "move_via", 8, ApiStatusCode::AsBusy),
        (
            "move on the readback",
            "move_via",
            8,
            ApiStatusCode::AsNotReady,
        ),
        // Any other answer is not a busy editor: it stays reported, which
        // also shows capture is on.
        ("rejected", "move_via", 1, ApiStatusCode::AsBadRequest),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20250610))\n").unwrap();
        let updates = Arc::new(Mutex::new(0));
        let server = kicad(&board, refused_read, refusal, updates.clone());
        let arguments = match tool {
            "move_via" => json!({"uuid": VIA, "x": 5, "y": 5}),
            "delete_component" => json!({"reference": "R1"}),
            _ => json!({"uuid": VIA}),
        };
        let (body, reports) = served(server.address(), &board, tool, arguments).await;
        match case {
            "move before the move" | "delete before the delete" => {
                assert_eq!(body["error"]["kind"], "plan_blocked", "{case}: {body}");
                assert_eq!(body["error"]["operation"], "live_board_request");
                let message = body["message"].as_str().unwrap();
                assert!(
                    message.starts_with("KiCad is busy (AS_BUSY), so nothing was applied: ")
                        && message.ends_with(
                            "Finish the dialog, tool or zone fill that holds it, then retry."
                        ),
                    "{case}: {message}"
                );
                assert_eq!(body["error"]["reasons"], json!([message]));
                assert_eq!(body["recovery"]["evidence"]["status"], "AS_BUSY");
                assert_eq!(body["recovery"]["cause"], "kicad_api_rejection");
                assert_eq!(body["recovery"]["mutation_outcome"], "none");
                assert_eq!(*updates.lock().unwrap(), 0, "{case}");
                assert_eq!(reports, 0, "{case}");
            }
            // The readback failure keeps its uncertain kind and is captured.
            "move on the readback" => {
                assert_eq!(
                    body["error"]["kind"], "ipc_outcome_unknown",
                    "{case}: {body}"
                );
                let reason = body["error"]["reason"].as_str().unwrap();
                assert!(
                    reason.contains("KiCad accepted the write, but readback failed"),
                    "{reason}"
                );
                assert!(reason.contains(VIA), "{reason}");
                assert!(reason.contains(refusal.as_str_name()), "{reason}");
                assert_eq!(body["recovery"]["retry_safe"], false, "{body}");
                assert_eq!(*updates.lock().unwrap(), 1, "{case}");
                assert_eq!(reports, 1, "{case}: {body}");
            }
            _ => {
                assert_eq!(body["error"]["kind"], "handler_error", "{case}: {body}");
                assert_eq!(reports, 1, "{case}");
            }
        }
    }
}

/// KiCad before 10.0.7 sends no teardrop settings, so the move would erase
/// those its board text shows (#2111). An expected refusal, not reported.
#[tokio::test]
async fn move_via_refuses_to_erase_teardrop_settings() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(
        &board,
        format!("(kicad_pcb (via (teardrops (enabled yes)) (uuid \"{VIA}\")))\n"),
    )
    .unwrap();
    let updates = Arc::new(Mutex::new(0));
    let server = kicad(&board, 0, ApiStatusCode::AsOk, updates.clone());
    let arguments = json!({"uuid": VIA, "x": 5, "y": 5});
    let (body, reports) = served(server.address(), &board, "move_via", arguments).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let reason = body["error"]["reasons"][0].as_str().unwrap();
    assert!(
        reason.contains("teardrop settings") && reason.contains(VIA),
        "{body}"
    );
    assert_eq!(*updates.lock().unwrap(), 0);
    assert_eq!(reports, 0);
}

/// R1 at (100, 100) mm, as KiCad lists it.
fn r1() -> prost_types::Any {
    copperpour_ipc::builders::pack_any(
        &kiapi::board::types::FootprintInstance {
            id: Some(kiapi::common::types::Kiid { value: "r1".into() }),
            position: Some(copperpour_ipc::builders::vec2(100.0, 100.0)),
            reference_field: Some(kiapi::board::types::Field {
                text: Some(kiapi::board::types::BoardText {
                    text: Some(kiapi::common::types::Text {
                        text: "R1".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            definition: Some(kiapi::board::types::Footprint::default()),
            ..Default::default()
        },
        "kiapi.board.types.FootprintInstance",
    )
}

/// KiCad going busy once `set_component_placements` published its commit:
/// the read-back it refuses leaves the batch applied but unconfirmed, which
/// is not a refusal: an unknown outcome, still reported (#1882).
#[tokio::test]
async fn a_busy_readback_after_a_published_placement_stays_reported() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20250610))\n").unwrap();
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![r1()],
        ..Default::default()
    }));
    let held = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
    // Forwards every request to `held`, answering `AS_BUSY` to each one
    // after the commit that publishes the placement.
    let inner = held.address().to_string();
    let published = AtomicBool::new(false);
    let kicad = crate::test_support::MockIpcServer::spawn("busy-after-publish", move |request| {
        let command = request.message.as_ref().unwrap();
        if published.load(Ordering::SeqCst) {
            return status(ApiStatusCode::AsBusy);
        }
        if command.type_url.ends_with("EndCommit")
            && kiapi::common::commands::EndCommit::decode(command.value.as_slice())
                .unwrap()
                .action()
                == kiapi::common::commands::CommitAction::CmaCommit
        {
            published.store(true, Ordering::SeqCst);
        }
        use nng::options::Options;
        let timeout = Some(std::time::Duration::from_secs(5));
        let socket = nng::Socket::new(nng::Protocol::Req0).unwrap();
        socket
            .set_opt::<nng::options::SendTimeout>(timeout)
            .unwrap();
        socket
            .set_opt::<nng::options::RecvTimeout>(timeout)
            .unwrap();
        socket.dial(&inner).unwrap();
        socket
            .send(nng::Message::from(request.encode_to_vec().as_slice()))
            .unwrap();
        kiapi::common::ApiResponse::decode(socket.recv().unwrap().as_slice()).unwrap()
    });

    let (body, reports) = served(
        kicad.address(),
        &board,
        "set_component_placements",
        json!({"placements": [{"reference": "R1", "x": 120, "y": 90, "rotation": 0}]}),
    )
    .await;

    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("KiCad accepted the write, but readback failed")
            && reason.contains("footprint 'R1'")
            && reason.contains("AS_BUSY"),
        "{reason}"
    );
    assert_eq!(body["recovery"]["mutation_outcome"], "unknown", "{body}");
    assert_eq!(body["recovery"]["retry_safe"], false, "{body}");
    assert_eq!(store.lock().unwrap().updates, 1);
    assert_eq!(reports, 1, "{body}");
}
