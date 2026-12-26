//! #1899: a live footprint edit keeps the data only KiCad 11 has, or is
//! refused before KiCad changes anything, through served `tools/call`.
//!
//! The footprints are KiCad 11.0.0-rc1's own `GetItems` answers; see
//! `kicad11_only_fields.README.md` and `extruded_body_kicad11.README.md` in
//! `copperpour-ipc/tests/fixtures`.

use super::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
use crate::mcp::handler::McpHandler;
use crate::test_support::{isolated_issue_reporter, served_call};
use crate::tools::ServerConfig;
use copperpour_ipc::proto::kiapi;
use copperpour_tool_api::test_support::{MockIpcServer, result_json};
use prost::Message;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

fn captured(bytes: &[u8]) -> Vec<prost_types::Any> {
    kiapi::common::commands::GetItemsResponse::decode(bytes)
        .unwrap()
        .items
}

/// How many held items carry the fixture's custom property.
fn custom_properties(store: &Mutex<ItemStore>) -> usize {
    let key = b"Supplier";
    let store = store.lock().unwrap();
    let carries =
        |item: &&prost_types::Any| item.value.windows(key.len()).any(|window| window == key);
    store.items.iter().filter(carries).count()
}

/// Where the held footprints have the pad `id`.
fn pad_position(
    store: &ItemStore,
    id: &kiapi::common::types::Kiid,
) -> kiapi::common::types::Vector2 {
    use copperpour_ipc::builders::any_is;
    use kiapi::board::types::{FootprintInstance, Pad};
    store
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.FootprintInstance"))
        .flat_map(|item| {
            let footprint = FootprintInstance::decode(item.value.as_slice()).unwrap();
            footprint.definition.unwrap().items
        })
        .filter(|child| any_is(child, "kiapi.board.types.Pad"))
        .map(|child| Pad::decode(child.value.as_slice()).unwrap())
        .find(|pad| pad.id.as_ref() == Some(id))
        .and_then(|pad| pad.position)
        .unwrap()
}

fn square_at(centre: kiapi::common::types::Vector2) -> kiapi::common::types::PolygonWithHoles {
    use copperpour_ipc::builders::nm_to_mm;
    let (x, y) = (nm_to_mm(centre.x_nm), nm_to_mm(centre.y_nm));
    let corners = [(-0.4, -0.4), (0.4, -0.4), (0.4, 0.4), (-0.4, 0.4)];
    let outline = corners.map(|(dx, dy)| (x + dx, y + dy)).to_vec();
    let shape = copperpour_ipc::builders::board_polygon("F.Cu", 0.0, true, &[outline]);
    match shape.shape.unwrap().geometry {
        Some(kiapi::common::types::graphic_shape::Geometry::Polygon(mut set)) => {
            set.polygons.remove(0)
        }
        other => panic!("not a polygon: {other:?}"),
    }
}

/// What a move's copper check asks besides the items: the enabled layers, the
/// layers of each pad, all on the front here, and each pad's outline.
fn answer_copper_check(
    command: &prost_types::Any,
    store: &mut ItemStore,
) -> Option<prost_types::Any> {
    use copperpour_ipc::builders::pack_any;
    use kiapi::board::commands;
    use kiapi::board::types::BoardLayer;

    if command.type_url.ends_with("GetBoardEnabledLayers") {
        return Some(pack_any(
            &commands::BoardEnabledLayersResponse {
                copper_layer_count: 2,
                layers: vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32],
            },
            "kiapi.board.commands.BoardEnabledLayersResponse",
        ));
    }
    if command.type_url.ends_with("GetPadShapeAsPolygon") {
        let request = commands::GetPadShapeAsPolygon::decode(command.value.as_slice()).unwrap();
        let polygons = request
            .pads
            .iter()
            .map(|id| square_at(pad_position(store, id)))
            .collect();
        return Some(pack_any(
            &commands::PadShapeAsPolygonResponse {
                pads: request.pads,
                polygons,
            },
            "kiapi.board.commands.PadShapeAsPolygonResponse",
        ));
    }
    if !command.type_url.ends_with("CheckPadstackPresenceOnLayers") {
        return None;
    }
    let request =
        commands::CheckPadstackPresenceOnLayers::decode(command.value.as_slice()).unwrap();
    let entries = request
        .items
        .iter()
        .flat_map(|item| {
            request
                .layers
                .iter()
                .map(move |layer| commands::PadstackPresenceEntry {
                    item: Some(item.clone()),
                    layer: *layer,
                    presence: if *layer == BoardLayer::BlFCu as i32 {
                        commands::PadstackPresence::PspPresent as i32
                    } else {
                        commands::PadstackPresence::PspNotPresent as i32
                    },
                })
        })
        .collect();
    Some(pack_any(
        &commands::PadstackPresenceResponse { entries },
        "kiapi.board.commands.PadstackPresenceResponse",
    ))
}

