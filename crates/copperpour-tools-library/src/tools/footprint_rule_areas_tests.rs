use super::*;
use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::ToolContent;
use crate::router::ToolRouter;
use crate::tools::library_footprint::{rule_areas as lib_rule_areas, validate_supported_children};
use crate::tools::ServerConfig;
use serde_json::{json, Value};
use std::path::Path;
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
        Arc::new(ToolRouter::<crate::tools::Standalone>::empty()),
    )
}

const SOURCE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/footprint_rule_areas_source_kicad10.kicad_mod"
);
const ANTENNA: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/footprint_rule_areas_antenna_kicad10.kicad_mod"
);
const MULTI: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/footprint_rule_areas_multi_kicad10.kicad_mod"
);
const ESP07: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rule_areas_esp07_kicad10.kicad_mod");
const HIROSE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rule_areas_hirose_kicad10.kicad_mod");
const LAYER_MARKER: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rule_areas_layer_marker_kicad10.kicad_mod"
);
const OSCILLATOR: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rule_areas_oscillator_kicad10.kicad_mod");
const LEGACY_MODULE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/library_upgrade/kicad5.pretty/Fiducial_Legacy.kicad_mod");

fn mask_uuids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("(uuid \"") {
        let prefix_end = pos + "(uuid \"".len();
        out.push_str(&rest[..prefix_end]);
        let after = &rest[prefix_end..];
        if let Some(close) = after.find('"') {
            out.push_str("UUID");
            rest = &after[close..];
        } else {
            out.push_str(after);
            rest = "";
        }
    }
    out.push_str(rest);
    out
}

async fn make_handler() -> McpHandler {
    let handler = crate::test_handler(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: String::new(),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: false,
    })
    .await
    .expect("handler builds");
    // No load_toolset call: the standalone kernel auto-loads a tool's toolset
    // on dispatch when `auto_load_toolsets` is set (as sibling served tests do).
    handler
}

async fn call_tool(
    handler: &McpHandler,
    name: &str,
    arguments: Value,
) -> crate::mcp::protocol::CallToolResult {
    let resp = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 105,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .expect("tools/call succeeds");
    assert!(resp.error.is_none(), "unexpected RPC error: {resp:?}");
    serde_json::from_value(resp.result.expect("result")).expect("CallToolResult")
}

fn parse_body(result: &crate::mcp::protocol::CallToolResult) -> Value {
    let ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    serde_json::from_str(text).expect("valid JSON body")
}

fn write_fixture(dir: &Path, name: &str, content: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

#[tokio::test]
async fn append_matches_kicad10_save_byte_for_byte_and_passes_library_parser() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_fixture(dir.path(), "C_0603.kicad_mod", SOURCE);
    let handler = make_handler().await;

    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "append",
            "rule_areas": [{
                "layers": ["*.Cu"],
                "rect": { "x1": -5.0, "y1": -2.0, "x2": 5.0, "y2": -12.0 },
                "keepout_tracks": true,
                "keepout_vias": true,
                "keepout_pads": true,
                "keepout_copper_pours": true,
                "keepout_footprints": true,
                "hatch": "full",
                "hatch_pitch_mm": 0.5
            }]
        }),
    )
    .await;
    assert!(!res.is_error, "{res:?}");
    let body = parse_body(&res);
    assert_eq!(body["success"], true);
    assert_eq!(body["mode"], "append");
    assert_eq!(body["matched_count"], 0);
    assert_eq!(body["added_count"], 1);
    assert_eq!(body["rule_area_count"], 1);

    let after_one = std::fs::read_to_string(&path).unwrap();
    assert_eq!(mask_uuids(&after_one), mask_uuids(ANTENNA));

    let res2 = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "append",
            "rule_areas": [{
                "name": "shield_keepout",
                "layers": ["F.SilkS", "F.Cu", "F.Cu"],
                "points": [
                    { "x": -2.0, "y": -1.0 },
                    { "x": 2.0, "y": -1.0 },
                    { "x": 3.0, "y": 0.0 },
                    { "x": 2.0, "y": 1.0 },
                    { "x": -2.0, "y": 1.0 },
                    { "x": -2.0, "y": -1.0 }
                ],
                "keepout_tracks": true,
                "keepout_vias": false,
                "keepout_pads": false,
                "keepout_copper_pours": true,
                "keepout_footprints": false,
                "hatch": "edge",
                "hatch_pitch_mm": 0.5,
                "priority": 2
            }]
        }),
    )
    .await;
    assert!(!res2.is_error, "{res2:?}");
    let body2 = parse_body(&res2);
    assert_eq!(body2["matched_count"], 1);
    assert_eq!(body2["added_count"], 1);
    assert_eq!(body2["rule_area_count"], 2);
    assert_eq!(body2["rule_areas"][1]["name"], "shield_keepout");
    assert_eq!(body2["rule_areas"][1]["layers"], json!(["F.Cu", "F.SilkS"]));
    assert_eq!(body2["rule_areas"][1]["priority"], 2);
    assert_eq!(body2["rule_areas"][1]["point_count"], 5);

    let after_two = std::fs::read_to_string(&path).unwrap();
    assert_eq!(mask_uuids(&after_two), mask_uuids(MULTI));

    // Verify placement/refresh parsers accept the written rule areas.
    let root = parse_sexp(&after_two).unwrap();
    validate_supported_children(&root).unwrap();
    let parsed = lib_rule_areas(&root).unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].layers.len(), 32);
    assert!(parsed[0].settings.keepout_tracks);
    assert!(parsed[0].settings.keepout_footprints);
    assert_eq!(parsed[1].name, "shield_keepout");
    assert_eq!(parsed[1].priority, 2);
    assert_eq!(parsed[1].layers, vec!["F.Cu", "F.SilkS"]);
    assert!(!parsed[1].settings.keepout_vias);
    assert!(parsed[1].settings.keepout_copper);

    // Verify get_footprint_info reads the same rule areas back.
    let info = call_tool(
        &handler,
        "get_footprint_info",
        json!({ "footprint_path": path }),
    )
    .await;
    assert!(!info.is_error, "{info:?}");
    let info_body = parse_body(&info);
    assert_eq!(info_body["rule_areas"], body2["rule_areas"]);
}

