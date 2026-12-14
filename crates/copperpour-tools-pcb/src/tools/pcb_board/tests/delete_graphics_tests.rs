//! `add_board_outline` appends (and `set_board_size` did until
//! mixelpixx/Konnect#314), so an outline was write-once: a second call left two
//! overlapping rectangles and a DRC failure, and shrinking a board meant
//! deleting the old edges by hand in KiCad. `delete_graphics` is the missing
//! delete verb.
use super::*;
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use copperpour_ipc::proto::kiapi;
use prost::Message;
use std::sync::{Arc, Mutex};

/// Tab-indented like KiCad 10's own writer, with a graphic *inside* a
/// footprint that no filter may ever reach.
const BOARD: &str = "(kicad_pcb\n\
    \t(version 20260206)\n\
    \t(paper \"A4\")\n\
    \t(gr_line\n\t\t(start 0 0)\n\t\t(end 100 0)\n\t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"edge-top\")\n\t)\n\
    \t(gr_line\n\t\t(start 100 0)\n\t\t(end 100 60)\n\t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"edge-right\")\n\t)\n\
    \t(gr_text \"REV A\"\n\t\t(at 10 10 0)\n\t\t(layer \"F.SilkS\")\n\t\t(uuid \"silk-text\")\n\t)\n\
    \t(gr_circle\n\t\t(center 5 5)\n\t\t(end 7 5)\n\t\t(layer \"F.SilkS\")\n\t\t(uuid \"silk-dot\")\n\t)\n\
    \t(footprint \"R_0402\"\n\t\t(at 20 20)\n\
    \t\t(gr_line\n\t\t\t(start 0 0)\n\t\t\t(end 1 0)\n\t\t\t(layer \"Edge.Cuts\")\n\t\t\t(uuid \"inside-footprint\")\n\t\t)\n\
    \t\t(uuid \"fp1\")\n\t)\n\
    \t(zone (net 1) (layer \"F.Cu\") (uuid \"zone1\"))\n\
    )\n";

async fn delete_graphics(
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
    args: serde_json::Value,
) -> (serde_json::Value, bool) {
    let result = handle_delete_graphics(&args, ctx)
        .await
        .expect("handler should succeed");
    let body = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    };
    (serde_json::from_str(&body).unwrap(), result.is_error)
}

fn offline() -> ToolContext {
    ctx_talking_to(String::new())
}

fn board_file() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, BOARD).unwrap();
    (dir, path)
}

#[tokio::test]
async fn clearing_edge_cuts_leaves_the_rest_of_the_board() {
    let (_dir, board) = board_file();

    let (body, is_error) = delete_graphics(
        &offline(),
        json!({
            "board": board.to_str().unwrap(),
            "layer": "Edge.Cuts"
        }),
    )
    .await;

    assert!(!is_error, "{body}");
    assert_eq!(body["deleted"], json!(2));
    assert_eq!(body["source"], json!("file"));

    let updated = std::fs::read_to_string(&board).unwrap();
    assert!(!updated.contains("edge-top"));
    assert!(!updated.contains("edge-right"));
    // A footprint's own graphics are the footprint's, whatever layer they
    // claim — cutting one out would corrupt the part.
    assert!(updated.contains("inside-footprint"));
    assert!(updated.contains("silk-text"));
    assert!(updated.contains("zone1"));
    parse_sexp(&updated).expect("the board still parses");
}

/// The whole point of the tool: place an outline, clear it, place a
/// smaller one, and end up with exactly one rectangle.
#[tokio::test]
async fn an_outline_can_be_replaced_by_clearing_it_first() {
    let (_dir, board) = board_file();
    let ctx = offline();
    let args = json!({ "board": board.to_str().unwrap() });

    delete_graphics(
        &ctx,
        json!({ "board": board.to_str().unwrap(), "layer": "Edge.Cuts" }),
    )
    .await;
    let mut outline = args.clone();
    outline["x1"] = json!(0.0);
    outline["y1"] = json!(0.0);
    outline["x2"] = json!(50.0);
    outline["y2"] = json!(30.0);
    handle_add_board_outline(&outline, &ctx).await.unwrap();

    let updated = std::fs::read_to_string(&board).unwrap();
    let edges = read_file_graphics(&updated)
        .into_iter()
        .filter(|g| g.layer == "Edge.Cuts")
        .count();
    assert_eq!(edges, 4, "one rectangle, not two overlapping ones");
}

