//! `field_placements` on `set_footprint_metadata` (#1080) against
//! `tests/fixtures/footprint_fields_kicad10.*`: KiCad 10.0.8's stock
//! `Resistor_SMD:R_0603_1608Metric` as KiCad's Python saves it, and two
//! variants KiCad's Python wrote after changing its fields; see the README.

use serde_json::json;

const SOURCE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/footprint_fields_kicad10.source.kicad_mod"
);
/// Reference hidden on F.Fab; Value at (0, 2.5), 0.6 x 0.8 mm, 0.12 thick;
/// Datasheet shown on F.Fab at (-1.5, -2), turned 90 degrees.
const HIDDEN: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/footprint_fields_kicad10.hidden.kicad_mod"
);
/// Reference turned 90 degrees at (1.2, -1.5), bold (KiCad's bold
/// thickness), italic, knockout; Value hidden; Description shown on User.1.
const STYLED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/footprint_fields_kicad10.styled.kicad_mod"
);
/// Reference on B.SilkS, mirrored, aligned left and top; Value aligned right
/// (#1085's follow-up).
const MIRRORED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/footprint_fields_kicad10.mirrored.kicad_mod"
);

async fn served_call(name: &str, arguments: serde_json::Value) -> (bool, serde_json::Value) {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-test-1080.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1080,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = reply.result.expect("tools/call returned a JSON-RPC result");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let parsed = serde_json::from_str::<serde_json::Value>(text).unwrap_or(json!({ "text": text }));
    (is_error, parsed)
}

fn footprint(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("R_0603_1608Metric.kicad_mod");
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

async fn place(path: &std::path::Path, placements: serde_json::Value) -> (bool, serde_json::Value) {
    served_call(
        "set_footprint_metadata",
        json!({ "footprint_path": path, "field_placements": placements }),
    )
    .await
}

/// Hiding, showing, moving, turning, re-layering and resizing write each field
/// as KiCad's own field edits write it, byte for byte.
#[tokio::test]
async fn placements_are_written_as_kicad_writes_them() {
    let (_dir, path) = footprint(SOURCE);
    let (refused, body) = place(
        &path,
        json!({
            "Reference": { "hide": true, "layer": "F.Fab" },
            "Value": { "x": 0, "y": 2.5, "size": { "width": 0.6, "height": 0.8 }, "thickness": 0.12 },
            "Datasheet": { "hide": false, "layer": "F.Fab", "x": -1.5, "y": -2, "rotation": 90 }
        }),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), HIDDEN);
    assert_eq!(
        body["changed_fields"],
        json!(["field_placements"]),
        "{body}"
    );
    let reference = &body["field_placements"]["Reference"];
    assert_eq!(reference["previous"]["hide"], false, "{body}");
    assert_eq!(reference["current"]["hide"], true, "{body}");
    assert_eq!(reference["current"]["layer"], "F.Fab", "{body}");
    assert_eq!(
        body["field_placements"]["Value"]["current"]["size"],
        json!({ "width": 0.6, "height": 0.8 }),
        "{body}"
    );

    let (_dir, path) = footprint(SOURCE);
    let (refused, body) = place(
        &path,
        json!({
            "Reference": { "rotation": 90, "x": 1.2, "y": -1.5, "bold": true, "italic": true, "knockout": true },
            "Value": { "hide": true },
            "Description": { "layer": "User.1", "hide": false }
        }),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), STYLED);
    assert_eq!(
        body["field_placements"]["Reference"]["current"]["thickness"], 0.2,
        "bold sets KiCad's bold thickness: {body}"
    );
}

/// The angle is kept in [0, 360) and lengths and angles are rounded as
/// KiCad's resave writes them (checked with `kicad-cli fp upgrade --force`).
#[tokio::test]
async fn angles_and_lengths_are_written_as_kicad_keeps_them() {
    let (_dir, path) = footprint(SOURCE);
    let (refused, body) = place(
        &path,
        json!({
            "Reference": { "rotation": -90 },
            "Value": { "rotation": 450 },
            "Datasheet": { "x": 0.0000004, "y": 0.1234567, "rotation": 12.345678901234 }
        }),
    )
    .await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    for at in [
        "(at 0 -1.43 270)",
        "(at 0 1.43 90)",
        "(at 0 0.123457 12.3456789)",
    ] {
        assert!(written.contains(at), "{at}: {written}");
    }
}

