//! The overlap checks at the project's text ratios. Expected boxes are KiCad
//! 10.0.9's plot, from "Overlaps at the project's ratios" in
//! `schematic_page_fit_kicad10.README.md`.

use super::*;

/// Type, then the two items, then the box of the one the ratios move.
type Overlap = (&'static str, &'static str, &'static str, [f64; 4]);
const STACK: Overlap = (
    "text_overlap",
    "STACK_A",
    "STACK_B",
    [20.2438, 28.3397, 33.0846, 32.6203],
);
#[rustfmt::skip]
const TEXT_OFFSET_OVERLAPS: [Overlap; 3] = [
    ("pin_text_overlap", "NET", "4", [78.4313, 104.3765, 81.6075, 105.7989]),
    ("text_overlap", "LBL", "NOTE", [20.6463, 56.7515, 23.7016, 58.1739]),
    ("wire_pin_text_overlap", "1", "wire", [47.1860, 96.0771, 48.0641, 97.4995]),
];

async fn sheet_with_near_misses() -> Sheet {
    let sheet = Sheet::new(DNP).await;
    for (net, label_type, x, y) in [
        ("STACK_A", "global_label", 20.32, 30.48),
        ("STACK_B", "global_label", 20.32, 33.02),
        ("NET", "net_label", 78.105, 108.585),
        ("LBL", "net_label", 20.32, 60.96),
    ] {
        let label = json!({"net": net, "label_type": label_type, "x": x, "y": y});
        sheet.setup("add_schematic_net_label", label).await;
    }
    let wire = json!({"x1": 43.18, "y1": 96.52, "x2": 48.26, "y2": 96.52});
    sheet.setup("add_wire", wire).await;
    let note = json!({"text": "NOTE", "x": 22.86, "y": 58.5});
    sheet.setup("add_schematic_text", note).await;
    sheet
}

/// Both checks' answer, less the two overlaps the fixture has at any ratio.
async fn overlaps(sheet: &Sheet) -> (Value, Vec<Value>) {
    let before = snapshot(sheet.dir.path());
    let body = sheet.setup("check_schematic_overlaps", json!({})).await;
    let placement = sheet.setup("check_placement", json!({})).await;
    assert_eq!(snapshot(sheet.dir.path()), before);
    for (key, value) in body.as_object().unwrap() {
        assert_eq!(&placement[key], value, "check_placement's {key}");
    }
    let all = body["overlaps"].as_array().unwrap();
    assert_eq!(body["overlap_count"], all.len());
    let (own, rest): (Vec<_>, Vec<_>) = all
        .iter()
        .cloned()
        .partition(|overlap| overlap["type"] == "field_own_body_overlap");
    assert_eq!(own.len(), 2, "{body}");
    (body["text_ratios"].clone(), rest)
}

fn assert_overlaps(found: &[Value], expected: &[Overlap]) {
    assert_eq!(found.len(), expected.len(), "{found:?}");
    for (kind, moved, other, bounds) in expected {
        let is = |item: &Value, name: &str| {
            [&item["net"], &item["text"], &item["kind"]]
                .into_iter()
                .any(|value| value == name)
        };
        let side = found
            .iter()
            .filter(|overlap| overlap["type"] == *kind)
            .find_map(|overlap| {
                let (a, b) = (&overlap["a"], &overlap["b"]);
                (is(a, moved) && is(b, other))
                    .then(|| &overlap["bounds_a"])
                    .or_else(|| (is(b, moved) && is(a, other)).then(|| &overlap["bounds_b"]))
            })
            .unwrap_or_else(|| panic!("no {kind} of {moved} and {other}: {found:?}"));
        assert_box(side, *bounds);
    }
}

#[tokio::test]
async fn overlap_checks_follow_the_projects_text_ratios() {
    let sheet = sheet_with_near_misses().await;
    let (ratios, found) = overlaps(&sheet).await;
    let defaults = json!({
        "source": "kicad_defaults", "text_offset_ratio": 0.15, "label_size_ratio": 0.375
    });
    assert_eq!(ratios, defaults);
    assert_overlaps(&found, &[]);

    let project = sheet
        .path
        .canonicalize()
        .unwrap()
        .with_extension("kicad_pro");
    for (text_offset, label_size, expected) in [
        (0.15, 1.0, vec![STACK]),
        (2.0, 0.375, TEXT_OFFSET_OVERLAPS.to_vec()),
        (2.0, 1.0, [&[STACK][..], &TEXT_OFFSET_OVERLAPS].concat()),
    ] {
        let drawing = json!({"text_offset_ratio": text_offset, "label_size_ratio": label_size});
        sheet.set_project(json!({"meta": {"version": 1}, "drawing": drawing}));
        let (ratios, found) = overlaps(&sheet).await;
        let expected_ratios = json!({
            "source": "project", "project": project,
            "text_offset_ratio": text_offset, "label_size_ratio": label_size
        });
        assert_eq!(ratios, expected_ratios);
        assert_overlaps(&found, &expected);
    }
}

#[tokio::test]
async fn overlap_checks_say_when_they_assumed_the_default_ratios() {
    let assumed = |ratios: &Value, reason: &str| {
        assert_eq!(ratios["source"], "assumed_defaults", "{ratios}");
        assert_eq!(ratios["reason"], reason, "{ratios}");
        assert_eq!(ratios["text_offset_ratio"], 0.15, "{ratios}");
        assert_eq!(ratios["label_size_ratio"], 0.375, "{ratios}");
    };
    let sheet = sheet_with_near_misses().await;
    let project = sheet.path.with_extension("kicad_pro");
    fs::write(&project, "{").unwrap();
    let (ratios, found) = overlaps(&sheet).await;
    assumed(&ratios, "unreadable_project");
    assert_overlaps(&found, &[]);

    // Another design's project beside the sheet, which does not place it.
    fs::remove_file(&project).unwrap();
    let other = copy_fixture(sheet.dir.path(), COVERAGE);
    fs::write(other.with_extension("kicad_pro"), "{}").unwrap();
    let (ratios, found) = overlaps(&sheet).await;
    assumed(&ratios, "unresolved_project_owner");
    assert_overlaps(&found, &[]);
}
