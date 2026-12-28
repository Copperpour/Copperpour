//! The overlap checks, and the tools that score, place and route, at the project's
//! text ratios. Expected boxes are KiCad 10.0.9's plot, from "Overlaps at the
//! project's ratios" in `schematic_page_fit_kicad10.README.md`.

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

#[tokio::test]
async fn layout_comparison_measures_both_sheets_at_the_schematics_ratios() {
    let sheet = sheet_with_near_misses().await;
    // The baseline copy is kept where no project owns it.
    let elsewhere = tempfile::tempdir().unwrap();
    let baseline = elsewhere.path().join(DNP);
    fs::copy(&sheet.path, &baseline).unwrap();
    let compare = || sheet.setup("compare_schematic_layout", json!({"baseline": baseline}));
    let terms = |body: &Value| {
        ["text_overlap_text", "wire_pin_text_overlap"].map(|term| {
            assert_eq!(body["delta"][term], 0, "{term}: {body}");
            body["score"][term].clone()
        })
    };

    let body = compare().await;
    assert_eq!(body["text_ratios"]["source"], "kicad_defaults", "{body}");
    assert_eq!(terms(&body), [0, 0]);

    sheet.set_project(wide_ratios());
    let body = compare().await;
    assert_eq!(body["text_ratios"]["source"], "project", "{body}");
    assert_eq!(body["text_ratios"]["text_offset_ratio"], 2.0, "{body}");
    assert_eq!(body["text_ratios"]["label_size_ratio"], 1.0, "{body}");
    assert_eq!(terms(&body), [1, 1]);
    assert_eq!(body["verdict"], "unchanged", "{body}");

    fs::write(sheet.path.with_extension("kicad_pro"), "{").unwrap();
    let body = compare().await;
    assert_eq!(body["text_ratios"]["source"], "assumed_defaults", "{body}");
    assert_eq!(terms(&body), [0, 0]);
}

fn wide_ratios() -> Value {
    json!({
        "meta": {"version": 1}, "drawing": {"text_offset_ratio": 2.0, "label_size_ratio": 1.0}
    })
}

