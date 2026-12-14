use super::*;
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use copperpour_ipc::proto::kiapi;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn non_trace_and_missing_uuids_refuse_before_delete_items() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("target.kicad_pcb");
    let original = b"(kicad_pcb (version 20260206))";
    std::fs::write(&board, original).unwrap();
    let delete_count = Arc::new(Mutex::new(0usize));
    let delete_count_in_mock = delete_count.clone();
    let server = spawn_kicad_holding_board(&board, move |command| {
        if command.type_url.ends_with("GetItems") {
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    items: vec![],
                },
                "kiapi.common.commands.GetItemsResponse",
            ));
        }
        if command.type_url.ends_with("DeleteItems") {
            *delete_count_in_mock.lock().unwrap() += 1;
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::DeleteItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    deleted_items: vec![],
                },
                "kiapi.common.commands.DeleteItemsResponse",
            ));
        }
        None
    });

    let ctx = ctx_talking_to(server.address().to_string());
    for uuid in ["via-1", "zone-1", "graphic-1", "footprint-1", "missing-1"] {
        let result = handle_delete_trace(
            &json!({ "board": board.to_string_lossy(), "uuid": uuid }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error, "{uuid} unexpectedly succeeded");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("stale_target"),
            "wrong error for {uuid}"
        );
    }
    assert_eq!(*delete_count.lock().unwrap(), 0);
    assert_eq!(std::fs::read(&board).unwrap(), original);
}

async fn served_delete_trace(
    readback_status: kiapi::common::types::ItemRequestStatus,
    uuid: &str,
) -> (serde_json::Value, bool) {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("target.kicad_pcb");
    let original = include_bytes!(
        "../../../../../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"
    );
    std::fs::write(&board, original).unwrap();
    let deleted = Arc::new(Mutex::new(false));
    let deleted_in_mock = deleted.clone();
    let mut track =
        copperpour_ipc::builders::build_track("GND", 7, "F.Cu", 0.4, 1.0, 2.0, 3.0, 4.0);
    track.id = Some(kiapi::common::types::Kiid {
        value: "segment-1".to_string(),
    });
    let packed_track = copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track");
    let server = spawn_kicad_holding_board(&board, move |command| {
        if command.type_url.ends_with("GetItems") {
            let items = if *deleted_in_mock.lock().unwrap() {
                vec![]
            } else {
                vec![packed_track.clone()]
            };
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetItemsResponse {
                    header: None,
                    status: if *deleted_in_mock.lock().unwrap() {
                        readback_status as i32
                    } else {
                        kiapi::common::types::ItemRequestStatus::IrsOk as i32
                    },
                    items,
                },
                "kiapi.common.commands.GetItemsResponse",
            ));
        }
        if command.type_url.ends_with("DeleteItems") {
            *deleted_in_mock.lock().unwrap() = true;
            return Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::DeleteItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    deleted_items: vec![],
                },
                "kiapi.common.commands.DeleteItemsResponse",
            ));
        }
        None
    });

    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: server.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let result = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "delete_trace", "arguments": { "board": board, "uuid": uuid } },
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    assert_eq!(*deleted.lock().unwrap(), uuid == "segment-1");
    assert_eq!(std::fs::read(&board).unwrap(), original.as_slice());
    let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    (body, result["isError"].as_bool().unwrap())
}

#[tokio::test]
async fn success_reports_the_observed_trace_and_verified_postcondition() {
    let (body, is_error) =
        served_delete_trace(kiapi::common::types::ItemRequestStatus::IrsOk, "segment-1").await;
    assert!(!is_error, "{body}");
    assert_eq!(
        body,
        json!({
            "deleted_uuid": "segment-1",
            "deleted_type": "trace_segment",
            "preimage": {
                "uuid": "segment-1", "net": "GND", "layer": "F.Cu", "width": 0.4,
                "from": { "x": 1.0, "y": 2.0 }, "to": { "x": 3.0, "y": 4.0 }
            },
            "postcondition": "absent_from_trace_readback",
            "zone_refill": { "remedy": EXPECTED_ROUTING_REFILL_REMEDY }
        })
    );
}

#[tokio::test]
async fn absent_trace_refuses_without_refill_guidance() {
    let (body, is_error) =
        served_delete_trace(kiapi::common::types::ItemRequestStatus::IrsOk, "missing").await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "stale_target");
    assert!(body.get("zone_refill").is_none(), "{body}");
}

#[tokio::test]
async fn accepted_delete_with_failed_readback_is_uncertain() {
    let (body, is_error) = served_delete_trace(
        kiapi::common::types::ItemRequestStatus::IrsDocumentNotFound,
        "segment-1",
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
    assert!(body.get("zone_refill").is_none(), "{body}");
    assert_eq!(body["recovery"]["mutation_outcome"], "unknown");
    assert_eq!(body["recovery"]["retry_safe"], false);
    let text = body["error"]["reason"].as_str().unwrap();
    assert!(
        text.contains("segment-1") && text.contains("target.kicad_pcb"),
        "{text}"
    );
}
