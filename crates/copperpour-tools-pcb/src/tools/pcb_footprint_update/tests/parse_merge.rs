use super::*;

/// The serialization KiCad 10 actually writes — produced by running this
/// module's hand-written fixture through `kicad-cli fp upgrade` — parses,
/// and the two universal flags KiCad stamps into every saved footprint
/// (`embedded_fonts no`, `duplicate_pad_numbers_are_jumpers no`, plus
/// `remove_unused_layers no` on pads) do not refuse it. The hand-written
/// fixture alone cannot catch this class: it shares this module's own
/// assumptions about the format (see the fixtures-from-KiCad rule in
/// CONTRIBUTING).
#[test]
fn a_footprint_kicad_saved_is_accepted_not_refused() {
    let source = KICAD_LIBRARY_FOOTPRINT;
    let library = parse_library_footprint("Copperpour:Socket", source)
        .expect("KiCad's own serialization of the fixture must parse");
    assert_eq!(library.pads.len(), 4, "two '1' variants plus '2' and '3'");
    assert_eq!(
        library.graphics.len(),
        3,
        "one fp_line, one fp_poly, and KiCad's standard fab reference text"
    );
    assert!(library.graphics.iter().any(|graphic| {
        matches!(
            graphic,
            copperpour_ipc::IpcGraphicDefinition::Text {
                text,
                position,
                rotation,
                layer,
                size,
                stroke_width_mm,
                keep_upright: true,
                style: _,
            } if text == "${REFERENCE}"
                && *position == (0.0, 1.5)
                && *rotation == 0.0
                && layer == "F.Fab"
                && *size == 1.0
                && *stroke_width_mm == 0.15
        )
    }));
    assert_eq!(library.datasheet.as_deref(), Some("new-datasheet.pdf"));
    assert_eq!(
        library
            .properties
            .iter()
            .map(|property| (property.name.as_str(), field_text_value(property)))
            .collect::<Vec<_>>(),
        vec![
            ("KiLib_Generator", "konnect_test_generator"),
            ("AssemblyVendor", "Example Assembly"),
        ]
    );
    assert!(library.properties.iter().all(|property| !property.visible));
    assert_eq!(library.models.len(), 1);

    // The same flags at a non-default value carry semantics the typed
    // rebuild cannot represent, so they refuse rather than silently drop.
    let flipped = source.replace("(embedded_fonts no)", "(embedded_fonts yes)");
    assert_ne!(flipped, source);
    let error = parse_library_footprint("Copperpour:Socket", &flipped)
        .expect_err("embedded fonts must be refused")
        .to_string();
    assert!(error.contains("not supported"), "{error}");
}

#[test]
fn stock_kicad_generator_property_is_preserved_as_a_typed_field() {
    // Unmodified KiCad 10.0.5 standard-library output from
    // Capacitor_SMD.pretty/C_0603_1608Metric.kicad_mod. This is the stock
    // footprint that exposed #373; keeping its real generator-authored
    // shape prevents a synthetic fixture from agreeing with this parser.
    let source = include_str!(
        "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
    );
    let library = parse_library_footprint("Capacitor_SMD:C_0603_1608Metric", source)
        .expect("the stock KiCad generator footprint must parse losslessly");

    assert_eq!(library.pads.len(), 2);
    let generator = library
        .properties
        .iter()
        .find(|property| property.name == "KiLib_Generator")
        .expect("KiCad's generator property must remain a typed Field");
    assert_eq!(field_text_value(generator), "SMD_2terminal_chip_molded");
    assert!(!generator.visible);
    assert_eq!(library.models.len(), 1);
}