/// A call whose answer turns on where one label's or pin's text is drawn: out of
/// the way at KiCad's default ratios, in it at [`wide_ratios`].
struct Case {
    tool: &'static str,
    fixture: &'static str,
    setup: Vec<(&'static str, Value)>,
    /// A null `revision` stands for the cleanup preview's.
    arguments: Value,
    /// The part of the answer that turns.
    answer: fn(&Value) -> Value,
    at_defaults: Value,
    at_project: Value,
}

impl Case {
    async fn check(&self) {
        let project = json!({"schematic": wide_ratios()}).to_string();
        for (project, expected, assumed) in [
            ("{}", &self.at_defaults, false),
            (&project, &self.at_project, false),
            ("{", &self.at_defaults, true),
        ] {
            let sheet = Sheet::new(self.fixture).await;
            let project_file = sheet.path.with_extension("kicad_pro");
            fs::write(&project_file, "{}").unwrap();
            for (tool, arguments) in &self.setup {
                sheet.setup(tool, arguments.clone()).await;
            }
            fs::write(&project_file, project).unwrap();
            let mut arguments = self.arguments.clone();
            arguments["schematic"] = json!(sheet.path);
            if let Some(revision) = arguments.as_object_mut().unwrap().remove("revision") {
                assert_eq!(revision, Value::Null);
                let preview = sheet
                    .setup("plan_schematic_cleanup", arguments.clone())
                    .await;
                arguments["revision"] = preview["revision"].clone();
            }
            let body = body_of(&served_call(&sheet.handler, self.tool, arguments).await);
            let context = format!("{} with project {project}: {body}", self.tool);
            assert_eq!(&(self.answer)(&body), expected, "{context}");
            if assumed {
                let ratios = &body["text_ratios"];
                assert_eq!(ratios["source"], "assumed_defaults", "{context}");
                assert_eq!(ratios["reason"], "unreadable_project", "{context}");
            } else {
                assert!(body.get("text_ratios").is_none(), "{context}");
            }
        }
    }
}

fn label(net: &str, x: f64, y: f64) -> (&'static str, Value) {
    (
        "add_schematic_net_label",
        json!({"net": net, "x": x, "y": y}),
    )
}

#[tokio::test]
async fn routes_keep_clear_of_text_at_the_projects_ratios() {
    // Of two elbows, the preferred one runs through the label's text at 2.0.
    let pins = json!({"ref1": "U1", "pin1": "1", "ref2": "U1", "pin2": "5"});
    let elbows = (
        json!([[109.22, 101.6], [119.38, 101.6], [119.38, 99.06]]),
        json!([[109.22, 101.6], [109.22, 99.06], [119.38, 99.06]]),
    );
    for case in [
        Case {
            tool: "add_schematic_connection",
            fixture: DNP,
            setup: vec![label("ROUTE", 101.6, 76.2)],
            arguments: json!({"x1": 96.52, "y1": 72.39, "x2": 114.3, "y2": 66.04}),
            answer: |body| body["path"].clone(),
            at_defaults: json!([[96.52, 72.39], [114.3, 72.39], [114.3, 66.04]]),
            at_project: json!([[96.52, 72.39], [96.52, 66.04], [114.3, 66.04]]),
        },
        Case {
            tool: "connect_pins",
            fixture: DNP,
            setup: vec![label("ROUTE", 111.76, 105.41)],
            arguments: pins.clone(),
            answer: |body| body["path"].clone(),
            at_defaults: elbows.0.clone(),
            at_project: elbows.1.clone(),
        },
        Case {
            tool: "batch_connect_pins",
            fixture: DNP,
            setup: vec![label("ROUTE", 111.76, 105.41)],
            arguments: json!({"connections": [pins]}),
            answer: |body| body["routes"][0]["path"].clone(),
            at_defaults: elbows.0,
            at_project: elbows.1,
        },
        Case {
            tool: "move_connected",
            fixture: "move_connected_kicad10.kicad_sch",
            setup: vec![label("ROUTE", 144.78, 50.8)],
            arguments: json!({"reference": "R10", "x": 142.24, "y": 60.96}),
            answer: |body| {
                let end = |wire: &Value| json!([wire["x1"], wire["y1"], wire["x2"], wire["y2"]]);
                let wires = body["wires_added"].as_array().unwrap();
                wires.iter().map(end).collect::<Value>()
            },
            at_defaults: json!([
                [152.4, 46.99, 142.24, 46.99],
                [142.24, 46.99, 142.24, 57.15]
            ]),
            at_project: json!([[152.4, 46.99, 152.4, 57.15], [152.4, 57.15, 142.24, 57.15]]),
        },
    ] {
        case.check().await;
    }
}

#[tokio::test]
async fn labels_and_power_symbols_report_overlaps_at_the_projects_ratios() {
    fn overlaps(body: &Value) -> Value {
        let texts = |overlap: &Value| json!([overlap["a"]["text"], overlap["b"]["text"]]);
        let found = body["text_overlaps"].as_array().unwrap();
        found.iter().map(texts).collect()
    }
    const POWER: &str = "power_on_pin_kicad10.kicad_sch";
    let stack = json!({"net": "STACK_B", "label_type": "global_label", "x": 20.32, "y": 33.02});
    for case in [
        Case {
            tool: "connect_to_net",
            fixture: DNP,
            setup: vec![("add_schematic_net_label", stack)],
            arguments: json!({
                "pin_x": 20.32, "pin_y": 35.56, "net": "STACK_C", "label_type": "global_label",
                "direction": "right", "stub_length": 0
            }),
            answer: overlaps,
            at_defaults: json!([]),
            at_project: json!([["STACK_B", "STACK_C"]]),
        },
        Case {
            tool: "add_power_symbol",
            fixture: POWER,
            setup: vec![label("L", 99.06, 93.98)],
            arguments: json!({"power_net": "GND", "x": 100.33, "y": 86.36}),
            answer: overlaps,
            at_defaults: json!([]),
            at_project: json!([["L", "GND"]]),
        },
        Case {
            tool: "add_power_symbol",
            fixture: POWER,
            setup: vec![label("L", 99.06, 93.98)],
            arguments: json!({"power_net": "GND", "reference": "R1", "pin_number": "2"}),
            answer: overlaps,
            at_defaults: json!([]),
            at_project: json!([["L", "GND"]]),
        },
        // Here another direction is clear, so the symbol turns to it.
        Case {
            tool: "add_power_symbol",
            fixture: POWER,
            setup: vec![label("L", 135.89, 87.63)],
            arguments: json!({"power_net": "GND", "reference": "R2", "pin_number": "2"}),
            answer: |body| body["orientation"].clone(),
            at_defaults: json!("library"),
            at_project: json!("sideways"),
        },
        Case {
            tool: "batch_add_power_symbol",
            fixture: POWER,
            setup: vec![label("L", 135.89, 87.63)],
            arguments: json!({
                "power_net": "GND", "pins": [{"reference": "R2", "pin_number": "2"}]
            }),
            answer: |body| body["groups"][0]["symbol"]["orientation"].clone(),
            at_defaults: json!("library"),
            at_project: json!("sideways"),
        },
        Case {
            tool: "batch_add_power_symbol",
            fixture: POWER,
            setup: vec![label("L", 99.06, 93.98)],
            arguments: json!({
                "power_net": "GND", "pins": [{"reference": "R1", "pin_number": "2"}]
            }),
            answer: |body| overlaps(&body["groups"][0]["symbol"]),
            at_defaults: json!([]),
            at_project: json!([["L", "GND"]]),
        },
    ] {
        case.check().await;
    }
}

#[tokio::test]
async fn fields_are_placed_clear_of_text_at_the_projects_ratios() {
    const FIELDS: &str = "field_placement_kicad10/field_placement.kicad_sch";
    let placed = |body: &Value| {
        let value = &body["autoplaced_fields"][0]["fields"][1]["position"];
        json!([value["x_mm"], value["y_mm"]])
    };
    let part = |autoplace: bool| {
        json!({
            "lib_id": "Device:R", "reference": "R90", "x": 222.25, "y": 30.48,
            "autoplace_fields": autoplace
        })
    };
    for case in [
        Case {
            tool: "add_schematic_component",
            fixture: FIELDS,
            setup: vec![label("LONGNET", 224.79, 34.29)],
            arguments: part(true),
            answer: placed,
            at_defaults: json!([225.5193, 31.2466]),
            at_project: json!([223.5637, 31.2466]),
        },
        Case {
            tool: "batch_place_components",
            fixture: FIELDS,
            setup: vec![label("LONGNET", 224.79, 34.29)],
            arguments: json!({"components": [part(true)]}),
            answer: placed,
            at_defaults: json!([225.5193, 31.2466]),
            at_project: json!([223.5637, 31.2466]),
        },
        Case {
            tool: "rotate_schematic_component",
            fixture: FIELDS,
            setup: vec![
                label("LONGNET", 220.98, 36.83),
                ("add_schematic_component", part(false)),
            ],
            arguments: json!({"reference": "R90", "rotation": 90, "autoplace_fields": true}),
            answer: |body| {
                let value = &body["symbols"][0]["fields"][1]["proposed"];
                json!([value["x_mm"], value["y_mm"]])
            },
            at_defaults: json!([222.2198, 32.8976]),
            at_project: json!([219.3727, 28.1732]),
        },
        // Q2's own pin numbers move to where its Reference would have gone.
        Case {
            tool: "autoplace_schematic_fields",
            fixture: DNP,
            setup: vec![],
            arguments: json!({}),
            answer: |body| {
                let symbols = body["symbols"].as_array().unwrap();
                let q2 = symbols.iter().find(|s| s["reference"] == "Q2").unwrap();
                let reference = &q2["fields"][0]["proposed"];
                json!([reference["x_mm"], reference["y_mm"]])
            },
            at_defaults: json!([177.8, 42.8858]),
            at_project: json!([184.7826, 48.4962]),
        },
    ] {
        case.check().await;
    }
}

#[tokio::test]
async fn redrawn_wires_are_refused_over_text_at_the_projects_ratios() {
    const BYPASS: &str = "block_placement_kicad10/labelled_bypass/labelled_bypass.kicad_sch";
    let bypass = json!({"uuid": "28da046b-0839-4ae4-8ebb-b97ee70438b7", "unit": 1});
    let group = json!({
        "anchor": {"uuid": "092ef495-d3be-49da-a8f6-051083e89e37", "unit": 1},
        "members": [bypass],
        "assignments": [{"member": bypass, "anchor_pin": "5"}]
    });
    let wire = |x1: f64, y1: f64, x2: f64, y2: f64| {
        ("add_wire", json!({"x1": x1, "y1": y1, "x2": x2, "y2": y2}))
    };
    let detour = || {
        vec![
            label("ROUTE", 60.96, 58.42),
            wire(50.8, 54.61, 50.8, 63.5),
            wire(50.8, 63.5, 72.39, 63.5),
            wire(72.39, 63.5, 72.39, 50.8),
        ]
    };
    let exchange = json!({"edit": {
        "direction": "labels_to_wire",
        "label_uuids": [
            "30544d14-6e0a-47a2-aa69-bec165fbf2af",
            "1c5fd64f-c1d6-4285-bb22-fd1d9ed8de01"
        ]
    }});
    let stacked = |net: &str, y: f64| {
        let label = json!({"net": net, "label_type": "global_label", "x": 20.32, "y": y});
        ("add_schematic_net_label", label)
    };
    let note = json!({"text": "NOTE", "x": 22.86, "y": 58.5});
    let region = json!({"x1": 0, "y1": 0, "x2": 290, "y2": 200});
    let mut apply = region.clone();
    apply["revision"] = Value::Null;
    let shortened = json!([[50.8, 54.61], [72.39, 54.61], [72.39, 50.8]]);
    for case in [
        Case {
            tool: "plan_schematic_cleanup",
            fixture: DNP,
            setup: detour(),
            arguments: region,
            answer: |body| body["steps"][0]["route"].clone(),
            at_defaults: shortened.clone(),
            at_project: Value::Null,
        },
        Case {
            tool: "apply_schematic_cleanup",
            fixture: DNP,
            setup: detour(),
            arguments: apply,
            answer: |body| body["steps"][0]["route"].clone(),
            at_defaults: shortened,
            at_project: Value::Null,
        },
        Case {
            tool: "exchange_schematic_wires_and_labels",
            fixture: "labels_vs_wires_kicad10/adjacent/adjacent.kicad_sch",
            setup: vec![label("N", 118.11, 92.71)],
            arguments: exchange.clone(),
            answer: |body| json!([body["status"], body["error"]["kind"]]),
            at_defaults: json!(["preview", null]),
            at_project: json!([null, "plan_blocked"]),
        },
        // Clear of the exchange, so only its two scores see the overlap.
        Case {
            tool: "exchange_schematic_wires_and_labels",
            fixture: "labels_vs_wires_kicad10/adjacent/adjacent.kicad_sch",
            setup: vec![stacked("STACK_A", 30.48), stacked("STACK_B", 33.02)],
            arguments: exchange,
            answer: |body| {
                let score = |side: &str| body["layout_score"][side]["text_overlap_text"].clone();
                json!([score("before"), score("after")])
            },
            at_defaults: json!([0, 0]),
            at_project: json!([1, 1]),
        },
        Case {
            tool: "preview_block_placement",
            fixture: BYPASS,
            setup: vec![label("N", 119.38, 64.77)],
            arguments: group.clone(),
            answer: |body| body["status"].clone(),
            at_defaults: json!("grouping_adds_wire"),
            at_project: json!("blocked"),
        },
        // Clear of the group, so only the check of the sheet's notes sees it.
        Case {
            tool: "preview_block_placement",
            fixture: BYPASS,
            setup: vec![label("LBL", 20.32, 60.96), ("add_schematic_text", note)],
            arguments: group,
            answer: |body| body["status"].clone(),
            at_defaults: json!("grouping_adds_wire"),
            at_project: json!("blocked"),
        },
    ] {
        case.check().await;
    }
}
