//! `replace_component`'s `update_fields` (#994) against
//! `tests/fixtures/replace_fields_kicad10/`: a project library of stock
//! `Device:R` and a variant `RC0603_10K` with a footprint, datasheet,
//! description and a visible custom `MPN`, and a KiCad-saved sheet holding
//! `Parts:R` as R1 (0°), R2 (90°, with its own `MPN`), R3 (90°) and R4 (90°,
//! mirrored about x); see the README.

use super::*;

const FIXTURE: &str = concat!(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"),
    "/tests/fixtures/replace_fields_kicad10"
);

/// A copy of the fixture project; the sheet's path.
fn project() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    for file in ["Parts.kicad_sym", "sym-lib-table", "fields.kicad_sch"] {
        std::fs::copy(
            std::path::Path::new(FIXTURE).join(file),
            dir.path().join(file),
        )
        .unwrap();
    }
    let path = dir.path().join("fields.kicad_sch");
    (dir, path)
}

async fn replace_with(
    path: &std::path::Path,
    reference: &str,
    lib_id: &str,
    update_fields: serde_json::Value,
) -> (bool, serde_json::Value) {
    let result = handle_replace_component(
        &json!({"schematic": path.display().to_string(), "reference": reference,
                "new_lib_id": lib_id, "update_fields": update_fields}),
        &test_ctx(),
    )
    .await
    .unwrap();
    let text = content_text(&result);
    (
        result.is_error,
        serde_json::from_str(&text).unwrap_or(json!({ "text": text })),
    )
}

/// All four resistors take the variant's Value, Footprint, Datasheet,
/// Description and MPN: R2's MPN text changes in place; R1, R3 and R4 get
/// the MPN field from the library, its offset (2.54, -3.81) mapped through
/// each symbol's rotation and mirror, as KiCad saves it. The sheet is what
/// KiCad 10.0.8's Change Symbols dialog saves, and what it saves after
/// loading it, byte for byte.
#[tokio::test]
async fn listed_fields_take_the_new_symbols_text_as_kicad_writes_it() {
    let (_dir, path) = project();
    let fields = json!(["Value", "Footprint", "Datasheet", "Description", "MPN"]);
    let (refused, r1) = replace_with(&path, "R1", "Parts:RC0603_10K", fields.clone()).await;
    assert!(!refused, "{r1}");
    assert_eq!(r1["added_fields"], json!(["MPN"]), "{r1}");
    assert_eq!(r1["updated_fields"]["Value"]["previous"], "R", "{r1}");
    assert_eq!(r1["updated_fields"]["Value"]["current"], "10k", "{r1}");
    assert_eq!(r1["fields"]["MPN"], "RC0603FR-0710KL", "{r1}");

    let (refused, r2) = replace_with(&path, "R2", "Parts:RC0603_10K", fields.clone()).await;
    assert!(!refused, "{r2}");
    assert_eq!(r2["added_fields"], json!([]), "{r2}");
    assert_eq!(r2["updated_fields"]["MPN"]["previous"], "OLD-MPN", "{r2}");

    for reference in ["R3", "R4"] {
        let (refused, body) =
            replace_with(&path, reference, "Parts:RC0603_10K", fields.clone()).await;
        assert!(!refused, "{body}");
        assert_eq!(body["added_fields"], json!(["MPN"]), "{body}");
    }

    let written = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    // R1 at (127, 101.6) 0°; R3 at (177.8, 101.6) 90°: (x, y) -> (-y, -x) on
    // the sheet; R4 at (203.2, 101.6) 90° mirrored about x: (x, y) -> (-y, x).
    for at in [
        "(at 129.54 105.41 0)",
        "(at 181.61 99.06 0)",
        "(at 207.01 104.14 0)",
    ] {
        assert!(
            written.contains(&format!(
                "(property \"MPN\" \"RC0603FR-0710KL\"\n\t\t\t{at}"
            )),
            "MPN {at}"
        );
    }
    assert_eq!(written, change_symbols_save());
    let expected =
        std::fs::read_to_string(std::path::Path::new(FIXTURE).join("fields.updated.kicad_sch"))
            .unwrap()
            .replace("\r\n", "\n");
    assert_eq!(written, expected);
}

