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
            message.contains("footprint 'R2'") && message.contains("ellipse graphic"),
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

/// Extract raw submessage content of `field_number` from protobuf `bytes`.
fn raw_submessage(bytes: &[u8], field_number: u32) -> Option<Vec<u8>> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    while !rest.is_empty() {
        let (number, wire) = decode_key(&mut rest).ok()?;
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).ok()?;
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => usize::try_from(decode_varint(&mut rest).ok()?).ok()?,
            WireType::StartGroup | WireType::EndGroup => return None,
        };
        let content = rest.get(..len)?;
        rest = &rest[len..];
        if number == field_number && wire == WireType::LengthDelimited {
            return Some(content.to_vec());
        }
    }
    None
}

fn raw_kiid(bytes: &[u8]) -> Option<String> {
    let content = raw_submessage(bytes, 1)?;
    kiapi::common::types::Kiid::decode(content.as_slice())
        .ok()
        .map(|k| k.value)
}

fn raw_post_machining(bytes: &[u8], pad_stack_field: u32, pm_field: u32) -> Option<Vec<u8>> {
    let stack = raw_submessage(bytes, pad_stack_field)?;
    raw_submessage(&stack, pm_field)
}

fn sorted_wire_fields(bytes: &[u8]) -> Vec<Vec<u8>> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    let mut fields = Vec::new();
    while !rest.is_empty() {
        let start = rest;
        let (_, wire) = decode_key(&mut rest).expect("valid field key");
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).expect("valid varint");
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => {
                usize::try_from(decode_varint(&mut rest).expect("valid length")).expect("fits")
            }
            WireType::StartGroup | WireType::EndGroup => panic!("unexpected group"),
        };
        rest = &rest[len..];
        fields.push(start[..start.len() - rest.len()].to_vec());
    }
    fields.sort_unstable();
    fields
}

