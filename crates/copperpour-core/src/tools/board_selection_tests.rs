//! `mutate_editor_selection` and `get_editor_selection` on a board whose selection
//! holds a reference point (#1914).
//!
//! Driven through served `tools/call` against a mock KiCad that answers with the
//! points KiCad 10.0.8 sent for the fixture board.

use crate::mcp::handler::McpHandler;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::test_support::MockIpcServer;
use crate::tools::ServerConfig;
use copperpour_ipc::builders;
use copperpour_ipc::proto::kiapi::common::commands::{
    AddToSelection, GetItemsResponse, GetOpenDocumentsResponse, SelectionResponse,
};
use copperpour_ipc::proto::kiapi::common::types::{
    DocumentSpecifier, DocumentType, ProjectSpecifier, document_specifier::Identifier,
};
use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};
use prost::Message;
use serde_json::{Value, json};

const BOARD: &str =
    include_str!("../../tests/fixtures/pcb_item_query_kicad10/pcb_item_query_kicad10.kicad_pcb");
const PROJECT: &str =
    include_str!("../../../copperpour-sexp/tests/fixtures/placement/placement_fixture.kicad_pro");
const POINTS: &[u8] = include_bytes!("../../tests/fixtures/pcb_item_query_kicad10/points.ipc.bin");
/// The fixture's two points, as its README names them.
const POINT_KIIDS: [&str; 2] = [
    "068fb9e8-ff9d-488c-ba79-fe23ff7d4c8f",
    "910ad21f-1851-459d-9d19-28d0d01e0ff7",
];

async fn call(handler: &McpHandler, tool: &str, arguments: Value) -> Value {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    let result: CallToolResult =
        serde_json::from_value(response.result.expect("tool errors are MCP results")).unwrap();
    let ToolContent::Text { text } = &result.content[0] else {
        panic!("expected a text result");
    };
    assert!(!result.is_error, "{tool}: {text}");
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn reference_points_are_selected_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("points.kicad_pcb");
    std::fs::write(&board, BOARD).unwrap();
    std::fs::write(board.with_extension("kicad_pro"), PROJECT).unwrap();
    let project_path = dir.path().to_string_lossy().into_owned();

    let document = DocumentSpecifier {
        r#type: DocumentType::DoctypePcb as i32,
        project: Some(ProjectSpecifier {
            name: "points".to_string(),
            path: project_path.clone(),
        }),
        identifier: Some(Identifier::BoardFilename("points.kicad_pcb".to_string())),
    };
    let points = GetItemsResponse::decode(POINTS).unwrap().items;
    let selected = std::sync::Mutex::new(Vec::new());
    let kicad = MockIpcServer::spawn("board-selection", move |request| {
        let command = request.message.expect("command");
        let message = if command.type_url.ends_with("GetOpenDocuments") {
            builders::pack_any(
                &GetOpenDocumentsResponse {
                    documents: vec![document.clone()],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )
        } else {
            let mut selected = selected.lock().unwrap();
            if command.type_url.ends_with("AddToSelection") {
                let add = AddToSelection::decode(command.value.as_slice()).unwrap();
                let ids: Vec<_> = add.items.iter().map(|id| id.value.as_str()).collect();
                assert_eq!(ids, POINT_KIIDS);
                *selected = points.clone();
            } else {
                assert!(
                    command.type_url.ends_with("GetSelection"),
                    "unexpected request {}",
                    command.type_url
                );
            }
            builders::pack_any(
                &SelectionResponse {
                    items: selected.clone(),
                },
                "kiapi.common.commands.SelectionResponse",
            )
        };
        ApiResponse {
            status: Some(ApiResponseStatus {
                status: ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: Some(message),
        }
    });
    let handler = McpHandler::new(ServerConfig {
        ipc_address: kicad.address().to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds");
    let expected = json!(POINT_KIIDS.map(|kiid| json!({
        "kiid": kiid,
        "object_type": "pcb_reference_point",
        "protocol_type": "kiapi.board.types.ReferencePoint"
    })));

    let mutation = call(
        &handler,
        "mutate_editor_selection",
        json!({
            "operation": "add",
            "editor": "pcb",
            "project_name": "points",
            "project_path": project_path,
            "document_path": board,
            "object_kiids": POINT_KIIDS
        }),
    )
    .await;
    assert_eq!(
        mutation["mutation"]["after"]["selected_objects"], expected,
        "{mutation:#}"
    );

    let selection = call(
        &handler,
        "get_editor_selection",
        json!({
            "editor": "pcb",
            "project_name": "points",
            "project_path": project_path,
            "document_path": board
        }),
    )
    .await;
    assert_eq!(selection["selected_objects"], expected, "{selection:#}");
}
