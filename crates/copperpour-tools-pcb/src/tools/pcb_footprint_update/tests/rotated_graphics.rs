use super::*;
use kiapi::board::types::{BoardGraphicShape, FootprintInstance};
use kiapi::common::types::graphic_shape::Geometry;
use serde_json::json;

const DIODE_LIBRARY: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/issue_1001_d_smb_kicad10.kicad_mod"
);
const CAPACITOR_LIBRARY: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
);
const DIODE_REOPENED: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_1001_d1_reopened.ipc.bin");
const CAPACITOR_REOPENED: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_1001_c1_reopened.ipc.bin");
const DIODE_EDITED: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_1001_d1_edited.ipc.bin");

const MOUNTING_HOLE_LIBRARY: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/issue_254_mountinghole_3.2mm_m3_kicad10.kicad_mod"
);
const ATPAK_LIBRARY: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/issue_1001_atpak_2_kicad10.kicad_mod"
);
const MOUNTING_HOLE_REOPENED: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_1001_h1_reopened.ipc.bin");
const ATPAK_REOPENED: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_1001_u1_reopened.ipc.bin");

const BUZZER_LIBRARY: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/issue_1001_tdk_buzzer_kicad10.kicad_mod"
);
const BUZZER_REOPENED: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/issue_1001_bz3_reopened.ipc.bin");

fn captured_footprint(value: &[u8]) -> prost_types::Any {
    prost_types::Any {
        type_url: "type.googleapis.com/kiapi.board.types.FootprintInstance".into(),
        value: value.to_vec(),
    }
}

#[tokio::test]
async fn reopened_rotated_footprints_plan_no_graphics_changes() {
    let (_temp, board) = libraries_project(&[
        ("Diode_SMD", "D_SMB", DIODE_LIBRARY),
        ("Capacitor_SMD", "C_0603_1608Metric", CAPACITOR_LIBRARY),
    ]);
    let mock = spawn_planner_mock_keeping(
        &board,
        vec![
            captured_footprint(DIODE_REOPENED),
            captured_footprint(CAPACITOR_REOPENED),
        ],
        false,
        true,
    );
    let handler = served(mock.kicad.address()).await;

    for reference in ["D1", "C1"] {
        let result = served_call(
            &handler,
            json!({ "board": board, "references": [reference] }),
        )
        .await;
        let body = result_json(&result);
        assert!(!result.is_error, "{reference}: {body}");
        assert_eq!(body["status"], "noop", "{reference}: {body}");
        assert_eq!(body["changes"], json!([]));
        assert_eq!(body["coverage"]["unchanged"]["planned"], 1);
    }
    assert_eq!(mock.capture.lock().unwrap().begin_count, 0);
}

#[test]
fn a_reopened_rotated_circle_matches() {
    assert_reopened_matches(
        "MountingHole:MountingHole_3.2mm_M3",
        MOUNTING_HOLE_LIBRARY,
        MOUNTING_HOLE_REOPENED,
    );
}

#[test]
fn reopened_rotated_polygon_vertices_match() {
    assert_reopened_matches("Package_TO_SOT_SMD:ATPAK-2", ATPAK_LIBRARY, ATPAK_REOPENED);
}

#[test]
fn a_reopened_rotated_arc_matches() {
    assert_reopened_matches(
        "Buzzer_Beeper:Buzzer_TDK_PS1240P02BT_D12.2mm_H6.5mm",
        BUZZER_LIBRARY,
        BUZZER_REOPENED,
    );
}

