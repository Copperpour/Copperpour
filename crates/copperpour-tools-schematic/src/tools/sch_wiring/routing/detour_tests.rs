//! `detour` on `connect_pins` and `batch_connect_pins`. KiCad's netlist of each
//! drawn path is in the README of the fixture it was drawn on.

use crate::tools::sch_connectivity::{net_graph_for, saved_net_labels};
use crate::tools::sch_wiring::test_support::{handler, serve};
use copperpour_sexp::schematic::{extract_junctions, extract_wires};
use copperpour_tool_api::test_support::{read_fixture as fixture, temp_file};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

type Point = (f64, f64);
const OBSTACLES: &str = "route_obstacles_kicad10.kicad_sch";
const ELBOWS: &str = "route_elbows_kicad10.kicad_sch";
/// R11.2 to R12.1: R13.1, on net OTHER, and R14.1 sit on the two elbows.
const AROUND_BOTH_ELBOWS: [Point; 4] = [
    (101.6, 54.61),
    (101.6, 55.88),
    (127.0, 55.88),
    (127.0, 57.15),
];

fn sheet(name: &str) -> (tempfile::TempDir, PathBuf) {
    temp_file("sheet.kicad_sch", fixture(name))
}

fn pair(from: &str, to: &str) -> Value {
    let (ref1, pin1) = from.split_once('.').unwrap();
    let (ref2, pin2) = to.split_once('.').unwrap();
    json!({ "ref1": ref1, "pin1": pin1, "ref2": ref2, "pin2": pin2 })
}

async fn connect(path: &Path, from: &str, to: &str, detour: bool) -> Value {
    let mut args = pair(from, to);
    args["detour"] = json!(detour);
    serve(&handler().await, "connect_pins", path, args).await
}

fn wires(path: &Path) -> Vec<Value> {
    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    extract_wires(&tree)
        .iter()
        .map(|w| json!({ "uuid": w.uuid, "x1": w.x1, "y1": w.y1, "x2": w.x2, "y2": w.y2 }))
        .collect()
}

/// Whether the saved sheet puts the two points on one net.
fn joined(path: &Path, a: Point, b: Point) -> bool {
    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut graph = net_graph_for(&tree, &extract_wires(&tree), &saved_net_labels(&tree));
    graph.root_at(a.0, a.1) == graph.root_at(b.0, b.1)
}

#[tokio::test]
async fn a_detour_joins_only_the_pair_both_elbows_refuse() {
    let (_dir, path) = sheet(OBSTACLES);
    let before = wires(&path);
    let body = connect(&path, "R11.2", "R12.1", true).await;
    assert_eq!(body["is_error"], false, "{body}");
    assert_eq!(body["path"], json!(AROUND_BOTH_ELBOWS), "{body}");
    assert_eq!(body["wires"], json!(wires(&path)[before.len()..]), "{body}");
    assert_eq!(body["wires"].as_array().unwrap().len(), 3);
    assert_eq!(body["junctions_added"], json!([]));

    let [start, _, _, end] = AROUND_BOTH_ELBOWS;
    assert!(joined(&path, start, end));
    for foreign in [(114.3, 54.61), (120.65, 57.15)] {
        assert!(!joined(&path, start, foreign), "{foreign:?}");
    }
}

#[tokio::test]
async fn a_blocked_pair_is_refused_as_before_and_told_about_detours() {
    let (_dir, path) = sheet(OBSTACLES);
    let source = std::fs::read(&path).unwrap();
    let body = connect(&path, "R11.2", "R12.1", false).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["reasons"].as_array().unwrap().len(), 2);
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("detour: true"), "{message}");
    assert!(message.contains("None was tried"), "{message}");
    assert_eq!(std::fs::read(&path).unwrap(), source);
}

#[tokio::test]
async fn a_blocked_straight_wire_steps_aside_only_with_detour() {
    // R1.2 lies on the line from R1.1 down to R7.1.
    let (_dir, path) = sheet(ELBOWS);
    let source = std::fs::read(&path).unwrap();
    let refused = connect(&path, "R1.1", "R7.1", false).await;
    assert_eq!(refused["error"]["kind"], "plan_blocked", "{refused}");
    assert_eq!(std::fs::read(&path).unwrap(), source);

    let body = connect(&path, "R1.1", "R7.1", true).await;
    assert_eq!(
        body["path"],
        json!([[50.8, 46.99], [49.53, 46.99], [49.53, 97.79], [50.8, 97.79]]),
        "{body}"
    );
    assert!(joined(&path, (50.8, 46.99), (50.8, 97.79)));
    assert!(!joined(&path, (50.8, 46.99), (50.8, 54.61)));
}

