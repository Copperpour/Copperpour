//! Footprints KiCad 10 placed from their library, as KiCad 11 reports them
//! (#1755, `kicad11_graphics_ipc.README.md`).

use super::*;
use serde_json::json;

const HIROSE: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_hirose_kicad10.kicad_mod"
);
const HIROSE_FRONT_180: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad11_graphics_hirose_front_180_ipc.bin"
);
const OSCILLATOR: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_oscillator_kicad10.kicad_mod"
);
const OSCILLATOR_FRONT_30: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/rule_areas_oscillator_front_30_kicad11_ipc.bin"
);
const ATPAK: &str = include_str!(
    "../../../../../copperpour-core/tests/fixtures/issue_1001_atpak_2_kicad10.kicad_mod"
);
const ATPAK_FRONT_37: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/kicad11_graphics_atpak_front_37_ipc.bin"
);

/// The served dry run for a captured footprint against `source` as its
/// library.
async fn plan(capture: &[u8], source: &str) -> serde_json::Value {
    let placed = decode_captured_footprint(capture);
    let id = placed.definition.as_ref().unwrap().id.as_ref().unwrap();
    let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, source);
    let item = builders::pack_any(&placed, "kiapi.board.types.FootprintInstance");
    let mock = spawn_planner_mock_on(&board, vec![item], false, true, (11, 0, 0));
    let handler = served(mock.kicad.address()).await;
    result_json(&served_call(&handler, json!({ "board": board })).await)
}

#[tokio::test]
async fn footprints_that_match_their_library_plan_nothing() {
    for (capture, source) in [
        (HIROSE_FRONT_180, HIROSE),
        (OSCILLATOR_FRONT_30, OSCILLATOR),
        (ATPAK_FRONT_37, ATPAK),
    ] {
        let plan = plan(capture, source).await;
        assert_eq!(plan["status"], "noop", "{plan}");
        assert_eq!(plan["coverage"]["unchanged"]["planned"], 1, "{plan}");
    }
}

/// 10 nm is past what loading a board moves a text by. The footprint is at
/// 180°, so each edit moves one coordinate.
#[tokio::test]
async fn a_moved_rectangle_corner_or_text_is_still_planned() {
    let text = "(fp_text user \"${REFERENCE}\"\r\n\t\t(at 0 0 0)";
    for (from, to) in [
        ("(end 2.6 2.79)", "(end 2.60001 2.79)"),
        ("(end 2.6 2.79)", "(end 2.6 2.79001)"),
        (text, &text.replace("(at 0 0 0)", "(at 0.00001 0 0)")),
        (text, &text.replace("(at 0 0 0)", "(at 0 0.00001 0)")),
    ] {
        let edited = HIROSE.replace(from, to);
        assert_ne!(edited, HIROSE);
        let plan = plan(HIROSE_FRONT_180, &edited).await;
        assert_eq!(
            plan["changes"][0]["changed_domains"],
            json!(["graphics"]),
            "{to}: {plan}"
        );
    }
}

/// A schematic field sits at the footprint's origin with the texts, and has
/// its own rounding or none. The refresh leaves it where it is and puts the
/// library's texts at their exact place.
#[tokio::test]
async fn a_board_field_beside_a_text_is_not_taken_for_it() {
    let moved_line = OSCILLATOR.replace("(start -1.11 0.32)", "(start -1.12 0.32)");
    let new_tags = ATPAK.replace("(tags \"ATPAK \")", "(tags \"ATPAK DPAK\")");
    for (capture, source, edited, (x_nm, y_nm)) in [
        (
            OSCILLATOR_FRONT_30,
            OSCILLATOR,
            &moved_line,
            (120_000_000, 140_000_000),
        ),
        (
            OSCILLATOR_FRONT_30,
            OSCILLATOR,
            &moved_line,
            (120_000_000, 139_999_999),
        ),
        (ATPAK_FRONT_37, ATPAK, &new_tags, (120_000_001, 160_000_001)),
    ] {
        assert_ne!(source, edited);
        let mut placed = decode_captured_footprint(capture);
        let mut mpn = field("MPN", "X", 0.0, 0.0, false);
        let text = mpn.text.as_mut().unwrap().text.as_mut().unwrap();
        text.position = Some(kiapi::common::types::Vector2 { x_nm, y_nm });
        let definition = placed.definition.as_mut().unwrap();
        let mpn = builders::pack_any(&mpn, "kiapi.board.types.Field");
        definition.items.insert(0, mpn);
        let id = definition.id.clone().unwrap();
        let item = builders::pack_any(&placed, "kiapi.board.types.FootprintInstance");

        let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, source);
        let mock = spawn_planner_mock_on(&board, vec![item.clone()], false, true, (11, 0, 0));
        let handler = served(mock.kicad.address()).await;
        let plan = result_json(&served_call(&handler, json!({ "board": board })).await);
        assert_eq!(plan["status"], "noop", "{plan}");

        let (_temp, board) = library_project(&id.library_nickname, &id.entry_name, edited);
        let mock = spawn_planner_mock_on(&board, vec![item], false, true, (11, 0, 0));
        let handler = served(mock.kicad.address()).await;
        let plan = result_json(&served_call(&handler, json!({ "board": board })).await);
        let revision = &plan["plan_revision"];
        let apply = json!({ "board": board, "dry_run": false, "expected_plan_revision": revision });
        let applied = result_json(&served_call(&handler, apply).await);
        assert_eq!(applied["status"], "applied", "{applied}");
        let plan = result_json(&served_call(&handler, json!({ "board": board })).await);
        assert_eq!(plan["status"], "noop", "{plan}");
    }
}
