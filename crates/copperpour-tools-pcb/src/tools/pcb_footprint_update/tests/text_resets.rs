use super::*;

fn reset_with(
    current: &kiapi::board::types::FootprintInstance,
    source: &str,
    resets: Resets,
) -> Result<(PreparedUpdate, kiapi::board::types::FootprintInstance)> {
    let library = parse_library_footprint("Test:Socket", source)?;
    let prepared = build_updated_instance(
        current,
        &library,
        two_layers(),
        &BTreeMap::from([("ROW1".to_string(), 11), ("COL1".to_string(), 12)]),
        &BTreeSet::new(),
        resets,
    )?;
    let updated = kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice())?;
    Ok((prepared, updated))
}

fn reset(
    current: &kiapi::board::types::FootprintInstance,
    resets: Resets,
) -> (PreparedUpdate, kiapi::board::types::FootprintInstance) {
    reset_with(current, KICAD_LIBRARY_FOOTPRINT, resets).unwrap()
}

/// The library offset, turned with `current_instance`'s 37° about
/// (100, 50), and mirrored in y on the back.
fn library_position(local_y: f64, is_back: bool) -> (f64, f64) {
    let local_y = if is_back { -local_y } else { local_y };
    copperpour_sexp::geometry::transform_pad(0.0, local_y, 100.0, 50.0, 37.0)
}

/// Within the 1 nm that integer IPC coordinates round to.
fn near(position: [f64; 2], (x, y): (f64, f64)) -> bool {
    ((position[0] - x) * 1e6).abs() <= 1.0 && ((position[1] - y) * 1e6).abs() <= 1.0
}

#[test]
fn a_text_reset_takes_the_library_effects_and_keeps_text_layer_and_visibility() {
    for layer in [
        kiapi::board::types::BoardLayer::BlFCu,
        kiapi::board::types::BoardLayer::BlBCu,
    ] {
        let is_back = layer == kiapi::board::types::BoardLayer::BlBCu;
        let current = current_instance(layer);
        for resets in [BOTH, STYLES, POSITIONS] {
            let why = format!("{layer:?} {resets:?}");
            let (prepared, updated) = reset(&current, resets);
            assert!(
                prepared
                    .changed_domains
                    .contains(&ChangedDomain::TextEffects),
                "{why}"
            );
            let definition = updated.definition.as_ref().unwrap();
            for (name, placed, field, definition_field, local_y) in [
                (
                    FieldName::Reference,
                    &current.reference_field,
                    &updated.reference_field,
                    &definition.reference_field,
                    -4.0,
                ),
                (
                    FieldName::Value,
                    &current.value_field,
                    &updated.value_field,
                    &definition.value_field,
                    4.0,
                ),
            ] {
                let placed = placed.as_ref().unwrap();
                let field = field.as_ref().unwrap();
                assert_eq!(Some(field), definition_field.as_ref(), "{name} {why}");
                let effects = text_effects(field).unwrap();
                let before = text_effects(placed).unwrap();
                if resets.sizes_and_styles {
                    assert_eq!(effects.size_mm, LIBRARY_SIZE_MM, "{name} {why}");
                    assert_eq!(
                        effects.thickness_mm,
                        Some(LIBRARY_THICKNESS_MM),
                        "{name} {why}"
                    );
                } else {
                    assert_eq!(effects.size_mm, PLACED_SIZE_MM, "{name} {why}");
                    assert_eq!(effects.angle_degrees, before.angle_degrees, "{name} {why}");
                }
                if resets.positions {
                    assert!(
                        near(effects.position_mm, library_position(local_y, is_back)),
                        "{name} {why}: {:?}",
                        effects.position_mm
                    );
                } else {
                    assert_eq!(effects.position_mm, before.position_mm, "{name} {why}");
                }
                // Text, layer and visibility stay the placed field's.
                assert_eq!(field_text_value(field), field_text_value(placed), "{name}");
                assert_eq!(
                    field.text.as_ref().unwrap().layer,
                    placed.text.as_ref().unwrap().layer,
                    "{name} {why}"
                );
                assert_eq!(field.visible, placed.visible, "{name} {why}");
                let text_visible = |field: &kiapi::board::types::Field| {
                    field
                        .text
                        .as_ref()
                        .and_then(|text| text.text.as_ref())
                        .and_then(|text| {
                            text.attributes
                                .as_ref()
                                .map(|attributes| attributes.visible)
                        })
                };
                assert_eq!(text_visible(field), text_visible(placed), "{name} {why}");
                let change = prepared
                    .text_effects
                    .iter()
                    .find(|change| change.field == name)
                    .unwrap();
                assert_eq!(change.before, before, "{name} {why}");
                assert_eq!(change.after, effects, "{name} {why}");
            }
        }
    }
}