#[test]
fn visible_property_is_a_field_only_and_clause_order_does_not_change_its_angle() {
    let source = KICAD_LIBRARY_FOOTPRINT.replace(
        "\t\t(at 0.5 0.75 15)\n\t\t(layer \"F.Fab\")\n\t\t(hide yes)",
        "\t\t(layer \"F.Fab\")\n\t\t(hide no)\n\t\t(at 0.5 0.75 15)",
    );
    assert_ne!(source, KICAD_LIBRARY_FOOTPRINT);

    let library = parse_library_footprint("Copperpour:Socket", &source).unwrap();
    let property = library
        .properties
        .iter()
        .find(|property| property.name == "AssemblyVendor")
        .unwrap();
    assert!(property.visible);
    assert_eq!(
        property
            .text
            .as_ref()
            .unwrap()
            .text
            .as_ref()
            .unwrap()
            .attributes
            .as_ref()
            .unwrap()
            .angle
            .as_ref()
            .unwrap()
            .value_degrees,
        15.0
    );
    assert!(!library.graphics.iter().any(|graphic| matches!(
        graphic,
        copperpour_ipc::IpcGraphicDefinition::Text { text, .. }
            if text == "Example Assembly"
    )));
}

/// `preserved` must be a comparison of the rebuilt instance against the
/// board's, never a policy constant: when the two instances genuinely
/// diverge, the flags have to say so.
#[test]
fn preserved_flags_come_from_comparison_not_policy() {
    let pad = |number: &str, net: Option<&str>| {
        let item = kiapi::board::types::Pad {
            number: number.to_string(),
            net: net.map(|name| kiapi::board::types::Net {
                code: Some(kiapi::board::types::NetCode { value: 3 }),
                name: name.to_string(),
            }),
            ..Default::default()
        };
        builders::pack_any(&item, "kiapi.board.types.Pad")
    };
    let current = kiapi::board::types::FootprintInstance {
        position: Some(builders::vec2(10.0, 20.0)),
        orientation: Some(kiapi::common::types::Angle {
            value_degrees: 90.0,
        }),
        layer: kiapi::board::types::BoardLayer::BlFCu as i32,
        definition: Some(kiapi::board::types::Footprint {
            items: vec![pad("1", Some("GND"))],
            ..Default::default()
        }),
        ..Default::default()
    };
    let old_nets = BTreeMap::from([(
        "1".to_string(),
        kiapi::board::types::Net {
            code: Some(kiapi::board::types::NetCode { value: 3 }),
            name: "GND".to_string(),
        },
    )]);

    let identical = PreservedState::derive(&current, &current.clone(), &old_nets);
    assert!(
        identical.position
            && identical.rotation
            && identical.layer
            && identical.locked
            && identical.kiid
            && identical.symbol_path
            && identical.pad_nets
            && identical.instance_overrides,
        "an untouched instance preserves everything: {identical:?}"
    );

    let mut moved = current.clone();
    moved.position = Some(builders::vec2(99.0, 99.0));
    moved.definition.as_mut().unwrap().items = vec![pad("1", None)];
    let diverged = PreservedState::derive(&current, &moved, &old_nets);
    assert!(
        !diverged.position,
        "a moved instance must report position unpreserved"
    );
    assert!(
        !diverged.pad_nets,
        "a dropped pad net must report pad_nets unpreserved"
    );
    assert!(
        diverged.rotation && diverged.layer && diverged.kiid,
        "untouched fields stay preserved: {diverged:?}"
    );
}

#[test]
fn parses_supported_library_definition_without_dropping_domains() {
    let library = parse_library_footprint("Test:Socket", LIBRARY_FOOTPRINT).unwrap();

    assert_eq!(library.library_id, "Test:Socket");
    assert_eq!(
        library.definition.attributes.as_ref().unwrap().description,
        "updated description"
    );
    assert_eq!(
        library.definition.attributes.as_ref().unwrap().keywords,
        "keyboard socket"
    );
    assert_eq!(library.pads.len(), 4);
    assert_eq!(library.graphics.len(), 3);
    assert!(library.graphics.iter().any(|graphic| matches!(
        graphic,
        copperpour_ipc::IpcGraphicDefinition::Text {
            text,
            size,
            stroke_width_mm,
            ..
        } if text == "${REFERENCE}" && *size == 0.8 && *stroke_width_mm == 0.11
    )));
    assert_eq!(library.models.len(), 1);
    let model = &library.models[0];
    assert_eq!(model.filename, "../models/Socket.step");
    assert_eq!(model.offset.as_ref().unwrap().x_nm, 1.0);
    assert_eq!(model.scale.as_ref().unwrap().x_nm, -1.0);
    assert_eq!(model.rotation.as_ref().unwrap().z_nm, 45.0);
}

