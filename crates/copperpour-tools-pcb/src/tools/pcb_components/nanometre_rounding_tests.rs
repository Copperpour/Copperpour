//! #84: a millimetre value reaches KiCad on the nanometre it names. Each test
//! drives served `tools/call` against the item-holding KiCad double and
//! decodes the protobuf KiCad would store. The expected nanometres are
//! literals, never `mm_to_nm`, so truncation inside the conversion fails them.

use crate::tools::library_footprint::test_margins::{
    NO_MARGINS, SOLDER_MARGIN_FOOTPRINTS, expected_margins, placed_margins,
};
use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
use copperpour_ipc::builders::{any_is, pack_any};
use copperpour_ipc::proto::kiapi;
use kiapi::board::types::{FootprintInstance, Pad};
use prost::Message;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// `tool` called through served dispatch on a KiCad holding `board` and
/// the items in `store`.
async fn served(
    board: &Path,
    store: Arc<Mutex<ItemStore>>,
    tool: &str,
    arguments: Value,
) -> (bool, String) {
    let server = spawn_kicad_holding_items(board, vec![], store, |_| {}, |_, _| None);
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 84, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = response.result.unwrap();
    (
        result["isError"] == json!(true),
        result["content"][0]["text"].as_str().unwrap().to_string(),
    )
}

fn held_footprint(store: &Mutex<ItemStore>) -> FootprintInstance {
    let held = store.lock().unwrap();
    assert_eq!(held.items.len(), 1, "KiCad holds one footprint");
    FootprintInstance::decode(held.items[0].value.as_slice()).unwrap()
}

/// R1 anchored at (100, 100) mm, as KiCad lists it.
fn r1_at_100_100() -> prost_types::Any {
    pack_any(
        &FootprintInstance {
            id: Some(kiapi::common::types::Kiid {
                value: "r1".to_string(),
            }),
            position: Some(kiapi::common::types::Vector2 {
                x_nm: 100_000_000,
                y_nm: 100_000_000,
            }),
            reference_field: Some(kiapi::board::types::Field {
                text: Some(kiapi::board::types::BoardText {
                    text: Some(kiapi::common::types::Text {
                        text: "R1".to_string(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            definition: Some(kiapi::board::types::Footprint::default()),
            ..Default::default()
        },
        "kiapi.board.types.FootprintInstance",
    )
}

/// The issue's coordinate reached by arithmetic, `128.2 - 5.9`
/// (122.29999999999998), and `-4.1` (−4099999.9999999995 nm) arrive as
/// 122.3 and −4.1 mm exactly, through both tools that move a footprint.
/// Truncation sent 122299999 and −4099999.
#[tokio::test]
async fn a_moved_footprint_reaches_kicad_on_the_nanometre_asked_for() {
    let x = 128.2 - 5.9;
    let y = -4.1;
    for (tool, arguments) in [
        (
            "move_component",
            json!({ "reference": "R1", "x": x, "y": y }),
        ),
        (
            "set_component_placements",
            json!({ "placements": [{ "reference": "R1", "x": x, "y": y, "rotation": 0.0 }] }),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("target.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20260206))").unwrap();
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![r1_at_100_100()],
            ..Default::default()
        }));
        let mut arguments = arguments;
        arguments["board"] = json!(board.to_string_lossy());

        let (is_error, text) = served(&board, store.clone(), tool, arguments).await;

        assert!(!is_error, "{tool}: {text}");
        assert_eq!(store.lock().unwrap().updates, 1, "{tool}");
        let position = held_footprint(&store).position.unwrap();
        assert_eq!(
            (position.x_nm, position.y_nm),
            (122_300_000, -4_100_000),
            "{tool}"
        );
    }
}

/// #238: placing `Resistor_SMD:R_0805_2012Metric`, whose pad is
/// `(at -0.9125 0) (size 1.025 1.4)`, at x = 25.4 mm. KiCad must receive
/// the library's 1.025 mm as 1025000 nm (truncation sent 1024999, which
/// DRC reports as `lib_footprint_mismatch`), and the pad at 25.4 − 0.9125
/// = 24.4875 mm (24.487499999999997 in f64) as 24487500 nm.
#[tokio::test]
async fn a_placed_library_pad_reaches_kicad_at_the_library_size() {
    let dir = tempfile::tempdir().unwrap();
    let board = super::tests::fallback_fixture(dir.path());
    let store = Arc::new(Mutex::new(ItemStore::default()));

    let (is_error, text) = served(
        &board,
        store.clone(),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": "Resistor_SMD:R_0805_2012Metric",
            "reference": "R1",
            "x": 25.4,
            "y": 20.0,
        }),
    )
    .await;

    assert!(!is_error, "{text}");
    assert_eq!(store.lock().unwrap().creates, 1);
    let footprint = held_footprint(&store);
    let anchor = footprint.position.unwrap();
    assert_eq!((anchor.x_nm, anchor.y_nm), (25_400_000, 20_000_000));
    let pads: Vec<Pad> = footprint
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.Pad"))
        .map(|item| Pad::decode(item.value.as_slice()).unwrap())
        .collect();
    assert_eq!(pads.len(), 1, "the fixture's one pad");
    let size = pads[0].pad_stack.as_ref().unwrap().copper_layers[0]
        .size
        .unwrap();
    assert_eq!((size.x_nm, size.y_nm), (1_025_000, 1_400_000));
    let position = pads[0].position.unwrap();
    assert_eq!((position.x_nm, position.y_nm), (24_487_500, 20_000_000));
}

/// #949: placing KiCad 10.0.8's stock PQFN-8, whose exposed-pad outline
/// repeats its first point, sends that outline open, so the reply notes that
/// the PCB Editor's DRC sees the footprint as matching only after a save and
/// reopen. The R_0805, which has no polygon, gets no note.
#[tokio::test]
async fn a_placement_notes_a_polygon_that_repeats_its_first_point() {
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Package_DFN_QFN",
        "PQFN-8-EP_6x5mm_P1.27mm_Generic",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_pqfn8_kicad10.kicad_mod"
        ),
    );
    let (is_error, text) = served(
        &board,
        Arc::new(Mutex::new(ItemStore::default())),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U1",
            "x": 20.0,
            "y": 20.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let response: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        response["diagnostics"],
        json!([{
            "code": "lib_footprint_mismatch_until_reopen",
            "message": crate::tools::pcb_footprint_update::reopen_for_drc_message(1),
            "reference": "U1",
        }]),
        "{response}"
    );

    let dir = tempfile::tempdir().unwrap();
    let board = super::tests::fallback_fixture(dir.path());
    let (is_error, text) = served(
        &board,
        Arc::new(Mutex::new(ItemStore::default())),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": "Resistor_SMD:R_0805_2012Metric",
            "reference": "R1",
            "x": 25.4,
            "y": 20.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let response: Value = serde_json::from_str(&text).unwrap();
    assert!(response.get("diagnostics").is_none(), "{response}");
}

#[tokio::test]
async fn a_duplicate_cannot_copy_a_staged_rotation_across_clients() {
    use crate::test_support::{
        MockIpcServer, RecordingCaptureSink, ok_json, result_json, served_call,
    };
    use crate::tools::pcb_board::board_mock::{board_document, item_responder};
    use crate::tools::pcb_routing_items::tests::busy_reply;
    use kiapi::common::{
        ApiResponse, ApiResponseHeader, ApiResponseStatus, ApiStatusCode,
        commands::GetOpenDocumentsResponse,
    };
    use std::cell::Cell;

    let dir = tempfile::tempdir().unwrap();
    let board = super::tests::fallback_fixture(dir.path());
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (failed, text) = served(
        &board,
        store.clone(),
        "place_component",
        json!({
            "board": board, "footprint": "Resistor_SMD:R_0805_2012Metric",
            "reference": "R1", "x": 20.0, "y": 20.0
        }),
    )
    .await;
    assert!(!failed, "{text}");
    let original = store.lock().unwrap().items.clone();
    let items = item_responder(vec![], store.clone(), |_| {}, |_, _| None);
    let held = store.clone();
    let documents = pack_any(
        &GetOpenDocumentsResponse {
            documents: vec![board_document(&board.to_string_lossy())],
        },
        "kiapi.common.commands.GetOpenDocumentsResponse",
    );
    let busy = Cell::new(false);
    let token = Cell::new("first");
    let server = MockIpcServer::spawn("duplicate", move |request| {
        let cmd = request.message.unwrap();
        let header = Some(ApiResponseHeader {
            kicad_token: token.get().into(),
        });
        if cmd.type_url.ends_with("EndCommit") {
            busy.set(true);
            return ApiResponse {
                header,
                ..busy_reply()
            };
        }
        let message = if cmd.type_url.ends_with("GetOpenDocuments") {
            Some(documents.clone())
        } else {
            items(&cmd)
        };
        // Restart after answering the source read, before the copy binds its own client.
        if cmd.type_url.ends_with("GetItems") && busy.replace(false) {
            held.lock().unwrap().items.clone_from(&original);
            token.set("reopened");
        }
        ApiResponse {
            header,
            message,
            status: Some(ApiResponseStatus {
                status: ApiStatusCode::AsOk as i32,
                ..Default::default()
            }),
        }
    });
    let client = copperpour_ipc::KiCadIpcClient::new(server.address());
    client.find_open_board(&board).unwrap();
    let error = client
        .run_commit("rotate", |c| c.rotate_footprint("R1", 90.0))
        .unwrap_err();
    assert!(error.to_string().contains("AS_BUSY"), "{error:#}");
    assert_eq!(
        held_footprint(&store).orientation.unwrap().value_degrees,
        90.0
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reports = RecordingCaptureSink::install(&handler);
    let args = json!({
        "board": board, "reference": "R1", "new_reference": "R2", "x": 30.0, "y": 20.0
    });
    let blocked = served_call(&handler, "duplicate_component", args.clone()).await;
    let body = result_json(&blocked);
    assert_eq!(store.lock().unwrap().creates, 1, "{body}");
    assert_eq!(
        held_footprint(&store).orientation.unwrap().value_degrees,
        0.0
    );
    assert!(
        blocked.is_error && body["message"].as_str().unwrap().contains("staged changes"),
        "{body}"
    );
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown");
    assert_eq!(body["recovery"]["retry_safe"], false);
    assert_eq!(body["error"]["retry_safe"], false);
    let fresh = served_call(&handler, "duplicate_component", args).await;
    assert_eq!(ok_json(&fresh)["new_reference"], "R2");
    assert_eq!(client.get_footprint("R2").unwrap().unwrap().rotation, 0.0);
    assert!(reports.captured().is_empty());
}

#[tokio::test]
async fn a_duplicate_refuses_a_staged_missing_source_as_uncertain() {
    use crate::test_support::{MockIpcServer, RecordingCaptureSink, result_json, served_call};
    use crate::tools::pcb_board::board_mock::{board_document, item_responder};
    use crate::tools::pcb_routing_items::tests::busy_reply;
    use kiapi::common::{
        ApiResponse, ApiResponseStatus, ApiStatusCode, commands::GetOpenDocumentsResponse,
    };

    let dir = tempfile::tempdir().unwrap();
    let board = super::tests::fallback_fixture(dir.path());
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (failed, text) = served(
        &board,
        store.clone(),
        "place_component",
        json!({
            "board": board, "footprint": "Resistor_SMD:R_0805_2012Metric",
            "reference": "R1", "x": 10.0, "y": 20.0
        }),
    )
    .await;
    assert!(!failed, "{text}");
    let items = item_responder(vec![], store.clone(), |_| {}, |_, _| None);
    let documents = pack_any(
        &GetOpenDocumentsResponse {
            documents: vec![board_document(&board.to_string_lossy())],
        },
        "kiapi.common.commands.GetOpenDocumentsResponse",
    );
    let hide_r1 = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let hide_for_server = hide_r1.clone();
    let server = MockIpcServer::spawn("duplicate-missing", move |request| {
        let cmd = request.message.unwrap();
        if cmd.type_url.ends_with("EndCommit") {
            return busy_reply();
        }
        let message = if cmd.type_url.ends_with("GetOpenDocuments") {
            Some(documents.clone())
        } else if cmd.type_url.ends_with("GetItems")
            && hide_for_server.load(std::sync::atomic::Ordering::SeqCst)
        {
            Some(pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: Vec::new(),
                    ..Default::default()
                },
                "kiapi.common.commands.GetItemsResponse",
            ))
        } else {
            items(&cmd)
        };
        ApiResponse {
            message,
            status: Some(ApiResponseStatus {
                status: ApiStatusCode::AsOk as i32,
                ..Default::default()
            }),
            ..Default::default()
        }
    });
    let client = copperpour_ipc::KiCadIpcClient::new(server.address());
    client.find_open_board(&board).unwrap();
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().into(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reports = RecordingCaptureSink::install(&handler);
    // Clean miss without any unresolved commit stays a missing-footprint refusal.
    let clean_miss = served_call(
        &handler,
        "duplicate_component",
        json!({"board": board, "reference": "R99", "new_reference": "R100", "x": 30.0, "y": 20.0}),
    )
    .await;
    let clean_body = result_json(&clean_miss);
    assert!(clean_miss.is_error, "{clean_body}");
    assert_eq!(
        clean_body["recovery"]["cause"], "preflight_refusal",
        "{clean_body}"
    );
    assert_eq!(
        clean_body["message"], "Footprint 'R99' not found",
        "{clean_body}"
    );
    let reports_before = reports.captured().len();

    // Leave a busy drop pending and hide R1 as a staged rename/deletion.
    let error = client
        .run_commit("rotate", |c| c.rotate_footprint("R1", 90.0))
        .unwrap_err();
    assert!(error.to_string().contains("AS_BUSY"), "{error:#}");
    hide_r1.store(true, std::sync::atomic::Ordering::SeqCst);
    let staged_miss = served_call(
        &handler,
        "duplicate_component",
        json!({"board": board, "reference": "R1", "new_reference": "R2", "x": 30.0, "y": 20.0}),
    )
    .await;
    let staged_body = result_json(&staged_miss);
    assert!(staged_miss.is_error, "{staged_body}");
    assert_eq!(
        staged_body["error"]["kind"], "ipc_outcome_unknown",
        "{staged_body}"
    );
    assert!(
        staged_body["message"]
            .as_str()
            .unwrap()
            .contains("staged changes"),
        "{staged_body}"
    );
    assert_eq!(staged_body["recovery"]["retry_safe"], false);
    assert_eq!(reports.captured().len(), reports_before);
}

/// #949: `duplicate_component` builds the copy from the library as placement
/// does, so a duplicate of the PQFN-8 notes the new reference, and a
/// duplicate of the R_0805 carries no note.
#[tokio::test]
async fn a_duplicate_notes_a_polygon_that_repeats_its_first_point() {
    let dir = tempfile::tempdir().unwrap();
    let (pqfn8, pqfn8_id) = issue_318_fixture(
        dir.path(),
        "Package_DFN_QFN",
        "PQFN-8-EP_6x5mm_P1.27mm_Generic",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_pqfn8_kicad10.kicad_mod"
        ),
    );
    let dir = tempfile::tempdir().unwrap();
    let r0805 = super::tests::fallback_fixture(dir.path());
    for (board, footprint, reference, copy, note) in [
        (&pqfn8, pqfn8_id.as_str(), "U1", "U2", true),
        (&r0805, "Resistor_SMD:R_0805_2012Metric", "R1", "R2", false),
    ] {
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let (is_error, text) = served(
            board,
            store.clone(),
            "place_component",
            json!({
                "board": board.to_string_lossy(),
                "footprint": footprint,
                "reference": reference,
                "x": 20.0,
                "y": 20.0,
            }),
        )
        .await;
        assert!(!is_error, "{text}");
        let (is_error, text) = served(
            board,
            store.clone(),
            "duplicate_component",
            json!({
                "board": board.to_string_lossy(),
                "reference": reference,
                "new_reference": copy,
                "x": 30.0,
                "y": 20.0,
            }),
        )
        .await;
        assert!(!is_error, "{text}");
        assert_eq!(store.lock().unwrap().items.len(), 2, "{copy}");
        let response: Value = serde_json::from_str(&text).unwrap();
        if note {
            assert_eq!(
                response["diagnostics"],
                json!([{
                    "code": "lib_footprint_mismatch_until_reopen",
                    "message": crate::tools::pcb_footprint_update::reopen_for_drc_message(1),
                    "reference": copy,
                }]),
                "{response}"
            );
        } else {
            assert!(response.get("diagnostics").is_none(), "{response}");
        }
    }
}

/// #1216: placing KiCad 10.0.8's stock VQFN-29, whose four custom pads each
/// hold a polygon that repeats its first point, sends those polygons open
/// with all 157 points, so the reply carries #949's note.
#[tokio::test]
async fn a_placement_keeps_a_custom_pad_polygons_repeated_point() {
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Package_DFN_QFN",
        "Texas_RQM0029A_VQFN-29_4x4mm_P0.4mm",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/pad_primitives_vqfn29_kicad10.kicad_mod"
        ),
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served(
        &board,
        store.clone(),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U1",
            "x": 20.0,
            "y": 20.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let response: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        response["diagnostics"],
        json!([{
            "code": "lib_footprint_mismatch_until_reopen",
            "message": crate::tools::pcb_footprint_update::reopen_for_drc_message(1),
            "reference": "U1",
        }]),
        "{response}"
    );
    let outlines: Vec<_> = held_footprint(&store)
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.Pad"))
        .map(|item| Pad::decode(item.value.as_slice()).unwrap())
        .flat_map(|pad| pad.pad_stack.unwrap().copper_layers)
        .flat_map(|layer| layer.custom_shapes)
        .filter_map(|shape| match shape.shape.and_then(|shape| shape.geometry) {
            Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) => Some(set),
            _ => None,
        })
        .flat_map(|set| set.polygons)
        .filter_map(|polygon| polygon.outline)
        .collect();
    assert_eq!(outlines.len(), 4, "one outline per custom pad");
    for outline in outlines {
        assert!(!outline.closed);
        assert_eq!(outline.nodes.len(), 157);
        assert_eq!(outline.nodes.first(), outline.nodes.last());
    }
}

