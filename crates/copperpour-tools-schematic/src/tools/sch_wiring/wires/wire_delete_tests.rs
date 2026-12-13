use crate::tools::sch_wiring::wires::*;
use crate::tools::ToolContext;
use copperpour_sexp::schematic::extract_wires;
use serde_json::json;

use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use std::sync::Arc;

const WIRE_1: &str = "11111111-1111-1111-1111-111111111111";
const WIRE_2: &str = "22222222-2222-2222-2222-222222222222";

fn test_ctx() -> ToolContext {
    ToolContext::<crate::tools::Standalone>::new(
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

fn tab_indented_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wire-delete.kicad_sch");
    std::fs::write(
        &path,
        format!(
            "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(generator_version \"10.0\")\n\t(uuid \"00000000-0000-0000-0000-000000000001\")\n\t(paper \"A4\")\n\t(wire\n\t\t(pts\n\t\t\t(xy 50.8 50.8) (xy 60.96 50.8)\n\t\t)\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{WIRE_1}\")\n\t)\n\t(wire\n\t\t(pts\n\t\t\t(xy 50.8 60.96) (xy 60.96 60.96)\n\t\t)\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{WIRE_2}\")\n\t)\n\t(sheet_instances\n\t\t(path \"/\" (page \"1\"))\n\t)\n)\n"
        ),
    )
    .unwrap();
    (dir, path)
}

#[tokio::test]
async fn delete_wire_preserves_tab_indented_schematic_and_neighbors() {
    let (_dir, path) = tab_indented_schematic();
    let result = handle_delete_wire(
        &json!({ "schematic": path.display().to_string(), "uuid": WIRE_1 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains(WIRE_1));
    assert!(after.contains(WIRE_2));
    assert!(after.contains("(sheet_instances"));
    assert!(copperpour_sexp::parse_sexp(&after).is_ok());
}

#[tokio::test]
async fn delete_wire_matches_reversed_endpoint_coordinates() {
    let (_dir, path) = tab_indented_schematic();
    let result = handle_delete_wire(
        &json!({
            "schematic": path.display().to_string(),
            "x1": 60.96,
            "y1": 50.8,
            "x2": 50.8,
            "y2": 50.8
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains(WIRE_1));
    assert!(after.contains(WIRE_2));
    assert!(copperpour_sexp::parse_sexp(&after).is_ok());
}

#[tokio::test]
async fn batch_delete_wire_handles_tabs_and_duplicate_requests() {
    let (_dir, path) = tab_indented_schematic();
    let result = handle_batch_delete_wire(
        &json!({
            "schematic": path.display().to_string(),
            "uuids": [WIRE_1, WIRE_1, WIRE_2]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(!after.contains(WIRE_1));
    assert!(!after.contains(WIRE_2));
    assert!(after.contains("(sheet_instances"));
    assert!(copperpour_sexp::parse_sexp(&after).is_ok());
}

#[tokio::test]
async fn batch_delete_wire_fails_closed_when_nothing_matches() {
    let (_dir, path) = tab_indented_schematic();
    let before = std::fs::read_to_string(&path).unwrap();
    let result = handle_batch_delete_wire(
        &json!({
            "schematic": path.display().to_string(),
            "uuids": ["ffffffff-ffff-ffff-ffff-ffffffffffff"]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(result.is_error);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

// ─── Deleting a wire takes its junction dots with it ───────────────────

/// The same two wires the fixtures above use, named for their role here.
const RAIL: &str = WIRE_1;
const TAP: &str = WIRE_2;

/// A rail with one tap onto it, the dot at the T, and a second dot far
/// away that no delete below touches.
fn t_junction_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("junction-prune.kicad_sch");
    std::fs::write(
        &path,
        format!(
            "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols)\n\t(wire\n\t\t(pts (xy 50.8 50.8) (xy 76.2 50.8))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{RAIL}\")\n\t)\n\t(wire\n\t\t(pts (xy 63.5 50.8) (xy 63.5 63.5))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{TAP}\")\n\t)\n\t(junction (at 63.5 50.8) (diameter 0) (color 0 0 0 0) (uuid \"aaaa0000-0000-0000-0000-000000000001\"))\n\t(junction (at 25.4 25.4) (diameter 0) (color 0 0 0 0) (uuid \"aaaa0000-0000-0000-0000-000000000002\"))\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
        ),
    )
    .unwrap();
    (dir, path)
}

fn junctions_in(path: &std::path::Path) -> Vec<(f64, f64)> {
    let content = std::fs::read_to_string(path).unwrap();
    let tree = copperpour_sexp::parse_sexp(&content).unwrap();
    copperpour_sexp::schematic::extract_junctions(&tree)
}

#[tokio::test]
async fn deleting_every_wire_through_a_junction_removes_the_dot() {
    let (_dir, path) = t_junction_schematic();
    let result = handle_batch_delete_wire(
        &json!({ "schematic": path.display().to_string(), "uuids": [RAIL, TAP] }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    // The far dot is on no deleted wire, so it stays whatever justifies it.
    assert_eq!(junctions_in(&path), vec![(25.4, 25.4)]);
}

#[tokio::test]
async fn deleting_the_tap_removes_the_dot_left_on_the_rail() {
    let (_dir, path) = t_junction_schematic();
    let result = handle_delete_wire(
        &json!({ "schematic": path.display().to_string(), "uuid": TAP }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains(RAIL), "the rail must survive: {after}");
    assert_eq!(junctions_in(&path), vec![(25.4, 25.4)]);
    assert!(copperpour_sexp::parse_sexp(&after).is_ok());
}

#[tokio::test]
async fn a_dot_on_a_mid_segment_pin_survives_losing_its_second_wire() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pin-junction.kicad_sch");
    // U1's pin tip is at (101.6, 76.2): a rail straight through it, a stub
    // arriving from below, and the dot the T needs.
    std::fs::write(
        &path,
        format!(
            "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Test:P1\"\n\t\t\t(symbol \"P1_1_1\"\n\t\t\t\t(pin passive line (at 0 0 0) (length 2.54)\n\t\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 101.6 76.2 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\"\n\t\t\t(at 101.6 71.12 0)\n\t\t)\n\t)\n\t(wire\n\t\t(pts (xy 96.52 76.2) (xy 106.68 76.2))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{RAIL}\")\n\t)\n\t(wire\n\t\t(pts (xy 101.6 76.2) (xy 101.6 68.58))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{TAP}\")\n\t)\n\t(junction (at 101.6 76.2) (diameter 0) (color 0 0 0 0) (uuid \"aaaa0000-0000-0000-0000-000000000003\"))\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
        ),
    )
    .unwrap();

    let result = handle_delete_wire(
        &json!({ "schematic": path.display().to_string(), "uuid": TAP }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    // One wire left through the dot, but the pin lands mid-segment there —
    // that is the connection, and pruning it would silently break the net.
    assert_eq!(junctions_in(&path), vec![(101.6, 76.2)]);
}

#[tokio::test]
async fn split_wire_keeps_the_dots_on_the_wire_it_replaces() {
    let (_dir, path) = t_junction_schematic();
    let result = handle_split_wire_at_point(
        &json!({ "schematic": path.display().to_string(), "x": 68.58, "y": 50.8 }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    // Only the two halves meet at the split point, so it gets no dot (#570).
    let mut juncs = junctions_in(&path);
    juncs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(juncs, vec![(25.4, 25.4), (63.5, 50.8)]);
}

#[tokio::test]
async fn split_wire_without_uuid_deletes_by_complete_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wire-split.kicad_sch");
    std::fs::write(
        &path,
        "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(wire\n\t\t(pts (xy 0 0) (xy 10 0))\n\t\t(stroke (width 0) (type default))\n\t)\n)\n",
    )
    .unwrap();

    let result = handle_split_wire_at_point(
        &json!({
            "schematic": path.display().to_string(),
            "x": 5.0,
            "y": 0.0
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error);

    let after = std::fs::read_to_string(&path).unwrap();
    let parsed = copperpour_sexp::parse_sexp(&after).unwrap();
    let wires = extract_wires(&parsed);
    assert_eq!(wires.len(), 2);
    assert!(!after.contains("(junction"));
    assert!(!wires.iter().any(|wire| wire.x1 == 0.0 && wire.x2 == 10.0));
}