fn assert_reopened_matches(library_id: &str, source: &str, capture: &[u8]) {
    let library = parse_library_footprint(library_id, source).unwrap();
    let placed = FootprintInstance::decode(capture).unwrap();
    let prepared = build_updated_instance(
        &placed,
        &library,
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    assert!(
        prepared.changed_domains.is_empty(),
        "{library_id}: {:?}",
        prepared.changed_domains
    );
}

#[tokio::test]
async fn a_real_edit_to_a_rotated_segment_is_planned_and_applied() {
    let (_temp, board) = library_project("Diode_SMD", "D_SMB", DIODE_LIBRARY);
    let mock =
        spawn_planner_mock_keeping(&board, vec![captured_footprint(DIODE_EDITED)], false, true);
    let handler = served(mock.kicad.address()).await;

    let result = served_call(&handler, json!({ "board": board })).await;
    let plan = result_json(&result);
    assert!(!result.is_error, "{plan}");
    assert_eq!(plan["status"], "ready", "{plan}");
    assert_eq!(plan["changes"][0]["reference"], "D1");
    assert_eq!(plan["changes"][0]["changed_domains"], json!(["graphics"]));

    let applied = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(!applied.is_error, "{body}");
    assert_eq!(body["status"], "applied", "{body}");
    let after = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(after["status"], "noop", "{after}");
}

#[test]
fn an_unrelated_one_nanometre_segment_edit_is_still_a_change() {
    let library =
        parse_library_footprint("Capacitor_SMD:C_0603_1608Metric", CAPACITOR_LIBRARY).unwrap();
    let mut placed = FootprintInstance::decode(CAPACITOR_REOPENED).unwrap();
    let changed = placed
        .definition
        .as_mut()
        .unwrap()
        .items
        .iter_mut()
        .filter(|item| item.type_url.ends_with("BoardGraphicShape"))
        .any(|item| {
            let mut shape = BoardGraphicShape::decode(item.value.as_slice()).unwrap();
            let Some(Geometry::Segment(segment)) = shape.shape.as_mut().unwrap().geometry.as_mut()
            else {
                return false;
            };
            let start = segment.start.as_mut().unwrap();
            // The save/reopen fix shifts Y at this point, so moving X by 1 nm
            // can match neither the raw nor the reopened library segment.
            if (start.x_nm, start.y_nm) != (115_194_653, 95_491_906) {
                return false;
            }
            start.x_nm += 1;
            item.value = shape.encode_to_vec();
            true
        });
    assert!(changed, "the native segment to edit is present");
    let prepared = build_updated_instance(
        &placed,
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

#[tokio::test]
async fn rotated_graphics_readback_requires_the_sent_coordinates() {
    let (_temp, board) = library_project("Diode_SMD", "D_SMB", DIODE_LIBRARY);
    let edited = FootprintInstance::decode(DIODE_EDITED).unwrap();
    let mut reopened = FootprintInstance::decode(DIODE_REOPENED).unwrap();
    // Both captures are D1 at the same placement, on independently made boards.
    // Bind the reopened geometry to the KIID and parent used for the apply.
    let kiid = edited.id.as_ref().unwrap().value.clone();
    reopened.id = edited.id;
    reopened.parent = edited.parent;
    let observed = populate_child_parents(&captured_footprint(&reopened.encode_to_vec()));
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![captured_footprint(DIODE_EDITED)],
        false,
        true,
        (10, 0, 8),
        true,
        Some(vec![observed]),
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(plan["status"], "ready", "{plan}");
    assert_eq!(plan["changes"][0]["changed_domains"], json!(["graphics"]));

    let applied = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": plan["plan_revision"],
        }),
    )
    .await;
    let body = result_json(&applied);
    assert!(applied.is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("does not hold the planned library changes in [Graphics]"),
        "{body}"
    );
    assert_eq!(body["commit_acknowledged"], true);
    assert_eq!(
        body["unverified_footprints"],
        json!([{"reference": "D1", "kiid": kiid}])
    );
    assert_eq!(body["outcome"]["status"], "uncertain");
    assert_eq!(body["outcome"]["retry"]["scope"], "inspect_target");
}

fn capacitor_with_wider_pad() -> String {
    let source = CAPACITOR_LIBRARY.replacen("(size 0.9 0.95)", "(size 0.91 0.95)", 1);
    assert_ne!(source, CAPACITOR_LIBRARY);
    source
}