/// Helper: write a single-footprint `.pretty` library + `fp-lib-table` + empty
/// `.kicad_pcb` in `dir`, returning `(board_path, lib_id)`.
fn issue_318_fixture(
    dir: &std::path::Path,
    nickname: &str,
    entry: &str,
    mod_source: &str,
) -> (std::path::PathBuf, String) {
    let pretty = dir.join(format!("{nickname}.pretty"));
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join(format!("{entry}.kicad_mod")), mod_source).unwrap();
    std::fs::write(
        dir.join("fp-lib-table"),
        format!(
            "(fp_lib_table\n  (version 7)\n  (lib (name \"{nickname}\")(type \"KiCad\")(uri \"${{KIPRJMOD}}/{nickname}.pretty\")(options \"\")(descr \"\")))\n"
        ),
    )
    .unwrap();
    let board = dir.join("board.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n",
    )
    .unwrap();
    (board, format!("{nickname}:{entry}"))
}

fn kicad_version_responder(
    major: u32,
    minor: u32,
    patch: u32,
) -> impl Fn(
    &prost_types::Any,
    &mut crate::tools::pcb_board::board_mock::ItemStore,
) -> Option<prost_types::Any>
+ Send
+ 'static {
    use copperpour_ipc::builders::{any_is, pack_any};
    use copperpour_ipc::proto::kiapi::common::{commands, types::KiCadVersion};
    move |cmd, _| {
        if any_is(cmd, "kiapi.common.commands.GetVersion") {
            Some(pack_any(
                &commands::GetVersionResponse {
                    version: Some(KiCadVersion {
                        major,
                        minor,
                        patch,
                        full_version: format!("{major}.{minor}.{patch}"),
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            ))
        } else {
            None
        }
    }
}

async fn served_with_version(
    board: &std::path::Path,
    store: std::sync::Arc<std::sync::Mutex<crate::tools::pcb_board::board_mock::ItemStore>>,
    version: (u32, u32, u32),
    tool: &str,
    arguments: serde_json::Value,
) -> (bool, String) {
    use crate::tools::pcb_board::board_mock::spawn_kicad_holding_items;
    let server = spawn_kicad_holding_items(
        board,
        vec![],
        store,
        |_| {},
        kicad_version_responder(version.0, version.1, version.2),
    );
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = response.result.as_ref().unwrap();
    (
        result["isError"].as_bool().unwrap_or(false),
        result["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .to_string(),
    )
}

/// Oracle test (#318): placing stock WSON-6 through `place_component` on
/// KiCad 10.0.8 carries the exact `fab_property` and `zone_settings`
/// recorded in `issue_300_u4.ipc.bin`.
#[tokio::test]
async fn place_component_carries_pad_properties_and_zone_settings_matching_kicad_oracle() {
    use crate::tools::pcb_board::board_mock::ItemStore;
    use copperpour_ipc::builders::any_is;
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Package_SON",
        "WSON-6-1EP_2x2mm_P0.65mm_EP1x1.6mm_ThermalVias",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
        ),
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U4",
            "x": 20.0,
            "y": 30.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(out.get("not_carried").is_none(), "{out}");

    let oracle = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let placed = held_footprint(&store);

    let pad_summary = |fp: &FootprintInstance| {
        let mut v: Vec<(String, i32, Option<i32>)> = fp
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.Pad"))
            .map(|item| {
                let pad = Pad::decode(item.value.as_slice()).unwrap();
                let zone = pad
                    .pad_stack
                    .as_ref()
                    .and_then(|s| s.zone_settings.as_ref())
                    .map(|z| z.zone_connection);
                (pad.number, pad.fab_property, zone)
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(pad_summary(&placed), pad_summary(&oracle));
}

/// Oracle test (#318): placing stock DIP-8 through `place_component` on
/// KiCad 10.0.8 carries the `ReferencePoint` recorded in `issue_283_u2.ipc.bin`.
#[tokio::test]
async fn place_component_carries_reference_point_matching_kicad_oracle() {
    use crate::tools::pcb_board::board_mock::ItemStore;
    use copperpour_ipc::builders::any_is;
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, ReferencePoint};
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Package_DIP",
        "DIP-8_W7.62mm",
        include_str!("../../../../copperpour-core/tests/fixtures/issue_283_dip8_kicad10.kicad_mod"),
    );
    let oracle = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_283_u2.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let oracle_pos = oracle.position.unwrap();
    let x = copperpour_ipc::builders::nm_to_mm(oracle_pos.x_nm);
    let y = copperpour_ipc::builders::nm_to_mm(oracle_pos.y_nm);

    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U5",
            "x": x,
            "y": y,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(out.get("not_carried").is_none(), "{out}");

    let placed = held_footprint(&store);
    let ref_points = |fp: &FootprintInstance| {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.ReferencePoint"))
            .map(|item| {
                let rp = ReferencePoint::decode(item.value.as_slice()).unwrap();
                (rp.layer, rp.position, rp.size)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ref_points(&placed).len(), 1);
    assert_eq!(ref_points(&placed), ref_points(&oracle));
}

/// On KiCad before 10.0.7, `place_component` still places the footprint
/// (with `zone_settings` carried) and names pad properties / reference
/// points in `not_carried` with `isError: false`.
#[tokio::test]
async fn place_component_before_10_0_7_places_and_reports_not_carried() {
    use crate::tools::pcb_board::board_mock::ItemStore;
    use copperpour_ipc::builders::any_is;
    use copperpour_ipc::proto::kiapi::board::types::{Pad, ZoneConnectionStyle};
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Package_SON",
        "WSON-6-1EP_2x2mm_P0.65mm_EP1x1.6mm_ThermalVias",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
        ),
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 6),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U4",
            "x": 10.0,
            "y": 15.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    let not_carried = out["not_carried"].as_array().unwrap();
    assert_eq!(not_carried.len(), 1, "{out}");
    let msg = not_carried[0].as_str().unwrap();
    assert!(msg.contains("10.0.7") && msg.contains("10.0.6"), "{msg}");

    let placed = held_footprint(&store);
    let pads: Vec<Pad> = placed
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.Pad"))
        .map(|item| Pad::decode(item.value.as_slice()).unwrap())
        .collect();
    // The library's fab properties are left out on 10.0.6, but
    // zone_settings are still carried.
    let none = copperpour_ipc::proto::kiapi::board::types::PadFabricationProperty::PfpNone;
    assert!(pads.iter().all(|p| p.fab_property() == none));
    assert!(pads.iter().any(|p| {
        p.pad_stack
            .as_ref()
            .and_then(|s| s.zone_settings.as_ref())
            .is_some_and(|z| z.zone_connection == ZoneConnectionStyle::ZcsFull as i32)
    }));
}

/// A footprint with features typed placement cannot carry (footprint zone,
/// `fp_text user` with a font face) is still placed (`isError: false`) and
/// every uncarried feature is listed in `not_carried`.
#[tokio::test]
async fn place_component_with_unsupported_clauses_places_and_reports_not_carried() {
    use crate::tools::pcb_board::board_mock::ItemStore;
    use std::sync::{Arc, Mutex};

    let source = r#"(footprint "Test_Part"
  (version 20241229)
  (generator "pcbnew")
  (layer "F.Cu")
  (property "Reference" "REF**" (at 0 -2 0) (layer "F.SilkS") (effects (font (size 1 1) (thickness 0.15))))
  (property "Value" "Test_Part" (at 0 2 0) (layer "F.Fab") (effects (font (size 1 1) (thickness 0.15))))
  (fp_text user "NOTE" (at 0 0 0) (layer "F.SilkS") (effects (font (face "Arial") (size 1 1) (thickness 0.15)) (justify left)))
  (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu" "F.Mask"))
  (zone (net 0) (net_name "") (layer "F.Cu"))
)"#;
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(dir.path(), "Test", "Test_Part", source);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U1",
            "x": 5.0,
            "y": 5.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    let not_carried: Vec<&str> = out["not_carried"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let joined = not_carried.join(" | ");
    assert!(joined.contains("font clause 'face'"), "{joined}");
    assert!(!joined.contains("justify"), "{joined}");
    assert!(joined.contains("zone"), "{joined}");
}

/// `place_component` gives the footprint the library's own solder mask
/// and paste margins, and each pad its own on both outer layers, as
/// KiCad's parser sets them; a margin of 0 is an override, and a pad
/// without one gets none. KiCad reads both since 10.0.0, unlike pad
/// fabrication properties, so the margins go to 10.0.6 too.
#[tokio::test]
async fn place_component_carries_pad_and_footprint_solder_margins() {
    for version in [(10, 0, 6), (10, 0, 8)] {
        for (name, source, own, pad_9) in SOLDER_MARGIN_FOOTPRINTS {
            let name = format!("{name} on {version:?}");
            let dir = tempfile::tempdir().unwrap();
            let (board, lib_id) = issue_318_fixture(dir.path(), "Margins", "Margins", source);
            let store = Arc::new(Mutex::new(ItemStore::default()));
            let (is_error, text) = served_with_version(
                &board,
                store.clone(),
                version,
                "place_component",
                json!({
                    "board": board.to_string_lossy(),
                    "footprint": lib_id,
                    "reference": "U1",
                    "x": 10.0,
                    "y": 10.0,
                }),
            )
            .await;
            assert!(!is_error, "{name}: {text}");
            let out: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(
                !out["not_carried"].to_string().contains("solder"),
                "{name}: {out}"
            );
            // On 10.0.6, pad 9's heatsink property, which needs 10.0.7,
            // is listed.
            if version == (10, 0, 8) {
                assert!(out.get("not_carried").is_none(), "{name}: {out}");
            }
            assert_eq!(
                placed_margins(&held_footprint(&store)),
                expected_margins(own, pad_9),
                "{name}"
            );
        }
    }
}

/// #1200: `place_component` gives KiCad's stock solder jumper its own
/// thermal zone connection, which no longer appears in `not_carried`.
#[tokio::test]
async fn place_component_carries_the_footprints_own_zone_connection() {
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Jumper",
        "Jumper",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/solder_jumper_open_kicad10.kicad_mod"
        ),
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "JP1",
            "x": 10.0,
            "y": 10.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(out.get("not_carried").is_none(), "{out}");
    assert_eq!(
        held_footprint(&store).overrides.unwrap().zone_connection,
        kiapi::board::types::ZoneConnectionStyle::ZcsThermal as i32
    );
}

/// `place_component_array` and `duplicate_component` build their
/// footprints as `place_component` does, margins included.
#[tokio::test]
async fn array_and_duplicate_carry_solder_margins() {
    for (name, source, own, pad_9) in SOLDER_MARGIN_FOOTPRINTS {
        let dir = tempfile::tempdir().unwrap();
        let (board, lib_id) = issue_318_fixture(dir.path(), "Margins", "Margins", source);
        let store = Arc::new(Mutex::new(ItemStore::default()));
        for (tool, arguments) in [
            (
                "place_component_array",
                json!({
                    "board": board.to_string_lossy(),
                    "footprint": lib_id,
                    "start_x": 10.0,
                    "start_y": 10.0,
                    "count_x": 2,
                    "count_y": 1,
                    "spacing_x": 5.0,
                    "ref_prefix": "U",
                    "ref_start": 1,
                }),
            ),
            (
                "duplicate_component",
                json!({
                    "board": board.to_string_lossy(),
                    "reference": "U1",
                    "new_reference": "U9",
                    "x": 30.0,
                    "y": 10.0,
                }),
            ),
        ] {
            let (is_error, text) =
                served_with_version(&board, store.clone(), (10, 0, 8), tool, arguments).await;
            assert!(!is_error, "{name} {tool}: {text}");
            let out: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert!(out.get("not_carried").is_none(), "{name} {tool}: {out}");
        }
        let items = store.lock().unwrap().items.clone();
        assert_eq!(items.len(), 3, "{name}");
        for item in &items {
            let footprint = FootprintInstance::decode(item.value.as_slice()).unwrap();
            assert_eq!(
                placed_margins(&footprint),
                expected_margins(own, pad_9),
                "{name}"
            );
        }
    }
}

/// A part for B.Cu is built on F.Cu with the library's margins and then
/// turned over by KiCad's own `FlipItems`. The stand-in flip changes only
/// the side, so what this shows is that the margins are built before the
/// flip and nothing after it replaces them.
#[tokio::test]
async fn place_component_on_b_cu_carries_solder_margins() {
    for (name, source, own, pad_9) in SOLDER_MARGIN_FOOTPRINTS {
        let dir = tempfile::tempdir().unwrap();
        let (board, lib_id) = issue_318_fixture(dir.path(), "Margins", "Margins", source);
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let flips = Arc::new(Mutex::new(0usize));
        let flips_in_mock = flips.clone();
        let version = kicad_version_responder(10, 0, 8);
        // KiCad's flip reduced to the side, which is all this checks.
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            |_| {},
            move |command, held| {
                if let Some(reply) = version(command, held) {
                    return Some(reply);
                }
                if !command.type_url.ends_with("kiapi.board.commands.FlipItems") {
                    return None;
                }
                *flips_in_mock.lock().unwrap() += 1;
                let request =
                    kiapi::board::commands::FlipItems::decode(command.value.as_slice()).unwrap();
                let mut flipped_items = Vec::new();
                for id in request.items {
                    let slot = held
                        .items
                        .iter_mut()
                        .find(|item| {
                            crate::tools::pcb_board::board_mock::item_kiid(item).as_deref()
                                == Some(id.value.as_str())
                        })
                        .unwrap();
                    let mut footprint = FootprintInstance::decode(slot.value.as_slice()).unwrap();
                    footprint.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
                    *slot = pack_any(&footprint, "kiapi.board.types.FootprintInstance");
                    flipped_items.push(kiapi::board::commands::ItemFlipResult {
                        status: Some(kiapi::common::commands::ItemStatus {
                            code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                            error_message: String::new(),
                        }),
                        item: Some(slot.clone()),
                    });
                }
                Some(pack_any(
                    &kiapi::board::commands::FlipItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        flipped_items,
                    },
                    "kiapi.board.commands.FlipItemsResponse",
                ))
            },
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "place_component",
                    "arguments": {
                        "board": board.to_string_lossy(),
                        "footprint": lib_id,
                        "reference": "U1",
                        "x": 10.0,
                        "y": 10.0,
                        "rotation": 90.0,
                        "layer": "B.Cu"
                    }
                }
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert!(
            !result["isError"].as_bool().unwrap_or(false),
            "{name}: {result}"
        );
        assert_eq!(*flips.lock().unwrap(), 1, "{name}");
        let placed = held_footprint(&store);
        assert_eq!(
            placed.layer,
            kiapi::board::types::BoardLayer::BlBCu as i32,
            "{name}"
        );
        assert_eq!(
            placed_margins(&placed),
            expected_margins(own, pad_9),
            "{name}"
        );
    }
}

/// A footprint with no margins of its own or on its pads is sent as
/// before: no overrides, and no pad outer layers.
#[tokio::test]
async fn a_footprint_without_solder_margins_is_placed_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Margins",
        "Margins",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/solder_margins_none_kicad10.kicad_mod"
        ),
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U1",
            "x": 10.0,
            "y": 10.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let placed = held_footprint(&store);
    assert_eq!(placed.overrides, None);
    for item in &placed.definition.unwrap().items {
        if any_is(item, "kiapi.board.types.Pad") {
            let pad = Pad::decode(item.value.as_slice()).unwrap();
            let stack = pad.pad_stack.unwrap();
            assert_eq!(stack.front_outer_layers, None, "pad '{}'", pad.number);
            assert_eq!(stack.back_outer_layers, None, "pad '{}'", pad.number);
        }
    }
}

/// Inline because KiCad writes no such clause: a pad's or a footprint's
/// margin that is not one number refuses the footprint, named, before
/// anything is sent to KiCad.
#[tokio::test]
async fn place_component_refuses_a_malformed_solder_margin() {
    for (owner, source, clause) in [
        (
            "pad",
            SOLDER_MARGIN_FOOTPRINTS[0].1,
            "(solder_mask_margin -0.05)",
        ),
        (
            "footprint",
            SOLDER_MARGIN_FOOTPRINTS[2].1,
            "(solder_mask_margin 0.05)",
        ),
    ] {
        assert_eq!(source.matches(clause).count(), 1, "{owner}");
        let source = source.replace(clause, "(solder_mask_margin x)");
        let dir = tempfile::tempdir().unwrap();
        let (board, lib_id) = issue_318_fixture(dir.path(), "Margins", "Margins", &source);
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let (is_error, text) = served_with_version(
            &board,
            store.clone(),
            (10, 0, 8),
            "place_component",
            json!({
                "board": board.to_string_lossy(),
                "footprint": lib_id,
                "reference": "U1",
                "x": 10.0,
                "y": 10.0,
            }),
        )
        .await;
        assert!(is_error, "{owner}: {text}");
        assert!(
            text.contains(&format!(
                "{owner} clause 'solder_mask_margin' has an invalid value 'x'"
            )),
            "{owner}: {text}"
        );
        let held = store.lock().unwrap();
        assert_eq!((held.creates, held.items.len()), (0, 0), "{owner}");
    }
}

