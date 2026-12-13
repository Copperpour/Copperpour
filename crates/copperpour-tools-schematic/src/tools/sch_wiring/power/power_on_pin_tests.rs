//! `add_power_symbol` with `reference` + `pin_number` (#727), through the
//! served dispatch. Expected points are KiCad's ERC pin positions and
//! expected rotations the README's table; see
//! `tests/fixtures/power_on_pin_kicad10.README.md`.

use crate::tools::sch_wiring::power::*;
use crate::tools::sch_wiring::test_support::{handler, serve as serve_tool};
use crate::tools::ServerConfig;
use copperpour_schematic_editor as cse;
use copperpour_sexp::parser::parse_sexp;
use serde_json::json;

const SHEET: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/power_on_pin_kicad10.kicad_sch");
const DEMO: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/power_on_off_grid_pin.kicad_sch");

/// Write `content` where its instance records expect it: the placement
/// preflight holds them to the file's project name.
fn sheet(dir: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
    let path = dir.join(format!("{name}.kicad_sch"));
    std::fs::write(&path, content).unwrap();
    path
}

async fn serve(
    handler: &crate::mcp::handler::McpHandler,
    path: &std::path::Path,
    arguments: serde_json::Value,
) -> serde_json::Value {
    serve_tool(handler, "add_power_symbol", path, arguments).await
}

/// The committed symbol the response names: its point and rotation.
fn committed_at(path: &std::path::Path, placed: &serde_json::Value) -> (f64, f64, f64) {
    let sch = cse::Schematic::load(path).unwrap();
    let symbol = sch
        .symbols
        .iter()
        .find(|s| Some(s.uuid.as_str()) == placed["uuid"].as_str())
        .expect("the placed symbol is in the committed file");
    (symbol.at.x, symbol.at.y, symbol.at.rotation.unwrap_or(0.0))
}

#[tokio::test]
async fn zero_length_keeps_kicads_pin_endpoint_and_the_legacy_facing_away_rotation() {
    let handler = handler().await;
    // (net, reference, pin, KiCad's ERC position, rotation). GND's pin
    // points up into a body below it and +3V3's down into a body above,
    // so a rail on a pin pointing away in direction D turns by D - 270
    // or D - 90.
    let cases = [
        ("GND", "R1", "2", (100.33, 83.82), 0.0),  // pin points down
        ("+3V3", "R1", "1", (100.33, 76.2), 0.0),  // pin points up
        ("GND", "R2", "2", (134.62, 80.01), 90.0), // pin points right
        ("GND", "R2", "1", (127.0, 80.01), 270.0), // pin points left
        ("GND", "R3", "1", (160.02, 83.82), 0.0),  // mirrored: pin 1 below
        ("+3V3", "U1", "8", (137.16, 113.03), 0.0), // unit 3 only
        ("GND", "U1", "4", (137.16, 128.27), 0.0),
        ("+3V3", "U1", "1", (107.95, 120.65), 270.0),
        ("+3V3", "U1", "3", (92.71, 118.11), 90.0),
        ("GND", "U2", "3", (248.92, 120.65), 90.0), // drawn by both body styles
    ];
    for (net, reference, pin, (x, y), rotation) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let placed = serve(
            &handler,
            &path,
            json!({"power_net": net, "reference": reference, "pin_number": pin, "stub_length": 0}),
        )
        .await;
        assert_eq!(
            placed["is_error"],
            json!(false),
            "{reference}.{pin}: {placed}"
        );
        assert_eq!(
            (placed["x"].as_f64(), placed["y"].as_f64()),
            (Some(x), Some(y)),
            "{reference}.{pin}: {placed}"
        );
        assert_eq!(
            placed["rotation"].as_f64(),
            Some(rotation),
            "{reference}.{pin}"
        );
        assert_eq!(
            committed_at(&path, &placed),
            (x, y, rotation),
            "{reference}.{pin}"
        );
        assert_eq!(placed["wire"], serde_json::Value::Null, "{placed}");
    }
}

#[tokio::test]
async fn an_explicit_rotation_wins_over_the_pin() {
    let handler = handler().await;
    for (length, x) in [(0.0, 134.62), (5.08, 139.7)] {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let placed = serve(
            &handler,
            &path,
            json!({"power_net": "GND", "reference": "R2", "pin_number": "2",
                   "rotation": 180, "stub_length": length}),
        )
        .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        assert_eq!(committed_at(&path, &placed), (x, 80.01, 180.0));
        assert!(placed.get("orientation_reason").is_none(), "{placed}");
        assert_eq!(placed["wire"].is_null(), length == 0.0, "{placed}");
    }
}

