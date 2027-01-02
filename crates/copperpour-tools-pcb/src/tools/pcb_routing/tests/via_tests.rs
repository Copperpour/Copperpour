use super::*;
use crate::tools::pcb_board::board_mock::{
    ItemStore, copper_check_reads, ctx_talking_to, spawn_kicad_holding_items,
};
use copperpour_ipc::proto::kiapi;
use prost::Message;
use std::sync::{Arc, Mutex};

fn board_file(dir: &tempfile::TempDir) -> std::path::PathBuf {
    let board = dir.path().join("target.kicad_pcb");
    std::fs::write(&board, "(kicad_pcb (version 20260206))").unwrap();
    board
}

fn via(kiid: &str, net: &str, x: f64, y: f64) -> prost_types::Any {
    let mut via = copperpour_ipc::builders::build_via(net, 1, x, y, 0.3, 0.6);
    via.id = Some(kiapi::common::types::Kiid {
        value: kiid.to_string(),
    });
    copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via")
}

fn via_of(item: &prost_types::Any) -> kiapi::board::types::Via {
    kiapi::board::types::Via::decode(item.value.as_slice()).unwrap()
}

/// KiCad's re-netting on commit: a via anywhere right of x = 10 lands on
/// an LED data trace and is stored on that net.
fn led_trace_right_of_ten(item: &mut prost_types::Any) {
    if !copperpour_ipc::builders::any_is(item, "kiapi.board.types.Via") {
        return;
    }
    let mut via = via_of(item);
    if via.position.unwrap_or_default().x_nm > 10_000_000 {
        via.net = Some(copperpour_ipc::builders::net("LED_D1", 2));
        *item = copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via");
    }
}

fn body(result: &CallToolResult) -> serde_json::Value {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap_or_else(|_| json!(text))
        }
        other => panic!("expected text result, got {other:?}"),
    }
}

#[tokio::test]
async fn add_via_reports_the_net_kicad_stored() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(
        &board,
        vec!["", "GND", "LED_D1"],
        store.clone(),
        led_trace_right_of_ten,
        |command, _| copper_check_reads(command),
    );

    let result = handle_add_via(
        &json!({ "board": board.to_string_lossy(), "net_name": "GND", "x": 1.0, "y": 2.0 }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = body(&result);
    assert_eq!(body["net"], json!("GND"));
    assert_eq!(body["uuid"], json!("created-1"));
    assert_eq!(body["source"], json!("ipc_readback"));
    assert_eq!(store.lock().unwrap().items.len(), 1);
}

#[tokio::test]
async fn add_via_with_matching_net_at_wrong_position_is_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(
        &board,
        vec!["", "GND"],
        store.clone(),
        |item| {
            let mut settled = via_of(item);
            settled.position = Some(copperpour_ipc::builders::vec2(3.0, 4.0));
            *item = copperpour_ipc::builders::pack_any(&settled, "kiapi.board.types.Via");
        },
        |command, _| copper_check_reads(command),
    );
    let result = handle_add_via(
        &json!({ "board": board, "net_name": "GND", "x": 1.0, "y": 2.0 }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();
    let body = body(&result);
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("created-1") && reason.contains("unexpected via position"),
        "{body}"
    );
    let held = store.lock().unwrap();
    assert_eq!((held.creates, held.deletes), (1, 0));
}

#[tokio::test]
async fn an_added_via_read_back_without_a_net_field_is_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let server = spawn_kicad_holding_items(
        &board,
        vec!["", "GND"],
        Arc::new(Mutex::new(ItemStore::default())),
        |item| {
            let mut settled = via_of(item);
            settled.net = None;
            *item = copperpour_ipc::builders::pack_any(&settled, "kiapi.board.types.Via");
        },
        |command, _| copper_check_reads(command),
    );
    let result = handle_add_via(
        &json!({ "board": board, "net_name": "", "x": 1.0, "y": 2.0 }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();
    let body = body(&result);
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(reason.contains("has no via net"), "{body}");
}

#[tokio::test]
async fn add_via_refuses_and_removes_a_via_kicad_put_on_another_net() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore::default()));
    let server = spawn_kicad_holding_items(
        &board,
        vec!["", "GND", "LED_D1"],
        store.clone(),
        led_trace_right_of_ten,
        |command, _| copper_check_reads(command),
    );

    let result = handle_add_via(
        &json!({ "board": board.to_string_lossy(), "net_name": "GND", "x": 132.8, "y": 41.0 }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(
        result.is_error,
        "a via stored on LED_D1 must not report GND"
    );
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("plan_blocked")
    );
    assert!(body(&result).to_string().contains("LED_D1"));
    let held = store.lock().unwrap();
    assert!(held.items.is_empty(), "the mis-netted via must be removed");
    assert_eq!((held.creates, held.deletes), (1, 1));
}

