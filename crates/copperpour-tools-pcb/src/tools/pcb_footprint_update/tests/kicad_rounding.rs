//! Stock footprints KiCad 10 placed off the right angles, as KiCad 11 reports
//! them: a pad or a rule-area corner is 1 nm from its library place (#1811,
//! `kicad11_rounding_ipc.README.md`).

use super::*;
use kiapi::board::types::{FootprintInstance, Pad};
use kiapi::common::types::Distance;
use serde_json::json;

const TAG_CONNECT: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_tag_connect_kicad10.kicad_mod"
);
const TAG_CONNECT_FRONT_1: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad11_rounding_tag_connect_front_1_ipc.bin"
);
const TAG_CONNECT_CORNER_FRONT_22_5: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad11_rounding_tag_connect_corner_front_22_5_ipc.bin"
);
const TAG_CONNECT_BACK_22_5: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad11_rounding_tag_connect_back_22_5_ipc.bin"
);
const TAG_CONNECT_BACK_37: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad11_rounding_tag_connect_back_37_ipc.bin"
);
const TAG_CONNECT_FRONT_90: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_tag_connect_front_90_ipc.bin"
);
const TAG_CONNECT_KICAD_10_FRONT_218_7: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad10_rounding_tag_connect_front_218_7_ipc.bin"
);

fn packed(footprint: &FootprintInstance) -> prost_types::Any {
    builders::pack_any(footprint, "kiapi.board.types.FootprintInstance")
}

/// The served dry run for a captured footprint against `source` as its
/// library.
async fn plan(capture: &[u8], source: &str) -> serde_json::Value {
    plan_on((11, 0, 0), decode_captured_footprint(capture), source).await
}

async fn plan_on(
    version: (u32, u32, u32),
    placed: FootprintInstance,
    source: &str,
) -> serde_json::Value {
    let id = placed.definition.as_ref().unwrap().id.as_ref().unwrap();
    let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, source);
    let mock = spawn_planner_mock_on(&board, vec![packed(&placed)], false, true, version);
    let handler = served(mock.kicad.address()).await;
    result_json(&served_call(&handler, json!({ "board": board })).await)
}

#[tokio::test]
async fn a_pad_or_rule_area_kicad_rounded_plans_nothing() {
    for capture in [TAG_CONNECT_BACK_22_5, TAG_CONNECT_BACK_37] {
        let plan = plan(capture, TAG_CONNECT).await;
        assert_eq!(plan["status"], "noop", "{plan}");
        assert_eq!(plan["coverage"]["unchanged"]["planned"], 1, "{plan}");
    }
}

/// The stock rule area is symmetric, so its corners round the same whichever
/// way they are turned first. This library's moved corner does not: KiCad 11
/// holds it 1 nm off, and the wrong way round it would stay in place.
#[tokio::test]
async fn a_rule_area_corner_is_rounded_the_way_kicad_turns_it() {
    let source = TAG_CONNECT.replace("(xy 1.27 -0.635)", "(xy 1.4 -0.5)");
    assert_ne!(source, TAG_CONNECT);
    let plan = plan(TAG_CONNECT_CORNER_FRONT_22_5, &source).await;
    assert_eq!(plan["status"], "noop", "{plan}");
}

/// Near a right angle every save can move a pad 1 nm further. This library has
/// pad 1 where ten roundings do not settle it. KiCad 10 saved the board and
/// KiCad 11 loaded it, which is two roundings.
#[tokio::test]
async fn a_pad_that_moves_at_every_save_plans_nothing() {
    let source = TAG_CONNECT.replace("(at -1.27 0.635)", "(at -1.5 0.48)");
    assert_ne!(source, TAG_CONNECT);
    let plan = plan(TAG_CONNECT_FRONT_1, &source).await;
    assert_eq!(plan["status"], "noop", "{plan}");
}

