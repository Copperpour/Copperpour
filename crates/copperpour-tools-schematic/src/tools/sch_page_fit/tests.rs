use super::*;
use crate::mcp::handler::McpHandler;
use crate::test_support::{body_of, read_fixture, served_call};
use crate::tools::{ServerConfig, sch_analysis::legacy_overlaps};
use copperpour_sexp::text_bounds::PinTextRole;
use std::{collections::BTreeMap, fs, path::PathBuf};

const TOOL: &str = "check_schematic_page_fit";
const PORTRAIT: &str = "schematic_page_fit_portrait_kicad10.kicad_sch";
const CUSTOM: &str = "schematic_page_fit_custom_sheet_kicad10.kicad_sch";
const MARKED: &str = "page_fit_custom_marked.kicad_wks";
const UNMARKED: &str = "page_fit_custom_unmarked.kicad_wks";
const COVERAGE: &str = "schematic_page_fit_coverage_kicad10.kicad_sch";
const GATE: &str = "wire_end_junctions_kicad10.kicad_sch";
const PIN_SHAPES: &str = "schematic_page_fit_pin_shapes_kicad10.kicad_sch";
const STACKED_PINS: &str = "schematic_page_fit_stacked_pins_kicad10.kicad_sch";
const DNP: &str = "schematic_page_fit_dnp_kicad10.kicad_sch";
const SMALL_PINS: &str = "schematic_page_fit_small_pins_kicad10.kicad_sch";
const LABELS: &str = "text_overlap_kicad10.kicad_sch";
const U1: &str = "f4efd464-4a35-4257-8991-7a46a28929dd";

#[path = "../sch_overlap_ratio_tests.rs"]
mod overlap_ratios;

mod annotations;
mod sheet_file;

struct Sheet {
    dir: tempfile::TempDir,
    path: PathBuf,
    handler: McpHandler,
}

impl Sheet {
    async fn new(name: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = copy_fixture(dir.path(), name);
        let handler = crate::test_handler(ServerConfig {
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Self { dir, path, handler }
    }

    fn configure(&self, name: &str) {
        self.set_project(json!({ "page_layout_descr_file": name }));
    }

    fn set_project(&self, schematic: Value) {
        let settings = json!({ "schematic": schematic });
        fs::write(self.path.with_extension("kicad_pro"), settings.to_string()).unwrap();
    }

    async fn setup(&self, tool: &str, mut arguments: Value) -> Value {
        arguments["schematic"] = json!(self.path);
        let result = served_call(&self.handler, tool, arguments).await;
        let body = body_of(&result);
        assert!(!result.is_error, "{tool}: {body}");
        body
    }

    async fn call(&self, path: &Path) -> CallToolResult {
        let before = snapshot(self.dir.path());
        let result = served_call(&self.handler, TOOL, json!({ "schematic": path })).await;
        assert_eq!(
            snapshot(self.dir.path()),
            before,
            "the check must not write project files"
        );
        result
    }

    async fn report(&self) -> Value {
        let result = self.call(&self.path).await;
        let body = body_of(&result);
        assert!(!result.is_error, "{body}");
        body
    }
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut entries = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            entries.extend(snapshot(&path));
            entries.insert(path, None);
        } else {
            let bytes = fs::read(&path).unwrap();
            entries.insert(path, Some(bytes));
        }
    }
    entries
}

fn copy_fixture(dir: &Path, name: &str) -> PathBuf {
    let source = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures")
        .join(name);
    let path = dir.join(source.file_name().unwrap());
    fs::copy(source, &path).unwrap();
    path
}

fn finding<'a>(body: &'a Value, uuid: &str) -> &'a Value {
    body["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["uuid"] == uuid)
        .unwrap_or_else(|| panic!("no finding for {uuid}: {body}"))
}

fn near(actual: &Value, expected: f64) {
    let actual = actual.as_f64().unwrap();
    assert!((actual - expected).abs() < 0.005, "{actual} vs {expected}");
}

fn assert_box(actual: &Value, expected: [f64; 4]) {
    for (axis, expected) in ["x_min", "y_min", "x_max", "y_max"]
        .into_iter()
        .zip(expected)
    {
        near(&actual[axis], expected);
    }
}

fn assert_complete(report: &Value, count: usize, fits: bool) {
    assert_eq!(report["measured_count"], count, "{report}");
    assert_eq!(report["coverage_complete"], true, "{report}");
    assert_eq!(report["unmeasured"], json!([]), "{report}");
    assert_eq!(report["fits"], fits, "{report}");
}

fn assert_unavailable(report: &Value, reason: &str) {
    assert_eq!(report["drawing_area_unavailable"], reason, "{report}");
    assert_eq!(report["drawing_area"], Value::Null);
    assert_eq!(report["findings"], json!([]));
    assert_eq!(report["coverage_complete"], false);
    assert_eq!(report["fits"], Value::Null);
}

// The coordinates and controls below come from the KiCad 10.0.8 plots in
// schematic_page_fit_kicad10.README.md. Exact finding counts exclude the controls.
#[tokio::test]
async fn portrait_notes_cross_the_frame_and_the_title_block_independently() {
    let sheet = Sheet::new(PORTRAIT).await;
    let body = sheet.report().await;
    assert_eq!(body["drawing_sheet"]["kind"], "builtin");
    assert_box(
        &body["drawing_area"]["frame"],
        [12.0, 12.0, 198.0072, 285.0022],
    );
    assert_box(
        &body["drawing_area"]["title_block"],
        [90.0072, 253.0022, 198.0072, 285.0022],
    );
    assert_complete(&body, 4, false);
    assert_eq!(body["findings"].as_array().unwrap().len(), 2, "{body}");
    let outside = finding(&body, "6b4afa8a-f208-4bc5-be79-f0e327405a78");
    near(&outside["frame_overflow_mm"]["left"], 0.6737);
    assert_eq!(outside["title_block_intrusion"], false);
    let intrusion = finding(&body, "193e18ce-df0a-41c3-b92c-b3084cf504de");
    assert_box(
        &intrusion["bounds"],
        [95.3263, 273.2403, 113.3189, 274.6627],
    );
    assert_eq!(intrusion["title_block_intrusion"], true);
    assert_eq!(
        intrusion["frame_overflow_mm"],
        json!({"left": 0.0, "top": 0.0, "right": 0.0, "bottom": 0.0})
    );
}

#[tokio::test]
async fn landscape_a3_checks_note_ink_and_wire_centrelines() {
    let sheet = Sheet::new("schematic_page_fit_a3_landscape_kicad10.kicad_sch").await;
    let body = sheet.report().await;
    assert_box(
        &body["drawing_area"]["frame"],
        [12.0, 12.0, 407.989, 285.0022],
    );
    assert_box(
        &body["drawing_area"]["title_block"],
        [299.989, 253.0022, 407.989, 285.0022],
    );
    assert_complete(&body, 7, false);
    assert_eq!(body["findings"].as_array().unwrap().len(), 4, "{body}");
    let right = finding(&body, "0dfce099-79ac-4a75-b8d0-bdf9cc031d70");
    near(&right["frame_overflow_mm"]["right"], 6.8418);
    assert_eq!(right["title_block_intrusion"], false);
    let down = finding(&body, "70552b90-0d7a-463d-aab2-0b27965da363");
    near(&down["frame_overflow_mm"]["bottom"], 4.5578);
    assert_eq!(down["title_block_intrusion"], false);
    let note = finding(&body, "a53e7b30-d36e-4ca9-83b2-df9fa2a6de3a");
    assert_eq!(note["title_block_intrusion"], true);
    let wire = finding(&body, "8cbfcdde-6cca-472f-bb33-c11c5f77c426");
    assert_eq!(wire["kind"], "wire");
    assert_eq!(wire["title_block_intrusion"], true);
    assert_eq!(sheet.report().await, body);
}

#[tokio::test]
async fn notes_that_only_conflict_with_the_custom_worksheet_fit_the_default() {
    let body = Sheet::new(CUSTOM).await.report().await;
    assert_eq!(body["drawing_sheet"]["kind"], "builtin");
    assert_complete(&body, 3, true);
}

async fn custom_geometry(configured: &str) {
    let sheet = Sheet::new(CUSTOM).await;
    copy_fixture(sheet.dir.path(), MARKED);
    sheet.configure(configured);
    let body = sheet.report().await;
    assert_eq!(body["drawing_sheet"]["kind"], "custom", "{body}");
    assert_eq!(body["drawing_sheet"]["configured_path"], configured);
    assert_box(
        &body["drawing_area"]["frame"],
        [17.0, 17.0, 280.0022, 193.0072],
    );
    assert_box(
        &body["drawing_area"]["title_block"],
        [132.0022, 155.0072, 280.0022, 193.0072],
    );
    assert_complete(&body, 3, false);
    assert_eq!(body["findings"].as_array().unwrap().len(), 2, "{body}");
    let left = finding(&body, "af49ab94-c590-447a-bc71-da303ed76d53");
    near(&left["frame_overflow_mm"]["left"], 2.6737);
    assert_eq!(left["title_block_intrusion"], false);
    let inside = finding(&body, "6c4ada6a-f488-4955-9317-fde3702de0a8");
    assert_eq!(inside["title_block_intrusion"], true);
}

#[tokio::test]
async fn bare_custom_worksheet_name_uses_project_geometry() {
    custom_geometry(MARKED).await;
}

#[tokio::test]
async fn kiprjmod_custom_worksheet_name_uses_project_geometry() {
    custom_geometry(&format!("${{KIPRJMOD}}/{MARKED}")).await;
}

#[tokio::test]
async fn an_unmarked_custom_title_block_is_not_guessed() {
    let sheet = Sheet::new(CUSTOM).await;
    copy_fixture(sheet.dir.path(), UNMARKED);
    sheet.configure(UNMARKED);
    let body = sheet.report().await;
    assert_eq!(body["drawing_sheet"]["kind"], "custom");
    assert_unavailable(&body, "unrecognized_title_block");
}

#[tokio::test]
async fn a_missing_custom_worksheet_does_not_fall_back() {
    let sheet = Sheet::new(CUSTOM).await;
    sheet.configure(MARKED);
    let body = sheet.report().await;
    assert_eq!(body["drawing_sheet"]["kind"], "unresolved");
    assert_eq!(body["drawing_sheet"]["reason"], "unresolved_worksheet_path");
    assert_eq!(body["drawing_sheet"]["configured_path"], MARKED);
    assert_unavailable(&body, "unresolved_worksheet_path");
}

