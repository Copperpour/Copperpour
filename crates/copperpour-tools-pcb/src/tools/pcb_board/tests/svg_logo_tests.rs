use super::*;
use crate::tools::pcb_board::board_mock::ctx_talking_to;

fn test_ctx() -> ToolContext {
    ctx_talking_to(String::new())
}

fn blank_board() -> &'static str {
    "(kicad_pcb\n  (version 20250610)\n  (generator \"copperpour\")\n  (paper \"A4\")\n  (net 0 \"\")\n)\n"
}

fn rect_svg() -> &'static str {
    r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <path d="M0 0 L100 0 L100 100 L0 100 Z" fill="black"/>
    </svg>"##
}

#[test]
fn format_gr_poly_contains_layer_fill_and_points() {
    let sexp = format_gr_poly(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)], "F.SilkS");
    assert!(sexp.contains("(gr_poly"));
    assert!(sexp.contains("(fill solid)"));
    assert!(sexp.contains("(layer \"F.SilkS\")"));
    assert!(sexp.contains("(xy 1 0)") || sexp.contains("(xy 1.0 0)"));
}

#[tokio::test]
async fn import_svg_logo_file_fallback_places_polygon() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board_path = dir.path().join("board.kicad_pcb");
    let svg_path = dir.path().join("logo.svg");
    std::fs::write(&board_path, blank_board()).unwrap();
    std::fs::write(&svg_path, rect_svg()).unwrap();

    let ctx = test_ctx();
    let args = json!({
        "board": board_path.to_str().unwrap(),
        "svg": svg_path.to_str().unwrap(),
        "width_mm": 10.0
    });

    let result = handle_import_svg_logo(&args, &ctx)
        .await
        .expect("handler should succeed");
    assert!(!result.is_error);

    let body = match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!("expected text content"),
    };
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["polygon_count"], json!(1));
    assert_eq!(parsed["source"], json!("file"));
    assert_eq!(parsed["layer"], json!("F.SilkS"));

    let updated = std::fs::read_to_string(&board_path).unwrap();
    assert!(updated.contains("(gr_poly"));
}

#[tokio::test]
async fn import_svg_logo_rejects_svg_with_no_fillable_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board_path = dir.path().join("board.kicad_pcb");
    let svg_path = dir.path().join("empty.svg");
    std::fs::write(&board_path, blank_board()).unwrap();
    std::fs::write(
        &svg_path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"##,
    )
    .unwrap();

    let ctx = test_ctx();
    let args = json!({
        "board": board_path.to_str().unwrap(),
        "svg": svg_path.to_str().unwrap(),
        "width_mm": 10.0
    });

    let result = handle_import_svg_logo(&args, &ctx).await.unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn import_svg_logo_missing_width_mm_returns_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board_path = dir.path().join("board.kicad_pcb");
    let svg_path = dir.path().join("logo.svg");
    std::fs::write(&board_path, blank_board()).unwrap();
    std::fs::write(&svg_path, rect_svg()).unwrap();

    let ctx = test_ctx();
    let args = json!({
        "board": board_path.to_str().unwrap(),
        "svg": svg_path.to_str().unwrap()
    });

    let result = handle_import_svg_logo(&args, &ctx).await.unwrap();
    assert!(result.is_error);
}
