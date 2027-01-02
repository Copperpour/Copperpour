//! Localized hierarchical sheet file prefix bounds (`Sheetfile` and KiCad 6 `Sheet file`).
//! KiCad 10.0.9 SVG oracle measurements are recorded in schematic_page_fit_kicad10.README.md.
use super::*;

const RIGID: &str = "rigid_block_move_kicad10.kicad_sch";
const SHEET_UUID: &str = "a9a16ec1-d102-41c0-b24c-f8bf2ba99f68";
const SHEET_FILE_PREFIX: &str = "sheet_file_prefix_not_measured";

/// Stock `rigid_block_move_kicad10.kicad_sch` with its italic directive label removed,
/// matching the #2176 reproduction so the sheet file field is the only item under test.
fn base_source() -> String {
    let source = read_fixture(RIGID);
    let start = source.find("\t(netclass_flag ").unwrap();
    let end = start + source[start..].find("\n\t)\n\t(symbol").unwrap() + 4;
    format!("{}{}", &source[..start], &source[end..])
}

async fn report(source: &str) -> Value {
    let sheet = Sheet::new(RIGID).await;
    fs::write(&sheet.path, source).unwrap();
    sheet.report().await
}

fn edit_sheet_file(source: &str, from: &str, to: &str) -> String {
    let start = source
        .find("(property \"Sheetfile\"")
        .unwrap_or_else(|| source.find("(property \"Sheet file\"").unwrap());
    let end = start + source[start..].find("\n\t\t)").unwrap() + 4;
    let block = &source[start..end];
    assert!(block.contains(from), "{from} not found in {block}");
    format!(
        "{}{}{}",
        &source[..start],
        block.replacen(from, to, 1),
        &source[end..]
    )
}

fn with_sheet_file_at(source: &str, x: f64, y: f64, angle: i32) -> String {
    edit_sheet_file(
        source,
        "(at 121.92 114.935 0)",
        &format!("(at {x} {y} {angle})"),
    )
}

fn with_sheet_file_value(source: &str, value: &str) -> String {
    edit_sheet_file(source, "rigid_block_move_child_kicad10.kicad_sch", value)
}

fn with_sheet_file_justify(source: &str, justify: &str) -> String {
    edit_sheet_file(
        source,
        "(justify left top)",
        &format!("(justify {justify})"),
    )
}

fn with_show_name_yes(source: &str) -> String {
    edit_sheet_file(source, "(show_name no)", "(show_name yes)")
}

fn as_kicad6_sheet_file(source: &str) -> String {
    source.replacen("(property \"Sheetfile\"", "(property \"Sheet file\"", 1)
}

fn assert_prefix_unmeasured(body: &Value, expected_fits: Value) {
    assert_eq!(body["fits"], expected_fits, "{body}");
    assert_eq!(body["coverage_complete"], false, "{body}");
    assert_eq!(
        body["unmeasured"],
        json!([{
            "kind": "sheet",
            "uuid": SHEET_UUID,
            "reason": SHEET_FILE_PREFIX
        }]),
        "{body}"
    );
}

/// Normal parent sheet placement stays well inside the frame even with the widest prefix
/// envelope, so `fits: true` and `coverage_complete: true` are preserved.
#[tokio::test]
async fn normal_sheet_file_placement_still_fits() {
    assert_complete(&report(&base_source()).await, 37, true);
}

/// Issue #2176 reproduction: moving `Sheetfile` to (239.42, 114.935) stays inside the
/// right frame (x = 285.0022) in English (284.4089) but crosses it in German (285.7998).
#[tokio::test]
async fn sheet_file_prefix_ambiguity_at_right_frame_returns_null() {
    let source = with_sheet_file_at(&base_source(), 239.42, 114.935, 0);
    let body = report(&source).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");
}

/// Between English overflowing and the filename alone overflowing (e.g. x = 241.0),
/// Korean still fits so page fit reports `null` instead of a guaranteed failure.
#[tokio::test]
async fn sheet_file_english_overflow_zone_is_still_ambiguous() {
    let source = with_sheet_file_at(&base_source(), 241.0, 114.935, 0);
    let body = report(&source).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");
}

/// When the filename alone overflows the right frame (x = 246.0), report `fits: false`
/// alongside `sheet_file_prefix_not_measured`.
#[tokio::test]
async fn sheet_file_value_alone_overflows_right_frame() {
    let source = with_sheet_file_at(&base_source(), 246.0, 114.935, 0);
    let body = report(&source).await;
    assert_prefix_unmeasured(&body, json!(false));
    let sheet = finding(&body, SHEET_UUID);
    assert!(
        sheet["frame_overflow_mm"]["right"].as_f64().unwrap() > 0.0,
        "{sheet}"
    );
}