#[tokio::test]
async fn a_detour_between_pins_of_one_part_stays_outside_it() {
    // J2.4 and J2.2 lie between, each on a net of its own; their wires are crossed.
    let (_dir, path) = sheet("connector_pin_signals_kicad10.kicad_sch");
    let body = connect(&path, "J2.3", "J2.6", true).await;
    assert_eq!(body["is_error"], false, "{body}");
    assert_eq!(body["path"][1][0], 110.49, "{body}");
    assert_eq!(body["junctions_added"], json!([]));
    let end = |i: usize| {
        let point = &body["path"][i];
        (point[0].as_f64().unwrap(), point[1].as_f64().unwrap())
    };
    assert!(joined(&path, end(0), end(3)));
    for foreign in [(109.22, 142.24), (109.22, 144.78)] {
        assert!(!joined(&path, end(0), foreign), "{foreign:?}");
    }
}

#[tokio::test]
async fn a_detour_does_not_lie_along_a_wire_or_bus() {
    let [_, (x1, lane), (x2, _), _] = AROUND_BOTH_ELBOWS;
    let source = fixture(OBSTACLES);
    let at = source.find("(symbol\n\t\t(lib_id").unwrap();
    let wire = copperpour_sexp::schematic::format_wire(x1 + 5.08, lane, x2 - 5.08, lane);
    for taken in [wire.clone(), wire.replace("(wire", "(bus")] {
        let crowded = format!("{}{taken}\n{}", &source[..at], &source[at..]);
        let (_dir, path) = temp_file("sheet.kicad_sch", crowded);
        let body = connect(&path, "R11.2", "R12.1", true).await;
        assert_eq!(body["is_error"], false, "{taken}: {body}");
        assert_ne!(body["path"], json!(AROUND_BOTH_ELBOWS), "{taken}");
    }
}

#[tokio::test]
async fn a_pin_with_every_way_out_taken_is_refused() {
    let (_dir, path) = sheet(OBSTACLES);
    let handler = handler().await;
    let (x, y) = AROUND_BOTH_ELBOWS[0];
    for (net, dx, dy) in [
        ("L", -1.27, 0.0),
        ("R", 1.27, 0.0),
        ("U", 0.0, -1.27),
        ("D", 0.0, 1.27),
    ] {
        let label = json!({ "net": net, "x": x + dx, "y": y + dy });
        let body = serve(&handler, "add_schematic_net_label", &path, label).await;
        assert_eq!(body["is_error"], false, "{body}");
    }
    let source = std::fs::read(&path).unwrap();
    let body = connect(&path, "R11.2", "R12.1", true).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let reasons = body["error"]["reasons"].as_array().unwrap();
    assert_eq!(reasons.len(), 3, "{body}");
    assert_eq!(
        reasons[2],
        "no three-leg detour within 10.16 mm of either pin avoids other nets and existing wires"
    );
    assert!(!body["message"].as_str().unwrap().contains("detour: true"));
    assert_eq!(std::fs::read(&path).unwrap(), source);
}

#[tokio::test]
async fn a_batch_detours_only_when_asked_and_lists_each_route() {
    let connections = json!([pair("R11.2", "R12.1"), pair("R21.2", "R22.1")]);
    let handler = handler().await;
    for (detour, drawn) in [
        (false, vec!["R21.2 -> R22.1"]),
        (true, vec!["R11.2 -> R12.1", "R21.2 -> R22.1"]),
    ] {
        let (_dir, path) = sheet(OBSTACLES);
        let before = wires(&path).len();
        let args = json!({ "connections": connections, "detour": detour });
        let body = serve(&handler, "batch_connect_pins", &path, args).await;
        assert_eq!(body["is_error"], false, "{body}");
        assert_eq!(body["connected_count"], drawn.len(), "{body}");
        let routes = body["routes"].as_array().unwrap();
        let pairs: Vec<_> = routes
            .iter()
            .map(|route| route["pair"].as_str().unwrap())
            .collect();
        assert_eq!(pairs, drawn);
        let reported: Vec<_> = routes
            .iter()
            .flat_map(|route| route["wires"].as_array().unwrap().clone())
            .collect();
        assert_eq!(reported, wires(&path)[before..]);
        assert_eq!(body["hint"].is_string(), !detour, "{body}");
        assert_eq!(
            body["errors"].as_array().unwrap().len(),
            usize::from(!detour)
        );
    }
}

