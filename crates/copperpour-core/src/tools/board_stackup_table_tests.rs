//! Served `tools/call` tests for `add_stackup_table` (#908).

use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::test_support::MockIpcServer;
use crate::tools::ServerConfig;
use crate::tools::pcb_board::board_mock::board_document;
use copperpour_ipc::builders::{any_is, pack_any};
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::proto::kiapi::common::ApiStatusCode;
use copperpour_ipc::proto::kiapi::common::commands::ItemStatusCode;
use copperpour_sexp::parser::parse_sexp;
use prost::Message;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const TWO_LAYER: &str = include_str!("../../tests/fixtures/board_stackup_kicad10.kicad_pcb");
const MATERIALS: &str = include_str!("../../tests/fixtures/stackup_materials_kicad10.kicad_pcb");

async fn handler(ipc_address: &str) -> McpHandler {
    McpHandler::new(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: ipc_address.to_string(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: true,
    })
    .await
    .expect("handler builds")
}

async fn call_table(handler: &McpHandler, board: &Path, mut args: Value) -> CallToolResult {
    args["board"] = json!(board.to_string_lossy());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 908, "method": "tools/call",
            "params": { "name": "add_stackup_table", "arguments": args }
        }))
        .await
        .expect("tools/call succeeds");
    assert!(
        response.error.is_none(),
        "tool errors ride in CallToolResult"
    );
    serde_json::from_value(response.result.expect("result")).expect("CallToolResult")
}

fn body(result: &CallToolResult) -> Value {
    match result.content.first() {
        Some(ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap_or_else(|_| json!({ "message": text }))
        }
        other => panic!("expected text content, got {other:?}"),
    }
}

fn assert_refusal(result: &CallToolResult, expected_kind: &str, needle: &str) -> Value {
    assert!(result.is_error, "expected error: {}", body(result));
    let out = body(result);
    assert_eq!(out["error"]["kind"], expected_kind, "{out}");
    let message = out["message"].as_str().unwrap_or_default();
    assert!(!message.is_empty(), "missing diagnostic: {out}");
    assert!(
        message.contains(needle),
        "diagnostic {message:?} did not mention {needle:?}: {out}"
    );
    out
}

fn write_board(dir: &Path, content: &str) -> PathBuf {
    let path = dir.join("board.kicad_pcb");
    std::fs::write(&path, content).unwrap();
    path
}

fn ok_status() -> Option<kiapi::common::ApiResponseStatus> {
    Some(kiapi::common::ApiResponseStatus {
        status: ApiStatusCode::AsOk as i32,
        error_message: String::new(),
    })
}

fn api_response(
    status: ApiStatusCode,
    message: Option<prost_types::Any>,
) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message: if status == ApiStatusCode::AsOk {
                String::new()
            } else {
                format!("{status:?}")
            },
        }),
        header: None,
        message,
    }
}

#[derive(Clone, Copy)]
enum MockMode {
    Success,
    InvalidType,
    InvalidTypeDropFailed,
    ItemRejected,
    UnhandledCreate,
    UnhandledSave,
    BusySave,
    ReadbackBusy,
    ReadbackMismatch,
}

struct MockKiCad {
    server: MockIpcServer,
    commit_action: Arc<Mutex<Option<String>>>,
}

