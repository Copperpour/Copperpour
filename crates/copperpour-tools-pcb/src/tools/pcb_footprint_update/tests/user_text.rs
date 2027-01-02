use super::*;

/// The user text's effects that KiCad's API carries: justification,
/// mirror, bold, italic, line spacing and a `(size height width)` that is
/// not square (#85, item C).
const STYLED_USER_TEXT: &str = "(effects (font (size 0.8 0.6) (thickness 0.11) \
        (bold yes) (italic yes) (line_spacing 1.5)) (justify left bottom mirror))";

/// The styled user text, and a custom property justified the same way,
/// which the property reader already carried.
fn styled_library_footprint() -> String {
    let source = LIBRARY_FOOTPRINT
        .replacen(
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            STYLED_USER_TEXT,
            1,
        )
        .replacen(
            "  (property \"Datasheet\"",
            "  (property \"Note\" \"N\" (at 1 2 0) (layer \"F.Fab\")\n    \
                 (effects (font (size 1 1) (thickness 0.15)) (justify right bottom)))\n  \
                 (property \"Datasheet\"",
            1,
        );
    assert_eq!(source.matches("justify").count(), 2, "{source}");
    source
}

fn user_text_attributes(
    instance: &kiapi::board::types::FootprintInstance,
) -> kiapi::common::types::TextAttributes {
    let texts: Vec<_> = instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.BoardText"))
        .map(|item| kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap())
        .collect();
    assert_eq!(texts.len(), 1, "{texts:?}");
    texts[0].text.clone().unwrap().attributes.unwrap()
}

#[test]
fn parser_carries_user_text_effects() {
    use copperpour_ipc::{IpcTextHorizontal, IpcTextStyle, IpcTextVertical};

    let library = parse_library_footprint("Test:Socket", &styled_library_footprint()).unwrap();
    let (size, style) = library
        .graphics
        .iter()
        .find_map(|graphic| match graphic {
            copperpour_ipc::IpcGraphicDefinition::Text { size, style, .. } => {
                Some((*size, style.clone()))
            }
            _ => None,
        })
        .expect("the library footprint has a user text");
    assert_eq!(size, 0.8, "KiCad writes the height first");
    assert_eq!(
        style,
        IpcTextStyle {
            width: Some(0.6),
            bold: true,
            italic: true,
            line_spacing: 1.5,
            horizontal: IpcTextHorizontal::Left,
            vertical: IpcTextVertical::Bottom,
            mirrored: true,
        }
    );

    let plain = parse_library_footprint("Test:Socket", LIBRARY_FOOTPRINT).unwrap();
    assert!(plain.graphics.iter().any(|graphic| matches!(
        graphic,
        copperpour_ipc::IpcGraphicDefinition::Text { style, .. }
            if *style == IpcTextStyle::default()
    )));
}

/// The built text carries every effect as KiCad's `UnpackTextAttributes`
/// reads it. On the back, KiCad's `PCB_TEXT::Flip` keeps the
/// justification and toggles the mirror flag, so the library's mirrored
/// text reads unmirrored there. A second plan over the applied footprint
/// changes nothing at any rotation on either side.
#[test]
fn user_text_effects_build_as_kicad_reads_them_and_converge() {
    use kiapi::common::types::{HorizontalAlignment, VerticalAlignment};

    let library = parse_library_footprint("Test:Socket", &styled_library_footprint()).unwrap();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let routed = BTreeSet::from(["ROW1".to_string(), "COL1".to_string()]);
    for (layer, mirrored) in [
        (kiapi::board::types::BoardLayer::BlFCu, true),
        (kiapi::board::types::BoardLayer::BlBCu, false),
    ] {
        for rotation in [0.0, 90.0, 180.0, 270.0, 37.0] {
            let mut current = current_instance(layer);
            current.orientation = Some(kiapi::common::types::Angle {
                value_degrees: rotation,
            });
            let first = build_updated_instance(
                &current,
                &library,
                two_layers(),
                &net_codes,
                &routed,
                Resets::default(),
            )
            .unwrap();
            let applied =
                kiapi::board::types::FootprintInstance::decode(first.item.value.as_slice())
                    .unwrap();
            let attributes = user_text_attributes(&applied);
            let size = attributes.size.unwrap();
            assert_eq!((size.x_nm, size.y_nm), (600_000, 800_000), "width, height");
            assert!(attributes.bold && attributes.italic);
            assert_eq!(attributes.line_spacing, Some(1.5));
            assert_eq!(
                attributes.horizontal_alignment,
                HorizontalAlignment::HaLeft as i32
            );
            assert_eq!(
                attributes.vertical_alignment,
                VerticalAlignment::VaBottom as i32
            );
            assert_eq!(attributes.mirrored, mirrored, "{layer:?} at {rotation}");

            let second = build_updated_instance(
                &applied,
                &library,
                two_layers(),
                &net_codes,
                &routed,
                Resets::default(),
            )
            .unwrap();
            assert!(
                second.changed_domains.is_empty(),
                "{layer:?} at {rotation} degrees changed again: {:?}",
                second.changed_domains
            );
        }
    }
}

