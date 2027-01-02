//! The two board baseline tools served with a `kicad-cli` that plots a real
//! KiCad SVG. What an unusable stored baseline gives is in `sch_export.rs`, whose
//! tools keep theirs with the same code.

use super::super::board_render::tests::{BOARD, Case, PLOT};
use super::*;
use crate::test_support::result_json;

/// The json of the front's baseline.
fn facts_of(case: &Case) -> std::path::PathBuf {
    let baselines = case.path(".copperpour").join("baselines");
    baselines.join("board.kicad_pcb.front.json")
}

async fn set(case: &Case, args: Value) -> Value {
    let result = case.served(SET, &case.cli(PLOT, ["", ""]), args).await;
    assert!(!result.is_error, "{result:?}");
    result_json(&result)
}

/// The report of a compare with what `plot` now draws.
async fn compare(case: &Case, plot: &[u8], args: Value) -> Value {
    let result = case.served(COMPARE, &case.cli(plot, ["", ""]), args).await;
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.content.len(), 1, "an image nobody asked for");
    result_json(&result)
}

fn edited(text: &str, from: &str, to: &str) -> String {
    let edited = text.replacen(from, to, 1);
    assert_ne!(edited, text);
    edited
}

fn plot_with(from: &str, to: &str) -> Vec<u8> {
    edited(std::str::from_utf8(PLOT).unwrap(), from, to).into_bytes()
}

#[tokio::test]
async fn an_unchanged_board_passes_and_each_side_has_its_own_baseline() {
    let case = Case::new(BOARD);
    let stored = set(&case, json!({"width_px": 400})).await;
    assert_eq!(stored["baseline_meta"], json!(facts_of(&case)));
    assert_eq!(stored["sources"]["render"], "kicad_cli");

    let body = compare(&case, PLOT, json!({})).await;
    assert_eq!(body["status"], "PASS", "{body}");
    assert_eq!(body["changed_pixels"], 0, "{body}");
    assert_eq!(body["outside_region"], false);
    assert_eq!(body["source_changed_since_baseline"], false);
    assert_eq!(body["sources"]["board"], "saved_board");
    for field in ["side", "layers", "region", "width_px"] {
        assert_eq!(body[field], stored[field], "{field}");
    }

    let body = compare(&case, PLOT, json!({"side": "back"})).await;
    assert_eq!(body["status"], "no_baseline", "{body}");
}

/// The silkscreen line from (125, 60) ends 10 mm lower.
#[tokio::test]
async fn a_changed_line_is_drift() {
    let case = Case::new(BOARD);
    set(&case, json!({})).await;
    let board = std::fs::read_to_string(&case.board).unwrap();
    std::fs::write(&case.board, board + "\n").unwrap();

    let cli = case.cli(
        &plot_with("L135.0000 60.0000", "L135.0000 70.0000"),
        ["", ""],
    );
    let result = case
        .served(COMPARE, &cli, json!({"inline_diff": true}))
        .await;
    let body = result_json(&result);
    assert_eq!(body["status"], "DRIFT", "{body}");
    assert_eq!(body["outside_region"], false);
    assert_eq!(body["source_changed_since_baseline"], true);
    assert_eq!(result.content.len(), 2, "no image block");
}

/// A line past the 2 mm margin, which a compare in the stored region cannot show.
#[tokio::test]
async fn a_board_that_reaches_outside_the_region_is_drift() {
    let case = Case::new(BOARD);
    set(&case, json!({})).await;
    let line = r#"<path style="stroke:#F2EDA1; stroke-width:0.15" d="M170 60 L175 60"/></svg>"#;
    let body = compare(&case, &plot_with("</svg>", line), json!({})).await;
    assert_eq!(body["changed_pixels"], 0, "{body}");
    assert_eq!(body["outside_region"], true);
    assert_eq!(body["status"], "DRIFT");

    // A region somebody asked for would grow to hold all of this string, and
    // everything in the picture would move. Here only the string is new.
    let string = r#"<g class="stroked-text"><path style="stroke:#F2EDA1; stroke-width:0.15" d="M155 60 L165 62"/></g></svg>"#;
    let body = compare(&case, &plot_with("</svg>", string), json!({})).await;
    assert!(
        body["changed_bbox_px"]["x_min"].as_u64() > Some(1300),
        "{body}"
    );
    assert_eq!(body["outside_region"], true);
}

