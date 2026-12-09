//! `add_zone`'s twin of `pcb_routing::zone_net_format_tests` — same #192
//! defect, second copy of the broken lookup.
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
        Arc::new(ToolRouter::new()),
    )
}

fn text_of(r: &CallToolResult) -> String {
    match r.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    }
}

const KICAD_10: &str = "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(segment\n\t\t(start 10 10)\n\t\t(end 20 10)\n\t\t(width 0.2)\n\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t)\n)\n";
const LEGACY: &str = "(kicad_pcb\n  (version 20240108)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n  (net 7 \"GND\")\n)\n";

async fn zone(board: &str, net: &str) -> (CallToolResult, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, board).unwrap();
    let result = handle_add_zone(
        &json!({
            "board": path.to_str().unwrap(), "net_name": net, "layer": "B.Cu",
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
    let (result, after) = zone(KICAD_10, "GND").await;
    assert!(!result.is_error, "{}", text_of(&result));
    let zone_at = after.find("(zone").expect("zone written");
    let z = &after[zone_at..];
    assert!(z.contains("(net \"GND\")"), "{z}");
    assert!(!z.contains("(net 0)"), "{z}");
    assert!(!z.contains("net_name"), "{z}");
    assert!(z.contains("(layers \"B.Cu\")"), "{z}");
}

#[tokio::test]
async fn a_legacy_zone_keeps_the_declared_id_and_net_name_pair() {
    let (result, after) = zone(LEGACY, "GND").await;
    assert!(!result.is_error, "{}", text_of(&result));
    let z = &after[after.find("(zone").unwrap()..];
    assert!(z.contains("(net 7) (net_name \"GND\")"), "{z}");
    assert!(z.contains("(layer \"B.Cu\")"), "{z}");
}

#[tokio::test]
async fn an_undeclared_net_on_a_legacy_board_is_refused_not_zeroed() {
    let (result, after) = zone(LEGACY, "PWR").await;
    assert!(result.is_error, "{}", text_of(&result));
    assert_eq!(after, LEGACY);
}

fn body_of(r: &CallToolResult) -> serde_json::Value {
    serde_json::from_str(&text_of(r)).expect("tool results are JSON")
}

async fn zone_with(board: &str, extra: serde_json::Value) -> (CallToolResult, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, board).unwrap();
    let mut args = json!({
        "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
        "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
    });
    for (key, value) in extra.as_object().expect("object").clone() {
        args[key] = value;
    }
    let result = handle_add_zone(&args, &test_ctx()).await.unwrap();
    (result, std::fs::read_to_string(&path).unwrap())
}

/// The defect this replaced: with no IPC attempt at all, `add_zone` wrote
/// the file and reported plain success, so a zone added while KiCad held
/// the board open was invisible and was dropped by KiCad's next save
/// (#192). The file path is still there — it is the right thing to do when
/// nothing is holding the board — but it now says so.
#[tokio::test]
async fn the_file_fallback_names_itself_and_warns() {
    let (result, _) = zone_with(KICAD_10, json!({})).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let body = body_of(&result);
    assert_eq!(body["source"], json!("file"));
    assert_eq!(
        body["fallback_reason"],
        json!({
            "kind": "transport_unreachable",
            "message": "KiCad IPC is unreachable and no exact-board sibling lock was present."
        })
    );
    let warning = body["warning"].as_str().expect("a fallback must warn");
    assert!(warning.contains("IPC was unreachable"), "{warning}");
    assert!(warning.contains("no exact-board sibling lock"), "{warning}");
    assert!(
        warning.contains("current Copperpour server session"),
        "{warning}"
    );
    assert!(warning.contains("crashed or was force-quit"), "{warning}");
}

#[tokio::test]
async fn the_new_fields_reach_the_s_expression() {
    let (result, after) = zone_with(
        KICAD_10,
        json!({ "name": "ground pour", "priority": 3, "pad_connection": "solid" }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    let z = &after[after.find("(zone").expect("zone written")..];
    assert!(z.contains("(name \"ground pour\")"), "{z}");
    assert!(z.contains("(priority 3)"), "{z}");
    assert!(z.contains("(connect_pads yes (clearance"), "{z}");
    assert!(copperpour_sexp::parse_sexp(&after).is_ok(), "still parses");

    let body = body_of(&result);
    assert_eq!(body["name"], json!("ground pour"));
    assert_eq!(body["priority"], json!(3));
    assert_eq!(body["pad_connection"], json!("solid"));
}

/// KiCad spells "thermal" and "priority 0" by writing nothing at all, so
/// the defaults must not start emitting nodes pcbnew never writes.
#[tokio::test]
async fn the_defaults_write_what_pcbnew_writes() {
    let (result, after) = zone_with(KICAD_10, json!({})).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let z = &after[after.find("(zone").expect("zone written")..];
    assert!(z.contains("(connect_pads (clearance 0.2))"), "{z}");
    assert!(z.contains("(min_thickness 0.2)"), "{z}");
    assert!(
        z.contains(
            "(fill yes (thermal_gap 0.5) (thermal_bridge_width 0.5) (island_removal_mode 0))"
        ),
        "{z}"
    );
    assert!(!z.contains("(priority"), "priority 0 is implicit: {z}");
    assert!(
        !z.contains("(name"),
        "an unnamed zone gets no name node: {z}"
    );
}

#[tokio::test]
async fn the_thermal_and_island_settings_reach_the_s_expression() {
    let (result, after) = zone_with(
        KICAD_10,
        json!({
            "pad_connection": "thermal_pth", "thermal_gap": 0.3, "thermal_spoke_width": 0.4,
            "island_removal": "area", "min_island_area_mm2": 2.5
        }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    let z = &after[after.find("(zone").expect("zone written")..];
    assert!(z.contains("(connect_pads thru_hole_only (clearance"), "{z}");
    assert!(
        z.contains(
            "(fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4) (island_removal_mode 2) \
             (island_area_min 2.5))"
        ),
        "{z}"
    );

    let (result, after) = zone_with(KICAD_10, json!({ "island_removal": "never" })).await;
    assert!(!result.is_error, "{}", text_of(&result));
    let z = &after[after.find("(zone").expect("zone written")..];
    assert!(z.contains("(island_removal_mode 1))"), "{z}");
    assert!(!z.contains("island_area_min"), "{z}");

    let (_, after) = zone_with(KICAD_10, json!({ "island_removal": "area" })).await;
    let z = &after[after.find("(zone").expect("zone written")..];
    assert!(
        z.contains("(island_removal_mode 2) (island_area_min 10))"),
        "KiCad's default area: {z}"
    );
}

/// Every argument this change adds is refused by name when it cannot be
/// sent, and nothing is written.
#[tokio::test]
async fn each_bad_thermal_or_island_argument_is_refused_by_name() {
    for (extra, field) in [
        (json!({ "thermal_gap": 0 }), "thermal_gap"),
        (json!({ "thermal_gap": "0.3" }), "thermal_gap"),
        (
            json!({ "thermal_spoke_width": -0.4 }),
            "thermal_spoke_width",
        ),
        (json!({ "island_removal": "small" }), "island_removal"),
        (json!({ "island_removal": 2 }), "island_removal"),
        (
            json!({ "island_removal": "area", "min_island_area_mm2": -1 }),
            "min_island_area_mm2",
        ),
        (
            json!({ "island_removal": "area", "min_island_area_mm2": 2147.484 }),
            "min_island_area_mm2",
        ),
        (json!({ "min_island_area_mm2": 2.5 }), "min_island_area_mm2"),
        (
            json!({ "island_removal": "never", "min_island_area_mm2": 2.5 }),
            "min_island_area_mm2",
        ),
    ] {
        let (result, after) = zone_with(KICAD_10, extra.clone()).await;
        assert!(result.is_error, "{extra}: {}", text_of(&result));
        let body = body_of(&result);
        assert_eq!(
            body["error"]["kind"],
            json!("invalid_argument"),
            "{extra}: {body}"
        );
        assert_eq!(body["error"]["field"], json!(field), "{extra}: {body}");
        assert_eq!(after, KICAD_10, "{extra}: file must be untouched");
    }
}

/// KiCad's zone dialog refuses a spoke narrower than the minimum width,
/// and so does `add_zone`.
#[tokio::test]
async fn a_spoke_narrower_than_the_minimum_width_is_refused() {
    let extra = json!({ "min_width": 0.3, "thermal_spoke_width": 0.25 });
    let (result, after) = zone_with(KICAD_10, extra.clone()).await;
    assert!(result.is_error, "{extra}: {}", text_of(&result));
    let body = body_of(&result);
    assert_eq!(
        body["error"]["field"],
        json!("thermal_spoke_width"),
        "{extra}: {body}"
    );
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("narrower than min_width"),
        "{extra}: {body}"
    );
    assert_eq!(after, KICAD_10, "{extra}: file must be untouched");
    let (result, _) = zone_with(
        KICAD_10,
        json!({ "min_width": 0.6, "thermal_spoke_width": 0.6 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
}

/// A spoke width left out is KiCad's 0.5 mm, or `min_width` where that is
/// wider, so the fill does not skip it as narrower than the zone allows.
#[tokio::test]
async fn a_spoke_left_out_is_at_least_the_minimum_width() {
    for (min_width, spoke) in [(0.3, "0.5"), (0.6, "0.6")] {
        let (result, after) = zone_with(KICAD_10, json!({ "min_width": min_width })).await;
        assert!(!result.is_error, "{min_width}: {}", text_of(&result));
        let z = &after[after.find("(zone").expect("zone written")..];
        assert!(
            z.contains(&format!("(thermal_bridge_width {spoke})")),
            "{min_width}: {z}"
        );
    }
}

/// Served, both zone tools refuse the new arguments by name, at the schema
/// gate or in the handler, write nothing, and add no pending report.
#[tokio::test]
async fn the_thermal_and_island_refusals_are_served_by_both_zone_tools() {
    let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    #[cfg(feature = "issue-reporting")]
    let reports = tempfile::tempdir().unwrap();
    #[cfg(feature = "issue-reporting")]
    let reporter = {
        use crate::issue_reporting::{IssueReporter, IssueReportingConfig};
        let reporter = std::sync::Arc::new(IssueReporter::with_overrides(
            IssueReportingConfig {
                enabled: true,
                capture: true,
                automatic: false,
            },
            None,
            Some(reports.path().join("pending-reports")),
            None,
            None,
            "stdio".into(),
            None,
        ));
        handler.set_issue_reporter(reporter.clone());
        let config = reporter.effective_config();
        assert!(config.enabled && config.capture && !config.automatic);
        reporter
    };
    for tool in ["add_zone", "add_copper_pour"] {
        for (extra, field) in [
            (json!({ "thermal_gap": 0 }), "thermal_gap"),
            (json!({ "island_removal": "small" }), "island_removal"),
            (
                json!({ "island_removal": "area", "min_island_area_mm2": 3000 }),
                "min_island_area_mm2",
            ),
            (
                json!({ "min_width": 0.3, "thermal_spoke_width": 0.25 }),
                "thermal_spoke_width",
            ),
            (json!({ "min_island_area_mm2": 2.5 }), "min_island_area_mm2"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("board.kicad_pcb");
            std::fs::write(&path, KICAD_10).unwrap();
            let mut args = json!({
                "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
                "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
            });
            for (key, value) in extra.as_object().unwrap() {
                args[key] = value.clone();
            }
            let result =
                crate::tools::project_file_writer_tests::served_call(&handler, tool, args).await;
            let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
            assert!(result.is_error, "{tool} {extra}: {body}");
            assert_eq!(
                body["error"]["kind"],
                json!("invalid_argument"),
                "{tool} {extra}: {body}"
            );
            assert_eq!(
                body["error"]["field"],
                json!(field),
                "{tool} {extra}: {body}"
            );
            assert!(
                body["message"].as_str().unwrap().contains(field)
                    && !body["error"]["reason"].as_str().unwrap().is_empty(),
                "{tool} {extra}: {body}"
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                KICAD_10,
                "{tool} {extra}"
            );
            #[cfg(feature = "issue-reporting")]
            assert!(reporter.list_pending().is_empty(), "{tool} {extra}");
        }
    }
}

#[tokio::test]
async fn pad_connection_none_writes_the_no_token() {
    let (_, after) = zone_with(KICAD_10, json!({ "pad_connection": "none" })).await;
    let z = &after[after.find("(zone").unwrap()..];
    assert!(z.contains("(connect_pads no (clearance"), "{z}");
}

#[tokio::test]
async fn an_unknown_pad_connection_is_refused_before_anything_is_written() {
    let (result, after) = zone_with(KICAD_10, json!({ "pad_connection": "thermal_relief" })).await;
    assert!(result.is_error, "{}", text_of(&result));
    assert!(text_of(&result).contains("'solid', 'thermal', 'thermal_pth' or 'none'"));
    assert_eq!(after, KICAD_10, "file must be untouched");
}

/// A KiCad that answers — even to say no — may be holding this board, so
/// the file must not be edited behind it. This is `attempt_ipc_write`'s
/// fail-closed rule; before this change `add_zone` reached the same
/// outcome through `refuse_if_board_open_in_kicad`, which had no IPC path
/// to offer instead.
#[tokio::test]
async fn a_rejecting_kicad_never_touches_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("board.kicad_pcb");
    std::fs::write(&path, KICAD_10).unwrap();
    let server = super::mounting_hole_tests::spawn_rejecting_kicad();
    let ctx = super::mounting_hole_tests::ctx_with_ipc(server.address().to_string());
    let result = handle_add_zone(
        &json!({
            "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
            "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
        }),
        &ctx,
    )
    .await
    .unwrap();

    assert!(result.is_error, "{}", text_of(&result));
    assert!(
        text_of(&result).contains("board file was not modified"),
        "{}",
        text_of(&result)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD_10);
}

/// A vertex missing `x` or `y` is refused by name at the schema gate, on
/// both tools that share the zone schema, and nothing is written.
#[tokio::test]
async fn a_vertex_missing_a_coordinate_is_refused_at_the_gate() {
    let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    for tool in ["add_zone", "add_copper_pour"] {
        for (points, field, reason) in [
            (
                json!([{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}, {"y": 10.0}]),
                "points[3].x",
                "\"x\" is a required property",
            ),
            (
                json!([{"x": 0.0, "y": 0.0}, {"x": 10.0}, {"x": 10.0, "y": 10.0}]),
                "points[1].y",
                "\"y\" is a required property",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("board.kicad_pcb");
            std::fs::write(&path, KICAD_10).unwrap();
            let result = crate::tools::project_file_writer_tests::served_call(
                &handler,
                tool,
                json!({
                    "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
                    "points": points
                }),
            )
            .await;
            let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
            assert_eq!(
                body["error"]["kind"],
                json!("invalid_argument"),
                "{tool}: {body}"
            );
            assert_eq!(body["error"]["field"], json!(field), "{tool}: {body}");
            assert_eq!(body["error"]["reason"], json!(reason), "{tool}: {body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD_10, "{tool}");
        }
    }
}

/// The handler refuses the same vertices when the schema gate is not in
/// front of it, and a coordinate that is not a number as well.
#[tokio::test]
async fn the_handler_checks_every_vertex_first() {
    for (points, field) in [
        (
            json!([{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}, {"y": 10.0}]),
            "points[3].x",
        ),
        (
            json!([{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": "0"}, {"x": 10.0, "y": 10.0}]),
            "points[1].y",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, KICAD_10).unwrap();
        let result = handle_add_zone(
            &json!({
                "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
                "points": points
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
        assert_eq!(body["error"]["field"], json!(field), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD_10, "{field}");
    }
}
