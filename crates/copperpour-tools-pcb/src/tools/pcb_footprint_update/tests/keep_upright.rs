use super::*;

// ─── #319: keep-upright text angles on back-side footprints ─────────────

fn board_text_angles(
    instance: &kiapi::board::types::FootprintInstance,
) -> Vec<(String, bool, f64)> {
    instance
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.BoardText"))
        .map(|item| {
            let bt = kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
            let text = bt.text.unwrap();
            let attributes = text.attributes.unwrap();
            (
                text.text,
                attributes.keep_upright,
                attributes.angle.map_or(0.0, |angle| angle.value_degrees),
            )
        })
        .collect()
}

fn mutate_board_text(
    instance: &mut kiapi::board::types::FootprintInstance,
    mut f: impl FnMut(&mut kiapi::board::types::BoardText),
) {
    for item in &mut instance.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.BoardText") {
            let mut bt = kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
            f(&mut bt);
            *item = copperpour_ipc::builders::pack_any(&bt, "kiapi.board.types.BoardText");
        }
    }
}

fn mutate_custom_field(
    instance: &mut kiapi::board::types::FootprintInstance,
    name: &str,
    mut f: impl FnMut(&mut kiapi::board::types::Field),
) {
    for item in &mut instance.definition.as_mut().unwrap().items {
        if item.type_url.ends_with("kiapi.board.types.Field") {
            let mut field = kiapi::board::types::Field::decode(item.value.as_slice()).unwrap();
            if field.name == name {
                f(&mut field);
                *item = copperpour_ipc::builders::pack_any(&field, "kiapi.board.types.Field");
            }
        }
    }
}

