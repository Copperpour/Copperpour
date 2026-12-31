//! `set_design_rules` / `get_design_rules` for the copper-to-edge clearance and
//! silkscreen text minima (#960), and the via annular width and hole clearance
//! minima (#776), and KiCad's ranges for the five older minima (#152).
//!
//! Driven through served `tools/call` against a copy of the KiCad-written
//! placement project, with no KiCad reachable. KiCad wrote its rules as 0.5,
//! 0.8 and 0.08 mm for the #960 three, 0.1 mm annular width and 0.25 mm hole
//! clearance.

use super::project_file_writer_tests::{Project, call, handler_talking_to, project, text_of};
use serde_json::{Value, json};
use std::path::Path;

use copperpour_tool_api::test_support::result_json as body;
pub(super) use copperpour_tools_pcb::tools::design_rules_tests::{
    RANGES, assert_untouched, backdate,
};

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// The project with the named rules removed, to compare what else changed.
fn without_rules(mut project: Value, keys: &[&str]) -> Value {
    let rules = project["board"]["design_settings"]["rules"]
        .as_object_mut()
        .unwrap();
    for key in keys {
        rules.remove(*key);
    }
    project
}

#[tokio::test]
async fn sets_all_three_minima_and_reads_them_back() {
    let project = project();
    let before = read_json(&project.project_file);
    let board_before = std::fs::read(&project.board).unwrap();
    let handler = handler_talking_to("").await;

    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({
            "min_copper_edge_clearance": 0.2,
            "min_text_height": 1.0,
            "min_text_thickness": 0.15
        }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));

    // The response is the re-read project: the three new values, and the
    // fixture's adjacent minima as KiCad wrote them.
    let expected = json!({
        "min_clearance": 0.0,
        "min_trace_width": 0.2,
        "min_via_drill": 0.3,
        "min_via_size": 0.5,
        "min_hole_to_hole": 0.25,
        "min_via_annular_width": 0.1,
        "min_hole_clearance": 0.25,
        "min_copper_edge_clearance": 0.2,
        "min_text_height": 1.0,
        "min_text_thickness": 0.15
    });
    assert_eq!(body(&result)["rules"], expected);
    let read = call(&handler, "get_design_rules", &project.board, &json!({})).await;
    assert_eq!(body(&read)["rules"], expected);

    let keys = RANGES.map(|(field, _, _)| field);
    assert_eq!(
        without_rules(read_json(&project.project_file), &keys),
        without_rules(before, &keys),
        "only the named rules may change"
    );
    assert_eq!(std::fs::read(&project.board).unwrap(), board_before);
}

