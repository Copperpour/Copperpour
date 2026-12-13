use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::ToolContent;
use crate::tools::ServerConfig;
use copperpour_ipc::gen::kiapi;
use prost::Message;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn fixture_board(dir: &Path) -> PathBuf {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb");
    let board = dir.join("target.kicad_pcb");
    std::fs::copy(&fixture, &board).expect("copy committed KiCad PCB fixture");
    board
}

fn board_document(board: &Path) -> kiapi::common::types::DocumentSpecifier {
    let file_name = board
        .file_name()
        .and_then(|s| s.to_str())
        .expect("board filename")
        .to_string();
    let project_name = board
        .file_stem()
        .and_then(|s| s.to_str())
        .expect("board stem")
        .to_string();
    let path = board
        .parent()
        .expect("board parent")
        .to_string_lossy()
        .into_owned();
    kiapi::common::types::DocumentSpecifier {
        r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
        identifier: Some(
            kiapi::common::types::document_specifier::Identifier::BoardFilename(file_name),
        ),
        project: Some(kiapi::common::types::ProjectSpecifier {
            name: project_name,
            path,
        }),
    }
}

fn ok_reply(message: prost_types::Any) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: kiapi::common::ApiStatusCode::AsOk as i32,
            error_message: String::new(),
        }),
        header: None,
        message: Some(message),
    }
}

fn error_reply(status: kiapi::common::ApiStatusCode, message: &str) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message: message.to_string(),
        }),
        header: None,
        message: None,
    }
}

async fn call_served(handler: &McpHandler, tool: &str, args: Value) -> (bool, Value) {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1394,
            "method": "tools/call",
            "params": {
                "name": tool,
                "arguments": args,
            }
        }))
        .await
        .expect("JSON-RPC response")
        .result
        .expect("tools/call result");
    let is_error = response["isError"].as_bool().unwrap_or(false);
    let text = response["content"][0]["text"]
        .as_str()
        .expect("text content");
    let body: Value = serde_json::from_str(text).expect("JSON tool body");
    (is_error, body)
}

