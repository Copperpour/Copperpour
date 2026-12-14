use super::*;
use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use std::sync::Arc;

fn ctx() -> ToolContext {
    ToolContext::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::empty()),
    )
}

/// A KiCad-10-shaped board (tab indentation) already carrying a 20x10
/// outline at the origin, the way pcbnew saves one.
const BOARD_WITH_OUTLINE: &str = "(kicad_pcb\n\
    \t(version 20260206)\n\
    \t(generator \"pcbnew\")\n\
    \t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)\n\t)\n\
    \t(gr_line\n\t\t(start 0 0)\n\t\t(end 20 0)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
    \t(gr_line\n\t\t(start 20 0)\n\t\t(end 20 10)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
    \t(gr_line\n\t\t(start 20 10)\n\t\t(end 0 10)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
    \t(gr_line\n\t\t(start 0 10)\n\t\t(end 0 0)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
    )";

async fn resize(board_text: &str, w: f64, h: f64) -> (CallToolResult, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, board_text).unwrap();
    let result = handle_set_board_size(
        &serde_json::json!({
            "board": path.to_str().unwrap(),
            "width": w,
            "height": h
        }),
        &ctx(),
    )
    .await
    .unwrap();
    let after = std::fs::read_to_string(&path).unwrap();
    (result, after)
}

fn edge_cuts_lines(content: &str) -> usize {
    find_direct_child_blocks(content, "kicad_pcb")
        .into_iter()
        .filter(|&(s, e)| {
            let b = &content[s..e];
            b.starts_with("(gr_line") && b.contains("\"Edge.Cuts\"")
        })
        .count()
}

fn text_of_result(result: &CallToolResult) -> String {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    }
}

/// #314: since the first release this tool appended a second rectangle on
/// every call — the board accumulated outlines and failed DRC with a
/// self-intersecting Edge.Cuts while the tool reported success.
#[tokio::test]
async fn resizing_replaces_the_outline_instead_of_stacking_a_second_one() {
    let (result, after) = resize(BOARD_WITH_OUTLINE, 45.0, 30.0).await;
    assert!(!result.is_error);

    assert_eq!(
        edge_cuts_lines(&after),
        4,
        "exactly one rectangle must remain: {after}"
    );
    assert!(after.contains("(end 45"), "new width missing: {after}");
    assert!(
        !after.contains("(end 20 0)"),
        "old outline survived: {after}"
    );

    // And the response says what actually happened, not what was asked.
    let output: serde_json::Value = serde_json::from_str(&text_of_result(&result)).unwrap();
    assert_eq!(output["replaced_segments"], 4);
    assert_eq!(output["source"], "file");
}

/// Two resizes in a row must not accumulate either — the second replaces
/// the first rectangle.
#[tokio::test]
async fn a_second_resize_still_leaves_one_rectangle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, BOARD_WITH_OUTLINE).unwrap();
    for (w, h) in [(45.0, 30.0), (60.0, 40.0)] {
        let result = handle_set_board_size(
            &serde_json::json!({
                "board": path.to_str().unwrap(),
                "width": w,
                "height": h
            }),
            &ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);
    }
    let after = std::fs::read_to_string(&path).unwrap();
    assert_eq!(edge_cuts_lines(&after), 4, "{after}");
    assert!(after.contains("(end 60"), "{after}");
}

/// An empty board still gets its first outline (the old behavior that was
/// actually correct).
#[tokio::test]
async fn a_board_without_an_outline_gains_one() {
    let bare = "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n)";
    let (result, after) = resize(bare, 30.0, 20.0).await;
    assert!(!result.is_error);
    assert_eq!(edge_cuts_lines(&after), 4, "{after}");
}

/// An outline containing anything but plain segments refuses untouched:
/// silently deleting an arc or polygon outline would be guessing at
/// design intent.
#[tokio::test]
async fn a_curved_outline_refuses_and_the_file_is_untouched() {
    let curved = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(gr_line\n\t\t(start 0 0)\n\t\t(end 20 0)\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
        \t(gr_arc\n\t\t(start 20 0)\n\t\t(mid 25 5)\n\t\t(end 20 10)\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
        )";
    let (result, after) = resize(curved, 45.0, 30.0).await;
    assert!(result.is_error);
    assert_eq!(after, curved, "a refusal must not modify the file");
    let text = text_of_result(&result);
    assert!(text.contains("arc"), "the refusal names the shape: {text}");
}

/// The live-path classifier: a pad-typed `Any` must not be counted, a
/// non-Edge.Cuts segment must not be deleted, and non-segment Edge.Cuts
/// geometry is reported by kind (#244's type-URL rule applied here).
#[test]
fn partitioning_live_shapes_is_layer_and_type_exact() {
    use copperpour_ipc::proto::kiapi;

    let edge_segment = builders::pack_any(
        &builders::board_segment("Edge.Cuts", 0.05, 0.0, 0.0, 20.0, 0.0),
        "kiapi.board.types.BoardGraphicShape",
    );
    let silk_segment = builders::pack_any(
        &builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 5.0, 0.0),
        "kiapi.board.types.BoardGraphicShape",
    );
    let mut arc = builders::board_segment("Edge.Cuts", 0.05, 0.0, 0.0, 1.0, 1.0);
    arc.shape = Some(kiapi::common::types::GraphicShape {
        geometry: Some(kiapi::common::types::graphic_shape::Geometry::Arc(
            kiapi::common::types::GraphicArcAttributes::default(),
        )),
        ..arc.shape.unwrap_or_default()
    });
    let edge_arc = builders::pack_any(&arc, "kiapi.board.types.BoardGraphicShape");
    // A pad whose bytes would happily decode as a shape (#244).
    let pad = builders::pack_any(
        &kiapi::board::types::Pad::default(),
        "kiapi.board.types.Pad",
    );

    let (ids, other) = partition_edge_cuts_shapes(&[edge_segment, silk_segment, edge_arc, pad]);
    // The plain Edge.Cuts segment has no KIID here (builder does not set
    // one), so ids stays empty — but the arc is still detected by kind.
    assert!(ids.is_empty());
    assert_eq!(other, vec!["arc"]);
}
