use super::*;

/// Deliberately empty ipc_address: with_ipc fails fast against it, so the
/// handler takes the file path this PR changes.
use copperpour_tool_api::test_support::test_ctx;

/// A board saved before anything was placed on it: the empty stub the
/// file-only reader kept reporting.
const EMPTY_STUB: &str = "(kicad_pcb\n\t(version 20260206)\n\t(paper \"A3\")\n)\n";

async fn board_info(
    board: &std::path::Path,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> serde_json::Value {
    let result = handle_get_board_info(&json!({ "board": board.to_str().unwrap() }), ctx)
        .await
        .expect("handler should succeed");
    assert!(!result.is_error, "{:?}", result.content);
    match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
        other => panic!("expected text content, got {other:?}"),
    }
}

/// A custom size is `(paper "User" W H)`: the name alone answers nothing,
/// so the dimensions ride along. This is the defect in #219 — the response
/// used to carry only the token "User".
#[tokio::test]
async fn a_user_paper_size_reports_its_dimensions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb\n\t(version 20260206)\n\t(paper \"User\" 431.8 279.4)\n)\n",
    )
    .unwrap();

    let info = board_info(&board, &test_ctx()).await;

    assert_eq!(info["paper"], json!("User"));
    assert_eq!(
        info["paper_size_mm"],
        json!({"width": 431.8, "height": 279.4})
    );
}

/// A named size implies its dimensions, so `paper_size_mm` is null rather
/// than a redundant copy of what every caller already knows about A3.
#[tokio::test]
async fn a_named_paper_size_reports_no_dimensions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, EMPTY_STUB).unwrap();

    let info = board_info(&board, &test_ctx()).await;

    assert_eq!(info["paper"], json!("A3"));
    assert_eq!(info["paper_size_mm"], serde_json::Value::Null);
}

/// KiCad writes `portrait` after a named size only; a custom page is portrait
/// when it is taller than it is wide.
#[tokio::test]
async fn the_saved_page_reports_its_orientation() {
    for (paper, portrait) in [
        ("\"A3\"", false),
        ("\"A3\" portrait", true),
        ("\"User\" 431.8 279.4", false),
        ("\"User\" 279.4 431.8", true),
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            &board,
            format!("(kicad_pcb\n\t(version 20260206)\n\t(paper {paper})\n)\n"),
        )
        .unwrap();

        let info = board_info(&board, &test_ctx()).await;

        assert_eq!(info["portrait"], json!(portrait), "{paper}");
    }
}