/// With both resets, the library's field text and fabrication attributes
/// replace the placed ones; DNP and "not in schematic" stay.
#[test]
fn merge_preserves_instance_state_and_nets_by_logical_pad_number() {
    let current = current_instance(kiapi::board::types::BoardLayer::BlBCu);
    let library = parse_library_footprint("Test:Socket", KICAD_LIBRARY_FOOTPRINT).unwrap();
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::from(["ROW1".to_string(), "COL1".to_string()]),
        Resets {
            content: true,
            fabrication_attributes: true,
            ..Resets::default()
        },
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();

    assert_eq!(updated.id, current.id);
    assert_eq!(updated.position, current.position);
    assert_eq!(updated.orientation, current.orientation);
    assert_eq!(updated.layer, current.layer);
    assert_eq!(updated.locked, current.locked);
    assert_eq!(updated.reference_field, current.reference_field);
    assert_eq!(updated.value_field, current.value_field);
    assert_eq!(
        field_text(updated.datasheet_field.as_ref()),
        "new-datasheet.pdf"
    );
    assert_eq!(
        updated
            .datasheet_field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .and_then(|text| text.attributes.as_ref()),
        current
            .datasheet_field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .and_then(|text| text.attributes.as_ref())
    );
    assert_eq!(
        field_text(updated.description_field.as_ref()),
        "new field description"
    );
    let attributes = updated.attributes.as_ref().unwrap();
    let current_attributes = current.attributes.as_ref().unwrap();
    assert_eq!(
        attributes.not_in_schematic,
        current_attributes.not_in_schematic
    );
    assert_eq!(
        attributes.do_not_populate,
        current_attributes.do_not_populate
    );
    assert!(attributes.exclude_from_position_files);
    assert!(!attributes.exclude_from_bill_of_materials);
    assert_eq!(
        attributes.mounting_style,
        kiapi::board::types::FootprintMountingStyle::FmsSmd as i32
    );
    assert_eq!(updated.overrides, current.overrides);
    assert_eq!(updated.symbol_path, current.symbol_path);
    assert_eq!(updated.symbol_sheet_name, current.symbol_sheet_name);
    assert_eq!(updated.symbol_sheet_filename, current.symbol_sheet_filename);
    assert_eq!(
        updated.symbol_footprint_filters,
        current.symbol_footprint_filters
    );

    let properties = decoded_custom_fields(&updated);
    assert_eq!(
        properties
            .iter()
            .map(|property| (property.name.as_str(), field_text_value(property)))
            .collect::<Vec<_>>(),
        vec![
            ("KiLib_Generator", "konnect_test_generator"),
            ("AssemblyVendor", "Example Assembly"),
        ]
    );
    let assembly = properties
        .iter()
        .find(|property| property.name == "AssemblyVendor")
        .unwrap();
    let assembly_text = assembly.text.as_ref().unwrap();
    assert_eq!(
        assembly_text.layer,
        kiapi::board::types::BoardLayer::BlBFab as i32
    );
    let text = assembly_text.text.as_ref().unwrap();
    let expected = copperpour_sexp::geometry::transform_pad(0.5, -0.75, 100.0, 50.0, 37.0);
    let actual = text.position.as_ref().unwrap();
    let actual = (
        builders::nm_to_mm(actual.x_nm),
        builders::nm_to_mm(actual.y_nm),
    );
    assert!((actual.0 - expected.0).abs() <= 0.000_001);
    assert!((actual.1 - expected.1).abs() <= 0.000_001);
    let attributes = text.attributes.as_ref().unwrap();
    assert!(attributes.mirrored);
    assert_eq!(
        attributes.angle.as_ref().unwrap().value_degrees,
        180.0 - 15.0 + 37.0
    );

    let pads = decoded_pads(&updated);
    assert_eq!(pads.iter().filter(|pad| pad.number == "1").count(), 2);
    assert!(
        pads.iter().filter(|pad| pad.number == "1").all(|pad| pad
            .net
            .as_ref()
            .map(|net| net.name.as_str())
            == Some("ROW1"))
    );
    assert_eq!(
        pads.iter()
            .find(|pad| pad.number == "2")
            .and_then(|pad| pad.net.as_ref())
            .map(|net| net.name.as_str()),
        Some("COL1")
    );
    assert!(
        pads.iter()
            .find(|pad| pad.number == "3")
            .unwrap()
            .net
            .is_none()
    );
    let flipped_pad = pads
        .iter()
        .find(|pad| pad.number == "3")
        .expect("new pad 3");
    let flipped_stack = flipped_pad.pad_stack.as_ref().expect("pad stack");
    assert_eq!(
        flipped_stack.layers,
        vec![kiapi::board::types::BoardLayer::BlBCu as i32],
        "a front-copper library pad moves to back copper with a B.Cu instance"
    );
    let expected = copperpour_sexp::geometry::transform_pad(0.0, -3.0, 100.0, 50.0, 37.0);
    let actual = flipped_pad.position.as_ref().expect("pad position");
    let actual = (
        builders::nm_to_mm(actual.x_nm),
        builders::nm_to_mm(actual.y_nm),
    );
    assert!((actual.0 - expected.0).abs() <= 0.000_001);
    assert!((actual.1 - expected.1).abs() <= 0.000_001);
    assert!(prepared.changed_domains.contains(&ChangedDomain::Pads));
    assert!(prepared.changed_domains.contains(&ChangedDomain::Graphics));
    assert!(prepared.changed_domains.contains(&ChangedDomain::Metadata));
    assert!(prepared.changed_domains.contains(&ChangedDomain::Models));
}