/// KiCad's `PCB_TEXT::KeepUpright`, which `FOOTPRINT::Rotate` (and so a
/// left-right flip) applies: a keep-upright text at 180° or more turns by
/// 180° and swaps both justifications. Seen live on KiCad 10.0.8, where a
/// back-side `LEM_LA25-NP` holds its `right bottom` pin numbers as
/// `left top`.
fn keep_upright_as_kicad(instance: &mut kiapi::board::types::FootprintInstance) -> usize {
    use kiapi::common::types::{HorizontalAlignment, VerticalAlignment};

    let turn = |text: &mut kiapi::board::types::BoardText| {
        let attributes = text.text.as_mut().unwrap().attributes.as_mut().unwrap();
        let angle = attributes.angle.unwrap().value_degrees.rem_euclid(360.0);
        if !attributes.keep_upright || angle < 180.0 {
            return 0;
        }
        attributes.angle = Some(kiapi::common::types::Angle {
            value_degrees: angle - 180.0,
        });
        attributes.horizontal_alignment = match attributes.horizontal_alignment() {
            HorizontalAlignment::HaLeft => HorizontalAlignment::HaRight,
            HorizontalAlignment::HaRight => HorizontalAlignment::HaLeft,
            other => other,
        } as i32;
        attributes.vertical_alignment = match attributes.vertical_alignment() {
            VerticalAlignment::VaTop => VerticalAlignment::VaBottom,
            VerticalAlignment::VaBottom => VerticalAlignment::VaTop,
            other => other,
        } as i32;
        1
    };
    let mut turned = 0;
    for item in &mut instance.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.BoardText") {
            let mut text = kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
            turned += turn(&mut text);
            *item = builders::pack_any(&text, "kiapi.board.types.BoardText");
        } else if item.type_url.ends_with("kiapi.board.types.Field") {
            let mut field = kiapi::board::types::Field::decode(item.value.as_slice()).unwrap();
            turned += turn(field.text.as_mut().unwrap());
            *item = builders::pack_any(&field, "kiapi.board.types.Field");
        }
    }
    turned
}

/// A justified keep-upright text or custom field KiCad turned back
/// upright reads as the library's at every rotation on either side; the
/// same turn without the swapped justification is a different text and
/// plans `graphics`.
#[test]
fn a_justified_text_kicad_kept_upright_plans_nothing() {
    let library = parse_library_footprint("Test:Socket", &styled_library_footprint()).unwrap();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let routed = BTreeSet::from(["ROW1".to_string(), "COL1".to_string()]);
    let build = |current: &kiapi::board::types::FootprintInstance| {
        build_updated_instance(
            current,
            &library,
            two_layers(),
            &net_codes,
            &routed,
            Resets::default(),
        )
        .unwrap()
    };
    let mut turned_any = 0;
    for layer in [
        kiapi::board::types::BoardLayer::BlFCu,
        kiapi::board::types::BoardLayer::BlBCu,
    ] {
        for rotation in [0.0, 90.0, 180.0, 270.0, 37.0, 217.0] {
            let mut current = current_instance(layer);
            current.orientation = Some(kiapi::common::types::Angle {
                value_degrees: rotation,
            });
            let mut held = kiapi::board::types::FootprintInstance::decode(
                build(&current).item.value.as_slice(),
            )
            .unwrap();
            let turned = keep_upright_as_kicad(&mut held);
            turned_any += turned;
            assert!(
                build(&held).changed_domains.is_empty(),
                "{layer:?} at {rotation}: {:?}",
                build(&held).changed_domains
            );

            if turned > 0 {
                // Turned without swapping: the text now hangs from its
                // other corner.
                let mut wrong = held.clone();
                for item in &mut wrong.definition.as_mut().unwrap().items {
                    if item.type_url.ends_with("kiapi.board.types.BoardText") {
                        let mut text =
                            kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
                        let attributes = text.text.as_mut().unwrap().attributes.as_mut().unwrap();
                        attributes.horizontal_alignment =
                            kiapi::common::types::HorizontalAlignment::HaLeft as i32;
                        attributes.vertical_alignment =
                            kiapi::common::types::VerticalAlignment::VaBottom as i32;
                        *item = builders::pack_any(&text, "kiapi.board.types.BoardText");
                    }
                }
                assert!(
                    build(&wrong)
                        .changed_domains
                        .contains(&ChangedDomain::Graphics),
                    "{layer:?} at {rotation}: an unswapped turn plans nothing"
                );
            }
        }
    }
    assert!(turned_any > 0, "no rotation left the text at 180° or more");
}