#[tokio::test]
async fn replace_and_delete_support_whole_set_and_item_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_fixture(dir.path(), "Multi.kicad_mod", MULTI);
    let handler = make_handler().await;

    let info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": path }),
        )
        .await,
    );
    let first_id = info["rule_areas"][0]["item_id"]
        .as_str()
        .unwrap()
        .to_string();
    let second_id = info["rule_areas"][1]["item_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1-for-1 replace by item_id preserves UUID.
    let rep_one = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "replace",
            "item_id": first_id,
            "rule_areas": [{
                "name": "updated_antenna",
                "layers": ["F&B.Cu"],
                "rect": { "x1": -4.0, "y1": -3.0, "x2": 4.0, "y2": -10.0 },
                "hatch": "none",
                "hatch_pitch_mm": 0.25
            }]
        }),
    )
    .await;
    assert!(!rep_one.is_error, "{rep_one:?}");
    let rep_body = parse_body(&rep_one);
    assert_eq!(rep_body["item_id"], first_id);
    assert_eq!(rep_body["matched_count"], 1);
    assert_eq!(rep_body["added_count"], 1);
    assert_eq!(rep_body["rule_area_count"], 2);
    assert_eq!(rep_body["rule_areas"][0]["item_id"], first_id);
    assert_eq!(rep_body["rule_areas"][0]["name"], "updated_antenna");
    assert_eq!(rep_body["rule_areas"][0]["layers"], json!(["F.Cu", "B.Cu"]));
    assert_eq!(rep_body["rule_areas"][0]["hatch"], "none");
    assert_eq!(rep_body["rule_areas"][0]["hatch_pitch_mm"], 0.25);
    assert_eq!(rep_body["rule_areas"][1]["item_id"], second_id);

    // 1-for-2 replace by item_id assigns fresh UUIDs.
    let rep_two = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "replace",
            "item_id": first_id,
            "rule_areas": [
                { "layers": ["F.Cu"], "rect": { "x1": -1.0, "y1": -1.0, "x2": 1.0, "y2": -2.0 } },
                { "layers": ["*In.Cu"], "rect": { "x1": -2.0, "y1": -2.0, "x2": 2.0, "y2": -3.0 } }
            ]
        }),
    )
    .await;
    assert!(!rep_two.is_error, "{rep_two:?}");
    let rep_two_body = parse_body(&rep_two);
    assert_eq!(rep_two_body["rule_area_count"], 3);
    let new_id_a = rep_two_body["rule_areas"][0]["item_id"].as_str().unwrap();
    let new_id_b = rep_two_body["rule_areas"][1]["item_id"].as_str().unwrap();
    assert_ne!(new_id_a, first_id);
    assert_ne!(new_id_b, first_id);
    assert_ne!(new_id_a, new_id_b);
    assert_eq!(
        rep_two_body["rule_areas"][1]["layers"]
            .as_array()
            .unwrap()
            .len(),
        30
    );

    // Delete single item by item_id.
    let del_one = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "delete",
            "item_id": second_id
        }),
    )
    .await;
    assert!(!del_one.is_error, "{del_one:?}");
    let del_one_body = parse_body(&del_one);
    assert_eq!(del_one_body["matched_count"], 1);
    assert_eq!(del_one_body["added_count"], 0);
    assert_eq!(del_one_body["rule_area_count"], 2);
    assert_eq!(del_one_body["item_id"], second_id);

    // Replace all rule areas at once.
    let rep_all = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "replace",
            "rule_areas": [{
                "name": "single",
                "layers": ["F.Cu"],
                "rect": { "x1": -1.0, "y1": -1.0, "x2": 1.0, "y2": 1.0 }
            }]
        }),
    )
    .await;
    assert!(!rep_all.is_error, "{rep_all:?}");
    let rep_all_body = parse_body(&rep_all);
    assert_eq!(rep_all_body["matched_count"], 2);
    assert_eq!(rep_all_body["rule_area_count"], 1);

    // Delete all rule areas.
    let del_all = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "delete"
        }),
    )
    .await;
    assert!(!del_all.is_error, "{del_all:?}");
    let del_all_body = parse_body(&del_all);
    assert_eq!(del_all_body["matched_count"], 1);
    assert_eq!(del_all_body["rule_area_count"], 0);
    let after_del_all = std::fs::read_to_string(&path).unwrap();
    assert_eq!(mask_uuids(&after_del_all), mask_uuids(SOURCE));

    // Deleting when none exist leaves file untouched (matched_count == 0).
    let del_noop = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": path, "mode": "delete" }),
    )
    .await;
    assert!(!del_noop.is_error, "{del_noop:?}");
    assert_eq!(parse_body(&del_noop)["matched_count"], 0);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), after_del_all);

    // Replace when none exist inserts cleanly.
    let rep_empty = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "replace",
            "rule_areas": [{
                "layers": ["F.Cu"],
                "rect": { "x1": -1.0, "y1": -1.0, "x2": 1.0, "y2": 1.0 }
            }]
        }),
    )
    .await;
    assert!(!rep_empty.is_error, "{rep_empty:?}");
    assert_eq!(parse_body(&rep_empty)["matched_count"], 0);
    assert_eq!(parse_body(&rep_empty)["rule_area_count"], 1);
}