/// KiCad 10.0.8's own Change Symbols dialog on the same sheet, with the same
/// fields ticked and only "Update field text" set (`fields.change_symbols.kicad_sch`,
/// see the README), less what its GUI save adds to any sheet: the project name
/// from the `.kicad_pro`, the root `sheet_instances` and `(embedded_fonts no)`.
fn change_symbols_save() -> String {
    const GUI_SAVE_TAIL: &str =
        "\t(sheet_instances\n\t\t(path \"/\"\n\t\t\t(page \"1\")\n\t\t)\n\t)\n\t(embedded_fonts no)\n)\n";
    let saved = std::fs::read_to_string(
        std::path::Path::new(FIXTURE).join("fields.change_symbols.kicad_sch"),
    )
    .unwrap()
    .replace("\r\n", "\n");
    let body = saved
        .strip_suffix(GUI_SAVE_TAIL)
        .expect("the dialog's save ends with the GUI save's sheet_instances and embedded_fonts");
    assert_eq!(saved.matches("(project \"fields\"").count(), 4);
    format!("{body})\n").replace("(project \"fields\"", "(project \"\"")
}

/// A field empty in the new symbol or missing from it keeps the placed text,
/// as KiCad's defaults keep it; without `update_fields` nothing changes.
#[tokio::test]
async fn empty_and_missing_library_fields_keep_the_placed_text() {
    let (_dir, path) = project();
    let (refused, body) = replace_with(
        &path,
        "R1",
        "Parts:RC0603_10K",
        json!(["Footprint", "Datasheet"]),
    )
    .await;
    assert!(!refused, "{body}");
    let (refused, body) =
        replace_with(&path, "R1", "Parts:R", json!(["Footprint", "Tolerance"])).await;
    assert!(!refused, "{body}");
    assert!(
        body["kept_fields"]["Footprint"]
            .as_str()
            .unwrap()
            .contains("empty"),
        "{body}"
    );
    assert!(
        body["kept_fields"]["Tolerance"]
            .as_str()
            .unwrap()
            .contains("no such field"),
        "{body}"
    );
    assert_eq!(
        body["fields"]["Footprint"], "Resistor_SMD:R_0603_1608Metric",
        "{body}"
    );

    let (refused, body) = replace_with(&path, "R2", "Parts:RC0603_10K", json!(null)).await;
    assert!(!refused, "{body}");
    assert_eq!(body["fields"]["Value"], "R", "{body}");
    assert_eq!(body["fields"]["MPN"], "OLD-MPN", "{body}");
    assert!(body.get("updated_fields").is_none(), "{body}");
}

