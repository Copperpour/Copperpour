//! #2168: lock refusals and explicit overrides through the served tools.

use super::{flip::flip_test_footprint, library_ipc::flip_mock_footprints};
use crate::test_support::{RecordingCaptureSink, ok_json, result_json, served_call};
use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
use copperpour_ipc::builders::{pack_any, vec2};
use copperpour_ipc::proto::kiapi::{
    board::types::{BoardLayer, FootprintInstance},
    common::types::LockedState,
};
use prost::Message;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const BOARD: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../copperpour-core/tests/fixtures/locked_footprints_kicad10.kicad_pcb"
));

// MH1 is unlocked. Both locked targets must be reported before moving MH1.
fn requests(live: bool) -> impl Iterator<Item = (&'static str, Value)> {
    [
        (
            "move_component",
            json!({ "reference": "MH4", "x": 15, "y": 25}),
        ),
        (
            "rotate_component",
            json!({ "reference": "MH4", "rotation": 90}),
        ),
        (
            "flip_component",
            json!({ "reference": "MH4", "layer": "B.Cu"}),
        ),
        (
            "set_component_placements",
            json!({ "placements": [
                {"reference": "MH1", "x": 40, "y": 20, "rotation": 0},
                {"reference": "MH4", "x": 18, "y": 28, "rotation": 180},
                {"reference": "MH2", "x": 60, "y": 20, "rotation": 0}
            ]}),
        ),
        (
            "align_components",
            json!({ "references": ["MH1", "MH4", "MH2"], "axis": "y", "value": 50}),
        ),
        ("delete_component", json!({ "reference": "MH4"})),
    ]
    .into_iter()
    .filter(move |(tool, _)| live || !matches!(*tool, "align_components" | "delete_component"))
}