#[tokio::test]
async fn copper_zones_are_preserved_and_excluded_from_rule_area_edits() {
    let dir = tempfile::tempdir().unwrap();
    let copper_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let copper_zone = "\t(zone\n\
        \t\t(net 1)\n\
        \t\t(net_name \"GND\")\n\
        \t\t(layer \"F.Cu\")\n\
        \t\t(uuid \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\")\n\
        \t\t(hatch edge 0.5)\n\
        \t\t(polygon\n\
        \t\t\t(pts\n\
        \t\t\t\t(xy -1 -1) (xy 1 -1) (xy 1 1) (xy -1 1)\n\
        \t\t\t)\n\
        \t\t)\n\
        \t)\n";
    let with_copper = ANTENNA.replace(
        "\t(embedded_fonts no)",
        &format!("{copper_zone}\t(embedded_fonts no)"),
    );
    let path = write_fixture(dir.path(), "WithCopper.kicad_mod", &with_copper);
    let handler = make_handler().await;

    let info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": path }),
        )
        .await,
    );
    assert_eq!(info["rule_areas"].as_array().unwrap().len(), 1);

    // Targeting the copper zone by item_id refuses as stale_target without modifying the file.
    let stale = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": path, "mode": "delete", "item_id": copper_id }),
    )
    .await;
    assert!(stale.is_error);
    let stale_body = parse_body(&stale);
    assert_eq!(stale_body["error"]["kind"], "stale_target");
    assert!(stale_body["error"]["reason"]
        .as_str()
        .unwrap()
        .contains("copper zone"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), with_copper);

    // Deleting all rule areas leaves the copper zone intact.
    let del = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": path, "mode": "delete" }),
    )
    .await;
    assert!(!del.is_error, "{del:?}");
    let del_body = parse_body(&del);
    assert_eq!(del_body["matched_count"], 1);
    assert_eq!(del_body["rule_area_count"], 0);
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains(copper_id), "copper zone must stay");

    // Replacing rule areas also leaves the copper zone intact.
    let rep = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "replace",
            "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": -1.0, "y1": -1.0, "x2": 1.0, "y2": 1.0 } }]
        }),
    )
    .await;
    assert!(!rep.is_error, "{rep:?}");
    assert_eq!(parse_body(&rep)["rule_area_count"], 1);
    assert!(std::fs::read_to_string(&path).unwrap().contains(copper_id));
}

#[tokio::test]
async fn replace_by_item_id_preserves_legacy_tstamp_id() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_tstamp = "12345678-1234-4123-8123-123456789abc";
    let with_tstamp = ANTENNA.replace(
        "(uuid \"be2561b5-0254-44e3-af16-fa345109dcec\")",
        &format!("(tstamp {legacy_tstamp})"),
    );
    let path = write_fixture(dir.path(), "LegacyTstamp.kicad_mod", &with_tstamp);
    let handler = make_handler().await;

    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "replace",
            "item_id": legacy_tstamp,
            "rule_areas": [{
                "layers": ["F.Cu"],
                "rect": { "x1": -2.0, "y1": -2.0, "x2": 2.0, "y2": 2.0 }
            }]
        }),
    )
    .await;
    assert!(!res.is_error, "{res:?}");
    let body = parse_body(&res);
    assert_eq!(body["rule_areas"][0]["item_id"], legacy_tstamp);
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains(&format!("(tstamp {legacy_tstamp})")));
}

#[tokio::test]
async fn placement_only_rule_area_is_recognized_without_keepout() {
    let dir = tempfile::tempdir().unwrap();
    let placement_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    let placement_zone = "\t(zone\n\
        \t\t(layer \"F.Cu\")\n\
        \t\t(uuid \"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb\")\n\
        \t\t(hatch edge 0.5)\n\
        \t\t(placement\n\
        \t\t\t(enabled yes)\n\
        \t\t\t(sheetname \"power\")\n\
        \t\t)\n\
        \t\t(polygon\n\
        \t\t\t(pts\n\
        \t\t\t\t(xy -1 -1) (xy 1 -1) (xy 1 1) (xy -1 1)\n\
        \t\t\t)\n\
        \t\t)\n\
        \t)\n";
    let with_placement = SOURCE.replace(
        "\t(embedded_fonts no)",
        &format!("{placement_zone}\t(embedded_fonts no)"),
    );
    let path = write_fixture(dir.path(), "PlacementOnly.kicad_mod", &with_placement);
    let handler = make_handler().await;

    let info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": path }),
        )
        .await,
    );
    assert_eq!(info["rule_areas"].as_array().unwrap().len(), 1);
    assert_eq!(info["rule_areas"][0]["item_id"], placement_id);
    assert_eq!(info["rule_areas"][0]["placement_enabled"], true);

    let del = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": path, "mode": "delete", "item_id": placement_id }),
    )
    .await;
    assert!(!del.is_error, "{del:?}");
    assert_eq!(parse_body(&del)["matched_count"], 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SOURCE);
}