/// #2077: served `query_pcb_items`, `query_vias`, `move_via`, and
/// `move_component` on a KiCad 11 board with post-machined vias and pads.
#[tokio::test]
async fn live_post_machined_vias_and_pads_query_and_move() {
    const FRONT_VIA: &str = "89bafc26-f4d9-4223-9ba3-6734d6283372";
    const BACK_VIA: &str = "76b04139-95d9-4192-b078-9165256a87f0";
    const PLAIN_VIA: &str = "4db91ab4-8301-414d-a6ee-d1d978dbcbb7";

    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb)").unwrap();
    let initial = captured(include_bytes!(
        "../../../copperpour-ipc/tests/fixtures/post_machined_via_kicad11.ipc.bin"
    ));
    let raw_front_pm = initial
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(FRONT_VIA))
        .and_then(|i| raw_post_machining(&i.value, 3, 12))
        .expect("front post-machining");
    let raw_back_pm = initial
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(BACK_VIA))
        .and_then(|i| raw_post_machining(&i.value, 3, 13))
        .expect("back post-machining");

    let store = Arc::new(Mutex::new(ItemStore {
        items: initial,
        ..Default::default()
    }));
    let kicad = spawn_kicad_holding_items(
        &board,
        vec!["GND"],
        store.clone(),
        |_| {},
        move |command, store| {
            use copperpour_ipc::builders::pack_any;
            use kiapi::common::commands;
            let url = command.type_url.as_str();
            if url.ends_with("GetItemsById") {
                let req = commands::GetItemsById::decode(command.value.as_slice()).unwrap();
                let ids: Vec<String> = req.items.into_iter().map(|id| id.value).collect();
                let items = store
                    .items
                    .iter()
                    .filter(|item| raw_kiid(&item.value).is_some_and(|id| ids.contains(&id)))
                    .cloned()
                    .collect();
                return Some(pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if url.ends_with("UpdateItems") {
                let req = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                let mut results = Vec::new();
                for item in req.items {
                    if let Some(id) = raw_kiid(&item.value)
                        && let Some(pos) = store
                            .items
                            .iter()
                            .position(|held| raw_kiid(&held.value).as_deref() == Some(&id))
                    {
                        store.items[pos] = item;
                    }
                    results.push(commands::ItemUpdateResult {
                        status: Some(commands::ItemStatus {
                            code: commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: None,
                    });
                }
                store.updates += 1;
                return Some(pack_any(
                    &commands::UpdateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: results,
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                ));
            }
            if url.ends_with("GetBoundingBox") {
                let req = commands::GetBoundingBox::decode(command.value.as_slice()).unwrap();
                let boxes = req
                    .items
                    .iter()
                    .map(|_| kiapi::common::types::Box2 {
                        position: Some(copperpour_ipc::builders::vec2(94.0, 99.0)),
                        size: Some(copperpour_ipc::builders::vec2(2.0, 5.0)),
                    })
                    .collect();
                return Some(pack_any(
                    &commands::GetBoundingBoxResponse {
                        items: req.items,
                        boxes,
                    },
                    "kiapi.common.commands.GetBoundingBoxResponse",
                ));
            }
            if url.ends_with("GetPadShapeAsPolygon") {
                let req =
                    kiapi::board::commands::GetPadShapeAsPolygon::decode(command.value.as_slice())
                        .unwrap();
                let polygons = req
                    .pads
                    .iter()
                    .map(|id| square_at(pad_position(store, id)))
                    .collect();
                return Some(pack_any(
                    &kiapi::board::commands::PadShapeAsPolygonResponse {
                        pads: req.pads,
                        polygons,
                    },
                    "kiapi.board.commands.PadShapeAsPolygonResponse",
                ));
            }
            if url.ends_with("GetBoardEnabledLayers")
                || url.ends_with("CheckPadstackPresenceOnLayers")
            {
                return answer_copper_check(command, store);
            }
            None
        },
    );
    let handler = McpHandler::new(ServerConfig {
        ipc_address: kicad.address().to_string(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();

    // Whole-board query_pcb_items succeeds and returns all 3 vias + J1.
    let result = served_call(
        &handler,
        "query_pcb_items",
        json!({
            "board": board,
            "region": {"x_min": 80.0, "y_min": 80.0, "x_max": 130.0, "y_max": 120.0}
        }),
    )
    .await;
    assert!(!result.is_error, "query_pcb_items: {result:?}");
    let body = result_json(&result);
    let vias = body["vias"].as_array().expect("vias array");
    for id in [FRONT_VIA, BACK_VIA, PLAIN_VIA] {
        assert!(
            vias.iter().any(|item| item["uuid"] == id),
            "missing via {id} in {body}"
        );
    }
    let footprints = body["footprints"].as_array().expect("footprints array");
    assert!(
        footprints.iter().any(|item| item["reference"] == "J1"),
        "missing J1 in {body}"
    );

    // query_vias returns all 3 vias.
    let result = served_call(&handler, "query_vias", json!({"board": board})).await;
    assert!(!result.is_error, "query_vias: {result:?}");
    let body = result_json(&result);
    assert_eq!(body["vias"].as_array().unwrap().len(), 3, "{body}");

    // move_via preserves front and back post-machining bytes.
    for (uuid, x, y, expected_field, expected_bytes) in [
        (FRONT_VIA, 105.5, 101.0, 12u32, raw_front_pm),
        (BACK_VIA, 110.5, 101.0, 13u32, raw_back_pm),
    ] {
        let result = served_call(
            &handler,
            "move_via",
            json!({"board": board, "uuid": uuid, "x": x, "y": y}),
        )
        .await;
        assert!(!result.is_error, "move_via {uuid}: {result:?}");
        let held = store.lock().unwrap();
        let via = held
            .items
            .iter()
            .find(|i| raw_kiid(&i.value).as_deref() == Some(uuid))
            .unwrap();
        assert_eq!(
            sorted_wire_fields(&raw_post_machining(&via.value, 3, expected_field).unwrap()),
            sorted_wire_fields(&expected_bytes)
        );
    }

    // move_component on J1 succeeds and keeps pad 1's front_post_machining.
    let pad_front_pm = || {
        let held = store.lock().unwrap();
        let j1 = held
            .items
            .iter()
            .find(|i| copperpour_ipc::builders::any_is(i, "kiapi.board.types.FootprintInstance"))
            .unwrap();
        let fp = kiapi::board::types::FootprintInstance::decode(j1.value.as_slice()).unwrap();
        fp.definition
            .unwrap()
            .items
            .iter()
            .filter(|c| copperpour_ipc::builders::any_is(c, "kiapi.board.types.Pad"))
            .find_map(|c| raw_post_machining(&c.value, 6, 12))
            .expect("J1 pad 1 post-machining")
    };
    let raw_pad_pm = pad_front_pm();
    let result = served_call(
        &handler,
        "move_component",
        json!({"board": board, "reference": "J1", "x": 96.0, "y": 102.0}),
    )
    .await;
    assert!(!result.is_error, "move_component J1: {result:?}");
    let after_pad_pm = pad_front_pm();
    assert_eq!(
        sorted_wire_fields(&after_pad_pm),
        sorted_wire_fields(&raw_pad_pm)
    );
}

fn rewrite_submessage_bytes(
    bytes: &[u8],
    match_field: impl Fn(u32) -> bool,
    mut rewrite: impl FnMut(u32, &[u8]) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    let mut out = Vec::new();
    let mut changed = false;
    while !rest.is_empty() {
        let start = rest;
        let (number, wire) = decode_key(&mut rest).ok()?;
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).ok()?;
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => usize::try_from(decode_varint(&mut rest).ok()?).ok()?,
            WireType::StartGroup | WireType::EndGroup => return None,
        };
        let content = rest.get(..len)?;
        rest = &rest[len..];
        let raw = &start[..start.len() - rest.len()];
        if wire == WireType::LengthDelimited
            && match_field(number)
            && let Some(updated) = rewrite(number, content)
        {
            changed = true;
            prost::encoding::bytes::encode(number, &updated, &mut out);
        } else {
            out.extend(raw);
        }
    }
    changed.then_some(out)
}

fn kicad10_post_machining_props(bytes: &[u8]) -> Vec<u8> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let mut rest = bytes;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let start = rest;
        let (number, wire) = decode_key(&mut rest).unwrap();
        let len = match wire {
            WireType::Varint => {
                decode_varint(&mut rest).unwrap();
                0
            }
            WireType::SixtyFourBit => 8,
            WireType::ThirtyTwoBit => 4,
            WireType::LengthDelimited => {
                usize::try_from(decode_varint(&mut rest).unwrap()).unwrap()
            }
            WireType::StartGroup | WireType::EndGroup => panic!("unexpected group"),
        };
        let content = &rest[..len];
        rest = &rest[len..];
        match number {
            2 | 3 => {
                let d = kiapi::common::types::Distance::decode(content).unwrap();
                prost::encoding::int32::encode(
                    number,
                    &i32::try_from(d.value_nm).unwrap(),
                    &mut out,
                );
            }
            4 => {
                let a = kiapi::common::types::Angle::decode(content).unwrap();
                prost::encoding::int32::encode(
                    4,
                    &((a.value_degrees * 10.0).round() as i32),
                    &mut out,
                );
            }
            _ => out.extend(&start[..start.len() - rest.len()]),
        }
    }
    out
}

fn as_kicad10_post_machined_item(item: &prost_types::Any) -> prost_types::Any {
    let updated = match copperpour_ipc::builders::any_type_name(item) {
        "kiapi.board.types.Via" => rewrite_submessage_bytes(
            &item.value,
            |n| n == 3,
            |_, stack| {
                rewrite_submessage_bytes(
                    stack,
                    |n| matches!(n, 12 | 13),
                    |_, pm| Some(kicad10_post_machining_props(pm)),
                )
            },
        ),
        "kiapi.board.types.Pad" => rewrite_submessage_bytes(
            &item.value,
            |n| n == 6,
            |_, stack| {
                rewrite_submessage_bytes(
                    stack,
                    |n| matches!(n, 12 | 13),
                    |_, pm| Some(kicad10_post_machining_props(pm)),
                )
            },
        ),
        "kiapi.board.types.FootprintInstance" => rewrite_submessage_bytes(
            &item.value,
            |n| n == 6,
            |_, def| {
                rewrite_submessage_bytes(
                    def,
                    |n| n == 11,
                    |_, child_bytes| {
                        let mut child = prost_types::Any::decode(child_bytes).ok()?;
                        if !copperpour_ipc::builders::any_is(&child, "kiapi.board.types.Pad") {
                            return None;
                        }
                        let rewritten = as_kicad10_post_machined_item(&child);
                        (rewritten.value != child.value).then(|| {
                            child.value = rewritten.value;
                            child.encode_to_vec()
                        })
                    },
                )
            },
        ),
        _ => None,
    };
    prost_types::Any {
        type_url: item.type_url.clone(),
        value: updated.unwrap_or_else(|| item.value.clone()),
    }
}

fn raw_pad_position(
    store: &ItemStore,
    id: &kiapi::common::types::Kiid,
) -> kiapi::common::types::Vector2 {
    use copperpour_ipc::builders::any_is;
    use kiapi::board::types::FootprintInstance;
    store
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.FootprintInstance"))
        .flat_map(|item| {
            let footprint = FootprintInstance::decode(item.value.as_slice()).unwrap();
            footprint.definition.unwrap().items
        })
        .filter(|child| any_is(child, "kiapi.board.types.Pad"))
        .find(|child| raw_kiid(&child.value).as_deref() == Some(id.value.as_str()))
        .and_then(|child| raw_submessage(&child.value, 7))
        .map(|pos| kiapi::common::types::Vector2::decode(pos.as_slice()).unwrap())
        .unwrap()
}

/// #67: served `query_pcb_items`, `query_vias`, `move_via`, and
/// `move_component` on a KiCad 10 board whose `PostMachiningProperties` use
/// `int32` varints, plus a served refusal for a future unknown field.
#[tokio::test]
async fn live_kicad10_post_machined_vias_and_pads_query_and_move() {
    const FRONT_VIA: &str = "89bafc26-f4d9-4223-9ba3-6734d6283372";
    const BACK_VIA: &str = "76b04139-95d9-4192-b078-9165256a87f0";

    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb)").unwrap();
    let initial: Vec<_> = captured(include_bytes!(
        "../../../copperpour-ipc/tests/fixtures/post_machined_via_kicad11.ipc.bin"
    ))
    .iter()
    .map(as_kicad10_post_machined_item)
    .collect();
    let raw_front_pm = initial
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(FRONT_VIA))
        .and_then(|i| raw_post_machining(&i.value, 3, 12))
        .expect("KiCad 10 front post-machining");
    let raw_back_pm = initial
        .iter()
        .find(|i| raw_kiid(i.value.as_slice()).as_deref() == Some(BACK_VIA))
        .and_then(|i| raw_post_machining(&i.value, 3, 13))
        .expect("KiCad 10 back post-machining");

    let store = Arc::new(Mutex::new(ItemStore {
        items: initial,
        ..Default::default()
    }));
    let kicad = spawn_kicad_holding_items(
        &board,
        vec!["GND"],
        store.clone(),
        |_| {},
        move |command, store| {
            use copperpour_ipc::builders::pack_any;
            use kiapi::common::commands;
            let url = command.type_url.as_str();
            if url.ends_with("GetItemsById") {
                let req = commands::GetItemsById::decode(command.value.as_slice()).unwrap();
                let ids: Vec<String> = req.items.into_iter().map(|id| id.value).collect();
                let items = store
                    .items
                    .iter()
                    .filter(|item| raw_kiid(&item.value).is_some_and(|id| ids.contains(&id)))
                    .cloned()
                    .collect();
                return Some(pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if url.ends_with("UpdateItems") {
                let req = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                let mut results = Vec::new();
                for item in req.items {
                    if let Some(id) = raw_kiid(&item.value)
                        && let Some(pos) = store
                            .items
                            .iter()
                            .position(|held| raw_kiid(&held.value).as_deref() == Some(&id))
                    {
                        store.items[pos] = item;
                    }
                    results.push(commands::ItemUpdateResult {
                        status: Some(commands::ItemStatus {
                            code: commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: None,
                    });
                }
                store.updates += 1;
                return Some(pack_any(
                    &commands::UpdateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: results,
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                ));
            }
            if url.ends_with("GetBoundingBox") {
                let req = commands::GetBoundingBox::decode(command.value.as_slice()).unwrap();
                let boxes = req
                    .items
                    .iter()
                    .map(|_| kiapi::common::types::Box2 {
                        position: Some(copperpour_ipc::builders::vec2(94.0, 99.0)),
                        size: Some(copperpour_ipc::builders::vec2(2.0, 5.0)),
                    })
                    .collect();
                return Some(pack_any(
                    &commands::GetBoundingBoxResponse {
                        items: req.items,
                        boxes,
                    },
                    "kiapi.common.commands.GetBoundingBoxResponse",
                ));
            }
            if url.ends_with("GetPadShapeAsPolygon") {
                let req =
                    kiapi::board::commands::GetPadShapeAsPolygon::decode(command.value.as_slice())
                        .unwrap();
                let polygons = req
                    .pads
                    .iter()
                    .map(|id| square_at(raw_pad_position(store, id)))
                    .collect();
                return Some(pack_any(
                    &kiapi::board::commands::PadShapeAsPolygonResponse {
                        pads: req.pads,
                        polygons,
                    },
                    "kiapi.board.commands.PadShapeAsPolygonResponse",
                ));
            }
            if url.ends_with("GetBoardEnabledLayers")
                || url.ends_with("CheckPadstackPresenceOnLayers")
            {
                return answer_copper_check(command, store);
            }
            None
        },
    );
    let handler = McpHandler::new(ServerConfig {
        ipc_address: kicad.address().to_string(),
        auto_load_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let result = served_call(
        &handler,
        "query_pcb_items",
        json!({
            "board": board,
            "region": {"x_min": 80.0, "y_min": 80.0, "x_max": 130.0, "y_max": 120.0}
        }),
    )
    .await;
    assert!(!result.is_error, "query_pcb_items: {result:?}");
    let body = result_json(&result);
    assert_eq!(body["vias"].as_array().unwrap().len(), 3, "{body}");

    for (uuid, x, y, expected_field, expected_bytes) in [
        (FRONT_VIA, 105.5, 101.0, 12u32, raw_front_pm),
        (BACK_VIA, 110.5, 101.0, 13u32, raw_back_pm),
    ] {
        let result = served_call(
            &handler,
            "move_via",
            json!({"board": board, "uuid": uuid, "x": x, "y": y}),
        )
        .await;
        assert!(!result.is_error, "move_via {uuid}: {result:?}");
        let held = store.lock().unwrap();
        let via = held
            .items
            .iter()
            .find(|i| raw_kiid(&i.value).as_deref() == Some(uuid))
            .unwrap();
        assert_eq!(
            sorted_wire_fields(&raw_post_machining(&via.value, 3, expected_field).unwrap()),
            sorted_wire_fields(&expected_bytes)
        );
    }

    let pad_front_pm = || {
        let held = store.lock().unwrap();
        let j1 = held
            .items
            .iter()
            .find(|i| copperpour_ipc::builders::any_is(i, "kiapi.board.types.FootprintInstance"))
            .unwrap();
        let fp = kiapi::board::types::FootprintInstance::decode(j1.value.as_slice()).unwrap();
        fp.definition
            .unwrap()
            .items
            .iter()
            .filter(|c| copperpour_ipc::builders::any_is(c, "kiapi.board.types.Pad"))
            .find_map(|c| raw_post_machining(&c.value, 6, 12))
            .expect("J1 pad 1 KiCad 10 post-machining")
    };
    let raw_pad_pm = pad_front_pm();
    let result = served_call(
        &handler,
        "move_component",
        json!({"board": board, "reference": "J1", "x": 96.0, "y": 102.0}),
    )
    .await;
    assert!(!result.is_error, "move_component J1: {result:?}");
    assert_eq!(
        sorted_wire_fields(&pad_front_pm()),
        sorted_wire_fields(&raw_pad_pm)
    );

    // Inject a synthetic future unknown field on J1 and verify refusal.
    {
        let mut held = store.lock().unwrap();
        let j1 = held
            .items
            .iter_mut()
            .find(|i| copperpour_ipc::builders::any_is(i, "kiapi.board.types.FootprintInstance"))
            .unwrap();
        prost::encoding::encode_key(1000, prost::encoding::WireType::Varint, &mut j1.value);
        prost::encoding::encode_varint(1, &mut j1.value);
    }
    let snapshot = store.lock().unwrap().items.clone();
    let result = served_call(
        &handler,
        "move_component",
        json!({"board": board, "reference": "J1", "x": 98.0, "y": 102.0}),
    )
    .await;
    assert!(result.is_error, "future field must refuse: {result:?}");
    let body = result_json(&result);
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("footprint 'J1'") && message.contains("field 1000"),
        "{message}"
    );
    assert_eq!(store.lock().unwrap().items, snapshot);
}