#[tokio::test]
async fn coordinates_still_snap_and_default_to_no_rotation() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
    let placed = serve(
        &handler,
        &path,
        json!({"power_net": "GND", "x": 221.0, "y": 100.0}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    assert_eq!(committed_at(&path, &placed), (220.98, 100.33, 0.0));
}

/// The pin form does not snap: KiCad's hv_converter demo draws C4 off the
/// 1.27mm grid, and KiCad's netlist joins its pin 2 to GND only if the
/// symbol lands on the pin's own point. Snapped, it touches nothing.
#[tokio::test]
async fn an_off_grid_pin_is_reached_where_it_is() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "HSCConverter4_load", DEMO);
    let placed = serve(
        &handler,
        &path,
        json!({"power_net": "GND", "reference": "C4", "pin_number": "2", "stub_length": 0}),
    )
    .await;
    assert_eq!(placed["is_error"], json!(false), "{placed}");
    assert_eq!(committed_at(&path, &placed), (149.352, 84.328, 90.0));
}

#[tokio::test]
async fn bad_selectors_are_refused_without_writing() {
    let handler = handler().await;
    // (arguments, kind, field or target)
    let cases = [
        (
            json!({"reference": "R1", "pin_number": "1", "x": 100.33, "y": 76.2}),
            "invalid_argument",
            "x",
        ),
        (
            json!({"reference": "R1", "pin_number": "1", "y": 76.2}),
            "invalid_argument",
            "y",
        ),
        (json!({"reference": "R1"}), "invalid_argument", "pin_number"),
        (json!({"pin_number": "1"}), "invalid_argument", "reference"),
        (json!({"x": 100.33}), "invalid_argument", "y"),
        (json!({}), "invalid_argument", "x"),
        (
            json!({"reference": "R99", "pin_number": "1"}),
            "stale_target",
            "R99 pin 1",
        ),
        (
            json!({"reference": "R1", "pin_number": "9"}),
            "stale_target",
            "R1 pin 9",
        ),
    ];
    for (mut arguments, kind, subject) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        arguments["power_net"] = json!("GND");
        let refused = serve(&handler, &path, arguments.clone()).await;
        assert_eq!(refused["is_error"], json!(true), "{arguments}: {refused}");
        let error = &refused["error"];
        assert_eq!(error["kind"], kind, "{arguments}: {refused}");
        let named = if kind == "invalid_argument" {
            &error["field"]
        } else {
            &error["target"]
        };
        assert_eq!(named, subject, "{arguments}: {refused}");
        // A missing component and a missing pin read differently.
        let reason = match subject {
            "R99 pin 1" => Some("component R99 is not present"),
            "R1 pin 9" => Some("R1 has no pin 9 on placed unit 1"),
            _ => None,
        };
        if let Some(reason) = reason {
            assert_eq!(error["reason"], reason, "{refused}");
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            SHEET,
            "{arguments} wrote"
        );
    }
}

/// Called directly, past the schema gate, a malformed half keeps the
/// helper's own reason instead of being reported as missing.
#[tokio::test]
async fn a_malformed_selector_keeps_its_own_reason() {
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
    let refused = handle_add_power_symbol(
        &json!({
            "schematic": path.display().to_string(),
            "power_net": "GND", "reference": "R1", "pin_number": 1
        }),
        &crate::tools::ToolContext::<crate::tools::Standalone>::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        ),
    )
    .await
    .unwrap();
    let Some(crate::mcp::protocol::ToolContent::Text { text }) = refused.content.first() else {
        panic!("expected text content, got {refused:?}");
    };
    let body: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["error"]["field"], "pin_number", "{body}");
    assert_eq!(body["error"]["reason"], "missing or not a string", "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
}

/// One `R4` copy loses its library definition, so it may be the one
/// carrying pin 1. The other copy must not be chosen in its place.
#[tokio::test]
async fn a_copy_without_a_definition_is_not_skipped() {
    let handler = handler().await;
    let second = SHEET.find("(at 200.66 120.65").expect("the second R4");
    let lib_id = SHEET[..second]
        .rfind("(lib_id \"Device:R\")")
        .expect("its lib_id");
    let mut content = SHEET.to_string();
    content.replace_range(
        lib_id..lib_id + "(lib_id \"Device:R\")".len(),
        "(lib_id \"Device:R_unembedded\")",
    );
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "power_on_pin_kicad10", &content);
    let refused = serve(
        &handler,
        &path,
        json!({"power_net": "GND", "reference": "R4", "pin_number": "1", "stub_length": 0}),
    )
    .await;
    assert_eq!(refused["error"]["kind"], "stale_target", "{refused}");
    assert_eq!(refused["error"]["target"], "R4 pin 1", "{refused}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
}

