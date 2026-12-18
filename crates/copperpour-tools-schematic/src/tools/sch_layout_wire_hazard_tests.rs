use super::*;

const CONSTRAINED: &str = "region_cleanup_kicad10/constrained/constrained.kicad_sch";
const REROUTE: [[f64; 4]; 2] = [
    [63.5, 105.41, 119.38, 105.41],
    [119.38, 105.41, 119.38, 76.2],
];

fn region() -> Value {
    json!({"x1": 60, "y1": 60, "x2": 122, "y2": 107})
}

async fn shorter_copy(handler: &McpHandler, before: &Sheet) -> Sheet {
    let after = before.fork();
    delete_jog(handler, &after).await;
    wire(handler, &after, &REROUTE).await;
    after
}

async fn assert_shorter_scores(
    handler: &McpHandler,
    before: &Sheet,
    term: &str,
    previous_count: i64,
    verdict: &str,
) {
    let shorter = shorter_copy(handler, before).await;
    let result = compare(handler, before, &shorter, &[]).await;
    assert_verdict(&result, verdict);
    assert_eq!(result["baseline_score"][term], previous_count, "{result}");
    assert_eq!(result["score"][term], 1, "{result}");
    assert_eq!(result["delta"][term], 1 - previous_count, "{result}");
    assert_eq!(result["delta"]["wire_length_mm"], -25.4, "{result}");
    for other in [
        "undotted_wire_crossings",
        "wire_symbol_clearance",
        "wire_overlap",
    ] {
        if other != term {
            assert_eq!(result["delta"][other], 0, "{result}");
        }
    }
}

async fn assert_rejected_without_write(handler: &McpHandler, before: &Sheet, term: &str) {
    let files = before.files();
    let plan = ok(handler, before, "plan_schematic_cleanup", region()).await;
    assert_eq!(plan["steps"], json!([]), "{plan}");
    assert!(
        plan["skipped"].as_array().unwrap().iter().any(|item| {
            item["run"] == "C1 pin 1 to U1 pin 3" && item["reason"].as_str().unwrap().contains(term)
        }),
        "{plan}"
    );
    let mut args = region();
    args["revision"] = plan["revision"].clone();
    let lock = copperpour_sexp::writer::kicad_editor_lock_path(&before.path).unwrap();
    fs::write(&lock, "").unwrap();
    let apply = ok(handler, before, "apply_schematic_cleanup", args).await;
    assert_eq!(apply["unchanged"], true, "{apply}");
    assert_eq!(apply["steps"], json!([]), "{apply}");
    fs::remove_file(lock).unwrap();
    assert_eq!(before.files(), files);
}

#[tokio::test]
async fn an_undotted_crossing_outweighs_shorter_wire_and_cannot_be_traded() {
    let handler = handler().await;
    let sheet = Sheet::input(CROWDED);
    // The label rules out the vertical-first elbow. The fixed wire crosses
    // the horizontal-first elbow, away from any pin, endpoint or dot.
    ok(
        &handler,
        &sheet,
        "add_schematic_net_label",
        json!({"net": "KEEP", "x": 63.5, "y": 88.9}),
    )
    .await;
    wire(&handler, &sheet, &[[116.84, 88.9, 121.92, 88.9]]).await;
    let term = "undotted_wire_crossings";
    assert_shorter_scores(&handler, &sheet, term, 0, "not_improved").await;

    // Now the jog crosses a different fixed wire. The shorter layout wins
    // by aggregate score; the planner still has to refuse the new crossing.
    wire(&handler, &sheet, &[[76.2, 93.98, 76.2, 99.06]]).await;
    assert_shorter_scores(&handler, &sheet, term, 1, "improved").await;
    assert_rejected_without_write(&handler, &sheet, term).await;
}

async fn move_resistor(handler: &McpHandler, sheet: &Sheet, reference: &str, x: f64, y: f64) {
    ok(
        handler,
        sheet,
        "move_schematic_component",
        json!({"reference": reference, "x": x, "y": y}),
    )
    .await;
}

#[tokio::test]
async fn a_body_near_miss_outweighs_shorter_wire_and_cannot_be_traded() {
    let handler = handler().await;
    let sheet = Sheet::input(CONSTRAINED);
    ok(
        &handler,
        &sheet,
        "delete_schematic_net_label",
        json!({"net": "SIG_B", "x": 101.6, "y": 105.41}),
    )
    .await;
    // R3's 1.016 mm half-width leaves a 0.254 mm gap at x = 119.38.
    // The other SIG_B label still rules out the vertical-first elbow.
    move_resistor(&handler, &sheet, "R3", 120.65, 91.44).await;
    move_resistor(&handler, &sheet, "R2", 76.2, 91.44).await;
    let term = "wire_symbol_clearance";
    assert_shorter_scores(&handler, &sheet, term, 0, "not_improved").await;

    // R2 is horizontal. Bring it to the same gap beside the old jog.
    move_resistor(&handler, &sheet, "R2", 76.2, 95.25).await;
    assert_shorter_scores(&handler, &sheet, term, 1, "improved").await;
    assert_rejected_without_write(&handler, &sheet, term).await;
}

