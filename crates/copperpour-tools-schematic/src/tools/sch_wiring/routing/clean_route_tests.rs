//! Which of the possible routes is drawn, and where it stops at wires already on
//! its net. KiCad's netlists of the results are in the fixture's README.

use crate::tools::sch_connectivity::{net_graph_for, saved_net_labels};
use crate::tools::sch_wiring::test_support::{handler, serve};
use copperpour_sexp::schematic::{
    extract_junctions, extract_wires, format_junction, format_net_label, format_wire,
};
use copperpour_tool_api::test_support::{read_fixture, temp_file};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

type Point = (f64, f64);
const R7_2: Point = (50.8, 105.41);
const R8_1: Point = (76.2, 114.3);
const R9_2: Point = (101.6, 105.41);
/// The straight wire from R7.2 to R9.2 passes above R8.1.
const RAIL: [Point; 2] = [R7_2, R9_2];
const TEE: Point = (76.2, 105.41);

/// The elbows fixture with `drawn` added, and its dots.
fn sheet(drawn: &str) -> (tempfile::TempDir, PathBuf) {
    let source = read_fixture("route_elbows_kicad10.kicad_sch");
    let at = source.find("(symbol\n\t\t(lib_id").unwrap();
    temp_file(
        "sheet.kicad_sch",
        format!("{}{drawn}\n{}", &source[..at], &source[at..]),
    )
}

fn wire([a, b]: [Point; 2]) -> String {
    format_wire(a.0, a.1, b.0, b.1)
}

async fn connect(path: &Path, from: &str, to: &str, detour: bool) -> Value {
    let (ref1, pin1) = from.split_once('.').unwrap();
    let (ref2, pin2) = to.split_once('.').unwrap();
    let args = json!({ "ref1": ref1, "pin1": pin1, "ref2": ref2, "pin2": pin2, "detour": detour });
    let body = serve(&handler().await, "connect_pins", path, args).await;
    assert_eq!(body["is_error"], false, "{body}");
    body
}

