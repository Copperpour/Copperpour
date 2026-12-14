//! Zones must reference their net in the same shape the board uses — KiCad 10
//! by name, legacy by declared id. Both `add_copper_pour` here and `add_zone`
//! in `pcb_board.rs` used a string-offset id lookup that returned 0 on every
//! KiCad 10 board, silently attaching the pour to the unconnected pseudo-net
//! (#192).
use super::*;
use crate::router::ToolRouter;
use crate::tools::ServerConfig;
use std::sync::Arc;

fn test_ctx() -> ToolContext {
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

fn text_of(r: &CallToolResult) -> String {
    match r.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    }
}

/// KiCad 10 names nets on copper; there is no table and no ids.
const KICAD_10: &str = "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(segment\n\t\t(start 10 10)\n\t\t(end 20 10)\n\t\t(width 0.2)\n\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t)\n)\n";
/// Legacy: table at top level, items reference by id.
const LEGACY: &str = "(kicad_pcb\n  (version 20240108)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n  (net 7 \"GND\")\n  (segment (start 10 10) (end 20 10) (width 0.2) (layer \"F.Cu\") (net 7))\n)\n";

async fn pour(board: &str, net: &str) -> (CallToolResult, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, board).unwrap();
    let result = handle_add_copper_pour(
        &json!({
            "board": path.to_str().unwrap(), "net_name": net, "layer": "F.Cu",
            "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    (result, std::fs::read_to_string(&path).unwrap())
}

#[tokio::test]
async fn a_kicad_10_zone_references_the_net_by_name() {
    let (result, after) = pour(KICAD_10, "GND").await;
    assert!(!result.is_error, "{}", text_of(&result));
    let zone_at = after.find("(zone").expect("zone written");
    let zone = &after[zone_at..];
    assert!(zone.contains("(net \"GND\")"), "{zone}");
    assert!(!zone.contains("(net 0)"), "{zone}");
    assert!(
        !zone.contains("net_name"),
        "no net_name token in KiCad 10: {zone}"
    );
    assert!(zone.contains("(layers \"F.Cu\")"), "plural layers: {zone}");
    // The #142 read helpers must see the pour on GND, not orphaned.
    let tree = copperpour_sexp::parse_sexp(&after).unwrap();
    assert!(copperpour_sexp::net::collect_net_keys(&tree).contains("GND"));
}

#[tokio::test]
async fn a_legacy_zone_keeps_the_declared_id_and_net_name_pair() {
    let (result, after) = pour(LEGACY, "GND").await;
    assert!(!result.is_error, "{}", text_of(&result));
    let zone_at = after.find("(zone").expect("zone written");
    let zone = &after[zone_at..];
    assert!(zone.contains("(net 7) (net_name \"GND\")"), "{zone}");
    assert!(zone.contains("(layer \"F.Cu\")"), "singular layer: {zone}");
    assert!(copperpour_sexp::parse_sexp(&after).is_ok());
}

/// The old lookup fell back to 0 — the orphan. An unknown net on a legacy
/// board must refuse and leave the file alone.
#[tokio::test]
async fn an_undeclared_net_on_a_legacy_board_is_refused_not_zeroed() {
    let (result, after) = pour(LEGACY, "PWR").await;
    assert!(result.is_error, "{}", text_of(&result));
    assert!(text_of(&result).contains("add_net"), "{}", text_of(&result));
    assert_eq!(after, LEGACY, "file must be untouched");
}

/// `add_copper_pour` is `add_zone` under an older name. They were two
/// near-identical copies that had already drifted — `min_width` defaulted
/// to 0.25 here and 0.2 there, and the #192 net-lookup bug had to be fixed
/// in both — so the alias is asserted to carry the shared defaults.
#[tokio::test]
async fn the_alias_carries_add_zone_s_defaults_and_fallback_warning() {
    let (result, after) = pour(KICAD_10, "GND").await;
    assert!(!result.is_error, "{}", text_of(&result));

    let zone = &after[after.find("(zone").expect("zone written")..];
    assert!(
        zone.contains("(min_thickness 0.2)"),
        "the alias used to default min_width to 0.25: {zone}"
    );
    assert!(zone.contains("(connect_pads (clearance 0.2))"), "{zone}");

    let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
    assert_eq!(body["source"], json!("file"));
    assert!(body["warning"]
        .as_str()
        .is_some_and(|w| w.contains("current Copperpour server session")));
}

/// The new arguments reach the alias too — it is the same handler, and a
/// schema that advertised them on only one of the two would be a lie.
#[tokio::test]
async fn the_alias_accepts_the_new_zone_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, KICAD_10).unwrap();
    let result = handle_add_copper_pour(
        &json!({
            "board": path.to_str().unwrap(), "net_name": "GND", "layer": "F.Cu",
            "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ],
            "name": "pour", "priority": 1, "pad_connection": "none"
        }),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!result.is_error, "{}", text_of(&result));

    let after = std::fs::read_to_string(&path).unwrap();
    let zone = &after[after.find("(zone").expect("zone written")..];
    assert!(zone.contains("(name \"pour\")"), "{zone}");
    assert!(zone.contains("(priority 1)"), "{zone}");
    assert!(zone.contains("(connect_pads no (clearance"), "{zone}");
}
