//! Tools on saved boards whose outline has KiCad 11 ellipses (#1901). The
//! boards are KiCad 11.0.0-rc1's own files, and the sizes its own answers: see
//! `copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/README.md`.

use crate::test_support::served_tool;
use serde_json::{Value, json};
use std::path::PathBuf;

const ELLIPSE: &str = include_str!(
    "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/ellipse.kicad_pcb"
);
const ARCS: &str = include_str!(
    "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/ellipse_arcs.kicad_pcb"
);
const FOOTPRINTS: &str = include_str!(
    "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/footprint_ellipses.kicad_pcb"
);

fn saved(text: &str) -> (tempfile::TempDir, PathBuf) {
    copperpour_tool_api::test_support::temp_file("ellipses.kicad_pcb", text)
}

async fn answer(tool: &str, arguments: Value) -> Value {
    let (is_error, body, _) = served_tool(tool, arguments).await;
    assert!(!is_error, "{tool}: {body:#}");
    body
}

fn assert_near(value: &Value, expected: f64) {
    let value = value.as_f64().unwrap_or_else(|| panic!("{value}"));
    assert!((value - expected).abs() < 0.01, "{value}, not {expected}");
}

#[tokio::test]
async fn extents_and_page_fit_measure_elliptical_outlines() {
    // KiCad's outline size, and the 0.05 mm stroke round it.
    for (text, width, height) in [(ELLIPSE, 73.7043, 58.9965), (ARCS, 80.05, 40.05)] {
        let (_dir, board) = saved(text);
        let extents = answer(
            "get_board_extents",
            json!({ "board": board, "board_source": "saved" }),
        )
        .await;
        assert_near(&extents["width"], width);
        assert_near(&extents["height"], height);
        assert_eq!(extents["skipped_item_count"], 0, "{extents:#}");

        let page = answer("check_board_page_fit", json!({ "board": board })).await;
        assert!(!page["outline_bbox_mm"].is_null(), "{page:#}");
        assert_eq!(page["skipped_item_count"], 0, "{page:#}");
    }
}

#[tokio::test]
async fn placement_finds_elliptical_outlines() {
    for (text, source) in [
        (ELLIPSE, "board"),
        (ARCS, "board"),
        (FOOTPRINTS, "footprint"),
    ] {
        let (_dir, board) = saved(text);
        let score = answer(
            "score_placement",
            json!({ "board": board, "board_source": "saved" }),
        )
        .await;
        assert_eq!(score["outline_missing"], false, "{score:#}");
        assert_eq!(score["outline_shape"], "unproven", "{score:#}");
        assert_eq!(score["outline_source"], source, "{score:#}");
    }
}

/// Every planned via lies inside the ellipse by the inset, measured from the
/// ellipse's own equation.
#[tokio::test]
async fn edge_stitching_follows_an_elliptical_outline() {
    let arguments = |board: &PathBuf| {
        json!({
            "board": board, "board_source": "saved", "net": "GND",
            "spacing_mm": 5.0, "inset_mm": 1.0,
        })
    };
    let (_dir, board) = saved(ELLIPSE);
    let plan = answer("plan_edge_stitching", arguments(&board)).await;
    assert_eq!(plan["skipped_items"], json!({}), "{plan:#}");
    let vias = plan["plan"]["vias"].as_array().unwrap();
    assert!(vias.len() > 30, "{plan:#}");
    let (sin, cos) = 30f64.to_radians().sin_cos();
    for via in vias {
        let (dx, dy) = (
            via["position"]["x"].as_f64().unwrap() - 100.0,
            via["position"]["y"].as_f64().unwrap() - 80.0,
        );
        let (u, v) = (dx * cos + dy * sin, dy * cos - dx * sin);
        let nearest = (0..36_000)
            .map(|k| f64::from(k) / 18_000.0 * std::f64::consts::PI)
            .map(|t| (40.0 * t.cos() - u).hypot(25.0 * t.sin() - v))
            .fold(f64::MAX, f64::min);
        assert!((nearest - 1.0).abs() < 0.005, "{via}: {nearest} mm in");
    }

    let (_dir, board) = saved(ARCS);
    let plan = answer("plan_edge_stitching", arguments(&board)).await;
    assert_eq!(plan["skipped_items"], json!({}), "{plan:#}");
    assert_eq!(plan["loops"].as_array().unwrap().len(), 1, "{plan:#}");
}

/// The tools that clear an outline name the ellipses, so none stays behind
/// under a new one.
#[tokio::test]
async fn clearing_an_outline_takes_its_ellipses() {
    let (_dir, board) = saved(ELLIPSE);
    let deleted = answer(
        "delete_graphics",
        json!({ "board": board, "layer": "Edge.Cuts", "dry_run": true }),
    )
    .await;
    assert_eq!(deleted["count"], 2, "{deleted:#}");

    let corner = |x: f64, y: f64| json!({ "x": x, "y": y });
    let line = |a: Value, b: Value| json!({ "type": "line", "start": a, "end": b });
    let contour = json!([
        line(corner(50.0, 50.0), corner(150.0, 50.0)),
        line(corner(150.0, 50.0), corner(150.0, 110.0)),
        line(corner(150.0, 110.0), corner(50.0, 50.0)),
    ]);
    for (text, replaced, of_footprints) in [(ELLIPSE, 2, 0), (ARCS, 4, 0), (FOOTPRINTS, 0, 3)] {
        let (_dir, board) = saved(text);
        let plan = answer(
            "replace_board_outline",
            json!({ "board": board, "contours": [contour] }),
        )
        .await;
        assert_eq!(plan["replaced_count"], replaced, "{plan:#}");
        assert_eq!(plan["footprint_edge_cuts_count"], of_footprints, "{plan:#}");
    }
}

/// The file is valid, so the refusal is `plan_blocked`, not `malformed_file`.
#[tokio::test]
async fn a_closed_board_flip_refuses_an_ellipse_as_blocked() {
    let (_dir, board) = saved(FOOTPRINTS);
    let (is_error, body, _) = served_tool(
        "flip_component",
        json!({ "board": board, "reference": "U1", "layer": "B.Cu" }),
    )
    .await;
    assert!(is_error, "{body:#}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body:#}");
    assert_eq!(body["error"]["operation"], "flip_component", "{body:#}");
    assert!(
        body["message"].as_str().unwrap().contains("fp_ellipse"),
        "{body:#}"
    );
    assert_eq!(std::fs::read_to_string(&board).unwrap(), FOOTPRINTS);
}