#[tokio::test]
async fn a_dry_run_reports_the_matches_and_changes_nothing() {
    let (_dir, board) = board_file();

    let (body, is_error) = delete_graphics(
        &offline(),
        json!({
            "board": board.to_str().unwrap(),
            "layer": "Edge.Cuts",
            "dry_run": true
        }),
    )
    .await;

    assert!(!is_error, "{body}");
    assert_eq!(body["count"], json!(2));
    assert_eq!(body["deleted"], json!(0));
    assert_eq!(body["graphics"][0]["uuid"], json!("edge-top"));
    assert_eq!(body["graphics"][0]["type"], json!("line"));
    assert_eq!(body["graphics"][0]["x"], json!(0.0));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

#[tokio::test]
async fn a_uuid_filter_deletes_exactly_that_graphic() {
    let (_dir, board) = board_file();

    let (body, _) = delete_graphics(
        &offline(),
        json!({
            "board": board.to_str().unwrap(),
            "uuids": ["silk-text"]
        }),
    )
    .await;

    assert_eq!(body["deleted"], json!(1));
    let updated = std::fs::read_to_string(&board).unwrap();
    assert!(!updated.contains("silk-text"));
    assert!(updated.contains("silk-dot"));
}

#[tokio::test]
async fn filters_combine() {
    let (_dir, board) = board_file();

    let (body, _) = delete_graphics(
        &offline(),
        json!({
            "board": board.to_str().unwrap(),
            "layer": "F.SilkS",
            "types": ["circle"]
        }),
    )
    .await;

    assert_eq!(body["deleted"], json!(1));
    assert_eq!(body["graphics"][0]["uuid"], json!("silk-dot"));
    assert!(std::fs::read_to_string(&board)
        .unwrap()
        .contains("silk-text"));
}

/// Omitting every filter would wipe the board's artwork, which no caller
/// means by leaving the arguments out.
#[tokio::test]
async fn a_call_with_no_filter_is_refused() {
    let (_dir, board) = board_file();

    let (body, is_error) =
        delete_graphics(&offline(), json!({ "board": board.to_str().unwrap() })).await;

    assert!(is_error);
    assert_eq!(body["error"]["kind"], json!("invalid_argument"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

#[tokio::test]
async fn an_unknown_type_names_the_valid_ones() {
    let (_dir, board) = board_file();

    let (body, is_error) = delete_graphics(
        &offline(),
        json!({
            "board": board.to_str().unwrap(),
            "types": ["gr_line"]
        }),
    )
    .await;

    assert!(is_error);
    assert_eq!(body["error"]["kind"], json!("invalid_argument"));
    assert!(body["message"].as_str().unwrap().contains("line, rect"));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

fn packed_segment(uuid: &str, layer: &str) -> prost_types::Any {
    let mut shape = copperpour_ipc::builders::board_segment(layer, 0.05, 0.0, 0.0, 10.0, 0.0);
    shape.id = Some(kiapi::common::types::Kiid {
        value: uuid.to_string(),
    });
    copperpour_ipc::builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
}

/// A KiCad holding `board`, recording the UUIDs requested by DeleteItems.
fn spawn_kicad_with_shapes(
    board: &std::path::Path,
    shapes: Vec<prost_types::Any>,
    deleted: Arc<Mutex<Vec<String>>>,
    delete_rejection: Option<kiapi::common::commands::ItemDeletionStatus>,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board(board, move |command| {
        if command.type_url.ends_with("GetItems") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: shapes.clone(),
                },
                "kiapi.common.commands.GetItemsResponse",
            ))
        } else if command.type_url.ends_with("DeleteItems") {
            let delete =
                kiapi::common::commands::DeleteItems::decode(command.value.as_slice()).unwrap();
            deleted
                .lock()
                .unwrap()
                .extend(delete.item_ids.iter().map(|id| id.value.clone()));
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::DeleteItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    deleted_items: delete_rejection
                        .into_iter()
                        .flat_map(|status| {
                            delete.item_ids.iter().cloned().map(move |id| {
                                kiapi::common::commands::ItemDeletionResult {
                                    id: Some(id),
                                    status: status as i32,
                                }
                            })
                        })
                        .collect(),
                },
                "kiapi.common.commands.DeleteItemsResponse",
            ))
        } else {
            None
        }
    })
}