/// Turning bold off restores KiCad's normal stroke (an eighth of the glyph);
/// a thickness given in the same call wins; an automatic thickness gets its
/// token after the size.
#[tokio::test]
async fn thickness_follows_bold_unless_given() {
    let (_dir, path) = footprint(STYLED);
    let (refused, body) = place(&path, json!({ "Reference": { "bold": false } })).await;
    assert!(!refused, "{body}");
    assert_eq!(
        body["field_placements"]["Reference"]["current"]["thickness"], 0.125,
        "{body}"
    );

    let (_dir, path) = footprint(SOURCE);
    let (refused, body) = place(
        &path,
        json!({ "Reference": { "bold": true, "thickness": 0.18 } }),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(
        body["field_placements"]["Reference"]["current"]["thickness"], 0.18,
        "{body}"
    );

    let (_dir, path) = footprint(SOURCE);
    let (refused, body) = place(&path, json!({ "Datasheet": { "thickness": 0.1 } })).await;
    assert!(!refused, "{body}");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("\t\t\t\t(size 1.27 1.27)\n\t\t\t\t(thickness 0.1)\n\t\t\t)"),
        "{}",
        std::fs::read_to_string(&path).unwrap()
    );
}

/// What a placement cannot do is refused before anything is written, naming
/// the argument.
#[tokio::test]
async fn bad_placements_are_refused_before_writing() {
    let (_dir, path) = footprint(SOURCE);
    for (placements, field) in [
        (json!({ "MPN": { "hide": false } }), "field_placements.MPN"),
        (
            json!({ "Reference": { "layer": "F.Silk" } }),
            "field_placements.Reference.layer",
        ),
        (
            json!({ "Reference": { "layer": "User.0" } }),
            "field_placements.Reference.layer",
        ),
        (json!({ "Reference": {} }), "field_placements.Reference"),
    ] {
        let (refused, body) = place(&path, placements.clone()).await;
        assert!(refused, "{placements}: {body}");
        assert_eq!(body["error"]["field"], field, "{placements}: {body}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            SOURCE,
            "{placements}"
        );
    }

    // KiCad 7's (fp_text reference …) names the upgrade.
    let old = SOURCE.replacen(
        "(property \"Reference\" \"REF**\"",
        "(fp_text reference \"REF**\"",
        1,
    );
    let (_dir, path) = footprint(&old);
    let (refused, body) = place(&path, json!({ "Reference": { "hide": true } })).await;
    assert!(refused, "{body}");
    assert!(body.to_string().contains("upgrade_library"), "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), old);
}

/// Values the schema refuses are refused by the handler's own parsing too.
#[test]
fn the_parser_refuses_what_the_schema_refuses() {
    for (placements, field) in [
        (
            json!({ "Reference": { "size": 0 } }),
            "field_placements.Reference.size",
        ),
        (
            json!({ "Reference": { "thickness": -1 } }),
            "field_placements.Reference.thickness",
        ),
        (
            json!({ "Reference": { "hide": "no" } }),
            "field_placements.Reference.hide",
        ),
        (
            json!({ "Reference": { "x": "1" } }),
            "field_placements.Reference.x",
        ),
        (
            json!({ "Reference": { "keep_upright": true } }),
            "field_placements.Reference.keep_upright",
        ),
        (json!({}), "field_placements"),
    ] {
        let error = super::parse(&json!({ "field_placements": placements })).expect_err("refused");
        assert_eq!(error.0, field, "{placements}");
    }
}

/// The result is read back before writing: a field that would not come out
/// as placed is refused.
#[test]
fn a_placement_that_would_not_read_back_is_refused() {
    let placements =
        super::parse(&json!({ "field_placements": { "Reference": { "hide": true } } })).unwrap();
    super::PLACEMENT_FAULT.with(|fault| {
        *fault.borrow_mut() = Some(("(hide yes)".to_owned(), String::new()));
    });
    let error = super::apply(SOURCE, &placements).expect_err("refused");
    assert_eq!(error.0, "field_placements.Reference", "{error:?}");
    assert!(error.1.contains("read back"), "{error:?}");
}

/// An outline font's boldness is not a stroke width: its thickness stays
/// (`EDA_TEXT::SetBold` changes it for stroke fonts only).
#[tokio::test]
async fn an_outline_font_keeps_its_thickness_when_bold_changes() {
    let face = SOURCE.replacen(
        "\t\t\t\t(size 1 1)\n\t\t\t\t(thickness 0.15)",
        "\t\t\t\t(face \"Arial\")\n\t\t\t\t(size 1 1)\n\t\t\t\t(thickness 0.15)",
        1,
    );
    assert_ne!(face, SOURCE);
    let (_dir, path) = footprint(&face);
    let (refused, body) = place(&path, json!({ "Reference": { "bold": true } })).await;
    assert!(!refused, "{body}");
    assert_eq!(
        body["field_placements"]["Reference"]["current"]["thickness"], 0.15,
        "{body}"
    );
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("\t\t\t\t(face \"Arial\")\n\t\t\t\t(size 1 1)\n\t\t\t\t(thickness 0.15)\n\t\t\t\t(bold yes)"),
        "{}",
        std::fs::read_to_string(&path).unwrap()
    );
}