fn mock_kicad(board: &Path, open_this_board: bool, live_sexp: String, mode: MockMode) -> MockKiCad {
    let staged_table = Arc::new(Mutex::new(None::<kiapi::board::types::Table>));
    let published_table = Arc::new(Mutex::new(None::<kiapi::board::types::Table>));
    let commit_actions = Arc::new(Mutex::new(None::<String>));
    let staged_slot = staged_table.clone();
    let published_slot = published_table.clone();
    let actions_slot = commit_actions.clone();
    let doc = board_document(&board.to_string_lossy());
    let server = MockIpcServer::spawn("stackup-table", move |request| {
        let cmd = request.message.expect("command");
        let name = cmd.type_url.rsplit('.').next().unwrap_or_default();
        match name {
            "GetOpenDocuments" => api_response(
                ApiStatusCode::AsOk,
                Some(pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: if open_this_board {
                            vec![doc.clone()]
                        } else {
                            Vec::new()
                        },
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )),
            ),
            "GetVersion" => api_response(
                ApiStatusCode::AsOk,
                Some(pack_any(
                    &kiapi::common::commands::GetVersionResponse {
                        version: Some(kiapi::common::types::KiCadVersion {
                            major: 10,
                            minor: 0,
                            patch: 6,
                            full_version: "10.0.6".to_string(),
                        }),
                    },
                    "kiapi.common.commands.GetVersionResponse",
                )),
            ),
            "SaveDocumentToString" => {
                if matches!(mode, MockMode::BusySave) {
                    return api_response(ApiStatusCode::AsBusy, None);
                }
                if matches!(mode, MockMode::UnhandledSave) {
                    return api_response(ApiStatusCode::AsUnhandled, None);
                }
                api_response(
                    ApiStatusCode::AsOk,
                    Some(pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            document: Some(doc.clone()),
                            contents: live_sexp.clone(),
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    )),
                )
            }
            "BeginCommit" => api_response(
                ApiStatusCode::AsOk,
                Some(pack_any(
                    &kiapi::common::commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "commit-908".to_string(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                )),
            ),
            "EndCommit" => {
                let req = kiapi::common::commands::EndCommit::decode(cmd.value.as_slice()).unwrap();
                let commit_action = kiapi::common::commands::CommitAction::try_from(req.action)
                    .expect("valid commit action");
                *actions_slot.lock().unwrap() = Some(commit_action.as_str_name().to_string());
                if matches!(mode, MockMode::InvalidTypeDropFailed) {
                    return api_response(ApiStatusCode::AsBusy, None);
                }
                match commit_action {
                    kiapi::common::commands::CommitAction::CmaCommit => {
                        *published_slot.lock().unwrap() = staged_slot.lock().unwrap().take();
                    }
                    kiapi::common::commands::CommitAction::CmaDrop => {
                        *staged_slot.lock().unwrap() = None;
                    }
                    _ => {}
                }
                kiapi::common::ApiResponse {
                    status: ok_status(),
                    header: None,
                    message: Some(pack_any(
                        &kiapi::common::commands::EndCommitResponse {},
                        "kiapi.common.commands.EndCommitResponse",
                    )),
                }
            }
            "CreateItems" => {
                if matches!(mode, MockMode::UnhandledCreate) {
                    return api_response(ApiStatusCode::AsUnhandled, None);
                }
                let req =
                    kiapi::common::commands::CreateItems::decode(cmd.value.as_slice()).unwrap();
                let any = req.items.into_iter().next().expect("table item");
                assert!(any_is(&any, "kiapi.board.types.Table"));
                if matches!(
                    mode,
                    MockMode::InvalidType
                        | MockMode::InvalidTypeDropFailed
                        | MockMode::ItemRejected
                ) {
                    let (code, error_message) = if matches!(
                        mode,
                        MockMode::InvalidType | MockMode::InvalidTypeDropFailed
                    ) {
                        (ItemStatusCode::IscInvalidType, "unsupported item type")
                    } else {
                        (ItemStatusCode::IscInvalidData, "invalid table geometry")
                    };
                    return api_response(
                        ApiStatusCode::AsOk,
                        Some(pack_any(
                            &kiapi::common::commands::CreateItemsResponse {
                                header: None,
                                status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                                created_items: vec![kiapi::common::commands::ItemCreationResult {
                                    status: Some(kiapi::common::commands::ItemStatus {
                                        code: code as i32,
                                        error_message: error_message.to_string(),
                                    }),
                                    item: None,
                                }],
                            },
                            "kiapi.common.commands.CreateItemsResponse",
                        )),
                    );
                }
                let mut table = kiapi::board::types::Table::decode(any.value.as_slice()).unwrap();
                table.id = Some(kiapi::common::types::Kiid {
                    value: "table-uuid-908".to_string(),
                });
                *staged_slot.lock().unwrap() = Some(table.clone());
                api_response(
                    ApiStatusCode::AsOk,
                    Some(pack_any(
                        &kiapi::common::commands::CreateItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            created_items: vec![kiapi::common::commands::ItemCreationResult {
                                status: Some(kiapi::common::commands::ItemStatus {
                                    code: ItemStatusCode::IscOk as i32,
                                    error_message: String::new(),
                                }),
                                item: Some(pack_any(&table, "kiapi.board.types.Table")),
                            }],
                        },
                        "kiapi.common.commands.CreateItemsResponse",
                    )),
                )
            }
            "GetItemsById" => {
                if matches!(mode, MockMode::ReadbackBusy) {
                    return api_response(ApiStatusCode::AsBusy, None);
                }
                let mut table = published_slot
                    .lock()
                    .unwrap()
                    .clone()
                    .expect("published table");
                if matches!(mode, MockMode::ReadbackMismatch) {
                    table.cells[0]
                        .text_box
                        .as_mut()
                        .unwrap()
                        .textbox
                        .as_mut()
                        .unwrap()
                        .text = "WRONG".to_string();
                }
                api_response(
                    ApiStatusCode::AsOk,
                    Some(pack_any(
                        &kiapi::common::commands::GetItemsResponse {
                            header: Some(kiapi::common::types::ItemHeader {
                                document: Some(doc.clone()),
                                container: None,
                                field_mask: None,
                            }),
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            items: vec![pack_any(&table, "kiapi.board.types.Table")],
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    )),
                )
            }
            other => panic!("unexpected IPC command: {other}"),
        }
    });
    MockKiCad {
        server,
        commit_action: commit_actions,
    }
}