/// At x = 11.8 (`justify left`, value `"A"`), English `File: A` starts at 12.1263 (inside
/// x = 12.0), whereas Finnish `Tiedosto: A` and Chinese `文件: A` start at 11.9449
/// (outside). `guaranteed` must not falsely report a conflict from `A`'s 2/21 bearing.
#[tokio::test]
async fn sheet_file_left_bearing_ambiguity_returns_null_without_false_finding() {
    let source = with_sheet_file_at(
        &with_sheet_file_value(&base_source(), "A"),
        11.8,
        114.935,
        0,
    );
    let body = report(&source).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");
}

/// Near the title block: horizontal reach, Romanian descender reach (en y_max 165.9986 vs
/// ro y_max 166.5429 across y = 166.0072), and guaranteed filename intrusion.
#[tokio::test]
async fn sheet_file_title_block_ambiguity_and_guaranteed_intrusion() {
    // Horizontal reach into the title block (x = 177.0022).
    let horiz = with_sheet_file_at(&base_source(), 132.0, 170.0, 0);
    let body = report(&horiz).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");

    // Vertical reach from Romanian descender (`Fișier: A`).
    let desc = with_sheet_file_at(&with_sheet_file_value(&base_source(), "A"), 180.0, 164.6, 0);
    let body = report(&desc).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");

    // Filename alone enters the title block.
    let inside = with_sheet_file_at(&base_source(), 180.0, 170.0, 0);
    let body = report(&inside).await;
    assert_prefix_unmeasured(&body, json!(false));
    assert_eq!(finding(&body, SHEET_UUID)["title_block_intrusion"], true);
}

/// `(show_name yes)` renders `Sheetfile: <name>` verbatim in every language, including
/// legacy KiCad 6 `"Sheet file"`, so page fit stays exact.
#[tokio::test]
async fn show_name_yes_measures_exact_for_sheetfile_and_kicad6_sheet_file() {
    let shown = with_show_name_yes(&base_source());
    let k6_shown = as_kicad6_sheet_file(&shown);
    for source in [shown, k6_shown] {
        // Inside frame at x = 234.0 (234.2659..283.8874 < 285.0022).
        let fits = source.replacen("(at 121.92 114.935 0)", "(at 234.0 114.935 0)", 1);
        assert_complete(&report(&fits).await, 37, true);

        // Past frame at x = 236.0 (max_x = 285.8874 > 285.0022).
        let over = source.replacen("(at 121.92 114.935 0)", "(at 236.0 114.935 0)", 1);
        let body = report(&over).await;
        assert_complete(&body, 37, false);
        near(
            &finding(&body, SHEET_UUID)["frame_overflow_mm"]["right"],
            0.8852,
        );
    }
}

/// KiCad 6 `"Sheet file"` with `(show_name no)` gets the same localized handling as
/// `"Sheetfile"`.
#[tokio::test]
async fn kicad6_sheet_file_uses_localized_prefix_bounds() {
    let source = with_sheet_file_at(&as_kicad6_sheet_file(&base_source()), 239.42, 114.935, 0);
    let body = report(&source).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");
}

