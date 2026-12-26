//! #1899: a live footprint edit keeps the data only KiCad 11 has, or is
//! refused before KiCad changes anything, through served `tools/call`.
//!
//! The footprints are KiCad 11.0.0-rc1's own `GetItems` answer; see
//! `copperpour-ipc/tests/fixtures/kicad11_only_fields.README.md`.

use super::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
use crate::mcp::handler::McpHandler;
use crate::test_support::{isolated_issue_reporter, served_call};
use crate::tools::ServerConfig;
use copperpour_ipc::proto::kiapi;
use copperpour_tool_api::test_support::result_json;
use prost::Message;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

fn captured() -> Vec<prost_types::Any> {
    let bytes =
        include_bytes!("../../../copperpour-ipc/tests/fixtures/kicad11_only_fields.ipc.bin");
    kiapi::common::commands::GetItemsResponse::decode(bytes.as_slice())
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

#[tokio::test]
async fn live_footprint_edits_keep_kicad_11_data_or_are_refused_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb)").unwrap();
    let store = Arc::new(Mutex::new(ItemStore::default()));
    store.lock().unwrap().items = captured();
    let before = custom_properties(&store);
    assert_eq!(before, 7);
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
    let (_reports, reporter, sent) = isolated_issue_reporter(&handler);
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
        let result = served_call(&handler, tool, arguments).await;
        assert!(!result.is_error, "{tool}: {result:?}");
        assert_eq!(store.lock().unwrap().updates, updates + 1, "{tool}");
        assert_eq!(custom_properties(&store), before, "{tool}");
    }

    let held = store.lock().unwrap().items.clone();
    for (tool, arguments) in calls("R2") {
        let result = served_call(&handler, tool, arguments).await;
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