#[tokio::test]
async fn query_vias_reads_every_via_and_filters_by_net() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![via("v-1", "GND", 1.0, 2.0), via("v-2", "VBUS", 3.0, 4.0)],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(&board, vec![], store, |_| {}, |_, _| None);
    let ctx = ctx_talking_to(server.address().to_string());

    let all = handle_query_vias(&json!({ "board": board.to_string_lossy() }), &ctx)
        .await
        .unwrap();
    assert_eq!(body(&all)["count"], json!(2));

    let gnd = handle_query_vias(
        &json!({ "board": board.to_string_lossy(), "net_name": "GND" }),
        &ctx,
    )
    .await
    .unwrap();
    let gnd = body(&gnd);
    assert_eq!(gnd["count"], json!(1));
    assert_eq!(gnd["vias"][0]["uuid"], json!("v-1"));
    assert_eq!(gnd["vias"][0]["drill"], json!(0.3));
    assert_eq!(gnd["vias"][0]["pad_size"], json!(0.6));
    assert_eq!(gnd["vias"][0]["via_type"], json!("through"));
    assert_eq!(gnd["sources"]["vias"], "ipc", "{gnd}");
    assert_eq!(gnd["source_evidence"]["board_state"], "ipc", "{gnd}");
}

#[tokio::test]
async fn delete_via_refuses_uuids_that_are_not_vias_before_deleting() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let mut track =
        copperpour_ipc::builders::build_track("GND", 1, "F.Cu", 0.2, 0.0, 0.0, 1.0, 0.0);
    track.id = Some(kiapi::common::types::Kiid {
        value: "track-1".to_string(),
    });
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![copperpour_ipc::builders::pack_any(
            &track,
            "kiapi.board.types.Track",
        )],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);

    for uuid in ["track-1", "missing-1"] {
        let result = handle_delete_via(
            &json!({ "board": board.to_string_lossy(), "uuid": uuid }),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{uuid} unexpectedly succeeded");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("stale_target")
        );
    }
    let held = store.lock().unwrap();
    assert_eq!(held.deletes, 0);
    assert_eq!(held.items.len(), 1);
}

#[tokio::test]
async fn delete_via_reports_the_preimage_after_proving_the_via_gone() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![via("v-1", "GND", 1.0, 2.0)],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);

    let result = handle_delete_via(
        &json!({ "board": board.to_string_lossy(), "uuid": "v-1" }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = body(&result);
    assert_eq!(body["deleted_type"], json!("via"));
    assert_eq!(body["preimage"]["net"], json!("GND"));
    assert_eq!(body["postcondition"], json!("absent_from_via_readback"));
    assert!(store.lock().unwrap().items.is_empty());
}

#[tokio::test]
async fn wrong_type_via_inventory_refuses_before_delete() {
    use kiapi::common::{commands, types::ItemRequestStatus};
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let original = std::fs::read(&board).unwrap();
    let target = via("target-via", "GND", 1.0, 2.0);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![target],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |_| {},
        |command, held| {
            command.type_url.ends_with("GetItems").then(|| {
                copperpour_ipc::builders::pack_any(
                    &commands::GetItemsResponse {
                        status: ItemRequestStatus::IrsOk as i32,
                        items: held.items.clone(),
                        ..Default::default()
                    },
                    "kiapi.common.commands.UnrelatedResponse",
                )
            })
        },
    );
    let result = handle_delete_via(
        &json!({"board": board, "uuid": "target-via"}),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();
    let body = body(&result);
    assert_eq!(body["recovery"]["cause"], "preflight_refusal", "{body}");
    assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
    assert_eq!(store.lock().unwrap().deletes, 0);
    assert_eq!(std::fs::read(&board).unwrap(), original);
}

#[tokio::test]
async fn wrong_type_via_inventory_does_not_prove_deletion() {
    use kiapi::common::{commands, types::ItemRequestStatus};
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![via("target-via", "GND", 1.0, 2.0)],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |_| {},
        |command, held| {
            (command.type_url.ends_with("GetItems") && held.deletes > 0).then(|| {
                copperpour_ipc::builders::pack_any(
                    &commands::GetItemsResponse {
                        status: ItemRequestStatus::IrsOk as i32,
                        ..Default::default()
                    },
                    "kiapi.common.commands.UnrelatedResponse",
                )
            })
        },
    );
    let result = handle_delete_via(
        &json!({"board": board, "uuid": "target-via"}),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();
    let body = body(&result);
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("target-via") && reason.contains("target.kicad_pcb"),
        "{body}"
    );
    assert_eq!(store.lock().unwrap().deletes, 1);
}

