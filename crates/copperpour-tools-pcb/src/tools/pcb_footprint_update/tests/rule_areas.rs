//! The rule-area readback of a served apply (#1047), against a mock KiCad.

use super::*;

const HIROSE: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_hirose_kicad10.kicad_mod"
);
const HIROSE_J2: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_hirose_back_0_ipc.bin"
);

/// A refresh that changes a rule area applies when KiCad keeps the update;
/// when KiCad's readback does not hold the planned rule areas, the apply is
/// reported as uncertain.
#[tokio::test]
async fn the_rule_areas_are_read_back_after_a_served_apply() {
    let current = decode_captured_footprint(HIROSE_J2);
    let id = current.definition.as_ref().unwrap().id.as_ref().unwrap();
    let library = HIROSE.replace("(tracks not_allowed)", "(tracks allowed)");
    assert_ne!(library, HIROSE);
    let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, &library);
    for keeps_updates in [true, false] {
        let mock = spawn_planner_mock_keeping(
            &board,
            vec![builders::pack_any(
                &current,
                "kiapi.board.types.FootprintInstance",
            )],
            false,
            keeps_updates,
        );
        let handler = served(mock.kicad.address()).await;
        let plan = result_json(&served_call(&handler, serde_json::json!({ "board": board })).await);
        assert_eq!(plan["status"], "ready", "{plan}");
        assert_eq!(
            plan["changes"][0]["changed_domains"],
            serde_json::json!(["rule_areas"]),
            "{plan}"
        );
        let body = result_json(
            &served_call(
                &handler,
                serde_json::json!({
                    "board": board,
                    "dry_run": false,
                    "expected_plan_revision": plan["plan_revision"],
                }),
            )
            .await,
        );
        if keeps_updates {
            assert_eq!(body["status"], "applied", "{body}");
        } else {
            assert_eq!(
                body["error"]["kind"], "mutation_outcome_uncertain",
                "{body}"
            );
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("planned rule areas"),
                "{body}"
            );
        }
    }
}