/// The CheaTAG board: the field already has the library's size and place,
/// but no thickness, which KiCad reports as a zero stroke width.
#[test]
fn a_field_missing_only_its_thickness_gets_the_library_thickness() {
    let (_, mut applied) = reset(
        &current_instance(kiapi::board::types::BoardLayer::BlFCu),
        BOTH,
    );
    for field in [&mut applied.reference_field, &mut applied.value_field] {
        let attributes = field
            .as_mut()
            .and_then(|field| field.text.as_mut())
            .and_then(|text| text.text.as_mut())
            .and_then(|text| text.attributes.as_mut())
            .unwrap();
        attributes.stroke_width = Some(builders::distance(0.0));
    }
    let definition = applied.definition.as_mut().unwrap();
    definition.reference_field = applied.reference_field.clone();
    definition.value_field = applied.value_field.clone();

    let (prepared, _) = reset(&applied, STYLES);
    let reference = &prepared.text_effects[0];
    assert_eq!(reference.field, FieldName::Reference);
    assert_eq!(reference.before.thickness_mm, None, "KiCad's default");
    assert_eq!(reference.after.thickness_mm, Some(LIBRARY_THICKNESS_MM));
    assert_eq!(reference.before.size_mm, reference.after.size_mm);

    // A board still at the default thickness does not hold the reset.
    let change = PlannedUpdate {
        reference: "SW1".to_string(),
        library_id: "Test:Socket".to_string(),
        kiid: "instance-kiid".to_string(),
        changed_domains: prepared.changed_domains.clone(),
        verify_reloaded_graphics: prepared.verify_reloaded_graphics,
        preserved: prepared.preserved.clone(),
        text_effects: prepared.text_effects.clone(),
        net_ties: Vec::new(),
        before: applied.clone(),
        expected_pads: None,
        expected_rule_areas: None,
        old_nets: prepared.old_nets.clone(),
        sends_open_polygon: prepared.sends_open_polygon,
    };
    let unchanged = builders::pack_any(&applied, "kiapi.board.types.FootprintInstance");
    assert_eq!(
        text_effects_not_held(&[unchanged], std::slice::from_ref(&change)),
        ["Reference field of SW1", "Value field of SW1"]
    );
    assert!(
        text_effects_not_held(
            std::slice::from_ref(&prepared.item),
            std::slice::from_ref(&change)
        )
        .is_empty()
    );
    // Gone from the board entirely is not held either.
    assert_eq!(text_effects_not_held(&[], &[change]).len(), 2);
}

#[test]
fn without_a_text_reset_placed_fields_are_kept() {
    let current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let (prepared, updated) = reset(&current, Resets::default());
    assert_eq!(updated.reference_field, current.reference_field);
    assert_eq!(updated.value_field, current.value_field);
    assert!(prepared.text_effects.is_empty());
    assert!(
        !prepared
            .changed_domains
            .contains(&ChangedDomain::TextEffects)
    );
}

#[test]
fn resetting_fields_that_already_hold_the_library_effects_changes_nothing() {
    for layer in [
        kiapi::board::types::BoardLayer::BlFCu,
        kiapi::board::types::BoardLayer::BlBCu,
    ] {
        for resets in [BOTH, STYLES, POSITIONS] {
            let (_, applied) = reset(&current_instance(layer), resets);
            let (again, _) = reset(&applied, resets);
            assert!(again.text_effects.is_empty(), "{layer:?} {resets:?}");
            assert!(
                !again.changed_domains.contains(&ChangedDomain::TextEffects),
                "{layer:?} {resets:?}: {:?}",
                again.changed_domains
            );
        }
    }
}

#[test]
fn a_library_field_with_nothing_to_reset_from_is_refused() {
    // KiCad's file without the Reference's `(at …)` has no typed form.
    let source = KICAD_LIBRARY_FOOTPRINT.replacen("\t\t(at 0 -4 0)\n", "", 1);
    assert_ne!(source, KICAD_LIBRARY_FOOTPRINT);
    let current = current_instance(kiapi::board::types::BoardLayer::BlFCu);
    let error = reset_with(&current, &source, STYLES).unwrap_err();
    assert!(
        format!("{error:#}").contains("library Reference field has no position"),
        "{error:#}"
    );
    assert!(reset_with(&current, &source, Resets::default()).is_ok());
}

#[test]
fn each_reset_is_part_of_the_plan_revision_and_unset_ones_are_not() {
    let (_temp, board, items) = plan_fixture();
    let plan = |flags: u8| {
        plan_updates(
            &board,
            &items,
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            &UpdateFilters {
                resets: Resets {
                    sizes_and_styles: flags & 1 != 0,
                    positions: flags & 2 != 0,
                    content: flags & 4 != 0,
                    fabrication_attributes: flags & 8 != 0,
                    clearance_overrides: flags & 16 != 0,
                },
                ..Default::default()
            },
            &kicad_10_0_8(),
        )
        .plan_revision
    };
    let revisions = (0..32).map(plan).collect::<BTreeSet<_>>();
    assert_eq!(revisions.len(), 32);
    // Unset flags serialize as they did before the flags existed.
    assert_eq!(
        serde_json::to_value(UpdateFilters::default()).unwrap(),
        serde_json::json!({ "references": null, "library_ids": null })
    );
}