#[tokio::test]
async fn rotated_graphics_are_checked_after_a_pads_only_refresh() {
    let source = capacitor_with_wider_pad();
    let (_temp, board) = library_project("Capacitor_SMD", "C_0603_1608Metric", &source);
    let mut observed = FootprintInstance::decode(CAPACITOR_REOPENED).unwrap();
    let prepared = build_updated_instance(
        &observed,
        &parse_library_footprint("Capacitor_SMD:C_0603_1608Metric", &source).unwrap(),
        two_layers(),
        &BTreeMap::new(),
        &BTreeSet::new(),
        Resets::default(),
    )
    .unwrap();
    let sent = FootprintInstance::decode(prepared.item.value.as_slice()).unwrap();
    // KiCad keeps the changed pads but reports the saved graphics positions.
    let items = &mut observed.definition.as_mut().unwrap().items;
    items.retain(|item| !item.type_url.ends_with(".Pad"));
    items.extend(
        sent.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| item.type_url.ends_with(".Pad"))
            .cloned(),
    );
    let observed_item = populate_child_parents(&captured_footprint(&observed.encode_to_vec()));
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![captured_footprint(CAPACITOR_REOPENED)],
        false,
        true,
        (10, 0, 8),
        true,
        Some(vec![observed_item]),
    );
    let handler = served(mock.kicad.address()).await;
    let preview = result_json(&served_call(&handler, json!({"board": board})).await);
    assert_eq!(preview["status"], "ready", "{preview}");
    assert_eq!(preview["changes"][0]["reference"], "C1");
    assert_eq!(preview["changes"][0]["changed_domains"], json!(["pads"]));
    let result = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": preview["plan_revision"]
        }),
    )
    .await;
    let applied = result_json(&result);
    assert!(result.is_error, "{applied}");
    assert_eq!(
        applied["error"]["kind"], "mutation_outcome_uncertain",
        "{applied}"
    );
    assert!(
        applied["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("does not hold the sent library replacement in [Graphics]"),
        "{applied}"
    );
    assert_eq!(applied["commit_acknowledged"], true);
    assert_eq!(applied["outcome"]["retry"]["scope"], "inspect_target");
    let capture = mock.capture.lock().unwrap();
    let actually_sent =
        FootprintInstance::decode(capture.updated_items[0][0].value.as_slice()).unwrap();
    assert_eq!(
        changed_domains(&observed, &actually_sent).unwrap(),
        BTreeSet::from([ChangedDomain::Graphics])
    );
}

#[tokio::test]
async fn rotated_graphics_refresh_rejects_a_pre_upgrade_plan_revision() {
    // The unversioned planner returned this revision for these same inputs.
    let old_revision = "5bbf7dda46feb2ade7c0bda696d9aa5359db67c0ff3c9b245711aa57aac556f1";
    let source = capacitor_with_wider_pad();
    let (_temp, board) = library_project("Capacitor_SMD", "C_0603_1608Metric", &source);
    let mock = spawn_planner_mock_keeping(
        &board,
        vec![captured_footprint(CAPACITOR_REOPENED)],
        false,
        true,
    );
    let handler = served(mock.kicad.address()).await;
    let refused = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": old_revision,
        }),
    )
    .await;
    let body = result_json(&refused);
    assert_eq!(body["status"], "conflict", "{body}");
    assert_eq!(body["outcome"]["status"], "failed", "{body}");
    assert_eq!(
        body["diagnostics"][0]["code"], "stale_plan_revision",
        "{body}"
    );
    {
        let capture = mock.capture.lock().unwrap();
        assert_eq!(capture.begin_count, 0);
        assert!(capture.updated_items.is_empty());
    }
    let fresh = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(fresh["status"], "ready", "{fresh}");
    assert_eq!(fresh["changes"][0]["changed_domains"], json!(["pads"]));
    let applied = served_call(
        &handler,
        json!({
            "board": board,
            "dry_run": false,
            "expected_plan_revision": fresh["plan_revision"],
        }),
    )
    .await;
    let result = result_json(&applied);
    assert!(!applied.is_error, "{result}");
    assert_eq!(result["status"], "applied");
}
