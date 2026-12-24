use super::{call_saved_sheet_tool, cse, served_overlaps};
use serde_json::{Value, json};

const BODY: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/field_placement_kicad10/field_placement.kicad_sch"
);
const PIN: &str =
    include_str!("../../../copperpour-core/tests/fixtures/own_field_pin_kicad10.kicad_sch");
const OP_AMP: &str =
    include_str!("../../../copperpour-core/tests/fixtures/component_fields_kicad10.kicad_sch");
const OP_AMP_OVERLAP: &str =
    include_str!("../../../copperpour-core/tests/fixtures/own_field_body_kicad10.kicad_sch");
const PIN_UUID: &str = "467d2d20-3cd8-487a-9ebc-67d7ba963002";
const FIELD_ANCHOR: &str = "(at 76.84 54.34 0)";

fn findings(body: &Value) -> &[Value] {
    body["overlaps"].as_array().unwrap()
}

fn edit_field(
    source: &str,
    reference: &str,
    name: &str,
    edit: impl FnOnce(&mut cse::Property),
) -> String {
    let mut sheet = cse::Schematic::from_source("sheet.kicad_sch", source).unwrap();
    let field = sheet
        .symbols
        .by_reference_mut(reference)
        .unwrap()
        .properties
        .iter_mut()
        .find(|p| p.name == name)
        .unwrap();
    edit(field);
    sheet.to_source()
}

#[tokio::test]
async fn own_body_uses_the_rotated_drawing_and_tracks_the_fields_own_move() {
    let body = served_overlaps(BODY.as_bytes()).await;
    let r2_body = |f: &&Value| f["type"] == "field_own_body_overlap" && f["a"]["reference"] == "R2";
    let hits = findings(&body).iter().filter(r2_body).collect::<Vec<_>>();
    assert_eq!(hits.len(), 1, "{body}");
    assert_eq!(
        hits[0]["a"],
        json!({"kind": "field", "reference": "R2", "field": "Value", "unit": 1,
               "symbol_uuid": "1d9d0257-e789-4b42-8724-6cef4641f04c", "text": "10k"})
    );
    assert_eq!(
        hits[0]["bounds_b"],
        json!({"x_min": 68.453, "y_min": 49.657, "x_max": 73.787, "y_max": 51.943})
    );
    assert_eq!(hits[0]["b"], json!({"kind": "symbol_body"}));

    let moved = edit_field(BODY, "R2", "Value", |f| f.translate(0.0, 6.35));
    let clear = served_overlaps(moved.as_bytes()).await;
    assert!(
        findings(&clear).iter().all(|f| {
            !matches!(
                f["type"].as_str(),
                Some("field_own_body_overlap" | "field_own_pin_overlap")
            ) || f["a"] != hits[0]["a"]
        }),
        "{clear}"
    );
    assert!(
        clear["field_own_overlap_unresolved"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["symbol_uuid"] != hits[0]["a"]["symbol_uuid"])
    );
}

#[tokio::test]
async fn own_body_requires_the_drawn_triangle_not_its_bounding_box() {
    let uuid = "37dfbfbc-5926-4718-b154-59425486a365";
    for (source, expected) in [
        (OP_AMP, vec![]),
        (
            OP_AMP_OVERLAP,
            vec![("field_own_body_overlap", "Reference")],
        ),
    ] {
        let body = served_overlaps(source.as_bytes()).await;
        let hits: Vec<_> = findings(&body)
            .iter()
            .filter_map(|finding| {
                let kind = finding["type"].as_str()?;
                (finding["a"]["symbol_uuid"] == uuid
                    && matches!(kind, "field_own_body_overlap" | "field_own_pin_overlap"))
                .then(|| {
                    assert_eq!(finding["a"]["unit"], 2);
                    (kind, finding["a"]["field"].as_str().unwrap())
                })
            })
            .collect();
        assert_eq!(hits, expected, "{body}");
        assert!(
            body["field_own_overlap_unresolved"]
                .as_array()
                .unwrap()
                .iter()
                .all(|entry| entry["symbol_uuid"] != uuid)
        );
    }
}