#[tokio::test]
async fn a_child_uses_the_owning_projects_worksheet_not_its_own_directory() {
    let sheet = Sheet::new(COVERAGE).await;
    let nested = sheet.dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    let child = copy_fixture(&nested, CUSTOM);
    sheet
        .setup(
            "add_hierarchical_sheet",
            json!({
                "sheet_name": "Child", "sheet_file": format!("nested/{CUSTOM}"),
                "x": 50.8, "y": 30.48, "width": 25.4, "height": 15.24
            }),
        )
        .await;
    copy_fixture(sheet.dir.path(), MARKED);
    sheet.configure(&format!("${{KIPRJMOD}}\\{MARKED}"));
    let result = sheet.call(&child).await;
    let body = body_of(&result);
    assert!(!result.is_error, "{body}");
    assert_eq!(body["drawing_sheet"]["kind"], "custom");
    assert_complete(&body, 3, false);
    assert_eq!(body["findings"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn invalid_project_json_does_not_authorize_the_builtin_geometry() {
    let sheet = Sheet::new(CUSTOM).await;
    fs::write(sheet.path.with_extension("kicad_pro"), "{").unwrap();
    let body = sheet.report().await;
    assert_eq!(body["drawing_sheet"]["kind"], "unresolved");
    assert_unavailable(&body, "unreadable_project");
}

#[tokio::test]
async fn an_ordinary_symbol_label_and_no_connect_sheet_can_fit() {
    let body = Sheet::new(COVERAGE).await.report().await;
    assert_complete(&body, 4, true);
    assert_eq!(body["findings"], json!([]));
}

#[tokio::test]
async fn the_coverage_fixture_retains_its_legacy_answers() {
    // Observed through the same served tools on upstream main at fd58bfb1.
    let sheet = Sheet::new(COVERAGE).await;
    let pins = sheet
        .setup("get_schematic_pin_locations", json!({"reference": "R1"}))
        .await;
    assert_eq!(
        pins["pins"],
        json!([
            {"number": "1", "name": "", "unit": 1, "x": 101.6, "y": 85.09,
             "orientation_degrees": 90.0, "length_mm": 1.27},
            {"number": "2", "name": "", "unit": 1, "x": 101.6, "y": 92.71,
             "orientation_degrees": 270.0, "length_mm": 1.27}
        ])
    );
    for (pin, y, net) in [("1", 85.09, json!("SIG_A")), ("2", 92.71, Value::Null)] {
        let actual = sheet
            .setup(
                "get_pin_net_name",
                json!({"reference": "R1", "pin_number": pin}),
            )
            .await;
        assert_eq!(
            actual,
            json!({"reference": "R1", "pin": pin, "pin_x": 101.6, "pin_y": y, "net": net})
        );
    }
    let layout = sheet.setup("get_schematic_layout", json!({})).await;
    assert_eq!(layout["bounds_resolved"], 1);
    assert_eq!(layout["bounds_unresolved"], json!([]));
    assert_box(&layout["bounding_box"], [100.584, 85.09, 102.616, 92.71]);
    let overlaps = sheet.setup("check_schematic_overlaps", json!({})).await;
    assert!(legacy_overlaps(&overlaps).is_empty(), "{overlaps}");
    assert_eq!(overlaps["overlap_count"], 1, "{overlaps}");
    assert_eq!(overlaps["overlaps"][0]["type"], "field_own_body_overlap");
    assert_eq!(overlaps["overlaps"][0]["a"]["reference"], "R1");
    assert_eq!(overlaps["overlaps"][0]["a"]["field"], "Value");
    assert_eq!(overlaps["bounds_resolved"], 1);
    assert_eq!(overlaps["bounds_unresolved"], json!([]));
    assert_eq!(overlaps["pin_text_unresolved"], json!([]));
    assert_eq!(overlaps["field_own_overlap_unresolved"], json!([]));

    // Add positive witnesses for the legacy text and shape readers. Neither
    // crossing wire touches a pin or joins the named net.
    for [y1, y2] in [[86.36, 91.44], [74.93, 78.74]] {
        sheet
            .setup(
                "add_wire",
                json!({"x1": 104.14, "x2": 104.14, "y1": y1, "y2": y2}),
            )
            .await;
    }
    let overlaps = sheet.setup("check_schematic_overlaps", json!({})).await;
    let rows = legacy_overlaps(&overlaps);
    assert_eq!(rows.len(), 2, "{overlaps}");
    let field = rows
        .iter()
        .find(|row| row["type"] == "wire_field_overlap")
        .unwrap();
    assert_eq!(field["b"]["reference"], "R1");
    assert_eq!(field["b"]["field"], "Reference");
    assert_box(
        &field["bounds_b"],
        [102.865401, 87.825943, 104.287801, 89.913581],
    );
    let label = rows
        .iter()
        .find(|row| row["type"] == "wire_label_overlap")
        .unwrap();
    assert_eq!(label["b"]["net"], "SIG_A");
    assert_box(
        &label["bounds_b"],
        [101.865968, 76.881201, 106.795987, 78.424554],
    );

    sheet
        .setup(
            "add_schematic_shapes",
            json!({"shapes": [
                {"type":"rect", "start":{"x":10.16,"y":30.48}, "end":{"x":20.32,"y":40.64}},
                {"type":"poly", "points":[{"x":50.8,"y":10.16},{"x":50.8,"y":20.32},{"x":60.96,"y":20.32}]}
            ]}),
        )
        .await;
    let shapes = sheet.setup("list_schematic_shapes", json!({})).await;
    assert_eq!(shapes["count"], 2, "{shapes}");
    assert_eq!(shapes["shapes"][0]["type"], "rect");
    assert_eq!(shapes["shapes"][0]["start"], json!({"x":10.16,"y":30.48}));
    assert_eq!(shapes["shapes"][0]["end"], json!({"x":20.32,"y":40.64}));
    assert_eq!(shapes["shapes"][1]["type"], "poly");
    assert_eq!(
        shapes["shapes"][1]["points"],
        json!([{"x":50.8,"y":10.16},{"x":50.8,"y":20.32},{"x":60.96,"y":20.32}])
    );
}

#[test]
fn label_fields_follow_only_global_label_offsets() {
    let offset = Ok((1.5, 0.3));
    assert_eq!(label_field_offset(LabelKind::GlobalLabel, offset), offset);
    assert_eq!(
        label_field_offset(LabelKind::NetLabel, offset),
        Ok((0.0, 0.0))
    );
    assert_eq!(
        label_field_offset(LabelKind::HierarchicalLabel, offset),
        Ok((0.0, 0.0))
    );
}

#[tokio::test]
async fn a_missing_schematic_is_a_file_error_not_a_clear_verdict() {
    let sheet = Sheet::new(COVERAGE).await;
    let result = sheet
        .call(&sheet.dir.path().join("missing.kicad_sch"))
        .await;
    let body = body_of(&result);
    assert!(result.is_error);
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert!(body.get("fits").is_none());
}

const R7: &str = "dbc7d674-eca6-4b2e-ac5e-602a6ec1f246";

/// The sheet `multichannel_mixer` places four times, as R7, R18, R29 and R40.
async fn channel_strip() -> Sheet {
    let mut sheet = Sheet::new("multichannel_channel_strip.kicad_sch").await;
    let channel = sheet.dir.path().join("channel_strip.kicad_sch");
    fs::rename(&sheet.path, &channel).unwrap();
    sheet.path = channel;
    copy_fixture(sheet.dir.path(), "multichannel_mixer.kicad_sch");
    copy_fixture(sheet.dir.path(), "multichannel_mixer.kicad_pro");
    sheet
}

/// The path of the CH2 placement, which shows R18.
const CH2: &str = "/203cc2bf-f6fc-43f5-9a16-6804dfef98e8/28f12a69-adb8-432e-b16f-23450e62f642";

fn instance_record(path: &str, reference: &str) -> String {
    format!(
        "\t\t\t\t(path \"{path}\"\n\t\t\t\t\t(reference \"{reference}\")\n\
         \t\t\t\t\t(unit 1)\n\t\t\t\t)\n"
    )
}

/// The reasons `uuid` is listed under in `unmeasured`.
fn missing_reasons(body: &Value, uuid: &str) -> Vec<Value> {
    let rows = body["unmeasured"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|row| row["uuid"] == uuid)
        .unwrap_or_else(|| panic!("{uuid} is measured in full: {body}"));
    match row["reasons"].as_array() {
        Some(reasons) => reasons.clone(),
        None => vec![row["reason"].clone()],
    }
}

/// Every expected distance is from KiCad's plots of the four placements, recorded
/// in the fixture README.
#[tokio::test]
async fn a_reused_sheet_is_checked_with_the_reference_of_every_placement() {
    let sheet = channel_strip().await;
    let body = sheet.report().await;
    assert_eq!(body["fits"], true, "{body}");
    assert_eq!(body["unmeasured"], json!([]), "{body}");

    // At this place only the saved R7 fits: R18, R29 and R40 are wider.
    let on_frame = json!({"reference": "R7", "field_placements": {
        "Reference": {"x": 13.3, "y": 100.0}
    }});
    sheet.setup("edit_schematic_component", on_frame).await;
    let body = sheet.report().await;
    assert_eq!(body["unmeasured"], json!([]), "{body}");
    assert_eq!(body["findings"].as_array().unwrap().len(), 1, "{body}");
    near(&finding(&body, R7)["frame_overflow_mm"]["left"], 0.3184);

    let source = fs::read_to_string(&sheet.path).unwrap();
    let source = source.replace("\r\n", "\n");
    let r18 = instance_record(CH2, "R18");
    let (before, after) = source.split_once(&r18).unwrap();
    let project = "\t\t\t(project \"multichannel_mixer\"\n";
    let before = before.strip_suffix(project).unwrap();
    // `records` for CH2, after another project's `other`.
    let save = |other: &str, records: &str| {
        let other = format!("\t\t\t(project \"dupa\"\n{other}\t\t\t)\n");
        let text = format!("{before}{other}{project}{records}{after}");
        fs::write(&sheet.path, text).unwrap();
    };

    // KiCad ignores a record for a path the sheet isn't placed at.
    let elsewhere = "/11111111-2222-4333-8444-555555555555";
    save(&instance_record(elsewhere, "R1234567"), &r18);
    let body = sheet.report().await;
    assert_eq!(body["unmeasured"], json!([]), "{body}");
    near(&finding(&body, R7)["frame_overflow_mm"]["left"], 0.3184);

    // The path alone picks the record, whatever project it is listed under.
    save(&instance_record(CH2, "R99999"), "");
    let body = sheet.report().await;
    assert_eq!(body["unmeasured"], json!([]), "{body}");
    near(&finding(&body, R7)["frame_overflow_mm"]["left"], 2.1326);

    // One placement without a usable record: what it shows is not known.
    let elsewhere = instance_record(elsewhere, "R7");
    for (other, records) in [
        (elsewhere.clone(), String::new()),
        (elsewhere, instance_record(CH2, "")),
        (instance_record(CH2, "R99999"), r18.clone()),
    ] {
        save(&other, &records);
        let body = sheet.report().await;
        assert_eq!(
            missing_reasons(&body, R7),
            [json!("per_instance_reference_not_measured")],
            "{body}"
        );
        assert_eq!(body["fits"], Value::Null, "{body}");
    }
}

/// Only CH2 shows unit B here, whose suffix reaches past the frame in KiCad's plot.
#[tokio::test]
async fn a_reused_sheet_is_checked_with_the_unit_suffix_of_every_placement() {
    let sheet = channel_strip().await;
    let on_frame = json!({"reference": "IC2", "unit": 1, "field_placements": {
        "Reference": {"x": 13.9, "y": 100.0}
    }});
    sheet.setup("edit_schematic_component", on_frame).await;
    assert_eq!(sheet.report().await["fits"], true);

    let source = fs::read_to_string(&sheet.path).unwrap();
    let source = source.replace("\r\n", "\n");
    let unit_a = instance_record(CH2, "IC3");
    assert_eq!(source.matches(&unit_a).count(), 1);
    let unit_b = unit_a.replace("(unit 1)", "(unit 2)");
    let source = source.replace(&unit_a, &unit_b);
    // Then CH3 gets the widest text, with unit A's suffix.
    let ch3 = CH2.replace(
        "28f12a69-adb8-432e-b16f-23450e62f642",
        "b924e033-d20d-4b7d-8c8a-6be6c11f2802",
    );
    let ic4 = instance_record(&ch3, "IC4");
    assert_eq!(source.matches(&ic4).count(), 1);
    let wide = source.replace(&ic4, &instance_record(&ch3, "IC44444"));
    for (source, left) in [(source, 0.0510), (wide, 2.3793)] {
        fs::write(&sheet.path, source).unwrap();
        let body = sheet.report().await;
        assert_eq!(body["unmeasured"], json!([]), "{body}");
        assert_eq!(body["findings"].as_array().unwrap().len(), 1, "{body}");
        near(&body["findings"][0]["frame_overflow_mm"]["left"], left);
    }
}

/// Block-order previews read connections from the saved Reference and unit.
#[tokio::test]
async fn block_order_previews_refuse_symbols_shown_differently_from_the_saved_one() {
    let refusal = |sheet: &Sheet, reference: &str| {
        let (_, tree) = read_schematic(&sheet.path).unwrap();
        let library = tree.find("lib_symbols").unwrap().find_all("symbol");
        let symbols = tree.find_all("symbol");
        let symbol = symbols
            .iter()
            .find(|symbol| symbol.property_value("Reference") == Some(reference))
            .unwrap();
        let page = SheetBounds::new(&sheet.path, &tree).unwrap();
        page.item(symbol, &library).unwrap_err()
    };
    let strip = channel_strip().await;
    assert_eq!(refusal(&strip, "R7"), "per_instance_reference_not_measured");

    let sheet = Sheet::new(DNP).await;
    let source = fs::read_to_string(&sheet.path).unwrap();
    let unit_2 = R1_RECORD.replace("(unit 1)", "(unit 2)");
    fs::write(&sheet.path, source.replace(R1_RECORD, &unit_2)).unwrap();
    assert_eq!(refusal(&sheet, "R1"), "per_instance_unit_not_measured");

    // A record for a path the sheet isn't placed at leaves only the DNP refusal.
    let elsewhere = format!("{R1_RECORD}) (path \"/elsewhere\" (reference \"R9\") (unit 2)");
    fs::write(&sheet.path, source.replace(R1_RECORD, &elsewhere)).unwrap();
    assert_eq!(refusal(&sheet, "R1"), "dnp_marker_not_measured");
}

/// R1's only instance record in `DNP`, from its Reference on.
const R1_RECORD: &str = "(reference \"R1\")\n\t\t\t\t\t(unit 1)";

/// The record decides the unit too. KiCad draws R1 as unit 2 without its pins, so
/// the X over it is smaller.
#[tokio::test]
async fn a_symbol_is_drawn_as_the_unit_in_its_instance_record() {
    let sheet = Sheet::new(DNP).await;
    let region = json!({
        "include": "all", "x1": 44, "y1": 44, "x2": 65, "y2": 58, "dx": -38.9, "dy": 0.0
    });
    sheet.setup("move_region", region).await;
    let source = fs::read_to_string(&sheet.path).unwrap();
    assert_eq!(source.matches(R1_RECORD).count(), 1);
    let unit_2 = source.replace(R1_RECORD, &R1_RECORD.replace("(unit 1)", "(unit 2)"));
    // The X's corners in KiCad's plot, widened by half its line.
    for (source, left, y) in [
        (source, 1.9288, [46.9138, 54.6862]),
        (unit_2, 1.4716, [47.9044, 53.6956]),
    ] {
        fs::write(&sheet.path, source).unwrap();
        let body = sheet.report().await;
        assert_complete(&body, 11, false);
        let row = &body["findings"][0];
        near(&row["frame_overflow_mm"]["left"], left);
        near(&row["bounds"]["y_min"], y[0]);
        near(&row["bounds"]["y_max"], y[1]);
    }
}

#[tokio::test]
async fn no_connect_ink_can_overflow_even_when_its_anchor_fits() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup("add_no_connect", json!({"x": 12.5, "y": 30.48}))
        .await;
    let body = sheet.report().await;
    assert_complete(&body, 5, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["kind"], "no_connect");
    near(&rows[0]["frame_overflow_mm"]["left"], 0.1858);
}

#[tokio::test]
async fn sheet_name_can_cross_the_frame_without_the_sheet_box_crossing() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup(
            "add_hierarchical_sheet",
            json!({
                "sheet_name": "Controller", "sheet_file": "child.kicad_sch",
                "x": 50.8, "y": 12.7, "width": 25.4, "height": 15.24
            }),
        )
        .await;
    let body = sheet.report().await;
    assert_eq!(body["fits"], false, "{body}");
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["kind"], "sheet");
    near(&rows[0]["frame_overflow_mm"]["top"], 1.4447);
    sheet
        .setup(
            "edit_sheet",
            json!({"sheet_name": "Controller", "hide_name": true}),
        )
        .await;
    assert_complete(&sheet.report().await, 5, true);
}

#[tokio::test]
async fn a_bus_entry_stroke_can_overflow_while_its_segment_fits() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup("add_bus_entry", json!({"x": 12.05, "y": 30.48}))
        .await;
    let body = sheet.report().await;
    assert_complete(&body, 5, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["kind"], "bus_entry");
    near(&rows[0]["frame_overflow_mm"]["left"], 0.0262);
}

#[tokio::test]
async fn a_circles_bounding_box_can_reach_the_title_block_without_any_ink_there() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup(
            "add_schematic_shapes",
            json!({"shapes": [{
                "type": "circle", "center": {"x": 175.0022, "y": 164.0072},
                "radius_mm": 2.5,
            }]}),
        )
        .await;
    let body = sheet.report().await;
    assert_complete(&body, 5, true);
    assert_eq!(body["findings"], json!([]));
}

// KiCad 10.0.9 plots in schematic_page_fit_kicad10.README.md.
#[tokio::test]
async fn inverted_pin_ink_at_the_title_corner_and_frame() {
    for (dx, dy, intrusion, right) in [
        (-18.49, 64.0, true, 0.0),
        (-18.58, 64.0, false, 0.0),
        (87.63, 0.0, false, 0.824),
    ] {
        let sheet = Sheet::new(GATE).await;
        copy_fixture(sheet.dir.path(), "wire_end_junctions_child.kicad_sch");
        let moved = sheet
            .setup(
                "move_region",
                json!({"include":"all", "x1":180, "y1":90, "x2":200, "y2":115, "dx":dx, "dy":dy}),
            )
            .await;
        assert_eq!(moved["moved"], json!(["U1"]));
        let body = sheet.report().await;
        let fits = !intrusion && right == 0.0;
        assert_complete(&body, 5, fits);
        assert_eq!(
            body["findings"].as_array().unwrap().len(),
            usize::from(!fits)
        );
        if !fits {
            let gate = finding(&body, U1);
            assert_eq!(gate["title_block_intrusion"], intrusion);
            assert_eq!(
                gate["frame_overflow_mm"],
                json!({"left":0.0,"right":right,"top":0.0,"bottom":0.0})
            );
        }
    }
}

#[tokio::test]
async fn pin_decoration_coverage_stays_specific_to_page_fit_and_default_settings() {
    let sheet = Sheet::new(GATE).await;
    copy_fixture(sheet.dir.path(), "wire_end_junctions_child.kicad_sch");
    assert_complete(&sheet.report().await, 5, true);
    let (_, tree) = read_schematic(&sheet.path).unwrap();
    let library = tree.find("lib_symbols").unwrap().find_all("symbol");
    let gate = tree
        .find_all("symbol")
        .into_iter()
        .find(|s| s.find_str("uuid") == Some(U1))
        .unwrap();
    let page = SheetBounds::new(&sheet.path, &tree).unwrap();
    let missing = "pin_decoration_not_measured";
    assert_eq!(page.item(gate, &library).unwrap_err(), missing);

    let instance = symbol_instance(gate).unwrap();
    let lib = find_lib_symbol(&library, &instance).unwrap();
    let mut pin = copperpour_sexp::schematic::extract_lib_pins_for_unit(lib, 1)
        .into_iter()
        .find(|pin| pin.number == "3")
        .unwrap();
    let measure = |pin: &LibPin, shape, drawing| {
        let project = json!({"schematic":{"drawing":drawing}});
        let plot = PlotSettings::from_project(project.as_object().unwrap());
        let mut measured = Measurement::default();
        // A rectangle wholly inside the plotted ring must not hit a full-length stem.
        let hole = SymbolBounds::spanning((194.9, 101.55), (195.0, 101.65));
        let result = measured.include_pin(pin, Some(shape), instance.pin_transform(), &plot, hole);
        (result, measured.intrudes)
    };
    assert_eq!(
        measure(&pin, "inverted", json!({"pin_symbol_size":25})),
        (Ok(()), false)
    );
    let custom = [
        json!({"pin_symbol_size":30}),
        json!({"default_line_thickness":8}),
    ];
    for drawing in &custom {
        for shape in ["inverted", "clock"] {
            assert_eq!(measure(&pin, shape, drawing.clone()).0, Err(missing));
        }
    }
    assert_eq!(measure(&pin, "unknown", json!({})).0, Err(missing));
    pin.electrical_type = "no_connect".into();
    for drawing in custom {
        assert_eq!(measure(&pin, "line", drawing).0, Err(missing));
    }
}

// Centreline extents from the pin's tip: nearest and farthest along the pin, then lowest
// and highest sheet y of a horizontal pin or sheet x of a vertical one. KiCad 10.0.9 plots
// in schematic_page_fit_kicad10.README.md.
const PIN_INK: [(&str, [f64; 4]); 9] = [
    ("inverted", [0.0, 3.81, -0.635, 0.635]),
    ("clock", [0.0, 5.08, -0.635, 0.635]),
    ("inverted_clock", [0.0, 5.08, -0.635, 0.635]),
    ("input_low", [0.0, 3.81, -1.27, 0.0]),
    ("clock_low", [0.0, 5.08, -1.27, 0.635]),
    ("output_low", [0.0, 3.81, -1.27, 0.0]),
    ("edge_clock_high", [0.0, 3.81, -0.635, 0.635]),
    ("non_logic", [0.0, 4.445, -0.635, 0.635]),
    ("line", [-0.381, 3.81, -0.381, 0.381]),
];

/// Every pin of the shapes sheet as (reference, shape, pin, transform).
fn placed_shapes() -> Vec<(String, String, LibPin, PinTransform)> {
    let dir = tempfile::tempdir().unwrap();
    let (_, tree) = read_schematic(&copy_fixture(dir.path(), PIN_SHAPES)).unwrap();
    let library = tree.find("lib_symbols").unwrap().find_all("symbol");
    let mut placed = Vec::new();
    for symbol in tree.find_all("symbol") {
        let instance = symbol_instance(symbol).unwrap();
        let lib = find_lib_symbol(&library, &instance).unwrap();
        for node in copperpour_sexp::schematic::lib_pin_nodes_for_body_style(lib, 1, 1) {
            placed.push((
                instance.reference.clone(),
                node.get(2).and_then(SexpNode::as_str).unwrap().to_owned(),
                parse_lib_pin(node).unwrap(),
                instance.pin_transform(),
            ));
        }
    }
    placed
}

fn measure_shape(
    pin: &LibPin,
    shape: &str,
    transform: PinTransform,
    title: SymbolBounds,
) -> Measurement {
    let mut measured = Measurement::default();
    measured
        .include_pin(pin, Some(shape), transform, &PlotSettings::default(), title)
        .unwrap();
    measured
}

#[test]
fn every_pin_decoration_matches_the_kicad_plot_in_each_orientation() {
    let nowhere = SymbolBounds::spanning((-9.0, -9.0), (-8.0, -8.0));
    let placed = placed_shapes();
    assert_eq!(placed.len(), 45);
    for (reference, shape, pin, transform) in placed {
        let [near, far, low, high] = PIN_INK.iter().find(|row| row.0 == shape).unwrap().1;
        // U5 is U1 mirrored about x. KiCad draws its pins like U1's.
        let ink = match reference.as_str() {
            "U1" | "U5" => [near, low, far, high],
            "U2" => [low, -far, high, -near],
            "U3" => [-far, low, -near, high],
            "U4" => [low, near, high, far],
            other => panic!("unexpected symbol {other}"),
        };
        let bounds = measure_shape(&pin, &shape, transform, nowhere)
            .bounds
            .unwrap();
        let tip = transform_pin(pin.local_x, pin.local_y, transform);
        // Half of the plotted 0.1524 mm stroke.
        let expected = [
            tip.0 + ink[0] - 0.0762,
            tip.1 + ink[1] - 0.0762,
            tip.0 + ink[2] + 0.0762,
            tip.1 + ink[3] + 0.0762,
        ];
        let actual = [bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y];
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 1e-3,
                "{reference} {shape}: {actual} vs {expected}"
            );
        }
    }
}