#[tokio::test]
async fn served_reset_is_applied_and_read_back() {
    let (applied, mock) = served_reset(true).await;
    assert!(!applied.is_error);
    assert_eq!(result_json(&applied)["status"], "applied");
    assert_eq!(mock.capture.lock().unwrap().update_batches, vec![1]);
}

#[tokio::test]
async fn a_reset_the_board_does_not_hold_is_uncertain() {
    let (applied, mock) = served_reset(false).await;
    assert!(applied.is_error);
    let body = result_json(&applied);
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("Reference field of SW1")
    );
    assert_eq!(body["commit_acknowledged"], true);
    assert_eq!(body["unverified_footprints"][0]["reference"], "SW1");
    assert_eq!(body["outcome"]["status"], "uncertain");
    assert_eq!(body["outcome"]["requested"], 1);
    assert_eq!(body["outcome"]["completed"], 0);
    assert_eq!(body["outcome"]["failed"], 1);
    assert_eq!(body["outcome"]["retry"]["scope"], "inspect_target");
    assert_eq!(mock.capture.lock().unwrap().update_batches, vec![1]);
}

#[tokio::test]
async fn a_non_boolean_text_reset_is_refused_before_ipc() {
    let (_temp, board, _) = plan_fixture();
    let handler = served("").await;
    for field in [
        "reset_text_sizes_and_styles",
        "reset_text_positions",
        "reset_text_content",
        "reset_fabrication_attributes",
        "reset_clearance_overrides",
    ] {
        let result = served_call(
            &handler,
            serde_json::json!({ "board": board, field: "yes" }),
        )
        .await;
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument", "{field}");
        assert_eq!(body["error"]["field"], field);
        // The handler holds it too, for a call that skips dispatch.
        let direct = handle_update_footprints_from_library(
            &serde_json::json!({ "board": board, field: 1 }),
            &test_context(""),
        )
        .await
        .unwrap();
        assert_eq!(result_json(&direct)["error"]["field"], field);
    }
}

#[tokio::test]
async fn apply_sends_one_batch_in_one_commit() {
    let (_temp, board, items) = plan_fixture();
    let mock = spawn_planner_mock(&board, items[2].clone(), false);
    let context = test_context(mock.kicad.address());
    let dry_run =
        handle_update_footprints_from_library(&serde_json::json!({ "board": board }), &context)
            .await
            .unwrap();
    let revision = result_json(&dry_run)["plan_revision"]
        .as_str()
        .unwrap()
        .to_string();

    let applied = handle_update_footprints_from_library(
        &serde_json::json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": revision
        }),
        &context,
    )
    .await
    .unwrap();

    let applied = result_json(&applied);
    assert_eq!(applied["status"], "applied");
    assert_eq!(applied["coverage"]["changed"]["applied"], 1);
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 1);
    assert_eq!(capture.update_batches, vec![1]);
    assert_eq!(
        capture.commit_actions,
        vec![kiapi::common::commands::CommitAction::CmaCommit]
    );
}

#[tokio::test]
async fn failed_update_drops_the_single_commit() {
    let (_temp, board, items) = plan_fixture();
    let mock = spawn_planner_mock_keeping(&board, items, true, true);
    let handler = served(mock.kicad.address()).await;
    let dry_run = served_call(&handler, json!({ "board": board })).await;
    let revision = result_json(&dry_run)["plan_revision"]
        .as_str()
        .unwrap()
        .to_string();

    let failed = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": revision
        }),
    )
    .await;

    let body = result_json(&failed);
    assert_eq!(body["status"], "conflict");
    assert_eq!(body["outcome"]["status"], "failed");
    assert_eq!(body["outcome"]["source"], "live_editor");
    assert_eq!(body["outcome"]["requested"], 2);
    assert_eq!(body["outcome"]["completed"], 0);
    assert_eq!(body["outcome"]["retry"]["scope"], "whole_request");
    let replanned = result_json(&served_call(&handler, json!({"board": board})).await);
    assert_eq!(
        replanned["plan_revision"],
        result_json(&dry_run)["plan_revision"]
    );
    assert_eq!(replanned["coverage"]["changed"]["planned"], 2);
    let capture = mock.capture.lock().unwrap();
    assert_eq!(capture.begin_count, 1);
    assert_eq!(capture.update_batches, vec![2]);
    assert_eq!(
        capture.commit_actions,
        vec![kiapi::common::commands::CommitAction::CmaDrop]
    );
}