#[tokio::test]
async fn own_pin_is_the_mirrored_number_not_the_pin_on_the_unmirrored_side() {
    let body = served_overlaps(PIN.as_bytes()).await;
    assert_eq!(body["field_own_overlap_unresolved"], json!([]));
    let [hit] = findings(&body) else {
        panic!("{body}");
    };
    assert_eq!(hit["type"], "field_own_pin_overlap");
    assert_eq!(
        hit["a"],
        json!({"kind": "field", "reference": "R1", "field": "Reference", "unit": 1,
               "symbol_uuid": PIN_UUID, "text": "R1"})
    );
    assert_eq!(hit["b"], json!({"kind": "pin", "pin_number": "1"}));
    assert_eq!(
        hit["bounds_b"],
        json!({"x_min": 76.2, "y_min": 53.34, "x_max": 76.2, "y_max": 54.61})
    );

    let placement = call_saved_sheet_tool("check_placement", PIN.as_bytes(), &mut json!({})).await;
    assert_ne!(placement["isError"], true, "{placement}");
    let placement: Value =
        serde_json::from_str(placement["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(placement["overlaps"], body["overlaps"]);
    assert_eq!(placement["field_own_overlap_unresolved"], json!([]));
}

/// A Value laid over other symbols' pin text on `power_rows_kicad10`: `U1`'s
/// pin 34 leaves its right side along y = 88.9.
#[tokio::test]
async fn text_over_a_pin_number_or_an_outside_pin_name_is_reported() {
    const ROWS: &str =
        include_str!("../../../copperpour-core/tests/fixtures/power_rows_kicad10.kicad_sch");
    const ANCHOR: &str = "(at 175.895 142.24 0)";
    const U1: &str = r#"(symbol "MCU_ST_STM32F1:STM32F103C8Tx""#;
    let on_pin_text = |body: &Value| {
        findings(body)
            .iter()
            .filter(|f| f["type"] == "pin_text_overlap")
            .map(|f| {
                assert_eq!(f["a"]["reference"], "C4", "{f}");
                assert_eq!(f["b"]["reference"], "U1", "{f}");
                assert!(f["bounds_a"]["x_min"].is_f64(), "{f}");
                assert!(f["bounds_b"]["x_min"].is_f64(), "{f}");
                (
                    f["b"]["pin_number"].as_str().unwrap().to_owned(),
                    f["b"]["role"].as_str().unwrap().to_owned(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ROWS.matches(ANCHOR).count(), 1);
    assert_eq!(on_pin_text(&served_overlaps(ROWS.as_bytes()).await), []);

    let number = ROWS.replace(ANCHOR, "(at 117.2 88.2 0)");
    let body = served_overlaps(number.as_bytes()).await;
    assert_eq!(on_pin_text(&body), [("34".into(), "number".into())]);
    let placement =
        call_saved_sheet_tool("check_placement", number.as_bytes(), &mut json!({})).await;
    let placement: Value =
        serde_json::from_str(placement["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(placement["overlaps"], body["overlaps"]);
    assert_eq!(
        placement["pin_text_unresolved"],
        body["pin_text_unresolved"]
    );

    // Names inside the body belong to the finding for the body.
    let name = ROWS.replace(ANCHOR, "(at 112.5 88.9 0)");
    let body = served_overlaps(name.as_bytes()).await;
    assert_eq!(on_pin_text(&body), []);
    assert!(
        findings(&body)
            .iter()
            .any(|f| f["a"]["reference"] == "C4" && f["b"]["kind"] == "symbol_body"),
        "{body}"
    );

    // With no name offset KiCad draws names along the pins, outside the body.
    // Pin 8 leaves the bottom along x = 104.14.
    for (anchor, pin) in [("(at 117.2 88.2 0)", "34"), ("(at 102.5 128.5 0)", "8")] {
        let outside =
            ROWS.replace(ANCHOR, anchor)
                .replacen(U1, &format!("{U1} (pin_names (offset 0))"), 1);
        let body = served_overlaps(outside.as_bytes()).await;
        assert!(
            on_pin_text(&body).contains(&(pin.into(), "name".into())),
            "{body}"
        );
    }
}

/// Pin 5 of the op-amp `U3` leaves its slanted side, so its number is outside
/// the triangle but inside the triangle's box.
#[tokio::test]
async fn text_over_a_number_beside_a_slanted_body_is_reported() {
    const SHEET: &str =
        include_str!("../../../copperpour-core/tests/fixtures/pin_net_names_kicad10.kicad_sch");
    const ANCHOR: &str = "(at 166.37 168.91 0)";
    assert_eq!(SHEET.matches(ANCHOR).count(), 1);
    let source = SHEET.replace(ANCHOR, "(at 166 177.165 0)");
    let body = served_overlaps(source.as_bytes()).await;
    assert!(
        findings(&body)
            .iter()
            .any(|f| f["type"] == "pin_text_overlap"
                && f["a"]["field"] == "Value"
                && f["b"]["reference"] == "U3"
                && f["b"]["pin_number"] == "5"
                && f["b"]["role"] == "number"),
        "{body}"
    );
}

#[tokio::test]
async fn own_pin_uses_saved_rotation_as_well_as_mirror() {
    let rotated = PIN
        .replacen("(at 76.2 50.8 0)", "(at 76.2 50.8 90)", 1)
        .replace(FIELD_ANCHOR, "(at 72.69 50.8 0)")
        .replace("(at 79.375 50.8 0)", "(at 79.375 47.0 0)");
    let body = served_overlaps(rotated.as_bytes()).await;
    let [hit] = findings(&body) else {
        panic!("{body}")
    };
    assert_eq!(hit["type"], "field_own_pin_overlap");
    assert_eq!(hit["b"]["pin_number"], "1");
    assert_eq!(
        hit["bounds_b"],
        json!({"x_min": 72.39, "y_min": 50.8, "x_max": 73.66, "y_max": 50.8})
    );
}

#[tokio::test]
async fn own_pin_is_not_reported_for_a_moved_or_hidden_field() {
    let moved = edit_field(PIN, "R1", "Reference", |f| f.translate(0.0, 3.81));
    let hidden = edit_field(PIN, "R1", "Reference", |f| f.set_hidden(true));
    let custom = PIN.replace(
        "(property \"Reference\" \"R1\"",
        "(property \"Ordering code\" \"R1\"",
    );
    let blank = PIN
        .replace(
            "(property \"Reference\" \"R1\"",
            "(property \"Reference\" \" \"",
        )
        .replace(FIELD_ANCHOR, "(at 76.685 54.34 0)");
    for source in [moved, hidden, custom, blank] {
        let body = served_overlaps(source.as_bytes()).await;
        assert!(findings(&body).is_empty(), "{body}");
        assert_eq!(body["field_own_overlap_unresolved"], json!([]));
    }
}

#[tokio::test]
async fn own_pin_stroke_can_touch_text_without_its_centre_line() {
    // KiCad's SVG has R's left stroke at x=76.3112, the pin at x=76.2, and
    // both use a 0.1524 mm pen. Only their drawn widths cross the gap.
    let grazes = edit_field(PIN, "R1", "Reference", |f| f.translate(0.4086, 0.0));
    let body = served_overlaps(grazes.as_bytes()).await;
    let [hit] = findings(&body) else {
        panic!("{body}");
    };
    assert_eq!(hit["type"], "field_own_pin_overlap");
    assert_eq!(hit["b"]["pin_number"], "1");
    assert!(hit["bounds_a"]["x_min"].as_f64().unwrap() > 76.2);
}

#[tokio::test]
async fn own_body_overlap_includes_the_outline_stroke() {
    // Moving sideways leaves the field clear of both pins. Only its top
    // ink crosses the 0.254 mm body pen, not the rectangle's centre line.
    let source = PIN.replace(FIELD_ANCHOR, "(at 77.36 54.19 0)");
    let body = served_overlaps(source.as_bytes()).await;
    let [hit] = findings(&body) else {
        panic!("{body}")
    };
    assert_eq!(hit["type"], "field_own_body_overlap");
    assert!(hit["bounds_a"]["y_min"].as_f64().unwrap() > 53.34);
}

#[tokio::test]
async fn own_body_overlap_is_reported_on_a_mirrored_symbol() {
    let source = edit_field(PIN, "R1", "Value", |f| f.translate(-3.175, 0.0));
    let body = served_overlaps(source.as_bytes()).await;
    let hits = findings(&body)
        .iter()
        .filter(|f| f["type"] == "field_own_body_overlap")
        .collect::<Vec<_>>();
    let [hit] = hits.as_slice() else {
        panic!("{body}")
    };
    assert_eq!(hit["a"]["symbol_uuid"], PIN_UUID);
    assert_eq!(hit["a"]["field"], "Value");
}

#[tokio::test]
async fn own_field_unmeasured_text_is_not_treated_as_clear_or_as_a_hit() {
    for (original, replacement) in [
        (FIELD_ANCHOR, "(at invalid 54.34 0)"),
        (FIELD_ANCHOR, "(at inf 54.34 0)"),
        (FIELD_ANCHOR, "(at 76.84 54.34 invalid)"),
        (FIELD_ANCHOR, "(at 76.84 54.34 45)"),
        ("(size 1.27 1.27)", "(size invalid 1.27)"),
        ("(size 1.27 1.27)", "(size 1.27 0)"),
        ("(size 1.27 1.27)", "(size 1.27 1.27) (italic yes)"),
    ] {
        let (before, reference) = PIN.split_once("(property \"Reference\" \"R1\"").unwrap();
        let source = format!(
            "{before}(property \"Reference\" \"R1\"{}",
            reference.replacen(original, replacement, 1)
        );
        assert_ne!(source, PIN);
        let body = served_overlaps(source.as_bytes()).await;
        assert!(findings(&body).is_empty(), "{body}");
        assert_eq!(
            body["field_own_overlap_unresolved"],
            json!([{"symbol_uuid": PIN_UUID, "unit": 1, "field": "Reference",
                    "reason": "unmeasured_field_geometry"}])
        );
    }
}

#[tokio::test]
async fn own_field_without_usable_symbol_geometry_is_unresolved() {
    for (original, replacement, reason) in [
        (
            "(lib_id \"Device:R\")",
            "(lib_id \"Device:Absent\")",
            "unmeasured_symbol_geometry",
        ),
        (
            "(at 76.2 50.8 0)",
            "(at 76.2 50.8 45)",
            "unmeasured_symbol_geometry",
        ),
        (
            "(uuid \"467d2d20-3cd8-487a-9ebc-67d7ba963002\")",
            "",
            "missing_symbol_uuid",
        ),
    ] {
        let source = PIN.replacen(original, replacement, 1);
        assert_ne!(source, PIN);
        let body = served_overlaps(source.as_bytes()).await;
        assert!(findings(&body).is_empty(), "{body}");
        let unresolved = body["field_own_overlap_unresolved"].as_array().unwrap();
        assert_eq!(unresolved.len(), 2, "{body}");
        for item in unresolved {
            assert_eq!(item["reason"], reason);
            assert_eq!(item["unit"], 1);
        }
    }
}

#[tokio::test]
async fn own_body_excludes_private_drawings() {
    let source = PIN
        .replacen("(rectangle\n", "(rectangle private\n", 1)
        .replace("(at 79.375 50.8 0)", "(at 76.2 50.8 0)");
    let body = served_overlaps(source.as_bytes()).await;
    assert_eq!(body["field_own_overlap_unresolved"], json!([]));
    assert_eq!(findings(&body).len(), 1, "{body}");
    assert_eq!(findings(&body)[0]["type"], "field_own_pin_overlap");
}

#[tokio::test]
async fn unmeasured_body_preserves_a_measurable_pin_finding() {
    for body_record in [
        PIN.replacen("(start -1.016 -2.54)", "(start invalid -2.54)", 1),
        PIN.replacen("(rectangle\n", "(text \"graphic\"\n", 1),
    ] {
        assert_ne!(body_record, PIN);
        let body = served_overlaps(body_record.as_bytes()).await;
        let [hit] = findings(&body) else {
            panic!("{body}")
        };
        assert_eq!(hit["type"], "field_own_pin_overlap");
        assert_eq!(hit["b"]["pin_number"], "1");
        assert_eq!(
            body["field_own_overlap_unresolved"]
                .as_array()
                .unwrap()
                .len(),
            2,
            "{body}"
        );
    }
}

#[tokio::test]
async fn own_pin_stem_ends_at_the_decoration_for_base_and_alternate_styles() {
    for source in [
        PIN.replacen("(pin passive line", "(pin passive inverted", 1),
        PIN.replacen("(pin passive line", "(pin passive inverted_clock", 1),
        PIN.replacen("(pin passive line", "(pin passive edge_clock_high", 1),
        PIN.replacen(
            "(number \"1\"\n",
            "(alternate \"INV\" passive inverted)\n\t\t\t\t\t(number \"1\"\n",
            1,
        )
        .replace("(pin \"1\"\n", "(pin \"1\"\n\t\t\t(alternate \"INV\")\n"),
    ] {
        let (before, pin) = source.split_once("(at 0 3.81 270)").unwrap();
        let pin = pin.replacen("(size 1.27 1.27)", "(size 0.635 0.635)", 2);
        let source = format!("{before}(at 0 3.81 270){pin}")
            .replacen("(length 1.27)", "(length 2.54)", 1)
            .replace(FIELD_ANCHOR, "(at 76.84 52.6 0)")
            .replace("(at 79.375 50.8 0)", "(at 76.84 54.61 0)");
        let body = served_overlaps(source.as_bytes()).await;
        let pins = findings(&body)
            .iter()
            .filter(|f| f["type"] == "field_own_pin_overlap")
            .collect::<Vec<_>>();
        let [hit] = pins.as_slice() else {
            panic!("{body}")
        };
        assert_eq!(hit["a"]["field"], "Value");
        assert_eq!(hit["b"]["pin_number"], "1");
        assert_eq!(hit["bounds_b"]["y_min"], 53.34);
        assert_eq!(body["field_own_overlap_unresolved"], json!([]));
    }
}

#[tokio::test]
async fn own_pin_uses_the_stem_of_the_selected_stock_gate_body_style() {
    let source =
        include_str!("../../../copperpour-core/tests/fixtures/pin_net_names_kicad10.kicad_sch");
    let at = "(at 241.3 158.75 0)";
    let uuid = "673a1d7d-8ca6-4c10-b190-c249ccde7483";
    let hits = |body: &Value| {
        findings(body)
            .iter()
            .filter(|f| {
                f["type"] == "field_own_pin_overlap"
                    && f["a"]["symbol_uuid"] == uuid
                    && f["a"]["field"] == "Reference"
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    let stem = source.replace(at, "(at 247.65 160.02 0)");
    let stem = served_overlaps(stem.as_bytes()).await;
    let stem = hits(&stem);
    let [hit] = stem.as_slice() else {
        panic!("{stem:?}")
    };
    assert_eq!(hit["b"]["pin_number"], "3");
    assert_eq!(
        hit["bounds_b"],
        json!({
            "x_min": 246.38, "y_min": 160.02, "x_max": 248.92, "y_max": 160.02
        })
    );
    let bubble = source.replace(at, "(at 245.745 160.02 0)").replace(
        "(property \"Reference\" \"U4\"",
        "(property \"Reference\" \"I\"",
    );
    let (before, field) = bubble.split_once("(at 245.745 160.02 0)").unwrap();
    let bubble = format!(
        "{before}(at 245.745 160.02 0){}",
        field.replacen("(size 1.27 1.27)", "(size 0.12 0.12)", 1)
    );
    let body = served_overlaps(bubble.as_bytes()).await;
    assert!(hits(&body).is_empty(), "{body}");
    let (before, gate) = bubble.split_once("(at 241.3 160.02 0)").unwrap();
    let style = format!(
        "{before}(at 241.3 160.02 0){}",
        gate.replacen("(body_style 1)", "(body_style 2)", 1)
    );
    let body = served_overlaps(style.as_bytes()).await;
    assert_eq!(hits(&body)[0]["b"]["pin_number"], "3", "{body}");
}

#[tokio::test]
async fn own_pin_and_body_use_the_saved_unit_not_other_units_of_the_same_part() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/pcb_sync_multi_unit_keyed_kicad10/kk_sync.kicad_sch"
    );
    let uuid = "1951944c-c6bb-40ae-8bca-507fb207334e";
    for (anchor, expected) in [
        ("(at 34.95 57.785 0)", Some("3")),
        ("(at 37.5 63.5 0)", None),
    ] {
        let edited = source.replace("(at 38.1 58.42 0)", anchor);
        assert_ne!(edited, source);
        let body = served_overlaps(edited.as_bytes()).await;
        let hits: Vec<_> = findings(&body)
            .iter()
            .filter(|f| {
                f["a"]["symbol_uuid"] == uuid
                    && f["a"]["field"] == "Reference"
                    && matches!(
                        f["type"].as_str(),
                        Some("field_own_body_overlap" | "field_own_pin_overlap")
                    )
            })
            .map(|f| (&f["a"]["unit"], f["b"]["pin_number"].as_str()))
            .collect();
        if let Some(pin) = expected {
            assert_eq!(hits, [(&json!(5), Some(pin))], "{body}");
        } else {
            assert!(hits.is_empty(), "{body}");
        }
    }
}

#[tokio::test]
async fn a_custom_unit_suffix_is_not_measured_as_an_alphabetic_letter() {
    let source = include_str!(
        "../../../copperpour-core/tests/fixtures/pcb_sync_multi_unit_keyed_kicad10/kk_sync.kicad_sch"
    );
    let uuid = "1951944c-c6bb-40ae-8bca-507fb207334e";
    let edited = source
        .replace("(at 38.1 58.42 0)", "(at 34.95 57.785 0)")
        .replace(
            "(symbol \"LM339_5_1\"",
            "(symbol \"LM339_5_1\"\n(unit_name \"Supply\")",
        );
    let body = served_overlaps(edited.as_bytes()).await;
    assert!(
        findings(&body)
            .iter()
            .all(|f| { f["type"] != "field_own_pin_overlap" || f["a"]["symbol_uuid"] != uuid }),
        "{body}"
    );
    assert!(body["field_own_overlap_unresolved"].as_array().unwrap().contains(&json!({
        "symbol_uuid": uuid, "unit": 5, "field": "Reference", "reason": "unmeasured_field_geometry"
    })), "{body}");
}

#[tokio::test]
async fn own_field_hides_non_drawn_pins_and_discloses_unmeasured_pins() {
    let stem = "(at 0 3.81 270)\n\t\t\t\t\t(length 1.27)";
    let hidden = PIN.replace(stem, &format!("{stem}\n\t\t\t\t\t(hide yes)"));
    assert_ne!(hidden, PIN);
    let hidden = served_overlaps(hidden.as_bytes()).await;
    assert!(findings(&hidden).is_empty(), "{hidden}");
    assert_eq!(hidden["field_own_overlap_unresolved"], json!([]));

    let zero_length = PIN
        .replace(stem, "(at 0 3.81 270)\n\t\t\t\t\t(length 0)")
        .replace(FIELD_ANCHOR, "(at 76.84 54.61 0)");
    assert_ne!(zero_length, PIN);
    let body = served_overlaps(zero_length.as_bytes()).await;
    assert!(findings(&body).is_empty(), "{body}");
    assert_eq!(body["field_own_overlap_unresolved"], json!([]));

    for malformed in [
        PIN.replace(stem, "(at 0 3.81 270)\n\t\t\t\t\t(length invalid)"),
        PIN.replace(stem, "(at 0 3.81 270)\n\t\t\t\t\t(length -1)"),
        PIN.replace(stem, "(at 0 3.81 45)\n\t\t\t\t\t(length 1.27)"),
        PIN.replace(stem, "(at invalid 3.81 270)\n\t\t\t\t\t(length 1.27)"),
        PIN.replace(stem, "(at 0 3.81 invalid)\n\t\t\t\t\t(length 1.27)"),
        PIN.replace(stem, "(at 0 3.81 270)\n\t\t\t\t\t(length inf)"),
        PIN.replacen("(number \"1\"\n", "(number \"\"\n", 1),
    ] {
        assert_ne!(malformed, PIN);
        let body = served_overlaps(malformed.as_bytes()).await;
        assert!(findings(&body).is_empty(), "{body}");
        assert_eq!(
            body["field_own_overlap_unresolved"],
            json!([
                {"symbol_uuid": PIN_UUID, "unit": 1, "field": "Reference", "reason": "unmeasured_symbol_geometry"},
                {"symbol_uuid": PIN_UUID, "unit": 1, "field": "Value", "reason": "unmeasured_symbol_geometry"}
            ])
        );
    }
}

#[tokio::test]
async fn own_field_measures_library_symbol_graphic_text_without_unresolved_gap() {
    let with_text = PIN.replacen(
        "(symbol \"R_0_1\"",
        "(symbol \"R_0_1\"\n\t\t\t\t(text \"PSRAM\" (at 0 0 900) (effects (font (size 1.27 1.27))))",
        1,
    );
    assert_ne!(with_text, PIN);
    let body = served_overlaps(with_text.as_bytes()).await;
    assert_eq!(
        body["field_own_overlap_unresolved"],
        json!([]),
        "measurable library graphic text must not mark symbol geometry unresolved: {body}"
    );

    // Moving Reference directly onto the library graphic text (well outside the
    // resistor body/pins) must report field_own_body_overlap.
    let with_offset_text = PIN.replacen(
        "(symbol \"R_0_1\"",
        "(symbol \"R_0_1\"\n\t\t\t\t(text \"PSRAM\" (at 10.16 0 0) (effects (font (size 1.27 1.27))))",
        1,
    );
    let overlapped = with_offset_text.replacen(FIELD_ANCHOR, "(at 86.36 50.8 0)", 1);
    assert_ne!(overlapped, with_offset_text);
    let body = served_overlaps(overlapped.as_bytes()).await;
    assert!(
        findings(&body)
            .iter()
            .any(|f| f["type"] == "field_own_body_overlap" && f["a"]["field"] == "Reference"),
        "Reference overlapping library graphic text must be reported: {body}"
    );
}