/// A hidden `Sheetfile` draws nothing, even outside the frame or with a non-default pen.
#[tokio::test]
async fn hidden_sheet_file_is_ignored() {
    let hidden = edit_sheet_file(
        &with_sheet_file_at(&base_source(), 300.0, 114.935, 0),
        "(show_name no)",
        "(show_name no)\n\t\t\t(hide yes)",
    );
    assert_complete(&report(&hidden).await, 37, true);

    let sheet = Sheet::new(RIGID).await;
    fs::write(&sheet.path, &hidden).unwrap();
    sheet.set_project(json!({ "drawing": { "default_line_thickness": 8.0 } }));
    let body = sheet.report().await;
    assert!(
        !body["unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["uuid"] == SHEET_UUID),
        "{body}"
    );
    assert_eq!(body["findings"], json!([]), "{body}");
}

/// An empty `Sheetfile` value still renders the localized prefix in KiCad (e.g. `Datei: `),
/// so it fits well inside the frame and reports `sheet_file_prefix_not_measured` near edges.
#[tokio::test]
async fn empty_sheet_file_value_still_checks_prefix_envelope() {
    let empty = with_sheet_file_value(&base_source(), "");
    assert_complete(&report(&empty).await, 37, true);

    let edge = with_sheet_file_at(&empty, 275.0, 114.935, 0);
    let body = report(&edge).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");

    // Empty value near top frame: 24/21 em prefix top reach (y = 12.25 => possible.min_y = 11.9879 < 12.0).
    let top_edge = with_sheet_file_at(&empty, 121.92, 12.25, 0);
    let body = report(&top_edge).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");
}

/// Right/center justifications and 90° vertical orientation handle both ambiguous prefix
/// reach and guaranteed filename-alone overflow.
#[tokio::test]
async fn sheet_file_justifications_and_vertical_rotation() {
    let child = with_sheet_file_value(&base_source(), "child.kicad_sch");

    // Right-justified near left frame (x = 12.0): prefix pushes left edge past frame.
    let right_amb = with_sheet_file_at(
        &with_sheet_file_justify(&child, "right top"),
        30.0,
        114.935,
        0,
    );
    let body = report(&right_amb).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");

    let right_over = with_sheet_file_at(
        &with_sheet_file_justify(&child, "right top"),
        24.0,
        114.935,
        0,
    );
    let body = report(&right_over).await;
    assert_prefix_unmeasured(&body, json!(false));
    assert!(
        finding(&body, SHEET_UUID)["frame_overflow_mm"]["left"]
            .as_f64()
            .unwrap()
            > 0.0
    );

    // Center-justified near right frame.
    let center_amb = with_sheet_file_at(&with_sheet_file_justify(&child, "top"), 275.0, 114.935, 0);
    let body = report(&center_amb).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");

    let center_over =
        with_sheet_file_at(&with_sheet_file_justify(&child, "top"), 282.0, 114.935, 0);
    let body = report(&center_over).await;
    assert_prefix_unmeasured(&body, json!(false));
    assert!(
        finding(&body, SHEET_UUID)["frame_overflow_mm"]["right"]
            .as_f64()
            .unwrap()
            > 0.0
    );

    // Vertical 90° near top frame (y = 12.0).
    let vert_amb = with_sheet_file_at(&child, 121.92, 34.0, 90);
    let body = report(&vert_amb).await;
    assert_prefix_unmeasured(&body, Value::Null);
    assert_eq!(body["findings"], json!([]), "{body}");

    let vert_over = with_sheet_file_at(&child, 121.92, 24.0, 90);
    let body = report(&vert_over).await;
    assert_prefix_unmeasured(&body, json!(false));
    assert!(
        finding(&body, SHEET_UUID)["frame_overflow_mm"]["top"]
            .as_f64()
            .unwrap()
            > 0.0
    );
}

/// Text style errors still apply to visible `Sheetfile` fields.
#[tokio::test]
async fn sheet_file_still_reports_style_errors() {
    let italic = edit_sheet_file(
        &base_source(),
        "(size 1.27 1.27)",
        "(size 1.27 1.27)\n\t\t\t\t\t(italic yes)",
    );
    let body = report(&italic).await;
    assert_eq!(body["fits"], Value::Null, "{body}");
    assert_eq!(body["unmeasured"][0]["reason"], "unsupported_text_style");
}

/// The project's text pen and overbar offset ratio move the field's ink as in KiCad.
#[tokio::test]
async fn sheet_file_follows_project_pen_and_overbar_offset() {
    let sheet = Sheet::new(RIGID).await;

    // `Sheetfile: <name>` at x = 235.0 ends at 284.8874 (6 mil) or 285.0639 (12 mil).
    let shown = with_sheet_file_at(&with_show_name_yes(&base_source()), 235.0, 114.935, 0);
    fs::write(&sheet.path, &shown).unwrap();
    sheet.set_project(json!({ "drawing": { "default_line_thickness": 6.0 } }));
    assert_complete(&sheet.report().await, 37, true);
    sheet.set_project(json!({ "drawing": { "default_line_thickness": 12.0 } }));
    let body = sheet.report().await;
    near(
        &finding(&body, SHEET_UUID)["frame_overflow_mm"]["right"],
        0.0617,
    );

    // The filename's overbar tops out at y = 12.9237 (1.23) or 11.9458 (2.0).
    let barred = with_sheet_file_at(
        &with_sheet_file_value(&base_source(), "~{child}.kicad_sch"),
        121.92,
        13.3,
        0,
    );
    fs::write(&sheet.path, &barred).unwrap();
    sheet.set_project(json!({ "drawing": { "overbar_offset_ratio": 1.23 } }));
    assert_complete(&sheet.report().await, 37, true);
    sheet.set_project(json!({ "drawing": { "overbar_offset_ratio": 2.0 } }));
    let body = sheet.report().await;
    assert_prefix_unmeasured(&body, json!(false));
    near(
        &finding(&body, SHEET_UUID)["frame_overflow_mm"]["top"],
        0.0542,
    );
}

/// `preview_block_order` (`SheetBounds::item`) uses the outer 12 em envelope for
/// `(show_name no)` and exact bounds for `(show_name yes)`.
#[test]
fn block_order_sheet_bounds_uses_outer_prefix_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let path = copy_fixture(dir.path(), RIGID);

    let localized = base_source();
    let localized_tree = parse_sexp(&localized).unwrap();
    let page = SheetBounds::new(&path, &localized_tree).unwrap();
    let sheet_node = localized_tree.find("sheet").unwrap();
    let outer = page.item(sheet_node, &[]).unwrap().unwrap();
    // Covers Tamil `கோப்பு: rigid_block_move_child_kicad10.kicad_sch` (x_max = 172.1701).
    assert!(outer.max_x > 172.1701, "{outer:?}");

    let shown = with_show_name_yes(&localized);
    let shown_tree = parse_sexp(&shown).unwrap();
    let page = SheetBounds::new(&path, &shown_tree).unwrap();
    let sheet_node = shown_tree.find("sheet").unwrap();
    let exact = page.item(sheet_node, &[]).unwrap().unwrap();
    near(&json!(exact.max_x), 171.8074);
}