#[tokio::test]
async fn live_delete_uses_the_declared_graphic_type_and_leaves_the_file_alone() {
    let (_dir, board) = board_file();
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let mut other_package = packed_segment("other-edge", "Edge.Cuts");
    other_package.type_url = "type.googleapis.com/other.kiapi.board.types.BoardGraphicShape".into();
    let server = spawn_kicad_with_shapes(
        &board,
        vec![
            packed_segment("live-edge", "Edge.Cuts"),
            other_package,
            packed_segment("live-silk", "F.SilkS"),
        ],
        deleted.clone(),
        None,
    );
    let response = call_live_delete_graphics(&server, &board).await;
    let body: serde_json::Value =
        serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(response["isError"], false, "{body}");
    assert_eq!(body["source"], json!("ipc"));
    assert_eq!(body["count"], json!(1));
    assert_eq!(body["deleted"], json!(1));
    assert_eq!(*deleted.lock().unwrap(), vec!["live-edge".to_string()]);
    // The file is the last save; KiCad owns the board, so it stays as-is.
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

async fn call_live_delete_graphics(
    server: &crate::test_support::MockIpcServer,
    board: &std::path::Path,
) -> serde_json::Value {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 589, "method": "tools/call",
            "params": {"name": "delete_graphics", "arguments": {
                "board": board, "layer": "Edge.Cuts"
            }}
        }))
        .await
        .unwrap()
        .result
        .unwrap()
}

#[tokio::test]
async fn live_graphic_delete_rejection_does_not_fall_back_to_the_saved_board() {
    let (_dir, board) = board_file();
    let deleted = Arc::new(Mutex::new(Vec::new()));
    let server = spawn_kicad_with_shapes(
        &board,
        vec![packed_segment("edge-top", "Edge.Cuts")],
        deleted.clone(),
        Some(kiapi::common::commands::ItemDeletionStatus::IdsImmutable),
    );
    let response = call_live_delete_graphics(&server, &board).await;
    assert_eq!(response["isError"], true);
    let body: serde_json::Value =
        serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    let recovery = &body["recovery"];
    assert_eq!(recovery["cause"], "kicad_api_rejection");
    assert_eq!(recovery["mutation_outcome"], "unknown");
    assert_eq!(recovery["retry_safe"], false);
    assert_eq!(recovery["evidence"]["rollback"], "not_established");
    assert_eq!(
        recovery["evidence"]["rejected_items"],
        json!([
            {"kiid": "edge-top", "status": "IDS_IMMUTABLE"}
        ])
    );
    assert_eq!(*deleted.lock().unwrap(), ["edge-top"]);
    // The matching edge also exists in the file: a fallthrough would remove it.
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}

#[tokio::test]
async fn a_filter_matching_nothing_deletes_nothing() {
    let (_dir, board) = board_file();

    let (body, is_error) = delete_graphics(
        &offline(),
        json!({
            "board": board.to_str().unwrap(),
            "layer": "B.SilkS"
        }),
    )
    .await;

    assert!(!is_error, "{body}");
    assert_eq!(body["count"], json!(0));
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
}