/// Sibling routes (#318): `place_component_array` and `duplicate_component`
/// carry pad properties, zone settings and reference points, and report
/// `not_carried` when connected to KiCad < 10.0.7.
#[tokio::test]
async fn array_and_duplicate_carry_pad_properties_and_zone_settings() {
    use crate::tools::pcb_board::board_mock::ItemStore;
    use copperpour_ipc::builders::any_is;
    use copperpour_ipc::proto::kiapi::board::types::{
        FootprintInstance, Pad, PadFabricationProperty, ZoneConnectionStyle,
    };
    use std::sync::{Arc, Mutex};

    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "Package_SON",
        "WSON-6-1EP_2x2mm_P0.65mm_EP1x1.6mm_ThermalVias",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
        ),
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component_array",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "start_x": 10.0,
            "start_y": 10.0,
            "count_x": 2,
            "count_y": 1,
            "spacing_x": 5.0,
            "ref_prefix": "U",
            "ref_start": 1,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(out["placed_count"], 2);
    assert!(out.get("not_carried").is_none(), "{out}");

    // Now duplicate U1 as U9.
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "duplicate_component",
        json!({
            "board": board.to_string_lossy(),
            "reference": "U1",
            "new_reference": "U9",
            "x": 30.0,
            "y": 10.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(out.get("not_carried").is_none(), "{out}");

    let items = store.lock().unwrap().items.clone();
    assert_eq!(items.len(), 3);
    for item in &items {
        let fp = FootprintInstance::decode(item.value.as_slice()).unwrap();
        let pads: Vec<Pad> = fp
            .definition
            .unwrap()
            .items
            .iter()
            .filter(|child| any_is(child, "kiapi.board.types.Pad"))
            .map(|child| Pad::decode(child.value.as_slice()).unwrap())
            .collect();
        assert_eq!(
            pads.iter()
                .filter(|p| p.fab_property == PadFabricationProperty::PfpHeatsink as i32)
                .count(),
            4
        );
        assert_eq!(
            pads.iter()
                .filter(|p| p
                    .pad_stack
                    .as_ref()
                    .and_then(|s| s.zone_settings.as_ref())
                    .is_some_and(|z| z.zone_connection == ZoneConnectionStyle::ZcsFull as i32))
                .count(),
            2
        );
    }
}

/// Sibling route (#318): `repair_corrupted_footprints` preserves/restores
/// pad fabrication properties and pad zone settings from the library.
/// A KiCad holding a WSON-6 footprint with issue #244's corruption, and
/// the handler talking to it. `saved` builds, from the footprint's
/// reference, the board KiCad answers `SaveDocumentToString` with.
async fn corrupted_footprint_kicad(
    saved: Option<fn(&str) -> String>,
    fixture: Option<(&str, &[u8])>,
) -> CorruptedFootprintKiCad {
    corrupted_footprint_kicad_on((10, 0, 8), saved, fixture).await
}

type CorruptedFootprintKiCad = (
    tempfile::TempDir,
    std::path::PathBuf,
    std::sync::Arc<std::sync::Mutex<crate::tools::pcb_board::board_mock::ItemStore>>,
    crate::test_support::MockIpcServer,
    crate::mcp::handler::McpHandler,
);

/// [`corrupted_footprint_kicad`] on KiCad `major.minor.patch`.
async fn corrupted_footprint_kicad_on(
    version: (u32, u32, u32),
    saved: Option<fn(&str) -> String>,
    fixture: Option<(&str, &[u8])>,
) -> CorruptedFootprintKiCad {
    let (source, capture) = fixture.unwrap_or((
        include_str!("../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"),
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin").as_slice(),
    ));
    let corrupted = with_issue_244_corruption(
        kiapi::board::types::FootprintInstance::decode(capture).unwrap(),
        "fp-u4",
    );
    corrupted_footprints_kicad_on(Some(version), saved, source, vec![corrupted]).await
}

/// `footprint` (a native capture) with issue #244's corruption: its first
/// drawing shape replaced by an anonymous layerless pad, under KIID `kiid`.
fn with_issue_244_corruption(
    mut corrupted: kiapi::board::types::FootprintInstance,
    kiid: &str,
) -> kiapi::board::types::FootprintInstance {
    use copperpour_ipc::builders::{any_is, pack_any};
    use copperpour_ipc::proto::kiapi::board::types::Pad;

    corrupted.id = Some(copperpour_ipc::proto::kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    let def = corrupted.definition.as_mut().unwrap();
    let shape_idx = def
        .items
        .iter()
        .position(|item| any_is(item, "kiapi.board.types.BoardGraphicShape"))
        .unwrap();
    def.items.remove(shape_idx);
    let phantom = Pad {
        id: Some(copperpour_ipc::proto::kiapi::common::types::Kiid {
            value: "phantom-1".to_string(),
        }),
        number: String::new(),
        pad_stack: Some(copperpour_ipc::proto::kiapi::board::types::PadStack {
            copper_layers: vec![],
            ..Default::default()
        }),
        ..Default::default()
    };
    def.items.push(pack_any(&phantom, "kiapi.board.types.Pad"));
    corrupted
}

/// One command the KiCad double answers, or `None` to leave it to the rest.
type Responder = Box<
    dyn Fn(
            &prost_types::Any,
            &mut crate::tools::pcb_board::board_mock::ItemStore,
        ) -> Option<prost_types::Any>
        + Send,
>;

/// A KiCad on `version` holding `footprints` (corrupted by
/// [`with_issue_244_corruption`]), each from the library entry `source`
/// that the first one names, and the handler talking to it. `saved` builds
/// the saved board from the first footprint's reference. With no `version`,
/// KiCad answers `GetVersion` without one, so a version read fails.
async fn corrupted_footprints_kicad_on(
    version: Option<(u32, u32, u32)>,
    saved: Option<fn(&str) -> String>,
    source: &str,
    footprints: Vec<kiapi::board::types::FootprintInstance>,
) -> CorruptedFootprintKiCad {
    use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
    use copperpour_ipc::builders::pack_any;
    use std::sync::{Arc, Mutex};

    let id = footprints[0]
        .definition
        .as_ref()
        .unwrap()
        .id
        .as_ref()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (board, _) = issue_318_fixture(dir.path(), &id.library_nickname, &id.entry_name, source);
    let store = Arc::new(Mutex::new(ItemStore {
        items: footprints
            .iter()
            .map(|footprint| pack_any(footprint, "kiapi.board.types.FootprintInstance"))
            .collect(),
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, {
        let version: Responder = match version {
            Some((major, minor, patch)) => Box::new(kicad_version_responder(major, minor, patch)),
            None => Box::new(|command: &prost_types::Any, _: &mut ItemStore| {
                copperpour_ipc::builders::any_is(command, "kiapi.common.commands.GetVersion").then(
                    || {
                        pack_any(
                            &kiapi::common::commands::GetVersionResponse { version: None },
                            "kiapi.common.commands.GetVersionResponse",
                        )
                    },
                )
            }),
        };
        let saved = saved.map(|saved| saved(&super::footprint_instance_reference(&footprints[0])));
        move |command: &prost_types::Any, store: &mut ItemStore| {
            version(command, store).or_else(|| {
                let saved = saved
                    .as_ref()
                    .filter(|_| command.type_url.ends_with("SaveDocumentToString"))?;
                let request =
                    kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice())
                        .unwrap();
                Some(pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        document: request.document,
                        contents: saved.clone(),
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ))
            })
        }
    });
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    (dir, board, store, server, handler)
}

#[tokio::test]
async fn c2_pad_metadata_back_side_repair_mirrors_pad_and_preserves_offset() {
    let fixture =
        include_str!("../../../../copperpour-core/tests/fixtures/issue_85_pad_offset.kicad_mod");
    let q1_bytes =
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_85_pad_Q1.ipc.bin");
    let q10_bytes =
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_85_pad_Q10.ipc.bin");

    let pad_1_offset_y = |fp: &FootprintInstance| -> i64 {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.Pad"))
            .map(|item| Pad::decode(item.value.as_slice()).unwrap())
            .find(|pad| pad.number == "1")
            .unwrap()
            .pad_stack
            .unwrap()
            .copper_layers[0]
            .offset
            .unwrap()
            .y_nm
    };
    let pad_summary = |fp: &FootprintInstance| {
        let mut pads: Vec<(String, i64, i64, i64, Vec<i32>)> = fp
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.Pad"))
            .map(|item| {
                let pad = Pad::decode(item.value.as_slice()).unwrap();
                let pos = pad.position.unwrap();
                let stack = pad.pad_stack.unwrap();
                let angle = stack
                    .angle
                    .map(|a| a.value_degrees.rem_euclid(360.0).round() as i64)
                    .unwrap_or(0);
                let mut layers = stack.layers;
                layers.sort_unstable();
                (pad.number, pos.x_nm, pos.y_nm, angle, layers)
            })
            .collect();
        pads.sort();
        pads
    };
    let shape_geometry = |fp: &FootprintInstance| -> Vec<kiapi::board::types::BoardGraphicShape> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.BoardGraphicShape"))
            .map(|item| {
                let mut shape =
                    kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).unwrap();
                shape.id = None;
                shape.parent = None;
                shape.net = None;
                shape.locked = kiapi::common::types::LockedState::LsUnlocked as i32;
                if let Some(graphic) = shape.shape.as_mut() {
                    if let Some(stroke) = graphic
                        .attributes
                        .as_mut()
                        .and_then(|attrs| attrs.stroke.as_mut())
                    {
                        if matches!(
                            stroke.style(),
                            kiapi::common::types::StrokeLineStyle::SlsUnknown
                                | kiapi::common::types::StrokeLineStyle::SlsDefault
                                | kiapi::common::types::StrokeLineStyle::SlsSolid
                        ) {
                            stroke.style = kiapi::common::types::StrokeLineStyle::SlsSolid as i32;
                        }
                        stroke.color = None;
                    }
                    if let Some(kiapi::common::types::graphic_shape::Geometry::Rectangle(rect)) =
                        graphic.geometry.as_mut()
                        && rect
                            .corner_radius
                            .as_ref()
                            .is_some_and(|radius| radius.value_nm == 0)
                    {
                        rect.corner_radius = None;
                    }
                }
                shape
            })
            .collect()
    };
    let shape_key = |shape: &kiapi::board::types::BoardGraphicShape| {
        use kiapi::common::types::graphic_shape::Geometry;
        let pt = |p: Option<kiapi::common::types::Vector2>| p.map(|v| (v.x_nm, v.y_nm));
        let geom = shape.shape.as_ref().and_then(|s| s.geometry.as_ref());
        match geom {
            Some(Geometry::Segment(seg)) => (shape.layer, 1u8, pt(seg.start), pt(seg.end)),
            Some(Geometry::Arc(arc)) => (shape.layer, 2u8, pt(arc.start), pt(arc.end)),
            Some(Geometry::Rectangle(rect)) => {
                (shape.layer, 3u8, pt(rect.top_left), pt(rect.bottom_right))
            }
            Some(Geometry::Circle(circle)) => {
                (shape.layer, 4u8, pt(circle.center), pt(circle.radius_point))
            }
            _ => (shape.layer, 9u8, None, None),
        }
    };

    for (capture, on_back, expected_offset_y, arc_mid_tol_nm) in [
        (q1_bytes.as_slice(), false, 400_000, 0),
        // KiCad recomputes arc midpoints during Flip/save-reopen and library
        // .kicad_mod files round midpoints to 6 decimals (1 nm), so Q10 at 37°
        // can differ from the capture by up to 1 nm on arc midpoints only.
        (q10_bytes.as_slice(), true, -400_000, 1),
    ] {
        let oracle = FootprintInstance::decode(capture).unwrap();
        let (dir, board, corrupted) = corrupt_from_capture(fixture, capture, "fp-q");
        let before = pack_any(&corrupted, "kiapi.board.types.FootprintInstance");
        let (state, _server, handler) = spawn_repair_mock(
            &board,
            vec![before.clone()],
            RepairMockConfig {
                copper_layers: 4,
                ..Default::default()
            },
        )
        .await;

        let (dry_err, dry_out) = call_repair(
            &handler,
            1,
            json!({ "board": board.to_string_lossy(), "dry_run": true }),
        )
        .await;
        assert!(!dry_err, "{dry_out}");
        assert_eq!(dry_out["status"], "ready", "{dry_out}");
        // The library's pad replaces the board's, teardrop settings, zone
        // connections and all. Its fabrication property is the library's.
        let named = dry_out["not_carried"].to_string();
        assert!(named.contains("teardrop settings of pad(s)"), "{dry_out}");
        assert!(named.contains("zone connections of pad(s)"), "{dry_out}");
        assert!(!named.contains("fabrication property of"), "{dry_out}");
        {
            let mock = state.lock().unwrap();
            assert_eq!(mock.items, vec![before]);
            assert_eq!(mock.begin_commits, 0);
            assert!(mock.update_batches.is_empty());
        }

        let rev = dry_out["plan_revision"].as_str().unwrap();
        let (app_err, app_out) = call_repair(
            &handler,
            2,
            json!({
                "board": board.to_string_lossy(),
                "dry_run": false,
                "expected_plan_revision": rev
            }),
        )
        .await;
        assert!(!app_err, "{app_out}");
        assert_eq!(app_out["status"], "applied", "{app_out}");

        {
            let mock = state.lock().unwrap();
            assert_eq!(mock.begin_commits, 1);
            assert_eq!(
                mock.end_commits,
                vec![kiapi::common::commands::CommitAction::CmaCommit as i32]
            );
            assert_eq!(mock.update_batches.len(), 1);
            assert_eq!(mock.enabled_layers_calls, if on_back { 2 } else { 0 });
            let held = FootprintInstance::decode(mock.items[0].value.as_slice()).unwrap();
            assert_eq!(held.layer, oracle.layer);
            assert_eq!(pad_1_offset_y(&held), expected_offset_y);
            assert_eq!(pad_summary(&held), pad_summary(&oracle));
            let mut held_shapes = shape_geometry(&held);
            let mut oracle_shapes = shape_geometry(&oracle);
            held_shapes.sort_by_key(shape_key);
            oracle_shapes.sort_by_key(shape_key);
            assert_eq!(held_shapes.len(), oracle_shapes.len());
            for (idx, (hs, os)) in held_shapes.iter().zip(&oracle_shapes).enumerate() {
                assert_eq!(hs.layer, os.layer, "shape[{idx}] layer");
                let hg = hs.shape.as_ref().unwrap();
                let og = os.shape.as_ref().unwrap();
                assert_eq!(hg.attributes, og.attributes, "shape[{idx}] attributes");
                if let (
                    Some(kiapi::common::types::graphic_shape::Geometry::Arc(ha)),
                    Some(kiapi::common::types::graphic_shape::Geometry::Arc(oa)),
                ) = (&hg.geometry, &og.geometry)
                {
                    assert_eq!(ha.start, oa.start, "arc[{idx}] start");
                    assert_eq!(ha.end, oa.end, "arc[{idx}] end");
                    let hm = ha.mid.unwrap();
                    let om = oa.mid.unwrap();
                    assert!(
                        (hm.x_nm - om.x_nm).abs() <= arc_mid_tol_nm
                            && (hm.y_nm - om.y_nm).abs() <= arc_mid_tol_nm,
                        "arc[{idx}] mid: held={hm:?} oracle={om:?} tol={arc_mid_tol_nm}"
                    );
                } else {
                    assert_eq!(hg.geometry, og.geometry, "shape[{idx}] geometry");
                }
            }
        }
        drop(dir);
    }
}

#[tokio::test]
async fn repair_corrupted_footprints_carries_pad_properties_and_zone_settings() {
    use copperpour_ipc::builders::any_is;
    use copperpour_ipc::proto::kiapi::board::types::{
        Pad, PadFabricationProperty, ZoneConnectionStyle,
    };

    let (_dir, board, store, _server, handler) = corrupted_footprint_kicad(None, None).await;
    let dry = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "repair_corrupted_footprints",
                "arguments": { "board": board.to_string_lossy(), "dry_run": true }
            }
        }))
        .await
        .unwrap();
    let dry_out: serde_json::Value = serde_json::from_str(
        dry.result.as_ref().unwrap()["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dry_out["status"], "ready", "{dry_out}");
    let rev = dry_out["plan_revision"].as_str().unwrap();

    let applied = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "repair_corrupted_footprints",
                "arguments": {
                    "board": board.to_string_lossy(),
                    "dry_run": false,
                    "expected_plan_revision": rev
                }
            }
        }))
        .await
        .unwrap();
    let applied_out: serde_json::Value = serde_json::from_str(
        applied.result.as_ref().unwrap()["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(applied_out["status"], "applied", "{applied_out}");

    let repaired = held_footprint(&store);
    let pads: Vec<Pad> = repaired
        .definition
        .unwrap()
        .items
        .iter()
        .filter(|child| any_is(child, "kiapi.board.types.Pad"))
        .map(|child| Pad::decode(child.value.as_slice()).unwrap())
        .collect();
    assert_eq!(
        pads.iter()
            .filter(|p| p.fab_property == PadFabricationProperty::PfpHeatsink as i32)
            .count(),
        4
    );
    assert_eq!(
        pads.iter()
            .filter(|p| p
                .pad_stack
                .as_ref()
                .and_then(|s| s.zone_settings.as_ref())
                .is_some_and(|z| z.zone_connection == ZoneConnectionStyle::ZcsFull as i32))
            .count(),
        2
    );
}

/// #1187: `repair_corrupted_footprints` rebuilds footprint copper with the
/// solder mask its library gives it. TP1 as KiCad 10.0.8 sends it
/// (`masked_copper_flip.README.md`) is stripped of every mask first, so the
/// masks can only come from the library: on 10.0.8 the repair gives back the
/// capture's own, on 10.0.6 it rebuilds the copper without them and says so.
#[tokio::test]
async fn repair_corrupted_footprints_carries_the_solder_mask_of_footprint_copper() {
    use kiapi::board::types::BoardGraphicShape;

    const TP1_MOD: &str =
        include_str!("../../../../copperpour-core/tests/fixtures/masked_copper_tp1.kicad_mod");
    let captured = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/masked_copper_tp1.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let masked = held_copper_masks(&captured);
    assert_eq!(
        masked,
        [
            ("B.Cu".to_string(), Some((true, None))),
            ("B.Cu".to_string(), Some((true, Some(50_000)))),
            ("F.Cu".to_string(), None),
            ("F.Cu".to_string(), Some((true, None))),
            ("F.Cu".to_string(), Some((true, Some(20_000)))),
        ]
    );
    let unmasked: Vec<(String, SentMask)> = masked
        .iter()
        .map(|(layer, _)| (layer.clone(), None))
        .collect();

    // The board's TP1 has no library nickname (the README): give it one.
    let mut stripped = captured.clone();
    let definition = stripped.definition.as_mut().unwrap();
    definition.id.as_mut().unwrap().library_nickname = "MultiLayer".to_string();
    for item in &mut definition.items {
        if any_is(item, "kiapi.board.types.BoardGraphicShape") {
            let mut shape = BoardGraphicShape::decode(item.value.as_slice()).unwrap();
            shape.solder_mask = None;
            *item = pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
        }
    }
    let capture = stripped.encode_to_vec();

    for (version, expected, not_carried) in [
        ((10, 0, 8), &masked, None),
        (
            (10, 0, 6),
            &unmasked,
            Some(
                "the solder mask openings on 4 copper graphics require KiCad 10.0.7 or newer \
                 (connected KiCad is 10.0.6)",
            ),
        ),
    ] {
        let (_dir, board, store, _server, handler) =
            corrupted_footprint_kicad_on(version, None, Some((TP1_MOD, &capture))).await;
        let mut plan_revision = None;
        for id in [1, 2] {
            let mut arguments = json!({ "board": board.to_string_lossy(), "dry_run": id == 1 });
            if let Some(revision) = &plan_revision {
                arguments["expected_plan_revision"] = json!(revision);
            }
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": { "name": "repair_corrupted_footprints", "arguments": arguments }
                }))
                .await
                .unwrap();
            let out: Value = serde_json::from_str(
                response.result.unwrap()["content"][0]["text"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap();
            if id == 1 {
                assert_eq!(out["status"], "ready", "{version:?}: {out}");
                assert_eq!(out["candidates"][0]["drawing_shapes_restored"], 1, "{out}");
                let reported: Vec<&str> = out["not_carried"]
                    .as_array()
                    .map(|reasons| reasons.iter().map(|r| r.as_str().unwrap()).collect())
                    .unwrap_or_default();
                match not_carried {
                    Some(reason) => assert!(
                        reported.iter().any(|r| r.ends_with(reason)),
                        "{version:?}: {out}"
                    ),
                    None => assert!(reported.is_empty(), "{version:?}: {out}"),
                }
                plan_revision = Some(out["plan_revision"].as_str().unwrap().to_string());
            } else {
                assert_eq!(out["status"], "applied", "{version:?}: {out}");
            }
        }
        assert_eq!(
            &held_copper_masks(&held_footprint(&store)),
            expected,
            "{version:?}"
        );
    }
}

