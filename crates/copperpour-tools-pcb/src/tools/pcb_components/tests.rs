mod board_2d_view;
mod component_list;
mod fallback;
mod flip;
mod library_ipc;
mod locked_footprints;
mod pads;
mod placement_outcome;
mod zone_frame;

pub(super) use fallback::fallback_fixture;
pub(super) use flip::{SHARED_FIRST_UUID, SHARED_SECOND_UUID};

use super::*;

pub(super) fn two_layers() -> CopperStack {
    CopperStack::new(2).unwrap()
}

pub(super) const FOOTPRINT: &str = r#"(footprint "R_0402"
  (version 20240108)
  (generator pcbnew)
  (layer "F.Cu")
  (property "Reference" "REF**" (at 0 -1 0) (layer "F.SilkS"))
  (property "Value" "R_0402" (at 0 1 0) (layer "F.Fab"))
  (pad "1" smd roundrect (at -0.5 0) (size 0.5 0.5)
    (layers "F.Cu" "F.Paste" "F.Mask")))"#;

fn test_pad(number: &str, layers: Vec<i32>, id: &str, net: Option<&str>) -> prost_types::Any {
    use copperpour_ipc::proto::kiapi;
    let pad = kiapi::board::types::Pad {
        id: Some(kiapi::common::types::Kiid {
            value: id.to_string(),
        }),
        number: number.to_string(),
        net: net.map(|name| kiapi::board::types::Net {
            code: None,
            name: name.to_string(),
        }),
        pad_stack: Some(kiapi::board::types::PadStack {
            layers,
            ..Default::default()
        }),
        ..Default::default()
    };
    copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad")
}

fn normalised_issue_244_pad() -> prost_types::Any {
    use copperpour_ipc::proto::kiapi;
    let mut pad = kiapi::board::types::Pad::decode(
        test_pad("", vec![0], "normalised-phantom", None)
            .value
            .as_slice(),
    )
    .unwrap();
    pad.r#type = kiapi::board::types::PadType::PtPth as i32;
    pad.pad_stack.as_mut().unwrap().drill = Some(kiapi::board::types::DrillProperties {
        diameter: Some(copperpour_ipc::builders::vec2(0.000_001, 0.000_001)),
        ..Default::default()
    });
    copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad")
}