/// #831: on eight copper layers a back-side refresh of an In2.Cu footprint
/// puts its pads and text on In5.Cu and mirrors the text, as KiCad's own
/// flip of it does.
#[test]
fn refresh_checks_inner_copper_and_mirrors_it_on_the_back() {
    use kiapi::board::types::BoardLayer;

    let mut library = parse_library_footprint("Test:Socket", INNER_PAD_R0402).unwrap();
    let eight = CopperStack::new(8).unwrap();
    let nets = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    for (side, inner) in [
        (BoardLayer::BlFCu, BoardLayer::BlIn2Cu),
        (BoardLayer::BlBCu, BoardLayer::BlIn5Cu),
    ] {
        let prepared = build_updated_instance(
            &current_instance(side),
            &library,
            eight,
            &nets,
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap();
        let updated =
            kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
        let pad_layers = decoded_pads(&updated)
            .into_iter()
            .flat_map(|pad| pad.pad_stack.unwrap().layers)
            .collect::<Vec<_>>();
        assert_eq!(pad_layers, vec![inner as i32; 2], "{side:?}");
        let text = updated
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| item.type_url.ends_with("kiapi.board.types.BoardText"))
            .map(|item| kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap())
            .find(|text| text.text.as_ref().unwrap().text == "IN2")
            .expect("the In2.Cu library text");
        assert_eq!(text.layer, inner as i32, "{side:?}");
        assert_eq!(
            text.text.unwrap().attributes.unwrap().mirrored,
            side == BoardLayer::BlBCu,
            "KiCad mirrors the text when it flips it to In5.Cu"
        );
    }

    library
        .graphics
        .retain(|graphic| graphic.layer() != "In2.Cu");
    for side in [BoardLayer::BlFCu, BoardLayer::BlBCu] {
        let error = build_updated_instance(
            &current_instance(side),
            &library,
            two_layers(),
            &nets,
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "layer 'In2.Cu' is not on this 2-copper-layer board",
            "{side:?}"
        );
    }
}