/// #1657 + #1187: `repair_corrupted_footprints` rebuilds a back-side footprint's
/// copper with the solder mask its library gives it, mirrored onto the back
/// layers. KiCad's own back-side TP1 (`masked_copper_tp1_back.ipc.bin`) is
/// stripped of every mask first, so the masks can only come from the library:
/// on 10.0.8 the repair gives back the back-side capture's own masks and
/// margins (swapped relative to front-side TP1), and on 10.0.6 it rebuilds the
/// copper on the exact mirrored back-side layers without masks and `not_carried`
/// says so.
#[tokio::test]
async fn repair_corrupted_footprints_rebuilds_masked_copper_on_the_back() {
    use kiapi::board::types::{BoardGraphicShape, BoardLayer};

    const TP1_MOD: &str =
        include_str!("../../../../copperpour-core/tests/fixtures/masked_copper_tp1.kicad_mod");
    let mut oracle = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/masked_copper_tp1_back.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    oracle
        .definition
        .as_mut()
        .unwrap()
        .id
        .as_mut()
        .unwrap()
        .library_nickname = "MultiLayer".to_string();
    assert_eq!(oracle.layer, BoardLayer::BlBCu as i32);
    let masked = vec![
        ("B.Cu".to_string(), None),
        ("B.Cu".to_string(), Some((true, None))),
        ("B.Cu".to_string(), Some((true, Some(20_000)))),
        ("F.Cu".to_string(), Some((true, None))),
        ("F.Cu".to_string(), Some((true, Some(50_000)))),
    ];
    assert_eq!(held_copper_masks(&oracle), masked);
    let unmasked: Vec<(String, SentMask)> = masked
        .iter()
        .map(|(layer, _)| (layer.clone(), None))
        .collect();
    let count_items = |fp: &FootprintInstance, type_url: &str| {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, type_url))
            .count()
    };
    let expected_pads = count_items(&oracle, "kiapi.board.types.Pad");
    let expected_shapes = count_items(&oracle, "kiapi.board.types.BoardGraphicShape");

    let mut stripped = oracle.clone();
    for item in &mut stripped.definition.as_mut().unwrap().items {
        if any_is(item, "kiapi.board.types.BoardGraphicShape") {
            let mut shape = BoardGraphicShape::decode(item.value.as_slice()).unwrap();
            shape.solder_mask = None;
            *item = pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
        }
    }
    let stripped_bytes = stripped.encode_to_vec();

    for (version, expected, not_carried) in [
        ((10, 0, 8), &masked, None),
        (
            (10, 0, 6),
            &unmasked,
            Some(
                "the solder mask openings on 4 copper graphics require KiCad 10.0.7 or newer \
                 (connected KiCad is 10.0.6)",
            ),
        ),
    ] {
        let (_dir, board, corrupted) =
            corrupt_from_capture(TP1_MOD, &stripped_bytes, "fp-tp1-back");
        let (state, _server, handler) = spawn_repair_mock(
            &board,
            vec![pack_any(&corrupted, "kiapi.board.types.FootprintInstance")],
            RepairMockConfig {
                copper_layers: 2,
                kicad_version: Some(version),
                ..Default::default()
            },
        )
        .await;
        let (dry_err, dry_out) = call_repair(
            &handler,
            1,
            json!({ "board": board.to_string_lossy(), "dry_run": true }),
        )
        .await;
        assert!(!dry_err, "{version:?}: {dry_out}");
        assert_eq!(dry_out["status"], "ready", "{version:?}: {dry_out}");
        let reported: Vec<&str> = dry_out["not_carried"]
            .as_array()
            .map(|reasons| reasons.iter().map(|r| r.as_str().unwrap()).collect())
            .unwrap_or_default();
        match not_carried {
            Some(reason) => assert!(
                reported.iter().any(|r| r.ends_with(reason)),
                "{version:?}: {dry_out}"
            ),
            None => {
                assert!(
                    dry_out.get("not_carried").is_none(),
                    "{version:?}: {dry_out}"
                );
                assert!(reported.is_empty(), "{version:?}: {dry_out}");
            }
        }
        let revision = dry_out["plan_revision"].as_str().unwrap().to_string();
        let (apply_err, apply_out) = call_repair(
            &handler,
            2,
            json!({
                "board": board.to_string_lossy(),
                "dry_run": false,
                "expected_plan_revision": revision,
            }),
        )
        .await;
        assert!(!apply_err, "{version:?}: {apply_out}");
        assert_eq!(apply_out["status"], "applied", "{version:?}: {apply_out}");

        let repaired =
            FootprintInstance::decode(state.lock().unwrap().items[0].value.as_slice()).unwrap();
        assert_eq!(repaired.layer, BoardLayer::BlBCu as i32, "{version:?}");
        assert_eq!(
            count_items(&repaired, "kiapi.board.types.Pad"),
            expected_pads,
            "{version:?}"
        );
        assert_eq!(
            count_items(&repaired, "kiapi.board.types.BoardGraphicShape"),
            expected_shapes,
            "{version:?}"
        );
        assert_eq!(&held_copper_masks(&repaired), expected, "{version:?}");
    }
}

/// #1663: footprints share a reference, before annotation or after a copy.
/// Three footprints are named U2: the corrupted U2, a clean C0603 on the
/// back at 90° as KiCad placed it (`c_0603_ipc.README.md`), and last, as a
/// lookup by reference would keep it, a corrupted copy of U2 whose anchor is
/// 10 mm to the right. The repair rebuilds each copy of U2 at its own anchor,
/// and its read-back tells all three apart, so the apply succeeds and leaves
/// the C0603 as it was.
#[tokio::test]
async fn repair_corrupted_footprints_tells_footprints_with_one_reference_apart() {
    let capture = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let reference = super::footprint_instance_reference(&capture);
    let mut copy = capture.clone();
    copy.position.as_mut().unwrap().x_nm += 10_000_000;
    let mut twin = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/c_0603_loaded_back_90.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    twin.id = Some(kiapi::common::types::Kiid {
        value: "fp-twin".to_string(),
    });
    twin.reference_field
        .as_mut()
        .and_then(|field| field.text.as_mut())
        .and_then(|text| text.text.as_mut())
        .unwrap()
        .text = reference.clone();
    assert_eq!(super::footprint_instance_reference(&twin), reference);
    assert_ne!(twin.position, capture.position);
    assert_ne!(twin.layer, capture.layer);

    let pad_positions = |footprint: &FootprintInstance| {
        let mut pads: Vec<(String, i64, i64)> = footprint
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| any_is(child, "kiapi.board.types.Pad"))
            .map(|child| Pad::decode(child.value.as_slice()).unwrap())
            .map(|pad| {
                let position = pad.position.unwrap();
                (pad.number, position.x_nm, position.y_nm)
            })
            .collect();
        pads.sort();
        pads
    };
    let expected = pad_positions(&capture);
    let expected_copy: Vec<(String, i64, i64)> = expected
        .iter()
        .map(|(number, x, y)| (number.clone(), x + 10_000_000, *y))
        .collect();
    let corrupted = with_issue_244_corruption(capture, "fp-u2");
    let copy = with_issue_244_corruption(copy, "fp-copy");
    let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
        Some((10, 0, 8)),
        None,
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
        ),
        vec![corrupted, twin.clone(), copy],
    )
    .await;

    let call = |id: u32, arguments: Value| {
        let handler = &handler;
        async move {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": { "name": "repair_corrupted_footprints", "arguments": arguments }
                }))
                .await
                .unwrap();
            serde_json::from_str::<Value>(
                response.result.unwrap()["content"][0]["text"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap()
        }
    };
    let dry = call(
        1,
        json!({ "board": board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert_eq!(dry["status"], "ready", "{dry}");
    assert_eq!(dry["candidate_count"], 2, "{dry}");
    let kiids: Vec<&str> = dry["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| candidate["kiid"].as_str().unwrap())
        .collect();
    assert_eq!(kiids, ["fp-copy", "fp-u2"], "{dry}");
    let applied = call(
        2,
        json!({
            "board": board.to_string_lossy(),
            "dry_run": false,
            "expected_plan_revision": dry["plan_revision"]
        }),
    )
    .await;
    assert_eq!(applied["status"], "applied", "{applied}");

    let held: Vec<FootprintInstance> = store
        .lock()
        .unwrap()
        .items
        .iter()
        .map(|item| FootprintInstance::decode(item.value.as_slice()).unwrap())
        .collect();
    let by_kiid = |kiid: &str| {
        held.iter()
            .find(|footprint| footprint.id.as_ref().unwrap().value == kiid)
            .unwrap()
    };
    assert_eq!(applied["repaired_count"], 2, "{applied}");
    assert_eq!(pad_positions(by_kiid("fp-u2")), expected);
    assert_eq!(pad_positions(by_kiid("fp-copy")), expected_copy);
    assert_eq!(by_kiid("fp-twin"), &twin);
}

/// #1663: KiCad writes a repair to the footprint its KIID names, and a
/// hand-edited board can load with two footprints that share one. A
/// corrupted footprint whose KIID another footprint on the board also has
/// (here a clean copy of it), or that comes without one, is refused by name
/// before anything is written.
#[tokio::test]
async fn repair_corrupted_footprints_refuses_a_kiid_it_cannot_tell_apart() {
    let capture = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    for (kiid, other, needle) in [
        ("fp-u2", Some("fp-u2"), "2 footprints on the board share"),
        ("", None, "without a KIID"),
        ("00000000-0000-0000-0000-000000000000", None, "nil KIID"),
    ] {
        let mut footprints = vec![with_issue_244_corruption(capture.clone(), kiid)];
        if let Some(other) = other {
            let mut clean = capture.clone();
            clean.id = Some(kiapi::common::types::Kiid {
                value: other.to_string(),
            });
            footprints.push(clean);
        }
        let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
            Some((10, 0, 8)),
            None,
            include_str!(
                "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
            ),
            footprints,
        )
        .await;
        let before = store.lock().unwrap().items.clone();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": "repair_corrupted_footprints",
                    "arguments": { "board": board.to_string_lossy(), "dry_run": true }
                }
            }))
            .await
            .unwrap();
        let out: Value = serde_json::from_str(
            response.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(out["status"], "conflict", "{kiid:?}: {out}");
        assert_eq!(out["candidate_count"], 0, "{kiid:?}: {out}");
        assert_eq!(
            out["diagnostics"][0]["code"], "ambiguous_footprint_kiid",
            "{kiid:?}: {out}"
        );
        assert_eq!(out["diagnostics"][0]["kiid"], kiid, "{out}");
        assert!(
            out["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains(needle),
            "{kiid:?}: {out}"
        );
        assert_eq!(store.lock().unwrap().items, before, "{kiid:?}");
        // Apply with the dry run's revision: refused the same way, nothing sent.
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": "repair_corrupted_footprints",
                    "arguments": {
                        "board": board.to_string_lossy(),
                        "dry_run": false,
                        "expected_plan_revision": out["plan_revision"]
                    }
                }
            }))
            .await
            .unwrap();
        let applied: Value = serde_json::from_str(
            response.result.unwrap()["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(applied["status"], "conflict", "{kiid:?}: {applied}");
        assert_eq!(applied["applied"], false, "{kiid:?}: {applied}");
        assert_eq!(
            applied["diagnostics"][0]["code"], "ambiguous_footprint_kiid",
            "{kiid:?}: {applied}"
        );
        assert_eq!(store.lock().unwrap().items, before, "{kiid:?}");
    }
}

/// The board pcbnew 10.0.6 wrote with R1, U1, U1's own group and a
/// board-level group of both (`footprint_children_kicad10.README.md`).
const CHILDREN_BOARD: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/footprint_children_kicad10.kicad_pcb");
/// R1's and U1's KIIDs in [`CHILDREN_BOARD`].
const R1_KIID: &str = "20a44d6b-d6bb-4ec1-ac0c-f1d3d7e20db2";
const U1_KIID: &str = "c7901245-d0c4-476f-8215-85f1183d04de";

/// #1663: KiCad looks an update's KIID up across every board item
/// (`BOARD::ResolveItem`), so a corrupted footprint whose KIID resolves to
/// another item in a hand-edited file is refused before anything is
/// written, by name, at the dry run and at an apply of its plan. The repair
/// asks KiCad with `GetItemsById`, which resolves it the same way, so it
/// also sees an empty group KiCad does not save. Here KiCad resolves R1's
/// KIID to such a group, or to a zone, besides the footprint.
#[tokio::test]
async fn repair_corrupted_footprints_refuses_a_kiid_another_item_carries() {
    use copperpour_ipc::proto::kiapi::board::types::{Group, Zone};

    fn saved(_: &str) -> String {
        CHILDREN_BOARD.to_string()
    }
    let kiid = || {
        Some(kiapi::common::types::Kiid {
            value: R1_KIID.to_string(),
        })
    };
    let empty_group = pack_any(
        &Group {
            id: kiid(),
            ..Default::default()
        },
        "kiapi.board.types.Group",
    );
    let zone = pack_any(
        &Zone {
            id: kiid(),
            ..Default::default()
        },
        "kiapi.board.types.Zone",
    );
    let capture = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let source = include_str!(
        "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
    );
    let renew = "run Tools > Repair Board in KiCad, which keeps each footprint's KIID and gives \
                 the other items new ones, then retry";
    for (name, other) in [
        ("empty group", Some(empty_group)),
        ("zone", Some(zone)),
        ("alone", None),
    ] {
        let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
            Some((10, 0, 8)),
            Some(saved),
            source,
            vec![with_issue_244_corruption(capture.clone(), R1_KIID)],
        )
        .await;
        let refused = other.is_some();
        store.lock().unwrap().items.extend(other);
        let before = store.lock().unwrap().items.clone();
        let dry = repair_step(&handler, &board, None).await;
        if !refused {
            assert_eq!(dry["status"], "ready", "{name}: {dry}");
            assert_eq!(dry["diagnostics"], json!([]), "{name}: {dry}");
            continue;
        }
        assert_eq!(dry["status"], "conflict", "{name}: {dry}");
        assert_eq!(dry["candidate_count"], 0, "{name}: {dry}");
        let what = if name == "zone" { "a Zone" } else { "a Group" };
        assert_eq!(
            dry["diagnostics"],
            json!([{
                "reference": super::footprint_instance_reference(&capture),
                "kiid": R1_KIID,
                "code": "ambiguous_footprint_kiid",
                "message": format!(
                    "KiCad's API resolves this footprint's KIID {R1_KIID} to {what} instead of \
                     the footprint, so the repair would update that item; {renew}"
                ),
            }]),
            "{name}: {dry}"
        );
        let applied = repair_step(&handler, &board, Some(&dry["plan_revision"])).await;
        assert_eq!(applied["status"], "conflict", "{name}: {applied}");
        assert_eq!(
            applied["diagnostics"], dry["diagnostics"],
            "{name}: {applied}"
        );
        let store = store.lock().unwrap();
        assert_eq!(store.items, before, "{name}");
        assert_eq!(
            (store.updates, store.creates, store.deletes),
            (0, 0, 0),
            "{name}"
        );
    }

    // A pad of one corrupted footprint carries the other's KIID. KiCad
    // resolves that KIID to the other footprint now, but caches the pad
    // when the repair sends the first one, in the same `UpdateItems`.
    let mut with_stray_pad = with_issue_244_corruption(capture.clone(), "fp-stray");
    let items = &mut with_stray_pad.definition.as_mut().unwrap().items;
    let index = items
        .iter()
        .position(|item| {
            any_is(item, "kiapi.board.types.Pad")
                && !Pad::decode(item.value.as_slice())
                    .unwrap()
                    .number
                    .is_empty()
        })
        .unwrap();
    let mut pad = Pad::decode(items[index].value.as_slice()).unwrap();
    pad.id = kiid();
    items[index] = pack_any(&pad, "kiapi.board.types.Pad");
    let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
        Some((10, 0, 8)),
        Some(saved),
        source,
        vec![
            with_stray_pad,
            with_issue_244_corruption(capture.clone(), R1_KIID),
        ],
    )
    .await;
    let before = store.lock().unwrap().items.clone();
    let dry = repair_step(&handler, &board, None).await;
    assert_eq!(dry["status"], "conflict", "{dry}");
    assert_eq!(
        dry["diagnostics"],
        json!([{
            "reference": super::footprint_instance_reference(&capture),
            "kiid": R1_KIID,
            "code": "ambiguous_footprint_kiid",
            "message": format!(
                "an item inside the footprint with KIID fp-stray, which this repair also sends, \
                 carries this footprint's KIID {R1_KIID} too, and KiCad takes it for the footprint \
                 once that one is sent, so the repair would update that item; run Tools > Repair \
                 Board in KiCad, which keeps each footprint's KIID and gives the other items new \
                 ones, then retry; it does not renew a footprint field other than Reference and \
                 Value, a point inside a footprint or a table cell, so delete such an item and add \
                 it again, or, for a Datasheet or Description field, which KiCad does not let you \
                 delete, duplicate the footprint that holds it and delete the original"
            ),
        }]),
        "{dry}"
    );
    let applied = repair_step(&handler, &board, Some(&dry["plan_revision"])).await;
    assert_eq!(applied["status"], "conflict", "{applied}");
    {
        let store = store.lock().unwrap();
        assert_eq!(store.items, before);
        assert_eq!((store.updates, store.creates, store.deletes), (0, 0, 0));
    }

    // R1's own Datasheet field carries R1's KIID. Once KiCad's id cache has
    // dropped that KIID, `GetItemsById` resolves it to the footprint, as the
    // test store does here, but the repair's `UpdateItems` caches the sent
    // field and lands on it. The saved board shows both.
    fn own_child(_: &str) -> String {
        CHILDREN_BOARD.replace("c1db31c7-ec20-47f2-b436-0f3c48e22cc2", R1_KIID)
    }
    let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
        Some((10, 0, 8)),
        Some(own_child),
        source,
        vec![with_issue_244_corruption(capture.clone(), R1_KIID)],
    )
    .await;
    let before = store.lock().unwrap().items.clone();
    let dry = repair_step(&handler, &board, None).await;
    assert_eq!(dry["status"], "conflict", "{dry}");
    assert_eq!(
        dry["diagnostics"],
        json!([{
            "reference": super::footprint_instance_reference(&capture),
            "kiid": R1_KIID,
            "code": "ambiguous_footprint_kiid",
            "message": format!(
                "2 items on the board carry this footprint's KIID {R1_KIID}, so KiCad's API could \
                 update another item in its place; {renew}; it does not renew a footprint field \
                 other than Reference and Value, a point inside a footprint or a table cell, so \
                 delete such an item and add it again, or, for a Datasheet or Description field, \
                 which KiCad does not let you delete, duplicate the footprint and delete the \
                 original"
            ),
        }]),
        "{dry}"
    );
    let applied = repair_step(&handler, &board, Some(&dry["plan_revision"])).await;
    assert_eq!(applied["status"], "conflict", "{applied}");
    let store = store.lock().unwrap();
    assert_eq!(store.items, before);
    assert_eq!((store.updates, store.creates, store.deletes), (0, 0, 0));
}