// Points relative to the tip of a pin drawn to the right (U1), read from the same plot.
#[test]
fn pin_decorations_are_strokes_with_empty_space_between_them() {
    let shapes = [
        ("inverted", vec![(3.175, -0.635)], vec![(3.175, 0.0)]),
        (
            "clock",
            vec![(4.445, 0.3175), (4.445, -0.3175)],
            vec![(4.2, 0.0)],
        ),
        (
            "inverted_clock",
            vec![(3.175, -0.635), (4.445, 0.3175), (4.445, -0.3175)],
            vec![(3.175, 0.0), (4.2, 0.0)],
        ),
        (
            "input_low",
            vec![(2.54, -0.635), (3.175, -0.635)],
            vec![(2.9, -0.35), (3.6, -1.0), (2.54, 0.635)],
        ),
        (
            "clock_low",
            vec![(2.54, -0.635), (3.175, -0.635), (4.445, 0.3175)],
            vec![(2.9, -0.35), (4.2, 0.0)],
        ),
        (
            "output_low",
            vec![(3.175, -0.635)],
            vec![(2.7, -0.9), (3.6, -0.4), (3.175, 0.635)],
        ),
        (
            "edge_clock_high",
            vec![(3.175, 0.3175), (3.175, -0.3175)],
            vec![(3.5, 0.0), (3.81, 0.0)],
        ),
        (
            "non_logic",
            vec![(3.5, -0.31), (4.12, 0.31), (4.12, -0.31), (3.5, 0.31)],
            vec![(4.2, 0.0), (3.81, 0.4)],
        ),
        (
            "line",
            vec![(-0.2, -0.2), (0.2, 0.2), (0.2, -0.2), (-0.2, 0.2)],
            vec![(-0.25, 0.0), (0.0, 0.25)],
        ),
    ];
    let placed = placed_shapes();
    for (shape, ink, empty) in shapes {
        let (_, _, pin, transform) = placed
            .iter()
            .find(|(reference, name, ..)| reference == "U1" && name == shape)
            .unwrap();
        let tip = transform_pin(pin.local_x, pin.local_y, *transform);
        let probes = ink
            .into_iter()
            .map(|p| (p, true))
            .chain(empty.into_iter().map(|p| (p, false)));
        for ((dx, dy), drawn) in probes {
            let (x, y) = (tip.0 + dx, tip.1 + dy);
            let probe = SymbolBounds::spanning((x - 0.02, y - 0.02), (x + 0.02, y + 0.02));
            let measured = measure_shape(pin, shape, *transform, probe);
            assert_eq!(measured.intrudes, drawn, "{shape} at ({dx}, {dy})");
        }
    }
}

#[tokio::test]
async fn decorated_and_no_connect_pins_reach_a_verdict_and_can_overflow_the_frame() {
    let sheet = Sheet::new(PIN_SHAPES).await;
    assert_complete(&sheet.report().await, 5, true);
    // Only the no-connect X of U1 crosses the left frame at x = 12.
    sheet
        .setup(
            "move_region",
            json!({"include":"all", "x1":40, "y1":25, "x2":62, "y2":76, "dx":-32.26, "dy":0}),
        )
        .await;
    let body = sheet.report().await;
    assert_complete(&body, 5, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title_block_intrusion"], false);
    near(&rows[0]["frame_overflow_mm"]["left"], 0.2672);
}

#[tokio::test]
async fn a_dashed_outline_does_not_prove_an_intrusion_at_the_title_block() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup(
            "add_schematic_shapes",
            json!({"shapes":[{
                "type":"line", "stroke_type":"dash",
                "start":{"x":170.0,"y":170.0}, "end":{"x":182.0,"y":170.0}
            }]}),
        )
        .await;
    let body = sheet.report().await;
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert_eq!(body["findings"], json!([]), "{body}");
    assert_eq!(
        body["unmeasured"][0]["reason"],
        "patterned_geometry_not_measured"
    );
}

/// The symbol's reasons and its overflow over the left and right edge of an A4 frame.
fn measure_built(lib: &str, symbol: &str, sheet_paths: &[&str]) -> (Vec<&'static str>, f64, f64) {
    let (lib, symbol) = (parse_sexp(lib).unwrap(), parse_sexp(symbol).unwrap());
    let area = DrawingArea::builtin((297.0, 210.0)).unwrap();
    let mut measured = Measurement {
        frame: area.frame,
        ..Default::default()
    };
    let plot = PlotSettings {
        sheet_paths: sheet_paths.iter().map(|path| path.to_string()).collect(),
        ..Default::default()
    };
    let title = from_bbox(area.title_block);
    measure_symbol(&symbol, &[&lib], title, &plot, &mut measured).unwrap();
    let [left, _, right, _] = frame_overflow(measured.bounds.unwrap(), area.frame);
    (measured.missing, left, right)
}

#[test]
fn a_mismatched_unit_keeps_violations_from_common_graphics() {
    let lib = r#"(symbol "Test:U"
        (symbol "U_0_1" (rectangle (start -1 1) (end 1 -1)))
        (symbol "U_1_1" (rectangle (start 200 1) (end 500 -1))))"#;
    let symbol = r#"(symbol (lib_id "Test:U") (at 12.5 25 0) (unit 1)
        (property "Reference" "U1" (hide yes))
        (instances (project "p" (path "/root" (reference "U1") (unit 2)))))"#;
    let (missing, left, right) = measure_built(lib, symbol, &[]);
    assert_eq!(missing, ["per_instance_unit_not_measured"]);
    assert!((left - 0.5762).abs() < 1e-6);
    assert_eq!(right, 0.0, "must exclude the wrong unit's artwork");
}

#[test]
fn the_saved_reference_stands_in_for_a_record_only_when_nothing_disagrees() {
    let lib = r#"(symbol "Test:U" (symbol "U_1_1" (rectangle (start -1 1) (end 1 -1))))"#;
    let missing = |reference: &str, sheet_paths: &[&str]| {
        let symbol = format!(
            r#"(symbol (lib_id "Test:U") (at 25 25 0) (unit 1)
            (property "Reference" "U1" (hide yes))
            (instances (project "p" (path "/a" (reference "{reference}") (unit 1)))))"#
        );
        measure_built(lib, &symbol, sheet_paths).0
    };
    let unknown = ["per_instance_reference_not_measured"];
    assert!(missing("U1", &["/b"]).is_empty());
    assert_eq!(missing("U2", &["/b"]), unknown);
    assert_eq!(missing("U1", &["/a", "/b"]), unknown);
}

#[test]
fn a_symbol_with_a_different_unit_in_each_placement_is_checked_as_every_unit() {
    let lib = r#"(symbol "Test:U"
        (symbol "U_1_1" (rectangle (start -20 1) (end 1 -1)))
        (symbol "U_2_1" (rectangle (start -1 1) (end 300 -1))))"#;
    let symbol = r#"(symbol (lib_id "Test:U") (at 25 25 0) (unit 1)
        (property "Reference" "U1" (hide yes))
        (instances (project "p"
            (path "/root/a" (reference "U1") (unit 1))
            (path "/root/b" (reference "U1") (unit 2)))))"#;
    let (missing, left, right) = measure_built(lib, symbol, &["/root/a", "/root/b"]);
    assert!(missing.is_empty(), "{missing:?}");
    assert!(left > 0.0, "unit 1 crosses the left edge");
    assert!(right > 0.0, "unit 2 crosses the right edge");
}

#[tokio::test]
async fn a_hierarchical_flag_can_overflow_even_when_its_text_is_unmeasured() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup(
            "add_schematic_net_label",
            json!({
                "net": "${ALIAS}", "label_type": "hierarchical_label",
                "x": 12.7, "y": 30.48, "rotation": 180.0
            }),
        )
        .await;
    let body = sheet.report().await;
    assert_eq!(body["fits"], false, "{body}");
    assert_eq!(body["coverage_complete"], false);
    let missing = body["unmeasured"].as_array().unwrap();
    let findings = body["findings"].as_array().unwrap();
    assert_eq!(missing.len(), 1, "{body}");
    assert_eq!(findings.len(), 1, "{body}");
    assert_eq!(missing[0]["reason"], "unresolved_text_variable");
    assert_eq!(missing[0]["uuid"], findings[0]["uuid"]);
    near(&findings[0]["frame_overflow_mm"]["left"], 0.6462);
}

#[tokio::test]
async fn a_nonnative_overbar_offset_is_measured_against_the_frame() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup(
            "add_schematic_net_label",
            json!({
                "net": "~{SIGNAL}", "x": 50.8, "y": 14.0
            }),
        )
        .await;
    let at_default = sheet.report().await;
    assert_eq!(at_default["fits"], false, "{at_default}");
    assert_eq!(at_default["unmeasured"], json!([]), "{at_default}");
    let default_top = at_default["findings"][0]["frame_overflow_mm"]["top"]
        .as_f64()
        .unwrap();
    // KiCad 10.0.9 SVG: ~{SIGNAL} at (50.8, 14.0) reaches y = 11.7885 at 1.23
    // and y = 10.8106 at 2.0 (top frame at 12.0).
    near(&json!(default_top), 0.2115);
    fs::write(
        sheet.path.with_extension("kicad_pro"),
        json!({"schematic":{"drawing":{"overbar_offset_ratio": 2.0}}}).to_string(),
    )
    .unwrap();
    let body = sheet.report().await;
    assert_complete(&body, 5, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    near(&rows[0]["frame_overflow_mm"]["top"], 1.1894);
}

#[tokio::test]
async fn project_junction_size_can_make_a_dot_cross_the_frame() {
    let sheet = Sheet::new(COVERAGE).await;
    sheet
        .setup("add_junction", json!({"x": 12.7, "y": 30.48}))
        .await;
    assert_complete(&sheet.report().await, 5, true);
    fs::write(
        sheet.path.with_extension("kicad_pro"),
        json!({"schematic":{"drawing":{"junction_size_choice": 5}}}).to_string(),
    )
    .unwrap();
    let body = sheet.report().await;
    assert_complete(&body, 5, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["kind"], "junction");
    near(&rows[0]["frame_overflow_mm"]["left"], 0.2144);
}

#[tokio::test]
async fn unsupported_notes_prevent_an_unqualified_clear_verdict() {
    let sheet = Sheet::new("schematic_note_bounds_kicad10.kicad_sch").await;
    let body = sheet.report().await;
    assert_eq!(body["findings"], json!([]), "{body}");
    assert_eq!(body["coverage_complete"], false);
    assert_eq!(body["fits"], Value::Null);
    let missed = body["unmeasured"].as_array().unwrap();
    assert_eq!(missed.len(), 4, "{body}");
    assert!(
        missed
            .iter()
            .any(|item| item["reason"] == "unresolved_text_variable")
    );
}

#[tokio::test]
async fn a_confirmed_overflow_still_fails_with_unmeasured_items() {
    let sheet = Sheet::new("schematic_note_bounds_kicad10.kicad_sch").await;
    let added = served_call(
        &sheet.handler,
        "add_schematic_shapes",
        json!({
            "schematic": sheet.path,
            "shapes": [
                {"type":"rect", "start":{"x":10.16,"y":30.48}, "end":{"x":20.32,"y":40.64}}
            ]
        }),
    )
    .await;
    assert!(!added.is_error, "{}", body_of(&added));
    let body = sheet.report().await;
    assert_eq!(body["fits"], false, "{body}");
    assert_eq!(body["coverage_complete"], false);
    assert_eq!(body["unmeasured"].as_array().unwrap().len(), 4);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["kind"], "rectangle");
    near(&rows[0]["frame_overflow_mm"]["left"], 1.9162);
}