#[test]
fn refresh_refuses_graphics_on_missing_inner_copper() {
    use kiapi::board::types::BoardLayer;

    let mut library = parse_library_footprint("Test:Socket", INNER_PAD_R0402).unwrap();
    for pad in &mut library.pads {
        pad.layers = vec!["F.Cu".to_string()];
    }
    let nets = BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]);
    for side in [BoardLayer::BlFCu, BoardLayer::BlBCu] {
        let error = build_updated_instance(
            &current_instance(side),
            &library,
            two_layers(),
            &nets,
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "layer 'In2.Cu' is not on this 2-copper-layer board",
            "{side:?}"
        );
    }
}

/// Without a reset, as KiCad's update dialog starts: Datasheet and
/// Description keep their placed text, and the footprint keeps its
/// mounting type and exclusions, although the library's differ.
#[test]
fn by_default_a_refresh_keeps_field_text_and_fabrication_attributes() {
    let current = current_instance(kiapi::board::types::BoardLayer::BlBCu);
    let library = parse_library_footprint("Test:Socket", KICAD_LIBRARY_FOOTPRINT).unwrap();
    let library_attributes = library.attributes.clone();
    assert!(library_attributes.exclude_from_position_files);
    assert!(!library_attributes.exclude_from_bill_of_materials);
    let prepared = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::from(["ROW1".to_string(), "COL1".to_string()]),
        Resets::default(),
    )
    .unwrap();
    let updated =
        kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();

    assert_eq!(
        field_text(updated.datasheet_field.as_ref()),
        "placed-datasheet"
    );
    assert_eq!(
        field_text(updated.description_field.as_ref()),
        "placed-description"
    );
    let definition = updated.definition.as_ref().unwrap();
    assert_eq!(field_text(definition.datasheet_field.as_ref()), "");
    assert_eq!(field_text(definition.description_field.as_ref()), "");
    assert_eq!(updated.attributes, current.attributes);
    assert!(
        !prepared
            .changed_domains
            .contains(&ChangedDomain::Attributes)
    );
}

#[test]
fn merge_preserves_instance_only_properties_and_refreshes_library_properties() {
    let mut current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let instance_only = field("InstanceNote", "keep this", 105.0, 55.0, false);
    let stale_library_property = field("AssemblyVendor", "old library value", 99.0, 49.0, true);
    current.definition.as_mut().unwrap().items.extend([
        builders::pack_any(&instance_only, "kiapi.board.types.Field"),
        builders::pack_any(&stale_library_property, "kiapi.board.types.Field"),
    ]);
    let library = parse_library_footprint("Test:Socket", KICAD_LIBRARY_FOOTPRINT).unwrap();

    // The library's property keeps the placed text unless the content is
    // reset, as KiCad's "Update/reset text content" decides.
    for (resets, assembly_vendor) in [
        (Resets::default(), "old library value"),
        (CONTENT, "Example Assembly"),
    ] {
        let prepared = build_updated_instance(
            &current,
            &library,
            two_layers(),
            &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
            &BTreeSet::new(),
            resets,
        )
        .unwrap();
        let updated =
            kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
        let properties = decoded_custom_fields(&updated);

        assert_eq!(
            properties
                .iter()
                .map(|property| property.name.as_str())
                .collect::<Vec<_>>(),
            vec!["InstanceNote", "KiLib_Generator", "AssemblyVendor"]
        );
        assert_eq!(
            properties
                .iter()
                .find(|property| property.name == "InstanceNote")
                .unwrap(),
            &instance_only
        );
        assert_eq!(
            field_text_value(
                properties
                    .iter()
                    .find(|property| property.name == "AssemblyVendor")
                    .unwrap()
            ),
            assembly_vendor,
            "{resets:?}"
        );
        assert!(prepared.changed_domains.contains(&ChangedDomain::Metadata));
    }
}