#[test]
fn issue_244_signature_distinguishes_real_unnumbered_pads() {
    use copperpour_ipc::proto::kiapi;
    let footprint = kiapi::board::types::FootprintInstance {
        definition: Some(kiapi::board::types::Footprint {
            items: vec![
                test_pad("1", vec![0], "named", None),
                // A real NPTH/mechanical pad may be unnumbered, but it has
                // an explicit layer set and must survive the repair.
                test_pad("", vec![0, 31], "mechanical", None),
                // #244's proto3 default pad has neither a number nor any
                // layers. This exact signature is the only one repaired.
                test_pad("", vec![], "phantom", None),
                // A save/reload can normalise that same proto default into
                // *.Cu with a one-nanometre PTH drill.
                normalised_issue_244_pad(),
                copperpour_ipc::builders::pack_any(
                    &kiapi::board::types::BoardGraphicShape::default(),
                    "kiapi.board.types.BoardGraphicShape",
                ),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };

    let (phantoms, graphics, pads) = issue_244_counts(&footprint).unwrap();
    assert_eq!(phantoms, 2);
    assert_eq!(graphics, 1);
    assert_eq!(pads.get("1"), Some(&1));
    assert_eq!(pads.get(""), Some(&1));
}

#[test]
fn repair_restores_graphics_and_preserves_live_pad_identity_and_net() {
    use copperpour_ipc::proto::kiapi;

    let current = kiapi::board::types::FootprintInstance {
        id: Some(kiapi::common::types::Kiid {
            value: "placed-footprint".to_string(),
        }),
        symbol_path: Some(kiapi::common::types::SheetPath {
            path: vec![kiapi::common::types::Kiid {
                value: "symbol-path".to_string(),
            }],
            path_human_readable: String::new(),
        }),
        definition: Some(kiapi::board::types::Footprint {
            items: vec![
                test_pad("1", vec![0], "live-pad", Some("GND")),
                test_pad("", vec![], "phantom", None),
                copperpour_ipc::builders::pack_any(
                    &kiapi::board::types::BoardText {
                        id: Some(kiapi::common::types::Kiid {
                            value: "custom-board-text".to_string(),
                        }),
                        ..Default::default()
                    },
                    "kiapi.board.types.BoardText",
                ),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    let clean = kiapi::board::types::FootprintInstance {
        definition: Some(kiapi::board::types::Footprint {
            items: vec![
                test_pad("1", vec![0], "library-pad", None),
                copperpour_ipc::builders::pack_any(
                    &kiapi::board::types::BoardGraphicShape::default(),
                    "kiapi.board.types.BoardGraphicShape",
                ),
                copperpour_ipc::builders::pack_any(
                    &kiapi::board::types::BoardText {
                        id: Some(kiapi::common::types::Kiid {
                            value: "library-text".to_string(),
                        }),
                        ..Default::default()
                    },
                    "kiapi.board.types.BoardText",
                ),
            ],
            ..Default::default()
        }),
        ..Default::default()
    };
    let current =
        copperpour_ipc::builders::pack_any(&current, "kiapi.board.types.FootprintInstance");
    let clean = copperpour_ipc::builders::pack_any(&clean, "kiapi.board.types.FootprintInstance");

    let repaired = merge_clean_footprint_children(&current, &clean).unwrap();
    let repaired =
        kiapi::board::types::FootprintInstance::decode(repaired.value.as_slice()).unwrap();
    assert_eq!(repaired.id.as_ref().unwrap().value, "placed-footprint");
    assert_eq!(
        repaired.symbol_path.as_ref().unwrap().path[0].value,
        "symbol-path"
    );
    let (phantoms, graphics, pads) = issue_244_counts(&repaired).unwrap();
    assert_eq!((phantoms, graphics), (0, 1));
    assert_eq!(pads.get("1"), Some(&1));

    let pad = repaired
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .find(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.Pad"))
        .map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap())
        .unwrap();
    assert_eq!(pad.id.as_ref().unwrap().value, "live-pad");
    assert_eq!(pad.net.as_ref().unwrap().name, "GND");
    let texts = repaired
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| copperpour_ipc::builders::any_is(item, "kiapi.board.types.BoardText"))
        .map(|item| {
            kiapi::board::types::BoardText::decode(item.value.as_slice())
                .unwrap()
                .id
                .unwrap()
                .value
        })
        .collect::<Vec<_>>();
    assert_eq!(texts, ["custom-board-text"]);
}

#[test]
fn repair_merge_failure_is_scoped_to_one_footprint() {
    use copperpour_ipc::proto::kiapi;

    let valid = kiapi::board::types::FootprintInstance {
        definition: Some(kiapi::board::types::Footprint::default()),
        ..Default::default()
    };
    let valid = copperpour_ipc::builders::pack_any(&valid, "kiapi.board.types.FootprintInstance");
    let invalid = prost_types::Any {
        type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".to_string(),
        value: vec![0xff],
    };
    let mut diagnostics = Vec::new();
    let mut repaired = Vec::new();

    for (reference, clean) in [("R_BAD", &invalid), ("R_GOOD", &valid)] {
        let kiid = format!("kiid-{reference}");
        if merge_corrupted_footprint_candidate(reference, &kiid, &valid, clean, &mut diagnostics)
            .is_some()
        {
            repaired.push(reference);
        }
    }

    assert_eq!(repaired, ["R_GOOD"]);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["reference"], "R_BAD");
    assert_eq!(diagnostics[0]["kiid"], "kiid-R_BAD");
    assert_eq!(diagnostics[0]["code"], "repair_merge_failed");
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("invalid clean footprint")
    );
}

#[test]
fn prepares_complete_front_footprint() {
    let prepared = prepare_footprint_source(
        FOOTPRINT,
        "Resistor_SMD:R_0402",
        "R17",
        None,
        12.5,
        8.25,
        90.0,
        "F.Cu",
    )
    .unwrap();
    assert!(prepared.starts_with("(footprint \"Resistor_SMD:R_0402\""));
    assert!(prepared.contains("(property \"Reference\" \"R17\""));
    assert!(prepared.contains("(at 12.5 8.25 90)"));
    assert!(prepared.contains("(pad \"1\""));
    assert!(prepared.contains("(layers \"F.Cu\" \"F.Paste\" \"F.Mask\")"));
    let pads = extract_pad_definitions(&prepared).unwrap();
    assert_eq!(pads.len(), 1);
    assert_eq!(pads[0].number, "1");
    assert_eq!(pads[0].shape, "roundrect");
    assert_eq!(pads[0].layers, ["F.Cu", "F.Paste", "F.Mask"]);
}

#[test]
fn back_side_placement_is_rejected_not_string_swapped() {
    // The old implementation did a blind "F. → "B. text swap over the whole
    // footprint, which corrupted property values starting with "F." and
    // left pad X positions unmirrored — wrong geometry presented as
    // success. Until a real mirror flip exists, B.Cu must be refused.
    let error = prepare_footprint_source(
        FOOTPRINT,
        "Resistor_SMD:R_0402",
        "R18",
        Some("10k"),
        1.0,
        2.0,
        0.0,
        "B.Cu",
    )
    .unwrap_err();
    assert!(error.to_string().contains("not yet supported"), "{error}");
}

#[test]
fn rejects_non_outer_copper_layer() {
    let error = prepare_footprint_source(
        FOOTPRINT,
        "Resistor_SMD:R_0402",
        "R19",
        None,
        0.0,
        0.0,
        0.0,
        "In1.Cu",
    )
    .unwrap_err();
    assert!(error.to_string().contains("F.Cu"));
}

/// A footprint with the graphics KiCad's own libraries ship: courtyard
/// rect, silkscreen lines, a fab outline and text, plus hidden built-in
/// properties that must not be drawn.
const GRAPHIC_FOOTPRINT: &str = r#"(footprint "R_0402"
  (version 20240108)
  (generator pcbnew)
  (layer "F.Cu")
  (property "Reference" "REF**" (at 0 -1 0) (layer "F.SilkS"))
  (property "Value" "R_0402" (at 0 1 0) (layer "F.Fab"))
  (property "Datasheet" "" (at 0 0 0) (layer "F.Fab") (hide yes))
  (fp_line (start -0.6 -0.5) (end 0.6 -0.5) (stroke (width 0.12) (type solid)) (layer "F.SilkS"))
  (fp_line (start -0.6 0.5) (end 0.6 0.5) (stroke (width 0.12) (type solid)) (layer "F.SilkS"))
  (fp_rect (start -0.8 -0.7) (end 0.8 0.7) (stroke (width 0.05) (type default)) (fill no) (layer "F.CrtYd"))
  (fp_circle (center 0 0) (end 0.25 0) (stroke (width 0.1) (type solid)) (fill yes) (layer "F.Fab"))
  (fp_arc (start -0.3 0) (mid 0 -0.3) (end 0.3 0) (stroke (width 0.12) (type solid)) (layer "F.SilkS"))
  (fp_poly (pts (xy -0.2 -0.2) (xy 0.2 -0.2) (xy 0.2 0.2)) (stroke (width 0.1) (type solid)) (fill yes) (layer "F.Fab"))
  (fp_text user "${REFERENCE}" (at 0 1.17 0) (layer "F.Fab") (effects (font (size 0.26 0.26) (thickness 0.04))))
  (fp_text user "secret" (at 0 0 0) (layer "F.Fab") (hide yes) (effects (font (size 0.26 0.26))))
  (pad "1" smd roundrect (at -0.5 0) (size 0.5 0.5)
    (layers "F.Cu" "F.Paste" "F.Mask")))"#;

/// Unmodified `Connector_Card:SD_Card_Device_16mm_SlotDepth` from KiCad
/// 10.0.6's library. Its file draws 20 shapes `(type default)` (14 fp_line,
/// 5 fp_arc, 1 fp_rect), one `(type solid)` fp_poly and one `(type dash)`
/// fp_line, and its three user texts are `(unlocked yes)`.
#[test]
fn stock_footprint_strokes_and_unlocked_text_are_read_as_kicad_saved_them() {
    use copperpour_ipc::{IpcGraphicDefinition as Graphic, IpcLineStyle};
    let source =
        include_str!("../../../../copperpour-core/tests/fixtures/sd_card_device_kicad10.kicad_mod");
    let graphics = extract_graphic_definitions(source).unwrap();

    let count = |style| {
        graphics
            .iter()
            .filter(|graphic| match graphic {
                Graphic::Line { line_style, .. }
                | Graphic::Rect { line_style, .. }
                | Graphic::Circle { line_style, .. }
                | Graphic::Arc { line_style, .. }
                | Graphic::Poly { line_style, .. } => *line_style == style,
                Graphic::Text { .. } => false,
            })
            .count()
    };
    assert_eq!(count(IpcLineStyle::Default), 20);
    assert_eq!(count(IpcLineStyle::Solid), 1);
    assert_eq!(count(IpcLineStyle::Dash), 1);
    let upright: Vec<_> = graphics
        .iter()
        .filter_map(|graphic| match graphic {
            Graphic::Text { keep_upright, .. } => Some(*keep_upright),
            _ => None,
        })
        .collect();
    assert_eq!(upright, [false, false, false]);
}

/// KiCad 6 and 7 footprints from the Tiny Tapeout demo library KiCad
/// 10.0.6 ships. KiCad 10.0.6 loads the test point's 24 typeless
/// `(width …)` lines as `(type solid)` and keeps its user text upright, and
/// loads the jack's `(at -2.8 3.2 unlocked)` user text as `(unlocked yes)`.
#[test]
fn legacy_typeless_strokes_are_solid_and_legacy_unlocked_text_stays_unlocked() {
    use copperpour_ipc::{IpcGraphicDefinition as Graphic, IpcLineStyle};
    let test_point = extract_graphic_definitions(include_str!(
        "../../../../copperpour-core/tests/fixtures/testpoint_keystone_5019_kicad6.kicad_mod"
    ))
    .unwrap();
    let styles: Vec<_> = test_point
        .iter()
        .filter_map(|graphic| match graphic {
            Graphic::Line { line_style, .. } => Some(*line_style),
            _ => None,
        })
        .collect();
    assert_eq!(styles, [IpcLineStyle::Solid; 24]);
    let upright = |graphics: &[Graphic]| -> Vec<bool> {
        graphics
            .iter()
            .filter_map(|graphic| match graphic {
                Graphic::Text { keep_upright, .. } => Some(*keep_upright),
                _ => None,
            })
            .collect()
    };
    assert_eq!(upright(&test_point), [true]);

    let jack = extract_graphic_definitions(include_str!(
        "../../../../copperpour-core/tests/fixtures/cui_ujc_hp_3_kicad7.kicad_mod"
    ))
    .unwrap();
    assert_eq!(upright(&jack), [false]);
}

#[test]
fn extracts_all_drawable_graphics_with_layers_and_widths() {
    use copperpour_ipc::IpcGraphicDefinition as Graphic;
    let graphics = extract_graphic_definitions(GRAPHIC_FOOTPRINT).unwrap();

    let lines: Vec<_> = graphics
        .iter()
        .filter(|g| matches!(g, Graphic::Line { .. }))
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(matches!(
        lines[0],
        Graphic::Line { layer, width, start, .. }
            if layer == "F.SilkS" && *width == 0.12 && *start == (-0.6, -0.5)
    ));

    let rect = graphics
        .iter()
        .find(|g| matches!(g, Graphic::Rect { .. }))
        .unwrap();
    assert!(matches!(
        rect,
        Graphic::Rect { layer, width, filled, start, end, .. }
            if layer == "F.CrtYd" && *width == 0.05 && !*filled
                && *start == (-0.8, -0.7) && *end == (0.8, 0.7)
    ));

    let circle = graphics
        .iter()
        .find(|g| matches!(g, Graphic::Circle { .. }))
        .unwrap();
    assert!(matches!(
        circle,
        Graphic::Circle { layer, filled, end, .. }
            if layer == "F.Fab" && *filled && *end == (0.25, 0.0)
    ));

    assert!(
        graphics
            .iter()
            .any(|g| matches!(g, Graphic::Arc { layer, mid, .. }
            if layer == "F.SilkS" && *mid == (0.0, -0.3)))
    );

    let poly = graphics
        .iter()
        .find(|g| matches!(g, Graphic::Poly { .. }))
        .unwrap();
    assert!(matches!(
        poly,
        Graphic::Poly { points, filled, .. } if points.len() == 3 && *filled
    ));

    // Exactly one visible text: the fab ${REFERENCE}. The hidden fp_text,
    // the hidden Datasheet property, and the Reference/Value properties
    // (carried as first-class fields) are all excluded.
    let texts: Vec<_> = graphics
        .iter()
        .filter(|g| matches!(g, Graphic::Text { .. }))
        .collect();
    assert_eq!(texts.len(), 1, "{texts:?}");
    assert!(matches!(
        texts[0],
        Graphic::Text { text, layer, size, position, .. }
            if text == "${REFERENCE}" && layer == "F.Fab" && *size == 0.26
                && *position == (0.0, 1.17)
    ));
}

#[test]
fn legacy_reference_and_value_text_are_not_duplicated_as_graphics() {
    let source = r#"(footprint "Legacy"
  (layer "F.Cu")
  (fp_text reference "REF**" (at 0 -1) (layer "F.SilkS"))
  (fp_text value "Legacy" (at 0 1) (layer "F.Fab"))
  (fp_text user "visible" (at 0 0) (layer "F.Fab")))"#;

    let graphics = extract_graphic_definitions(source).unwrap();

    assert_eq!(graphics.len(), 1, "{graphics:?}");
    assert!(matches!(
        &graphics[0],
        copperpour_ipc::IpcGraphicDefinition::Text { text, .. } if text == "visible"
    ));
}

#[test]
fn a_bare_pads_only_footprint_extracts_no_graphics() {
    assert!(extract_graphic_definitions(FOOTPRINT).unwrap().is_empty());
}

/// No IPC address: a different error proves the tool refused before trying IPC.
pub(super) use copperpour_tool_api::test_support::test_ctx;

pub(super) fn result_text(res: &CallToolResult) -> String {
    copperpour_tool_api::test_support::result_text(res).to_owned()
}

/// #1663: what KiCad's `GetItemsById` resolves a repaired footprint's KIID
/// to decides the refusal and its advice. Repair Board renews every item but
/// a footprint field other than Reference and Value, a point inside a
/// footprint and a table cell (`BOARD::RepairDuplicateItemUuids`).
#[test]
fn a_kiid_that_resolves_elsewhere_names_the_item_and_what_to_do() {
    use copperpour_ipc::builders::pack_any;
    use copperpour_ipc::proto::kiapi::board::types::{
        Field, FootprintInstance, Group, ReferencePoint, TableCell,
    };
    use copperpour_ipc::proto::kiapi::common::types::Kiid;

    let kiid = "fp-r1";
    let id = |value: &str| {
        Some(Kiid {
            value: value.to_string(),
        })
    };
    let footprint = |value: &str| {
        pack_any(
            &FootprintInstance {
                id: id(value),
                ..Default::default()
            },
            "kiapi.board.types.FootprintInstance",
        )
    };
    let field = |name: &str| {
        pack_any(
            &Field {
                name: name.to_string(),
                ..Default::default()
            },
            "kiapi.board.types.Field",
        )
    };
    let point = |parent: Option<Kiid>| {
        pack_any(
            &ReferencePoint {
                id: id(kiid),
                parent,
                ..Default::default()
            },
            "kiapi.board.types.ReferencePoint",
        )
    };
    let group = pack_any(
        &Group {
            id: id(kiid),
            ..Default::default()
        },
        "kiapi.board.types.Group",
    );
    let cell = pack_any(&TableCell::default(), "kiapi.board.types.TableCell");

    let footprints: std::collections::HashMap<String, usize> =
        [(kiid.to_string(), 1), ("fp-u1".to_string(), 1)].into();
    assert_eq!(
        kiid_resolution_refusal(kiid, &[footprint(kiid)], &footprints),
        None
    );
    let renew = "run Tools > Repair Board in KiCad, which keeps each footprint's KIID and gives \
                 the other items new ones, then retry";
    let recreate = "Tools > Repair Board does not renew its KIID, so delete it in KiCad and add \
                    it again, then retry";
    let duplicate = "Tools > Repair Board does not renew its KIID and KiCad does not let this \
                     field be deleted, so duplicate the footprint that holds it in KiCad, which \
                     gives the copy's items new KIIDs, delete the original, then run the dry run \
                     again";
    for (items, what, advice) in [
        (vec![group.clone()], "a Group".to_string(), renew),
        (vec![footprint(kiid), group], "a Group".to_string(), renew),
        (
            vec![footprint("fp-other")],
            "a FootprintInstance".to_string(),
            renew,
        ),
        (
            vec![field("Reference")],
            "the footprint field \"Reference\"".to_string(),
            renew,
        ),
        (
            vec![field("Value")],
            "the footprint field \"Value\"".to_string(),
            renew,
        ),
        (
            vec![field("Datasheet")],
            "the footprint field \"Datasheet\"".to_string(),
            duplicate,
        ),
        (
            vec![field("Description")],
            "the footprint field \"Description\"".to_string(),
            duplicate,
        ),
        (
            vec![field("MPN")],
            "the footprint field \"MPN\"".to_string(),
            recreate,
        ),
        // KiCad sends an empty `Any` for an item it cannot serialize.
        (
            vec![prost_types::Any::default()],
            "an item KiCad's API does not describe".to_string(),
            renew,
        ),
        // KiCad names the board as a board-level point's parent.
        (vec![point(id("board-uuid"))], "a point".to_string(), renew),
        (
            vec![point(id("fp-u1"))],
            "a point inside a footprint".to_string(),
            recreate,
        ),
        (vec![cell], "a table cell".to_string(), recreate),
    ] {
        assert_eq!(
            kiid_resolution_refusal(kiid, &items, &footprints).as_deref(),
            Some(
                format!(
                    "KiCad's API resolves this footprint's KIID {kiid} to {what} instead of the \
                     footprint, so the repair would update that item; {advice}"
                )
                .as_str()
            ),
            "{what}"
        );
    }
    assert_eq!(
        kiid_resolution_refusal(kiid, &[], &footprints).as_deref(),
        Some(
            "KiCad's API resolves this footprint's KIID fp-r1 to no item, so the repair could \
             not land; run the dry run again"
        )
    );
}

/// #1663: within one `UpdateItems`, KiCad caches every item inside a sent
/// footprint under its KIID before it looks up the next footprint, so an item
/// of any kind, in any field, that carries another sent footprint's KIID is
/// found: one table over every place `FOOTPRINT::Serialize` puts a KIID.
#[test]
fn a_kiid_another_sent_footprint_carries_is_found_in_any_item() {
    use copperpour_ipc::builders::pack_any;
    use copperpour_ipc::proto::kiapi::board::types::{
        Barcode, BoardGraphicShape, BoardText, BoardTextBox, Dimension, Field, Footprint,
        FootprintInstance, Group, Pad, ReferenceImage, ReferencePoint, Table, TableCell, Zone,
    };
    use copperpour_ipc::proto::kiapi::common::types::Kiid;

    const A: &str = "0a1b2c3d-0000-4000-8000-00000000000a";
    const B: &str = "0a1b2c3d-0000-4000-8000-00000000000b";
    let b = || {
        Some(Kiid {
            value: B.to_string(),
        })
    };
    let text = || BoardText {
        id: b(),
        ..Default::default()
    };
    let field = || Field {
        text: Some(text()),
        ..Default::default()
    };
    let child = |any: prost_types::Any| FootprintInstance {
        definition: Some(Footprint {
            items: vec![any],
            ..Default::default()
        }),
        ..Default::default()
    };
    let cases: Vec<(&str, FootprintInstance)> = vec![
        (
            "pad",
            child(pack_any(
                &Pad {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.Pad",
            )),
        ),
        (
            "shape",
            child(pack_any(
                &BoardGraphicShape {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.BoardGraphicShape",
            )),
        ),
        (
            "text",
            child(pack_any(&text(), "kiapi.board.types.BoardText")),
        ),
        (
            "text box",
            child(pack_any(
                &BoardTextBox {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.BoardTextBox",
            )),
        ),
        (
            "zone",
            child(pack_any(
                &Zone {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.Zone",
            )),
        ),
        (
            "dimension",
            child(pack_any(
                &Dimension {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.Dimension",
            )),
        ),
        (
            "point",
            child(pack_any(
                &ReferencePoint {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.ReferencePoint",
            )),
        ),
        (
            "barcode",
            child(pack_any(
                &Barcode {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.Barcode",
            )),
        ),
        (
            "table",
            child(pack_any(
                &Table {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.Table",
            )),
        ),
        (
            "table cell",
            child(pack_any(
                &Table {
                    cells: vec![TableCell {
                        text_box: Some(BoardTextBox {
                            id: b(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
                "kiapi.board.types.Table",
            )),
        ),
        (
            "group",
            child(pack_any(
                &Group {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.Group",
            )),
        ),
        (
            "reference image",
            child(pack_any(
                &ReferenceImage {
                    id: b(),
                    ..Default::default()
                },
                "kiapi.board.types.ReferenceImage",
            )),
        ),
        (
            "user field",
            child(pack_any(&field(), "kiapi.board.types.Field")),
        ),
        (
            "Reference field",
            FootprintInstance {
                reference_field: Some(field()),
                ..Default::default()
            },
        ),
        (
            "Value field",
            FootprintInstance {
                value_field: Some(field()),
                ..Default::default()
            },
        ),
        (
            "Datasheet field",
            FootprintInstance {
                datasheet_field: Some(field()),
                ..Default::default()
            },
        ),
        (
            "Description field",
            FootprintInstance {
                description_field: Some(field()),
                ..Default::default()
            },
        ),
    ];
    let clean_b = FootprintInstance {
        id: b(),
        ..Default::default()
    }
    .encode_to_vec();
    for (name, mut a) in cases {
        a.id = Some(Kiid {
            value: A.to_string(),
        });
        let a = a.encode_to_vec();
        let found = kiids_carried_by_other_sent_footprints(&[(A, &a), (B, &clean_b)]);
        assert_eq!(
            found.into_iter().collect::<Vec<_>>(),
            [(B.to_string(), A.to_string())],
            "{name}"
        );
    }

    // A footprint's own KIID in its own message, and children whose parent
    // is their own footprint, name nothing.
    let own = FootprintInstance {
        id: Some(Kiid {
            value: A.to_string(),
        }),
        definition: Some(Footprint {
            items: vec![pack_any(
                &BoardGraphicShape {
                    parent: Some(Kiid {
                        value: A.to_string(),
                    }),
                    ..Default::default()
                },
                "kiapi.board.types.BoardGraphicShape",
            )],
            ..Default::default()
        }),
        ..Default::default()
    }
    .encode_to_vec();
    assert!(kiids_carried_by_other_sent_footprints(&[(A, &own), (B, &clean_b)]).is_empty());

    // A cross-reference to B, which KiCad stores as
    // `${<KIID>:VALUE}`, or B's bare KIID as text, is not an item with it.
    for content in [format!("${{{B}:VALUE}}"), B.to_string()] {
        let naming = FootprintInstance {
            id: Some(Kiid {
                value: A.to_string(),
            }),
            definition: Some(Footprint {
                items: vec![pack_any(
                    &BoardText {
                        text: Some(copperpour_ipc::proto::kiapi::common::types::Text {
                            text: content.clone(),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                    "kiapi.board.types.BoardText",
                )],
                ..Default::default()
            }),
            ..Default::default()
        }
        .encode_to_vec();
        assert!(
            kiids_carried_by_other_sent_footprints(&[(A, &naming), (B, &clean_b)]).is_empty(),
            "{content}"
        );
    }
}