#[tokio::test]
async fn a_pad_or_rule_area_moved_10_nm_is_still_planned() {
    // The first pad is the one KiCad rounded.
    let pads = [
        ("(at 2.54 -1.016)", "(at 2.54001 -1.016)"),
        ("(at 2.54 -1.016)", "(at 2.54 -1.01601)"),
        ("(at -1.27 0.635)", "(at -1.27001 0.635)"),
        ("(at -1.27 0.635)", "(at -1.27 0.63501)"),
    ];
    let corners = [
        ("(xy 1.27 -0.635)", "(xy 1.27001 -0.635)"),
        ("(xy 1.27 -0.635)", "(xy 1.27 -0.63501)"),
    ];
    let pads = pads.map(|edit| (TAG_CONNECT_BACK_22_5, edit, "pads"));
    let corners = corners.map(|edit| (TAG_CONNECT_BACK_37, edit, "rule_areas"));
    for (capture, (from, to), domain) in pads.into_iter().chain(corners) {
        assert_eq!(TAG_CONNECT.matches(from).count(), 1, "{from}");
        let plan = plan(capture, &TAG_CONNECT.replace(from, to)).await;
        assert_eq!(
            plan["changes"][0]["changed_domains"],
            json!([domain]),
            "{to}: {plan}"
        );
    }
}

/// KiCad 10 leaves the corners as they are in its file. Under KiCad 11's
/// rounding this 1 nm move would come out as no change.
#[tokio::test]
async fn a_rule_area_on_kicad_10_is_compared_exactly() {
    let moved = TAG_CONNECT.replace("(xy -1.27 0.635)", "(xy -1.270001 0.635)");
    assert_ne!(moved, TAG_CONNECT);
    let placed = decode_captured_footprint(TAG_CONNECT_KICAD_10_FRONT_218_7);
    let plan = plan_on((10, 0, 9), placed.clone(), TAG_CONNECT).await;
    assert_eq!(plan["status"], "noop", "{plan}");
    let plan = plan_on((10, 0, 9), placed, &moved).await;
    let domains = &plan["changes"][0]["changed_domains"];
    assert_eq!(domains, &json!(["rule_areas"]), "{plan}");
}

/// Whatever the angle: at a right one nothing is rounded.
#[tokio::test]
async fn a_rule_area_the_board_lacks_is_planned() {
    for capture in [TAG_CONNECT_BACK_37, TAG_CONNECT_FRONT_90] {
        let mut placed = decode_captured_footprint(capture);
        let items = &mut placed.definition.as_mut().unwrap().items;
        items.retain(|item| !item.type_url.ends_with(".Zone"));
        let plan = plan_on((11, 0, 0), placed, TAG_CONNECT).await;
        assert_eq!(
            plan["changes"][0]["changed_domains"],
            json!(["rule_areas"]),
            "{plan}"
        );
    }
}

/// KiCad 11 rounds a pad as it takes it, so the readback right after the
/// commit already holds the captured places, not the ones sent. The removed
/// clearances have every pad compared a second time (`expected_pads`).
#[tokio::test]
async fn an_applied_pad_kicad_rounded_is_confirmed() {
    let held = decode_captured_footprint(TAG_CONNECT_BACK_22_5);
    let mut before = held.clone();
    for item in &mut before.definition.as_mut().unwrap().items {
        if item.type_url.ends_with(".Pad") {
            let mut pad = Pad::decode(item.value.as_slice()).unwrap();
            pad.position.as_mut().unwrap().x_nm += 100_000;
            pad.copper_clearance_override = Some(Distance { value_nm: 100_000 });
            item.value = pad.encode_to_vec();
        }
    }
    let id = held.definition.as_ref().unwrap().id.as_ref().unwrap();
    let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, TAG_CONNECT);
    let mock = spawn_planner_mock_with_readback(
        &board,
        vec![packed(&before)],
        false,
        true,
        (11, 0, 0),
        true,
        Some(vec![packed(&held)]),
    );
    let handler = served(mock.kicad.address()).await;
    let plan = result_json(&served_call(&handler, json!({ "board": board })).await);
    assert_eq!(plan["changes"][0]["changed_domains"], json!(["pads"]));
    let revision = &plan["plan_revision"];
    let apply = json!({ "board": board, "dry_run": false, "expected_plan_revision": revision });
    let applied = result_json(&served_call(&handler, apply).await);
    assert_eq!(applied["status"], "applied", "{applied}");
}