#[test]
fn merge_conflicts_when_library_removes_a_connected_logical_pad() {
    let current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let without_pad_two = LIBRARY_FOOTPRINT.replace(
            "  (pad \"2\" thru_hole circle (at 2 0) (size 3 3)\n    (layers \"*.Cu\" \"*.Mask\") (drill 1))\n",
            "",
        );
    let library = parse_library_footprint("Test:Socket", &without_pad_two).unwrap();

    let error = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::from(["COL1".to_string()]),
        Resets::default(),
    )
    .unwrap_err();

    assert!(error.to_string().contains("connected pad 2"), "{error:#}");
}

#[test]
fn parser_rejects_unsupported_children_before_any_update_can_be_built() {
    let unsupported = LIBRARY_FOOTPRINT.replace(
        "  (model \"../models/Socket.step\"",
        "  (zone (net 0) (layers \"F.Cu\"))\n  (model \"../models/Socket.step\"",
    );

    let error = parse_library_footprint("Test:Socket", &unsupported).unwrap_err();

    assert!(error.to_string().contains("zone"), "{error:#}");
}

#[test]
fn parser_names_unrepresentable_or_ambiguous_custom_properties() {
    let unsupported = KICAD_LIBRARY_FOOTPRINT.replace(
        "\t(property \"AssemblyVendor\" \"Example Assembly\"\n\t\t(at",
        "\t(property \"AssemblyVendor\" \"Example Assembly\"\n\t\t(future_clause yes)\n\t\t(at",
    );
    assert_ne!(unsupported, KICAD_LIBRARY_FOOTPRINT);
    let error = parse_library_footprint("Test:Socket", &unsupported).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("AssemblyVendor"), "{message}");
    assert!(message.contains("future_clause"), "{message}");

    let duplicate = KICAD_LIBRARY_FOOTPRINT.replace(
        "\"KiLib_Generator\" \"konnect_test_generator\"",
        "\"AssemblyVendor\" \"konnect_test_generator\"",
    );
    assert_ne!(duplicate, KICAD_LIBRARY_FOOTPRINT);
    let error = parse_library_footprint("Test:Socket", &duplicate).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("AssemblyVendor"), "{message}");
    assert!(message.contains("more than once"), "{message}");
}