fn tree(path: &Path) -> copperpour_sexp::SexpNode {
    copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Whether the saved sheet puts the two points on one net.
fn joined(path: &Path, a: Point, b: Point) -> bool {
    let tree = tree(path);
    let mut graph = net_graph_for(&tree, &extract_wires(&tree), &saved_net_labels(&tree));
    graph.root_at(a.0, a.1) == graph.root_at(b.0, b.1)
}

#[tokio::test]
async fn an_elbow_that_crosses_no_wire_is_preferred() {
    // The wire crosses only the horizontal-first elbow.
    let (_dir, path) = sheet(&wire([(63.5, 101.6), (63.5, 109.22)]));
    let body = connect(&path, "R7.2", "R8.1", false).await;
    assert_eq!(body["path"], json!([R7_2, (50.8, 114.3), R8_1]), "{body}");
    assert_eq!(body["symbols_crossed"], json!([]));
}

#[tokio::test]
async fn a_third_pin_meets_the_wire_of_its_net_in_a_tee() {
    for (from, to, drawn) in [("R8.1", "R7.2", [R8_1, TEE]), ("R7.2", "R8.1", [TEE, R8_1])] {
        let (_dir, path) = sheet(&wire(RAIL));
        let body = connect(&path, from, to, false).await;
        assert_eq!(body["path"], json!(drawn), "{body}");
        assert_eq!(body["wires"].as_array().unwrap().len(), 1, "{body}");
        assert_eq!(extract_junctions(&tree(&path)), [TEE]);
        assert!(joined(&path, R8_1, R7_2) && joined(&path, R8_1, R9_2));
        // The reply still names the pins, not where the wire stops.
        let ends = [&body["connected"]["from"], &body["connected"]["to"]];
        let pins = if from == "R8.1" {
            [R8_1, R7_2]
        } else {
            [R7_2, R8_1]
        };
        for (end, pin) in ends.into_iter().zip(pins) {
            assert_eq!((&end["x"], &end["y"]), (&json!(pin.0), &json!(pin.1)));
        }
    }
}

#[tokio::test]
async fn the_other_connection_tools_stop_at_the_wire_too() {
    let pair = json!({ "ref1": "R8", "pin1": "1", "ref2": "R7", "pin2": "2" });
    let ends = json!({ "x1": R8_1.0, "y1": R8_1.1, "x2": R7_2.0, "y2": R7_2.1 });
    for (tool, args) in [
        ("batch_connect_pins", json!({ "connections": [pair] })),
        ("add_schematic_connection", ends),
    ] {
        let (_dir, path) = sheet(&wire(RAIL));
        let body = serve(&handler().await, tool, &path, args).await;
        let route = body["routes"].get(0).unwrap_or(&body);
        assert_eq!(route["path"], json!([R8_1, TEE]), "{tool}: {body}");
        assert_eq!(route["symbols_crossed"], json!([]), "{tool}: {body}");
        assert!(joined(&path, R8_1, R7_2), "{tool}");
    }
}

#[tokio::test]
async fn a_route_stops_at_a_wire_it_would_cross_on_its_own_net() {
    let corner = (50.8, 109.22);
    // Both elbows cross the last wire, of another net, first.
    let foreign = (38.1, 111.76);
    let drawn =
        wire([R7_2, corner]) + &wire([corner, (88.9, 109.22)]) + &wire([foreign, (88.9, 111.76)]);
    let (_dir, path) = sheet(&drawn);
    let body = connect(&path, "R8.1", "R7.2", false).await;
    assert_eq!(body["path"], json!([R8_1, (76.2, 109.22)]), "{body}");
    assert!(joined(&path, R8_1, R7_2));
    assert!(!joined(&path, R8_1, foreign));
}

#[tokio::test]
async fn a_route_can_turn_before_it_meets_its_net() {
    let end = (63.5, 105.41);
    for (from, to, drawn) in [
        ("R8.1", "R7.2", [R8_1, TEE, end]),
        ("R7.2", "R8.1", [end, TEE, R8_1]),
    ] {
        let (_dir, path) = sheet(&wire([R7_2, end]));
        let body = connect(&path, from, to, false).await;
        assert_eq!(body["path"], json!(drawn), "{body}");
        assert!(joined(&path, R8_1, R7_2));
    }
}

#[tokio::test]
async fn a_pin_area_counts_as_a_part_only_with_detour() {
    // The horizontal-first elbow passes R3's upper pin, above its body.
    let (from, corner, to) = ((55.88, 51.435), (71.12, 51.435), (71.12, 60.96));
    let (_dir, path) = sheet("");
    let args = json!({ "x1": from.0, "y1": from.1, "x2": to.0, "y2": to.1 });
    let body = serve(&handler().await, "add_schematic_connection", &path, args).await;
    assert_eq!(body["path"], json!([from, corner, to]), "{body}");
    assert_eq!(body["symbols_crossed"], json!([]), "{body}");
}

#[tokio::test]
async fn a_detour_avoids_a_pin_area_the_only_clear_elbow_passes() {
    // The label blocks the vertical-first elbow. R3 and its text are moved so that
    // the other elbow passes between its upper pin's tip and its body.
    let ((x, y), (to_x, to_y)) = ((50.8, 54.61), (76.2, 63.5));
    let (_dir, path) = sheet(&format_net_label("OTHER", x, 58.42, 180.0));
    let source = std::fs::read_to_string(&path).unwrap();
    let moved = source
        .replace("(at 63.5 54.61 ", "(at 63.5 57.785 ")
        .replace("(at 65.532 54.61 ", "(at 65.532 57.785 ");
    assert_ne!(moved, source);
    let elbow = json!([(x, y), (to_x, y), (to_x, to_y)]);
    let around = json!([(x, y), (52.07, y), (52.07, to_y), (to_x, to_y)]);
    for (detour, drawn) in [(false, elbow), (true, around)] {
        std::fs::write(&path, &moved).unwrap();
        let body = connect(&path, "R1.2", "R2.1", detour).await;
        assert_eq!(body["path"], drawn, "{body}");
        assert_eq!(body["symbols_crossed"], json!([]), "{body}");
    }
}

#[tokio::test]
async fn a_tee_no_dot_can_be_written_for_falls_back_to_the_pin() {
    // KiCad 10 reads this dot as another point than the tee.
    let beside = format_junction(TEE.0 + 0.005, TEE.1);
    // Two islands of one name are still not joined by a wire that stops short.
    let named = [R7_2, R8_1].map(|(x, y)| format_net_label("SIG", x, y, 0.0));
    for labels in [String::new(), named.concat()] {
        let (_dir, path) = sheet(&(wire(RAIL) + &beside + &labels));
        let body = connect(&path, "R8.1", "R7.2", false).await;
        assert_eq!(body["path"], json!([R8_1, (50.8, 114.3), R7_2]), "{body}");
    }
}

#[tokio::test]
async fn a_detour_whose_tee_gets_no_dot_falls_back_to_the_pin() {
    // The label blocks the straight wire. R9.2's own wire passes back below it,
    // between two detour lanes.
    let below = [(106.68, 105.41), (106.68, 106.045), (96.52, 106.045)];
    let own = wire([R9_2, below[0]]) + &wire([below[0], below[1]]) + &wire([below[1], below[2]]);
    let label = format_net_label("OTHER", 76.2, 105.41, 0.0);
    let (_dir, path) = sheet(&(own + &format_junction(101.605, 106.045) + &label));
    let body = connect(&path, "R7.2", "R9.2", true).await;
    let lane = [R7_2, (50.8, 106.68), (101.6, 106.68), R9_2];
    assert_eq!(body["path"], json!(lane), "{body}");
}

#[tokio::test]
async fn a_detour_leaves_a_part_the_only_elbow_runs_through() {
    // The label blocks the elbow that stays clear of R1.
    let label = format_net_label("OTHER", 57.15, 46.99, 90.0);
    for (detour, crossed) in [(false, json!(["R1"])), (true, json!([]))] {
        let (_dir, path) = sheet(&label);
        let body = connect(&path, "R1.1", "R3.1", detour).await;
        assert_eq!(body["symbols_crossed"], crossed, "{body}");
        assert!(joined(&path, (50.8, 46.99), (63.5, 50.8)));
        assert!(!joined(&path, (50.8, 46.99), (57.15, 46.99)));
    }
}

#[tokio::test]
async fn only_the_placed_body_style_counts_as_a_part() {
    // The second body style of every resistor is tall enough for R8's to reach
    // the straight wire above it.
    let tall = r#"(symbol "R_0_2" (rectangle (start -1 -14) (end 1 14)
        (stroke (width 0) (type default)) (fill (type none))))"#;
    let (_dir, path) = sheet("");
    let source = std::fs::read_to_string(&path).unwrap();
    let first = r#"(symbol "R_0_1""#;
    let both = source.replacen(first, &format!("{tall}\n{first}"), 1);
    assert_ne!(both, source);
    let r8 = both.find("(at 76.2 118.11 0)").unwrap();
    let second = both[r8..].replacen("(body_style 1)", "(body_style 2)", 1);
    let second = format!("{}{second}", &both[..r8]);
    assert_ne!(second, both);
    for (source, crossed) in [(both, json!([])), (second, json!(["R8"]))] {
        std::fs::write(&path, source).unwrap();
        let body = connect(&path, "R7.2", "R9.2", false).await;
        assert_eq!(body["symbols_crossed"], crossed, "{body}");
    }
}

#[tokio::test]
async fn a_straight_wire_is_left_for_a_part_but_not_for_a_crossing() {
    let (_dir, path) = sheet("");
    let body = connect(&path, "R9.2", "R10.1", false).await;
    assert_eq!(body["symbols_crossed"], json!(["R11"]), "{body}");

    let (_dir, path) = sheet("");
    let body = connect(&path, "R9.2", "R10.1", true).await;
    assert_eq!(body["symbols_crossed"], json!([]), "{body}");
    assert_eq!(body["path"].as_array().unwrap().len(), 4, "{body}");

    // A detour passes below this wire without crossing anything.
    let (_dir, path) = sheet(&wire([(63.5, 104.14), (63.5, 106.68)]));
    let body = connect(&path, "R7.2", "R9.2", true).await;
    assert_eq!(body["path"], json!(RAIL), "{body}");
}