/// A text KiCad already holds with the library's effects plans nothing;
/// the same text with any one effect lost plans `graphics`, so a refresh
/// would put it back.
#[test]
fn a_lost_user_text_effect_plans_graphics() {
    let library = parse_library_footprint("Test:Socket", &styled_library_footprint()).unwrap();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let routed = BTreeSet::from(["ROW1".to_string(), "COL1".to_string()]);
    let build = |current: &kiapi::board::types::FootprintInstance| {
        build_updated_instance(
            current,
            &library,
            two_layers(),
            &net_codes,
            &routed,
            Resets::default(),
        )
        .unwrap()
    };
    let applied = kiapi::board::types::FootprintInstance::decode(
        build(&current_instance(kiapi::board::types::BoardLayer::BlFCu))
            .item
            .value
            .as_slice(),
    )
    .unwrap();
    assert!(build(&applied).changed_domains.is_empty());

    type Lose = fn(&mut kiapi::common::types::TextAttributes);
    let losses: [(&str, Lose); 6] = [
        ("bold", |attributes| attributes.bold = false),
        ("italic", |attributes| attributes.italic = false),
        ("line spacing", |attributes| {
            attributes.line_spacing = Some(1.0)
        }),
        ("mirror", |attributes| attributes.mirrored = false),
        ("justification", |attributes| {
            attributes.horizontal_alignment =
                kiapi::common::types::HorizontalAlignment::HaCenter as i32
        }),
        ("width", |attributes| {
            attributes.size = Some(builders::vec2(0.8, 0.8))
        }),
    ];
    for (name, lose) in losses {
        let mut lost = applied.clone();
        for item in &mut lost.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.BoardText") {
                let mut text =
                    kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
                lose(text.text.as_mut().unwrap().attributes.as_mut().unwrap());
                *item = builders::pack_any(&text, "kiapi.board.types.BoardText");
            }
        }
        assert!(
            build(&lost)
                .changed_domains
                .contains(&ChangedDomain::Graphics),
            "losing the {name} plans nothing: {:?}",
            build(&lost).changed_domains
        );
    }
}

#[test]
fn rebuilding_an_applied_instance_is_a_noop_at_every_rotation_and_side() {
    let library = parse_library_footprint("Test:Socket", KICAD_LIBRARY_FOOTPRINT).unwrap();
    let net_codes = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    let routed = BTreeSet::from(["ROW1".to_string(), "COL1".to_string()]);

    for layer in [
        kiapi::board::types::BoardLayer::BlFCu,
        kiapi::board::types::BoardLayer::BlBCu,
    ] {
        for rotation in [0.0, 90.0, 180.0, 270.0, 37.0] {
            let mut current = current_instance(layer);
            current.orientation = Some(kiapi::common::types::Angle {
                value_degrees: rotation,
            });
            let first = build_updated_instance(
                &current,
                &library,
                two_layers(),
                &net_codes,
                &routed,
                Resets::default(),
            )
            .unwrap();
            let applied =
                kiapi::board::types::FootprintInstance::decode(first.item.value.as_slice())
                    .unwrap();

            let second = build_updated_instance(
                &applied,
                &library,
                two_layers(),
                &net_codes,
                &routed,
                Resets::default(),
            )
            .unwrap();

            assert!(
                second.changed_domains.is_empty(),
                "{layer:?} at {rotation} degrees changed again: {:?}",
                second.changed_domains
            );
        }
    }
}