#[test]
fn mandatory_properties_are_validated_and_duplicate_names_refuse() {
    let mut accepted = Vec::new();
    for (name, value) in [
        ("Reference", "REF**"),
        ("Value", "Socket"),
        ("Datasheet", "new-datasheet.pdf"),
        ("Description", "new field description"),
    ] {
        let authored = format!("\t(property \"{name}\" \"{value}\"\n\t\t(at");
        let unsupported = KICAD_LIBRARY_FOOTPRINT.replace(
            &authored,
            &format!("\t(property \"{name}\" \"{value}\"\n\t\t(future_clause yes)\n\t\t(at"),
        );
        assert_ne!(unsupported, KICAD_LIBRARY_FOOTPRINT);
        match parse_library_footprint("Test:Socket", &unsupported) {
            Ok(_) => accepted.push(format!("{name} unsupported clause")),
            Err(error) => {
                let message = error.to_string();
                assert!(message.contains(name), "{message}");
                assert!(message.contains("future_clause"), "{message}");
            }
        }

        let duplicate = KICAD_LIBRARY_FOOTPRINT.replace(
            "\"KiLib_Generator\" \"konnect_test_generator\"",
            &format!("\"{name}\" \"konnect_test_generator\""),
        );
        assert_ne!(duplicate, KICAD_LIBRARY_FOOTPRINT);
        match parse_library_footprint("Test:Socket", &duplicate) {
            Ok(_) => accepted.push(format!("{name} duplicate name")),
            Err(error) => {
                let message = error.to_string();
                assert!(message.contains(name), "{message}");
                assert!(message.contains("more than once"), "{message}");
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "parser accepted mandatory-property cases that must refuse: {}",
        accepted.join(", ")
    );
}

#[test]
fn repeated_scalar_property_clauses_refuse() {
    let mut accepted = Vec::new();
    let vendor_prefix = "\t(property \"AssemblyVendor\" \"Example Assembly\"\n\t\t(at 0.5 0.75 15)\n\t\t(layer \"F.Fab\")\n\t\t(hide yes)";
    for (clause, replacement) in [
        ("hide", format!("{vendor_prefix}\n\t\t(hide no)")),
        (
            "knockout",
            format!("{vendor_prefix}\n\t\t(knockout yes)\n\t\t(knockout no)"),
        ),
    ] {
        let repeated = KICAD_LIBRARY_FOOTPRINT.replace(vendor_prefix, &replacement);
        assert_ne!(repeated, KICAD_LIBRARY_FOOTPRINT);
        match parse_library_footprint("Test:Socket", &repeated) {
            Ok(_) => accepted.push(clause),
            Err(error) => {
                let message = error.to_string();
                assert!(message.contains("AssemblyVendor"), "{message}");
                assert!(message.contains(clause), "{message}");
            }
        }
    }

    let vendor_font = "\t\t\t\t(size 1 1)\n\t\t\t\t(thickness 0.15)\n\t\t\t)\n\t\t)\n\t)\n\t(attr";
    for (clause, repeated_clauses) in [
        ("bold", "\t\t\t\t(bold yes)\n\t\t\t\t(bold no)\n"),
        ("italic", "\t\t\t\t(italic yes)\n\t\t\t\t(italic no)\n"),
        (
            "line_spacing",
            "\t\t\t\t(line_spacing 1.1)\n\t\t\t\t(line_spacing 1.2)\n",
        ),
    ] {
        let replacement = vendor_font.replace("\t\t\t)\n", &format!("{repeated_clauses}\t\t\t)\n"));
        let repeated = KICAD_LIBRARY_FOOTPRINT.replace(vendor_font, &replacement);
        assert_ne!(repeated, KICAD_LIBRARY_FOOTPRINT);
        match parse_library_footprint("Test:Socket", &repeated) {
            Ok(_) => accepted.push(clause),
            Err(error) => {
                let message = error.to_string();
                assert!(message.contains("AssemblyVendor"), "{message}");
                assert!(message.contains(clause), "{message}");
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "parser accepted repeated scalar clauses that must refuse: {}",
        accepted.join(", ")
    );
}

#[test]
fn refresh_refuses_an_unrepresentable_layer_before_building_the_update() {
    let unsupported = LIBRARY_FOOTPRINT.replace("(layer \"F.SilkS\"))", "(layer \"User.999\"))");
    let library = parse_library_footprint("Test:Socket", &unsupported).unwrap();
    let current = current_instance(kiapi::board::types::BoardLayer::BlFCu);

    let error = build_updated_instance(
        &current,
        &library,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap_err();

    let message = format!("{error:#}");
    assert!(message.contains("User.999"), "{message}");
    assert!(message.contains("request was not sent"), "{message}");
}

#[test]
fn parser_rejects_lossy_graphic_and_pad_clauses() {
    for bad in ["(type zigzag)", "(type dash extra)"] {
        let invalid = LIBRARY_FOOTPRINT.replace(
            "(stroke (width 0.12) (type solid))",
            &format!("(stroke (width 0.12) {bad})"),
        );
        let error = parse_library_footprint("Test:Socket", &invalid).unwrap_err();
        assert!(
            error.to_string().contains("stroke type"),
            "{bad}: {error:#}"
        );
    }
}

/// `(unlocked yes)` is KiCad's "don't keep upright"; the Pico footprints
/// in KiCad 10's Module library carry it on their user texts. The refresh
/// accepts it and builds the text without keep-upright; `(unlocked no)`
/// and no clause keep it upright, KiCad's default.
#[test]
fn parser_carries_unlocked_user_text_as_not_kept_upright() {
    let keeps_upright = |source: &str| {
        parse_library_footprint("Test:Socket", source)
            .unwrap()
            .graphics
            .iter()
            .find_map(|graphic| match graphic {
                copperpour_ipc::IpcGraphicDefinition::Text { keep_upright, .. } => {
                    Some(*keep_upright)
                }
                _ => None,
            })
            .expect("the library footprint has a user text")
    };
    let with = |clause: &str| {
        let source = LIBRARY_FOOTPRINT.replacen(
            "(at 0 1.5 0) (layer \"F.Fab\")",
            &format!("(at 0 1.5 0) {clause} (layer \"F.Fab\")"),
            1,
        );
        assert_ne!(source, LIBRARY_FOOTPRINT);
        source
    };
    assert!(keeps_upright(LIBRARY_FOOTPRINT));
    assert!(!keeps_upright(&with("(unlocked yes)")));
    assert!(keeps_upright(&with("(unlocked no)")));
}

#[test]
fn parser_rejects_lossy_user_text_variants() {
    for (from, to, expected) in [
        (
            "(at 0 1.5 0) (layer \"F.Fab\")",
            "(at 0 1.5 0) (unlocked maybe) (layer \"F.Fab\")",
            "'unlocked' must be 'yes' or 'no'",
        ),
        (
            "(at 0 1.5 0) (layer \"F.Fab\")",
            "(at 0 1.5 0) (unlocked yes) (unlocked yes) (layer \"F.Fab\")",
            "duplicate 'unlocked'",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (face \"Arial\") (size 0.8 0.8) (thickness 0.11)))",
            "font clause 'face' is not supported losslessly",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11)) (justify left right))",
            "justification repeats or conflicts at 'right'",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11)) (justify mirror mirror))",
            "justification repeats or conflicts at 'mirror'",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11)) (justify center))",
            "justification 'center' is not supported losslessly",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11)) (justify left) (justify top))",
            "duplicate 'justify'",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11) (bold maybe)))",
            "font 'bold' must be 'yes' or 'no'",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11) (italic yes) (italic yes)))",
            "duplicate font 'italic'",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11) (line_spacing 0)))",
            "line spacing must be finite and positive",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8) (thickness 0.11)) (hide yes))",
            "effects clause 'hide' is not supported losslessly",
        ),
        (
            "(effects (font (size 0.8 0.8) (thickness 0.11)))",
            "(effects (font (size 0.8 0.8)))",
            "missing its thickness",
        ),
        (
            "(uuid \"f96c2efe-5925-4f74-81d2-f89a56f57e13\")",
            "(uuid \"f96c2efe-5925-4f74-81d2-f89a56f57e13\") (uuid \"duplicate\")",
            "multiple identifier clauses",
        ),
        (
            "(uuid \"f96c2efe-5925-4f74-81d2-f89a56f57e13\")",
            "(uuid \"f96c2efe-5925-4f74-81d2-f89a56f57e13\") (tstamp \"legacy-too\")",
            "multiple identifier clauses",
        ),
    ] {
        let unsupported = LIBRARY_FOOTPRINT.replacen(from, to, 1);
        let error = parse_library_footprint("Test:Socket", &unsupported).unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

/// A board footprint with two custom properties of one name is refused: the
/// merge could not tell which one the library's property replaces or which
/// placed text to keep (#1082).
#[test]
fn two_custom_properties_of_one_name_are_refused() {
    let library = parse_library_footprint("Test:Socket", KICAD_LIBRARY_FOOTPRINT).unwrap();
    for name in ["InstanceNote", "AssemblyVendor"] {
        let mut current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
        current.definition.as_mut().unwrap().items.extend([
            builders::pack_any(
                &field(name, "first", 105.0, 55.0, false),
                "kiapi.board.types.Field",
            ),
            builders::pack_any(
                &field(name, "second", 106.0, 56.0, false),
                "kiapi.board.types.Field",
            ),
        ]);
        let Err(error) = build_updated_instance(
            &current,
            &library,
            two_layers(),
            &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
            &BTreeSet::new(),
            Resets::default(),
        ) else {
            panic!("two properties named '{name}' were merged");
        };
        assert!(
            format!("{error:#}").contains(&format!("more than one custom property named '{name}'")),
            "{error:#}"
        );
    }
}