/// A server on a mock KiCad that holds the items of a capture.
struct LiveBoard {
    board: std::path::PathBuf,
    store: Arc<Mutex<ItemStore>>,
    handler: McpHandler,
    _kicad: MockIpcServer,
    _dir: tempfile::TempDir,
}

impl LiveBoard {
    async fn holding(capture: &[u8]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb)").unwrap();
        let store = Arc::new(Mutex::new(ItemStore {
            items: captured(capture),
            ..Default::default()
        }));
        let kicad = spawn_kicad_holding_items(
            &board,
            vec!["GND"],
            store.clone(),
            |_| {},
            answer_copper_check,
        );
        let handler = McpHandler::new(ServerConfig {
            ipc_address: kicad.address().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Self {
            board,
            store,
            handler,
            _kicad: kicad,
            _dir: dir,
        }
    }
}

#[tokio::test]
async fn live_footprint_edits_keep_kicad_11_data_or_are_refused_untouched() {
    let live = LiveBoard::holding(include_bytes!(
        "../../../copperpour-ipc/tests/fixtures/kicad11_only_fields.ipc.bin"
    ))
    .await;
    let LiveBoard {
        board,
        store,
        handler,
        ..
    } = &live;
    let before = custom_properties(store);
    assert_eq!(before, 7);
    let (_reports, reporter, sent) = isolated_issue_reporter(handler);
    let calls = |reference: &str| {
        [
            (
                "move_component",
                json!({"board": board, "reference": reference, "x": 50.0, "y": 60.0}),
            ),
            (
                "set_component_placements",
                json!({"board": board, "placements": [
                    {"reference": reference, "x": 55.0, "y": 60.0, "rotation": 0.0}
                ]}),
            ),
        ]
    };

    for (tool, arguments) in calls("R1") {
        let updates = store.lock().unwrap().updates;
        let result = served_call(handler, tool, arguments).await;
        assert!(!result.is_error, "{tool}: {result:?}");
        assert_eq!(store.lock().unwrap().updates, updates + 1, "{tool}");
        assert_eq!(custom_properties(store), before, "{tool}");
    }

    let held = store.lock().unwrap().items.clone();
    for (tool, arguments) in calls("R2") {
        let result = served_call(handler, tool, arguments).await;
        assert!(result.is_error, "{tool}: {result:?}");
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.contains("footprint 'R2'") && message.contains("newer KiCad"),
            "{tool}: {message}"
        );
        assert_eq!(store.lock().unwrap().items, held, "{tool}");
    }
    assert!(reporter.list_pending().is_empty());
    assert_eq!(sent.load(Ordering::SeqCst), 0);
}

/// The position, and the extruded body as KiCad sent it, of each footprint.
fn extruded_bodies(
    store: &Mutex<ItemStore>,
) -> Vec<(kiapi::common::types::Vector2, prost_types::Any)> {
    let store = store.lock().unwrap();
    store
        .items
        .iter()
        .map(|item| {
            let footprint =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).unwrap();
            let body = footprint
                .definition
                .unwrap()
                .items
                .into_iter()
                .find(|child| copperpour_ipc::builders::any_is(child, "kiapi.board.types.Body3D"))
                .expect("an extruded body");
            (footprint.position.unwrap(), body)
        })
        .collect()
}

/// #1903: R1 is on the front and R2 on the back.
#[tokio::test]
async fn live_moves_and_turns_carry_an_extruded_body_unchanged() {
    let live = LiveBoard::holding(include_bytes!(
        "../../../copperpour-ipc/tests/fixtures/extruded_body_kicad11.ipc.bin"
    ))
    .await;
    let LiveBoard {
        board,
        store,
        handler,
        ..
    } = &live;
    let before = extruded_bodies(store);
    assert_eq!(before.len(), 2);

    for (tool, arguments) in [
        (
            "move_component",
            json!({"board": board, "reference": "R1", "x": 105.0, "y": 110.0}),
        ),
        (
            "move_component",
            json!({"board": board, "reference": "R2", "x": 125.0, "y": 110.0}),
        ),
        (
            "rotate_component",
            json!({"board": board, "reference": "R2", "rotation": 75.0}),
        ),
        (
            "set_component_placements",
            json!({"board": board, "placements": [
                {"reference": "R1", "x": 102.0, "y": 112.0, "rotation": 90.0},
                {"reference": "R2", "x": 122.0, "y": 112.0, "rotation": -45.0}
            ]}),
        ),
    ] {
        let updates = store.lock().unwrap().updates;
        let result = served_call(handler, tool, arguments).await;
        assert!(!result.is_error, "{tool}: {result:?}");
        assert_eq!(store.lock().unwrap().updates, updates + 1, "{tool}");
    }

    let after = extruded_bodies(store);
    for ((from, held), (to, body)) in before.iter().zip(&after) {
        assert_ne!(from, to);
        assert_eq!(held, body);
    }
}
