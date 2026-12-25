//! `tests/fixtures/wire_over_pin_kicad10.kicad_sch`, whose README names each wire and
//! what KiCad's netlist makes of it.

use super::wire_pin_text_tests::served;
use serde_json::{Value, json};

const SHEET: &str =
    include_str!("../../../copperpour-core/tests/fixtures/wire_over_pin_kicad10.kicad_sch");

/// Only the wires on C1's and C2's leads are reported: not the wires that reach
/// a tip, which KiCad connects, not the one over U1's hidden pin, and not a
/// wire without length, which draws nothing.
#[tokio::test]
async fn a_wire_on_a_pin_lead_that_misses_the_tip_is_reported() {
    let no_length = "\t(wire (pts (xy 38.1 53.34) (xy 38.1 53.34)) (uuid \"no-length\"))\n\t(wire";
    let sheet = SHEET.replacen("\t(wire", no_length, 1);
    assert_ne!(sheet, SHEET);
    for tool in ["check_schematic_overlaps", "check_placement"] {
        let body = served(tool, &sheet, json!({})).await;
        let mut found: Vec<&Value> = body["overlaps"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|overlap| overlap["type"] == "wire_pin_overlap")
            .collect();
        found.sort_by_key(|overlap| overlap["b"]["reference"].as_str());
        let named: Vec<_> = found
            .iter()
            .map(|overlap| (&overlap["a"]["uuid"], &overlap["b"]["reference"]))
            .collect();
        assert_eq!(
            named,
            [
                (&json!("6f6dbaf4-cfd5-4dbb-920a-1170b6f06cc4"), &json!("C1")),
                (&json!("cb0ff481-8f71-44fe-90af-cf9727e9e073"), &json!("C2")),
            ],
            "{tool}: {body}"
        );
        assert!(found[0]["b"]["symbol_uuid"].is_string(), "{}", found[0]);
        assert_eq!(
            (
                &found[0]["b"]["pin_number"],
                &found[0]["b"]["tip_x"],
                &found[0]["b"]["tip_y"]
            ),
            (&json!("2"), &json!(38.1), &json!(54.61))
        );
        assert_eq!(
            found[0]["bounds_b"],
            json!({"x_min": 38.1, "y_min": 51.816, "x_max": 38.1, "y_max": 54.61})
        );
    }
}

#[tokio::test]
async fn the_layout_score_says_where_its_wire_hazards_are() {
    let body = served("compare_schematic_layout", SHEET, json!({})).await;
    let at = &body["wire_hazard_locations"];
    for term in ["undotted_wire_crossings", "wire_symbol_clearance"] {
        assert_eq!(
            body["score"][term],
            at[term].as_array().unwrap().len(),
            "{body}"
        );
    }
    assert_eq!(
        at["undotted_wire_crossings"],
        json!([{
            "x": 111.76, "y": 81.28,
            "wires": [
                {"kind": "wire", "uuid": "62162394-ae42-4b7d-b1dd-3bf0be290567",
                  "x1": 101.6, "y1": 81.28, "x2": 121.92, "y2": 81.28},
                {"kind": "wire", "uuid": "e7360f63-9473-4fe9-859a-86e43225a2ab",
                  "x1": 111.76, "y1": 71.12, "x2": 111.76, "y2": 91.44}
            ]
        }])
    );
    let near_r1 = at["wire_symbol_clearance"]
        .as_array()
        .unwrap()
        .iter()
        .find(|near| near["symbol"]["reference"] == "R1")
        .unwrap_or_else(|| panic!("no R1: {body}"));
    assert_eq!(
        near_r1["wire"]["uuid"],
        "d46eebef-c10f-4d55-b539-f29745379220"
    );
    assert!(near_r1["symbol"]["symbol_uuid"].is_string(), "{near_r1}");
    assert_eq!(at["truncated"], false);
}