#[tokio::test]
async fn keepout_only_rule_area_is_recognized_without_placement() {
    let dir = tempfile::tempdir().unwrap();
    let keepout_only = ANTENNA.replace(
        "\t\t(placement\n\t\t\t(enabled no)\n\t\t\t(sheetname \"\")\n\t\t)\n",
        "",
    );
    assert!(!keepout_only.contains("(placement"));
    let path = write_fixture(dir.path(), "KeepoutOnly.kicad_mod", &keepout_only);
    let handler = make_handler().await;

    let info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": path }),
        )
        .await,
    );
    assert_eq!(info["rule_areas"].as_array().unwrap().len(), 1);
    let id = info["rule_areas"][0]["item_id"]
        .as_str()
        .unwrap()
        .to_string();

    let del = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": path, "mode": "delete", "item_id": id }),
    )
    .await;
    assert!(!del.is_error, "{del:?}");
    assert_eq!(parse_body(&del)["matched_count"], 1);
    assert_eq!(
        mask_uuids(&std::fs::read_to_string(&path).unwrap()),
        mask_uuids(SOURCE)
    );
}

#[tokio::test]
async fn group_referenced_rule_area_refuses_replace_and_delete_but_allows_append() {
    let dir = tempfile::tempdir().unwrap();
    let handler = make_handler().await;
    let info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": write_fixture(dir.path(), "probe.kicad_mod", ANTENNA) }),
        )
        .await,
    );
    let zone_id = info["rule_areas"][0]["item_id"].as_str().unwrap();
    let grouped = ANTENNA.replace(
        "\t(embedded_fonts no)",
        &format!(
            "\t(group \"g1\"\n\t\t(uuid \"99999999-9999-4999-8999-999999999999\")\n\t\t(members \"{zone_id}\")\n\t)\n\t(embedded_fonts no)"
        ),
    );
    let path = write_fixture(dir.path(), "Grouped.kicad_mod", &grouped);

    for mode in ["replace", "delete"] {
        let mut args = json!({ "footprint_path": path, "mode": mode });
        if mode == "replace" {
            args["rule_areas"] = json!([{
                "layers": ["F.Cu"],
                "rect": { "x1": -1.0, "y1": -1.0, "x2": 1.0, "y2": 1.0 }
            }]);
        }
        let res = call_tool(&handler, "set_footprint_rule_areas", args).await;
        assert!(res.is_error, "{mode} should refuse");
        let body = parse_body(&res);
        assert_eq!(body["error"]["kind"], "conflict");
        assert!(body["message"].as_str().unwrap().contains("group"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), grouped);
    }

    let append = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "append",
            "rule_areas": [{
                "layers": ["B.Cu"],
                "rect": { "x1": -1.0, "y1": -1.0, "x2": 1.0, "y2": 1.0 },
                "priority": 2.0
            }]
        }),
    )
    .await;
    assert!(!append.is_error, "{append:?}");
    let append_body = parse_body(&append);
    assert_eq!(append_body["rule_area_count"], 2);
    assert_eq!(append_body["rule_areas"][1]["priority"], 2);

    // Replacing/deleting the ungrouped sibling by item_id succeeds alongside the grouped one.
    let ungrouped_id = append_body["rule_areas"][1]["item_id"]
        .as_str()
        .unwrap()
        .to_string();
    let del_ungrouped = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": path,
            "mode": "delete",
            "item_id": ungrouped_id
        }),
    )
    .await;
    assert!(!del_ungrouped.is_error, "{del_ungrouped:?}");
    assert_eq!(parse_body(&del_ungrouped)["rule_area_count"], 1);
}

