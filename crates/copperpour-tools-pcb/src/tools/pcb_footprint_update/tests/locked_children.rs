use super::*;
use kiapi::common::types::LockedState;
use serde_json::json;

const LOCKED_BEFORE_C1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_1569_locked_before_C1.ipc.bin"
);
const LOCKED_AFTER_C1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_1569_locked_after_C1.ipc.bin"
);
const LOCKED_BEFORE_Q1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_1569_locked_before_Q1.ipc.bin"
);
const LOCKED_AFTER_Q1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/issue_1569_locked_after_Q1.ipc.bin"
);

const C_0603_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
);
const SFH2201_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/custom_pads_sfh2201_kicad10.kicad_mod"
);
const PAD_OFFSET_MOD: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/issue_85_pad_offset.kicad_mod");
const PAD_OFFSET_Q1: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_85_pad_Q1.ipc.bin");
const RULE_AREAS_HIROSE_MOD: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_hirose_kicad10.kicad_mod"
);
const RULE_AREAS_HIROSE_J2: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_hirose_back_0_ipc.bin"
);

fn updated_c_0603_mod() -> String {
    let old = "(descr \"Capacitor SMD 0603 (1608 Metric), square (rectangular) end terminal, IPC-7351 nominal, (Body size source: IPC-SM-782 page 76, https://www.pcb-3d.com/wordpress/wp-content/uploads/ipc-sm-782a_amendment_1_and_2.pdf)\")";
    assert!(C_0603_MOD.contains(old));
    C_0603_MOD.replacen(old, "(descr \"Updated C_0603 description (#1569)\")", 1)
}

fn updated_sfh2201_mod() -> String {
    let old = "(descr \"PhotoDiode, Clear Silicone, Osram TOPLED, 4x5.09mm, area: 2.85x2.85mm, Orientation mark at cathode, https://dammedia.osram.info/media/resource/hires/osram-dam-25688470/SFH%202201%20A01_EN.pdf\")";
    assert!(SFH2201_MOD.contains(old));
    SFH2201_MOD.replacen(old, "(descr \"Updated SFH2201 description (#1569)\")", 1)
}

fn pack_instance(instance: &kiapi::board::types::FootprintInstance) -> prost_types::Any {
    builders::pack_any(instance, "kiapi.board.types.FootprintInstance")
}

#[test]
fn real_kicad_10_0_8_locked_captures_plan_noop() {
    let (_temp, board) = libraries_project(&[
        ("Capacitor_SMD", "C_0603_1608Metric", C_0603_MOD),
        ("OptoDevice", "Osram_SFH2201", SFH2201_MOD),
    ]);
    let net_codes = BTreeMap::from([("VCC".to_string(), 1), ("GND".to_string(), 2)]);
    let kicad = kicad_10_0_8();

    for (label, bytes) in [("C1", LOCKED_BEFORE_C1), ("Q1", LOCKED_BEFORE_Q1)] {
        let instance = decode_captured_footprint(bytes);
        assert_eq!(
            instance.locked,
            LockedState::LsLocked as i32,
            "{label} capture must be locked"
        );
        let pads = decoded_pads(&instance);
        assert!(!pads.is_empty(), "{label} must have pads");
        assert!(
            pads.iter()
                .all(|pad| pad.locked == LockedState::LsLocked as i32),
            "{label} KiCad 10.0.8 capture reports inherited LS_LOCKED on every pad"
        );

        let plan = plan_updates(
            &board,
            &[pack_instance(&instance)],
            two_layers(),
            &net_codes,
            &BTreeSet::new(),
            &UpdateFilters::default(),
            &kicad,
        );
        assert_eq!(
            plan.status,
            PlanStatus::Noop,
            "{label} unchanged locked footprint must plan noop: {:?}",
            plan.changes
        );
        assert_eq!(
            plan.coverage.unchanged.planned, 1,
            "{label} unchanged coverage: {:?}",
            plan.coverage
        );
        assert!(
            plan.skipped_footprints.is_empty(),
            "{label} skipped footprints must be empty: {:?}",
            plan.skipped_footprints
        );
        assert!(plan.changes.is_empty(), "{label} changes must be empty");
    }
}