#[tokio::test]
async fn sets_annular_width_and_hole_clearance_and_reads_them_back() {
    let project = project();
    let before = read_json(&project.project_file);
    let board_before = std::fs::read(&project.board).unwrap();
    let handler = handler_talking_to("").await;

    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({ "min_via_annular_width": 0.13, "min_hole_clearance": 0.3 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
        body(&result)["changed"],
        json!(["min_via_annular_width = 0.13", "min_hole_clearance = 0.3"])
    );

    // The fixture's other minima, as KiCad wrote them, are unchanged.
    let expected = json!({
        "min_clearance": 0.0,
        "min_trace_width": 0.2,
        "min_via_drill": 0.3,
        "min_via_size": 0.5,
        "min_hole_to_hole": 0.25,
        "min_via_annular_width": 0.13,
        "min_hole_clearance": 0.3,
        "min_copper_edge_clearance": 0.5,
        "min_text_height": 0.8,
        "min_text_thickness": 0.08
    });
    assert_eq!(body(&result)["rules"], expected);
    let read = call(&handler, "get_design_rules", &project.board, &json!({})).await;
    assert_eq!(body(&read)["rules"], expected);

    let keys = ["min_via_annular_width", "min_hole_clearance"];
    assert_eq!(
        without_rules(read_json(&project.project_file), &keys),
        without_rules(before, &keys),
        "only the two named rules may change"
    );
    assert_eq!(std::fs::read(&project.board).unwrap(), board_before);

    // Updating one leaves the other as written.
    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({ "min_hole_clearance": 0.28 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    let rules = &body(&result)["rules"];
    assert_eq!(rules["min_hole_clearance"], json!(0.28));
    assert_eq!(rules["min_via_annular_width"], json!(0.13));
}

/// KiCad's name for `min_via_drill` sets the same rule (#2114).
#[tokio::test]
async fn min_through_hole_diameter_sets_the_min_via_drill_rule() {
    let project = project();
    let handler = handler_talking_to("").await;

    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({ "min_through_hole_diameter": 0.2 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
        body(&result)["changed"],
        json!(["min_through_hole_diameter = 0.2"])
    );
    assert_eq!(body(&result)["rules"]["min_via_drill"], json!(0.2));
    let saved = read_json(&project.project_file);
    assert_eq!(
        saved["board"]["design_settings"]["rules"]["min_through_hole_diameter"],
        json!(0.2)
    );

    // Both names with one value agree.
    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({ "min_via_drill": 0.25, "min_through_hole_diameter": 0.25 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(body(&result)["rules"]["min_via_drill"], json!(0.25));

    // Two values for the one rule are refused before anything is written.
    let bytes = std::fs::read(&project.project_file).unwrap();
    let mtime = backdate(&project.project_file);
    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({ "min_via_drill": 0.3, "min_through_hole_diameter": 0.2 }),
    )
    .await;
    assert!(result.is_error, "{}", text_of(&result));
    let error = &body(&result)["error"];
    assert_eq!(error["kind"], "invalid_argument");
    assert_eq!(error["field"], "min_through_hole_diameter");
    assert!(
        error["reason"].as_str().unwrap().contains("0.2 and 0.3 mm"),
        "{error}"
    );
    assert_untouched(&project.project_file, &bytes, mtime, "two values");
}

/// The fixture project's board beside a project file KiCad 11.0.0-rc1 saved
/// (`silk_line_width_kicad11.README.md`).
fn kicad_11_project() -> Project {
    let project = project();
    std::fs::write(
        &project.project_file,
        include_str!("../../tests/fixtures/silk_line_width_kicad11.kicad_pro"),
    )
    .unwrap();
    project
}

/// KiCad 11 keeps the silkscreen minimum in `min_silk_line_width` (#1553).
#[tokio::test]
async fn a_kicad_11_project_keeps_the_text_thickness_in_its_own_key() {
    let project = kicad_11_project();
    let before = read_json(&project.project_file);
    let handler = handler_talking_to("").await;

    let read = call(&handler, "get_design_rules", &project.board, &json!({})).await;
    assert_eq!(body(&read)["rules"]["min_text_thickness"], json!(0.11));
    assert_eq!(body(&read)["rules"]["min_text_height"], json!(0.8));

    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({ "min_text_thickness": 0.15 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(
        body(&result)["changed"],
        json!(["min_silk_line_width = 0.15"])
    );
    assert_eq!(body(&result)["rules"]["min_text_thickness"], json!(0.15));
    let mut expected = before;
    expected["board"]["design_settings"]["rules"]["min_silk_line_width"] = json!(0.15);
    assert_eq!(read_json(&project.project_file), expected);
}

/// KiCad 11 migrates the old key only in a section with a version, and
/// `create_project` writes an empty section (#1553).
#[tokio::test]
async fn a_text_thickness_in_an_empty_section_gets_kicad_10s_version() {
    let project = project();
    let mut settings = read_json(&project.project_file);
    let handler = handler_talking_to("").await;

    let versioned = json!({ "meta": { "version": 2 }, "rules": { "min_text_thickness": 0.15 } });
    for (before, arguments, changed, expected) in [
        // A rule KiCad 11 did not rename needs no version.
        (
            json!({}),
            json!({ "min_text_height": 1.0 }),
            json!(["min_text_height = 1"]),
            json!({ "rules": { "min_text_height": 1.0 } }),
        ),
        (
            json!({}),
            json!({ "min_text_thickness": 0.15 }),
            json!(["min_text_thickness = 0.15", "meta.version = 2"]),
            versioned.clone(),
        ),
        // The value is already there, and KiCad 11 does not read it.
        (
            json!({ "rules": { "min_text_thickness": 0.15 } }),
            json!({ "min_text_thickness": 0.15 }),
            json!(["meta.version = 2"]),
            versioned.clone(),
        ),
        (
            versioned.clone(),
            json!({ "min_text_thickness": 0.15 }),
            json!([]),
            versioned,
        ),
    ] {
        settings["board"]["design_settings"] = before;
        std::fs::write(&project.project_file, settings.to_string()).unwrap();
        let result = call(&handler, "set_design_rules", &project.board, &arguments).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(body(&result)["changed"], changed);
        assert_eq!(
            read_json(&project.project_file)["board"]["design_settings"],
            expected
        );
    }
}

#[tokio::test]
async fn an_omitted_minimum_keeps_its_saved_value() {
    let project = project();
    let handler = handler_talking_to("").await;

    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({ "min_text_height": 1.0 }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(body(&result)["changed"], json!(["min_text_height = 1"]));

    let read = call(&handler, "get_design_rules", &project.board, &json!({})).await;
    let rules = &body(&read)["rules"];
    assert_eq!(rules["min_text_height"], json!(1.0));
    assert_eq!(rules["min_copper_edge_clearance"], json!(0.5));
    assert_eq!(rules["min_text_thickness"], json!(0.08));
}

#[tokio::test]
async fn kicads_range_boundaries_are_accepted() {
    let project = project();
    let handler = handler_talking_to("").await;
    for at_max in [true, false] {
        let bound = |min: f64, max: f64| if at_max { max } else { min };
        let mut arguments = json!({});
        for (field, min, max) in RANGES {
            arguments[field] = json!(bound(min, max));
        }
        let result = call(&handler, "set_design_rules", &project.board, &arguments).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let rules = &body(&result)["rules"];
        for (field, min, max) in RANGES {
            assert_eq!(rules[field], json!(bound(min, max)), "{field}");
        }
    }
}

#[tokio::test]
async fn naming_only_saved_values_does_not_rewrite_the_project() {
    let project = project();
    let bytes = std::fs::read(&project.project_file).unwrap();
    let mtime = backdate(&project.project_file);
    let handler = handler_talking_to("").await;

    let result = call(
        &handler,
        "set_design_rules",
        &project.board,
        &json!({
            "min_via_annular_width": 0.1,
            "min_hole_clearance": 0.25,
            "min_copper_edge_clearance": 0.5,
            "min_text_height": 0.8,
            "min_text_thickness": 0.08
        }),
    )
    .await;
    assert!(!result.is_error, "{}", text_of(&result));
    assert_eq!(body(&result)["changed"], json!([]));
    assert_eq!(body(&result)["rules"]["min_text_thickness"], json!(0.08));
    assert_untouched(&project.project_file, &bytes, mtime, "a no-op");
}

#[tokio::test]
async fn an_out_of_range_or_mistyped_minimum_is_refused_before_writing() {
    let mistyped = [
        ("min_via_annular_width", json!("0.1")),
        ("min_hole_clearance", json!([0.3])),
        ("min_text_height", json!("1.0")),
        ("min_text_thickness", json!(true)),
    ];
    let out_of_range = RANGES
        .iter()
        .flat_map(|&(field, min, max)| [(field, json!(min - 0.01)), (field, json!(max + 0.01))]);
    let cases: Vec<_> = out_of_range.chain(mistyped).collect();
    let Project {
        board,
        project_file,
        ..
    } = &project();
    let bytes = std::fs::read(project_file).unwrap();
    let mtime = backdate(project_file);
    let handler = handler_talking_to("").await;
    for (field, value) in cases {
        // A valid change beside the bad one, which must not land either.
        let result = call(
            &handler,
            "set_design_rules",
            board,
            &json!({ "min_trace_width": 0.35, field: value }),
        )
        .await;
        assert!(result.is_error, "{field} = {value} was accepted");
        let error = &body(&result)["error"];
        assert_eq!(error["kind"], "invalid_argument", "{field} = {value}");
        assert_eq!(error["field"], field, "{field} = {value}");
        assert_untouched(project_file, &bytes, mtime, &format!("{field} = {value}"));
    }
}

/// Clients see the range before calling.
#[test]
fn the_schema_advertises_kicads_ranges() {
    let tool = super::pcb_rules::tools()
        .into_iter()
        .find(|tool| tool.name == "set_design_rules")
        .unwrap();
    for (field, min, max) in RANGES {
        let property = &tool.input_schema["properties"][field];
        assert_eq!(property["minimum"].as_f64(), Some(min), "{field}");
        assert_eq!(property["maximum"].as_f64(), Some(max), "{field}");
    }
}
