//! `pins` on `batch_add_no_connect`. KiCad's ERC of each result is in
//! the README of the fixture.

use crate::tools::sch_wiring::test_support::{handler, pins, serve};
use copperpour_sexp::schematic::extract_no_connects;
use copperpour_tool_api::test_support::{read_fixture as fixture, temp_file};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const CONNECTOR: &str = "connector_pin_signals_kicad10.kicad_sch";
const PIN_TYPES: &str = "decoupling_pin_types_kicad10.kicad_sch";

fn sheet(source: &str) -> (tempfile::TempDir, PathBuf) {
    temp_file("sheet.kicad_sch", source)
}

fn flags(path: &Path) -> Vec<(f64, f64)> {
    let source = std::fs::read_to_string(path).unwrap();
    extract_no_connects(&copperpour_sexp::parse_sexp(&source).unwrap())
}

async fn flag(path: &Path, pins: Value) -> Value {
    serve(
        &handler().await,
        "batch_add_no_connect",
        path,
        json!({ "pins": pins }),
    )
    .await
}

/// `(reference, pin_number)` of each item.
fn named(items: &Value) -> Vec<(&str, &str)> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|item| {
            (
                item["reference"].as_str().unwrap(),
                item["pin_number"].as_str().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_whole_part_gets_a_flag_on_each_unconnected_pin() {
    let (_dir, path) = sheet(&fixture(CONNECTOR));
    let before = flags(&path);
    let body = flag(&path, json!([{ "reference": "J1" }])).await;
    assert_eq!(body["is_error"], false, "{body}");
    assert_eq!(named(&body["added"]), [("J1", "6")], "{body}");
    assert_eq!(body["already_present"], 1, "J1.3 has a flag: {body}");
    assert_eq!(body["skipped"], json!([]));
    assert_eq!(flags(&path)[..before.len()], before);
    assert_eq!(flags(&path)[before.len()..], [(121.92, 83.82)]);

    let saved = std::fs::read(&path).unwrap();
    let again = flag(&path, json!([{ "reference": "J1" }])).await;
    assert_eq!(
        (&again["added_count"], &again["already_present"]),
        (&json!(0), &json!(2))
    );
    assert_eq!(std::fs::read(&path).unwrap(), saved);
}

#[tokio::test]
async fn a_whole_part_skips_unwired_power_pins_and_names_them() {
    let (_dir, path) = sheet(&fixture(PIN_TYPES));
    let source = std::fs::read(&path).unwrap();
    let body = flag(&path, json!([{ "reference": "U1" }])).await;
    assert_eq!(body["is_error"], false, "{body}");
    assert_eq!(body["added_count"], 0, "{body}");
    assert_eq!(
        named(&body["skipped"]),
        [("U1", "1"), ("U1", "8")],
        "{body}"
    );
    assert_eq!(body["skipped"][0]["reason"], "unwired power pin");
    assert_eq!(std::fs::read(&path).unwrap(), source);

    // Naming the pin is the caller's decision.
    let body = flag(&path, pins(&["U1.1"])).await;
    assert_eq!(named(&body["added"]), [("U1", "1")], "{body}");
}

#[tokio::test]
async fn a_hidden_power_pin_counts_as_connected() {
    let (_dir, path) = sheet(&fixture(PIN_TYPES));
    let source = std::fs::read(&path).unwrap();
    let part = flag(&path, json!([{ "reference": "U2" }])).await;
    assert_eq!(
        (&part["added"], &part["skipped"]),
        (&json!([]), &json!([])),
        "{part}"
    );
    let body = flag(&path, pins(&["U2.3"])).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        body["error"]["reasons"],
        json!(["U2 pin 3: already connected"])
    );
    assert_eq!(std::fs::read(&path).unwrap(), source);
}

#[tokio::test]
async fn a_hidden_signal_pin_is_flagged() {
    let pin = "(pin power_in line\n\t\t\t\t\t(at -10.16 -2.54 0)";
    let source = fixture(PIN_TYPES);
    assert!(source.contains(pin));
    let (_dir, path) = sheet(&source.replace(pin, &pin.replace("power_in", "passive")));
    let body = flag(&path, json!([{ "reference": "U2" }])).await;
    assert_eq!(named(&body["added"]), [("U2", "3")], "{body}");
}

#[tokio::test]
async fn a_whole_part_covers_each_placed_unit() {
    // An LM358 with both amplifiers placed and its power unit not.
    let (_dir, path) = sheet(&fixture("trace_point_kicad10.kicad_sch"));
    let body = flag(&path, json!([{ "reference": "U1" }])).await;
    let mut pins: Vec<_> = named(&body["added"])
        .into_iter()
        .map(|(_, pin)| pin)
        .collect();
    pins.sort();
    assert_eq!(pins, ["1", "2", "3", "5", "6", "7"], "{body}");
}

/// An error beside a pin flagged, already flagged or skipped is no refusal, and
/// neither is a part with nothing to flag.
#[tokio::test]
async fn a_call_that_answers_for_any_pin_is_not_refused() {
    for (name, entries, errors) in [
        (
            CONNECTOR,
            json!([{ "reference": "J1", "pin_number": "6" }, { "reference": "R99" }]),
            1,
        ),
        (
            CONNECTOR,
            json!([{ "reference": "J1", "pin_number": "3" }, { "reference": "R99" }]),
            1,
        ),
        (
            PIN_TYPES,
            json!([{ "reference": "U1" }, { "reference": "R99" }]),
            1,
        ),
        (CONNECTOR, json!([{ "reference": "J3" }]), 0),
    ] {
        // Without the flag on U1.5, U1 has only pins to skip.
        let source = fixture(name).replace("(at 118.11 106.68)", "(at 20.32 20.32)");
        let (_dir, path) = sheet(&source);
        let body = flag(&path, entries).await;
        assert_eq!(body["is_error"], false, "{body}");
        assert_eq!(body["errors"].as_array().unwrap().len(), errors, "{body}");
    }
}

#[tokio::test]
async fn a_pin_on_a_wire_with_no_dot_is_skipped() {
    // A wire over J1.6 with no dot: KiCad leaves the pin off its net.
    let source = fixture(CONNECTOR);
    let at = source.find("(no_connect").unwrap();
    let wire = copperpour_sexp::schematic::format_wire(119.38, 83.82, 124.46, 83.82);
    let (_dir, path) = sheet(&format!("{}{wire}\n{}", &source[..at], &source[at..]));
    let body = flag(&path, json!([{ "reference": "J1" }])).await;
    assert_eq!(body["added_count"], 0, "{body}");
    assert_eq!(named(&body["skipped"]), [("J1", "6")]);
    assert_eq!(
        body["skipped"][0]["reason"],
        "on a wire with no junction dot"
    );
}

#[tokio::test]
async fn a_connected_or_unknown_pin_is_refused_and_the_rest_are_flagged() {
    let (_dir, path) = sheet(&fixture("no_connect_carry_kicad10.kicad_sch"));
    let mut entries = pins(&["R3.2", "R3.9", "R3.1", "R3.1"]);
    entries
        .as_array_mut()
        .unwrap()
        .push(json!({ "reference": "R99" }));
    let body = flag(&path, entries).await;
    assert_eq!(body["is_error"], false, "{body}");
    assert_eq!(named(&body["added"]), [("R3", "1")], "{body}");
    assert_eq!(body["already_present"], 1, "{body}");
    let errors = body["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 3, "{body}");
    assert_eq!(errors[0], "R3 pin 2: already connected");
    assert!(
        errors[1].as_str().unwrap().starts_with("R3 pin 9"),
        "{body}"
    );
    assert_eq!(errors[2], "R99: no placed pin has this reference");
}

#[tokio::test]
async fn positions_and_pins_share_one_call() {
    let (_dir, path) = sheet(&fixture(CONNECTOR));
    let before = flags(&path).len();
    let args =
        json!({ "positions": [{ "x": 121.92, "y": 83.82 }], "pins": [{ "reference": "J1" }] });
    let body = serve(&handler().await, "batch_add_no_connect", &path, args).await;
    assert_eq!(
        (&body["added_count"], &body["already_present"]),
        (&json!(1), &json!(2)),
        "{body}"
    );
    assert_eq!(flags(&path).len(), before + 1);
}

#[tokio::test]
async fn a_part_with_a_shared_reference_is_refused() {
    let source = fixture("no_connect_carry_kicad10.kicad_sch").replace("\"R2\"", "\"R4\"");
    let (_dir, path) = sheet(&source);
    let body = flag(&path, json!([{ "reference": "R4" }])).await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        body["error"]["reasons"],
        json!(["R4: more than one placed part has this reference"])
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

#[tokio::test]
async fn unknown_symbol_pins_refuse_the_call() {
    let source = fixture("no_connect_carry_kicad10.kicad_sch").replacen(
        "(symbol \"Device:R\"",
        "(symbol \"Device:Gone\"",
        1,
    );
    let (_dir, path) = sheet(&source);
    let body = flag(&path, pins(&["R3.1"])).await;
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
}

#[test]
fn a_misspelled_pin_number_never_reads_as_the_whole_part() {
    use super::pin_entry;
    assert_eq!(pin_entry(&json!({ "reference": "U1" })), Ok(("U1", None)));
    assert_eq!(
        pin_entry(&json!({ "reference": "U1", "pin_number": "3" })),
        Ok(("U1", Some("3")))
    );
    for wrong in [
        json!({ "reference": "U1", "pin": "3" }),
        json!({ "reference": "U1", "pin_number": 3 }),
        json!({ "reference": "U1", "pin_number": null }),
        json!({ "pin_number": "3" }),
        json!("U1"),
    ] {
        assert!(pin_entry(&wrong).is_err(), "{wrong}");
    }
}

#[tokio::test]
async fn a_save_during_the_call_is_kept() {
    let (_dir, path) = sheet(&fixture(CONNECTOR));
    let newer = fixture(CONNECTOR).replacen("\"SIG_A\"", "\"SIG_Z\"", 1);
    crate::tools::write_hook::set(newer.clone());
    let body = flag(&path, json!([{ "reference": "J1" }])).await;
    assert!(!crate::tools::write_hook::armed(), "the write never ran");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
}

#[tokio::test]
async fn a_save_right_after_the_write_leaves_the_outcome_uncertain() {
    use copperpour_sexp::writer::test_hooks;
    let (_dir, path) = sheet(&fixture(CONNECTOR));
    let newer = fixture(CONNECTOR).replacen("\"SIG_A\"", "\"SIG_Z\"", 1);
    test_hooks::save_after_replace(&path, newer.clone());
    let body = flag(&path, json!([{ "reference": "J1" }])).await;
    assert!(!test_hooks::armed(&path), "the write never ran");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
}

#[tokio::test]
async fn a_flag_lands_where_kicad_reads_the_pin() {
    // R1 is saved at 0.5 degrees and R2 at 90.9. The points are the ones KiCad's
    // ERC gives for their pins, in the fixture's README.
    let source = fixture("symbol_fractional_angle_kicad10.kicad_sch");
    let (_dir, path) = sheet(&source);
    let body = flag(&path, json!([{ "reference": "R1" }, { "reference": "R2" }])).await;
    assert_eq!(body["added_count"], 4, "{body}");
    assert_eq!(
        flags(&path),
        [(50.8, 46.99), (50.8, 54.61), (72.39, 50.8), (80.01, 50.8)]
    );
    let saved = std::fs::read_to_string(&path).unwrap();
    for angle in ["(at 50.8 50.8 0.5)", "(at 76.2 50.8 90.9)"] {
        assert!(saved.contains(angle), "{angle}");
    }

    // KiCad does not load a part at 45 degrees, and of two positions uses the last.
    for unreadable in [
        "(at 50.8 50.8 45)",
        "(at 50.8 50.8 0)\n\t\t(at 50.8 50.8 0)",
    ] {
        let refused = source.replacen("(at 50.8 50.8 0.5)", unreadable, 1);
        assert_ne!(refused, source);
        let (_dir, path) = sheet(&refused);
        let body = flag(&path, json!([{ "reference": "R1" }])).await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(body["error"]["reasons"][0].as_str().unwrap().contains("R1"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), refused);
    }
}