#[tokio::test]
async fn move_via_moves_a_via_and_reads_back_its_position() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![via("v-1", "GND", 1.0, 2.0)],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        led_trace_right_of_ten,
        |command, _| copper_check_reads(command),
    );

    let result = handle_move_via(
        &json!({ "board": board.to_string_lossy(), "uuid": "v-1", "x": 5.0, "y": 6.0 }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(!result.is_error, "{:?}", result.content);
    let body = body(&result);
    assert_eq!(body["to"], json!({ "x": 5.0, "y": 6.0 }));
    assert_eq!(body["net"], json!("GND"));
    let held = via_of(&store.lock().unwrap().items[0]);
    assert_eq!(
        held.position,
        Some(copperpour_ipc::builders::vec2(5.0, 6.0))
    );
}

#[tokio::test]
async fn moved_via_at_destination_without_net_is_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![via("v-1", "GND", 1.0, 2.0)],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |item| {
            let mut settled = via_of(item);
            settled.net = None;
            *item = copperpour_ipc::builders::pack_any(&settled, "kiapi.board.types.Via");
        },
        |command, _| copper_check_reads(command),
    );
    let result = handle_move_via(
        &json!({ "board": board, "uuid": "v-1", "x": 5.0, "y": 6.0 }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();
    let body = body(&result);
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.contains("v-1") && reason.contains("no via net"),
        "{body}"
    );
    assert_eq!(store.lock().unwrap().updates, 1);
}

#[tokio::test]
async fn move_via_moves_back_a_via_kicad_put_on_another_net() {
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![via("v-1", "GND", 1.0, 2.0)],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        led_trace_right_of_ten,
        |command, _| copper_check_reads(command),
    );

    let result = handle_move_via(
        &json!({ "board": board.to_string_lossy(), "uuid": "v-1", "x": 132.8, "y": 41.0 }),
        &ctx_talking_to(server.address().to_string()),
    )
    .await
    .unwrap();

    assert!(result.is_error);
    assert_eq!(
        crate::mcp::error::extract_error_kind(&result).as_deref(),
        Some("plan_blocked")
    );
    let held = store.lock().unwrap();
    assert_eq!(held.updates, 2, "the move and the move back");
    let via = via_of(&held.items[0]);
    assert_eq!(via.position, Some(copperpour_ipc::builders::vec2(1.0, 2.0)));
    assert_eq!(via.net.unwrap().name, "GND");
}

/// KiCad 11 lists a generated via like any other; only the board text says
/// that a stitching area holds it (#1897).
#[tokio::test]
async fn a_via_a_stitching_area_generated_is_neither_moved_nor_deleted() {
    use crate::tools::pcb_board::board_mock::kicad_version;
    use crate::tools::pcb_routing_items::tests::{STITCHING_AREA, stitching_area};
    let dir = tempfile::tempdir().unwrap();
    let board = board_file(&dir);
    let store = Arc::new(Mutex::new(ItemStore {
        items: vec![via("v-1", "GND", 1.0, 2.0)],
        ..Default::default()
    }));
    let server = spawn_kicad_holding_items(
        &board,
        vec![],
        store.clone(),
        |_| {},
        |command, _| {
            if command.type_url.ends_with("SaveDocumentToString") {
                return Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::SavedDocumentResponse {
                        document: None,
                        contents: format!("(kicad_pcb\n{})", stitching_area(&["v-1"])),
                    },
                    "kiapi.common.commands.SavedDocumentResponse",
                ));
            }
            kicad_version(command, 11).or_else(|| copper_check_reads(command))
        },
    );
    let ctx = ctx_talking_to(server.address().to_string());
    let args = json!({ "board": board, "uuid": "v-1", "x": 5.0, "y": 5.0 });
    for result in [
        handle_delete_via(&args, &ctx).await.unwrap(),
        handle_move_via(&args, &ctx).await.unwrap(),
    ] {
        assert!(result.is_error);
        let body = body(&result);
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(body.to_string().contains(STITCHING_AREA), "{body}");
    }
    let held = store.lock().unwrap();
    assert_eq!((held.deletes, held.items.len()), (0, 1));
    assert_eq!(via_of(&held.items[0]).position.unwrap().x_nm, 1_000_000);
}