#[tokio::test]
async fn rectangle_and_polyline_from_the_shape_writer_can_cross_the_frame() {
    let sheet = Sheet::new(COVERAGE).await;
    let added = served_call(&sheet.handler, "add_schematic_shapes", json!({
        "schematic": sheet.path,
        "shapes": [
            {"type":"rect", "start":{"x":10.16,"y":30.48}, "end":{"x":20.32,"y":40.64}},
            {"type":"poly", "points":[{"x":50.8,"y":10.16},{"x":50.8,"y":20.32},{"x":60.96,"y":20.32}]}
        ]
    })).await;
    assert!(!added.is_error, "{}", body_of(&added));
    let body = sheet.report().await;
    assert_complete(&body, 6, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{body}");
    for (tag, side) in [("rectangle", "left"), ("polyline", "top")] {
        let item = rows
            .iter()
            .find(|item| item["kind"] == tag)
            .unwrap_or_else(|| panic!("{tag}: {body}"));
        near(&item["frame_overflow_mm"][side], 1.9162);
        assert_eq!(item["title_block_intrusion"], false);
    }
}

#[tokio::test]
async fn a_non_schematic_file_does_not_get_a_verdict() {
    let sheet = Sheet::new(CUSTOM).await;
    let result = sheet.call(&copy_fixture(sheet.dir.path(), MARKED)).await;
    let body = body_of(&result);
    assert!(result.is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "schematic");
    assert!(body.get("fits").is_none());
}

#[tokio::test]
async fn a_malformed_s_expression_does_not_get_a_verdict() {
    let sheet = Sheet::new(CUSTOM).await;
    let invalid = sheet.dir.path().join("truncated.txt");
    fs::write(&invalid, "(kicad_sch").unwrap();
    let result = sheet.call(&invalid).await;
    let body = body_of(&result);
    assert!(result.is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "schematic");
    assert!(body.get("fits").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn a_schematic_alias_does_not_hide_its_project_worksheet() {
    let sheet = Sheet::new(CUSTOM).await;
    copy_fixture(sheet.dir.path(), MARKED);
    sheet.configure(MARKED);
    let other = tempfile::tempdir().unwrap();
    let alias = other.path().join("alias.kicad_sch");
    std::os::unix::fs::symlink(&sheet.path, &alias).unwrap();
    let result = sheet.call(&alias).await;
    let body = body_of(&result);
    assert!(!result.is_error, "{body}");
    assert_eq!(body["drawing_sheet"]["kind"], "custom");
    assert_complete(&body, 3, false);
    assert_eq!(body["findings"].as_array().unwrap().len(), 2, "{body}");
    assert_eq!(fs::read_link(&alias).unwrap(), sheet.path);
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 1);
}

#[tokio::test]
async fn library_symbol_graphic_text_is_measured_in_page_fit() {
    // Minimal KiCad 10 sheet with a library symbol carrying vertical graphic
    // text stored in tenths of a degree (same shape as RF_Module:ESP32-S3-WROOM-1).
    let make = |sym_x: f64, sym_y: f64, extra: &str| {
        format!(
            r#"(kicad_sch
  (version 20250114)
  (generator "eeschema")
  (generator_version "10.0")
  (uuid "00000000-0000-0000-0000-000000000001")
  (paper "A4")
  (lib_symbols
    (symbol "Test:Mod"
      (in_bom yes) (on_board yes)
      (property "Reference" "U" (at 0 10 0) (effects (font (size 1.27 1.27))))
      (property "Value" "Mod" (at 0 -10 0) (effects (font (size 1.27 1.27))))
      (symbol "Mod_0_1"
        (rectangle (start -5.08 5.08) (end 5.08 -5.08) (stroke (width 0.254) (type default)) (fill (type background)))
        (text "PSRAM" (at 2.54 1.27 900) (effects (font (size 1.27 1.27))))
        {extra}
      )
    )
  )
  (symbol (lib_id "Test:Mod") (at {sym_x} {sym_y} 0) (unit 1) (in_bom yes) (on_board yes) (uuid "00000000-0000-0000-0000-000000000010")
    (property "Reference" "U1" (at {sym_x} 38.1 0) (effects (font (size 1.27 1.27))))
    (property "Value" "Mod" (at {sym_x} 63.5 0) (effects (font (size 1.27 1.27))))
  )
)"#
        )
    };

    let sheet = Sheet::new(CUSTOM).await;
    // 1. Inside frame: fits is true with complete coverage (previously fits: null).
    let clear_path = sheet.dir.path().join("lib_text_clear.kicad_sch");
    fs::write(&clear_path, make(50.8, 50.8, "")).unwrap();
    let body = body_of(&sheet.call(&clear_path).await);
    assert_complete(&body, 1, true);

    // 2. Library graphic text extending past the right frame reports overflow.
    let overflow_path = sheet.dir.path().join("lib_text_overflow.kicad_sch");
    fs::write(
        &overflow_path,
        make(
            260.0,
            50.8,
            r#"(text "WIDE_LABEL_TEXT" (at 28.0 0 0) (effects (font (size 1.27 1.27))))"#,
        ),
    )
    .unwrap();
    let body = body_of(&sheet.call(&overflow_path).await);
    assert_eq!(body["fits"], false, "{body}");
    assert_eq!(body["coverage_complete"], true, "{body}");

    // 3. Unsupported non-quarter-turn angle or text_box remains unmeasured (fits: null).
    for extra in [
        r#"(text "DIAG" (at 0 0 450) (effects (font (size 1.27 1.27))))"#,
        r#"(text_box "BOX" (at 0 0 0) (size 5 5) (effects (font (size 1.27 1.27))))"#,
    ] {
        let unmeasured_path = sheet.dir.path().join("lib_text_unmeasured.kicad_sch");
        fs::write(&unmeasured_path, make(50.8, 50.8, extra)).unwrap();
        let body = body_of(&sheet.call(&unmeasured_path).await);
        assert_eq!(body["fits"], Value::Null, "{body}");
        assert_eq!(body["coverage_complete"], false, "{body}");
        assert_eq!(
            body["unmeasured"][0]["reason"], "library_symbol_graphic_text_not_measured",
            "{body}"
        );
    }
}

#[tokio::test]
async fn pin_alternates_measure_shown_name_and_decorated_style_and_refuse_invalid() {
    let sheet = Sheet::new("pin_alternates_kicad10.kicad_sch").await;
    let fixture =
        include_str!("../../../../copperpour-core/tests/fixtures/pin_alternates_kicad10.kicad_sch");

    // 1. Default placement: all 3 selected alternates (inverted, no_connect, clock)
    //    measure cleanly and match KiCad 10.0.8 SVG bounds.
    let ok_path = sheet.dir.path().join("pin_alt_ok.kicad_sch");
    fs::write(&ok_path, fixture).unwrap();
    let body = body_of(&sheet.call(&ok_path).await);
    assert_eq!(body["fits"], true, "{body}");
    assert_eq!(body["coverage_complete"], true, "{body}");
    assert_eq!(body["unmeasured"], json!([]), "{body}");
    assert_eq!(body["measured_count"], 1, "{body}");
    // Pin 1 alternate name LONG_ALT_INVERTED extends to ~65.48 mm (symbol body stops at 55.88);
    // Pin 2 alternate ALT_NC no_connect tip X reaches ~42.72 mm (plain line stops at 43.10).
    let tree = parse_sexp(fixture).unwrap();
    let lib = tree
        .find("lib_symbols")
        .map(|n| n.find_all("symbol"))
        .unwrap_or_default();
    let sym = tree.find_all("symbol").into_iter().next().unwrap();
    let measured = measure_layout_item(
        sym,
        "symbol",
        &lib,
        (10.0, 10.0, 287.0, 200.0),
        SymbolBounds::spanning((177.0, 166.0), (287.0, 200.0)),
        &PlotSettings::default(),
    );
    assert!(measured.missing.is_empty(), "{:?}", measured.missing);
    let bounds = measured.bounds.unwrap();
    let (min_x, max_x) = (bounds.min_x, bounds.max_x);
    assert!(
        (min_x - 42.7228).abs() < 0.05,
        "expected ALT_NC tip X ~42.72, got {min_x}: {body}"
    );
    assert!(
        (max_x - 65.4785).abs() < 0.15,
        "expected LONG_ALT_INVERTED ~65.48, got {max_x}: {body}"
    );

    // Helper to shift U1 and its properties by (dx, dy) from (50.8, 50.8).
    let shifted = |dx: f64, dy: f64| {
        let mut s = fixture.to_string();
        for (old, new) in [
            (
                "(at 50.8 50.8 0)",
                format!("(at {} {} 0)", 50.8 + dx, 50.8 + dy),
            ),
            (
                "(at 50.8 43.18 0)",
                format!("(at {} {} 0)", 50.8 + dx, 43.18 + dy),
            ),
            (
                "(at 50.8 58.42 0)",
                format!("(at {} {} 0)", 50.8 + dx, 58.42 + dy),
            ),
        ] {
            s = s.replace(old, &new);
        }
        s
    };

    // 2. Alternate name alone overflows the right A4 inner frame (x = 287.0) when the
    //    symbol body (max_x = 283.08) and base name "PA0" stay inside.
    let name_overflow = sheet.dir.path().join("pin_alt_name_overflow.kicad_sch");
    fs::write(&name_overflow, shifted(227.2, 0.0)).unwrap();
    let body = body_of(&sheet.call(&name_overflow).await);
    assert_eq!(body["fits"], false, "{body}");
    assert_eq!(body["coverage_complete"], true, "{body}");

    // 3. ALT_NC no_connect tip X alone overflows the left A4 inner frame (x = 12.0) when
    //    placed at U1.x = 19.8 (plain line tip 12.18 - 0.076 = 12.104 fits; X reaches 11.723).
    let nc_overflow = sheet.dir.path().join("pin_alt_nc_overflow.kicad_sch");
    let nc_src = shifted(-31.0, 0.0);
    fs::write(&nc_overflow, &nc_src).unwrap();
    let body = body_of(&sheet.call(&nc_overflow).await);
    assert_eq!(body["fits"], false, "{body}");
    assert_eq!(body["coverage_complete"], true, "{body}");
    // Negative control: dropping ALT_NC reverts pin 2 to a plain line -> fits: true.
    let nc_plain = sheet.dir.path().join("pin_alt_nc_plain.kicad_sch");
    fs::write(&nc_plain, nc_src.replace(r#"(alternate "ALT_NC")"#, "")).unwrap();
    let nc_plain_body = body_of(&sheet.call(&nc_plain).await);
    assert_eq!(
        nc_plain_body["fits"], true,
        "plain line must fit: {nc_plain_body}"
    );

    // 4. Inverted pin alternate circle alone enters the A4 title block (min_x = 177, min_y = 166)
    //    when U1 sits at (185.0, 168.0): pin 1 tip is at (177.38, 165.46) above the title block,
    //    so a plain horizontal stem at y = 165.46 clears y = 166.0, while the 0.635 mm radius
    //    inversion circle centered at (179.285, 165.46) dips to y = 166.171 inside the title block.
    let circle_only = fixture
        .replace(r#"(alternate "ALT_NC")"#, "")
        .replace(r#"(alternate "ALT_CLK")"#, "")
        // Keep only pin 1 so pins 2/3 and body sit above the title block (y < 166).
        .replace("(offset 1.016)", "(offset 1.016) (hide yes)")
        .replace("(start -5.08 -5.08)", "(start -5.08 3.5)")
        .replace("(at -7.62 0 0)", "(at -7.62 4 0)")
        .replace("(at -7.62 -2.54 0)", "(at -7.62 5 0)")
        .replace("(at 50.8 50.8 0)", "(at 185 168 0)")
        .replace("(at 50.8 43.18 0)", "(at 185 155 0)")
        .replace("(at 50.8 58.42 0)", "(at 185 158 0)");
    let inv_intrusion = sheet.dir.path().join("pin_alt_inv_intrusion.kicad_sch");
    fs::write(&inv_intrusion, &circle_only).unwrap();
    let body = body_of(&sheet.call(&inv_intrusion).await);
    assert_eq!(
        body["fits"], false,
        "inverted alternate circle must intrude title block: {body}"
    );
    assert_eq!(body["coverage_complete"], true, "{body}");
    // Sanity negative control: removing the alternate reverts pin 1 to a plain line -> fits: true.
    let plain_path = sheet.dir.path().join("pin_alt_plain_fits.kicad_sch");
    fs::write(
        &plain_path,
        circle_only.replace(r#"(alternate "LONG_ALT_INVERTED")"#, ""),
    )
    .unwrap();
    let plain_body = body_of(&sheet.call(&plain_path).await);
    assert_eq!(
        plain_body["fits"], true,
        "without inverted alternate, plain line must fit: {plain_body}"
    );

    // 5. Undefined alternate name -> fits: null with undefined_pin_alternate.
    let undef_path = sheet.dir.path().join("pin_alt_undef.kicad_sch");
    fs::write(
        &undef_path,
        fixture.replace(r#"(alternate "ALT_CLK")"#, r#"(alternate "NO_SUCH_ALT")"#),
    )
    .unwrap();
    let body = body_of(&sheet.call(&undef_path).await);
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert!(
        body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["reason"] == "undefined_pin_alternate"),
        "{body}"
    );

    // 6. Ambiguous alternate: duplicate drawn pin number "3" in library unit.
    //    `pin_text_bounds` refuses the name.
    let dup_pin_path = sheet.dir.path().join("pin_alt_dup_pin.kicad_sch");
    let extra_pin = r#"(pin bidirectional line (at 7.62 -2.54 180) (length 2.54)
          (name "PA2" (effects (font (size 1.27 1.27))))
          (number "3" (effects (font (size 1.27 1.27))))
          (alternate "ALT_CLK" input clock)
        )"#;
    fs::write(
        &dup_pin_path,
        fixture.replacen(
            "(symbol \"AltChip_1_1\"",
            &format!("(symbol \"AltChip_1_1\"\n{extra_pin}"),
            1,
        ),
    )
    .unwrap();
    let body = body_of(&sheet.call(&dup_pin_path).await);
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert!(
        body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["reason"] == "ambiguous_pin_alternate"),
        "{body}"
    );

    // 7. Ambiguous alternate: two conflicting placed (pin "3" (alternate ...)) entries.
    let conflict_path = sheet.dir.path().join("pin_alt_conflict.kicad_sch");
    let conflict_src = fixture.replacen(
        "(instances",
        "(pin \"3\" (uuid \"33333333-3333-4333-8333-333333333334\") (alternate \"OTHER_ALT\"))\n\t\t(instances",
        1,
    );
    assert_ne!(conflict_src, fixture);
    fs::write(&conflict_path, &conflict_src).unwrap();
    let body = body_of(&sheet.call(&conflict_path).await);
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert!(
        body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["reason"] == "ambiguous_pin_alternate"),
        "{body}"
    );

    // 8. Malformed empty (alternate "") -> fits: null with pin_alternate_not_measured.
    let empty_alt_path = sheet.dir.path().join("pin_alt_empty.kicad_sch");
    fs::write(
        &empty_alt_path,
        fixture.replace(r#"(alternate "ALT_CLK")"#, r#"(alternate "")"#),
    )
    .unwrap();
    let body = body_of(&sheet.call(&empty_alt_path).await);
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert!(
        body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["reason"] == "pin_alternate_not_measured"),
        "{body}"
    );

    // 9. Non-default pin_symbol_size still gates decorated alternates as pin_decoration_not_measured.
    let custom_dir = tempfile::tempdir().unwrap();
    let custom_sheet = custom_dir.path().join("pin_alt_custom.kicad_sch");
    fs::write(&custom_sheet, fixture).unwrap();
    fs::write(
        custom_dir.path().join("pin_alt_custom.kicad_pro"),
        r#"{"schematic":{"drawing":{"pin_symbol_size":1.0}}}"#,
    )
    .unwrap();
    let body = body_of(&sheet.call(&custom_sheet).await);
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert!(
        body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["reason"] == "pin_decoration_not_measured"),
        "{body}"
    );
}

/// Two opposite corners of KiCad's X over each symbol, by reference and unit. KiCad 10.0.9
/// plots in schematic_page_fit_kicad10.README.md.
const DNP_INK: [(&str, u32, [f64; 4]); 11] = [
    ("R1", 1, [49.1998, 47.2185, 52.4002, 54.3815]),
    ("R2", 1, [72.6185, 49.3827, 79.7815, 52.2173]),
    ("L1", 1, [101.1047, 47.2693, 102.7276, 54.3307]),
    ("D1", 1, [120.7515, 48.9001, 130.0735, 53.5889]),
    ("Q1", 1, [148.1073, 46.3549, 158.7247, 55.2451]),
    ("Q2", 1, [173.3549, 44.4753, 182.2451, 55.0927]),
    ("J1", 1, [46.9645, 96.9315, 54.6355, 108.8085]),
    ("J2", 1, [72.3645, 96.9315, 80.0355, 108.8085]),
    ("U1", 1, [94.7165, 95.8901, 108.4835, 107.3099]),
    ("U1", 2, [120.1165, 95.8901, 133.8835, 107.3099]),
    ("U1", 3, [148.6027, 95.2753, 151.1173, 107.9247]),
];

/// The strokes over every symbol of a saved sheet, by reference and unit.
fn dnp_strokes(source: &str) -> BTreeMap<(String, u32), Option<Cross>> {
    let tree = parse_sexp(source).unwrap();
    let library = tree.find("lib_symbols").unwrap().find_all("symbol");
    tree.find_all("symbol")
        .into_iter()
        .map(|symbol| {
            let instance = symbol_instance(symbol).unwrap();
            let lib = find_lib_symbol(&library, &instance).unwrap();
            let parts = symbol_parts_for_body_style(lib, instance.unit, 1);
            let strokes = dnp_marker(&parts, instance.pin_transform());
            ((instance.reference, instance.unit), strokes)
        })
        .collect()
}

fn assert_cross(strokes: Option<Cross>, [x1, y1, x2, y2]: [f64; 4], case: &str) {
    let strokes = strokes.unwrap_or_else(|| panic!("{case}: not measured"));
    let expected = [((x1, y1), (x2, y2)), ((x2, y1), (x1, y2))];
    for ((a, b), (c, d)) in strokes.into_iter().zip(expected) {
        for (actual, expected) in [(a.0, c.0), (a.1, c.1), (b.0, d.0), (b.1, d.1)] {
            assert!(
                (actual - expected).abs() < 1e-3,
                "{case}: {actual} vs {expected}"
            );
        }
    }
}

/// The fixture with one more drawing in the body of the embedded `Device:R`.
fn resistor_with(drawing: &str) -> String {
    let body = "(symbol \"R_0_1\"";
    let source = read_fixture(DNP);
    assert_eq!(source.matches(body).count(), 1);
    source.replace(body, &format!("{body} {drawing}"))
}

/// The fixture with both pins of the embedded `Device:R` changed.
fn resistor_with_pins(kind: &str) -> String {
    let source = read_fixture(DNP);
    let start = source.find("(symbol \"R_1_1\"").unwrap();
    let (before, after) = source.split_at(start);
    format!(
        "{before}{}",
        after.replacen("(pin passive line", &format!("(pin {kind}"), 2)
    )
}

#[test]
fn the_cross_over_each_dnp_symbol_matches_the_kicad_plot() {
    let strokes = dnp_strokes(&read_fixture(DNP));
    assert_eq!(strokes.len(), DNP_INK.len());
    for (reference, unit, ink) in DNP_INK {
        let case = format!("{reference} unit {unit}");
        assert_cross(strokes[&(reference.to_owned(), unit)], ink, &case);
    }
}

// The edits and corners are in the last table of schematic_page_fit_kicad10.README.md.
#[test]
fn the_dnp_cross_counts_what_kicad_counts_towards_the_body() {
    let r1 = |source: &str| dnp_strokes(source)[&("R1".to_owned(), 1)];
    let rectangle = |private: &str| {
        resistor_with(&format!(
            "(rectangle {private} (start -5 -5) (end 5 5) \
             (stroke (width 0) (type default)) (fill (type none)))"
        ))
    };
    assert_cross(r1(&rectangle("")), [45.8, 45.8, 55.8, 55.8], "zero width");
    assert_cross(r1(&rectangle("private")), DNP_INK[0].2, "private");
    for (fill, bottom) in [("none", 57.7145), ("background", 61.7145)] {
        let arc = resistor_with(&format!(
            "(arc (start -3 -6) (mid 0 -5) (end 3 -6) \
             (stroke (width 0) (type default)) (fill (type {fill})))"
        ));
        assert_cross(r1(&arc), [47.3428, 47.2185, 54.2572, bottom], fill);
    }
    for kind in ["no_connect line", "free line"] {
        let ink = [49.3141, 47.4471, 52.2859, 54.1529];
        assert_cross(r1(&resistor_with_pins(kind)), ink, kind);
    }
    let hidden = resistor_with_pins("passive line (hide yes)");
    let ink = [49.657, 48.133, 51.943, 53.467];
    assert_cross(r1(&hidden), ink, "hidden pins");
}

/// KiCad sizes the X from the library pins, so a selected alternate does not move it: 10.0.9
/// plots the same X with these alternates selected, with all of them `no_connect`, and with none.
#[tokio::test]
async fn a_selected_pin_alternate_does_not_move_the_dnp_cross() {
    let source = read_fixture("pin_alternates_kicad10.kicad_sch");
    assert_eq!(source.matches("(dnp no)").count(), 1);
    let source = source.replace("(dnp no)", "(dnp yes)");
    let ink = [43.9165, 45.0901, 57.6835, 56.5099];
    assert_cross(dnp_strokes(&source)[&("U1".to_owned(), 1)], ink, "U1");
    let sheet = Sheet::new("pin_alternates_kicad10.kicad_sch").await;
    fs::write(&sheet.path, source).unwrap();
    assert_complete(&sheet.report().await, 1, true);
}

#[tokio::test]
async fn a_dnp_cross_can_overflow_the_frame_or_enter_the_title_block_alone() {
    for (dx, dy, left, intrusion) in [
        (0.0, 0.0, 0.0, false),
        (-37.3, 0.0, 0.3288, false),
        (124.5, 111.8, 0.0, true),
        (124.3998, 111.4185, 0.0, false),
    ] {
        let sheet = Sheet::new(DNP).await;
        if dx != 0.0 {
            let region = json!({
                "include": "all", "x1": 44, "y1": 44, "x2": 65, "y2": 58, "dx": dx, "dy": dy
            });
            let moved = sheet.setup("move_region", region).await;
            assert_eq!(moved["moved"], json!(["R1"]));
        }
        let body = sheet.report().await;
        let fits = left == 0.0 && !intrusion;
        assert_complete(&body, 11, fits);
        let rows = body["findings"].as_array().unwrap();
        assert_eq!(rows.len(), usize::from(!fits), "{body}");
        if !fits {
            assert_eq!(rows[0]["title_block_intrusion"], intrusion);
            near(&rows[0]["frame_overflow_mm"]["left"], left);
            for side in ["top", "right", "bottom"] {
                assert_eq!(rows[0]["frame_overflow_mm"][side], 0.0, "{body}");
            }
        }
    }
}

#[tokio::test]
async fn a_dnp_symbol_whose_cross_is_not_known_stays_unmeasured() {
    let missing = "dnp_marker_not_measured";
    let text = r#"(text "A" (at 0 0 0) (effects (font (size 1.27 1.27))))"#;
    let bezier = "(bezier (pts (xy 0 0) (xy 0 1) (xy 1 1) (xy 1 0)) \
                  (stroke (width 0) (type default)) (fill (type none)))";
    let source = read_fixture(DNP);
    assert_eq!(source.matches(R1_RECORD).count(), 1);
    let no_unit = source.replace(R1_RECORD, "(reference \"R1\")");
    for (source, symbols) in [
        (resistor_with(text), 2),
        (resistor_with(bezier), 2),
        (resistor_with_pins("passive inverted"), 2),
        (no_unit, 1),
    ] {
        let sheet = Sheet::new(DNP).await;
        fs::write(&sheet.path, source).unwrap();
        let body = sheet.report().await;
        assert_eq!(body["fits"], Value::Null, "{body}");
        let rows = body["unmeasured"].as_array().unwrap();
        assert_eq!(rows.len(), symbols, "{body}");
        for row in rows {
            let reasons = row["reasons"].as_array();
            assert!(
                row["reason"] == missing || reasons.is_some_and(|r| r.contains(&json!(missing))),
                "{body}"
            );
        }
    }
}

#[tokio::test]
async fn block_order_previews_still_refuse_dnp_symbols() {
    let sheet = Sheet::new(DNP).await;
    let (_, tree) = read_schematic(&sheet.path).unwrap();
    let library = tree.find("lib_symbols").unwrap().find_all("symbol");
    let page = SheetBounds::new(&sheet.path, &tree).unwrap();
    for symbol in tree.find_all("symbol") {
        let refusal = page.item(symbol, &library).unwrap_err();
        assert_eq!(refusal, "dnp_marker_not_measured");
    }
}

/// Label ink and global-label outline centrelines in KiCad's plot of `LABELS` with
/// `text_offset_ratio` 0.3 and `label_size_ratio` 0.6, from the fixture README.
type LabelInk = (&'static str, [f64; 4], Option<[f64; 4]>);
#[rustfmt::skip]
const SPACED_LABELS: [LabelInk; 12] = [
    ("XO", [61.1654, 48.7505, 63.4344, 50.1729], None),
    ("N_UP", [201.1505, 134.8669, 202.6939, 139.3736], None),
    ("N_DOWN", [213.8505, 140.0264, 215.3939, 147.2545], None),
    ("G_IN", [27.3804, 164.4241, 31.1613, 165.9675], Some([25.4, 163.5439, 32.8754, 166.6561])),
    ("G_OUT", [50.1241, 158.4163, 51.6675, 164.0720], Some([49.2439, 155.9313, 52.3561, 165.1])),
    ("G_BIDI", [81.2638, 164.4241, 86.8590, 165.9675], Some([78.2133, 163.5439, 88.9, 166.6561])),
    ("G_TRI", [100.9241, 167.1409, 102.4675, 171.8289], Some([100.0439, 165.1, 103.1561, 174.8795])),
    ("G_PASS", [115.3279, 164.4241, 122.0117, 165.9675], Some([114.3, 163.5439, 123.2207, 166.6561])),
    ("H_IN", [151.6333, 159.3416, 153.1767, 163.1226], None),
    ("H_OUT", [170.3482, 164.3333, 176.0040, 165.8767], None),
    ("H_BIDI", [189.7333, 167.0774, 191.2767, 172.6727], None),
    ("H_PASS", [205.1773, 164.3333, 211.8612, 165.8767], None),
];

fn plot_settings(schematic: Value) -> PlotSettings {
    PlotSettings::from_project(json!({ "schematic": schematic }).as_object().unwrap())
}

#[test]
fn labels_follow_the_projects_ratios_as_in_the_kicad_plot() {
    let tree = parse_sexp(&read_fixture(LABELS)).unwrap();
    let plot = plot_settings(json!({
        "meta": {"version": 1},
        "drawing": {"text_offset_ratio": 0.3, "label_size_ratio": 0.6}
    }));
    let near = |name: &str, bounds: SymbolBounds, expected: [f64; 4]| {
        let actual = [bounds.min_x, bounds.min_y, bounds.max_x, bounds.max_y];
        for (actual, expected) in actual.into_iter().zip(expected) {
            assert!(
                (actual - expected).abs() < 0.005,
                "{name}: {actual} vs {expected}"
            );
        }
    };
    for (name, ink, outline) in SPACED_LABELS {
        let (tag, kind) = match name.as_bytes()[0] {
            b'G' => ("global_label", LabelKind::GlobalLabel),
            b'H' => ("hierarchical_label", LabelKind::HierarchicalLabel),
            _ => ("label", LabelKind::NetLabel),
        };
        let node = tree
            .find_all(tag)
            .into_iter()
            .find(|node| node.get(1).and_then(SexpNode::as_str) == Some(name))
            .unwrap();
        let placed =
            label_placement_with_plot(node, kind, plot.label_ratios, plot.text_plot()).unwrap();
        near(name, placed.extent.run, ink);
        if let Some(outline) = outline {
            // Half of the plotted 0.1524 mm stroke.
            near(name, grow(placed.outline.unwrap(), -0.0762), outline);
        }
    }
}

// Each row was plotted by KiCad 10.0.9 and spaces its labels by these ratios.
#[test]
fn label_ratios_load_as_kicad_loads_the_project() {
    let cases = [
        // (settings version, text_offset_ratio, label_size_ratio), then what KiCad uses.
        ((json!(1), json!(0.3), json!(0.6)), (0.3, 0.6)),
        ((json!(1), json!(0.3), Value::Null), (0.3, 0.375)),
        ((json!(1), json!(2.0), json!(0.0)), (2.0, 0.0)),
        ((json!(1), json!(2.5), json!(-0.1)), (0.15, 0.375)),
        ((json!(0), json!(0.3), Value::Null), (0.3, 0.3)),
        ((json!(0), json!(0.3), json!(0.6)), (0.3, 0.3)),
        ((json!(0), Value::Null, json!(0.6)), (0.15, 0.6)),
        ((json!(0), json!(2.5), json!(0.6)), (0.15, 0.375)),
        ((Value::Null, json!(0.3), json!(0.6)), (0.3, 0.6)),
        ((Value::Null, json!(0.3), Value::Null), (0.3, 0.375)),
    ];
    for ((version, text_offset, label_size), expected) in cases {
        let mut settings = json!({"meta": {}, "drawing": {}});
        for (group, key, value) in [
            ("meta", "version", &version),
            ("drawing", "text_offset_ratio", &text_offset),
            ("drawing", "label_size_ratio", &label_size),
        ] {
            if !value.is_null() {
                settings[group][key] = value.clone();
            }
        }
        let LabelRatios {
            text_offset,
            label_size,
        } = plot_settings(settings.clone()).label_ratios;
        assert_eq!((text_offset, label_size), expected, "{settings}");
    }
}

#[tokio::test]
async fn project_label_ratios_can_push_labels_across_the_frame() {
    let sheet = Sheet::new(COVERAGE).await;
    for label in [
        json!({"net": "ALIAS", "label_type": "global_label", "x": 21.59, "y": 30.48, "rotation": 180.0}),
        json!({"net": "TOP", "x": 50.8, "y": 13.97}),
    ] {
        sheet.setup("add_schematic_net_label", label).await;
    }
    assert_complete(&sheet.report().await, 6, true);
    let cases = [
        // Version 1 keeps both ratios; version 0 uses the text offset for both.
        (
            json!({"meta":{"version":1}, "drawing":{"text_offset_ratio":0.8, "label_size_ratio":1.0}}),
            0.7145,
        ),
        (
            json!({"meta":{"version":0}, "drawing":{"text_offset_ratio":1.0}}),
            0.9685,
        ),
    ];
    for (settings, top) in cases {
        sheet.set_project(settings);
        let body = sheet.report().await;
        assert_complete(&body, 6, false);
        let rows = body["findings"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{body}");
        for (kind, side, expected) in [("global_label", "left", 0.3323), ("label", "top", top)] {
            let row = rows.iter().find(|row| row["kind"] == kind).unwrap();
            near(&row["frame_overflow_mm"][side], expected);
        }
    }
}

// Each row was plotted by KiCad 10.0.9; see the fixture README.
#[test]
fn line_thickness_and_pin_symbol_size_load_as_kicad_loads_the_project() {
    for (saved, used_mils) in [
        (json!(3), 6.0),
        (json!(4.998), 6.0),
        (json!(4.999), 5.0),
        (json!(5), 5.0),
        (json!(8), 8.0),
        (json!(1000), 1000.0),
        (json!(1000.001), 1000.0),
        (json!(1001), 6.0),
        (json!(-6), 6.0),
        (json!("8"), 6.0),
    ] {
        let plot = plot_settings(json!({"drawing": {"default_line_thickness": saved}}));
        assert!((plot.pen - used_mils * 0.0254).abs() < 1e-9, "{saved}");
        assert_eq!(plot.measure_pin_decorations, used_mils == 6.0, "{saved}");
    }
    for (saved, is_default) in [
        (json!(-1), true),
        (json!(0), false),
        (json!(5), false),
        (json!(25), true),
        (json!(30), false),
        (json!(1000), false),
        (json!(1001), true),
    ] {
        let plot = plot_settings(json!({"drawing": {"pin_symbol_size": saved}}));
        assert_eq!(plot.measure_pin_decorations, is_default, "{saved}");
    }
}

#[tokio::test]
async fn drawing_sizes_that_kicad_rejects_still_get_a_verdict() {
    for (fixture, key, count, rejected, accepted) in [
        (PIN_SHAPES, "default_line_thickness", 5, [3, 1001], 5),
        (PIN_SHAPES, "pin_symbol_size", 5, [-1, 1001], 30),
    ] {
        let sheet = Sheet::new(fixture).await;
        for value in rejected {
            sheet.set_project(json!({"drawing": {key: value}}));
            assert_complete(&sheet.report().await, count, true);
        }
        sheet.set_project(json!({"drawing": {key: accepted}}));
        assert_eq!(sheet.report().await["fits"], Value::Null, "{key}");
    }
}

#[tokio::test]
async fn project_text_offset_moves_pin_numbers_across_the_frame() {
    // U1 unit 3's leftmost ink is its pin numbers; see the fixture README.
    let sheet = Sheet::new(DNP).await;
    let region = json!({
        "include": "all", "x1": 146, "y1": 92, "x2": 153, "y2": 111, "dx": -135.9, "dy": 0
    });
    let moved = sheet.setup("move_region", region).await;
    assert_eq!(moved["moved"], json!(["U1"]));
    assert_complete(&sheet.report().await, 11, true);
    sheet.set_project(json!({"meta": {"version": 1}, "drawing": {"text_offset_ratio": 0.3}}));
    let body = sheet.report().await;
    assert_complete(&body, 11, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["kind"], "symbol", "{body}");
    near(&rows[0]["frame_overflow_mm"]["left"], 0.0419);
}

/// (symbol, pin text, ink) plotted by KiCad 10.0.9; see the fixture README.
#[rustfmt::skip]
const SMALL_PIN_TEXT: [(&str, &str, [f64; 4]); 17] = [
    ("U1", "G", [46.8171, 48.0145, 47.1552, 48.4669]),
    ("U1", "1", [44.2881, 47.4834, 44.6119, 47.9358]),
    ("U1", "H", [46.9028, 52.9333, 47.3981, 53.6857]),
    ("U1", "2", [44.1738, 52.2267, 44.6976, 52.9791]),
    ("U1", "K", [50.5545, 54.4447, 51.0069, 54.7685]),
    ("U1", "3", [50.0234, 56.9880, 50.4758, 57.3261]),
    ("U2", "G", [98.8145, 54.4447, 99.2669, 54.7828]),
    ("U2", "1", [98.2834, 56.9880, 98.7358, 57.3118]),
    ("U2", "H", [103.7333, 54.2018, 104.4857, 54.6971]),
    ("U2", "2", [103.0267, 56.9023, 103.7791, 57.4261]),
    ("U2", "K", [105.2590, 50.5545, 105.5828, 51.0069]),
    ("U2", "3", [107.7738, 50.0234, 108.1119, 50.4758]),
    ("U3", "L", [44.3238, 100.8234, 44.6190, 101.2758]),
    ("U3", "4", [44.2881, 101.8714, 44.6262, 102.3380]),
    ("U3", "M", [50.0234, 107.7737, 50.4758, 108.1261]),
    ("U3", "5", [51.0856, 107.7880, 51.5380, 108.1118]),
    ("U4", "6789", [95.6795, 100.8234, 96.8604, 101.2758]),
];

#[test]
fn small_pin_text_keeps_the_full_pen_as_in_the_kicad_plot() {
    let tree = parse_sexp(&read_fixture(SMALL_PINS)).unwrap();
    let library = tree.find("lib_symbols").unwrap().find_all("symbol");
    let mut measured = 0;
    for node in tree.find_all("symbol") {
        let instance = symbol_instance(node).unwrap();
        let lib = find_lib_symbol(&library, &instance).unwrap();
        let base = |_: &str| Some(PinNameChoice::Base);
        for text in pin_text_bounds(lib, &instance, 1, 0.1524, 0.15, base) {
            let text = text.unwrap();
            let case = format!("{} {}", instance.reference, text.text);
            let (_, _, ink) = SMALL_PIN_TEXT
                .iter()
                .find(|(symbol, name, _)| *symbol == instance.reference && *name == text.text)
                .unwrap_or_else(|| panic!("{case} is not in the plot"));
            let run = text.run;
            for (actual, expected) in [run.min_x, run.min_y, run.max_x, run.max_y].iter().zip(ink) {
                assert!(
                    (actual - expected).abs() < 0.005,
                    "{case}: {actual} vs {expected}"
                );
            }
            measured += 1;
        }
    }
    assert_eq!(measured, SMALL_PIN_TEXT.len());
}

#[tokio::test]
async fn small_pin_text_can_cross_the_frame_by_less_than_its_pen() {
    // Only U4's number reaches past its pin's tip.
    let sheet = Sheet::new(SMALL_PINS).await;
    let region = json!({
        "include": "all", "x1": 90, "y1": 90, "x2": 110, "y2": 115, "dx": -83.6995, "dy": 0
    });
    let moved = sheet.setup("move_region", region).await;
    assert_eq!(moved["moved"], json!(["U4"]));
    // U4's ink starts at x = 95.6795, and at x = 95.6033 with a 12 mil line.
    for (thickness, overflow) in [(6, 0.02), (12, 0.0962)] {
        sheet.set_project(json!({
            "meta": {"version": 1}, "drawing": {"default_line_thickness": thickness}
        }));
        let body = sheet.report().await;
        assert_eq!(body["fits"], false, "{body}");
        let rows = body["findings"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{body}");
        assert_eq!(rows[0]["kind"], "symbol", "{body}");
        near(&rows[0]["frame_overflow_mm"]["left"], overflow);
    }
}

// KiCad 10.0.9 SVG ink extents (x_min, y_min, x_max, y_max) for every pin number on
// schematic_page_fit_stacked_pins_kicad10.kicad_sch, recorded in
// schematic_page_fit_kicad10.README.md.
const STACKED_PIN_INK: [(&str, &str, bool, [f64; 4]); 35] = [
    ("U1", "[1-3]", false, [43.7992, 38.6538, 48.9107, 40.6205]),
    ("U1", "[1,2]", false, [43.0130, 46.2738, 47.1569, 48.2405]),
    (
        "U1",
        "[1,3,5-7]",
        true,
        [43.3253, 50.4741, 49.3847, 55.3546],
    ),
    ("U1", "[A1,B2]", true, [44.7163, 62.2851, 49.2637, 65.5146]),
    (
        "U1",
        "[10,20,30]",
        true,
        [45.3941, 67.6065, 50.2746, 72.0935],
    ),
    ("U2", "[1-3]", false, [38.6538, 128.8892, 40.6205, 134.0007]),
    ("U2", "[1,2]", false, [46.2738, 130.6430, 48.2405, 134.7869]),
    (
        "U2",
        "[1,3,5-7]",
        true,
        [50.4741, 128.4153, 55.3546, 134.4747],
    ),
    (
        "U2",
        "[A1,B2]",
        true,
        [62.2851, 128.5363, 65.5146, 133.0837],
    ),
    (
        "U2",
        "[10,20,30]",
        true,
        [67.6065, 127.2583, 72.0935, 132.1388],
    ),
    ("U3", "[1-3]", false, [103.4892, 58.9738, 108.6007, 60.9405]),
    ("U3", "[1,2]", false, [105.2430, 51.3538, 109.3869, 53.3205]),
    (
        "U3",
        "[1,3,5-7]",
        true,
        [103.0153, 45.9783, 109.0747, 50.8588],
    ),
    (
        "U3",
        "[A1,B2]",
        true,
        [103.1363, 35.8183, 107.6837, 39.0478],
    ),
    (
        "U3",
        "[10,20,30]",
        true,
        [101.8583, 29.5065, 106.7388, 33.9935],
    ),
    (
        "U4",
        "[1-3]",
        false,
        [135.1738, 119.9992, 137.1405, 125.1107],
    ),
    (
        "U4",
        "[1,2]",
        false,
        [127.5538, 119.2130, 129.5205, 123.3569],
    ),
    (
        "U4",
        "[1,3,5-7]",
        true,
        [122.1783, 119.5253, 127.0588, 125.5847],
    ),
    (
        "U4",
        "[A1,B2]",
        true,
        [112.0183, 120.9163, 115.2478, 125.4637],
    ),
    (
        "U4",
        "[10,20,30]",
        true,
        [105.7065, 121.5941, 110.1935, 126.4746],
    ),
    ("U5", "[1-3]", false, [145.3992, 58.9738, 150.5107, 60.9405]),
    ("U5", "[1,2]", false, [144.6130, 51.3538, 148.7569, 53.3205]),
    (
        "U5",
        "[1,3,5-7]",
        true,
        [144.9253, 45.9783, 150.9847, 50.8588],
    ),
    (
        "U5",
        "[A1,B2]",
        true,
        [146.3163, 35.8183, 150.8637, 39.0478],
    ),
    (
        "U5",
        "[10,20,30]",
        true,
        [146.9941, 29.5065, 151.8746, 33.9935],
    ),
    ("U6", "[1-3]", false, [205.0892, 38.6538, 210.2007, 40.6205]),
    ("U6", "[1,2]", false, [206.8430, 46.2738, 210.9869, 48.2405]),
    (
        "U6",
        "[1,3,5-7]",
        true,
        [204.6153, 50.4741, 210.6747, 55.3546],
    ),
    (
        "U6",
        "[A1,B2]",
        true,
        [204.7363, 62.2851, 209.2837, 65.5146],
    ),
    (
        "U6",
        "[10,20,30]",
        true,
        [203.4583, 67.6065, 208.3388, 72.0935],
    ),
    (
        "U7",
        "[1,2,3]",
        true,
        [197.7513, 114.5583, 201.0287, 119.4388],
    ),
    (
        "U8",
        "[1,2,3]",
        true,
        [241.5583, 116.4713, 246.4388, 119.7487],
    ),
    (
        "U9",
        "[1,2,3]",
        true,
        [243.4713, 147.5783, 246.7487, 152.4588],
    ),
    // 0.3 and 0.35 mm text on 0.5 mm pins, either side of KiCad's 50 mil wrap width.
    (
        "U10",
        "[1,2]",
        false,
        [161.7624, 98.2549, 162.8576, 98.8358],
    ),
    (
        "U10",
        "[3,4]",
        true,
        [161.8033, 102.7925, 162.8167, 103.7870],
    ),
];

type PinNumberInk = BTreeMap<(String, String), (Vec<[f64; 4]>, [f64; 4])>;

/// Each pin number of a sheet by reference and number: the ink of its wrapped lines
/// (none when it plots inline), and its whole ink.
fn pin_number_ink(source: &str) -> PinNumberInk {
    let edges = |b: SymbolBounds| [b.min_x, b.min_y, b.max_x, b.max_y];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pins.kicad_sch");
    fs::write(&path, source).unwrap();
    let (_, tree) = read_schematic(&path).unwrap();
    let library = tree.find("lib_symbols").unwrap().find_all("symbol");
    let mut ink = BTreeMap::new();
    for symbol in tree.find_all("symbol") {
        let instance = symbol_instance(symbol).unwrap();
        let lib = find_lib_symbol(&library, &instance).unwrap();
        for text in pin_text_bounds(
            lib,
            &instance,
            1,
            DEFAULT_PLOT_PEN_MM,
            LabelRatios::default().text_offset,
            |_| Some(PinNameChoice::Base),
        ) {
            let text = text.unwrap();
            if text.role == PinTextRole::Number {
                let lines = text.stacked.map_or(Vec::new(), |stacked| stacked.lines);
                ink.insert(
                    (instance.reference.clone(), text.number),
                    (lines.into_iter().map(edges).collect(), edges(text.run)),
                );
            }
        }
    }
    ink
}

fn assert_ink(pin: &str, actual: [f64; 4], expected: [f64; 4]) {
    for (a, e) in actual.into_iter().zip(expected) {
        assert!(
            (a - e).abs() < 0.002,
            "{pin}: got {actual:?}, expected {expected:?}"
        );
    }
}

#[test]
fn nested_pin_scripts_match_kicad_svg() {
    // KiCad 10.0.9 SVG ink, including half the 0.1524 mm stroke.
    let got = pin_number_ink(&read_fixture(
        "schematic_page_fit_nested_scripts_kicad10.kicad_sch",
    ));
    for (number, expected) in [
        ("_{1111}", [43.2671, 46.7890, 46.9028, 47.9574]),
        ("^{1111}", [44.5371, 53.9010, 48.1728, 55.0694]),
        ("_{^{1111}}", [44.5371, 39.1690, 48.1728, 40.3374]),
        ("^{_{1111}}", [49.3290, 68.0321, 50.4974, 71.6678]),
        ("1111", [44.7367, 64.1747, 49.2433, 65.5971]),
    ] {
        let (_, actual) = &got[&("U1".to_string(), number.to_string())];
        assert_ink(number, *actual, expected);
    }
}

#[test]
fn stacked_pin_numbers_match_kicad_svg_across_orientations() {
    let got = pin_number_ink(&read_fixture(STACKED_PINS));
    assert_eq!(got.len(), STACKED_PIN_INK.len());
    for (reference, number, wrapped, expected) in STACKED_PIN_INK {
        let (lines, actual) = &got[&(reference.to_string(), number.to_string())];
        assert_eq!(!lines.is_empty(), wrapped, "{reference} pin {number}");
        assert_ink(&format!("{reference} pin {number}"), *actual, expected);
    }
    // Lines `1`, `3` and `5-7` in KiCad's order. The whole ink cannot show a swap.
    for (reference, expected) in [
        (
            "U1",
            [
                [45.9160, 50.6302, 46.7941, 52.0526],
                [45.8555, 52.2812, 46.7941, 53.7036],
                [44.5250, 53.9322, 48.2454, 55.3546],
            ],
        ),
        (
            "U2",
            [
                [50.6302, 131.0058, 52.0526, 131.8839],
                [52.2812, 131.0058, 53.7036, 131.9444],
                [53.9322, 129.5545, 55.3546, 133.2749],
            ],
        ),
        (
            "U3",
            [
                [105.6060, 46.1344, 106.4841, 47.5568],
                [105.5455, 47.7854, 106.4841, 49.2078],
                [104.2150, 49.4364, 107.9354, 50.8588],
            ],
        ),
    ] {
        let (lines, _) = &got[&(reference.to_string(), "[1,3,5-7]".to_string())];
        assert_eq!(lines.len(), expected.len(), "{reference}");
        for (line, (actual, expected)) in lines.iter().zip(expected).enumerate() {
            assert_ink(&format!("{reference} line {line}"), *actual, expected);
        }
    }
}

/// An overbar around the comma stays markup while the number plots inline.
#[test]
fn inline_stacked_pin_number_keeps_an_overbar_across_its_comma() {
    let base = read_fixture(STACKED_PINS);
    let at = base.find("(symbol \"StackedPins:StackedPins\"").unwrap();
    let barred = base[at..].replacen("(number \"[1,2]\"", "(number \"[~{1,2}]\"", 1);
    assert_ne!(barred, base[at..]);
    let got = pin_number_ink(&format!("{}{barred}", &base[..at]));
    let (lines, actual) = &got[&("U1".to_string(), "[~{1,2}]".to_string())];
    assert!(lines.is_empty());
    assert_ink(
        "U1 pin [~{1,2}]",
        *actual,
        [43.0130, 46.0422, 47.1569, 48.2405],
    );
}

#[tokio::test]
async fn stacked_pin_braces_and_lines_decide_page_fit_and_title_block_intrusion() {
    let sheet = Sheet::new(STACKED_PINS).await;
    assert_complete(&sheet.report().await, 10, true);

    // Move U7 left so only its left brace tip crosses x = 12 (pin tip is at 12.22).
    let left = Sheet::new(STACKED_PINS).await;
    let moved = left
        .setup(
            "move_region",
            json!({
                "include": "all", "x1": 195, "y1": 108, "x2": 210, "y2": 122,
                "dx": -185.9, "dy": 0
            }),
        )
        .await;
    assert_eq!(moved["moved"], json!(["U7"]));
    let body = left.report().await;
    assert_complete(&body, 10, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["kind"], "symbol", "{body}");
    assert_eq!(rows[0]["title_block_intrusion"], json!(false), "{body}");
    near(&rows[0]["frame_overflow_mm"]["left"], 0.1487);

    // Move U8 so the stacked pin's enclosing box overlaps the title block's
    // top-left corner (177.0022, 166.0072), while both lines and braces clear it.
    let clear = Sheet::new(STACKED_PINS).await;
    let moved = clear
        .setup(
            "move_region",
            json!({
                "include": "all", "x1": 235, "y1": 106, "x2": 250, "y2": 124,
                "dx": -69.1, "dy": 47.0
            }),
        )
        .await;
    assert_eq!(moved["moved"], json!(["U8"]));
    assert_complete(&clear.report().await, 10, true);

    // Raising text_offset_ratio to 0.8 shifts the same stacked pin right by 0.381 mm,
    // pushing only the right end of its bottom brace into the title block.
    clear.set_project(json!({"meta": {"version": 1}, "drawing": {"text_offset_ratio": 0.8}}));
    let body = clear.report().await;
    assert_complete(&body, 10, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["title_block_intrusion"], json!(true), "{body}");

    // At the default ratio, nudging U8 right by 0.4 mm pushes only the brace into the
    // title block; nudging down by 0.6 mm pushes only line "3" into the title block.
    for (dx, dy) in [(-68.7, 47.0), (-69.1, 47.6)] {
        let hit = Sheet::new(STACKED_PINS).await;
        let moved = hit
            .setup(
                "move_region",
                json!({
                    "include": "all", "x1": 235, "y1": 106, "x2": 250, "y2": 124,
                    "dx": dx, "dy": dy
                }),
            )
            .await;
        assert_eq!(moved["moved"], json!(["U8"]));
        let body = hit.report().await;
        assert_complete(&body, 10, false);
        let rows = body["findings"].as_array().unwrap();
        assert_eq!(rows.len(), 1, "{body}");
        assert_eq!(rows[0]["title_block_intrusion"], json!(true), "{body}");
        assert_eq!(
            rows[0]["frame_overflow_mm"],
            json!({"left": 0.0, "top": 0.0, "right": 0.0, "bottom": 0.0}),
            "{body}"
        );
    }
}

#[tokio::test]
async fn unsupported_stacked_pin_variants_stay_unmeasured() {
    let base = read_fixture(STACKED_PINS);
    for malformed in [
        "[1,,2]", "[1,]", "[,1]", "[,]", "[1, 2]",
        // Markup around a comma, or left open: KiCad plots the braces literally.
        "[~{1,2}]", "[_{1,2}]", "[^{1,2}]", "[1,2}]", "[~{1-3]", "[A_{1-3]", "[A^{1-3]",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("malformed.kicad_sch");
        let edited = base.replacen(
            "(number \"[1,2,3]\"",
            &format!("(number \"{malformed}\""),
            1,
        );
        assert_ne!(edited, base);
        fs::write(&path, edited).unwrap();
        let handler = crate::test_handler(ServerConfig {
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let body = body_of(&served_call(&handler, TOOL, json!({ "schematic": path })).await);
        assert_eq!(body["fits"], Value::Null, "{malformed}: {body}");
        let rows = body["unmeasured"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{malformed}: {body}");
        assert!(
            rows.iter()
                .all(|row| row["reason"] == "unsupported_stacked_pin_number"),
            "{malformed}: {body}"
        );
    }

    // Non-default project pen width gates both wrapped and inline bracketed pins
    // even when every symbol's Reference and Value fields are hidden.
    for number in ["[1,2,3]", "[1-3]"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pen.kicad_sch");
        let hidden = base
            .replace(
                "\t\t\t(show_name no)\n",
                "\t\t\t(show_name no)\n\t\t\t(hide yes)\n",
            )
            .replacen("(number \"[1,2,3]\"", &format!("(number \"{number}\""), 1);
        assert_ne!(hidden, base);
        fs::write(&path, hidden).unwrap();
        fs::write(
            path.with_extension("kicad_pro"),
            json!({"schematic": {"drawing": {"default_line_thickness": 8.0}}}).to_string(),
        )
        .unwrap();
        let handler = crate::test_handler(ServerConfig {
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let body = body_of(&served_call(&handler, TOOL, json!({ "schematic": path })).await);
        assert_complete(&body, 10, true);
    }

    // Non-default overbar offset ratio is ignored for pin text (always 1.23 in KiCad 10.0.9).
    let sheet = Sheet::new(STACKED_PINS).await;
    let overbar = base.replacen("(number \"[1,2,3]\"", "(number \"[~{1},~{2}]\"", 1);
    assert_ne!(overbar, base);
    fs::write(&sheet.path, overbar).unwrap();
    sheet.set_project(json!({"drawing": {"overbar_offset_ratio": 1.4}}));
    let body = sheet.report().await;
    assert_complete(&body, 10, true);
}

const METADATA_UNIT_NAME: &str = "layout_library_kicad10/unit-name/metadata.kicad_sch";
const PIN_NET_NAMES: &str = "pin_net_names_kicad10.kicad_sch";
const U1_UNIT_1: &str = "dd4d7f70-3485-4973-9a32-7863b6e87a3a";
const U1_UNIT_2: &str = "ededbda8-846e-4f70-9320-cbb93ead1fb8";
const U1_UNIT_3: &str = "3f605cff-1779-4d32-8c5c-69c4078145e3";
const R1_DNP: &str = "42b1a623-02ba-41ee-8f6f-54676c2272d8";

fn measure_reference_box(
    source: &str,
    uuid: &str,
    schematic_settings: Value,
) -> Result<SymbolBounds, &'static str> {
    let tree = parse_sexp(source).unwrap();
    let lib = tree
        .find("lib_symbols")
        .map(|s| s.find_all("symbol"))
        .unwrap_or_default();
    let node = tree
        .find_all("symbol")
        .into_iter()
        .find(|s| s.find_str("uuid") == Some(uuid))
        .unwrap_or_else(|| panic!("missing symbol {uuid}"));
    let plot = plot_settings(schematic_settings);
    let frame = (
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::INFINITY,
    );
    let title = SymbolBounds::spanning(
        (f64::INFINITY, f64::INFINITY),
        (f64::INFINITY, f64::INFINITY),
    );
    let mut measured = Measurement {
        frame,
        ..Default::default()
    };
    let property = node
        .find_all("property")
        .into_iter()
        .find(|p| p.get(1).and_then(SexpNode::as_str) == Some("Reference"))
        .unwrap();
    let instance = symbol_instance(node).unwrap();
    let lib_symbol = find_lib_symbol(&lib, &instance).unwrap();
    let field = (|| {
        let extent = symbol_field_extent_with_plot(
            property,
            &instance,
            Some(lib_symbol),
            Some(plot.unit_notation),
            plot.text_plot(),
        )?;
        let Some(extent) = extent else {
            return Ok(());
        };
        measure_text(property, extent, title, &mut measured)
    })();
    field?;
    Ok(measured.bounds.expect("visible reference bounds"))
}

fn assert_bounds_near(actual: SymbolBounds, expected: [f64; 4]) {
    let got = [actual.min_x, actual.min_y, actual.max_x, actual.max_y];
    for (g, e) in got.into_iter().zip(expected) {
        assert!(
            (g - e).abs() < 0.005,
            "got {got:?} vs expected {expected:?}"
        );
    }
}

fn inject_after(text: &str, needle: &str, insert: &str) -> String {
    assert!(text.contains(needle), "missing {needle:?}");
    text.replacen(needle, &format!("{needle}{insert}"), 1)
}

#[tokio::test]
async fn project_unit_suffix_notation_matches_kicad_svg_oracles() {
    // KiCad 10.0.9 SVG ink bounds for U1 unit 1 Reference on DNP fixture.
    let base = read_fixture(DNP);
    let cases: &[(Value, [f64; 4])] = &[
        // default: U1A
        (json!({}), [101.9373, 95.7533, 105.295, 97.1757]),
        // sep='.', first='1': U1.1
        (
            json!({"subpart_id_separator": 46, "subpart_first_id": 49}),
            [101.9373, 95.7533, 105.8998, 97.1757],
        ),
        // sep='-', first='a': U1-a
        (
            json!({"subpart_id_separator": 45, "subpart_first_id": 97}),
            [101.9373, 95.7533, 106.7464, 97.1757],
        ),
        // sep=0, first='9' (decimal): U11
        (
            json!({"subpart_id_separator": 0, "subpart_first_id": 57}),
            [101.9373, 95.7533, 105.295, 97.1757],
        ),
        // sep=0, first=':' (letter): U1:
        (
            json!({"subpart_id_separator": 0, "subpart_first_id": 58}),
            [101.9373, 95.7533, 104.6902, 97.1757],
        ),
        // sep=0, first='z': U1z
        (
            json!({"subpart_id_separator": 0, "subpart_first_id": 122}),
            [101.9373, 95.7533, 105.174, 97.1757],
        ),
        // Float truncation toward zero: 46.9 -> '.', 49.9 -> '1' (U1.1)
        (
            json!({"subpart_id_separator": 46.9, "subpart_first_id": 49.9}),
            [101.9373, 95.7533, 105.8998, 97.1757],
        ),
        // Float truncation: 126.9 -> '~' (U1~A)
        (
            json!({"subpart_id_separator": 126.9, "subpart_first_id": 65}),
            [101.9373, 95.7533, 106.2021, 97.1757],
        ),
        // Float truncation: 122.9 -> 'z' (U1z)
        (
            json!({"subpart_id_separator": 0, "subpart_first_id": 122.9}),
            [101.9373, 95.7533, 105.174, 97.1757],
        ),
        // Out-of-range and wrong-type fallbacks -> default U1A
        (
            json!({"subpart_id_separator": 127, "subpart_first_id": 65}),
            [101.9373, 95.7533, 105.295, 97.1757],
        ),
        (
            json!({"subpart_id_separator": 0, "subpart_first_id": 48}),
            [101.9373, 95.7533, 105.295, 97.1757],
        ),
        (
            json!({"subpart_id_separator": 0, "subpart_first_id": 123}),
            [101.9373, 95.7533, 105.295, 97.1757],
        ),
        (
            json!({"subpart_id_separator": -1, "subpart_first_id": 65}),
            [101.9373, 95.7533, 105.295, 97.1757],
        ),
        (
            json!({"subpart_id_separator": ".", "subpart_first_id": 65}),
            [101.9373, 95.7533, 105.295, 97.1757],
        ),
    ];
    for (settings, expected) in cases {
        let sheet = Sheet::new(DNP).await;
        sheet.set_project(settings.clone());
        assert_complete(&sheet.report().await, 11, true);
        let got = measure_reference_box(&base, U1_UNIT_1, settings.clone()).unwrap();
        assert_bounds_near(got, *expected);
    }

    // Check units 2 and 3 for sep=0, first='z' (U1{, U1|) and show_name yes (Reference: U1.1).
    let u1_2_z = measure_reference_box(
        &base,
        U1_UNIT_2,
        json!({"subpart_id_separator": 0, "subpart_first_id": 122}),
    )
    .unwrap();
    assert_bounds_near(u1_2_z, [127.3373, 95.5719, 130.3926, 97.6595]);
    let u1_3_z = measure_reference_box(
        &base,
        U1_UNIT_3,
        json!({"subpart_id_separator": 0, "subpart_first_id": 122}),
    )
    .unwrap();
    assert_bounds_near(u1_3_z, [152.7373, 95.6324, 155.7321, 97.5991]);

    // show_name yes on U1 unit 1 Reference with sep='.' first='1': "Reference: U1.1"
    let u1_1_start = base
        .match_indices("(lib_id \"Amplifier_Operational:LM358\")")
        .map(|(idx, _)| idx)
        .find(|&idx| base[idx..idx + 200].contains("(unit 1)"))
        .unwrap();
    let show_name = format!(
        "{}{}",
        &base[..u1_1_start],
        base[u1_1_start..].replacen("(show_name no)", "(show_name yes)", 1)
    );
    let shown = measure_reference_box(
        &show_name,
        U1_UNIT_1,
        json!({"subpart_id_separator": 46, "subpart_first_id": 49}),
    )
    .unwrap();
    assert_bounds_near(shown, [101.9373, 95.7533, 116.8461, 97.1757]);
}

#[tokio::test]
async fn custom_unit_name_and_demorgan_records_match_kicad_svg_oracles() {
    // 1. Committed unmodified layout_library_kicad10/unit-name/metadata.kicad_sch:
    // LM358_2_1 has (unit_name "Secondary"), placed U1 is unit 1 -> U1A, fits.
    let meta_sheet = Sheet::new(METADATA_UNIT_NAME).await;
    assert_complete(&meta_sheet.report().await, 3, true);
    let meta_source = read_fixture(METADATA_UNIT_NAME);
    let u1_meta = parse_sexp(&meta_source)
        .unwrap()
        .find_all("symbol")
        .into_iter()
        .find(|s| s.find_str("lib_id") == Some("Amplifier_Operational:LM358"))
        .unwrap()
        .find_str("uuid")
        .unwrap()
        .to_string();
    assert_bounds_near(
        measure_reference_box(&meta_source, &u1_meta, json!({})).unwrap(),
        [101.9373, 70.3533, 105.295, 71.7757],
    );

    // 2. Named unit 2 on DNP fixture: U1Secondary and U1.Secondary; empty "" falls back.
    let base = read_fixture(DNP);
    let named = inject_after(
        &base,
        "(symbol \"LM358_2_1\"\n",
        "\t\t\t\t(unit_name \"Secondary\")\n",
    );
    let dot_1 = json!({"subpart_id_separator": 46, "subpart_first_id": 49});
    assert_bounds_near(
        measure_reference_box(&named, U1_UNIT_2, json!({})).unwrap(),
        [127.3373, 95.7533, 139.2824, 97.5991],
    );
    assert_bounds_near(
        measure_reference_box(&named, U1_UNIT_2, dot_1.clone()).unwrap(),
        [127.3373, 95.7533, 139.8872, 97.5991],
    );
    // Unit 1 still uses project notation U1.1 when only unit 2 has unit_name.
    assert_bounds_near(
        measure_reference_box(&named, U1_UNIT_1, dot_1.clone()).unwrap(),
        [101.9373, 95.7533, 105.8998, 97.1757],
    );

    let empty = inject_after(
        &base,
        "(symbol \"LM358_2_1\"\n",
        "\t\t\t\t(unit_name \"\")\n",
    );
    assert_bounds_near(
        measure_reference_box(&empty, U1_UNIT_2, json!({})).unwrap(),
        [127.3373, 95.7533, 130.7554, 97.1757],
    );
    assert_bounds_near(
        measure_reference_box(&empty, U1_UNIT_2, dot_1).unwrap(),
        [127.3373, 95.7533, 131.2998, 97.1757],
    );

    // Duplicate unit_name on the same sub-symbol: last record wins (U1Second).
    let dup = inject_after(
        &base,
        "(symbol \"LM358_2_1\"\n",
        "\t\t\t\t(unit_name \"First\")\n\t\t\t\t(unit_name \"Second\")\n",
    );
    assert_bounds_near(
        measure_reference_box(&dup, U1_UNIT_2, json!({})).unwrap(),
        [127.3373, 95.7533, 136.2587, 97.1757],
    );

    // 1-unit symbol R1 ignores (unit_name "Only").
    let r_named = inject_after(
        &base,
        "(symbol \"R_1_1\"\n",
        "\t\t\t\t(unit_name \"Only\")\n",
    );
    assert_bounds_near(
        measure_reference_box(&r_named, R1_DNP, json!({})).unwrap(),
        [52.0653, 49.7257, 53.4877, 51.8134],
    );

    // 3. De Morgan 74LS00 (U4) in pin_net_names_kicad10.kicad_sch:
    // last unit_name across matching unit sub-symbols (_1_1, _1_2) wins for both body styles,
    // and empty "" clears back to U4A.
    let pin_base = read_fixture(PIN_NET_NAMES);
    let u4_uuid = "673a1d7d-8ca6-4c10-b190-c249ccde7483";
    let s1 = inject_after(
        &pin_base,
        "(symbol \"74LS00_1_1\"\n",
        "\t\t\t\t(unit_name \"I\")\n",
    );
    let both = inject_after(
        &s1,
        "(symbol \"74LS00_1_2\"\n",
        "\t\t\t\t(unit_name \"Wide\")\n",
    );
    let cleared = inject_after(
        &s1,
        "(symbol \"74LS00_1_2\"\n",
        "\t\t\t\t(unit_name \"\")\n",
    );
    let u4_idx = both.find("(lib_id \"74xx:74LS00\")").unwrap();
    let both_bs2 = format!(
        "{}{}",
        &both[..u4_idx],
        both[u4_idx..].replacen("(body_style 1)", "(body_style 2)", 1)
    );
    for (label, text, expected) in [
        ("bs1 _1_1=I", &s1, [239.9537, 157.9229, 242.6461, 159.4057]),
        (
            "bs1 _1_1=I _1_2=Wide",
            &both,
            [238.1092, 157.9229, 244.5511, 159.4057],
        ),
        (
            "bs2 _1_1=I _1_2=Wide",
            &both_bs2,
            [238.1092, 157.9229, 244.5511, 159.4057],
        ),
        (
            "bs1 _1_1=I _1_2=''",
            &cleared,
            [239.7118, 157.9229, 243.0695, 159.4057],
        ),
    ] {
        let got = measure_reference_box(text, u4_uuid, json!({})).expect(label);
        assert_bounds_near(got, expected);
    }
}

#[tokio::test]
async fn custom_unit_suffix_drives_frame_overflow_and_title_block_intrusion() {
    let dot_1 = json!({"subpart_id_separator": 46, "subpart_first_id": 49});

    // Right-frame overflow: move U1 unit 2 so U1B fits (x_max 278.7554) while U1.Secondary
    // crosses the right frame at x = 285.0022 (x_max 287.8872, overflow 2.8850 mm).
    let right = Sheet::new(DNP).await;
    let moved = right
        .setup(
            "move_region",
            json!({
                "include": "all", "x1": 118, "y1": 94, "x2": 136, "y2": 109,
                "dx": 148.0, "dy": 0.0
            }),
        )
        .await;
    assert_eq!(moved["moved"], json!(["U1"]));
    assert_complete(&right.report().await, 11, true);

    let right_source = fs::read_to_string(&right.path).unwrap();
    let named_right = inject_after(
        &right_source,
        "(symbol \"LM358_2_1\"\n",
        "\t\t\t\t(unit_name \"Secondary\")\n",
    );
    fs::write(&right.path, named_right).unwrap();
    right.set_project(dot_1.clone());
    let body = right.report().await;
    assert_complete(&body, 11, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["uuid"], U1_UNIT_2, "{body}");
    assert_eq!(rows[0]["title_block_intrusion"], false, "{body}");
    near(&rows[0]["frame_overflow_mm"]["right"], 2.8850);

    // Title-block intrusion: move U1 unit 2 so U1B stays left of x = 177.0022
    // (x_max 171.7554), while U1.Secondary reaches (180.8872, 167.5991).
    let title = Sheet::new(DNP).await;
    let moved = title
        .setup(
            "move_region",
            json!({
                "include": "all", "x1": 118, "y1": 94, "x2": 136, "y2": 109,
                "dx": 41.0, "dy": 70.0
            }),
        )
        .await;
    assert_eq!(moved["moved"], json!(["U1"]));
    assert_complete(&title.report().await, 11, true);

    let title_source = fs::read_to_string(&title.path).unwrap();
    let named_title = inject_after(
        &title_source,
        "(symbol \"LM358_2_1\"\n",
        "\t\t\t\t(unit_name \"Secondary\")\n",
    );
    fs::write(&title.path, named_title).unwrap();
    title.set_project(dot_1);
    let body = title.report().await;
    assert_complete(&body, 11, false);
    let rows = body["findings"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["uuid"], U1_UNIT_2, "{body}");
    assert_eq!(rows[0]["title_block_intrusion"], true, "{body}");
    assert_eq!(
        rows[0]["frame_overflow_mm"],
        json!({"left": 0.0, "top": 0.0, "right": 0.0, "bottom": 0.0}),
        "{body}"
    );
}

#[tokio::test]
async fn unit_suffix_overbar_and_refusals_are_checked() {
    let base = read_fixture(DNP);

    // Both (unit_name "~{OPA}") and sep='~' (126) + (unit_name "{OPA}") plot U1~{OPA}
    // with raised overbar bounds (101.9373, 95.4008, 107.8955, 97.1757).
    let overbar_name = inject_after(
        &base,
        "(symbol \"LM358_1_1\"\n",
        "\t\t\t\t(unit_name \"~{OPA}\")\n",
    );
    let overbar_sep = inject_after(
        &base,
        "(symbol \"LM358_1_1\"\n",
        "\t\t\t\t(unit_name \"{OPA}\")\n",
    );
    for (text, settings) in [
        (&overbar_name, json!({})),
        (
            &overbar_sep,
            json!({"subpart_id_separator": 126, "subpart_first_id": 65}),
        ),
    ] {
        assert_bounds_near(
            measure_reference_box(text, U1_UNIT_1, settings.clone()).unwrap(),
            [101.9373, 95.4008, 107.8955, 97.1757],
        );
        // Non-default overbar_offset_ratio (1.5 and -0.5) matches KiCad 10.0.9 SVG.
        let mut s_up = settings.clone();
        s_up["drawing"] = json!({"overbar_offset_ratio": 1.5});
        assert_bounds_near(
            measure_reference_box(text, U1_UNIT_1, s_up).unwrap(),
            [101.9373, 95.0579, 107.8955, 97.1757],
        );
        let mut s_down = settings;
        s_down["drawing"] = json!({"overbar_offset_ratio": -0.5});
        assert_bounds_near(
            measure_reference_box(text, U1_UNIT_1, s_down).unwrap(),
            [101.9373, 95.7533, 107.8955, 97.7503],
        );
    }

    // Control-char separator -> unsupported_glyph.
    let ctrl = Sheet::new(DNP).await;
    ctrl.set_project(json!({"subpart_id_separator": 1, "subpart_first_id": 65}));
    let body = ctrl.report().await;
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert!(
        body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["uuid"] == U1_UNIT_1 && row["reason"] == "unsupported_glyph"),
        "{body}"
    );

    // Overflowing first_id='z' at unit 26 -> '\u{93}' -> unsupported_glyph.
    assert!(base.contains("(symbol \"LM358_3_1\""));
    let lib_u26 = base.replacen(
        "(symbol \"LM358_3_1\"",
        "(symbol \"LM358_26_1\")\n\t\t\t(symbol \"LM358_3_1\"",
        1,
    );
    let u1_1_start = lib_u26
        .match_indices("(lib_id \"Amplifier_Operational:LM358\")")
        .map(|(idx, _)| idx)
        .find(|&idx| lib_u26[idx..idx + 200].contains("(unit 1)"))
        .unwrap();
    let u1_1_end = lib_u26[u1_1_start + 1..]
        .find("\n\t(symbol\n")
        .map_or(lib_u26.len(), |offset| u1_1_start + 1 + offset);
    let u1_26 = format!(
        "{}{}{}",
        &lib_u26[..u1_1_start],
        lib_u26[u1_1_start..u1_1_end].replace("(unit 1)", "(unit 26)"),
        &lib_u26[u1_1_end..],
    );
    assert_eq!(
        measure_reference_box(
            &u1_26,
            U1_UNIT_1,
            json!({"subpart_id_separator": 0, "subpart_first_id": 122})
        ),
        Err("unsupported_glyph")
    );

    // Multiline and variable unit names.
    for (unit_name, expected) in [
        ("A\\nB", "unsupported_multiline_text"),
        ("${TITLE}", "unresolved_text_variable"),
        ("@{TITLE}", "unresolved_text_variable"),
    ] {
        let text = inject_after(
            &base,
            "(symbol \"LM358_2_1\"\n",
            &format!("\t\t\t\t(unit_name \"{unit_name}\")\n"),
        );
        let sheet = Sheet::new(DNP).await;
        fs::write(&sheet.path, &text).unwrap();
        let body = sheet.report().await;
        assert_eq!(body["fits"], Value::Null, "{unit_name}: {body}");
        assert!(
            body["unmeasured"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["uuid"] == U1_UNIT_2 && row["reason"] == expected),
            "{unit_name}: {body}"
        );
    }

    // Parent-level and malformed unit_name records stay symbol_unit_suffix_not_measured.
    let parent = inject_after(
        &base,
        "(symbol \"Amplifier_Operational:LM358\"\n",
        "\t\t\t(unit_name \"Parent\")\n",
    );
    let malformed_records = [
        ("parent", parent),
        (
            "missing value",
            inject_after(&base, "(symbol \"LM358_2_1\"\n", "\t\t\t\t(unit_name)\n"),
        ),
        (
            "non-string",
            inject_after(
                &base,
                "(symbol \"LM358_2_1\"\n",
                "\t\t\t\t(unit_name 123)\n",
            ),
        ),
        (
            "extra token",
            inject_after(
                &base,
                "(symbol \"LM358_2_1\"\n",
                "\t\t\t\t(unit_name \"A\" \"extra\")\n",
            ),
        ),
    ];
    for (label, text) in &malformed_records {
        let sheet = Sheet::new(DNP).await;
        fs::write(&sheet.path, text).unwrap();
        let body = sheet.report().await;
        assert_eq!(body["fits"], Value::Null, "{label}: {body}");
        assert!(
            body["unmeasured"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["uuid"] == U1_UNIT_2
                    && row["reason"] == "symbol_unit_suffix_not_measured"),
            "{label}: {body}"
        );
    }

    // Non-default line thickness is measured for custom unit suffixes (KiCad 10.0.9 SVG).
    let named_sec = inject_after(
        &base,
        "(symbol \"LM358_2_1\"\n",
        "\t\t\t\t(unit_name \"Secondary\")\n",
    );
    assert_bounds_near(
        measure_reference_box(
            &named_sec,
            U1_UNIT_2,
            json!({
                "drawing": {"default_line_thickness": 8.0},
                "subpart_id_separator": 46,
                "subpart_first_id": 49
            }),
        )
        .unwrap(),
        [127.3119, 95.7253, 139.9126, 97.6219],
    );
    assert_bounds_near(
        measure_reference_box(
            &named_sec,
            U1_UNIT_2,
            json!({
                "drawing": {"default_line_thickness": 20.0},
                "subpart_id_separator": 46,
                "subpart_first_id": 49
            }),
        )
        .unwrap(),
        [127.2548, 95.6621, 139.9698, 97.6731],
    );
    let pen = Sheet::new(DNP).await;
    fs::write(&pen.path, &named_sec).unwrap();
    pen.set_project(json!({
        "drawing": {"default_line_thickness": 8.0},
        "subpart_id_separator": 46,
        "subpart_first_id": 49
    }));
    let body = pen.report().await;
    assert_ne!(body["fits"], Value::Null, "{body}");
    assert!(
        !body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["reason"] == "project_text_pen_not_measured"),
        "{body}"
    );

    // SheetBounds (preview_block_order) also refuses malformed unit_name.
    let bad_tree = parse_sexp(&malformed_records[3].1).unwrap();
    let bad_path = pen.path.clone();
    fs::write(&bad_path, &malformed_records[3].1).unwrap();
    let lib = bad_tree.find("lib_symbols").unwrap().find_all("symbol");
    let u1_2 = bad_tree
        .find_all("symbol")
        .into_iter()
        .find(|s| s.find_str("uuid") == Some(U1_UNIT_2))
        .unwrap();
    let page = SheetBounds::new(&bad_path, &bad_tree).unwrap();
    assert_eq!(
        page.item(u1_2, &lib).unwrap_err(),
        "symbol_unit_suffix_not_measured"
    );

    // Positive SheetBounds::item check on metadata.kicad_sch (no DNP flag):
    // naming unit 1 "Secondary" with sep='.' first='1' widens bounds.max_x
    // from the pin tip (109.2962 mm) out to U1.Secondary (114.4872 mm).
    let meta = Sheet::new(METADATA_UNIT_NAME).await;
    let meta_base = fs::read_to_string(&meta.path).unwrap();
    let (_, meta_tree) = read_schematic(&meta.path).unwrap();
    let meta_lib = meta_tree.find("lib_symbols").unwrap().find_all("symbol");
    let meta_u1 = meta_tree
        .find_all("symbol")
        .into_iter()
        .find(|s| s.find_str("lib_id") == Some("Amplifier_Operational:LM358"))
        .unwrap();
    let default_bounds = SheetBounds::new(&meta.path, &meta_tree)
        .unwrap()
        .item(meta_u1, &meta_lib)
        .unwrap()
        .unwrap();
    let named_meta = inject_after(
        &meta_base,
        "(symbol \"LM358_1_1\"\n",
        "\t\t\t\t(unit_name \"Secondary\")\n",
    );
    fs::write(&meta.path, named_meta).unwrap();
    meta.set_project(json!({"subpart_id_separator": 46, "subpart_first_id": 49}));
    let (_, named_tree) = read_schematic(&meta.path).unwrap();
    let named_lib = named_tree.find("lib_symbols").unwrap().find_all("symbol");
    let named_u1 = named_tree
        .find_all("symbol")
        .into_iter()
        .find(|s| s.find_str("lib_id") == Some("Amplifier_Operational:LM358"))
        .unwrap();
    let named_bounds = SheetBounds::new(&meta.path, &named_tree)
        .unwrap()
        .item(named_u1, &named_lib)
        .unwrap()
        .unwrap();
    assert!(
        named_bounds.max_x > default_bounds.max_x + 5.0,
        "expected widened bounds: default={default_bounds:?} named={named_bounds:?}"
    );
    assert!(
        (named_bounds.max_x - 114.4872).abs() < 0.005,
        "named={named_bounds:?}"
    );

    // A malformed unit_name on unit 2 does not refuse unit 1.
    let unit2_bad = inject_after(
        &base,
        "(symbol \"LM358_2_1\"\n",
        "\t\t\t\t(unit_name 123)\n",
    );
    assert_bounds_near(
        measure_reference_box(&unit2_bad, U1_UNIT_1, json!({})).unwrap(),
        [101.9373, 95.7533, 105.295, 97.1757],
    );

    // unit_notation edge cases: -0.0, -0.9, u64::MAX, 1e10, 46.0, null, bool, non-object schematic.
    let def = UnitNotation::default();
    for (project, expected) in [
        (
            json!({"schematic": {"subpart_id_separator": -0.0, "subpart_first_id": -0.9}}),
            def,
        ),
        (
            json!({"schematic": {"subpart_id_separator": u64::MAX, "subpart_first_id": 1e10}}),
            def,
        ),
        (
            json!({"schematic": {"subpart_id_separator": 46.0, "subpart_first_id": 49.0}}),
            UnitNotation::new(46, 49),
        ),
        (
            json!({"schematic": {"subpart_id_separator": null, "subpart_first_id": true}}),
            def,
        ),
        (json!({"schematic": "bad"}), def),
    ] {
        assert_eq!(
            unit_notation(project.as_object().unwrap()),
            expected,
            "{project}"
        );
    }
}

#[tokio::test]
async fn project_text_pen_and_overbar_match_kicad_svg_oracles() {
    let edges = |b: SymbolBounds| [b.min_x, b.min_y, b.max_x, b.max_y];
    let frame = (
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::INFINITY,
    );
    let far_title = SymbolBounds::spanning(
        (f64::INFINITY, f64::INFINITY),
        (f64::INFINITY, f64::INFINITY),
    );
    let cov = read_fixture(COVERAGE);

    // 1. Global label ~{SIGNAL}: overbar protrudes beyond the outline at 2.5 and -1.5.
    let gl_block = "\t(global_label \"~{SIGNAL}\" (shape input) (at 20.32 13.5 0) \
        (effects (font (size 1.27 1.27)) (justify left)) \
        (uuid \"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa\"))\n";
    let cov_gl = format!("{}{gl_block})\n", &cov[..cov.rfind(')').unwrap()]);
    for (ratio, expected_overflow) in [(1.23, None), (2.5, Some(1.1413))] {
        let sheet = Sheet::new(COVERAGE).await;
        fs::write(&sheet.path, &cov_gl).unwrap();
        sheet.set_project(json!({ "drawing": { "overbar_offset_ratio": ratio } }));
        let body = sheet.report().await;
        match expected_overflow {
            None => assert_complete(&body, 5, true),
            Some(top) => {
                assert_complete(&body, 5, false);
                let rows = body["findings"].as_array().unwrap();
                assert_eq!(rows.len(), 1, "{body}");
                assert_eq!(rows[0]["kind"], "global_label", "{body}");
                near(&rows[0]["frame_overflow_mm"]["top"], top);
            }
        }
    }
    // Negative overbar ratio on global label protrudes below its outline.
    let gl_tree = parse_sexp(&cov_gl).unwrap();
    let gl_node = gl_tree.find("global_label").unwrap();
    let neg_plot = plot_settings(json!({ "drawing": { "overbar_offset_ratio": -1.5 } }));
    let gl_measured =
        measure_layout_item(gl_node, "global_label", &[], frame, far_title, &neg_plot);
    assert!(gl_measured.missing.is_empty());
    assert_bounds_near(
        gl_measured.bounds.unwrap(),
        [20.2438, 12.1534, 29.3731, 16.0911],
    );

    // 2. Local label ~{SIGNAL} with negative overbar ratio overflows bottom frame (198.0072).
    let lbl_bot = "\t(label \"~{SIGNAL}\" (at 50.8 198.0 0) \
        (effects (font (size 1.27 1.27)) (justify left bottom)) \
        (uuid \"cccccccc-cccc-4ccc-8ccc-cccccccccccc\"))\n";
    let cov_bot = format!("{}{lbl_bot})\n", &cov[..cov.rfind(')').unwrap()]);
    for (ratio, expected_overflow) in [(1.23, None), (-1.5, Some(1.4008))] {
        let sheet = Sheet::new(COVERAGE).await;
        fs::write(&sheet.path, &cov_bot).unwrap();
        sheet.set_project(json!({ "drawing": { "overbar_offset_ratio": ratio } }));
        let body = sheet.report().await;
        match expected_overflow {
            None => assert_complete(&body, 5, true),
            Some(bottom) => {
                assert_complete(&body, 5, false);
                let rows = body["findings"].as_array().unwrap();
                assert_eq!(rows.len(), 1, "{body}");
                assert_eq!(rows[0]["kind"], "label", "{body}");
                near(&rows[0]["frame_overflow_mm"]["bottom"], bottom);
            }
        }
    }

    // 3. Unwrapped text box ~{AB}: at y = 12.1 the border (12.0238) and default
    //    text (12.6762) fit; at 2.0 the overbar (11.6983) overflows top (12.0) by 0.3017.
    let tb_block = "\t(text_box \"~{AB}\" (at 50 12.1 0) (size 20 8) \
        (stroke (width 0) (type solid)) (fill (type none)) \
        (effects (font (size 1.27 1.27)) (justify left top)) \
        (uuid \"dddddddd-dddd-4ddd-8ddd-dddddddddddd\"))\n";
    let cov_tb = format!("{}{tb_block})\n", &cov[..cov.rfind(')').unwrap()]);
    for (ratio, expected_overflow) in [(1.23, None), (2.0, Some(0.3017))] {
        let sheet = Sheet::new(COVERAGE).await;
        fs::write(&sheet.path, &cov_tb).unwrap();
        sheet.set_project(json!({ "drawing": { "overbar_offset_ratio": ratio } }));
        let body = sheet.report().await;
        match expected_overflow {
            None => assert_complete(&body, 5, true),
            Some(top) => {
                assert_complete(&body, 5, false);
                let rows = body["findings"].as_array().unwrap();
                assert_eq!(rows.len(), 1, "{body}");
                assert_eq!(rows[0]["kind"], "text_box", "{body}");
                near(&rows[0]["frame_overflow_mm"]["top"], top);
            }
        }
    }

    // 4. Non-numeric overbar_offset_ratio falls back to 1.23.
    for bad in [json!("bad"), json!(null), json!(true)] {
        let plot = plot_settings(json!({ "drawing": { "overbar_offset_ratio": bad } }));
        assert_eq!(plot.overbar_ratio, 1.23, "{bad}");
    }

    // 5. Stacked pin numbers stay unclamped at 8 and 20 mil (KiCad 10.0.9 SVG).
    let stacked = read_fixture(STACKED_PINS);
    let stacked_tree = parse_sexp(&stacked).unwrap();
    let stacked_lib = stacked_tree.find("lib_symbols").unwrap().find_all("symbol");
    let u10 = stacked_tree
        .find_all("symbol")
        .into_iter()
        .find(|s| symbol_instance(s).is_some_and(|i| i.reference == "U10"))
        .unwrap();
    let u10_inst = symbol_instance(u10).unwrap();
    let u10_lib = find_lib_symbol(&stacked_lib, &u10_inst).unwrap();
    for (mils, expected_inline, expected_stacked) in [
        (
            8.0,
            [161.737, 98.1761, 162.883, 99.1362],
            [161.7779, 102.7163, 162.8421, 104.2162],
        ),
        (
            20.0,
            [161.5846, 97.703, 163.0354, 99.1362],
            [161.6255, 102.2591, 162.9945, 104.2162],
        ),
    ] {
        let runs: BTreeMap<_, _> = pin_text_bounds(
            u10_lib,
            &u10_inst,
            1,
            mils * 0.0254,
            LabelRatios::default().text_offset,
            |_| Some(PinNameChoice::Base),
        )
        .map(Result::unwrap)
        .filter(|t| t.role == PinTextRole::Number)
        .map(|t| (t.text, edges(t.run)))
        .collect();
        // Compare x_min, y_min, x_max (y_max in SVG includes the pin stem below).
        for (key, expected) in [("[1,2]", expected_inline), ("[3,4]", expected_stacked)] {
            let got = runs[key];
            for idx in [0, 1, 2] {
                assert!(
                    (got[idx] - expected[idx]).abs() < 0.005,
                    "U10 {key} at {mils} mil axis {idx}: {got:?} vs {expected:?}"
                );
            }
        }
    }

    // 6. Pin text ignores overbar_offset_ratio (always 1.23 in KiCad 10.0.9).
    let stacked_ov = stacked
        .replacen("(name \"G\"", "(name \"~{G}\"", 1)
        .replacen("(number \"[1,2]\"", "(number \"[~{1,2}]\"", 1)
        .replacen("(number \"[A1,B2]\"", "(number \"[~{A1},~{B2}]\"", 1);
    let ov_tree = parse_sexp(&stacked_ov).unwrap();
    let ov_lib = ov_tree.find("lib_symbols").unwrap().find_all("symbol");
    let ov_u1 = ov_tree
        .find_all("symbol")
        .into_iter()
        .find(|s| symbol_instance(s).is_some_and(|i| i.reference == "U1"))
        .unwrap();
    let def_m = measure_layout_item(
        ov_u1,
        "symbol",
        &ov_lib,
        frame,
        far_title,
        &plot_settings(json!({})),
    );
    for ratio in [2.0, -0.5] {
        let m = measure_layout_item(
            ov_u1,
            "symbol",
            &ov_lib,
            frame,
            far_title,
            &plot_settings(json!({ "drawing": { "overbar_offset_ratio": ratio } })),
        );
        assert!(m.missing.is_empty(), "{ratio}: {:?}", m.missing);
        assert_eq!(m.bounds, def_m.bounds, "pin text must ignore ratio {ratio}");
    }

    // 7. SheetBounds (preview_block_order) expands under non-default pen and overbar ratio.
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path(), COVERAGE);
    fs::write(&path, &cov_gl).unwrap();
    let (_, tree) = read_schematic(&path).unwrap();
    let node = tree.find("global_label").unwrap();
    let default_b = SheetBounds::new(&path, &tree)
        .unwrap()
        .item(node, &[])
        .unwrap()
        .unwrap();
    fs::write(
        path.with_extension("kicad_pro"),
        json!({"schematic": {"drawing": {"default_line_thickness": 12.0, "overbar_offset_ratio": 2.5}}})
            .to_string(),
    )
    .unwrap();
    let wide_b = SheetBounds::new(&path, &tree)
        .unwrap()
        .item(node, &[])
        .unwrap()
        .unwrap();
    assert!(
        wide_b.min_y < default_b.min_y - 1.0,
        "default={default_b:?} wide={wide_b:?}"
    );
    assert!(
        wide_b.min_x < default_b.min_x - 0.05,
        "default={default_b:?} wide={wide_b:?}"
    );

    // 8. Served check_schematic_page_fit: default_line_thickness 12 mil pushes a
    //    local label AB at (50.8, 13.9) from y_min 12.0410 (fits) to 11.9569 (top 0.0431).
    let lbl_pen = "\t(label \"AB\" (at 50.8 13.9 0) \
        (effects (font (size 1.27 1.27)) (justify left bottom)) \
        (uuid \"eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee\"))\n";
    let cov_pen = format!("{}{lbl_pen})\n", &cov[..cov.rfind(')').unwrap()]);
    for (mils, expected_overflow) in [(6.0, None), (12.0, Some(0.0431))] {
        let sheet = Sheet::new(COVERAGE).await;
        fs::write(&sheet.path, &cov_pen).unwrap();
        sheet.set_project(json!({ "drawing": { "default_line_thickness": mils } }));
        let body = sheet.report().await;
        match expected_overflow {
            None => assert_complete(&body, 5, true),
            Some(top) => {
                assert_complete(&body, 5, false);
                let rows = body["findings"].as_array().unwrap();
                assert_eq!(rows.len(), 1, "{body}");
                assert_eq!(rows[0]["kind"], "label", "{body}");
                near(&rows[0]["frame_overflow_mm"]["top"], top);
            }
        }
    }
}

#[tokio::test]
async fn library_ink_follows_the_project_pen_only_for_text() {
    let cov = read_fixture(COVERAGE);
    // R1 moved up the sheet, its fields with it.
    let placed = |y: f64| cov.replace(" 88.9 ", &format!(" {y} "));
    // R1's body drawn past the pin end, at line width 0.
    let thin_body = |y: f64| {
        let moved = placed(y);
        let out = moved
            .replace("(end 1.016 2.54)", "(end 1.016 5.08)")
            .replace("(width 0.254)", "(width 0)");
        assert_ne!(out, moved);
        out
    };
    let with_text = {
        let body = "\t\t\t(symbol \"R_0_1\"\n";
        let text = "(text \"AB\" (at 5.08 3.81 0) \
            (effects (font (size 1.27 1.27)) (justify left)))\n";
        let out = placed(16.62).replace(body, &format!("{body}{text}"));
        assert!(out.contains(text));
        out
    };
    // Top overflow in the KiCad 10.0.9 plots; the frame's top is y = 12.
    let cases = [
        ("pin end at 12.07", placed(15.88), [Some(0.0062); 3]),
        ("pin end at 12.1", placed(15.91), [None; 3]),
        ("body top at 12.07", thin_body(17.15), [Some(0.0062); 3]),
        ("body top at 12.1", thin_body(17.18), [None; 3]),
        ("text", with_text, [None, None, Some(0.0408)]),
    ];
    for (case, source, expected) in cases {
        for (mils, top) in [5.0, 6.0, 12.0].into_iter().zip(expected) {
            let sheet = Sheet::new(COVERAGE).await;
            fs::write(&sheet.path, &source).unwrap();
            sheet.set_project(json!({ "drawing": { "default_line_thickness": mils } }));
            let body = sheet.report().await;
            assert_eq!(
                body["coverage_complete"], true,
                "{case}, {mils} mil: {body}"
            );
            assert_eq!(body["fits"], top.is_none(), "{case}, {mils} mil: {body}");
            let rows = body["findings"].as_array().unwrap();
            assert_eq!(rows.len(), usize::from(top.is_some()), "{case}: {body}");
            if let Some(top) = top {
                assert_eq!(rows[0]["kind"], "symbol", "{case}: {body}");
                let got = rows[0]["frame_overflow_mm"]["top"].as_f64().unwrap();
                assert!((got - top).abs() < 0.001, "{case}, {mils} mil: {got}");
            }
        }
    }
}
