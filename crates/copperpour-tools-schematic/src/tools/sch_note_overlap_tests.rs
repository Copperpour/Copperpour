//! Free-text notes in `check_schematic_overlaps`, against
//! `tests/fixtures/note_overlap_kicad10.kicad_sch`, whose README gives KiCad's
//! own ink for every line.

use super::served_overlaps;
use serde_json::{Value, json};

const NOTES: &str =
    include_str!("../../../copperpour-core/tests/fixtures/note_overlap_kicad10.kicad_sch");
const NOTE_BOUNDS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/schematic_note_bounds_kicad10.kicad_sch");
const TEXT_BOX: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rigid_block_move_kicad10.kicad_sch");

fn assert_ink(finding: &Value, side: &str, [x_min, x_max, y_min, y_max]: [f64; 4]) {
    for (edge, expected) in [
        ("x_min", x_min),
        ("x_max", x_max),
        ("y_min", y_min),
        ("y_max", y_max),
    ] {
        let actual = finding[side][edge].as_f64().unwrap();
        assert!(
            (actual - expected).abs() < 0.005,
            "{side} {edge}: {actual} vs {expected} in {finding}"
        );
    }
}

/// Every finding that names a note, in the order reported. The controls are in
/// none: a label and a note beside another note's short last line, `Above a
/// wire` and `Above a frame`.
#[tokio::test]
async fn notes_over_text_symbols_and_wires_are_reported() {
    let body = served_overlaps(NOTES.as_bytes()).await;
    let note = |uuid: &str, text: &str| json!({"kind": "note", "uuid": uuid, "text": text});
    let field = |name: &str, text: &str| {
        json!({"kind": "field", "reference": "R1", "unit": 1, "field": name, "text": text,
               "symbol_uuid": "a7f665e0-a01b-4b66-a62f-c9130d7c4e8e"})
    };
    let wire = |uuid: &str, x1: f64, y1: f64, x2: f64, y2: f64| json!({"kind": "wire", "uuid": uuid, "x1": x1, "y1": y1, "x2": x2, "y2": y2});
    let first = note("e30a58c2-8f4f-46cb-bc2a-4008823889f9", "First note");
    let second = note("315e98c5-1b69-4b1f-aa4f-13ecbc673524", "Second note");
    let over = note("9449b4c6-f572-4158-84e7-5c9ce37a399c", "Over a label");
    let across = note("fe010888-e681-4275-9279-dcaae0582374", "Across a resistor");
    let two_lines = note(
        "ef81decf-d62e-4130-a1e1-3545821aa511",
        "Upper line\nLower line",
    );
    let expected = [
        ("text_overlap", &second, &first),
        (
            "text_overlap",
            &over,
            &json!({"kind": "label", "label_type": "net_label", "net": "NET_A", "text": "NET_A",
                    "uuid": "fc3735a4-b5a1-4e1b-ad93-ee069de8046d"}),
        ),
        ("text_overlap", &across, &field("Reference", "R1")),
        ("text_overlap", &across, &field("Value", "10k")),
        (
            "text_overlap",
            &across,
            &json!({"kind": "symbol_body", "reference": "R1", "unit": 1,
                    "symbol_uuid": "a7f665e0-a01b-4b66-a62f-c9130d7c4e8e"}),
        ),
        (
            "wire_note_overlap",
            &wire(
                "65993ba6-9956-4155-b0fa-ce12af6aeeb1",
                124.46,
                71.12,
                124.46,
                78.74,
            ),
            &two_lines,
        ),
        (
            "wire_note_overlap",
            &wire(
                "a4f525ae-4371-4239-94b9-fca8e719ce90",
                119.38,
                74.93,
                134.62,
                74.93,
            ),
            &two_lines,
        ),
    ];
    let found = body["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["a"]["kind"] == "note" || o["b"]["kind"] == "note")
        .collect::<Vec<_>>();
    assert_eq!(
        found
            .iter()
            .map(|o| (o["type"].as_str().unwrap(), &o["a"], &o["b"]))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(body["notes_unresolved"], json!([]));

    assert_ink(found[0], "bounds_a", [57.4159, 68.9980, 74.4403, 75.8627]);
    assert_ink(found[0], "bounds_b", [51.1263, 60.0477, 74.4403, 75.8627]);
    let depth = found[0]["overlap_x_mm"].as_f64().unwrap();
    assert!((depth - 2.6318).abs() < 0.005, "{}", found[0]);
    assert_ink(found[1], "bounds_a", [51.0659, 62.7691, 49.0403, 50.4627]);
    assert_ink(found[1], "bounds_b", [58.7463, 63.9787, 48.9410, 50.4844]);
    // Both lines' box for the wire through both, else only the crossed line's.
    assert_ink(found[5], "bounds_b", [122.2463, 131.8329, 72.3957, 75.8627]);
    assert_ink(found[6], "bounds_b", [122.2463, 131.7120, 74.4403, 75.8627]);
}

/// A wire with both ends at one point draws no line. KiCad never writes one, so
/// the fixture's wire through both lines is shrunk here.
#[tokio::test]
async fn a_wire_of_no_length_crosses_no_note() {
    let ends = "(xy 124.46 71.12) (xy 124.46 78.74)";
    assert_eq!(NOTES.matches(ends).count(), 1);
    let sheet = NOTES.replace(ends, "(xy 124.46 74.93) (xy 124.46 74.93)");
    let body = served_overlaps(sheet.as_bytes()).await;
    let crossings = body["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|o| o["type"] == "wire_note_overlap")
        .count();
    assert_eq!(crossings, 1, "{body}");
}

/// A note or text box this check cannot measure is listed with the reason; a
/// blank note draws nothing and is not.
#[tokio::test]
async fn notes_that_cannot_be_measured_are_listed() {
    let body = served_overlaps(NOTE_BOUNDS.as_bytes()).await;
    let reasons = body["notes_unresolved"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| {
            assert!(note["uuid"].is_string(), "{note}");
            (
                note["kind"].as_str().unwrap(),
                note["reason"].as_str().unwrap(),
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        reasons,
        [
            ("text", "unsupported_glyph"),
            ("text", "unsupported_markup"),
            ("text", "unsupported_text_style"),
            ("text", "unresolved_text_variable"),
        ]
        .into()
    );
    assert_eq!(body["notes_unresolved"].as_array().unwrap().len(), 4);

    let body = served_overlaps(TEXT_BOX.as_bytes()).await;
    let rows = body["notes_unresolved"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|row| row["kind"] == "text_box" && row["reason"] == "unsupported_note_type"),
        "{body}"
    );
}
