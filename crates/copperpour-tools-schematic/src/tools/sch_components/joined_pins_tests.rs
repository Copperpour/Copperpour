//! `joined_pins` and `merged_nets` of the two placement tools.
//!
//! Most cases place `Device:R` on KiCad's own save of
//! `worked_example_kicad10/after`. Turned 90°, its pin 1 lies 3.81 mm left of
//! the origin and its pin 2 3.81 mm right.

use super::*;
use copperpour_tool_api::test_support::{ok_json, read_fixture, served_call, temp_file};
use serde_json::Value;

const WORKED_EXAMPLE: &str = "worked_example_kicad10/after/worked_example.kicad_sch";

/// Serve one call on a fresh copy of `fixture`, under its own name: the sheet's
/// instance records carry it as the project.
async fn place(fixture: &str, tool: &str, mut arguments: Value) -> Value {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let name = std::path::Path::new(fixture).file_name().unwrap();
    let (_dir, path) = temp_file(name, read_fixture(fixture));
    arguments["schematic"] = json!(path);
    ok_json(&served_call(&handler, tool, arguments).await)
}

fn resistor(reference: &str, x: f64, y: f64) -> Value {
    json!({"lib_id": "Device:R", "reference": reference, "x": x, "y": y, "rotation": 90})
}

/// A pin on a wire's end joins the net with no dot to count.
#[tokio::test]
async fn a_pin_on_a_wire_end_is_reported_with_its_net() {
    // The wire from U1 pin 6 ends at (124.46, 81.28), under the label LED.
    let placed = place(
        WORKED_EXAMPLE,
        "add_schematic_component",
        resistor("R20", 128.27, 81.28),
    )
    .await;
    assert_eq!(placed["junctions_added"], json!([]), "{placed}");
    assert_eq!(
        placed["joined_pins"],
        json!([{"pin": "1", "name": "", "x": 124.46, "y": 81.28, "net": "LED"}]),
        "{placed}"
    );
    assert!(placed.get("merged_nets").is_none(), "{placed}");
}

#[tokio::test]
async fn each_batch_entry_reports_its_own_joined_pins() {
    let body = place(
        WORKED_EXAMPLE,
        "batch_place_components",
        json!({"components": [
            // Mid-span on the wire between D1 pin 1 and R4 pin 1.
            resistor("R20", 260.35, 83.82),
            // End to end with each other, on nothing drawn.
            resistor("R21", 50.8, 177.8),
            resistor("R22", 58.42, 177.8),
            // On nothing at all.
            resistor("R23", 101.6, 177.8),
        ]}),
    )
    .await;
    assert_eq!(body["junctions_added_count"], 1, "{body}");
    let joined: Vec<&Value> = (0..4)
        .map(|index| &body["placed"][index]["joined_pins"])
        .collect();
    assert_eq!(
        joined,
        [
            &json!([{"pin": "1", "name": "", "x": 256.54, "y": 83.82, "net": "Net-(D1-K)"}]),
            &json!([{"pin": "2", "name": "", "x": 54.61, "y": 177.8, "net": "Net-(R21-Pad2)"}]),
            &json!([{"pin": "1", "name": "", "x": 54.61, "y": 177.8, "net": "Net-(R21-Pad2)"}]),
            &Value::Null,
        ],
        "{body}"
    );
    assert!(body.get("merged_nets").is_none(), "{body}");
}

/// Four GND pins of one USB-C receptacle share a point; so do four VBUS pins.
#[tokio::test]
async fn pins_stacked_inside_the_new_part_are_not_joined_pins() {
    let placed = place(
        "pin_net_names_kicad10.kicad_sch",
        "add_schematic_component",
        json!({"lib_id": "Connector:USB_C_Receptacle_USB2.0_16P", "reference": "J20",
               "x": 254.0, "y": 165.1}),
    )
    .await;
    assert!(placed.get("joined_pins").is_none(), "{placed}");
}

/// A 74LS00 has the same pins in the same places in both body styles.
#[tokio::test]
async fn a_pin_of_two_body_styles_is_listed_once() {
    // Pin 1 lands on U4 pin 3, which nothing else touches.
    let placed = place(
        "pin_net_names_kicad10.kicad_sch",
        "add_schematic_component",
        json!({"lib_id": "74xx:74LS00", "reference": "U5", "x": 256.54, "y": 162.56}),
    )
    .await;
    let joined = placed["joined_pins"].as_array().unwrap();
    assert_eq!(joined.len(), 1, "{placed}");
    assert_eq!(joined[0]["pin"], "1", "{placed}");
}

/// KiCad joins a pin of type `no_connect` to nothing, from either side.
#[tokio::test]
async fn a_no_connect_pin_is_not_joined() {
    let body = place(
        "pin_net_names_kicad10.kicad_sch",
        "batch_place_components",
        json!({"components": [
            {"lib_id": "Regulator_Linear:AP2112K-3.3", "reference": "U5", "x": 101.6, "y": 76.2},
            // Pin 1 on U5 pin 4, `NC`.
            resistor("R21", 110.49, 76.2),
        ]}),
    )
    .await;
    assert_eq!(body["placed_count"], 2, "{body}");
    for entry in body["placed"].as_array().unwrap() {
        assert!(entry.get("joined_pins").is_none(), "{body}");
    }
}

#[tokio::test]
async fn a_power_symbol_placed_on_a_named_net_reports_the_merge() {
    let ground = json!({"lib_id": "power:GND", "x": 124.46, "y": 81.28});
    for (tool, arguments) in [
        ("add_schematic_component", ground.clone()),
        ("batch_place_components", json!({"components": [ground]})),
    ] {
        let body = place(WORKED_EXAMPLE, tool, arguments).await;
        assert_eq!(body["merged_nets"], json!([["GND", "LED"]]), "{body}");
    }
}
