//! The board-graphics tools (`set_board_size`, `add_board_outline`,
//! `add_board_text`, `import_svg_logo`) went to IPC on `with_ipc(..).is_ok()`,
//! which conflated "no KiCAD there" with "KiCAD said no" and ignored the
//! `board` argument entirely. Both halves are covered here: a reachable KiCAD
//! that refuses must leave the file alone, and an unreachable one must still
//! produce the file edit.
use super::mounting_hole_tests::{blank_board, ctx_with_ipc, result_text, spawn_rejecting_kicad};
use super::*;

fn board_args(board: &std::path::Path) -> serde_json::Value {
    json!({
        "board": board.to_str().unwrap(),
        "x1": 10.0, "y1": 10.0, "x2": 30.0, "y2": 25.0
    })
}

#[tokio::test]
async fn outline_on_a_rejecting_kicad_never_touches_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read_to_string(&board).unwrap();

    let server = spawn_rejecting_kicad();
    let ctx = ctx_with_ipc(server.address().to_string());
    let res = handle_add_board_outline(&board_args(&board), &ctx)
        .await
        .unwrap();

    assert!(res.is_error, "a rejection must not be reported as success");
    assert!(
        result_text(&res).contains("board file was not modified"),
        "{}",
        result_text(&res)
    );
    assert_eq!(
        std::fs::read_to_string(&board).unwrap(),
        before,
        "a reachable KiCAD refused, so the file must be untouched"
    );
}

#[tokio::test]
async fn outline_on_an_unreachable_kicad_edits_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());

    // Empty ipc_address classifies as TransportUnreachable: no live KiCAD
    // can be holding this board, so the file edit is safe.
    let ctx = ctx_with_ipc(String::new());
    let res = handle_add_board_outline(&board_args(&board), &ctx)
        .await
        .unwrap();
    assert!(!res.is_error, "handler errored: {:?}", res.content);

    let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
    assert_eq!(parsed["source"], json!("file"));

    let updated = std::fs::read_to_string(&board).unwrap();
    assert_eq!(
        updated.matches("Edge.Cuts").count(),
        4,
        "expected four outline segments: {updated}"
    );
}

#[tokio::test]
async fn rounded_outline_file_fallback_writes_real_kicad_arcs() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let ctx = ctx_with_ipc(String::new());
    let mut args = board_args(&board);
    args["corner_radius"] = json!(3.0);

    let result = handle_add_board_outline(&args, &ctx).await.unwrap();
    assert!(!result.is_error, "handler errored: {:?}", result.content);
    let response: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
    assert_eq!(response["corner_radius"], 3.0);
    assert_eq!(response["line_count"], 4);
    assert_eq!(response["arc_count"], 4);

    let updated = std::fs::read_to_string(&board).unwrap();
    assert_eq!(updated.matches("(gr_line").count(), 4, "{updated}");
    assert_eq!(updated.matches("(gr_arc").count(), 4, "{updated}");
    parse_sexp(&updated).expect("rounded outline remains valid KiCad S-expression");
}

#[tokio::test]
async fn board_text_on_a_rejecting_kicad_never_touches_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read_to_string(&board).unwrap();

    let server = spawn_rejecting_kicad();
    let ctx = ctx_with_ipc(server.address().to_string());
    let args = json!({
        "board": board.to_str().unwrap(),
        "text": "REV A", "x": 5.0, "y": 5.0
    });
    let res = handle_add_board_text(&args, &ctx).await.unwrap();

    assert!(res.is_error, "a rejection must not be reported as success");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}

#[tokio::test]
async fn set_board_size_on_a_rejecting_kicad_never_touches_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let board = blank_board(dir.path());
    let before = std::fs::read_to_string(&board).unwrap();

    let server = spawn_rejecting_kicad();
    let ctx = ctx_with_ipc(server.address().to_string());
    let args = json!({
        "board": board.to_str().unwrap(),
        "width": 20.0, "height": 15.0
    });
    let res = handle_set_board_size(&args, &ctx).await.unwrap();

    assert!(res.is_error, "a rejection must not be reported as success");
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
}