#[tokio::test]
async fn closed_board_places_table_in_mm_and_mils_and_preserves_crlf() {
    let dir = tempfile::tempdir().unwrap();
    let h = handler("").await;

    let mm_board = write_board(dir.path(), TWO_LAYER);
    let res = call_table(
        &h,
        &mm_board,
        json!({ "layer": "User.Drawings", "x": 10.0, "y": 20.0 }),
    )
    .await;
    assert!(!res.is_error, "{}", body(&res));
    let out = body(&res);
    assert_eq!(out["source"], "file");
    assert_eq!(out["saved"], true);
    assert_eq!(out["layer"], "Dwgs.User");
    assert_eq!(out["units"], "mm");
    assert_eq!(out["x_mm"], 10.0);
    assert_eq!(out["y_mm"], 20.0);
    assert_eq!(out["height_mm"], 40.0);
    assert_eq!(out["column_count"], 7);
    assert_eq!(out["row_count"], 10);
    assert_eq!(out["rows"][0][0], "Layer Name");
    assert_eq!(out["rows"][3][3], "0.012 mm");
    assert_eq!(out["rows"][5][2], "FR4");
    assert_eq!(out["fallback_reason"]["kind"], "transport_unreachable");
    assert!(out["warning"].as_str().unwrap().contains("unreachable"));

    let saved = std::fs::read_to_string(&mm_board).unwrap();
    assert!(
        !saved.contains("\n\n\t(table"),
        "no blank line before table"
    );
    let tree = parse_sexp(&saved).unwrap();
    let tables = tree.find_all("table");
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].find_str("uuid"), out["uuid"].as_str());
    assert_eq!(tables[0].find_str("layer"), Some("Dwgs.User"));

    let no_nl_src = TWO_LAYER
        .trim_end()
        .strip_suffix(')')
        .unwrap()
        .trim_end()
        .to_string()
        + ")";
    let no_nl_board = dir.path().join("no_nl.kicad_pcb");
    std::fs::write(&no_nl_board, &no_nl_src).unwrap();
    let res = call_table(
        &h,
        &no_nl_board,
        json!({ "layer": "Dwgs.User", "x": 10.0, "y": 20.0 }),
    )
    .await;
    assert!(!res.is_error, "{}", body(&res));
    let no_nl_saved = std::fs::read_to_string(&no_nl_board).unwrap();
    let no_nl_tree = parse_sexp(&no_nl_saved).expect("saved board parses");
    assert_eq!(no_nl_tree.find_all("table").len(), 1);

    let crlf_src = MATERIALS.replace("\r\n", "\n").replace('\n', "\r\n");
    let mils_board = dir.path().join("mils.kicad_pcb");
    std::fs::write(&mils_board, &crlf_src).unwrap();
    let res = call_table(
        &h,
        &mils_board,
        json!({ "layer": "Dwgs.User", "x": 5.0, "y": 5.0, "units": "mils" }),
    )
    .await;
    assert!(!res.is_error, "{}", body(&res));
    let out = body(&res);
    assert_eq!(out["units"], "mils");
    assert_eq!(out["rows"][4][3], "1.37795 mils");
    let after = std::fs::read_to_string(&mils_board).unwrap();
    assert!(!after.replace("\r\n", "").contains('\n'), "CRLF preserved");
}

