//! KiCad draws one body style of a placed symbol. Another style in the library
//! symbol must not change what a tool reports or writes.

use crate::test_support::{read_fixture, temp_file, with_unplaced_body_style};
use crate::tools::sch_wiring::test_support::{handler, serve};
use serde_json::{Value, json};

/// `tool`'s replies for the fixture without and with an unplaced body style.
async fn replies(fixture: &str, tool: &str, args: Value) -> [Value; 2] {
    let handler = handler().await;
    let stock = read_fixture(fixture);
    let styled = with_unplaced_body_style(&stock);
    let mut replies = [Value::Null, Value::Null];
    for (sheet, reply) in [stock, styled].into_iter().zip(&mut replies) {
        let name = fixture.rsplit('/').next().unwrap();
        let (_dir, path) = temp_file(name, sheet);
        std::fs::write(path.with_extension("kicad_pro"), "{}").unwrap();
        *reply = serve(&handler, tool, &path, args.clone()).await;
        assert_eq!(reply["is_error"], false, "{reply}");
    }
    replies
}

const ELBOWS: &str = "route_elbows_kicad10.kicad_sch";

#[tokio::test]
async fn overlap_checks_measure_only_the_placed_body_style() {
    for tool in ["check_schematic_overlaps", "check_placement"] {
        let [stock, styled] = replies(ELBOWS, tool, json!({})).await;
        assert_eq!(styled["overlaps"], stock["overlaps"], "{tool}");
    }
}

#[tokio::test]
async fn layout_bounds_cover_only_the_placed_body_style() {
    let [stock, styled] = replies(ELBOWS, "get_schematic_layout", json!({})).await;
    assert_eq!(styled["components"], stock["components"]);
}

#[tokio::test]
async fn field_offers_ignore_an_unplaced_body_style() {
    let lanes = "direct_lanes_kicad10/direct_lanes.kicad_sch";
    let [stock, styled] = replies(lanes, "autoplace_schematic_fields", json!({})).await;
    let offers = |reply: &Value| {
        let mut symbols = reply["symbols"].clone();
        for symbol in symbols.as_array_mut().unwrap() {
            for field in symbol["fields"].as_array_mut().unwrap() {
                // It names the sheet's revision.
                field.as_object_mut().unwrap().remove("approval");
            }
        }
        symbols
    };
    assert_eq!(offers(&styled), offers(&stock));
}

#[tokio::test]
async fn a_power_symbol_is_turned_for_its_placed_body_style() {
    let power = "power_orientation_kicad10/power_orientation.kicad_sch";
    let args = json!({"power_net": "+3V3", "reference": "J4", "pin_number": "1"});
    let [stock, styled] = replies(power, "add_power_symbol", args).await;
    for key in ["rotation", "x", "y"] {
        assert_eq!(styled[key], stock[key], "{key}: {styled}");
    }
}