#[tokio::test]
async fn unchanged_defects_do_not_block_a_clear_shortening() {
    let handler = handler().await;
    let sheet = Sheet::input(CROWDED);
    wire(
        &handler,
        &sheet,
        &[
            [38.1, 38.1, 50.8, 38.1],
            [44.45, 35.56, 44.45, 40.64],
            // The diagonal passes near C2's upper-right corner,
            // outside the cleanup region.
            [142.24, 80.01, 140.97, 76.2],
        ],
    )
    .await;
    let before = sheet.fork();
    let plan = ok(&handler, &sheet, "plan_schematic_cleanup", region()).await;
    assert_eq!(plan["steps"].as_array().unwrap().len(), 1, "{plan}");
    let apply_args = |revision: &Value| {
        let mut args = region();
        args["revision"] = revision.clone();
        args
    };
    let apply = ok(
        &handler,
        &sheet,
        "apply_schematic_cleanup",
        apply_args(&plan["revision"]),
    )
    .await;
    assert_eq!(apply["steps"], plan["steps"], "{apply}");
    assert_eq!(apply["unchanged"], false, "{apply}");
    let result = compare(&handler, &before, &sheet, &[]).await;
    assert_verdict(&result, "improved");
    assert_eq!(result["score"]["undotted_wire_crossings"], 1, "{result}");
    assert_eq!(result["delta"]["undotted_wire_crossings"], 0, "{result}");
    assert_eq!(result["score"]["wire_symbol_clearance"], 1, "{result}");
    assert_eq!(result["delta"]["wire_symbol_clearance"], 0, "{result}");
    assert_eq!(result["delta"]["wire_length_mm"], -25.4, "{result}");

    // Even a byte-identical replacement would be refused by this lock.
    let lock = copperpour_sexp::writer::kicad_editor_lock_path(&sheet.path).unwrap();
    fs::write(lock, "").unwrap();
    let files = sheet.files();
    let again = ok(
        &handler,
        &sheet,
        "apply_schematic_cleanup",
        apply_args(&apply["revision"]),
    )
    .await;
    assert_eq!(again["steps"], json!([]), "{again}");
    assert_eq!(again["unchanged"], true, "{again}");
    assert_eq!(sheet.files(), files);
}

#[tokio::test]
async fn native_crossings_are_counted_and_native_tees_and_pin_attachments_are_not() {
    let handler = handler().await;
    let crossing = Sheet::input("labels_vs_wires_kicad10/crossing/crossing.kicad_sch");
    let analog = Sheet::input("labels_vs_wires_kicad10/analog/analog.kicad_sch");
    let bare = ok(&handler, &crossing, TOOL, json!({})).await;
    assert_eq!(bare["score"]["undotted_wire_crossings"], 2, "{bare}");
    let attached = ok(&handler, &analog, TOOL, json!({})).await;
    assert_eq!(
        attached["score"]["undotted_wire_crossings"], 0,
        "{attached}"
    );
    assert_eq!(attached["score"]["wire_symbol_clearance"], 0, "{attached}");
}

#[tokio::test]
async fn a_native_four_way_junction_joins_the_runs_without_a_crossing_hazard() {
    let handler = handler().await;
    for (case, crossings, joined) in [("crossing", 1, false), ("junction", 0, true)] {
        let sheet = Sheet::input(&format!(
            "label_attachment_kicad10/{case}/opamp_stage.kicad_sch"
        ));
        let result = ok(&handler, &sheet, TOOL, json!({})).await;
        assert_eq!(
            result["score"]["undotted_wire_crossings"], crossings,
            "{case}: {result}"
        );

        // KiCad's netlist puts J2.1 and J2.2 together only with the dot at (152.4, 88.9).
        // Check the open ends of both runs too, without joining anything by name.
        let tree = sheet.tree();
        let mut graph =
            crate::tools::sch_connectivity::drawn_net_graph_for(&tree, &extract_wires(&tree), &[]);
        let pin1 = graph.root_at(190.5, 88.9);
        let pin2 = graph.root_at(190.5, 91.44);
        assert_eq!(graph.root_at(134.62, 88.9), pin1, "{case}");
        assert_eq!(graph.root_at(152.4, 83.82), pin2, "{case}");
        assert_eq!(pin1 == pin2, joined, "{case}");
    }
}

#[tokio::test]
async fn opt_in_rotation_does_not_apply_a_turn_that_loses_wire_clearance() {
    let handler = handler().await;
    let sheet = Sheet::input("wire_end_junctions_kicad10.kicad_sch");
    ok(
        &handler,
        &sheet,
        "edit_schematic_component",
        json!({"reference": "R1", "field_placements": {
            "Reference": {"hide": true}, "Value": {"hide": true}
        }}),
    )
    .await;
    // Rotation brings the body's right edge to x=154.94. The wire
    // stops short of both pin tips and does not cross the body interior.
    wire(&handler, &sheet, &[[154.94, 100.33, 154.94, 102.87]]).await;
    let files = sheet.files();
    let tool = "rotate_schematic_component";
    let mut args = json!({"reference": "R1", "rotation": 90, "autoplace_fields": true});
    let preview = ok(&handler, &sheet, tool, args.clone()).await;
    assert_eq!(
        preview["layout_verdict_without_field_changes"],
        "not_improved"
    );
    assert_eq!(preview["written"], false);
    args["revision"] = preview["revision"].clone();
    args["turn"] = preview["turn"].clone();
    args["approvals"] = json!([]);
    let (error, result) = call(&handler, &sheet, tool, args).await;
    assert!(error, "{result}");
    assert_eq!(result["error"]["kind"], "plan_blocked", "{result}");
    assert_eq!(sheet.files(), files);
}
