//! #1225: an `add_zone` KiCad cannot take now, or on a layer the open board
//! does not have, is refused by kind with no zone created; a zone KiCad made
//! but would not yet fill is reported as made; any other rejection stays
//! reported.

use super::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override;
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::proto::kiapi::board::types::BoardLayer;
use kiapi::common::ApiStatusCode;
use serde_json::json;
use std::sync::{Arc, Mutex};

fn blank_board(dir: &std::path::Path) -> std::path::PathBuf {
    let board = dir.join("board.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb\n  (version 20250610)\n  (generator \"copperpour\")\n  (paper \"A4\")\n  (net 0 \"\")\n)\n",
    )
    .unwrap();
    board
}

/// A KiCad holding `board` with F.Cu and B.Cu and net GND, answering
/// `refused` (`CreateItems` or `RefillZones`) with `status` unless it is
/// `AS_OK`, and counting the `CreateItems` it receives.
fn kicad(
    board: &std::path::Path,
    refused: &'static str,
    status: ApiStatusCode,
    created: Arc<Mutex<usize>>,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board_with_reply_override(
        board,
        Vec::new(),
        move |command| {
            if command.type_url.ends_with("CreateItems") {
                *created.lock().unwrap() += 1;
            }
            (command.type_url.ends_with(refused) && status != ApiStatusCode::AsOk).then(|| {
                kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: status as i32,
                        error_message: format!("{status:?}"),
                    }),
                    header: None,
                    message: None,
                }
            })
        },
        |command| {
            use prost::Message;
            if command.type_url.ends_with("GetBoardEnabledLayers") {
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::board::commands::BoardEnabledLayersResponse {
                        copper_layer_count: 2,
                        layers: vec![
                            BoardLayer::BlFCu as i32,
                            BoardLayer::BlBCu as i32,
                            BoardLayer::BlFSilkS as i32,
                            BoardLayer::BlEdgeCuts as i32,
                        ],
                    },
                    "kiapi.board.commands.BoardEnabledLayersResponse",
                ))
            } else if command.type_url.ends_with("GetNets") {
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: vec![copperpour_ipc::builders::net("GND", 1)],
                    },
                    "kiapi.board.commands.NetsResponse",
                ))
            } else if command.type_url.ends_with("CreateItems") {
                let request =
                    kiapi::common::commands::CreateItems::decode(command.value.as_slice()).unwrap();
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::CreateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        created_items: request
                            .items
                            .into_iter()
                            .map(|item| kiapi::common::commands::ItemCreationResult {
                                status: Some(kiapi::common::commands::ItemStatus {
                                    code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                                    error_message: String::new(),
                                }),
                                // KiCad assigns the new zone its KIID.
                                item: Some(copperpour_ipc::builders::pack_any(
                                    &kiapi::board::types::Zone {
                                        id: Some(kiapi::common::types::Kiid {
                                            value: "zone-1225".to_string(),
                                        }),
                                        ..kiapi::board::types::Zone::decode(item.value.as_slice())
                                            .unwrap()
                                    },
                                    "kiapi.board.types.Zone",
                                )),
                            })
                            .collect(),
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                ))
            } else {
                None
            }
        },
    )
}