/// A dry run of `repair_corrupted_footprints`, or an apply of the plan
/// `revision`, through [`call_repair`]; neither is a tool error.
async fn repair_step(
    handler: &crate::mcp::handler::McpHandler,
    board: &Path,
    revision: Option<&Value>,
) -> Value {
    let arguments = match revision {
        None => json!({ "board": board.to_string_lossy(), "dry_run": true }),
        Some(revision) => json!({
            "board": board.to_string_lossy(),
            "dry_run": false,
            "expected_plan_revision": revision
        }),
    };
    let (is_error, body) = call_repair(handler, 1, arguments).await;
    assert!(!is_error, "{body}");
    body
}

/// #1663: footprints that share a reference, on the board KiCad wrote with
/// R1 and U1, where U1 owns a group. The check for groups a repair would drop
/// goes by KIID: a corrupted footprint that owns a group is refused by its
/// KIID, and one that only shares its reference with a footprint that owns
/// one is repaired.
#[tokio::test]
async fn repair_corrupted_footprints_refuses_only_the_footprint_that_owns_a_group() {
    fn saved(_: &str) -> String {
        CHILDREN_BOARD.to_string()
    }
    let capture = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let reference = super::footprint_instance_reference(&capture);
    let source = include_str!(
        "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
    );
    let mut copy = capture.clone();
    copy.position.as_mut().unwrap().x_nm += 10_000_000;

    // Both are corrupted; the one with U1's KIID owns the group: it alone is
    // refused, by its KIID.
    let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
        Some((10, 0, 8)),
        Some(saved),
        source,
        vec![
            with_issue_244_corruption(capture.clone(), R1_KIID),
            with_issue_244_corruption(copy, U1_KIID),
        ],
    )
    .await;
    let before = store.lock().unwrap().items.clone();
    let dry = repair_step(&handler, &board, None).await;
    assert_eq!(dry["status"], "conflict", "{dry}");
    assert_eq!(
        dry["diagnostics"],
        json!([{
            "reference": reference,
            "kiid": U1_KIID,
            "code": "footprint_children_not_carried",
            "message": format!(
                "{reference} owns 1 group, which KiCad drops when its API updates a \
                 footprint; update {reference} in KiCad's PCB editor instead"
            ),
        }]),
        "{dry}"
    );
    let applied = repair_step(&handler, &board, Some(&dry["plan_revision"])).await;
    assert_eq!(applied["status"], "conflict", "{applied}");
    assert_eq!(applied["diagnostics"], dry["diagnostics"], "{applied}");
    assert_eq!(store.lock().unwrap().items, before);

    // Only a clean footprint with the reference owns the group: nothing it
    // owns is sent, and the corrupted one is repaired.
    let mut twin = capture.clone();
    twin.id = Some(kiapi::common::types::Kiid {
        value: U1_KIID.to_string(),
    });
    let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
        Some((10, 0, 8)),
        Some(saved),
        source,
        vec![with_issue_244_corruption(capture, R1_KIID), twin.clone()],
    )
    .await;
    let dry = repair_step(&handler, &board, None).await;
    assert_eq!(dry["status"], "ready", "{dry}");
    assert_eq!(dry["diagnostics"], json!([]), "{dry}");
    assert_eq!(dry["candidate_count"], 1, "{dry}");
    let applied = repair_step(&handler, &board, Some(&dry["plan_revision"])).await;
    assert_eq!(applied["status"], "applied", "{applied}");
    assert_eq!(applied["repaired_count"], 1, "{applied}");
    let twin_after = store
        .lock()
        .unwrap()
        .items
        .iter()
        .map(|item| FootprintInstance::decode(item.value.as_slice()).unwrap())
        .find(|footprint| footprint.id.as_ref().unwrap().value == U1_KIID)
        .unwrap();
    assert_eq!(twin_after, twin);
}

/// #1663: a corrupted footprint the repair cannot rebuild, beside one it
/// can under the same reference, is named by its KIID, and nothing is
/// written at the dry run or at an apply of its plan: one whose library
/// entry cannot be found (`library_resolution_failed`), and one with more
/// anonymous pads than missing drawing shapes (`signature_mismatch`).
#[tokio::test]
async fn repair_corrupted_footprints_names_the_footprint_it_cannot_rebuild() {
    let capture = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u2.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let unresolved = {
        let mut footprint = with_issue_244_corruption(capture.clone(), "fp-bad");
        let id = footprint.definition.as_mut().unwrap().id.as_mut().unwrap();
        id.library_nickname = "No_Such_Library".to_string();
        footprint
    };
    let extra_phantom = {
        let mut footprint = with_issue_244_corruption(capture.clone(), "fp-bad");
        let phantom = Pad {
            id: Some(kiapi::common::types::Kiid {
                value: "phantom-2".to_string(),
            }),
            number: String::new(),
            pad_stack: Some(kiapi::board::types::PadStack {
                copper_layers: vec![],
                ..Default::default()
            }),
            ..Default::default()
        };
        footprint
            .definition
            .as_mut()
            .unwrap()
            .items
            .push(pack_any(&phantom, "kiapi.board.types.Pad"));
        footprint
    };
    for (bad, code) in [
        (unresolved, "library_resolution_failed"),
        (extra_phantom, "signature_mismatch"),
    ] {
        let (_dir, board, store, _server, handler) = corrupted_footprints_kicad_on(
            Some((10, 0, 8)),
            None,
            include_str!(
                "../../../../copperpour-core/tests/fixtures/issue_300_wson6_thermalvias_kicad10.kicad_mod"
            ),
            vec![with_issue_244_corruption(capture.clone(), "fp-u2"), bad],
        )
        .await;
        let before = store.lock().unwrap().items.clone();
        let dry = repair_step(&handler, &board, None).await;
        assert_eq!(dry["status"], "conflict", "{code}: {dry}");
        assert_eq!(dry["candidate_count"], 1, "{code}: {dry}");
        assert_eq!(dry["candidates"][0]["kiid"], "fp-u2", "{code}: {dry}");
        let diagnostics = dry["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1, "{code}: {dry}");
        assert_eq!(diagnostics[0]["code"], code, "{dry}");
        assert_eq!(diagnostics[0]["kiid"], "fp-bad", "{code}: {dry}");
        assert_eq!(
            diagnostics[0]["reference"],
            super::footprint_instance_reference(&capture),
            "{code}: {dry}"
        );
        assert_eq!(store.lock().unwrap().items, before, "{code}");
        let applied = repair_step(&handler, &board, Some(&dry["plan_revision"])).await;
        assert_eq!(applied["status"], "conflict", "{code}: {applied}");
        assert_eq!(applied["applied"], false, "{code}: {applied}");
        assert_eq!(
            applied["diagnostics"], dry["diagnostics"],
            "{code}: {applied}"
        );
        let store = store.lock().unwrap();
        assert_eq!(store.items, before, "{code}");
        assert_eq!(
            (store.updates, store.creates, store.deletes),
            (0, 0, 0),
            "{code}"
        );
    }
}

/// `repair_corrupted_footprints` gives the pads it rebuilds their
/// library's solder margins: the stock PQFN-8's paste margin on pads 1 to
/// 4, on both outer layers (`issue_300_ipc.README.md`), on KiCad 10.0.6
/// and 10.0.8. The board's pads are stripped of theirs first, so the
/// margins can only come from the library. Inline because KiCad writes no
/// such clause: a malformed margin in the library ends the call before
/// anything is sent, as a malformed `zone_connect` does.
#[tokio::test]
async fn repair_corrupted_footprints_carries_pad_solder_margins() {
    use crate::tools::pcb_board::board_mock::{ItemStore, spawn_kicad_holding_items};
    use copperpour_ipc::builders::{any_is, pack_any};
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad, PadStack};
    use copperpour_ipc::proto::kiapi::common::types::Kiid;
    use std::sync::{Arc, Mutex};

    const PQFN8: &str = include_str!(
        "../../../../copperpour-core/tests/fixtures/issue_300_pqfn8_kicad10.kicad_mod"
    );

    /// The repair's dry run and, when it is ready, its apply, against
    /// `library`, on KiCad `version` holding its own U6 with the #244
    /// signature, as the test above builds U4, and its pads' margins
    /// removed.
    async fn repair(
        library: &str,
        version: (u32, u32, u32),
    ) -> (Arc<Mutex<ItemStore>>, Vec<(bool, String)>) {
        let dir = tempfile::tempdir().unwrap();
        let (board, _) = issue_318_fixture(
            dir.path(),
            "Package_DFN_QFN",
            "PQFN-8-EP_6x5mm_P1.27mm_Generic",
            library,
        );
        let mut corrupted = FootprintInstance::decode(
            include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u6.ipc.bin")
                .as_slice(),
        )
        .unwrap();
        let definition = corrupted.definition.as_mut().unwrap();
        for item in &mut definition.items {
            if any_is(item, "kiapi.board.types.Pad") {
                let mut pad = Pad::decode(item.value.as_slice()).unwrap();
                let stack = pad.pad_stack.as_mut().unwrap();
                stack.front_outer_layers = None;
                stack.back_outer_layers = None;
                *item = pack_any(&pad, "kiapi.board.types.Pad");
            }
        }
        let shape = definition
            .items
            .iter()
            .position(|item| any_is(item, "kiapi.board.types.BoardGraphicShape"))
            .unwrap();
        definition.items.remove(shape);
        let phantom = Pad {
            id: Some(Kiid {
                value: "phantom-1".to_string(),
            }),
            pad_stack: Some(PadStack::default()),
            ..Default::default()
        };
        definition
            .items
            .push(pack_any(&phantom, "kiapi.board.types.Pad"));

        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![pack_any(&corrupted, "kiapi.board.types.FootprintInstance")],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec![],
            store.clone(),
            |_| {},
            kicad_version_responder(version.0, version.1, version.2),
        );
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let mut replies = Vec::new();
        let mut revision = None;
        for id in [1, 2] {
            let mut arguments = json!({ "board": board.to_string_lossy(), "dry_run": id == 1 });
            if let Some(revision) = &revision {
                arguments["expected_plan_revision"] = json!(revision);
            }
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": "repair_corrupted_footprints", "arguments": arguments }
                }))
                .await
                .unwrap();
            let result = response.result.unwrap();
            let is_error = result["isError"].as_bool().unwrap_or(false);
            let text = result["content"][0]["text"].as_str().unwrap().to_string();
            replies.push((is_error, text.clone()));
            if is_error {
                break;
            }
            let out: serde_json::Value = serde_json::from_str(&text).unwrap();
            revision = out["plan_revision"].as_str().map(str::to_string);
        }
        (store, replies)
    }

    for version in [(10, 0, 6), (10, 0, 8)] {
        let (store, replies) = repair(PQFN8, version).await;
        assert_eq!(replies.len(), 2, "{version:?}: {replies:?}");
        for ((is_error, text), status) in replies.iter().zip(["ready", "applied"]) {
            assert!(!is_error, "{version:?}: {text}");
            let out: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(out["status"], status, "{version:?}: {out}");
            assert!(
                !out["not_carried"].to_string().contains("solder"),
                "{version:?}: {out}"
            );
            // The repair restores the exposed-pad outline, which repeats its
            // first point, so only the apply that sent it notes it (#949).
            let notes = if status == "applied" {
                let mut note = crate::tools::pcb_footprint_update::reopen_for_drc_note("U6");
                note["kiid"] = json!(held_footprint(&store).id.unwrap().value);
                json!([note])
            } else {
                json!([])
            };
            assert_eq!(out["diagnostics"], notes, "{version:?}: {out}");
        }
        assert_eq!(
            placed_margins(&held_footprint(&store)),
            (
                NO_MARGINS,
                ["1", "2", "3", "4"]
                    .map(|number| (number.to_string(), (None, Some(-50_000), None)))
                    .to_vec()
            ),
            "{version:?}"
        );
    }

    let clause = "(solder_paste_margin -0.05)";
    assert_eq!(PQFN8.matches(clause).count(), 4);
    let malformed = PQFN8.replacen(clause, "(solder_paste_margin x)", 1);
    let (store, replies) = repair(&malformed, (10, 0, 8)).await;
    assert_eq!(replies.len(), 1, "{replies:?}");
    let (is_error, text) = &replies[0];
    assert!(is_error, "{text}");
    assert!(
        text.contains("pad clause 'solder_paste_margin' has an invalid value 'x'"),
        "{text}"
    );
    assert_eq!(store.lock().unwrap().updates, 0);
}

/// #701: a footprint to repair that owns a group is a conflict, at the dry
/// run, and nothing is sent: the repair sends the whole footprint back,
/// which KiCad 10.0.8 rebuilds without its groups.
#[tokio::test]
async fn repair_corrupted_footprints_refuses_a_footprint_that_owns_a_group() {
    fn grouped(reference: &str) -> String {
        format!(
            "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(footprint \
             \"Package_SON:WSON-6\"\n\t\t(layer \"F.Cu\")\n\t\t(uuid \"fp-u4\")\n\t\t\
             (property \"Reference\" \"{reference}\")\n\t\t(group \"\" (uuid \"g-701\") \
             (members))\n\t)\n)\n"
        )
    }
    let (_dir, board, store, _server, handler) =
        corrupted_footprint_kicad(Some(grouped), None).await;
    let dry = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "repair_corrupted_footprints",
                "arguments": { "board": board.to_string_lossy(), "dry_run": true }
            }
        }))
        .await
        .unwrap();
    let dry_out: serde_json::Value = serde_json::from_str(
        dry.result.as_ref().unwrap()["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(dry_out["status"], "conflict", "{dry_out}");
    let diagnostic = &dry_out["diagnostics"][0];
    assert_eq!(diagnostic["code"], "footprint_children_not_carried");
    assert_eq!(diagnostic["kiid"], "fp-u4", "{dry_out}");
    let reference = diagnostic["reference"].as_str().unwrap();
    assert_eq!(
        diagnostic["message"],
        format!(
            "{reference} owns 1 group, which KiCad drops when its API updates a footprint; \
             update {reference} in KiCad's PCB editor instead"
        )
    );
    let store = store.lock().unwrap();
    assert_eq!((store.updates, store.creates, store.deletes), (0, 0, 0));
}

// ─── #85: net-tie pad groups ────────────────────────────────────────────

/// KiCad 10.0.8's stock net ties (`net_tie_kicad10.README.md`): each one's
/// library name, text and one group.
const NET_TIE_FOOTPRINTS: [(&str, &str, &[&str]); 3] = [
    (
        "NetTie-2_SMD_Pad0.5mm",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/net_tie_2_smd_pad0.5mm_kicad10.kicad_mod"
        ),
        &["1", "2"],
    ),
    (
        "NetTie-3_THT_Pad0.3mm",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/net_tie_3_tht_pad0.3mm_kicad10.kicad_mod"
        ),
        &["1", "2", "3"],
    ),
    (
        "NetTie-4_SMD_Pad0.5mm",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/net_tie_4_smd_pad0.5mm_kicad10.kicad_mod"
        ),
        &["1", "2", "3", "4"],
    ),
];

