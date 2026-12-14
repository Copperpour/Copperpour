use super::*;
use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use std::sync::Arc;

pub(super) fn ctx_with_ipc(ipc_address: String) -> ToolContext {
    ToolContext::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address,
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    )
}

pub(super) fn blank_board(dir: &std::path::Path) -> std::path::PathBuf {
    let board = dir.join("board.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb\n  (version 20250610)\n  (generator \"copperpour\")\n  (paper \"A4\")\n  (net 0 \"\")\n)\n",
    )
    .unwrap();
    board
}

pub(super) fn result_text(res: &CallToolResult) -> String {
    match res.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    }
}

/// A rep0 endpoint that completes every round-trip with an error status —
/// a live KiCAD saying no. Mirrors the helper of the same name in
/// `pcb_components`, which guards `place_component`'s fallback.
pub(super) fn spawn_rejecting_kicad() -> crate::test_support::MockIpcServer {
    crate::test_support::MockIpcServer::spawn("rejecting-board", |_| {
        copperpour_ipc::proto::kiapi::common::ApiResponse {
            status: Some(copperpour_ipc::proto::kiapi::common::ApiResponseStatus {
                status: copperpour_ipc::proto::kiapi::common::ApiStatusCode::AsBadRequest as i32,
                error_message: "mock rejects everything".to_string(),
            }),
            header: None,
            message: None,
        }
    })
}

#[test]
fn mounting_hole_pad_is_an_unplated_hole_with_no_annulus() {
    let pad = mounting_hole_pad(3.2);
    assert_eq!(pad.pad_type, "np_thru_hole");
    assert_eq!(pad.shape, "circle");
    assert_eq!(pad.drill_x, Some(3.2));
    assert_eq!(pad.drill_y, Some(3.2));
    assert!(!pad.drill_oval);
    // Pad equals drill, as KiCad's own plain MountingHole_* footprints are
    // (#462); and it matches the (size …) the file path writes, so a hole
    // placed over IPC and one written to the file are the same hole.
    assert_eq!(pad.size_x, 3.2);
    assert_eq!(pad.size_y, 3.2);
    assert_eq!(pad.layers, ["*.Cu", "*.Mask"]);
    assert_eq!(pad.x, 0.0);
    assert_eq!(pad.y, 0.0);
}

/// The bug: `add_mounting_hole` only ever edited the board file. Against a
/// KiCAD holding the board open, the hole never appeared in the session and
/// the next save discarded it — three calls, a success JSON each time, zero
/// footprints on the board. A reachable KiCAD must now fail closed.
#[tokio::test]
async fn a_reachable_kicad_that_rejects_never_touches_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read_to_string(&board).unwrap();

    let server = spawn_rejecting_kicad();
    let ctx = ctx_with_ipc(server.address().to_string());
    let args = json!({
        "board": board.to_str().unwrap(),
        "x": 5.0, "y": 6.0, "drill_diameter": 3.2, "reference": "H1"
    });
    let res = handle_add_mounting_hole(&args, &ctx).await.unwrap();

    assert!(res.is_error, "a rejection must not be reported as success");
    let text = result_text(&res);
    assert!(
        text.contains("rejected the mounting hole") && text.contains("not modified"),
        "the error must say the file was left alone: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        before,
        "a reachable KiCAD that says no must never trigger the file fallback"
    );
}

#[tokio::test]
async fn an_unreachable_kicad_still_falls_back_to_the_board_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());

    // Empty ipc_address is classified TransportUnreachable, so no live
    // KiCAD can be holding this board.
    let ctx = ctx_with_ipc(String::new());
    let args = json!({
        "board": board.to_str().unwrap(),
        "x": 5.0, "y": 6.0, "drill_diameter": 3.2, "reference": "H1"
    });
    let res = handle_add_mounting_hole(&args, &ctx).await.unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);

    let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(parsed["source"], json!("file"));
    assert_eq!(parsed["reference"], json!("H1"));

    let updated = std::fs::read_to_string(&board).unwrap();
    assert!(
        updated.contains("(pad \"\" np_thru_hole circle"),
        "{updated}"
    );
    assert!(updated.contains("(drill 3.2)"), "{updated}");
    assert!(updated.contains("\"H1\""), "{updated}");
}