#[tokio::test]
async fn get_footprint_info_inspects_stock_rule_area_fixtures_and_unreadable_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let handler = make_handler().await;

    for (name, content, expected_count) in [
        ("esp07.kicad_mod", ESP07, 1usize),
        ("hirose.kicad_mod", HIROSE, 1),
        ("marker.kicad_mod", LAYER_MARKER, 1),
        ("osc.kicad_mod", OSCILLATOR, 1),
        ("multi.kicad_mod", MULTI, 2),
        ("source.kicad_mod", SOURCE, 0),
    ] {
        let path = write_fixture(dir.path(), name, content);
        let res = call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": path }),
        )
        .await;
        assert!(!res.is_error, "{name}: {res:?}");
        let body = parse_body(&res);
        let areas = body["rule_areas"].as_array().expect("rule_areas array");
        assert_eq!(areas.len(), expected_count, "{name}: {body}");
    }

    let hirose_info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": dir.path().join("hirose.kicad_mod") }),
        )
        .await,
    );
    assert_eq!(hirose_info["rule_areas"][0]["name"], "keepout");
    assert_eq!(hirose_info["rule_areas"][0]["keepout_pads"], false);
    assert_eq!(hirose_info["rule_areas"][0]["keepout_tracks"], true);

    let marker_info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": dir.path().join("marker.kicad_mod") }),
        )
        .await,
    );
    assert_eq!(marker_info["rule_areas"][0]["layers"], json!(["*.Cu"]));
    assert!(marker_info["rule_areas"][0].get("item_id").is_none());

    // Arc inside polygon pts yields an unreadable entry instead of failing the footprint query.
    let with_arc = ANTENNA.replace(
        "(xy -5 -2) (xy 5 -2) (xy 5 -12) (xy -5 -12)",
        "(xy -5 -2) (arc (start -5 -2) (mid 0 -1) (end 5 -2)) (xy 5 -12) (xy -5 -12)",
    );
    let arc_path = write_fixture(dir.path(), "arc_zone.kicad_mod", &with_arc);
    let arc_info = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": arc_path }),
        )
        .await,
    );
    assert!(arc_info["rule_areas"][0]["unreadable"].as_str().is_some());
    assert!(arc_info["rule_areas"][0]["item_id"].as_str().is_some());
}

