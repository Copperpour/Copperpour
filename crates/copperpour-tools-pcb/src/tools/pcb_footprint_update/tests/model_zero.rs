//! A stock 3D model with `-0` in its rotation, as KiCad 10.0.9 reports it
//! (#1812, `kicad10_ufl_model.README.md`).

use super::*;
use serde_json::json;

const LIBRARY: &str =
    include_str!("../../../../../copperpour-core/tests/fixtures/kicad10_ufl_model.kicad_mod");
const FRONT_90: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad10_ufl_model_front_90_ipc.bin"
);

/// The served dry run for the captured footprint against `source` as its
/// library.
async fn plan(source: &str) -> serde_json::Value {
    let placed = decode_captured_footprint(FRONT_90);
    let id = placed.definition.as_ref().unwrap().id.as_ref().unwrap();
    let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, source);
    let item = builders::pack_any(&placed, "kiapi.board.types.FootprintInstance");
    let mock = spawn_planner_mock_on(&board, vec![item], false, true, (10, 0, 9));
    let handler = served(mock.kicad.address()).await;
    result_json(&served_call(&handler, json!({ "board": board })).await)
}

#[tokio::test]
async fn a_minus_zero_rotation_plans_nothing() {
    let plan = plan(LIBRARY).await;
    assert_eq!(plan["status"], "noop", "{plan}");
    assert_eq!(plan["coverage"]["unchanged"]["planned"], 1, "{plan}");
}

#[tokio::test]
async fn a_changed_model_is_still_planned() {
    for (from, to) in [
        ("(xyz -0 -0 -0)", "(xyz -0 -0 -90)"),
        ("(xyz -0 -0 -0)", "(xyz 0.001 -0 -0)"),
        ("(xyz 0 0 0)", "(xyz 0 0 -0.001)"),
        ("(xyz 1 1 1)", "(xyz 1 1.001 1)"),
    ] {
        assert_eq!(LIBRARY.matches(from).count(), 1, "{from}");
        let plan = plan(&LIBRARY.replace(from, to)).await;
        assert_eq!(
            plan["changes"][0]["changed_domains"],
            json!(["models"]),
            "{to}: {plan}"
        );
    }
}