#[tokio::test]
async fn busy_kicad_and_absent_layer_are_refused_without_a_report() {
    for (case, layer, refused, status) in [
        ("busy", "F.Cu", "CreateItems", ApiStatusCode::AsBusy),
        // A KiCad that is still starting refuses the board lookup before
        // this (`starting_kicad_is_refused_without_a_report`). This is one
        // that stops being ready between the lookup and the create.
        (
            "not ready mid-call",
            "F.Cu",
            "CreateItems",
            ApiStatusCode::AsNotReady,
        ),
        (
            "layers not ready",
            "F.Cu",
            "GetBoardEnabledLayers",
            ApiStatusCode::AsNotReady,
        ),
        ("absent layer", "In1.Cu", "CreateItems", ApiStatusCode::AsOk),
        (
            "rejected",
            "F.Cu",
            "CreateItems",
            ApiStatusCode::AsBadRequest,
        ),
        ("refill busy", "F.Cu", "RefillZones", ApiStatusCode::AsBusy),
        (
            "refill rejected",
            "F.Cu",
            "RefillZones",
            ApiStatusCode::AsBadRequest,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let created = Arc::new(Mutex::new(0));
        let server = kicad(&board, refused, status, created.clone());
        let handler = McpHandler::new(ServerConfig {
            ipc_address: server.address().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1225, "method": "tools/call",
                "params": {"name": "add_zone", "arguments": {
                    "board": board, "net_name": "GND", "layer": layer,
                    "points": [{"x": 0, "y": 0}, {"x": 10, "y": 0}, {"x": 10, "y": 10}]
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(
            response["isError"],
            case != "refill busy",
            "{case}: {response}"
        );
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        match case {
            // The zone exists, unfilled: reported as made, not refused.
            "refill busy" => {
                assert_eq!(body["zones_refilled"], false, "{body}");
                assert_eq!(body["zone_id"], "zone-1225", "{body}");
                assert!(
                    body["warning"]
                        .as_str()
                        .unwrap()
                        .starts_with("The zone was created but not filled"),
                    "{body}"
                );
                assert_eq!(*created.lock().unwrap(), 1, "{case}");
            }
            "busy" | "not ready mid-call" => {
                let (premise, status) = if case == "busy" {
                    ("KiCad is busy", "AS_BUSY")
                } else {
                    ("KiCad is not ready", "AS_NOT_READY")
                };
                assert_eq!(body["error"]["kind"], "plan_blocked", "{case}: {body}");
                assert_eq!(body["error"]["operation"], "zone", "{case}: {body}");
                let reason = body["error"]["reasons"][0].as_str().unwrap();
                assert!(reason.starts_with(premise), "{case}: {body}");
                assert_eq!(body["recovery"]["evidence"]["status"], status, "{case}");
                assert_eq!(*created.lock().unwrap(), 1, "{case}");
            }
            // Refused before the zone is sent, with the create step's answer.
            "layers not ready" => {
                assert_eq!(body["error"]["kind"], "plan_blocked", "{case}: {body}");
                let reason = body["error"]["reasons"][0].as_str().unwrap();
                assert!(reason.starts_with("KiCad is not ready"), "{case}: {body}");
                assert_eq!(
                    body["recovery"]["evidence"]["status"], "AS_NOT_READY",
                    "{case}"
                );
                assert_eq!(*created.lock().unwrap(), 0, "{case}");
            }
            "absent layer" => {
                assert_eq!(body["error"]["kind"], "invalid_argument", "{case}: {body}");
                assert_eq!(body["error"]["field"], "layer", "{case}: {body}");
                assert_eq!(
                    body["error"]["reason"],
                    "layer 'In1.Cu' is not enabled on the board; enabled: F.Cu, B.Cu"
                );
                assert_eq!(*created.lock().unwrap(), 0, "{case}");
            }
            // A refill refused for any other reason is not a busy editor:
            // the failure stays a reported error, beside the zone made.
            "refill rejected" => {
                assert_eq!(body["error"]["kind"], "handler_error", "{case}: {body}");
                assert_eq!(reporter.list_pending().len(), 1, "{case}");
                assert_eq!(*created.lock().unwrap(), 1, "{case}");
            }
            _ => {
                assert_eq!(body["error"]["kind"], "handler_error", "{case}: {body}");
                assert_eq!(reporter.list_pending().len(), 1, "{case}");
            }
        }
        if !case.ends_with("rejected") {
            assert!(reporter.list_pending().is_empty(), "{case}");
        }
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0, "{case}");
        assert_eq!(std::fs::read(&board).unwrap(), before, "{case}");
    }
}

/// A KiCad that is still starting answers every request `AS_NOT_READY`,
/// the board lookup first, so `add_zone` never reaches `CreateItems`: the
/// board gate refuses it as `plan_blocked`, unreported (#1282).
#[tokio::test]
async fn starting_kicad_is_refused_without_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read(&board).unwrap();
    let server = crate::test_support::MockIpcServer::not_ready("add-zone-starting");
    let handler = McpHandler::new(ServerConfig {
        ipc_address: server.address().to_string(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1225, "method": "tools/call",
            "params": {"name": "add_zone", "arguments": {
                "board": board, "net_name": "GND", "layer": "F.Cu",
                "points": [{"x": 0, "y": 0}, {"x": 10, "y": 0}, {"x": 10, "y": 10}]
            }}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(response["isError"], true, "{response}");
    let body: serde_json::Value =
        serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], "zone", "{body}");
    let reason = body["error"]["reasons"][0].as_str().unwrap();
    assert!(
        reason.starts_with("KiCad is not ready (AS_NOT_READY), so nothing was applied: ")
            && reason.ends_with("closing any startup dialog, then retry."),
        "{body}"
    );
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("The zone was not written: "),
        "{body}"
    );
    assert_eq!(body["recovery"]["evidence"]["status"], "AS_NOT_READY");
    assert_eq!(body["recovery"]["cause"], "kicad_not_ready");
    assert_eq!(body["recovery"]["mutation_outcome"], "none");
    assert!(reporter.list_pending().is_empty());
    assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(std::fs::read(&board).unwrap(), before);
}