#[tokio::test]
async fn served_refusals_classify_errors_without_mutating_file() {
    let dir = tempfile::tempdir().unwrap();
    let handler = make_handler().await;
    let valid_path = write_fixture(dir.path(), "Valid.kicad_mod", ANTENNA);

    let mut invalid_cases: Vec<(&str, Value, &str)> = vec![
        (
            "bad extension",
            json!({ "footprint_path": dir.path().join("bad.txt"), "mode": "delete" }),
            "footprint_path",
        ),
        (
            "bad mode",
            json!({ "footprint_path": valid_path, "mode": "upsert" }),
            "mode",
        ),
        (
            "item_id with append",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "item_id": "abc",
                "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 } }]
            }),
            "item_id",
        ),
        (
            "blank item_id",
            json!({ "footprint_path": valid_path, "mode": "delete", "item_id": "   " }),
            "item_id",
        ),
        (
            "non-empty rule_areas in delete",
            json!({
                "footprint_path": valid_path,
                "mode": "delete",
                "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 } }]
            }),
            "rule_areas",
        ),
        (
            "missing rule_areas in append",
            json!({ "footprint_path": valid_path, "mode": "append" }),
            "rule_areas",
        ),
        (
            "empty rule_areas in replace",
            json!({ "footprint_path": valid_path, "mode": "replace", "rule_areas": [] }),
            "rule_areas",
        ),
        (
            "unknown layer",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{ "layers": ["TopCopper"], "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 } }]
            }),
            "rule_areas[0].layers[0]",
        ),
        (
            "both points and rect",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "points": [{ "x": 0, "y": 0 }, { "x": 1, "y": 0 }, { "x": 1, "y": 1 }]
                }]
            }),
            "rule_areas[0].points",
        ),
        (
            "neither points nor rect",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{ "layers": ["F.Cu"] }]
            }),
            "rule_areas[0].points",
        ),
        (
            "zero-width rect",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 1, "y1": 0, "x2": 1, "y2": 2 } }]
            }),
            "rule_areas[0].rect.x2",
        ),
        (
            "zero-height rect",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 0, "y1": 2, "x2": 1, "y2": 2 } }]
            }),
            "rule_areas[0].rect.y2",
        ),
        (
            "duplicate polygon vertices",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "points": [
                        { "x": 0, "y": 0 },
                        { "x": 1, "y": 0 },
                        { "x": 1, "y": 0 },
                        { "x": 0, "y": 1 }
                    ]
                }]
            }),
            "rule_areas[0].points",
        ),
        (
            "collinear polygon",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "points": [
                        { "x": 0, "y": 0 },
                        { "x": 1, "y": 0 },
                        { "x": 2, "y": 0 }
                    ]
                }]
            }),
            "rule_areas[0].points",
        ),
        (
            "invalid hatch",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "hatch": "cross"
                }]
            }),
            "hatch",
        ),
        (
            "non-positive hatch_pitch_mm",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "hatch_pitch_mm": 0
                }]
            }),
            "hatch_pitch_mm",
        ),
        (
            "below-min hatch_pitch_mm",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "hatch_pitch_mm": 0.05
                }]
            }),
            "hatch_pitch_mm",
        ),
        (
            "above-max hatch_pitch_mm",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "hatch_pitch_mm": 2.5
                }]
            }),
            "hatch_pitch_mm",
        ),
        (
            "fractional priority",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "priority": 1.5
                }]
            }),
            "priority",
        ),
        (
            "negative priority",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "priority": -1
                }]
            }),
            "priority",
        ),
        (
            "overflow integer priority",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "priority": 2_147_483_648_u64
                }]
            }),
            "priority",
        ),
        (
            "overflow float priority",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                    "priority": 2_147_483_648.0
                }]
            }),
            "priority",
        ),
        (
            "nul in name",
            json!({
                "footprint_path": valid_path,
                "mode": "append",
                "rule_areas": [{
                    "name": "a\0b",
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 }
                }]
            }),
            "rule_areas[0].name",
        ),
    ];

    let dir_fp = dir.path().join("Dir.kicad_mod");
    std::fs::create_dir(&dir_fp).unwrap();
    invalid_cases.push((
        "directory as footprint_path",
        json!({ "footprint_path": dir_fp, "mode": "delete" }),
        "footprint_path",
    ));

    // Exercise direct handler for domain validation (including schema-gated cases).
    for (label, args, expected_field) in invalid_cases {
        let res = handle_set_footprint_rule_areas(&args, &test_ctx())
            .await
            .unwrap();
        assert!(res.is_error, "{label} should fail");
        let body = parse_body(&res);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{label}: {body}");
        assert!(
            body["error"]["field"]
                .as_str()
                .is_some_and(|f| f.contains(expected_field)),
            "{label}: expected field '{expected_field}', got {body}"
        );
    }

    // Exercise served dispatch for domain-level invalid_argument refusals too.
    for served_invalid in [
        json!({
            "footprint_path": valid_path,
            "mode": "append",
            "item_id": "abc",
            "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 } }]
        }),
        json!({
            "footprint_path": valid_path,
            "mode": "append",
            "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 1, "y1": 0, "x2": 1, "y2": 2 } }]
        }),
        json!({
            "footprint_path": valid_path,
            "mode": "append",
            "rule_areas": [{
                "layers": ["F.Cu"],
                "points": [{ "x": 0, "y": 0 }, { "x": 1, "y": 0 }, { "x": 2, "y": 0 }]
            }]
        }),
    ] {
        let res = call_tool(&handler, "set_footprint_rule_areas", served_invalid).await;
        assert!(res.is_error);
        assert_eq!(parse_body(&res)["error"]["kind"], "invalid_argument");
    }

    // Missing file -> file_not_found through served dispatch.
    let missing = dir.path().join("Missing.kicad_mod");
    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": missing, "mode": "delete" }),
    )
    .await;
    assert!(res.is_error);
    assert_eq!(parse_body(&res)["error"]["kind"], "file_not_found");

    // Non-UTF-8 -> malformed_file.
    let bad_utf8 = dir.path().join("BadUtf8.kicad_mod");
    std::fs::write(&bad_utf8, [0xff, 0xfe, 0x00, 0x28]).unwrap();
    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": bad_utf8, "mode": "delete" }),
    )
    .await;
    assert!(res.is_error);
    assert_eq!(parse_body(&res)["error"]["kind"], "malformed_file");

    // Truncated S-expression -> malformed_file with bounded reason.
    let trunc = write_fixture(dir.path(), "Trunc.kicad_mod", &SOURCE[..SOURCE.len() / 2]);
    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": trunc, "mode": "delete" }),
    )
    .await;
    assert!(res.is_error);
    let trunc_body = parse_body(&res);
    assert_eq!(trunc_body["error"]["kind"], "malformed_file");
    assert!(trunc_body["error"]["reason"].as_str().unwrap().len() <= 205);

    // Legacy (module ...) root -> malformed_file naming kicad-cli fp upgrade.
    let legacy = write_fixture(dir.path(), "Legacy.kicad_mod", LEGACY_MODULE);
    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": legacy, "mode": "delete" }),
    )
    .await;
    assert!(res.is_error);
    let legacy_body = parse_body(&res);
    assert_eq!(legacy_body["error"]["kind"], "malformed_file");
    assert!(legacy_body["error"]["reason"]
        .as_str()
        .unwrap()
        .contains("kicad-cli fp upgrade"));

    // Missing item_id -> stale_target.
    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": valid_path, "mode": "delete", "item_id": "nonexistent" }),
    )
    .await;
    assert!(res.is_error);
    assert_eq!(parse_body(&res)["error"]["kind"], "stale_target");

    // Duplicate item_id -> ambiguous_target naming each occurrence: the
    // first copy by byte offset alone, the second (named) copy by name too.
    let dup_id = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": valid_path }),
        )
        .await,
    )["rule_areas"][0]["item_id"]
        .as_str()
        .unwrap()
        .to_string();
    let second_zone = ANTENNA
        [ANTENNA.find("\t(zone").unwrap()..ANTENNA.find("\t(embedded_fonts").unwrap()]
        .replace(
            "\t\t(hatch full 0.5)",
            "\t\t(name \"Second\")\n\t\t(hatch full 0.5)",
        );
    let dup_source = ANTENNA.replace(
        "\t(embedded_fonts no)",
        &format!("{second_zone}\t(embedded_fonts no)"),
    );
    let dup_path = write_fixture(dir.path(), "Dup.kicad_mod", &dup_source);
    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": dup_path, "mode": "delete", "item_id": dup_id }),
    )
    .await;
    assert!(res.is_error);
    let dup_body = parse_body(&res);
    assert_eq!(dup_body["error"]["kind"], "ambiguous_target", "{dup_body}");
    assert_eq!(dup_body["error"]["target"], dup_id, "{dup_body}");
    let candidates = dup_body["error"]["candidates"]
        .as_array()
        .expect("candidates array");
    assert_eq!(candidates.len(), 2, "{dup_body}");
    assert_ne!(candidates[0], candidates[1], "{dup_body}");
    assert!(
        candidates[0].as_str().unwrap().starts_with("byte offset "),
        "{dup_body}"
    );
    assert!(
        candidates[1]
            .as_str()
            .unwrap()
            .starts_with("\"Second\" at byte offset "),
        "{dup_body}"
    );
    assert_eq!(std::fs::read_to_string(&dup_path).unwrap(), dup_source);

    // Concurrent save before write -> conflict.
    let conflict_path = write_fixture(dir.path(), "Conflict.kicad_mod", SOURCE);
    crate::tools::write_hook::set(ANTENNA.to_string());
    let res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": conflict_path,
            "mode": "append",
            "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 } }]
        }),
    )
    .await;
    assert!(res.is_error);
    assert_eq!(parse_body(&res)["error"]["kind"], "conflict");
    assert_eq!(std::fs::read_to_string(&conflict_path).unwrap(), ANTENNA);

    // Symlink target -> invalid_write_target (both mutating and no-op edits).
    #[cfg(unix)]
    {
        let link_path = dir.path().join("Link.kicad_mod");
        std::os::unix::fs::symlink(&valid_path, &link_path).unwrap();
        let res = call_tool(
            &handler,
            "set_footprint_rule_areas",
            json!({ "footprint_path": link_path, "mode": "delete" }),
        )
        .await;
        assert!(res.is_error);
        assert_eq!(parse_body(&res)["error"]["kind"], "invalid_write_target");

        let source_path = write_fixture(dir.path(), "SourceNoop.kicad_mod", SOURCE);
        let noop_link = dir.path().join("NoopLink.kicad_mod");
        std::os::unix::fs::symlink(&source_path, &noop_link).unwrap();
        let noop_res = call_tool(
            &handler,
            "set_footprint_rule_areas",
            json!({ "footprint_path": noop_link, "mode": "delete" }),
        )
        .await;
        assert!(noop_res.is_error);
        assert_eq!(
            parse_body(&noop_res)["error"]["kind"],
            "invalid_write_target"
        );
    }

    assert_eq!(std::fs::read_to_string(&valid_path).unwrap(), ANTENNA);
}