#[tokio::test]
async fn closed_board_refusals_leave_files_untouched_without_reports() {
    let dir = tempfile::tempdir().unwrap();
    let h = handler("").await;

    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&h);

    // Missing board -> file_not_found
    let missing = dir.path().join("missing.kicad_pcb");
    let res = call_table(
        &h,
        &missing,
        json!({ "layer": "Dwgs.User", "x": 0, "y": 0 }),
    )
    .await;
    assert_refusal(&res, "file_not_found", "not found");

    // Directory -> invalid_argument
    let res = call_table(
        &h,
        dir.path(),
        json!({ "layer": "Dwgs.User", "x": 0, "y": 0 }),
    )
    .await;
    let out = assert_refusal(&res, "invalid_argument", "directory");
    assert_eq!(out["error"]["field"], "board");

    // Malformed board -> malformed_file
    let malformed = write_board(dir.path(), "(kicad_pcb (version 20260206)");
    let before = std::fs::read(&malformed).unwrap();
    let res = call_table(
        &h,
        &malformed,
        json!({ "layer": "Dwgs.User", "x": 0, "y": 0 }),
    )
    .await;
    assert_refusal(&res, "malformed_file", "wrote nothing");
    assert_eq!(std::fs::read(&malformed).unwrap(), before);

    // Wrong root tag -> malformed_file
    let wrong_root = dir.path().join("not_a_board.kicad_pcb");
    std::fs::write(
        &wrong_root,
        TWO_LAYER.replacen("(kicad_pcb", "(not_a_board", 1),
    )
    .unwrap();
    let before_root = std::fs::read(&wrong_root).unwrap();
    let res = call_table(
        &h,
        &wrong_root,
        json!({ "layer": "Dwgs.User", "x": 0, "y": 0 }),
    )
    .await;
    assert_refusal(&res, "malformed_file", "kicad_pcb");
    assert_eq!(std::fs::read(&wrong_root).unwrap(), before_root);

    // Invalid (general (thickness ...)) -> malformed_file
    let bad_thickness = dir.path().join("bad_thickness.kicad_pcb");
    std::fs::write(
        &bad_thickness,
        TWO_LAYER.replacen("(thickness 1.582)", "(thickness -10000000000000)", 1),
    )
    .unwrap();
    let before_thickness = std::fs::read(&bad_thickness).unwrap();
    let res = call_table(
        &h,
        &bad_thickness,
        json!({ "layer": "Dwgs.User", "x": 0, "y": 0 }),
    )
    .await;
    assert_refusal(&res, "malformed_file", "thickness");
    assert_eq!(std::fs::read(&bad_thickness).unwrap(), before_thickness);

    // Old format version -> plan_blocked
    let old_ver = dir.path().join("old.kicad_pcb");
    std::fs::write(
        &old_ver,
        TWO_LAYER.replacen("(version 20260206)", "(version 20171130)", 1),
    )
    .unwrap();
    let before = std::fs::read(&old_ver).unwrap();
    let res = call_table(
        &h,
        &old_ver,
        json!({ "layer": "Dwgs.User", "x": 0, "y": 0 }),
    )
    .await;
    assert_refusal(&res, "plan_blocked", "20200922");
    assert_eq!(std::fs::read(&old_ver).unwrap(), before);

    // Irregular copper stack -> plan_blocked
    let odd = dir.path().join("odd.kicad_pcb");
    std::fs::write(
        &odd,
        TWO_LAYER.replacen(
            "(2 \"B.Cu\" signal)\n",
            "(4 \"In1.Cu\" signal)\n\t\t(2 \"B.Cu\" signal)\n",
            1,
        ),
    )
    .unwrap();
    let before = std::fs::read(&odd).unwrap();
    let res = call_table(&h, &odd, json!({ "layer": "Dwgs.User", "x": 0, "y": 0 })).await;
    assert_refusal(&res, "plan_blocked", "wrote nothing");
    assert_eq!(std::fs::read(&odd).unwrap(), before);

    let valid = dir.path().join("valid.kicad_pcb");
    std::fs::write(&valid, TWO_LAYER).unwrap();
    let before = std::fs::read(&valid).unwrap();

    // Disabled layer -> invalid_argument
    let res = call_table(&h, &valid, json!({ "layer": "User.9", "x": 0, "y": 0 })).await;
    let out = assert_refusal(&res, "invalid_argument", "not enabled");
    assert_eq!(out["error"]["field"], "layer");
    assert_eq!(std::fs::read(&valid).unwrap(), before);

    // Missing (layers ...) section -> malformed_file
    let no_layers = dir.path().join("no_layers.kicad_pcb");
    std::fs::write(&no_layers, "(kicad_pcb (version 20260206))").unwrap();
    let before_no_layers = std::fs::read(&no_layers).unwrap();
    let res = call_table(
        &h,
        &no_layers,
        json!({ "layer": "Dwgs.User", "x": 0, "y": 0 }),
    )
    .await;
    assert_refusal(&res, "malformed_file", "layers");
    assert_eq!(std::fs::read(&no_layers).unwrap(), before_no_layers);

    // Rescue -> invalid_argument even when Rescue is present in (layers ...)
    let with_rescue = dir.path().join("rescue.kicad_pcb");
    std::fs::write(
        &with_rescue,
        TWO_LAYER.replacen(
            "(17 \"Dwgs.User\" user \"User.Drawings\")\n",
            "(17 \"Dwgs.User\" user \"User.Drawings\")\n\t\t(37 \"Rescue\" user)\n",
            1,
        ),
    )
    .unwrap();
    let before_rescue = std::fs::read(&with_rescue).unwrap();
    let res = call_table(
        &h,
        &with_rescue,
        json!({ "layer": "Rescue", "x": 0, "y": 0 }),
    )
    .await;
    let out = assert_refusal(&res, "invalid_argument", "does not keep");
    assert_eq!(out["error"]["field"], "layer");
    assert_eq!(std::fs::read(&with_rescue).unwrap(), before_rescue);

    // Invalid units ("in" and null) -> invalid_argument
    for bad_units in [json!("in"), json!(null)] {
        let res = call_table(
            &h,
            &valid,
            json!({ "layer": "Dwgs.User", "x": 0, "y": 0, "units": bad_units }),
        )
        .await;
        let out = assert_refusal(&res, "invalid_argument", "units");
        assert_eq!(out["error"]["field"], "units");
        assert_eq!(std::fs::read(&valid).unwrap(), before);
    }

    // Out-of-range x / y -> invalid_argument
    let res = call_table(
        &h,
        &valid,
        json!({ "layer": "Dwgs.User", "x": 3000.0, "y": 0 }),
    )
    .await;
    let out = assert_refusal(&res, "invalid_argument", "coordinate range");
    assert_eq!(out["error"]["field"], "x");
    assert_eq!(std::fs::read(&valid).unwrap(), before);

    let res = call_table(
        &h,
        &valid,
        json!({ "layer": "Dwgs.User", "x": 0, "y": -3000.0 }),
    )
    .await;
    let out = assert_refusal(&res, "invalid_argument", "coordinate range");
    assert_eq!(out["error"]["field"], "y");
    assert_eq!(std::fs::read(&valid).unwrap(), before);

    // x + width overflow -> invalid_argument
    let res = call_table(
        &h,
        &valid,
        json!({ "layer": "Dwgs.User", "x": 2146.0, "y": 0 }),
    )
    .await;
    let out = assert_refusal(&res, "invalid_argument", "extends outside");
    assert_eq!(out["error"]["field"], "x");
    assert_eq!(std::fs::read(&valid).unwrap(), before);

    // Concurrent external save before replace -> conflict
    let conflict_board = dir.path().join("conflict.kicad_pcb");
    std::fs::write(&conflict_board, TWO_LAYER).unwrap();
    let other_save = TWO_LAYER.replacen("(thickness 1.582)", "(thickness 1.600)", 1);
    copperpour_sexp::writer::test_hooks::save_before_compare(&conflict_board, other_save.clone());
    let res = call_table(
        &h,
        &conflict_board,
        json!({ "layer": "Dwgs.User", "x": 10, "y": 20 }),
    )
    .await;
    assert_refusal(&res, "conflict", "changed");
    assert_eq!(
        std::fs::read_to_string(&conflict_board).unwrap(),
        other_save
    );

    #[cfg(feature = "issue-reporting")]
    {
        assert!(reporter.list_pending().is_empty());
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn live_ipc_success_unsupported_busy_disabled_mismatch_and_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let board = write_board(dir.path(), TWO_LAYER);
    let before = std::fs::read(&board).unwrap();

    // Success + readback uses the live snapshot, not the saved file on disk.
    let live_two_layer = TWO_LAYER.replacen("(thickness 0.035)", "(thickness 0.07)", 1);
    assert_ne!(live_two_layer, TWO_LAYER);
    let kicad = mock_kicad(&board, true, live_two_layer, MockMode::Success);
    let h = handler(kicad.server.address()).await;
    let res = call_table(
        &h,
        &board,
        json!({ "layer": "Dwgs.User", "x": 10, "y": 20 }),
    )
    .await;
    assert!(!res.is_error, "{}", body(&res));
    let out = body(&res);
    assert_eq!(out["source"], "ipc");
    assert_eq!(out["saved"], false);
    assert_eq!(out["uuid"], "table-uuid-908");
    assert_eq!(out["x_mm"], 10.0);
    assert_eq!(out["y_mm"], 20.0);
    assert_eq!(out["column_count"], 7);
    assert_eq!(out["row_count"], 10);
    assert_eq!(out["rows"][0][0], "Layer Name");
    let fcu = out["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[0] == "F.Cu")
        .expect("F.Cu row");
    assert_eq!(fcu[3], "0.07 mm");
    assert_eq!(
        kicad.commit_action.lock().unwrap().as_deref(),
        Some("CMA_COMMIT")
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);

    // Expected live refusals must not capture issue reports.
    for (label, layer, mode, expected_kind, needle, expected_commit) in [
        (
            "invalid_type",
            "Dwgs.User",
            MockMode::InvalidType,
            "unsupported_capability",
            "10.0.7",
            Some("CMA_DROP"),
        ),
        (
            "unhandled_create",
            "Dwgs.User",
            MockMode::UnhandledCreate,
            "unsupported_capability",
            "10.0.7",
            Some("CMA_DROP"),
        ),
        (
            "unhandled_save",
            "Dwgs.User",
            MockMode::UnhandledSave,
            "unsupported_capability",
            "10.0.7",
            None,
        ),
        (
            "busy_save",
            "Dwgs.User",
            MockMode::BusySave,
            "plan_blocked",
            "busy",
            None,
        ),
        (
            "disabled_layer",
            "User.9",
            MockMode::Success,
            "invalid_argument",
            "not enabled",
            None,
        ),
    ] {
        let kicad = mock_kicad(&board, true, TWO_LAYER.to_string(), mode);
        let h = handler(kicad.server.address()).await;
        #[cfg(feature = "issue-reporting")]
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&h);

        let res = call_table(&h, &board, json!({ "layer": layer, "x": 10, "y": 20 })).await;
        let out = assert_refusal(&res, expected_kind, needle);
        if expected_kind == "unsupported_capability" {
            assert_eq!(out["error"]["kicad_version"], "10.0.6", "{label}: {out}");
        }
        if layer == "User.9" {
            assert_eq!(out["error"]["field"], "layer", "{label}: {out}");
        }
        assert_eq!(
            kicad.commit_action.lock().unwrap().as_deref(),
            expected_commit,
            "{label}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), before, "{label}");
        #[cfg(feature = "issue-reporting")]
        {
            assert!(reporter.list_pending().is_empty(), "{label}");
            assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0, "{label}");
        }
    }

    // Per-item rejection (ISC_INVALID_DATA) drops commit and surfaces handler_error.
    let kicad = mock_kicad(&board, true, TWO_LAYER.to_string(), MockMode::ItemRejected);
    let h = handler(kicad.server.address()).await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&h);
    let res = call_table(
        &h,
        &board,
        json!({ "layer": "Dwgs.User", "x": 10, "y": 20 }),
    )
    .await;
    assert_refusal(&res, "handler_error", "ISC_INVALID_DATA");
    assert_refusal(&res, "handler_error", "invalid table geometry");
    assert_eq!(
        kicad.commit_action.lock().unwrap().as_deref(),
        Some("CMA_DROP")
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
    #[cfg(feature = "issue-reporting")]
    {
        assert_eq!(reporter.list_pending().len(), 1);
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    // ISC_INVALID_TYPE whose CmaDrop fails must surface ipc_outcome_unknown, not unsupported_capability.
    let kicad = mock_kicad(
        &board,
        true,
        TWO_LAYER.to_string(),
        MockMode::InvalidTypeDropFailed,
    );
    let h = handler(kicad.server.address()).await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&h);
    let res = call_table(
        &h,
        &board,
        json!({ "layer": "Dwgs.User", "x": 10, "y": 20 }),
    )
    .await;
    assert_refusal(&res, "ipc_outcome_unknown", "rollback also failed");
    assert_eq!(
        kicad.commit_action.lock().unwrap().as_deref(),
        Some("CMA_DROP")
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
    #[cfg(feature = "issue-reporting")]
    {
        assert!(reporter.list_pending().is_empty());
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    // Post-commit readback error (GetItemsById returns AsBusy) -> mutation_outcome_uncertain
    let kicad = mock_kicad(&board, true, TWO_LAYER.to_string(), MockMode::ReadbackBusy);
    let h = handler(kicad.server.address()).await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&h);
    let res = call_table(
        &h,
        &board,
        json!({ "layer": "Dwgs.User", "x": 10, "y": 20 }),
    )
    .await;
    assert_refusal(&res, "mutation_outcome_uncertain", "table-uuid-908");
    assert_refusal(&res, "mutation_outcome_uncertain", "open board");
    assert_refusal(&res, "mutation_outcome_uncertain", "in KiCad");
    assert_eq!(
        kicad.commit_action.lock().unwrap().as_deref(),
        Some("CMA_COMMIT")
    );
    assert_eq!(std::fs::read(&board).unwrap(), before);
    #[cfg(feature = "issue-reporting")]
    {
        assert_eq!(reporter.list_pending().len(), 1);
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    // Post-commit readback mismatch -> mutation_outcome_uncertain
    let kicad = mock_kicad(
        &board,
        true,
        TWO_LAYER.to_string(),
        MockMode::ReadbackMismatch,
    );
    let h = handler(kicad.server.address()).await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&h);
    let res = call_table(
        &h,
        &board,
        json!({ "layer": "Dwgs.User", "x": 10, "y": 20 }),
    )
    .await;
    assert_refusal(&res, "mutation_outcome_uncertain", "table-uuid-908");
    assert_refusal(&res, "mutation_outcome_uncertain", "WRONG");
    assert_refusal(&res, "mutation_outcome_uncertain", "open board");
    assert_refusal(&res, "mutation_outcome_uncertain", "in KiCad");
    #[cfg(feature = "issue-reporting")]
    {
        assert_eq!(reporter.list_pending().len(), 1);
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    // Board not open -> file fallback with fallback_reason + warning
    let fallback_board = dir.path().join("not_open.kicad_pcb");
    std::fs::write(&fallback_board, TWO_LAYER).unwrap();
    let kicad = mock_kicad(
        &fallback_board,
        false,
        TWO_LAYER.to_string(),
        MockMode::Success,
    );
    let h = handler(kicad.server.address()).await;
    let res = call_table(
        &h,
        &fallback_board,
        json!({ "layer": "Dwgs.User", "x": 10, "y": 20 }),
    )
    .await;
    assert!(!res.is_error, "{}", body(&res));
    let out = body(&res);
    assert_eq!(out["source"], "file");
    assert_eq!(out["saved"], true);
    assert_eq!(out["fallback_reason"]["kind"], "board_not_open");
    assert!(out["warning"].is_string());
}