/// Each net-tie group `footprint` holds, as pad numbers.
fn tie_groups(footprint: &FootprintInstance) -> Vec<Vec<String>> {
    footprint
        .definition
        .as_ref()
        .unwrap()
        .net_ties
        .iter()
        .map(|group| group.pad_number.clone())
        .collect()
}

/// `place_component` gives each stock net tie its library group on KiCad
/// 10.0.1 and later, and lists nothing as not carried.
#[tokio::test]
async fn place_component_carries_net_tie_pad_groups() {
    for version in [(10, 0, 1), (10, 0, 8)] {
        for (entry, source, group) in NET_TIE_FOOTPRINTS {
            let dir = tempfile::tempdir().unwrap();
            let (board, lib_id) = issue_318_fixture(dir.path(), "NetTie", entry, source);
            let store = Arc::new(Mutex::new(ItemStore::default()));
            let (is_error, text) = served_with_version(
                &board,
                store.clone(),
                version,
                "place_component",
                json!({
                    "board": board.to_string_lossy(),
                    "footprint": lib_id,
                    "reference": "NT1",
                    "x": 10.0,
                    "y": 10.0,
                }),
            )
            .await;
            assert!(!is_error, "{entry} on {version:?}: {text}");
            let out: Value = serde_json::from_str(&text).unwrap();
            assert!(
                out.get("not_carried").is_none(),
                "{entry} on {version:?}: {out}"
            );
            assert_eq!(
                tie_groups(&held_footprint(&store)),
                [group.to_vec()],
                "{entry} on {version:?}"
            );
        }
    }
}

/// Oracle test (#85, #1047): placing the stock Antenova antenna on KiCad
/// 10.0.8 sends the net-tie group and the keepout rule area KiCad reported
/// for it in `issue_300_u8.ipc.bin`, and lists neither as left out.
#[tokio::test]
async fn place_component_carries_the_net_tie_kicad_reports() {
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "RF_Antenna",
        "Antenova_SR4G013_GPS",
        include_str!(
            "../../../../copperpour-core/tests/fixtures/issue_300_antenova_sr4g013_kicad10.kicad_mod"
        ),
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "U8",
            "x": 170.0,
            "y": 115.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert!(out.get("not_carried").is_none(), "{out}");
    let oracle = FootprintInstance::decode(
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u8.ipc.bin")
            .as_slice(),
    )
    .unwrap();
    let held = held_footprint(&store).definition.unwrap();
    let oracle = oracle.definition.unwrap();
    assert_eq!(held.net_ties, oracle.net_ties);
    // Without what KiCad assigns itself: ids, the parent and the empty fill
    // it reports for a rule area.
    let zones = |definition: &kiapi::board::types::Footprint| {
        definition
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.Zone"))
            .map(|item| {
                let mut zone = kiapi::board::types::Zone::decode(item.value.as_slice()).unwrap();
                zone.id = None;
                zone.parent = None;
                zone.filled_polygons.clear();
                zone.layers.sort_unstable();
                zone
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(zones(&held).len(), 1);
    assert_eq!(zones(&held), zones(&oracle));
}

/// On KiCad 10.0.0, which would keep each group as one pad,
/// `place_component` places a net tie without its group and names the
/// group in `not_carried`, as it does pad properties before 10.0.7.
#[tokio::test]
async fn place_component_on_kicad_10_0_0_reports_net_ties_not_carried() {
    let (entry, source, _) = NET_TIE_FOOTPRINTS[1];
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(dir.path(), "NetTie", entry, source);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 0),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "NT1",
            "x": 10.0,
            "y": 10.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        out["not_carried"],
        json!([
            "net-tie pad groups (\"1, 2, 3\") require KiCad 10.0.1 or newer (connected KiCad \
             is 10.0.0)"
        ]),
        "{out}"
    );
    assert!(tie_groups(&held_footprint(&store)).is_empty());
}

/// `place_component_array` and `duplicate_component` build their
/// footprints as `place_component` does, net ties included.
#[tokio::test]
async fn array_and_duplicate_carry_net_tie_pad_groups() {
    let (entry, source, group) = NET_TIE_FOOTPRINTS[1];
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(dir.path(), "NetTie", entry, source);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    for (tool, arguments) in [
        (
            "place_component_array",
            json!({
                "board": board.to_string_lossy(),
                "footprint": lib_id,
                "start_x": 10.0,
                "start_y": 10.0,
                "count_x": 2,
                "count_y": 1,
                "spacing_x": 5.0,
                "ref_prefix": "NT",
                "ref_start": 1,
            }),
        ),
        (
            "duplicate_component",
            json!({
                "board": board.to_string_lossy(),
                "reference": "NT1",
                "new_reference": "NT9",
                "x": 30.0,
                "y": 10.0,
            }),
        ),
    ] {
        let (is_error, text) =
            served_with_version(&board, store.clone(), (10, 0, 8), tool, arguments).await;
        assert!(!is_error, "{tool}: {text}");
        let out: Value = serde_json::from_str(&text).unwrap();
        assert!(out.get("not_carried").is_none(), "{tool}: {out}");
    }
    let items = store.lock().unwrap().items.clone();
    assert_eq!(items.len(), 3);
    for item in &items {
        let footprint = FootprintInstance::decode(item.value.as_slice()).unwrap();
        assert_eq!(tie_groups(&footprint), [group.to_vec()]);
    }
}

/// A net-tie group placement could not send as the library writes it
/// refuses the part before anything reaches KiCad, naming why.
#[tokio::test]
async fn place_component_refuses_a_malformed_net_tie_group() {
    let (entry, source, _) = NET_TIE_FOOTPRINTS[1];
    let malformed = source.replace(
        "(net_tie_pad_groups \"1, 2, 3\")",
        "(net_tie_pad_groups \"1, 4\")",
    );
    assert_ne!(malformed, source, "the edit must land");
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(dir.path(), "NetTie", entry, &malformed);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "NT1",
            "x": 10.0,
            "y": 10.0,
        }),
    )
    .await;
    assert!(is_error, "{text}");
    assert!(
        text.contains("names pad '4', which the footprint does not have"),
        "{text}"
    );
    assert!(store.lock().unwrap().items.is_empty());
}

const MASKED_COPPER_MOD: &str = include_str!(
    "../../../../copperpour-core/tests/fixtures/masked_copper_graphics_kicad10.kicad_mod"
);

/// The solder mask a copper shape was sent with: `expose_copper`, and its own
/// margin in nm.
type SentMask = Option<(bool, Option<i64>)>;

/// Each copper shape KiCad holds in `footprint`, as (layer, [`SentMask`]),
/// sorted.
fn held_copper_masks(footprint: &FootprintInstance) -> Vec<(String, SentMask)> {
    use kiapi::board::types::BoardGraphicShape;
    let mut out: Vec<_> = footprint
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.BoardGraphicShape"))
        .map(|item| BoardGraphicShape::decode(item.value.as_slice()).unwrap())
        .map(|shape| {
            (
                kiapi::board::types::BoardLayer::try_from(shape.layer)
                    .ok()
                    .and_then(copperpour_ipc::builders::layer_name)
                    .unwrap_or("?")
                    .to_string(),
                shape.solder_mask.map(|mask| {
                    (
                        mask.expose_copper,
                        mask.solder_mask_margin.map(|margin| margin.value_nm),
                    )
                }),
            )
        })
        .filter(|(layer, _)| layer.ends_with(".Cu"))
        .collect();
    out.sort();
    out
}

/// #1187: copper with its solder mask open reaches KiCad 10.0.7+ with the
/// mask in `BoardGraphicShape.solder_mask`, as `PCB_SHAPE::Deserialize` reads
/// it: `expose_copper`, and the margin only where the footprint sets one.
#[tokio::test]
async fn place_component_sends_the_solder_mask_of_footprint_copper() {
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "MultiLayer",
        "TP_MaskedCopper",
        MASKED_COPPER_MOD,
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "TP1",
            "x": 10.0,
            "y": 15.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert!(out.get("not_carried").is_none(), "{out}");
    assert_eq!(
        held_copper_masks(&held_footprint(&store)),
        vec![
            ("B.Cu".to_string(), Some((true, Some(50_000)))),
            ("F.Cu".to_string(), None),
            ("F.Cu".to_string(), Some((true, None))),
        ]
    );
}

/// On a KiCad before 10.0.7, which would drop the field, the copper is
/// placed with its mask closed and `not_carried` says so.
#[tokio::test]
async fn place_component_before_10_0_7_reports_the_solder_mask_not_carried() {
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "MultiLayer",
        "TP_MaskedCopper",
        MASKED_COPPER_MOD,
    );
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 6),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "TP1",
            "x": 10.0,
            "y": 15.0,
        }),
    )
    .await;
    assert!(!is_error, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    let not_carried = out["not_carried"].as_array().unwrap();
    assert_eq!(not_carried.len(), 1, "{out}");
    let message = not_carried[0].as_str().unwrap();
    assert!(
        message.contains("the solder mask openings on 2 copper graphics require KiCad 10.0.7")
            && message.contains("10.0.7")
            && message.contains("10.0.6"),
        "{message}"
    );
    assert!(
        held_copper_masks(&held_footprint(&store))
            .iter()
            .all(|(_, mask)| mask.is_none()),
        "no mask is sent to a KiCad that would drop it"
    );
}