#[tokio::test]
async fn coderabbit_edge_cases_courtyard_bounds_whitespace_and_group_uuid_case() {
    let dir = tempfile::tempdir().unwrap();
    let handler = make_handler().await;

    // Appending a rule area on F.CrtYd does not mark has_courtyard true without graphic shapes.
    let stripped_crtyd: String = SOURCE
        .lines()
        .filter(|line| !line.contains("CrtYd"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let bare_path = write_fixture(dir.path(), "BareCrtYd.kicad_mod", &stripped_crtyd);
    let append_crtyd = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": bare_path,
            "mode": "append",
            "rule_areas": [{
                "layers": ["F.CrtYd"],
                "rect": { "x1": -2, "y1": -2, "x2": 2, "y2": 2 },
                "hatch_pitch_mm": 0.1,
                "priority": 2_147_483_647
            }]
        }),
    )
    .await;
    assert!(!append_crtyd.is_error, "{:?}", parse_body(&append_crtyd));
    let info_bare = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": bare_path }),
        )
        .await,
    );
    assert_eq!(info_bare["has_courtyard"], false, "{info_bare}");
    assert_eq!(info_bare["rule_areas"][0]["hatch_pitch_mm"], 0.1);
    assert_eq!(info_bare["rule_areas"][0]["priority"], 2_147_483_647);

    // Max boundary 2.0 mm pitch also succeeds; ANTENNA's fp_rect keeps has_courtyard == true.
    let ant_path = write_fixture(dir.path(), "AntennaMaxPitch.kicad_mod", ANTENNA);
    let max_pitch = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": ant_path,
            "mode": "append",
            "rule_areas": [{
                "layers": ["F.Cu"],
                "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 },
                "hatch_pitch_mm": 2.0
            }]
        }),
    )
    .await;
    assert!(!max_pitch.is_error, "{:?}", parse_body(&max_pitch));
    let info_ant = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": ant_path }),
        )
        .await,
    );
    assert_eq!(info_ant["has_courtyard"], true);
    assert_eq!(info_ant["rule_areas"][1]["hatch_pitch_mm"], 2.0);

    // Whitespace before/inside "( footprint" root still locates existing zones and appends cleanly.
    let spaced = format!("\n {}", ANTENNA.replacen("(footprint", "( footprint", 1));
    let spaced_path = write_fixture(dir.path(), "SpacedRoot.kicad_mod", &spaced);
    let spaced_res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({
            "footprint_path": spaced_path,
            "mode": "append",
            "rule_areas": [{ "layers": ["F.Cu"], "rect": { "x1": 0, "y1": 0, "x2": 1, "y2": 1 } }]
        }),
    )
    .await;
    assert!(!spaced_res.is_error, "{:?}", parse_body(&spaced_res));
    let spaced_body = parse_body(&spaced_res);
    assert_eq!(spaced_body["rule_area_count"], 2, "{spaced_body}");

    // Group membership check is case-insensitive on UUID hex digits.
    let zone_id = parse_body(
        &call_tool(
            &handler,
            "get_footprint_info",
            json!({ "footprint_path": ant_path }),
        )
        .await,
    )["rule_areas"][0]["item_id"]
        .as_str()
        .unwrap()
        .to_string();
    let upper_id = zone_id.to_ascii_uppercase();
    let grouped_mixed = ANTENNA
        .replace(&zone_id, &upper_id)
        .replace(
            "\t(embedded_fonts no)",
            &format!(
                "\t(group \"AntGrp\"\n\t\t(uuid \"dddddddd-dddd-4ddd-8ddd-dddddddddddd\")\n\t\t(members {zone_id})\n\t)\n\t(embedded_fonts no)"
            ),
        );
    let mixed_path = write_fixture(dir.path(), "MixedCaseGroup.kicad_mod", &grouped_mixed);
    let del_res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": mixed_path, "mode": "delete", "item_id": upper_id }),
    )
    .await;
    assert!(del_res.is_error);
    assert_eq!(parse_body(&del_res)["error"]["kind"], "conflict");

    // Mirror case: the zone UUID stays lower-case and only the group member
    // is upper-case, so this pins lower-casing the members side as well.
    let grouped_upper_member = ANTENNA.replace(
        "\t(embedded_fonts no)",
        &format!(
            "\t(group \"AntGrp\"\n\t\t(uuid \"eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee\")\n\t\t(members {upper_id})\n\t)\n\t(embedded_fonts no)"
        ),
    );
    let upper_member_path = write_fixture(
        dir.path(),
        "UpperMemberGroup.kicad_mod",
        &grouped_upper_member,
    );
    let del_upper_res = call_tool(
        &handler,
        "set_footprint_rule_areas",
        json!({ "footprint_path": upper_member_path, "mode": "delete", "item_id": zone_id }),
    )
    .await;
    assert!(del_upper_res.is_error);
    let del_upper_body = parse_body(&del_upper_res);
    assert_eq!(
        del_upper_body["error"]["kind"], "conflict",
        "{del_upper_body}"
    );
    assert_eq!(
        std::fs::read_to_string(&upper_member_path).unwrap(),
        grouped_upper_member
    );
}