#[tokio::test]
async fn served_refresh_of_real_kicad_10_0_8_locked_captures_applies_and_converges() {
    let c_mod = updated_c_0603_mod();
    let q_mod = updated_sfh2201_mod();

    for (label, lib_nick, entry, source, before_bytes, after_bytes) in [
        (
            "C1",
            "Capacitor_SMD",
            "C_0603_1608Metric",
            c_mod.as_str(),
            LOCKED_BEFORE_C1,
            LOCKED_AFTER_C1,
        ),
        (
            "Q1",
            "OptoDevice",
            "Osram_SFH2201",
            q_mod.as_str(),
            LOCKED_BEFORE_Q1,
            LOCKED_AFTER_Q1,
        ),
    ] {
        let (_temp, board) = library_project(lib_nick, entry, source);
        let before = decode_captured_footprint(before_bytes);
        let after = decode_captured_footprint(after_bytes);
        assert_eq!(after.locked, LockedState::LsLocked as i32);
        assert!(decoded_pads(&after)
            .iter()
            .all(|pad| pad.locked == LockedState::LsLocked as i32));

        let mock = spawn_planner_mock_with_readback(
            &board,
            vec![pack_instance(&before)],
            false,
            true,
            (10, 0, 8),
            true,
            Some(vec![pack_instance(&after)]),
        );
        let handler = served(mock.kicad.address()).await;

        let dry = served_call(&handler, json!({ "board": board })).await;
        let plan = result_json(&dry);
        assert!(!dry.is_error, "{label}: {plan}");
        assert_eq!(plan["status"], "ready", "{label}: {plan}");
        assert_eq!(
            plan["changes"][0]["changed_domains"],
            json!(["metadata"]),
            "{label} must only plan metadata, not spurious pads: {plan}"
        );

        let apply = served_call(
            &handler,
            json!({
                "board": board,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"],
            }),
        )
        .await;
        let applied = result_json(&apply);
        assert!(!apply.is_error, "{label}: {applied}");
        assert_eq!(applied["status"], "applied", "{label}: {applied}");
        assert_eq!(
            applied["outcome"]["status"], "complete",
            "{label}: {applied}"
        );
        assert_eq!(
            applied["changes"][0]["preserved"]["locked"], true,
            "{label}: {applied}"
        );
        assert_eq!(
            applied["changes"][0]["preserved"]["pad_nets"], true,
            "{label}: {applied}"
        );

        let next = result_json(&served_call(&handler, json!({ "board": board })).await);
        assert_eq!(next["status"], "noop", "{label} must converge: {next}");
    }
}

#[test]
fn child_lock_flags_are_normalized_across_every_child_type() {
    // 1. Pad.locked + expected_pads (`verify_pads == true`) on a locked footprint.
    {
        let library =
            parse_library_footprint("Package_TO_SOT_THT:TO-92_HandSolder", PAD_OFFSET_MOD).unwrap();
        let mut current = decode_captured_footprint(PAD_OFFSET_Q1);
        current.locked = LockedState::LsLocked as i32;
        for item in &mut current.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.Pad") {
                let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
                pad.locked = LockedState::LsLocked as i32;
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
            }
        }
        let prepared = build_updated_instance(
            &current,
            &library,
            CopperStack::new(4).unwrap(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap();
        assert!(
            prepared.changed_domains.is_empty(),
            "Pad.locked must not trigger a change: {:?}",
            prepared.changed_domains
        );
        assert_eq!(
            prepared.expected_pads.unwrap(),
            normalized_items(current.definition.as_ref().unwrap(), "Pad").unwrap(),
            "expected_pads must match locked pad readback"
        );
    }

    // 2. Pad.pad_stack.copper_layers[*].custom_shapes[*].locked.
    {
        let library = parse_library_footprint("OptoDevice:Osram_SFH2201", SFH2201_MOD).unwrap();
        let mut current = decode_captured_footprint(LOCKED_BEFORE_Q1);
        let mut marked = false;
        for item in &mut current.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.Pad") {
                let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice()).unwrap();
                if let Some(stack) = pad.pad_stack.as_mut() {
                    for layer in &mut stack.copper_layers {
                        for shape in &mut layer.custom_shapes {
                            shape.locked = LockedState::LsLocked as i32;
                            marked = true;
                        }
                    }
                }
                *item = builders::pack_any(&pad, "kiapi.board.types.Pad");
            }
        }
        assert!(marked, "Q1 fixture must contain custom pad shapes");
        let prepared = build_updated_instance(
            &current,
            &library,
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap();
        assert!(
            prepared.changed_domains.is_empty(),
            "custom_shapes[*].locked must not trigger a change: {:?}",
            prepared.changed_domains
        );
    }

    // 3. Zone.locked (rule areas) + expected_rule_areas + normalized_rule_areas.
    {
        let mut current = decode_captured_footprint(RULE_AREAS_HIROSE_J2);
        let id = current.definition.as_ref().unwrap().id.as_ref().unwrap();
        let lib_id = format!("{}:{}", id.library_nickname, id.entry_name);
        let library = parse_library_footprint(&lib_id, RULE_AREAS_HIROSE_MOD).unwrap();
        let mut marked = false;
        for item in &mut current.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.Zone") {
                let mut zone = kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap();
                zone.locked = LockedState::LsLocked as i32;
                *item = builders::pack_any(&zone, "kiapi.board.types.Zone");
                marked = true;
            }
        }
        assert!(marked, "Hirose fixture must contain a rule area zone");
        let prepared = build_updated_instance(
            &current,
            &library,
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap();
        assert!(
            !prepared.changed_domains.contains(&ChangedDomain::RuleAreas),
            "Zone.locked must not trigger RuleAreas: {:?}",
            prepared.changed_domains
        );
        let def = current.definition.as_ref().unwrap();
        assert_eq!(
            prepared.expected_rule_areas.unwrap(),
            normalized_items(def, "Zone").unwrap()
        );
        let updated =
            kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
        assert_eq!(
            normalized_rule_areas(def).unwrap(),
            normalized_rule_areas(updated.definition.as_ref().unwrap()).unwrap()
        );
    }

    // 4. Custom Field.text.locked (Metadata).
    {
        let library =
            parse_library_footprint("Capacitor_SMD:C_0603_1608Metric", C_0603_MOD).unwrap();
        let mut current = decode_captured_footprint(LOCKED_BEFORE_C1);
        let mut marked = false;
        for item in &mut current.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.Field") {
                let mut field = kiapi::board::types::Field::decode(item.value.as_slice()).unwrap();
                if let Some(text) = field.text.as_mut() {
                    text.locked = LockedState::LsLocked as i32;
                    marked = true;
                }
                *item = builders::pack_any(&field, "kiapi.board.types.Field");
            }
        }
        assert!(marked, "C1 fixture must contain a custom Field");
        let prepared = build_updated_instance(
            &current,
            &library,
            two_layers(),
            &BTreeMap::from([("VCC".to_string(), 1), ("GND".to_string(), 2)]),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap();
        assert!(
            prepared.changed_domains.is_empty(),
            "Field.text.locked must not trigger Metadata: {:?}",
            prepared.changed_domains
        );
    }

    // 5. BoardText.locked (Graphics).
    {
        let library = parse_library_footprint(ISSUE_283_DIP8_ID, ISSUE_283_DIP8).unwrap();
        let mut current = decode_captured_footprint(ISSUE_283_CAPTURES[2].1);
        let mut marked = false;
        for item in &mut current.definition.as_mut().unwrap().items {
            if item.type_url.ends_with("kiapi.board.types.BoardText") {
                let mut text =
                    kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
                text.locked = LockedState::LsLocked as i32;
                *item = builders::pack_any(&text, "kiapi.board.types.BoardText");
                marked = true;
            }
        }
        assert!(marked, "U3 DIP-8 fixture must contain a BoardText");
        let prepared = build_updated_instance(
            &current,
            &library,
            two_layers(),
            &BTreeMap::new(),
            &BTreeSet::new(),
            Resets::default(),
        )
        .unwrap();
        assert!(
            prepared.changed_domains.is_empty(),
            "BoardText.locked must not trigger Graphics: {:?}",
            prepared.changed_domains
        );
    }
}

