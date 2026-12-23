//! One board read is one board lookup (#676).
//!
//! `with_bound_board_ipc_classified` resolves the requested board before it runs
//! its closure and hands the document over. A closure that calls
//! `find_open_board` itself instead would pay a second `GetOpenDocuments`,
//! each on its own socket, for a document it had already been given. The
//! count alone does not show which document the closure then addresses, so
//! the mock also records the document each board command names.
use super::*;
use crate::test_support::MockIpcServer;
use crate::tools::pcb_board::board_mock::ctx_talking_to;
use copperpour_ipc::proto::kiapi;
use kiapi::common::types::DocumentSpecifier;
use prost::Message;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Each board command the mock served, with the document it named.
type NamedDocuments = Arc<Mutex<Vec<(&'static str, Option<DocumentSpecifier>)>>>;

/// A KiCad holding `board`, counting how many times it is asked which
/// documents are open and recording the document every board command
/// names.
fn spawn_kicad_counting_lookups(
    board: &Path,
    lookups: Arc<AtomicUsize>,
    named: NamedDocuments,
) -> MockIpcServer {
    let document = super::board_mock::board_document(&board.to_string_lossy());
    MockIpcServer::spawn("counting-lookups", move |request| {
        let command = request.message.expect("a command");
        let bytes = command.value.as_slice();
        let name = |command: &'static str, document: Option<DocumentSpecifier>| {
            named.lock().unwrap().push((command, document));
        };
        let body = if command.type_url.ends_with("GetOpenDocuments") {
            lookups.fetch_add(1, Ordering::Relaxed);
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![document.clone()],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            ))
        } else if command.type_url.ends_with("GetTitleBlockInfo") {
            let request = kiapi::common::commands::GetTitleBlockInfo::decode(bytes).unwrap();
            name("GetTitleBlockInfo", request.document);
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::types::TitleBlockInfo {
                    title: "Counted".to_string(),
                    ..Default::default()
                },
                "kiapi.common.types.TitleBlockInfo",
            ))
        } else if command.type_url.ends_with("GetBoardEnabledLayers") {
            let request = kiapi::board::commands::GetBoardEnabledLayers::decode(bytes).unwrap();
            name("GetBoardEnabledLayers", request.board);
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse {
                    layers: vec![
                        kiapi::board::types::BoardLayer::BlFCu as i32,
                        kiapi::board::types::BoardLayer::BlBCu as i32,
                    ],
                    copper_layer_count: 2,
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            ))
        } else if command.type_url.ends_with("GetNets") {
            let request = kiapi::board::commands::GetNets::decode(bytes).unwrap();
            name("GetNets", request.board);
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::board::commands::NetsResponse {
                    nets: vec![kiapi::board::types::Net {
                        code: Some(kiapi::board::types::NetCode { value: 1 }),
                        name: "GND".to_string(),
                    }],
                },
                "kiapi.board.commands.NetsResponse",
            ))
        } else if command.type_url.ends_with("GetPageSettings") {
            let request = kiapi::common::commands::GetPageSettings::decode(bytes).unwrap();
            name("GetPageSettings", request.document);
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::types::PageSettings {
                    page_size: kiapi::common::types::PageSize::PsA4 as i32,
                    orientation: kiapi::common::types::PageOrientation::PoLandscape as i32,
                    ..Default::default()
                },
                "kiapi.common.types.PageSettings",
            ))
        } else {
            None
        };
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: body,
        }
    })
}

#[tokio::test]
async fn get_board_info_asks_which_board_once() {
    let directory = tempfile::tempdir().unwrap();
    let board = directory.path().join("counted.kicad_pcb");
    std::fs::write(
        &board,
        "(kicad_pcb (version 20241229) (generator \"pcbnew\"))",
    )
    .unwrap();
    let lookups = Arc::new(AtomicUsize::new(0));
    let named = NamedDocuments::default();
    let server = spawn_kicad_counting_lookups(&board, lookups.clone(), named.clone());
    let ctx = ctx_talking_to(server.address().to_string());

    let result = handle_get_board_info(
        &serde_json::json!({ "board": board.to_string_lossy() }),
        &ctx,
    )
    .await
    .expect("a board KiCad holds is answered over IPC");

    let body: serde_json::Value = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => {
            serde_json::from_str(text).unwrap()
        }
        other => panic!("expected text content, got {other:?}"),
    };
    assert_eq!(body["source"], "ipc", "{body}");
    assert_eq!(body["title"], "Counted", "{body}");
    assert_eq!(
        lookups.load(Ordering::Relaxed),
        1,
        "the document the binding step resolved is handed to the closure, \
         so nothing asks KiCad for it a second time"
    );
    // One lookup is only right if the closure then addresses the document
    // that lookup returned, not a blank or different one.
    let resolved = super::board_mock::board_document(&board.to_string_lossy());
    assert_eq!(
        *named.lock().unwrap(),
        [
            ("GetTitleBlockInfo", Some(resolved.clone())),
            ("GetBoardEnabledLayers", Some(resolved.clone())),
            ("GetNets", Some(resolved.clone())),
            ("GetPageSettings", Some(resolved)),
        ],
        "every board command names the document GetOpenDocuments returned"
    );
}
