use super::*;
use crate::tools::BoardAccess;

use copperpour_tool_api::test_support::test_ctx;

use copperpour_tool_api::test_support::result_json as body;

#[tokio::test]
async fn set_active_layer_is_typed_unsupported_and_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("safe.kicad_pcb");
    let original = b"(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(setup\n\t\t(pad_to_mask_clearance 0)\n\t)\n)\n";
    std::fs::write(&board, original).unwrap();

    let result = handle_set_active_layer(
        &json!({"board": board.to_str().unwrap(), "layer": "B.Cu"}),
        &test_ctx(),
    )
    .await
    .unwrap();

    assert!(result.is_error);
    let body = body(&result);
    assert_eq!(body["error"]["kind"], "unsupported_capability");
    assert_eq!(body["error"]["capability"], "set_active_layer");
    assert!(body["message"].as_str().unwrap().contains("not changed"));
    assert_eq!(std::fs::read(&board).unwrap(), original);
}

#[test]
fn set_active_layer_catalogue_discloses_refusal_and_no_file_write_contract() {
    let tool = tools::<crate::tools::Standalone>()
        .into_iter()
        .find(|tool| tool.name == "set_active_layer")
        .expect("registered tool");

    assert_eq!(tool.board_access, BoardAccess::Unsupported);
    assert!(tool.description.contains("unsupported_capability"));
    assert!(tool.description.contains("never writes"));
    assert!(!tool.description.contains("recorded in the board file"));
}