#[tokio::test]
async fn served_apply_still_requires_footprint_lock_preservation() {
    let source = updated_c_0603_mod();
    let (_temp, board) = library_project("Capacitor_SMD", "C_0603_1608Metric", &source);
    let before = decode_captured_footprint(LOCKED_BEFORE_C1);
    let mut unlocked_after = decode_captured_footprint(LOCKED_AFTER_C1);
    unlocked_after.locked = LockedState::LsUnlocked as i32;

    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![pack_instance(&before)],
        false,
        true,
        (10, 0, 8),
        true,
        Some(vec![pack_instance(&unlocked_after)]),
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(plan["status"], "ready", "{plan}");

    let apply = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&apply);
    assert!(apply.is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["outcome"]["status"], "uncertain", "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("locked"),
        "{body}"
    );
}

#[tokio::test]
async fn locked_refresh_rejects_v4_plan_revision() {
    // `footprint-refresh-plan-v4` returned this revision for `LOCKED_BEFORE_C1`
    // against `updated_c_0603_mod()`.
    let v4_revision = "5bfb6057e54075ec054b2cee06bc5912fe022a60ff90a58e55349ff2caae7e5f";
    let source = updated_c_0603_mod();
    let (_temp, board) = library_project("Capacitor_SMD", "C_0603_1608Metric", &source);
    let before = decode_captured_footprint(LOCKED_BEFORE_C1);
    let after = decode_captured_footprint(LOCKED_AFTER_C1);
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![pack_instance(&before)],
        false,
        true,
        (10, 0, 8),
        true,
        Some(vec![pack_instance(&after)]),
    );
    let handler = served(mock.kicad.address()).await;

    let stale = result_json(
        &served_call(
            &handler,
            json!({
                "board": board,
                "dry_run": false,
                "expected_plan_revision": v4_revision,
            }),
        )
        .await,
    );
    assert_eq!(stale["status"], "conflict", "{stale}");
    assert_eq!(
        stale["diagnostics"][0]["code"], "stale_plan_revision",
        "{stale}"
    );
    assert_eq!(mock.capture.lock().unwrap().begin_count, 0);

    let fresh = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(fresh["status"], "ready", "{fresh}");
    assert_ne!(fresh["plan_revision"], v4_revision);
    let applied = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": fresh["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(!applied.is_error, "{body}");
    assert_eq!(body["status"], "applied", "{body}");
}