#[tokio::test]
async fn a_reply_lists_what_was_drawn_wherever_the_sheet_keeps_its_wires() {
    // A wire and a dot after the symbols, where the writer never puts one.
    let last = "\t(sheet_instances";
    let extra = format!(
        "{}\n{}\n{last}",
        copperpour_sexp::schematic::format_wire(20.32, 20.32, 30.48, 20.32),
        copperpour_sexp::schematic::format_junction(25.4, 20.32),
    );
    let source = fixture(OBSTACLES);
    assert_eq!(source.matches(last).count(), 1);
    let (_dir, path) = temp_file("sheet.kicad_sch", source.replace(last, &extra));
    let before = wires(&path);

    // R54.2 stands above R51.2's wire, so the elbow ends on it.
    let body = connect(&path, "R54.2", "R51.2", false).await;
    assert_eq!(body["is_error"], false, "{body}");
    let drawn: Vec<_> = wires(&path)
        .into_iter()
        .filter(|wire| !before.contains(wire))
        .collect();
    assert!(!drawn.is_empty());
    assert_eq!(body["wires"], json!(drawn), "{body}");

    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut dots = extract_junctions(&tree);
    dots.retain(|&dot| dot != (25.4, 20.32));
    assert_eq!(dots.len(), 1);
    let (x, y) = dots[0];
    assert_eq!(
        body["junctions_added"],
        json!([{ "x": x, "y": y }]),
        "{body}"
    );
}

#[tokio::test]
async fn a_sheet_no_route_can_be_checked_on_offers_no_detour() {
    // A near-axis diagonal far from the pair.
    let source = fixture(OBSTACLES);
    let at = source.find("(symbol\n\t\t(lib_id").unwrap();
    let diagonal = copperpour_sexp::schematic::format_wire(20.32, 20.32, 30.48, 20.325);
    let (_dir, path) = temp_file(
        "sheet.kicad_sch",
        format!("{}{diagonal}\n{}", &source[..at], &source[at..]),
    );
    for detour in [false, true] {
        let body = connect(&path, "R11.2", "R12.1", detour).await;
        let reasons = body["error"]["reasons"].as_array().unwrap();
        assert_eq!(reasons.len(), 2, "{body}");
        assert!(reasons[0].as_str().unwrap().contains("cannot be checked"));
        assert!(!body["message"].as_str().unwrap().contains("detour: true"));
    }
}

#[test]
fn detours_are_bounded_and_every_leg_has_length() {
    let from = (10.16, 20.32);
    for to in [(10.16, 25.4), (15.24, 20.32), (15.24, 25.4), (101.6, 152.4)] {
        let paths = super::detour_paths(from, to);
        assert!((1..=64).contains(&paths.len()), "{to:?}: {}", paths.len());
        for (i, path) in paths.iter().enumerate() {
            assert!(path.windows(2).all(|leg| leg[0] != leg[1]), "{path:?}");
            assert!(!paths[..i].contains(path), "{path:?} twice");
        }
    }
    assert_eq!(super::detour_paths(from, (101.6, 152.4)).len(), 64);
}

#[tokio::test]
async fn a_detour_leaves_a_nearby_t_of_other_wires_alone() {
    // Two wires of their own form a T with no dot 0.005 mm off the first lane.
    let (t, far) = ((108.0, 55.885), (108.0, 50.8));
    let source = fixture(OBSTACLES);
    let at = source.find("(symbol\n\t\t(lib_id").unwrap();
    let wire = copperpour_sexp::schematic::format_wire;
    let (rail, stub) = (wire(104.14, t.1, 111.76, t.1), wire(far.0, far.1, t.0, t.1));
    let (_dir, path) = temp_file(
        "sheet.kicad_sch",
        format!("{}{rail}\n{stub}\n{}", &source[..at], &source[at..]),
    );
    let body = connect(&path, "R11.2", "R12.1", true).await;
    assert_eq!(body["is_error"], false, "{body}");
    assert_ne!(body["path"], json!(AROUND_BOTH_ELBOWS), "{body}");
    assert_eq!(body["junctions_added"], json!([]), "{body}");
    assert!(joined(&path, AROUND_BOTH_ELBOWS[0], AROUND_BOTH_ELBOWS[3]));
    assert!(!joined(&path, (104.14, t.1), far));
}

#[tokio::test]
async fn a_batch_with_every_pair_blocked_is_refused_with_the_hint() {
    let (_dir, path) = sheet(OBSTACLES);
    let source = std::fs::read(&path).unwrap();
    let args = json!({ "connections": [pair("R11.2", "R12.1")] });
    let body = serve(&handler().await, "batch_connect_pins", &path, args).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["reasons"].as_array().unwrap().len(), 1);
    assert!(body["hint"].as_str().unwrap().contains("detour: true"));
    assert_eq!(std::fs::read(&path).unwrap(), source);
}