/// Two fields of one name cannot be told apart: refused, nothing written.
#[tokio::test]
async fn a_footprint_with_two_fields_of_one_name_is_refused() {
    let twice = SOURCE.replacen(
        "(property \"Datasheet\" \"\"",
        "(property \"Reference\" \"\"",
        1,
    );
    let (_dir, path) = footprint(&twice);
    let (refused, body) = place(&path, json!({ "Reference": { "hide": true } })).await;
    assert!(refused, "{body}");
    assert!(
        body.to_string().contains("two fields named 'Reference'"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), twice);
}

/// A `(hide no)` a hand-edited file carries becomes `(hide yes)` in place.
#[tokio::test]
async fn a_hide_no_becomes_hide_yes() {
    let shown = SOURCE.replacen(
        "\t\t(layer \"F.SilkS\")\n",
        "\t\t(layer \"F.SilkS\")\n\t\t(hide no)\n",
        1,
    );
    assert_ne!(shown, SOURCE);
    let (_dir, path) = footprint(&shown);
    let (refused, body) = place(&path, json!({ "Reference": { "hide": true } })).await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(!written.contains("(hide no)"), "{written}");
    assert!(
        written.contains("\t\t(layer \"F.SilkS\")\n\t\t(hide yes)\n"),
        "{written}"
    );
}

/// A size is one number for square glyphs or width and height; anything else
/// is refused by the parser.
#[test]
fn a_size_is_a_number_or_width_and_height() {
    for (size, field) in [
        (
            json!({ "width": 1 }),
            "field_placements.Reference.size.height",
        ),
        (
            json!({ "width": 1, "height": 0 }),
            "field_placements.Reference.size.height",
        ),
        (
            json!({ "width": 1, "height": 1, "depth": 1 }),
            "field_placements.Reference.size.depth",
        ),
    ] {
        let error = super::parse(&json!({ "field_placements": { "Reference": { "size": size } } }))
            .expect_err("refused");
        assert_eq!(error.0, field, "{size}");
    }
}