/// Two placed symbols carry `R4`. Naming its pin 1 is a choice between
/// them, and KiCad's netlist keeps them as two nets.
#[tokio::test]
async fn a_pin_two_symbols_share_is_ambiguous_and_nothing_is_written() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
    let refused = serve(
        &handler,
        &path,
        json!({"power_net": "GND", "reference": "R4", "pin_number": "1"}),
    )
    .await;
    assert_eq!(refused["is_error"], json!(true), "{refused}");
    let error = &refused["error"];
    assert_eq!(error["kind"], "ambiguous_target", "{refused}");
    assert_eq!(error["target"], "R4 pin 1");
    let candidates: Vec<&str> = error["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert_eq!(candidates.len(), 2, "{refused}");
    assert!(candidates[0].ends_with("at (180.34, 116.84)"), "{refused}");
    assert!(candidates[1].ends_with("at (200.66, 116.84)"), "{refused}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
}

/// The refusal `add_power_symbol` gives for R4 pin 1, from the wiring
/// tools (#88): both copies named at KiCad's ERC positions, nothing written.
fn assert_r4_is_ambiguous(refused: &serde_json::Value, path: &std::path::Path) {
    assert_eq!(refused["is_error"], json!(true), "{refused}");
    let error = &refused["error"];
    assert_eq!(error["kind"], "ambiguous_target", "{refused}");
    assert_eq!(error["target"], "R4 pin 1", "{refused}");
    let candidates = error["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{refused}");
    for (candidate, at) in candidates
        .iter()
        .zip(["(180.34, 116.84)", "(200.66, 116.84)"])
    {
        let candidate = candidate.as_str().unwrap();
        assert!(candidate.starts_with("unit 1 "), "{refused}");
        assert!(candidate.ends_with(&format!("at {at}")), "{refused}");
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), SHEET);
}

#[tokio::test]
async fn connect_to_net_refuses_a_pin_two_symbols_share() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
    let refused = serve_tool(
        &handler,
        "connect_to_net",
        &path,
        json!({"reference": "R4", "pin_number": "1", "net": "SIG"}),
    )
    .await;
    assert_r4_is_ambiguous(&refused, &path);
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("Give pin_x + pin_y for the one you mean."),
        "{refused}"
    );
}

/// Either end of the pair may be the ambiguous one.
#[tokio::test]
async fn connect_pins_refuses_a_pin_two_symbols_share_at_either_end() {
    let handler = handler().await;
    for (first, second) in [(("R4", "1"), ("R1", "1")), (("R1", "1"), ("R4", "1"))] {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let refused = serve_tool(
            &handler,
            "connect_pins",
            &path,
            json!({"ref1": first.0, "pin1": first.1, "ref2": second.0, "pin2": second.1}),
        )
        .await;
        assert_r4_is_ambiguous(&refused, &path);
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("Call add_schematic_connection with the endpoint of the one you mean."),
            "{refused}"
        );
        assert_eq!(refused["outcome"]["status"], "failed", "{refused}");
        assert_eq!(refused["outcome"]["completed"], 0, "{refused}");
        assert_eq!(
            refused["outcome"]["retry"]["scope"], "whole_request",
            "{refused}"
        );
    }
}

/// A missing component or pin is a `stale_target` too, not free text.
#[tokio::test]
async fn the_wiring_tools_refuse_a_missing_pin_as_stale() {
    let handler = handler().await;
    let cases = [
        (
            "connect_to_net",
            json!({"reference": "R99", "pin_number": "1", "net": "SIG"}),
            "R99 pin 1",
            "component R99 is not present",
        ),
        (
            "connect_to_net",
            json!({"reference": "U1", "pin_number": "9", "net": "SIG"}),
            "U1 pin 9",
            "U1 has no pin 9 on placed units 1, 3",
        ),
        (
            "connect_pins",
            json!({"ref1": "R1", "pin1": "1", "ref2": "R99", "pin2": "1"}),
            "R99 pin 1",
            "component R99 is not present",
        ),
        // Two copies of one unit name that unit once.
        (
            "connect_to_net",
            json!({"reference": "R4", "pin_number": "9", "net": "SIG"}),
            "R4 pin 9",
            "R4 has no pin 9 on placed unit 1",
        ),
    ];
    for (tool, arguments, target, reason) in cases {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let refused = serve_tool(&handler, tool, &path, arguments.clone()).await;
        assert_eq!(
            refused["is_error"],
            json!(true),
            "{tool} {arguments}: {refused}"
        );
        let error = &refused["error"];
        assert_eq!(error["kind"], "stale_target", "{tool}: {refused}");
        assert_eq!(error["target"], target, "{tool}: {refused}");
        assert_eq!(error["reason"], reason, "{tool}: {refused}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            SHEET,
            "{tool} wrote"
        );
    }
}