#[test]
fn kicad_roundtrip_defaults_do_not_create_false_pad_or_graphic_changes() {
    let library = parse_library_footprint("Test:Socket", LIBRARY_FOOTPRINT).unwrap();
    let current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let mut prepared =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    let mut roundtripped = prepared.clone();
    roundtripped.definition.as_mut().unwrap().items.reverse();
    roundtripped.attributes.as_mut().unwrap().mounting_style =
        kiapi::board::types::FootprintMountingStyle::FmsUnspecified as i32;
    prepared.attributes.as_mut().unwrap().mounting_style =
        kiapi::board::types::FootprintMountingStyle::FmsUnknown as i32;

    for item in &mut roundtripped.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
            pad.id = Some(kiapi::common::types::Kiid {
                value: format!("kicad-pad-{}", pad.number),
            });
            pad.net = Some(kiapi::board::types::Net::default());
            pad.pad_to_die_length = Some(kiapi::common::types::Distance { value_nm: 0 });
            pad.symbol_pin = Some(kiapi::board::types::SymbolPinInfo::default());
            pad.pad_to_die_delay = Some(kiapi::common::types::Time { value_as: 0 });
            let stack = pad.pad_stack.as_mut().unwrap();
            stack.layers.reverse();
            if stack.drill.is_none() {
                stack.drill = Some(kiapi::board::types::DrillProperties {
                    start_layer: kiapi::board::types::BoardLayer::BlUndefined as i32,
                    end_layer: kiapi::board::types::BoardLayer::BlUndefined as i32,
                    diameter: Some(builders::vec2(0.0, 0.0)),
                    shape: kiapi::board::types::DrillShape::DsUndefined as i32,
                    ..Default::default()
                });
            }
            // KiCad reports an inherited connection and the shape's
            // default spoke angle: 45° for the round pad, 90° for the
            // others (`PADSTACK::DefaultThermalSpokeAngleForShape`).
            let round = stack.copper_layers[0].shape
                == kiapi::board::types::PadStackShape::PssCircle as i32;
            stack.zone_settings = Some(kiapi::board::types::ZoneConnectionSettings {
                zone_connection: kiapi::board::types::ZoneConnectionStyle::ZcsInherited as i32,
                thermal_spokes: Some(kiapi::board::types::ThermalSpokeSettings {
                    angle: Some(kiapi::common::types::Angle {
                        value_degrees: if round { 45.0 } else { 90.0 },
                    }),
                    ..Default::default()
                }),
            });
            *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
        } else if item
            .type_url
            .ends_with("kiapi.board.types.BoardGraphicShape")
        {
            let mut graphic =
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap();
            graphic.id = Some(kiapi::common::types::Kiid {
                value: "kicad-graphic".to_string(),
            });
            graphic.net = Some(kiapi::board::types::Net::default());
            graphic
                .shape
                .as_mut()
                .unwrap()
                .attributes
                .as_mut()
                .unwrap()
                .stroke
                .as_mut()
                .unwrap()
                .style = kiapi::common::types::StrokeLineStyle::SlsSolid as i32;
            if let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(polyset)) = graphic
                .shape
                .as_mut()
                .and_then(|shape| shape.geometry.as_mut())
                && let Some(outline) = polyset
                    .polygons
                    .first_mut()
                    .and_then(|polygon| polygon.outline.as_mut())
            {
                outline.nodes.rotate_left(1);
                outline.nodes.reverse();
            }
            if let Some(kiapi::common::types::graphic_shape::Geometry::Rectangle(rectangle)) =
                graphic
                    .shape
                    .as_mut()
                    .and_then(|shape| shape.geometry.as_mut())
            {
                rectangle.corner_radius = Some(kiapi::common::types::Distance { value_nm: 0 });
            }
            *item = builders::pack_any(&graphic, "kiapi.board.types.BoardGraphicShape");
        }
    }

    let roundtripped_pads = normalized_items(roundtripped.definition.as_ref().unwrap(), "Pad")
        .unwrap()
        .into_iter()
        .map(|bytes| kiapi::board::types::Pad::decode(bytes.as_slice()).unwrap())
        .collect::<Vec<_>>();
    let prepared_pads = normalized_items(prepared.definition.as_ref().unwrap(), "Pad")
        .unwrap()
        .into_iter()
        .map(|bytes| kiapi::board::types::Pad::decode(bytes.as_slice()).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(roundtripped_pads, prepared_pads);
    assert!(
        changed_domains(&roundtripped, &prepared)
            .unwrap()
            .is_empty()
    );
}