#[tokio::test]
async fn the_back_is_compared_mirrored_with_the_layers_it_was_drawn_with() {
    let case = Case::new(BOARD);
    let layers = json!(["B.Cu", "Edge.Cuts"]);
    let back = set(&case, json!({"side": "back", "layers": layers})).await;
    let front = set(&case, json!({})).await;
    assert_eq!(front["width_px"], 1600);
    assert_eq!(
        front["layers"],
        json!(["F.Cu", "F.Mask", "F.SilkS", "Edge.Cuts"])
    );
    let [back, front] =
        [back, front].map(|stored| std::fs::read(stored["baseline_png"].as_str().unwrap()));
    assert!(back.unwrap() != front.unwrap(), "the back is not mirrored");

    let body = compare(&case, PLOT, json!({"side": "back"})).await;
    assert!(case.argv().contains("--layers B.Cu,Edge.Cuts "));
    assert_eq!(body["status"], "PASS", "{body}");
    assert_eq!(body["layers"], layers);
}

#[tokio::test]
async fn a_baseline_of_a_layer_the_board_no_longer_has_is_refused() {
    let case = Case::new(BOARD);
    set(&case, json!({"layers": ["F.Cu", "F.SilkS"]})).await;
    let board = std::fs::read_to_string(&case.board).unwrap();
    let without = edited(&board, "(5 \"F.SilkS\" user \"F.Silkscreen\")", "");
    std::fs::write(&case.board, without).unwrap();

    let result = case
        .served(COMPARE, &case.cli(PLOT, ["", ""]), json!({}))
        .await;
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("draws F.Cu, F.SilkS"), "{message}");
}

#[tokio::test]
async fn facts_without_the_layers_or_the_region_are_malformed() {
    let case = Case::new(BOARD);
    set(&case, json!({})).await;
    let facts = std::fs::read(facts_of(&case)).unwrap();
    for (field, unusable) in [
        ("layers", json!(null)),
        ("layers", json!([])),
        ("region", json!(null)),
        ("region", json!([120, 56, 120, 100])),
        ("region", json!([120, 100, 160, 56])),
        ("region", json!([120, 56, 121, 100])),
    ] {
        let mut damaged: Value = serde_json::from_slice(&facts).unwrap();
        damaged[field] = unusable;
        std::fs::write(facts_of(&case), damaged.to_string()).unwrap();
        let result = case
            .served(COMPARE, &case.cli(PLOT, ["", ""]), json!({}))
            .await;
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], "malformed_file", "{field}: {body}");
    }
}

#[tokio::test]
async fn a_baseline_of_another_renderer_is_compared_with_a_warning() {
    let case = Case::new(BOARD);
    set(&case, json!({})).await;
    let mut facts: Value =
        serde_json::from_slice(&std::fs::read(facts_of(&case)).unwrap()).unwrap();
    facts["renderer"] = json!("resvg-0.0.0");
    std::fs::write(facts_of(&case), facts.to_string()).unwrap();
    let body = compare(&case, PLOT, json!({})).await;
    assert_eq!(body["status"], "PASS", "{body}");
    let warning = body["warnings"][0].as_str().unwrap();
    assert!(warning.contains("baseline_stale_renderer"), "{warning}");
}

/// A line from the board to y 400 makes the picture 344 mm tall for 44 mm of width.
#[tokio::test]
async fn a_board_too_tall_for_the_width_is_refused_and_keeps_no_baseline() {
    let case = Case::new(BOARD);
    let line = r#"<path style="stroke:#F2EDA1; stroke-width:0.15" d="M125 60 L125 400"/></svg>"#;
    let cli = case.cli(&plot_with("</svg>", line), ["", ""]);
    let body = result_json(&case.served(SET, &cli, json!({})).await);
    assert_eq!(body["error"]["field"], "width_px", "{body}");
    assert!(!facts_of(&case).exists());
}

/// A file where the project's state folder goes.
#[tokio::test]
async fn a_folder_that_takes_no_baseline_is_refused_before_the_plot() {
    let case = Case::new(BOARD);
    std::fs::write(case.path(".copperpour"), "").unwrap();
    let absent = case.path("no-such-kicad-cli");
    let body = result_json(&case.served(SET, &absent, json!({})).await);
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "board", "{body}");
}

#[tokio::test]
async fn a_missing_kicad_cli_or_board_leaves_the_baseline_as_it_was() {
    let case = Case::new(BOARD);
    let stored = set(&case, json!({})).await;
    let png = stored["baseline_png"].as_str().unwrap();
    let before = [
        std::fs::read(png).unwrap(),
        std::fs::read(facts_of(&case)).unwrap(),
    ];

    let absent = case.path("no-such-kicad-cli");
    for tool in [SET, COMPARE] {
        let body = result_json(&case.served(tool, &absent, json!({})).await);
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], tool, "{body}");
    }
    std::fs::remove_file(&case.board).unwrap();
    // The back has no baseline, which a compare must not report of a missing board.
    for (tool, side) in [(SET, "front"), (COMPARE, "front"), (COMPARE, "back")] {
        let args = json!({"side": side});
        let body = result_json(&case.served(tool, &absent, args).await);
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    }
    let after = [
        std::fs::read(png).unwrap(),
        std::fs::read(facts_of(&case)).unwrap(),
    ];
    assert!(after == before);
}