/// One `R4` copy loses its library definition, so it may be the one
/// carrying pin 1: the wiring tools refuse rather than wire the other.
#[tokio::test]
async fn the_wiring_tools_refuse_a_copy_without_a_definition() {
    let handler = handler().await;
    let second = SHEET.find("(at 200.66 120.65").expect("the second R4");
    let lib_id = SHEET[..second]
        .rfind("(lib_id \"Device:R\")")
        .expect("its lib_id");
    let mut content = SHEET.to_string();
    content.replace_range(
        lib_id..lib_id + "(lib_id \"Device:R\")".len(),
        "(lib_id \"Device:R_unembedded\")",
    );
    for (tool, arguments) in [
        (
            "connect_to_net",
            json!({"reference": "R4", "pin_number": "1", "net": "SIG"}),
        ),
        (
            "connect_pins",
            json!({"ref1": "R1", "pin1": "1", "ref2": "R4", "pin2": "1"}),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", &content);
        let refused = serve_tool(&handler, tool, &path, arguments).await;
        assert_eq!(
            refused["error"]["kind"], "stale_target",
            "{tool}: {refused}"
        );
        assert_eq!(
            refused["error"]["reason"], "a placed unit of R4 has no embedded library definition",
            "{tool}: {refused}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            content,
            "{tool} wrote"
        );
    }
}

/// What must still resolve: a pin only the separately placed power unit
/// carries (U1.8), and a De Morgan pin both body styles draw at one point
/// (U2.3). Each lands on KiCad's ERC position.
#[tokio::test]
async fn the_wiring_tools_still_resolve_a_unit_owned_and_a_de_morgan_pin() {
    let handler = handler().await;
    // The partner is a pin of the same symbol, so the route has a clear path.
    for (reference, pin, at, partner) in [
        ("U1", "8", (137.16, 113.03), "4"),
        ("U2", "3", (248.92, 120.65), "1"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let wired = serve_tool(
            &handler,
            "connect_to_net",
            &path,
            json!({"reference": reference, "pin_number": pin, "net": "SIG"}),
        )
        .await;
        assert_eq!(
            wired["is_error"],
            json!(false),
            "{reference}.{pin}: {wired}"
        );
        assert_eq!(
            wired["wire"]["x1"],
            json!(at.0),
            "{reference}.{pin}: {wired}"
        );
        assert_eq!(
            wired["wire"]["y1"],
            json!(at.1),
            "{reference}.{pin}: {wired}"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let wired = serve_tool(
            &handler,
            "connect_pins",
            &path,
            json!({"ref1": reference, "pin1": pin, "ref2": reference, "pin2": partner}),
        )
        .await;
        assert_eq!(
            wired["is_error"],
            json!(false),
            "{reference}.{pin}: {wired}"
        );
        assert_eq!(wired["connected"]["from"]["x"], json!(at.0), "{wired}");
        assert_eq!(wired["connected"]["from"]["y"], json!(at.1), "{wired}");
    }
}

/// In a batch the ambiguous pin is skipped and named, and the rest land,
/// as an unresolved pin's always have.
#[tokio::test]
async fn batch_connect_to_net_skips_a_pin_two_symbols_share() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
    let result = serve_tool(
        &handler,
        "batch_connect_to_net",
        &path,
        json!({"net_name": "SIG", "pins": [
            {"reference": "R4", "pin_number": "1"},
            {"reference": "R1", "pin_number": "2"}
        ]}),
    )
    .await;
    assert_eq!(result["is_error"], json!(false), "{result}");
    let added = result["added"].as_array().unwrap();
    assert_eq!(added.len(), 1, "{result}");
    assert_eq!(added[0]["reference"], "R1", "{result}");
    let errors = result["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{result}");
    let error = errors[0].as_str().unwrap();
    assert!(
        error.starts_with("R4 pin 1 names more than one placed pin: unit 1 "),
        "{result}"
    );
    assert!(error.contains("(180.34, 116.84)") && error.contains("(200.66, 116.84)"));
    let labels: Vec<(f64, f64)> = copperpour_sexp::schematic::extract_labels(
        &parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap(),
    )
    .iter()
    .filter(|l| l.net == "SIG")
    .map(|l| (l.x, l.y))
    .collect();
    // R1.2 at KiCad's ERC position, and neither R4 copy.
    assert_eq!(labels, vec![(100.33, 83.82)], "{result}");
}

#[tokio::test]
async fn batch_connect_pins_skips_a_pin_two_symbols_share() {
    let handler = handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
    let result = serve_tool(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "R1", "pin1": "1", "ref2": "R4", "pin2": "1"}
        ]}),
    )
    .await;
    assert_eq!(result["is_error"], json!(true), "{result}");
    assert_eq!(result["connected_count"], 0, "{result}");
    let error = result["errors"][0].as_str().unwrap();
    assert!(
        error.starts_with("R4 pin 1 names more than one placed pin"),
        "{result}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
}