async fn assert_refused(
    handler: &crate::mcp::handler::McpHandler,
    board: &std::path::Path,
    live: bool,
) {
    for (tool, mut args) in requests(live) {
        args["board"] = json!(board);
        for dry_run in [false, true] {
            if dry_run {
                if tool == "delete_component" {
                    break;
                }
                args["dry_run"] = json!(true);
            }
            let result = served_call(handler, tool, args.clone()).await;
            let body = result_json(&result);
            assert!(result.is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
            assert_eq!(body["error"]["operation"], tool, "{body}");
            let reason = body["error"]["reasons"][0].as_str().unwrap();
            assert!(
                reason.contains("MH4") && reason.contains("include_locked"),
                "{body}"
            );
            if matches!(tool, "set_component_placements" | "align_components") {
                assert!(reason.contains("MH2") && !reason.contains("MH1"), "{body}");
            }
        }
    }
}

fn live_item(reference: &str, locked: LockedState) -> prost_types::Any {
    let mut fp = flip_test_footprint(reference, reference, BoardLayer::BlFCu);
    fp.locked = locked as i32;
    pack_any(&fp, "kiapi.board.types.FootprintInstance")
}

#[tokio::test]
async fn live_mutations_require_an_override_and_preserve_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("live.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    let items = vec![
        live_item("MH4", LockedState::LsLocked),
        live_item("MH1", LockedState::LsUnlocked),
        live_item("MH2", LockedState::LsLocked),
    ];
    let store = Arc::new(Mutex::new(ItemStore {
        items: items.clone(),
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |_| {},
        |command, held| {
            command
                .type_url
                .ends_with("FlipItems")
                .then(|| flip_mock_footprints(command, held))
        },
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reports = RecordingCaptureSink::install(&handler);
    assert_refused(&handler, &board, true).await;
    {
        let held = store.lock().unwrap();
        assert_eq!((held.updates, held.deletes), (0, 0));
        assert_eq!(held.items, items);
    }
    for (tool, mut args) in requests(true) {
        args["board"] = json!(board);
        args["include_locked"] = json!(true);
        ok_json(&served_call(&handler, tool, args).await);
        let held = store.lock().unwrap();
        let target = held
            .items
            .iter()
            .map(|item| FootprintInstance::decode(item.value.as_slice()).unwrap())
            .find(|fp| fp.id.as_ref().unwrap().value == "MH4");
        if tool == "delete_component" {
            assert!(target.is_none());
            assert_eq!(held.items.len(), 2);
            continue;
        }
        let fp = target.unwrap();
        assert_eq!(fp.locked, LockedState::LsLocked as i32, "{tool}");
        match tool {
            "move_component" => assert_eq!(fp.position, Some(vec2(15.0, 25.0))),
            "rotate_component" => assert_eq!(fp.orientation.unwrap().value_degrees, 90.0),
            "flip_component" => assert_eq!(fp.layer, BoardLayer::BlBCu as i32),
            "set_component_placements" => assert_eq!(fp.position, Some(vec2(18.0, 28.0))),
            "align_components" => assert_eq!(fp.position, Some(vec2(18.0, 50.0))),
            _ => unreachable!(),
        }
    }
    assert!(reports.captured().is_empty(), "{:?}", reports.captured());
}

#[tokio::test]
async fn saved_mutations_require_an_override_and_preserve_the_lock() {
    use copperpour_sexp::board::{
        footprint_locked, footprint_placement, footprint_reference_str, footprints,
    };
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("saved.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: format!("ipc://{}", dir.path().join("absent.sock").display()),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    assert_refused(&handler, &board, false).await;
    assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    for (tool, mut args) in requests(false) {
        args["board"] = json!(board);
        args["include_locked"] = json!(true);
        let before = std::fs::read(&board).unwrap();
        args["dry_run"] = json!(true);
        ok_json(&served_call(&handler, tool, args.clone()).await);
        assert_eq!(std::fs::read(&board).unwrap(), before);
        args["dry_run"] = json!(false);
        ok_json(&served_call(&handler, tool, args).await);
        let after = std::fs::read_to_string(&board).unwrap();
        let tree = copperpour_sexp::parse_sexp(&after).unwrap();
        let fp = footprints(&tree)
            .into_iter()
            .find(|fp| footprint_reference_str(fp) == Some("MH4"))
            .unwrap();
        assert!(footprint_locked(fp), "{tool}");
        let (x, y, angle) = footprint_placement(fp).unwrap();
        match tool {
            "move_component" => assert_eq!((x, y), (15.0, 25.0)),
            "rotate_component" => assert_eq!(angle, 90.0),
            "flip_component" => assert_eq!(fp.find_str("layer"), Some("B.Cu")),
            "set_component_placements" => assert_eq!((x, y, angle), (18.0, 28.0, 180.0)),
            _ => unreachable!(),
        }
    }
}

#[test]
fn legacy_inline_lock_blocks_a_move() {
    use super::super::closed_board::{
        ClosedBoardError, FootprintPlacementUpdate, prepare_closed_board_footprint_update,
    };
    let legacy = BOARD.replace("(locked yes)", "locked");
    let result = prepare_closed_board_footprint_update(
        &legacy,
        "MH4",
        FootprintPlacementUpdate::Move { x: 1.0, y: 2.0 },
        super::FootprintLocks::Refuse("move_component"),
    );
    assert!(matches!(
        result,
        Err(ClosedBoardError::LockedFootprints { .. })
    ));
}

#[test]
fn saved_empty_reference_flip_names_its_kiid() {
    use super::super::closed_board::{ClosedBoardError, prepare_closed_board_footprint_side};
    let tree = copperpour_sexp::parse_sexp(BOARD).unwrap();
    let mh4 = copperpour_sexp::board::footprints(&tree)
        .into_iter()
        .find(|fp| copperpour_sexp::board::footprint_reference_str(fp) == Some("MH4"))
        .unwrap();
    let uuid = mh4.find_str("uuid").unwrap().to_string();
    let unreferenced = BOARD.replace(
        "(property \"Reference\" \"MH4\"",
        "(property \"Reference\" \"\"",
    );
    let err = prepare_closed_board_footprint_side(
        &unreferenced,
        "",
        Some(&uuid),
        "B.Cu",
        super::FootprintLocks::Refuse("flip_component"),
    )
    .unwrap_err();
    match err {
        ClosedBoardError::LockedFootprints { operation, reason } => {
            assert_eq!(operation, "flip_component");
            assert!(reason.contains(&uuid), "{reason}");
        }
        other => panic!("expected LockedFootprints, got {other:?}"),
    }
}