/// `duplicate_component` builds the copy from the library as placement does,
/// so its copper keeps the solder mask on KiCad 10.0.7+; before 10.0.7 the
/// copy has none, and `not_carried` says so.
#[tokio::test]
async fn duplicate_component_carries_the_solder_mask_of_footprint_copper() {
    let masked = vec![
        ("B.Cu".to_string(), Some((true, Some(50_000)))),
        ("F.Cu".to_string(), None),
        ("F.Cu".to_string(), Some((true, None))),
    ];
    let unmasked: Vec<(String, SentMask)> = masked
        .iter()
        .map(|(layer, _)| (layer.clone(), None))
        .collect();
    for (version, expected, not_carried) in [
        ((10, 0, 8), &masked, None),
        (
            (10, 0, 6),
            &unmasked,
            Some("the solder mask openings on 2 copper graphics require KiCad 10.0.7"),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (board, lib_id) = issue_318_fixture(
            dir.path(),
            "MultiLayer",
            "TP_MaskedCopper",
            MASKED_COPPER_MOD,
        );
        let store = Arc::new(Mutex::new(ItemStore::default()));
        let (is_error, text) = served_with_version(
            &board,
            store.clone(),
            version,
            "place_component",
            json!({
                "board": board.to_string_lossy(),
                "footprint": lib_id,
                "reference": "TP1",
                "x": 10.0,
                "y": 15.0,
            }),
        )
        .await;
        assert!(!is_error, "{version:?}: {text}");

        let (is_error, text) = served_with_version(
            &board,
            store.clone(),
            version,
            "duplicate_component",
            json!({
                "board": board.to_string_lossy(),
                "reference": "TP1",
                "new_reference": "TP2",
                "x": 30.0,
                "y": 15.0,
            }),
        )
        .await;
        assert!(!is_error, "{version:?}: {text}");
        let out: Value = serde_json::from_str(&text).unwrap();
        match not_carried {
            Some(reason) => assert!(
                out["not_carried"].as_array().is_some_and(|reasons| reasons
                    .iter()
                    .any(|r| r.as_str().is_some_and(|r| r.contains(reason)))),
                "{version:?}: {out}"
            ),
            None => assert!(out.get("not_carried").is_none(), "{version:?}: {out}"),
        }

        let items = store.lock().unwrap().items.clone();
        assert_eq!(items.len(), 2, "{version:?}");
        let copy = items
            .iter()
            .map(|item| FootprintInstance::decode(item.value.as_slice()).unwrap())
            .find(|footprint| super::footprint_instance_reference(footprint) == "TP2")
            .unwrap_or_else(|| panic!("{version:?}: no TP2"));
        assert_eq!(&held_copper_masks(&copy), expected, "{version:?}");
    }
}

/// A layer list KiCad never writes for a graphic is refused by name before
/// anything is placed.
#[tokio::test]
async fn place_component_refuses_a_graphic_layer_list_kicad_does_not_write() {
    let dir = tempfile::tempdir().unwrap();
    // The masked F.Cu polygon, not the pad, which lists the same layers.
    let masked = "(layers \"F.Cu\" \"F.Mask\")\r\n\t\t(uuid \"cb862730";
    assert_eq!(MASKED_COPPER_MOD.matches(masked).count(), 1);
    let source = MASKED_COPPER_MOD.replacen(
        masked,
        "(layers \"F.Cu\" \"B.Mask\")\r\n\t\t(uuid \"cb862730",
        1,
    );
    let (board, lib_id) = issue_318_fixture(dir.path(), "MultiLayer", "TP_MaskedCopper", &source);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let (is_error, text) = served_with_version(
        &board,
        store.clone(),
        (10, 0, 8),
        "place_component",
        json!({
            "board": board.to_string_lossy(),
            "footprint": lib_id,
            "reference": "TP1",
            "x": 10.0,
            "y": 15.0,
        }),
    )
    .await;
    assert!(is_error, "{text}");
    let out: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(out["error"]["kind"], "malformed_file", "{out:#}");
    assert!(
        text.contains("fp_poly: graphic layers (\\\"F.Cu\\\" \\\"B.Mask\\\")"),
        "{text}"
    );
    assert!(store.lock().unwrap().items.is_empty());
}

// ─── #1657: back-side repair_corrupted_footprints via mirroring helpers ───

#[derive(Default, Clone, Copy)]
enum PostUpdateMismatch {
    #[default]
    None,
    LeaveOnFront,
    AppendPhantomPad,
    DropOneGraphic,
    FailReadback,
    DropFootprint,
}

#[derive(Default)]
struct RepairMockConfig {
    copper_layers: u32,
    kicad_version: Option<(u32, u32, u32)>,
    fail_enabled_layers: bool,
    post_update_mismatch: PostUpdateMismatch,
}

struct RepairMockState {
    items: Vec<prost_types::Any>,
    begin_commits: usize,
    end_commits: Vec<i32>,
    update_batches: Vec<Vec<FootprintInstance>>,
    enabled_layers_calls: usize,
}

fn corrupt_footprint_in_place(fp: &mut FootprintInstance) {
    let def = fp.definition.as_mut().unwrap();
    let shape_idx = def
        .items
        .iter()
        .position(|item| any_is(item, "kiapi.board.types.BoardGraphicShape"))
        .unwrap();
    def.items.remove(shape_idx);
    let phantom = Pad {
        id: Some(kiapi::common::types::Kiid {
            value: "phantom-1".to_string(),
        }),
        number: String::new(),
        pad_stack: Some(kiapi::board::types::PadStack {
            copper_layers: vec![],
            ..Default::default()
        }),
        ..Default::default()
    };
    def.items.push(pack_any(&phantom, "kiapi.board.types.Pad"));
}

fn corrupt_from_capture(
    source: &str,
    capture: &[u8],
    kiid: &str,
) -> (tempfile::TempDir, std::path::PathBuf, FootprintInstance) {
    let mut fp = FootprintInstance::decode(capture).unwrap();
    let id = fp.definition.as_ref().unwrap().id.as_ref().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (board, _) = issue_318_fixture(dir.path(), &id.library_nickname, &id.entry_name, source);
    fp.id = Some(kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    corrupt_footprint_in_place(&mut fp);
    (dir, board, fp)
}

fn write_library(dir: &Path, nickname: &str, entry: &str, source: &str) {
    let pretty = dir.join(format!("{nickname}.pretty"));
    std::fs::create_dir_all(&pretty).unwrap();
    std::fs::write(pretty.join(format!("{entry}.kicad_mod")), source).unwrap();
}

fn pad_layers(pad: &Pad) -> Vec<i32> {
    let mut layers: Vec<i32> = pad
        .pad_stack
        .as_ref()
        .map(|stack| stack.layers.clone())
        .unwrap_or_default();
    layers.sort_unstable();
    layers
}

async fn spawn_repair_mock(
    board: &Path,
    initial_items: Vec<prost_types::Any>,
    config: RepairMockConfig,
) -> (
    Arc<Mutex<RepairMockState>>,
    crate::test_support::MockIpcServer,
    crate::mcp::handler::McpHandler,
) {
    use crate::tools::pcb_board::board_mock::item_kiid;
    use kiapi::common::{
        ApiResponse, ApiResponseStatus, ApiStatusCode, commands, types::KiCadObjectType as Kot,
    };

    let board_path = board.display().to_string();
    let state = Arc::new(Mutex::new(RepairMockState {
        items: initial_items,
        begin_commits: 0,
        end_commits: Vec::new(),
        update_batches: Vec::new(),
        enabled_layers_calls: 0,
    }));
    let state_in_mock = state.clone();
    let ok_response = |body: Option<prost_types::Any>| ApiResponse {
        status: Some(ApiResponseStatus {
            status: ApiStatusCode::AsOk as i32,
            error_message: String::new(),
        }),
        header: None,
        message: body,
    };
    let err_response = |code: ApiStatusCode, message: &str| ApiResponse {
        status: Some(ApiResponseStatus {
            status: code as i32,
            error_message: message.to_string(),
        }),
        header: None,
        message: None,
    };
    let ok_item_status = || {
        Some(commands::ItemStatus {
            code: commands::ItemStatusCode::IscOk as i32,
            error_message: String::new(),
        })
    };

    let server = crate::test_support::MockIpcServer::spawn("repair-backside", move |request| {
        let cmd = request.message.expect("request must pack a command");
        let url = cmd.type_url.as_str();
        let mut st = state_in_mock.lock().unwrap();

        if url.ends_with("GetOpenDocuments") {
            return ok_response(Some(pack_any(
                &commands::GetOpenDocumentsResponse {
                    documents: vec![crate::tools::pcb_board::board_mock::board_document(
                        &board_path,
                    )],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )));
        }
        if url.ends_with("GetVersion") {
            let (major, minor, patch) = config.kicad_version.unwrap_or((10, 0, 9));
            return ok_response(Some(pack_any(
                &commands::GetVersionResponse {
                    version: Some(kiapi::common::types::KiCadVersion {
                        major,
                        minor,
                        patch,
                        full_version: format!("{major}.{minor}.{patch}"),
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            )));
        }
        if url.ends_with("GetBoardEnabledLayers") {
            st.enabled_layers_calls += 1;
            if config.fail_enabled_layers {
                return err_response(ApiStatusCode::AsUnknown, "failed to read enabled layers");
            }
            let layers = match config.copper_layers {
                4 => vec![
                    kiapi::board::types::BoardLayer::BlFCu as i32,
                    kiapi::board::types::BoardLayer::BlIn1Cu as i32,
                    kiapi::board::types::BoardLayer::BlIn2Cu as i32,
                    kiapi::board::types::BoardLayer::BlBCu as i32,
                ],
                _ => vec![
                    kiapi::board::types::BoardLayer::BlFCu as i32,
                    kiapi::board::types::BoardLayer::BlBCu as i32,
                ],
            };
            return ok_response(Some(pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse {
                    copper_layer_count: config.copper_layers.max(2),
                    layers,
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            )));
        }
        if url.ends_with("SaveDocumentToString") {
            let req = commands::SaveDocumentToString::decode(cmd.value.as_slice()).unwrap();
            return ok_response(Some(pack_any(
                &commands::SavedDocumentResponse {
                    document: req.document,
                    contents: "(kicad_pcb (footprint \"Test:Q\" (uuid \"fp-q\") (pad \"1\" (property pad_prop_bga) (zone_layer_connections \"In1.Cu\") (teardrops))))\n"
                        .to_string(),
                },
                "kiapi.common.commands.SavedDocumentResponse",
            )));
        }
        if url.ends_with("BeginCommit") {
            st.begin_commits += 1;
            return ok_response(Some(pack_any(
                &commands::BeginCommitResponse {
                    id: Some(kiapi::common::types::Kiid {
                        value: "repair-commit".to_string(),
                    }),
                },
                "kiapi.common.commands.BeginCommitResponse",
            )));
        }
        if url.ends_with("EndCommit") {
            let req = commands::EndCommit::decode(cmd.value.as_slice()).unwrap();
            st.end_commits.push(req.action);
            return ok_response(Some(pack_any(
                &commands::EndCommitResponse {},
                "kiapi.common.commands.EndCommitResponse",
            )));
        }
        if url.ends_with("GetItems") {
            let req = commands::GetItems::decode(cmd.value.as_slice()).unwrap();
            let wants = |kind: Kot| req.types.contains(&(kind as i32));
            if matches!(
                config.post_update_mismatch,
                PostUpdateMismatch::FailReadback
            ) && !st.end_commits.is_empty()
                && wants(Kot::KotPcbFootprint)
            {
                return err_response(ApiStatusCode::AsUnknown, "readback transport failed");
            }
            let items = st
                .items
                .iter()
                .filter(|item| {
                    (wants(Kot::KotPcbFootprint)
                        && any_is(item, "kiapi.board.types.FootprintInstance"))
                        || (wants(Kot::KotPcbGroup) && any_is(item, "kiapi.board.types.Group"))
                })
                .cloned()
                .collect();
            return ok_response(Some(pack_any(
                &commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items,
                },
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if url.ends_with("GetItemsById") {
            // KiCad resolves each KIID (`getItemById`): here, the held items.
            let req = commands::GetItemsById::decode(cmd.value.as_slice()).unwrap();
            let ids: Vec<String> = req.items.into_iter().map(|id| id.value).collect();
            let items = st
                .items
                .iter()
                .filter(|item| item_kiid(item).is_some_and(|id| ids.contains(&id)))
                .cloned()
                .collect();
            return ok_response(Some(pack_any(
                &commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items,
                },
                "kiapi.common.commands.GetItemsResponse",
            )));
        }
        if url.ends_with("UpdateItems") {
            let req = commands::UpdateItems::decode(cmd.value.as_slice()).unwrap();
            let decoded_batch: Vec<FootprintInstance> = req
                .items
                .iter()
                .map(|any| FootprintInstance::decode(any.value.as_slice()).unwrap())
                .collect();
            st.update_batches.push(decoded_batch);
            let mut updated_items = Vec::new();
            for mut item in req.items {
                let id = item_kiid(&item);
                match config.post_update_mismatch {
                    PostUpdateMismatch::None | PostUpdateMismatch::FailReadback => {}
                    PostUpdateMismatch::LeaveOnFront => {
                        let mut fp = FootprintInstance::decode(item.value.as_slice()).unwrap();
                        fp.layer = kiapi::board::types::BoardLayer::BlFCu as i32;
                        item = pack_any(&fp, "kiapi.board.types.FootprintInstance");
                    }
                    PostUpdateMismatch::AppendPhantomPad => {
                        let mut fp = FootprintInstance::decode(item.value.as_slice()).unwrap();
                        let phantom = Pad {
                            id: Some(kiapi::common::types::Kiid {
                                value: "phantom-after-update".to_string(),
                            }),
                            number: String::new(),
                            pad_stack: Some(kiapi::board::types::PadStack {
                                copper_layers: vec![],
                                ..Default::default()
                            }),
                            ..Default::default()
                        };
                        fp.definition
                            .as_mut()
                            .unwrap()
                            .items
                            .push(pack_any(&phantom, "kiapi.board.types.Pad"));
                        item = pack_any(&fp, "kiapi.board.types.FootprintInstance");
                    }
                    PostUpdateMismatch::DropOneGraphic => {
                        let mut fp = FootprintInstance::decode(item.value.as_slice()).unwrap();
                        let items = &mut fp.definition.as_mut().unwrap().items;
                        let idx = items
                            .iter()
                            .position(|child| any_is(child, "kiapi.board.types.BoardGraphicShape"))
                            .unwrap();
                        items.remove(idx);
                        item = pack_any(&fp, "kiapi.board.types.FootprintInstance");
                    }
                    PostUpdateMismatch::DropFootprint => {
                        st.items.retain(|existing| item_kiid(existing) != id);
                        updated_items.push(commands::ItemUpdateResult {
                            status: ok_item_status(),
                            item: Some(item),
                        });
                        continue;
                    }
                }
                if let Some(slot) = st
                    .items
                    .iter_mut()
                    .find(|existing| item_kiid(existing) == id)
                {
                    *slot = item.clone();
                }
                updated_items.push(commands::ItemUpdateResult {
                    status: ok_item_status(),
                    item: Some(item),
                });
            }
            return ok_response(Some(pack_any(
                &commands::UpdateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    updated_items,
                },
                "kiapi.common.commands.UpdateItemsResponse",
            )));
        }
        err_response(
            ApiStatusCode::AsUnhandled,
            &format!("unexpected command: {url}"),
        )
    });

    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    (state, server, handler)
}

async fn call_repair(
    handler: &crate::mcp::handler::McpHandler,
    id: u64,
    arguments: Value,
) -> (bool, Value) {
    let result = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": "repair_corrupted_footprints", "arguments": arguments }
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or("{}");
    let body = serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }));
    (is_error, body)
}

#[tokio::test]
async fn back_side_repair_mirrors_c0603_90_pads_and_graphics_in_one_commit() {
    use kiapi::board::types::{BoardGraphicShape, BoardLayer};

    let c0603_src = include_str!(
        "../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
    );
    let c0603_bytes =
        include_bytes!("../../../../copperpour-core/tests/fixtures/c_0603_loaded_back_90.ipc.bin");
    let q1_src =
        include_str!("../../../../copperpour-core/tests/fixtures/issue_85_pad_offset.kicad_mod");
    let q1_bytes =
        include_bytes!("../../../../copperpour-core/tests/fixtures/issue_85_pad_Q1.ipc.bin");

    let mut oracle_back = FootprintInstance::decode(c0603_bytes.as_slice()).unwrap();
    oracle_back.id = Some(kiapi::common::types::Kiid {
        value: "back-c0603".to_string(),
    });
    let mut corrupted_back = oracle_back.clone();
    corrupted_back.locked = kiapi::common::types::LockedState::LsLocked as i32;
    for item in &mut corrupted_back.definition.as_mut().unwrap().items {
        if !any_is(item, "kiapi.board.types.Pad") {
            continue;
        }
        let mut pad = Pad::decode(item.value.as_slice()).unwrap();
        if pad.number == "1" {
            pad.net = Some(copperpour_ipc::builders::net("SIG", 1));
        } else if pad.number == "2" {
            pad.locked = kiapi::common::types::LockedState::LsLocked as i32;
        }
        *item = pack_any(&pad, "kiapi.board.types.Pad");
    }
    corrupt_footprint_in_place(&mut corrupted_back);

    let non_shapes = |fp: &FootprintInstance| -> Vec<prost_types::Any> {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| {
                !any_is(child, "kiapi.board.types.Pad")
                    && !any_is(child, "kiapi.board.types.BoardGraphicShape")
            })
            .cloned()
            .collect()
    };
    let original_non_shapes = non_shapes(&corrupted_back);
    assert!(!original_non_shapes.is_empty());
    let find_pad = |fp: &FootprintInstance, number: &str| -> Pad {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| any_is(child, "kiapi.board.types.Pad"))
            .map(|child| Pad::decode(child.value.as_slice()).unwrap())
            .find(|pad| pad.number == number)
            .unwrap()
    };
    let orig_pad_1 = find_pad(&corrupted_back, "1");
    let orig_pad_2 = find_pad(&corrupted_back, "2");

    let mut corrupted_front = FootprintInstance::decode(q1_bytes.as_slice()).unwrap();
    corrupted_front.id = Some(kiapi::common::types::Kiid {
        value: "front-q1".to_string(),
    });
    corrupt_footprint_in_place(&mut corrupted_front);

    let dir = tempfile::tempdir().unwrap();
    let back_id = corrupted_back
        .definition
        .as_ref()
        .unwrap()
        .id
        .as_ref()
        .unwrap();
    let front_id = corrupted_front
        .definition
        .as_ref()
        .unwrap()
        .id
        .as_ref()
        .unwrap();
    write_library(
        dir.path(),
        &back_id.library_nickname,
        &back_id.entry_name,
        c0603_src,
    );
    write_library(
        dir.path(),
        &front_id.library_nickname,
        &front_id.entry_name,
        q1_src,
    );
    std::fs::write(
        dir.path().join("fp-lib-table"),
        format!(
            "(fp_lib_table\n  (version 7)\n  \
             (lib (name \"{}\")(type \"KiCad\")(uri \"${{KIPRJMOD}}/{}.pretty\")(options \"\")(descr \"\"))\n  \
             (lib (name \"{}\")(type \"KiCad\")(uri \"${{KIPRJMOD}}/{}.pretty\")(options \"\")(descr \"\")))\n",
            back_id.library_nickname,
            back_id.library_nickname,
            front_id.library_nickname,
            front_id.library_nickname,
        ),
    )
    .unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb (version 20260206) (generator \"pcbnew\"))\n",
    )
    .unwrap();

    let initial = vec![
        pack_any(&corrupted_back, "kiapi.board.types.FootprintInstance"),
        pack_any(&corrupted_front, "kiapi.board.types.FootprintInstance"),
    ];
    let (state, _server, handler) = spawn_repair_mock(
        &board,
        initial.clone(),
        RepairMockConfig {
            copper_layers: 4,
            ..Default::default()
        },
    )
    .await;

    let (dry_err, dry_out) = call_repair(
        &handler,
        1,
        json!({ "board": board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert!(!dry_err, "{dry_out}");
    assert_eq!(dry_out["status"], "ready", "{dry_out}");
    assert_eq!(dry_out["candidate_count"], 2, "{dry_out}");
    assert_eq!(state.lock().unwrap().items, initial);
    assert_eq!(state.lock().unwrap().begin_commits, 0);

    let (stale_err, stale_out) = call_repair(
        &handler,
        2,
        json!({
            "board": board.to_string_lossy(),
            "dry_run": false,
            "expected_plan_revision": "0".repeat(64)
        }),
    )
    .await;
    assert!(!stale_err, "{stale_out}");
    assert_eq!(stale_out["status"], "conflict", "{stale_out}");
    assert_eq!(stale_out["diagnostics"][0]["code"], "stale_plan_revision");
    assert_eq!(state.lock().unwrap().begin_commits, 0);

    let rev = dry_out["plan_revision"].as_str().unwrap();
    let (app_err, app_out) = call_repair(
        &handler,
        3,
        json!({
            "board": board.to_string_lossy(),
            "dry_run": false,
            "expected_plan_revision": rev
        }),
    )
    .await;
    assert!(!app_err, "{app_out}");
    assert_eq!(app_out["status"], "applied", "{app_out}");
    assert_eq!(app_out["repaired_count"], 2, "{app_out}");

    let mock = state.lock().unwrap();
    assert_eq!(mock.begin_commits, 1);
    assert_eq!(
        mock.end_commits,
        vec![kiapi::common::commands::CommitAction::CmaCommit as i32]
    );
    assert_eq!(mock.update_batches.len(), 1);
    assert_eq!(mock.update_batches[0].len(), 2);

    let final_back = mock.update_batches[0]
        .iter()
        .find(|fp| fp.id.as_ref().unwrap().value == "back-c0603")
        .unwrap();
    assert_eq!(final_back.layer, BoardLayer::BlBCu as i32);
    assert_eq!(final_back.orientation.unwrap().value_degrees, -90.0);
    assert_eq!(
        final_back.locked,
        kiapi::common::types::LockedState::LsLocked as i32
    );
    assert_eq!(final_back.reference_field, corrupted_back.reference_field);
    assert_eq!(final_back.value_field, corrupted_back.value_field);
    assert_eq!(non_shapes(final_back), original_non_shapes);

    for number in ["1", "2"] {
        let pad = find_pad(final_back, number);
        let oracle_pad = find_pad(&oracle_back, number);
        assert_eq!(
            pad_layers(&pad),
            vec![
                BoardLayer::BlBCu as i32,
                BoardLayer::BlBPaste as i32,
                BoardLayer::BlBMask as i32
            ]
        );
        assert_eq!(pad.position, oracle_pad.position, "pad {number} position");
        let pad_angle = pad
            .pad_stack
            .as_ref()
            .unwrap()
            .angle
            .unwrap()
            .value_degrees
            .rem_euclid(360.0)
            .round() as i64;
        let oracle_angle = oracle_pad
            .pad_stack
            .as_ref()
            .unwrap()
            .angle
            .unwrap()
            .value_degrees
            .rem_euclid(360.0)
            .round() as i64;
        assert_eq!(pad_angle, oracle_angle, "pad {number} angle");
    }
    let pad_1 = find_pad(final_back, "1");
    let pad_2 = find_pad(final_back, "2");
    assert_eq!(pad_1.id, orig_pad_1.id);
    assert_eq!(pad_1.net.as_ref().unwrap().name, "SIG");
    assert_eq!(pad_2.id, orig_pad_2.id);
    assert_eq!(
        pad_2.locked,
        kiapi::common::types::LockedState::LsLocked as i32
    );

    let shape_summary = |fp: &FootprintInstance| {
        let mut shapes: Vec<(i32, Vec<u8>)> = fp
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| any_is(child, "kiapi.board.types.BoardGraphicShape"))
            .map(|child| {
                let mut shape = BoardGraphicShape::decode(child.value.as_slice()).unwrap();
                shape.id = None;
                shape.parent = None;
                shape.net = None;
                shape.locked = kiapi::common::types::LockedState::LsUnlocked as i32;
                if let Some(graphic) = shape.shape.as_mut() {
                    if let Some(stroke) = graphic
                        .attributes
                        .as_mut()
                        .and_then(|attrs| attrs.stroke.as_mut())
                    {
                        if matches!(
                            stroke.style(),
                            kiapi::common::types::StrokeLineStyle::SlsUnknown
                                | kiapi::common::types::StrokeLineStyle::SlsDefault
                                | kiapi::common::types::StrokeLineStyle::SlsSolid
                        ) {
                            stroke.style = kiapi::common::types::StrokeLineStyle::SlsSolid as i32;
                        }
                        stroke.color = None;
                    }
                    if let Some(kiapi::common::types::graphic_shape::Geometry::Rectangle(rect)) =
                        graphic.geometry.as_mut()
                        && rect
                            .corner_radius
                            .as_ref()
                            .is_some_and(|radius| radius.value_nm == 0)
                    {
                        rect.corner_radius = None;
                    }
                }
                (shape.layer, shape.encode_to_vec())
            })
            .collect();
        shapes.sort();
        shapes
    };
    let mut shape_layers: Vec<i32> = final_back
        .definition
        .as_ref()
        .unwrap()
        .items
        .iter()
        .filter(|child| any_is(child, "kiapi.board.types.BoardGraphicShape"))
        .map(|child| {
            BoardGraphicShape::decode(child.value.as_slice())
                .unwrap()
                .layer
        })
        .collect();
    shape_layers.sort_unstable();
    assert_eq!(
        shape_layers,
        vec![
            BoardLayer::BlBSilkS as i32,
            BoardLayer::BlBSilkS as i32,
            BoardLayer::BlBCrtYd as i32,
            BoardLayer::BlBFab as i32,
        ]
    );
    // Verify mirrored shape geometry matches KiCad's back-side capture.
    assert_eq!(shape_summary(final_back), shape_summary(&oracle_back));
}

#[tokio::test]
async fn back_side_custom_padstack_repair_mirrors_and_trims_to_board_copper_layers() {
    use kiapi::board::types::{BoardLayer, PadStackShape, ZoneConnectionStyle};

    let source = include_str!(
        "../../../../copperpour-core/tests/fixtures/padstacks_custom_kicad10.kicad_mod"
    );
    let dir = tempfile::tempdir().unwrap();
    let (board, lib_id) = issue_318_fixture(
        dir.path(),
        "custom-padstack",
        "PinHeader_1x03_P2.54mm_Vertical",
        source,
    );
    let make_corrupted = |reference: &str, kiid: &str, x: f64| {
        let prepared =
            crate::tools::pcb_components::PreparedFootprintPlacement::from_library_for_ipc(
                source,
                &lib_id,
                reference,
                Some("PinHeader_1x03_P2.54mm_Vertical"),
                x,
                30.0,
                90.0,
                "B.Cu",
            )
            .unwrap();
        let built = prepared
            .ipc_item(&lib_id, reference, x, 30.0, Default::default())
            .unwrap();
        let mut fp = FootprintInstance::decode(built.value.as_slice()).unwrap();
        fp.id = Some(kiapi::common::types::Kiid {
            value: kiid.to_string(),
        });
        fp.layer = BoardLayer::BlBCu as i32;
        fp.orientation = Some(kiapi::common::types::Angle {
            value_degrees: 90.0,
        });
        corrupt_footprint_in_place(&mut fp);
        fp
    };
    let j2 = make_corrupted("J2", "fp-j2", 20.0);
    let j3 = make_corrupted("J3", "fp-j3", 40.0);

    // 1. Two back-side custom-padstack footprints on 4 layers: cached to 1 GetBoardEnabledLayers
    // per RPC, trimmed to 4 copper layers, In1.Cu circle flipped to In2.Cu, and rectangular
    // pad 1 receives of_flipped_padstack's 90° spoke angle.
    let (state, _server, handler) = spawn_repair_mock(
        &board,
        vec![
            pack_any(&j2, "kiapi.board.types.FootprintInstance"),
            pack_any(&j3, "kiapi.board.types.FootprintInstance"),
        ],
        RepairMockConfig {
            copper_layers: 4,
            ..Default::default()
        },
    )
    .await;
    let (dry_err, dry_out) = call_repair(
        &handler,
        1,
        json!({ "board": board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert!(!dry_err, "{dry_out}");
    assert_eq!(dry_out["status"], "ready", "{dry_out}");
    assert_eq!(state.lock().unwrap().enabled_layers_calls, 1);

    let rev = dry_out["plan_revision"].as_str().unwrap();
    let (app_err, app_out) = call_repair(
        &handler,
        2,
        json!({
            "board": board.to_string_lossy(),
            "dry_run": false,
            "expected_plan_revision": rev
        }),
    )
    .await;
    assert!(!app_err, "{app_out}");
    assert_eq!(app_out["status"], "applied", "{app_out}");
    {
        let mock = state.lock().unwrap();
        assert_eq!(mock.enabled_layers_calls, 2);
        assert_eq!(mock.update_batches.len(), 1);
        let repaired = mock.update_batches[0]
            .iter()
            .find(|fp| fp.id.as_ref().unwrap().value == "fp-j2")
            .unwrap();
        let pad_1 = repaired
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| any_is(child, "kiapi.board.types.Pad"))
            .map(|child| Pad::decode(child.value.as_slice()).unwrap())
            .find(|pad| pad.number == "1")
            .unwrap();
        let stack = pad_1.pad_stack.unwrap();
        let mut custom_layers: Vec<(i32, i32)> = stack
            .copper_layers
            .iter()
            .map(|layer| (layer.layer, layer.shape))
            .collect();
        custom_layers.sort_unstable();
        assert_eq!(
            custom_layers,
            vec![
                (BoardLayer::BlFCu as i32, PadStackShape::PssRectangle as i32),
                (
                    BoardLayer::BlIn1Cu as i32,
                    PadStackShape::PssRectangle as i32
                ),
                (BoardLayer::BlIn2Cu as i32, PadStackShape::PssCircle as i32),
                (BoardLayer::BlBCu as i32, PadStackShape::PssRectangle as i32),
            ]
        );
        let zone = stack.zone_settings.unwrap();
        assert_eq!(
            zone.zone_connection,
            ZoneConnectionStyle::ZcsInherited as i32
        );
        assert_eq!(
            zone.thermal_spokes.unwrap().angle.unwrap().value_degrees,
            90.0
        );
    }

    // 2. GetBoardEnabledLayers failure stops before any write with handler_error captured.
    let (fail_state, _fail_server, fail_handler) = spawn_repair_mock(
        &board,
        vec![pack_any(&j2, "kiapi.board.types.FootprintInstance")],
        RepairMockConfig {
            copper_layers: 4,
            fail_enabled_layers: true,
            ..Default::default()
        },
    )
    .await;
    let reporter = crate::test_support::RecordingCaptureSink::install(&fail_handler);
    let (is_error, body) = call_repair(
        &fail_handler,
        1,
        json!({ "board": board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(
        message.contains("failed to read enabled layers"),
        "{message}"
    );
    {
        let fail_mock = fail_state.lock().unwrap();
        assert_eq!(fail_mock.update_batches.len(), 0);
        assert_eq!(fail_mock.begin_commits, 0);
    }
    assert_eq!(reporter.captured().len(), 1, "{:?}", reporter.captured());

    // 3. A 2-layer board with an In3.Cu library graphic on B.Cu returns conflict with
    // unsupported_library_footprint and performs no writes.
    let c0603_src = include_str!(
        "../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
    );
    let inner_graphic_src = c0603_src.replace(
        "(layer \"F.Fab\")\n\t)\n\t(fp_text",
        "(layer \"F.Fab\")\n\t)\n\t(fp_line\n\t\t(start 0 0)\n\t\t(end 1 1)\n\t\t(stroke (width 0.12) (type solid))\n\t\t(layer \"In3.Cu\")\n\t)\n\t(fp_text",
    );
    assert_ne!(inner_graphic_src, c0603_src, "fixture edit must land");
    let c0603_bytes =
        include_bytes!("../../../../copperpour-core/tests/fixtures/c_0603_loaded_back_90.ipc.bin");
    let (in3_dir, in3_board, mut in3_fp) =
        corrupt_from_capture(&inner_graphic_src, c0603_bytes, "back-in3");
    // Match #244's 1:1 signature: 1 phantom pad vs 1 missing shape (5 expected, 4 present).
    in3_fp.definition.as_mut().unwrap().items.push(pack_any(
        &kiapi::board::types::BoardGraphicShape::default(),
        "kiapi.board.types.BoardGraphicShape",
    ));
    let (in3_state, _in3_server, in3_handler) = spawn_repair_mock(
        &in3_board,
        vec![pack_any(&in3_fp, "kiapi.board.types.FootprintInstance")],
        RepairMockConfig {
            copper_layers: 2,
            ..Default::default()
        },
    )
    .await;
    let (conflict_err, conflict_body) = call_repair(
        &in3_handler,
        1,
        json!({ "board": in3_board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert!(!conflict_err, "{conflict_body}");
    assert_eq!(conflict_body["status"], "conflict", "{conflict_body}");
    assert_eq!(
        conflict_body["diagnostics"][0]["code"], "unsupported_library_footprint",
        "{conflict_body}"
    );
    assert_eq!(
        conflict_body["diagnostics"][0]["kiid"], "back-in3",
        "{conflict_body}"
    );
    let diag_msg = conflict_body["diagnostics"][0]["message"].as_str().unwrap();
    assert!(diag_msg.contains("In3.Cu"), "{diag_msg}");
    assert_eq!(in3_state.lock().unwrap().begin_commits, 0);
    drop(in3_dir);

    // 4. A 2-layer board with an In3.Cu library pad layer list on B.Cu exercises the
    // mirror_pad error branch and returns conflict with unsupported_library_footprint.
    let pad_in3_src = c0603_src.replacen(
        "(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")",
        "(layers \"F.Cu\" \"In3.Cu\" \"F.Mask\" \"F.Paste\")",
        1,
    );
    assert_ne!(pad_in3_src, c0603_src, "fixture edit must land");
    let (pad_in3_dir, pad_in3_board, pad_in3_fp) =
        corrupt_from_capture(&pad_in3_src, c0603_bytes, "back-pad-in3");
    let (pad_in3_state, _pad_in3_server, pad_in3_handler) = spawn_repair_mock(
        &pad_in3_board,
        vec![pack_any(&pad_in3_fp, "kiapi.board.types.FootprintInstance")],
        RepairMockConfig {
            copper_layers: 2,
            ..Default::default()
        },
    )
    .await;
    let (pad_conflict_err, pad_conflict_body) = call_repair(
        &pad_in3_handler,
        1,
        json!({ "board": pad_in3_board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert!(!pad_conflict_err, "{pad_conflict_body}");
    assert_eq!(
        pad_conflict_body["status"], "conflict",
        "{pad_conflict_body}"
    );
    assert_eq!(
        pad_conflict_body["diagnostics"][0]["code"], "unsupported_library_footprint",
        "{pad_conflict_body}"
    );
    let pad_diag_msg = pad_conflict_body["diagnostics"][0]["message"]
        .as_str()
        .unwrap();
    assert!(pad_diag_msg.contains("In3.Cu"), "{pad_diag_msg}");
    assert_eq!(pad_in3_state.lock().unwrap().begin_commits, 0);
    drop(pad_in3_dir);
}

#[tokio::test]
async fn back_side_repair_post_commit_readback_failures_are_uncertain_and_captured() {
    let source = include_str!(
        "../../../../copperpour-core/tests/fixtures/c_0603_1608metric_kicad10.kicad_mod"
    );
    let capture =
        include_bytes!("../../../../copperpour-core/tests/fixtures/c_0603_loaded_back_90.ipc.bin");

    for (mismatch, expect_reference, expected_substring) in [
        (
            PostUpdateMismatch::LeaveOnFront,
            true,
            "layer F.Cu (expected B.Cu)",
        ),
        (PostUpdateMismatch::AppendPhantomPad, true, "1 phantom pads"),
        (
            PostUpdateMismatch::DropOneGraphic,
            true,
            "3/4 drawing shapes",
        ),
        (
            PostUpdateMismatch::FailReadback,
            false,
            "post-commit read-back failed",
        ),
        (
            PostUpdateMismatch::DropFootprint,
            false,
            "only 0 repaired footprints",
        ),
    ] {
        let (_dir, board, corrupted) = corrupt_from_capture(source, capture, "back-c0603");
        let reference = super::footprint_instance_reference(&corrupted);

        let (state, _server, handler) = spawn_repair_mock(
            &board,
            vec![pack_any(&corrupted, "kiapi.board.types.FootprintInstance")],
            RepairMockConfig {
                copper_layers: 4,
                post_update_mismatch: mismatch,
                ..Default::default()
            },
        )
        .await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let (dry_err, dry_out) = call_repair(
            &handler,
            1,
            json!({ "board": board.to_string_lossy(), "dry_run": true }),
        )
        .await;
        assert!(!dry_err, "{dry_out}");
        let rev = dry_out["plan_revision"].as_str().unwrap();

        let (is_error, body) = call_repair(
            &handler,
            2,
            json!({
                "board": board.to_string_lossy(),
                "dry_run": false,
                "expected_plan_revision": rev
            }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        let message = body["message"].as_str().unwrap();
        if expect_reference {
            assert!(message.contains(&reference), "{message}");
        }
        assert!(message.contains("inspect the live board"), "{message}");
        assert!(message.contains("Ctrl-Z"), "{message}");
        assert!(
            message.contains(expected_substring),
            "expected '{expected_substring}' in '{message}'"
        );
        assert_eq!(
            state.lock().unwrap().end_commits,
            vec![kiapi::common::commands::CommitAction::CmaCommit as i32]
        );
        assert_eq!(reporter.captured().len(), 1, "{:?}", reporter.captured());
    }
}

#[tokio::test]
async fn back_side_normal_pad_keeps_library_zone_settings() {
    use kiapi::board::types::{BoardLayer, ZoneConnectionStyle};

    let source = include_str!(
        "../../../../copperpour-core/tests/fixtures/issue_300_texas_rgy_kicad10.kicad_mod"
    );
    let capture = include_bytes!("../../../../copperpour-core/tests/fixtures/issue_300_u5.ipc.bin");
    let oracle = FootprintInstance::decode(capture.as_slice()).unwrap();
    assert_eq!(oracle.layer, BoardLayer::BlBCu as i32);
    let (_dir, board, corrupted) = corrupt_from_capture(source, capture, "back-u5");

    let (state, _server, handler) = spawn_repair_mock(
        &board,
        vec![pack_any(&corrupted, "kiapi.board.types.FootprintInstance")],
        RepairMockConfig {
            copper_layers: 2,
            ..Default::default()
        },
    )
    .await;

    let (dry_err, dry_out) = call_repair(
        &handler,
        1,
        json!({ "board": board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert!(!dry_err, "{dry_out}");
    assert_eq!(dry_out["status"], "ready", "{dry_out}");
    let rev = dry_out["plan_revision"].as_str().unwrap();

    let (app_err, app_out) = call_repair(
        &handler,
        2,
        json!({
            "board": board.to_string_lossy(),
            "dry_run": false,
            "expected_plan_revision": rev
        }),
    )
    .await;
    assert!(!app_err, "{app_out}");
    assert_eq!(app_out["status"], "applied", "{app_out}");

    let mock = state.lock().unwrap();
    let repaired = FootprintInstance::decode(mock.items[0].value.as_slice()).unwrap();
    assert_eq!(repaired.layer, BoardLayer::BlBCu as i32);

    let zone_by_pad_number = |fp: &FootprintInstance| {
        let mut entries: Vec<(String, Option<kiapi::board::types::ZoneConnectionSettings>)> = fp
            .definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| any_is(child, "kiapi.board.types.Pad"))
            .map(|child| {
                let pad = Pad::decode(child.value.as_slice()).unwrap();
                let zone = pad.pad_stack.and_then(|stack| stack.zone_settings);
                (pad.number, zone)
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries
    };

    let oracle_zones = zone_by_pad_number(&oracle);
    let repaired_zones = zone_by_pad_number(&repaired);
    assert_eq!(repaired_zones.len(), oracle_zones.len());

    let mut full_count = 0usize;
    for ((rep_num, rep_zone), (ora_num, ora_zone)) in repaired_zones.iter().zip(&oracle_zones) {
        assert_eq!(rep_num, ora_num);
        assert_eq!(rep_zone, ora_zone, "pad '{rep_num}' zone_settings");
        if let Some(zone) = ora_zone
            && zone.zone_connection == ZoneConnectionStyle::ZcsFull as i32
        {
            full_count += 1;
            let rep = rep_zone.as_ref().unwrap();
            assert_eq!(rep.zone_connection, ZoneConnectionStyle::ZcsFull as i32);
            assert_eq!(
                rep.thermal_spokes
                    .as_ref()
                    .unwrap()
                    .angle
                    .unwrap()
                    .value_degrees,
                45.0,
                "pad '{rep_num}' thermal spoke angle"
            );
        }
    }
    assert_eq!(full_count, 20);
}

#[tokio::test]
async fn back_side_front_inner_back_padstack_uses_flipped_zone_settings() {
    use kiapi::board::types::ZoneConnectionStyle;

    let source =
        include_str!("../../../../copperpour-core/tests/fixtures/padstacks_kicad10.kicad_mod");
    let capture =
        include_bytes!("../../../../copperpour-core/tests/fixtures/padstacks_back_90_ipc.bin");
    let oracle = FootprintInstance::decode(capture.as_slice()).unwrap();
    let (_dir, board, corrupted) = corrupt_from_capture(source, capture, "back-j4");

    let (state, _server, handler) = spawn_repair_mock(
        &board,
        vec![pack_any(&corrupted, "kiapi.board.types.FootprintInstance")],
        RepairMockConfig {
            copper_layers: 4,
            ..Default::default()
        },
    )
    .await;

    let (dry_err, dry_out) = call_repair(
        &handler,
        1,
        json!({ "board": board.to_string_lossy(), "dry_run": true }),
    )
    .await;
    assert!(!dry_err, "{dry_out}");
    assert_eq!(dry_out["status"], "ready", "{dry_out}");
    let rev = dry_out["plan_revision"].as_str().unwrap();

    let (app_err, app_out) = call_repair(
        &handler,
        2,
        json!({
            "board": board.to_string_lossy(),
            "dry_run": false,
            "expected_plan_revision": rev
        }),
    )
    .await;
    assert!(!app_err, "{app_out}");
    assert_eq!(app_out["status"], "applied", "{app_out}");

    let mock = state.lock().unwrap();
    let repaired = FootprintInstance::decode(mock.items[0].value.as_slice()).unwrap();
    let find_pad = |fp: &FootprintInstance, number: &str| {
        fp.definition
            .as_ref()
            .unwrap()
            .items
            .iter()
            .filter(|child| any_is(child, "kiapi.board.types.Pad"))
            .map(|child| Pad::decode(child.value.as_slice()).unwrap())
            .find(|pad| pad.number == number)
            .unwrap()
    };

    // Pad 2 carries (zone_connect 1), (thermal_bridge_width 0.35), (thermal_gap 0.3)
    // and (clearance 0.25) on its front copper; flipping sends those to the back where
    // KiCad's API reports inherited/none on the new front copper.
    let rep_pad_2 = find_pad(&repaired, "2");
    assert_eq!(rep_pad_2.copper_clearance_override, None);
    let rep_2 = rep_pad_2.pad_stack.unwrap();
    let ora_2 = find_pad(&oracle, "2").pad_stack.unwrap();
    let rep_2_zone = rep_2.zone_settings.unwrap();
    let rep_2_spokes = rep_2_zone.thermal_spokes.unwrap();
    assert_eq!(
        rep_2_zone.zone_connection,
        ZoneConnectionStyle::ZcsInherited as i32
    );
    assert_eq!(rep_2_spokes.width, None);
    assert_eq!(rep_2_spokes.gap, None);
    assert_eq!(
        rep_2_spokes.angle.unwrap().value_degrees,
        ora_2
            .zone_settings
            .as_ref()
            .unwrap()
            .thermal_spokes
            .as_ref()
            .unwrap()
            .angle
            .unwrap()
            .value_degrees
    );

    // Pad 3's back trapezoid becomes the flipped front shape and takes KiCad's 45°
    // default thermal spoke angle instead of the front-side 90°.
    let rep_3 = find_pad(&repaired, "3").pad_stack.unwrap();
    let ora_3 = find_pad(&oracle, "3").pad_stack.unwrap();
    assert_eq!(
        rep_3
            .zone_settings
            .unwrap()
            .thermal_spokes
            .unwrap()
            .angle
            .unwrap()
            .value_degrees,
        45.0
    );
    assert_eq!(
        ora_3
            .zone_settings
            .unwrap()
            .thermal_spokes
            .unwrap()
            .angle
            .unwrap()
            .value_degrees,
        45.0
    );
}