/// get_footprint_info lists each field with its text and the keys
/// field_placements takes, read from KiCad's own file.
#[tokio::test]
async fn get_footprint_info_lists_the_fields() {
    let (_dir, path) = footprint(HIDDEN);
    let (refused, info) =
        served_call("get_footprint_info", json!({ "footprint_path": path })).await;
    assert!(!refused, "{info}");
    let fields = info["fields"].as_array().expect("fields listed");
    let names: Vec<&str> = fields.iter().filter_map(|f| f["name"].as_str()).collect();
    assert_eq!(
        names,
        [
            "Reference",
            "Value",
            "Datasheet",
            "Description",
            "KiLib_Generator"
        ],
        "{info}"
    );
    assert_eq!(
        fields[0],
        json!({
            "name": "Reference", "text": "REF**", "x": 0.0, "y": -1.43, "rotation": 0.0,
            "layer": "F.Fab", "hide": true, "size": 1.0, "thickness": 0.15,
            "bold": false, "italic": false, "knockout": false, "mirrored": false,
            "horizontal_alignment": "center", "vertical_alignment": "center"
        }),
        "{info}"
    );
    assert_eq!(
        fields[1]["size"],
        json!({ "width": 0.6, "height": 0.8 }),
        "{info}"
    );
    assert_eq!(fields[2]["rotation"], 90.0, "{info}");
}

/// Mirrored text and its alignment are written as KiCad's own field edits
/// write them: `(justify left top mirror)`, `(justify right)`; and set back
/// to centred and unmirrored on the front, the field is the source again.
#[tokio::test]
async fn mirror_and_alignment_are_written_as_kicad_writes_them() {
    let (_dir, path) = footprint(SOURCE);
    let (refused, body) = place(
        &path,
        json!({
            "Reference": { "layer": "B.SilkS", "mirrored": true,
                           "horizontal_alignment": "left", "vertical_alignment": "top" },
            "Value": { "horizontal_alignment": "right" }
        }),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), MIRRORED);
    let reference = &body["field_placements"]["Reference"];
    assert_eq!(reference["previous"]["mirrored"], false, "{body}");
    assert_eq!(reference["current"]["mirrored"], true, "{body}");
    assert_eq!(
        reference["current"]["horizontal_alignment"], "left",
        "{body}"
    );

    let (refused, body) = place(
        &path,
        json!({
            "Reference": { "layer": "F.SilkS", "mirrored": false,
                           "horizontal_alignment": "center", "vertical_alignment": "center" },
            "Value": { "horizontal_alignment": "center" }
        }),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), SOURCE);
}

/// `mirror: "auto"` mirrors a field moved to a back layer and unmirrors one
/// moved to a front layer, as edit_footprint_field does; a layer with no side
/// leaves it as it is.
#[tokio::test]
async fn mirror_auto_follows_the_side_of_the_layer() {
    for (start, layer, mirrored) in [
        (SOURCE, "B.Fab", true),
        (MIRRORED, "F.Fab", false),
        (MIRRORED, "User.1", true),
        (SOURCE, "User.1", false),
    ] {
        let (_dir, path) = footprint(start);
        let (refused, body) = place(
            &path,
            json!({ "Reference": { "layer": layer, "mirror": "auto" } }),
        )
        .await;
        assert!(!refused, "{layer}: {body}");
        assert_eq!(
            body["field_placements"]["Reference"]["current"]["mirrored"], mirrored,
            "{layer}: {body}"
        );
    }
}

/// `mirror` and `mirrored` together, and alignments KiCad has no name for,
/// are refused by the parser.
#[test]
fn mirror_and_alignment_values_are_checked() {
    for (placement, field) in [
        (
            json!({ "mirror": "auto", "mirrored": true }),
            "field_placements.Reference.mirror",
        ),
        (
            json!({ "mirror": "flip" }),
            "field_placements.Reference.mirror",
        ),
        (
            json!({ "mirrored": "yes" }),
            "field_placements.Reference.mirrored",
        ),
        (
            json!({ "horizontal_alignment": "middle" }),
            "field_placements.Reference.horizontal_alignment",
        ),
        (
            json!({ "vertical_alignment": "left" }),
            "field_placements.Reference.vertical_alignment",
        ),
    ] {
        let error = super::parse(&json!({ "field_placements": { "Reference": placement } }))
            .expect_err("refused");
        assert_eq!(error.0, field, "{placement}");
    }
}