#[test]
fn verify_rule_areas_readback_catches_every_mismatch() {
    let info = inspect_rule_areas(&parse_sexp(ANTENNA).unwrap());
    let zone_id = info[0]["item_id"].as_str().unwrap().to_string();
    let planned = PlannedRuleArea {
        id_tag: IdTag::Uuid(zone_id.clone()),
        spec: RuleAreaSpec {
            layers: all_copper_layers().collect(),
            points_nm: vec![
                (-5_000_000, -2_000_000),
                (5_000_000, -2_000_000),
                (5_000_000, -12_000_000),
                (-5_000_000, -12_000_000),
            ],
            name: String::new(),
            keepout_tracks: true,
            keepout_vias: true,
            keepout_pads: true,
            keepout_copper_pours: true,
            keepout_footprints: true,
            hatch: HatchStyle::Full,
            hatch_pitch_nm: 500_000,
            priority: 0,
        },
    };

    // Exact match succeeds.
    assert!(verify_rule_areas_readback(ANTENNA, std::slice::from_ref(&planned), &[], 1).is_ok());

    // Wrong total count fails.
    assert!(verify_rule_areas_readback(SOURCE, std::slice::from_ref(&planned), &[], 1).is_err());

    // Removed ID still present fails.
    assert!(verify_rule_areas_readback(ANTENNA, &[], std::slice::from_ref(&zone_id), 1).is_err());

    // Changed keepout flag fails.
    let mut bad_flag = planned.clone();
    bad_flag.spec.keepout_tracks = false;
    assert!(verify_rule_areas_readback(ANTENNA, &[bad_flag], &[], 1).is_err());

    // Changed name fails.
    let mut bad_name = planned.clone();
    bad_name.spec.name = "other".to_string();
    assert!(verify_rule_areas_readback(ANTENNA, &[bad_name], &[], 1).is_err());

    // Changed hatch fails.
    let mut bad_hatch = planned.clone();
    bad_hatch.spec.hatch = HatchStyle::Edge;
    assert!(verify_rule_areas_readback(ANTENNA, &[bad_hatch], &[], 1).is_err());

    // Changed hatch_pitch_nm fails.
    let mut bad_pitch = planned.clone();
    bad_pitch.spec.hatch_pitch_nm = 250_000;
    assert!(verify_rule_areas_readback(ANTENNA, &[bad_pitch], &[], 1).is_err());

    // Changed priority fails.
    let mut bad_priority = planned.clone();
    bad_priority.spec.priority = 3;
    assert!(verify_rule_areas_readback(ANTENNA, &[bad_priority], &[], 1).is_err());

    // Changed layers fails.
    let mut bad_layers = planned.clone();
    bad_layers.spec.layers = vec!["F.Cu".to_string()];
    assert!(verify_rule_areas_readback(ANTENNA, &[bad_layers], &[], 1).is_err());

    // Changed polygon points fails.
    let mut bad_points = planned;
    bad_points.spec.points_nm[0] = (0, 0);
    assert!(verify_rule_areas_readback(ANTENNA, &[bad_points], &[], 1).is_err());
}