#[test]
fn back_side_keep_upright_user_text_matches_modulo_180_and_non_upright_exact() {
    // U3 is DIP-8 flipped left-to-right to B.Cu and turned to 90°.
    // KiCad 10.0.8 reports its keep-upright `${REFERENCE}` text at 0°,
    // while refresh builds 180°. Both draw the same, so no change is planned.
    let (current, updated, changed) = issue_283_refresh("U3", ISSUE_283_DIP8);
    assert_eq!(
        board_text_angles(&current),
        vec![("${REFERENCE}".to_string(), true, 0.0)]
    );
    assert_eq!(
        board_text_angles(&updated),
        vec![("${REFERENCE}".to_string(), true, 180.0)]
    );
    assert!(changed.is_empty(), "{changed:?}");

    // A 90° difference on a keep-upright text still plans graphics.
    let rotated_90 = ISSUE_283_DIP8.replace("(at 3.81 3.81 90)", "(at 3.81 3.81 0)");
    assert_ne!(rotated_90, ISSUE_283_DIP8);
    let (_, _, changed) = issue_283_refresh("U3", &rotated_90);
    assert_eq!(changed, BTreeSet::from([ChangedDomain::Graphics]));

    // A non-keep-upright text (`(unlocked yes)`) still compares modulo 360°,
    // so 0° vs 180° plans graphics.
    let unlocked_lib = ISSUE_283_DIP8.replace(
        "(fp_text user \"${REFERENCE}\"\n\t\t(at 3.81 3.81 90)",
        "(fp_text user \"${REFERENCE}\"\n\t\t(at 3.81 3.81 90)\n\t\t(unlocked yes)",
    );
    assert_ne!(unlocked_lib, ISSUE_283_DIP8);
    let mut unlocked_current = current.clone();
    mutate_board_text(&mut unlocked_current, |bt| {
        bt.text
            .as_mut()
            .unwrap()
            .attributes
            .as_mut()
            .unwrap()
            .keep_upright = false;
    });
    let library = parse_library_footprint("Package_DIP:DIP-8_W7.62mm", &unlocked_lib).unwrap();
    let prepared = build_updated_instance(
        &unlocked_current,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    assert_eq!(
        prepared.changed_domains,
        BTreeSet::from([ChangedDomain::Graphics])
    );
}

#[test]
fn back_side_keep_upright_custom_property_matches_modulo_180_and_non_upright_exact() {
    let library = parse_library_footprint("Package_DIP:DIP-8_W7.62mm", ISSUE_283_DIP8).unwrap();
    let mut flipped_180 = issue_283_capture("U3");
    mutate_custom_field(&mut flipped_180, "KiLib_Generator", |field| {
        let attrs = field
            .text
            .as_mut()
            .unwrap()
            .text
            .as_mut()
            .unwrap()
            .attributes
            .as_mut()
            .unwrap();
        assert!(attrs.keep_upright);
        let old = attrs.angle.map_or(0.0, |a| a.value_degrees);
        attrs.angle = Some(kiapi::common::types::Angle {
            value_degrees: within_a_turn(old + 180.0),
        });
    });
    let prepared = build_updated_instance(
        &flipped_180,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    assert!(
        prepared.changed_domains.is_empty(),
        "{:?}",
        prepared.changed_domains
    );

    // 90° difference on a keep-upright custom property still plans metadata.
    let mut rotated_90 = issue_283_capture("U3");
    mutate_custom_field(&mut rotated_90, "KiLib_Generator", |field| {
        let attrs = field
            .text
            .as_mut()
            .unwrap()
            .text
            .as_mut()
            .unwrap()
            .attributes
            .as_mut()
            .unwrap();
        let old = attrs.angle.map_or(0.0, |a| a.value_degrees);
        attrs.angle = Some(kiapi::common::types::Angle {
            value_degrees: within_a_turn(old + 90.0),
        });
    });
    let prepared = build_updated_instance(
        &rotated_90,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    assert_eq!(
        prepared.changed_domains,
        BTreeSet::from([ChangedDomain::Metadata])
    );

    // Non-keep-upright custom property differing by 180° still plans metadata.
    let unlocked_lib = ISSUE_283_DIP8.replace(
        "(property \"KiLib_Generator\" \"package/DIP/legacy\"",
        "(property \"KiLib_Generator\" \"package/DIP/legacy\"\n\t\t(unlocked yes)",
    );
    assert_ne!(unlocked_lib, ISSUE_283_DIP8);
    let unlocked_library =
        parse_library_footprint("Package_DIP:DIP-8_W7.62mm", &unlocked_lib).unwrap();
    let mut unlocked_180 = flipped_180;
    mutate_custom_field(&mut unlocked_180, "KiLib_Generator", |field| {
        field
            .text
            .as_mut()
            .unwrap()
            .text
            .as_mut()
            .unwrap()
            .attributes
            .as_mut()
            .unwrap()
            .keep_upright = false;
    });
    let prepared = build_updated_instance(
        &unlocked_180,
        &unlocked_library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    assert_eq!(
        prepared.changed_domains,
        BTreeSet::from([ChangedDomain::Metadata])
    );
}

#[test]
fn reset_field_effects_and_readback_compare_keep_upright_modulo_180() {
    let resets = Resets {
        sizes_and_styles: true,
        ..Default::default()
    };
    let library = parse_library_footprint("Package_DIP:DIP-8_W7.62mm", ISSUE_283_DIP8).unwrap();
    // Start from U3 after a reset so Reference and Value match the library
    // exactly, then shift Reference's angle by 180° (as a left-to-right flip
    // can leave it).
    let base_prepared = build_updated_instance(
        &issue_283_capture("U3"),
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        resets,
    )
    .unwrap();
    let aligned =
        kiapi::board::types::FootprintInstance::decode(base_prepared.item.value.as_slice())
            .unwrap();

    let shift_ref =
        |mut fp: kiapi::board::types::FootprintInstance, delta: f64, keep_upright: bool| {
            let attrs = fp
                .reference_field
                .as_mut()
                .unwrap()
                .text
                .as_mut()
                .unwrap()
                .text
                .as_mut()
                .unwrap()
                .attributes
                .as_mut()
                .unwrap();
            attrs.keep_upright = keep_upright;
            let old = attrs.angle.map_or(0.0, |a| a.value_degrees);
            attrs.angle = Some(kiapi::common::types::Angle {
                value_degrees: within_a_turn(old + delta),
            });
            fp
        };

    // Keep-upright Reference shifted by 180° plans no TextEffects.
    let prepared = build_updated_instance(
        &shift_ref(aligned.clone(), 180.0, true),
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        resets,
    )
    .unwrap();
    assert!(
        !prepared
            .changed_domains
            .contains(&ChangedDomain::TextEffects),
        "{:?}",
        prepared.changed_domains
    );
    assert!(prepared.text_effects.is_empty());

    // Keep-upright Reference shifted by 90° still plans TextEffects.
    let prepared = build_updated_instance(
        &shift_ref(aligned.clone(), 90.0, true),
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        resets,
    )
    .unwrap();
    assert!(
        prepared
            .changed_domains
            .contains(&ChangedDomain::TextEffects)
    );

    // Non-keep-upright Reference shifted by 180° still plans TextEffects.
    let unlocked_lib = ISSUE_283_DIP8.replace(
        "(property \"Reference\" \"REF**\"",
        "(property \"Reference\" \"REF**\"\n\t\t(unlocked yes)",
    );
    assert_ne!(unlocked_lib, ISSUE_283_DIP8);
    let unlocked_library =
        parse_library_footprint("Package_DIP:DIP-8_W7.62mm", &unlocked_lib).unwrap();
    let prepared = build_updated_instance(
        &shift_ref(aligned, 180.0, false),
        &unlocked_library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        resets,
    )
    .unwrap();
    assert!(
        prepared
            .changed_domains
            .contains(&ChangedDomain::TextEffects)
    );

    // Readback comparison (`effects_match`) follows the same rule.
    let base_effects = TextEffects {
        position_mm: [145.0, 95.0],
        angle_degrees: 0.0,
        size_mm: [1.0, 1.0],
        thickness_mm: Some(0.15),
        bold: false,
        italic: false,
        mirrored: true,
        keep_upright: true,
        horizontal_alignment: "HA_CENTER",
        vertical_alignment: "VA_CENTER",
    };
    let rotated_180 = TextEffects {
        angle_degrees: 180.0,
        ..base_effects.clone()
    };
    let rotated_90 = TextEffects {
        angle_degrees: 90.0,
        ..base_effects.clone()
    };
    assert!(effects_match(&base_effects, &rotated_180));
    assert!(!effects_match(&base_effects, &rotated_90));
    assert!(!effects_match(
        &TextEffects {
            keep_upright: false,
            ..base_effects
        },
        &TextEffects {
            keep_upright: false,
            ..rotated_180
        }
    ));
}