#[tokio::test]
async fn query_traces_and_vias_type_busy_and_not_ready_without_issue_reports() {
    use kiapi::common::ApiStatusCode::{AsBusy, AsNotReady};

    let dir = tempfile::tempdir().unwrap();
    let board = fixture_board(dir.path());
    let before = std::fs::read(&board).unwrap();

    let cases = [
        (
            "binding_busy",
            "GetOpenDocuments",
            AsBusy,
            "KiCad is currently busy",
            "AS_BUSY",
            "kicad_api_rejection",
            "KiCad is busy",
        ),
        (
            "binding_not_ready",
            "GetOpenDocuments",
            AsNotReady,
            "KiCad is still starting",
            "AS_NOT_READY",
            "kicad_not_ready",
            "KiCad is not ready",
        ),
        (
            "items_busy",
            "GetItems",
            AsBusy,
            "KiCad is currently busy",
            "AS_BUSY",
            "kicad_api_rejection",
            "KiCad is busy",
        ),
        (
            "items_not_ready",
            "GetItems",
            AsNotReady,
            "KiCad is still starting",
            "AS_NOT_READY",
            "kicad_not_ready",
            "KiCad is not ready",
        ),
    ];

    for tool in ["query_traces", "query_vias"] {
        for (case, fail_cmd, status, detail, status_name, expected_cause, expected_prefix) in cases
        {
            let doc = board_document(&board);
            let server = crate::test_support::MockIpcServer::spawn(
                &format!("query-routing-{tool}-{case}"),
                move |request| {
                    let type_url = request.message.expect("command").type_url;
                    if type_url.ends_with(fail_cmd) {
                        error_reply(status, detail)
                    } else if type_url.ends_with("GetOpenDocuments") {
                        ok_reply(copperpour_ipc::builders::pack_any(
                            &kiapi::common::commands::GetOpenDocumentsResponse {
                                documents: vec![doc.clone()],
                            },
                            "kiapi.common.commands.GetOpenDocumentsResponse",
                        ))
                    } else {
                        error_reply(kiapi::common::ApiStatusCode::AsBadRequest, "unexpected")
                    }
                },
            );
            let handler = crate::test_handler(ServerConfig {
                ipc_address: server.address().to_string(),
                auto_load_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            #[cfg(feature = "issue-reporting")]
            let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

            let (is_error, body) = call_served(&handler, tool, json!({ "board": board })).await;
            assert!(is_error, "{tool}/{case}: expected error: {body}");
            assert_eq!(
                body["error"]["kind"], "editor_unavailable",
                "{tool}/{case}: {body}"
            );
            assert_eq!(body["error"]["editor"], "pcb", "{tool}/{case}: {body}");
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(detail),
                "{tool}/{case}: {body}"
            );
            assert!(
                body["message"]
                    .as_str()
                    .unwrap_or_default()
                    .starts_with(expected_prefix),
                "{tool}/{case}: {body}"
            );
            assert_eq!(
                body["recovery"]["cause"], expected_cause,
                "{tool}/{case}: {body}"
            );
            assert_eq!(
                body["recovery"]["evidence"]["status"], status_name,
                "{tool}/{case}: {body}"
            );
            assert_eq!(
                body["recovery"]["mutation_outcome"], "none",
                "{tool}/{case}: {body}"
            );
            assert_eq!(
                body["recovery"]["retry_safe"], true,
                "{tool}/{case}: {body}"
            );
            #[cfg(feature = "issue-reporting")]
            {
                assert!(
                    reporter.list_pending().is_empty(),
                    "{tool}/{case}: expected no issue report, got {:?}",
                    reporter.list_pending()
                );
                assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
            }
        }
    }

    assert_eq!(std::fs::read(&board).unwrap(), before);
}

#[tokio::test]
async fn query_traces_and_vias_keep_unexpected_rejections_as_reported_handler_error() {
    let dir = tempfile::tempdir().unwrap();
    let board = fixture_board(dir.path());

    for tool in ["query_traces", "query_vias"] {
        let doc = board_document(&board);
        let server = crate::test_support::MockIpcServer::spawn(
            &format!("query-routing-unexpected-{tool}"),
            move |request| {
                let type_url = request.message.expect("command").type_url;
                if type_url.ends_with("GetOpenDocuments") {
                    ok_reply(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::GetOpenDocumentsResponse {
                            documents: vec![doc.clone()],
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    ))
                } else {
                    error_reply(
                        kiapi::common::ApiStatusCode::AsBadRequest,
                        "unexpected GetItems failure",
                    )
                }
            },
        );
        let handler = crate::test_handler(ServerConfig {
            ipc_address: server.address().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        #[cfg(feature = "issue-reporting")]
        let (_store, reporter, _sent) = crate::test_support::isolated_issue_reporter(&handler);

        let (is_error, body) = call_served(&handler, tool, json!({ "board": board })).await;
        assert!(is_error, "{tool}: expected error: {body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{tool}: {body}");
        assert_eq!(
            body["recovery"]["evidence"]["status"], "AS_BAD_REQUEST",
            "{tool}: {body}"
        );
        #[cfg(feature = "issue-reporting")]
        assert_eq!(
            reporter.list_pending().len(),
            1,
            "{tool}: unexpected rejection must still be captured as an issue report"
        );
    }
}

#[tokio::test]
async fn query_traces_uses_bound_document_without_second_open_documents_query() {
    let dir = tempfile::tempdir().unwrap();
    let board = fixture_board(dir.path());
    let doc = board_document(&board);
    let commands = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded = commands.clone();

    let mut track =
        copperpour_ipc::builders::build_track("GND", 1, "F.Cu", 0.25, 1.0, 2.0, 5.0, 2.0);
    track.id = Some(kiapi::common::types::Kiid {
        value: "track-gnd-1".to_string(),
    });
    let mut other_track =
        copperpour_ipc::builders::build_track("VBUS", 2, "B.Cu", 0.5, 0.0, 0.0, 4.0, 0.0);
    other_track.id = Some(kiapi::common::types::Kiid {
        value: "track-vbus-1".to_string(),
    });
    // Same net on the other layer, and the other net on the same layer: the
    // GND/F.Cu query below returns count 1 only if both filters are applied.
    let mut gnd_bcu_track =
        copperpour_ipc::builders::build_track("GND", 1, "B.Cu", 0.25, 1.0, 3.0, 5.0, 3.0);
    gnd_bcu_track.id = Some(kiapi::common::types::Kiid {
        value: "track-gnd-2".to_string(),
    });
    let mut vbus_fcu_track =
        copperpour_ipc::builders::build_track("VBUS", 2, "F.Cu", 0.5, 0.0, 1.0, 4.0, 1.0);
    vbus_fcu_track.id = Some(kiapi::common::types::Kiid {
        value: "track-vbus-2".to_string(),
    });
    let track_items = vec![
        copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track"),
        copperpour_ipc::builders::pack_any(&other_track, "kiapi.board.types.Track"),
        copperpour_ipc::builders::pack_any(&gnd_bcu_track, "kiapi.board.types.Track"),
        copperpour_ipc::builders::pack_any(&vbus_fcu_track, "kiapi.board.types.Track"),
    ];

    let expected_doc = doc.clone();
    let server = crate::test_support::MockIpcServer::spawn("query-traces-bound", move |request| {
        let cmd = request.message.expect("command");
        let name = cmd
            .type_url
            .rsplit('.')
            .next()
            .unwrap_or(&cmd.type_url)
            .to_string();
        recorded.lock().unwrap().push(name.clone());
        if name == "GetOpenDocuments" {
            ok_reply(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![doc.clone()],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else if name == "GetItems" {
            let decoded =
                kiapi::common::commands::GetItems::decode(cmd.value.as_slice()).expect("GetItems");
            assert_eq!(
                decoded.header.and_then(|h| h.document),
                Some(expected_doc.clone()),
                "GetItems must address the bound board document"
            );
            ok_reply(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: track_items.clone(),
                },
                "kiapi.common.commands.GetItemsResponse",
            ))
        } else {
            error_reply(kiapi::common::ApiStatusCode::AsBadRequest, "unexpected")
        }
    });

    let handler = crate::test_handler(ServerConfig {
        ipc_address: server.address().to_string(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let (is_error, body) = call_served(
        &handler,
        "query_traces",
        json!({ "board": board, "net_name": "GND", "layer": "F.Cu" }),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(body["count"], json!(1), "{body}");
    assert_eq!(body["traces"][0]["uuid"], json!("track-gnd-1"), "{body}");
    assert_eq!(
        *commands.lock().unwrap(),
        vec!["GetOpenDocuments".to_string(), "GetItems".to_string()],
        "query_traces must reuse the bound document instead of issuing a second GetOpenDocuments"
    );
}

#[tokio::test]
async fn query_traces_rejects_non_string_optional_filters_directly() {
    let dir = tempfile::tempdir().unwrap();
    let board = fixture_board(dir.path());
    let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(String::new());

    for (field, args) in [
        ("net_name", json!({ "board": board, "net_name": 42 })),
        ("layer", json!({ "board": board, "layer": true })),
    ] {
        let result = super::traces::handle_query_traces(&args, &ctx)
            .await
            .unwrap();
        assert!(result.is_error, "{field}: expected invalid_argument");
        let text = match result.content.first() {
            Some(ToolContent::Text { text }) => text,
            other => panic!("expected text content, got {other:?}"),
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument", "{field}: {body}");
        assert_eq!(body["error"]["field"], field, "{field}: {body}");
    }
}