/// A power symbol's Value names its net: replaced by another power symbol,
/// it keeps it, as KiCad does unless "Reset custom power symbols" is ticked.
/// A hidden custom field added from the library has its `(hide yes)` right
/// after its `(at …)`, where KiCad writes a placed field's.
#[tokio::test]
async fn a_power_symbols_value_is_kept() {
    let (dir, _sheet) = project();
    let path = dir.path().join("power.kicad_sch");
    handle_create_schematic(&json!({ "path": path.display().to_string() }), &test_ctx())
        .await
        .unwrap();
    let power = |name: &str| {
        format!(
            "\t(symbol \"{name}\"\n\t\t(power)\n\t\t(property \"Reference\" \"#PWR\" (at 0 0 0))\n\t\t(property \"Value\" \"{name}\" (at 0 0 0))\n\t\t(property \"Description\" \"Power symbol {name}\" (at 0 0 0) (hide yes))\n\t\t(symbol \"{name}_0_1\"\n\t\t\t(pin power_in line (at 0 0 90) (length 0) (hide yes)\n\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t)\n\t\t)\n\t)\n"
        )
    };
    std::fs::write(
        dir.path().join("Pwr.kicad_sym"),
        format!(
            "(kicad_symbol_lib\n\t(version 20251024)\n\t(generator \"test\")\n{}{})\n",
            power("VBUS"),
            power("VSYS").replace(
                "\t\t(symbol \"VSYS_0_1\"",
                "\t\t(property \"Note\" \"rail\" (at 0 0 0) (show_name no) (do_not_autoplace no) (hide yes) (effects (font (size 1.27 1.27))))\n\t\t(symbol \"VSYS_0_1\"",
            )
        ),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("sym-lib-table"),
        "(sym_lib_table\n\t(version 7)\n\t(lib (name \"Parts\")(type \"KiCad\")(uri \"${KIPRJMOD}/Parts.kicad_sym\")(options \"\")(descr \"\"))\n\t(lib (name \"Pwr\")(type \"KiCad\")(uri \"${KIPRJMOD}/Pwr.kicad_sym\")(options \"\")(descr \"\"))\n)\n",
    )
    .unwrap();
    let placed = handle_add_schematic_component(
        &json!({"schematic": path.display().to_string(), "lib_id": "Pwr:VBUS",
                "reference": "#PWR01", "x": 127.0, "y": 76.2}),
        &test_ctx(),
    )
    .await
    .unwrap();
    assert!(!placed.is_error, "{:?}", placed.content);
    let (refused, body) = replace_with(
        &path,
        "#PWR01",
        "Pwr:VSYS",
        json!(["Value", "Description", "Note"]),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["fields"]["Value"], "VBUS", "{body}");
    assert!(
        body["kept_fields"]["Value"]
            .as_str()
            .unwrap()
            .contains("power symbol"),
        "{body}"
    );
    assert_eq!(body["fields"]["Description"], "Power symbol VSYS", "{body}");
    assert_eq!(body["added_fields"], json!(["Note"]), "{body}");
    let written = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\r\n", "\n");
    assert!(
        written.contains(
            "(property \"Note\" \"rail\"\n\t\t\t(at 127 76.2 0)\n\t\t\t(hide yes)\n\t\t\t(show_name no)"
        ),
        "{written}"
    );
}

/// The Reference, library metadata, a name given twice and a non-list are
/// refused before anything is written.
#[tokio::test]
async fn bad_update_fields_are_refused_before_writing() {
    let (_dir, path) = project();
    let before = std::fs::read(&path).unwrap();
    for (fields, why) in [
        (json!(["Reference"]), "annotate_schematic"),
        (json!(["ki_keywords"]), "library metadata"),
        (json!(["Value", "Value"]), "listed twice"),
        (json!("Value"), "list of field names"),
        (json!([""]), "field name"),
    ] {
        let (refused, body) = replace_with(&path, "R1", "Parts:RC0603_10K", fields.clone()).await;
        assert!(refused, "{fields}: {body}");
        assert!(body.to_string().contains(why), "{fields}: {body}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{fields}");
    }
}

/// A placed unit that lacks a mandatory field the call lists can't take its
/// text: the sheet is malformed, and nothing is written.
#[tokio::test]
async fn a_unit_without_a_listed_mandatory_field_is_a_malformed_sheet() {
    let (_dir, path) = project();
    let source = std::fs::read_to_string(&path).unwrap();
    // R1's placed Footprint field, the first one after its Reference (R1 is the last symbol in the sheet).
    let placed = source.find("(property \"Reference\" \"R1\"").unwrap();
    let start = placed
        + source[placed..]
            .find("\t\t(property \"Footprint\"")
            .unwrap();
    let end = start + source[start..].find("\n\t\t)\n").unwrap() + "\n\t\t)\n".len();
    let malformed = format!("{}{}", &source[..start], &source[end..]);
    std::fs::write(&path, &malformed).unwrap();

    let (refused, body) = replace_with(&path, "R1", "Parts:RC0603_10K", json!(["Footprint"])).await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(
        body.to_string().contains("has no Footprint field"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), malformed);
}
