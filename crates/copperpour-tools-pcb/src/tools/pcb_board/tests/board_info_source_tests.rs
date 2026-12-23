//! `get_board_info` used to read only the file — the last save — while every
//! writer in this toolset acts on the board KiCad holds. On a board with
//! unsaved edits the two disagreed completely, most visibly as layer_count 0
//! and net_count 0 for a board KiCad was showing fully populated.
use super::*;
use crate::tools::pcb_board::board_mock::{
    ctx_talking_to, spawn_kicad_holding_board, spawn_kicad_holding_board_with_reply_override,
};
use copperpour_ipc::proto::kiapi::{self, common::ApiStatusCode};

/// A board saved before anything was placed on it: the empty stub the
/// file-only reader kept reporting.
const EMPTY_STUB: &str = "(kicad_pcb\n\t(version 20260206)\n\t(paper \"A3\")\n)\n";

/// A KiCad holding `board` open with `layers` enabled, `copper` of them
/// copper, and `nets` real nets — none of it saved to the file.
///
/// The net list carries KiCad's unconnected pseudo-net (code 0, empty
/// name) ahead of the real ones, because `GetNets` returns it and the
/// count must not.
fn spawn_kicad_holding(
    board: &std::path::Path,
    layers: usize,
    copper: u32,
    nets: usize,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_answering_page(board, layers, copper, nets, || {
        page_reply(ApiStatusCode::AsUnhandled, None)
    })
}

/// As [`spawn_kicad_holding`], answering `GetPageSettings` with `page`.
fn spawn_kicad_answering_page(
    board: &std::path::Path,
    layers: usize,
    copper: u32,
    nets: usize,
    page: impl Fn() -> kiapi::common::ApiResponse + Send + 'static,
) -> crate::test_support::MockIpcServer {
    spawn_kicad_holding_board_with_reply_override(
        board,
        Vec::new(),
        move |command| command.type_url.ends_with("GetPageSettings").then(&page),
        move |command| board_info_payload(command, layers, copper, nets),
    )
}

fn page_reply(status: ApiStatusCode, settings: Option<&[u8]>) -> kiapi::common::ApiResponse {
    kiapi::common::ApiResponse {
        status: Some(kiapi::common::ApiResponseStatus {
            status: status as i32,
            error_message: "KiCad's own reason".to_string(),
        }),
        header: None,
        message: settings.map(|value| prost_types::Any {
            type_url: "type.googleapis.com/kiapi.common.types.PageSettings".to_string(),
            value: value.to_vec(),
        }),
    }
}

fn board_info_payload(
    command: &prost_types::Any,
    layers: usize,
    copper: u32,
    nets: usize,
) -> Option<prost_types::Any> {
    if command.type_url.ends_with("GetTitleBlockInfo") {
        Some(copperpour_ipc::builders::pack_any(
            &kiapi::common::types::TitleBlockInfo {
                title: "Live title".to_string(),
                revision: "B".to_string(),
                ..Default::default()
            },
            "kiapi.common.types.TitleBlockInfo",
        ))
    } else if command.type_url.ends_with("GetBoardEnabledLayers") {
        Some(copperpour_ipc::builders::pack_any(
            &kiapi::board::commands::BoardEnabledLayersResponse {
                copper_layer_count: copper,
                layers: (0..layers as i32).collect(),
            },
            "kiapi.board.commands.BoardEnabledLayersResponse",
        ))
    } else if command.type_url.ends_with("GetNets") {
        Some(copperpour_ipc::builders::pack_any(
            &kiapi::board::commands::NetsResponse {
                nets: std::iter::once(kiapi::board::types::Net {
                    code: Some(kiapi::board::types::NetCode { value: 0 }),
                    name: String::new(),
                })
                .chain((1..=nets).map(|index| kiapi::board::types::Net {
                    code: Some(kiapi::board::types::NetCode {
                        value: index as i32,
                    }),
                    name: format!("N{index}"),
                }))
                .collect(),
            },
            "kiapi.board.commands.NetsResponse",
        ))
    } else {
        None
    }
}

const SAVED_BOARD: &[u8] = include_bytes!(
    "../../../../../copperpour-core/tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb"
);

async fn served_board_info(
    board: &Path,
    address: &str,
    source: Option<&str>,
) -> (bool, serde_json::Value) {
    let handler = crate::test_handler(crate::tools::ServerConfig {
        ipc_address: address.to_string(),
        eager_toolsets: true,
        ..ctx_talking_to(String::new()).config.clone()
    })
    .await
    .unwrap();
    let mut arguments = json!({"board": board});
    if let Some(source) = source {
        arguments["board_source"] = json!(source);
    }
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 468, "method": "tools/call",
            "params": {"name": "get_board_info", "arguments": arguments}
        }))
        .await
        .unwrap()
        .result
        .unwrap();
    let body = serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
    (response["isError"] == true, body)
}

#[tokio::test]
async fn served_board_info_surfaces_each_bound_query_failure() {
    for failed in [
        "GetTitleBlockInfo",
        "GetBoardEnabledLayers",
        "GetNets",
        "GetPageSettings",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, SAVED_BOARD).unwrap();
        let reached = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen = reached.clone();
        let server = spawn_kicad_holding_board(&board, move |command| {
            if command.type_url.ends_with(failed) {
                seen.store(true, std::sync::atomic::Ordering::Relaxed);
                None // AS_OK with no required response payload.
            } else {
                board_info_payload(command, 2, 2, 3)
            }
        });
        let (error, body) = served_board_info(&board, server.address(), None).await;
        assert!(
            reached.load(std::sync::atomic::Ordering::Relaxed),
            "{failed} was queried"
        );
        assert!(
            error,
            "{failed} was silently replaced by saved state: {body}"
        );
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
        let diagnostic = match failed {
            "GetBoardEnabledLayers" => "enabled-layer set",
            other => other,
        };
        assert!(
            body.to_string().contains(diagnostic),
            "failed query is named: {body}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), SAVED_BOARD);
    }
}

#[tokio::test]
async fn served_board_info_distinguishes_live_and_saved_domains() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD).unwrap();
    let server = spawn_kicad_holding(&board, 2, 2, 3);
    let (error, live) = served_board_info(&board, server.address(), None).await;
    assert!(!error, "{live}");
    assert_eq!(live["source"], "ipc");
    assert_eq!(live["title"], "Live title");
    assert_eq!(live["copper_layer_count"], 2);
    assert_eq!(live["net_count"], 3);
    assert_eq!(live["paper"], "A4");
    assert_eq!(live["sources"]["metadata"], "ipc");
    assert_eq!(live["sources"]["paper"], "saved_board");
    assert_eq!(
        live["source_evidence"]["excludes_unsaved_editor_state"],
        false
    );

    let (error, saved) = served_board_info(&board, server.address(), Some("saved")).await;
    assert!(!error, "{saved}");
    assert_eq!(saved["source"], "file");
    assert_eq!(saved["copper_layer_count"], 6); // KiCad-resaved fixture's declared stack.
    assert_eq!(saved["net_count"], 0);
    assert_eq!(saved["sources"]["metadata"], "saved_board");
    assert_eq!(saved["source_evidence"]["reason"], "explicitly_requested");
    assert_eq!(
        saved["source_evidence"]["excludes_unsaved_editor_state"],
        true
    );
    assert_eq!(std::fs::read(&board).unwrap(), SAVED_BOARD);
}

#[tokio::test]
async fn served_board_info_rejects_invalid_selector_and_unavailable_live() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD).unwrap();
    let (error, invalid) = served_board_info(&board, "", Some("stale")).await;
    assert!(error, "{invalid}");
    assert_eq!(invalid["error"]["kind"], "invalid_argument");
    let (error, live) = served_board_info(&board, "", Some("live")).await;
    assert!(error, "{live}");
    assert_eq!(live["error"]["kind"], "editor_unavailable");
}

#[tokio::test]
async fn served_board_info_reads_saved_when_exact_board_is_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD).unwrap();
    let server = super::board_mock::spawn_kicad_holding_boards(&[], |_| panic!("no board queries"));
    let (error, saved) = served_board_info(&board, server.address(), None).await;
    assert!(!error, "{saved}");
    assert_eq!(saved["source"], "file");
    assert_eq!(saved["copper_layer_count"], 6);
    assert_eq!(
        saved["source_evidence"]["reason"],
        "board_not_open_in_kicad"
    );
    let (error, refused) = served_board_info(&board, server.address(), Some("live")).await;
    assert!(error, "{refused}");
}

async fn board_info(
    board: &std::path::Path,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> serde_json::Value {
    let result = handle_get_board_info(&json!({ "board": board.to_str().unwrap() }), ctx)
        .await
        .expect("handler should succeed");
    assert!(!result.is_error, "{:?}", result.content);
    match &result.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
        other => panic!("expected text content, got {other:?}"),
    }
}

#[tokio::test]
async fn a_live_board_is_reported_instead_of_the_last_save() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, EMPTY_STUB).unwrap();
    // Six copper layers among 27 enabled. Ids 3..26 are all `*.Cu`, so a
    // tally of layer names would say 24 — the response field says 6.
    let server = spawn_kicad_holding(&board, 27, 6, 99);

    let info = board_info(&board, &ctx_talking_to(server.address().to_string())).await;

    assert_eq!(info["source"], json!("ipc"));
    assert_eq!(info["layer_count"], json!(27));
    assert_eq!(info["copper_layer_count"], json!(6));
    // 99 real nets, not 100: GetNets also returned the pseudo-net.
    assert_eq!(info["net_count"], json!(99));
    assert_eq!(info["title"], json!("Live title"));
    assert_eq!(info["revision"], json!("B"));
    // KiCad 10's API has no page settings, so the page stays a file reading.
    assert_eq!(info["paper"], json!("A3"));
}

#[tokio::test]
async fn an_offline_session_still_reads_the_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, EMPTY_STUB).unwrap();

    let info = board_info(&board, &ctx_talking_to(String::new())).await;

    assert_eq!(info["source"], json!("file"));
    assert_eq!(info["source_evidence"]["reason"], "kicad_ipc_unreachable");
    assert_eq!(info["net_count"], json!(0));
    assert_eq!(info["paper"], json!("A3"));
}

/// The pseudo-net is the only net a freshly-created board has, and both
/// paths have to call that zero. The file path is covered by
/// `a_board_with_only_the_unconnected_pseudo_net_counts_zero`; this is the
/// live half, which used to report 1.
#[tokio::test]
async fn a_live_board_with_only_the_pseudo_net_counts_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, EMPTY_STUB).unwrap();
    let server = spawn_kicad_holding(&board, 2, 2, 0);

    let info = board_info(&board, &ctx_talking_to(server.address().to_string())).await;

    assert_eq!(info["source"], json!("ipc"));
    assert_eq!(info["net_count"], json!(0));
}

/// KiCad 10's API has no page settings, so paper comes from the file even on
/// the live path — and when the file cannot be read there is no honest
/// answer. Reporting A4 would invent a page size the board never stated.
#[tokio::test]
async fn an_unreadable_file_reports_no_paper_rather_than_a4() {
    let dir = tempfile::tempdir().expect("tempdir");
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, EMPTY_STUB).unwrap();
    let server = spawn_kicad_holding(&board, 2, 2, 3);
    std::fs::remove_file(&board).unwrap();

    let info = board_info(&board, &ctx_talking_to(server.address().to_string())).await;

    assert_eq!(info["source"], json!("ipc"));
    assert_eq!(info["paper"], serde_json::Value::Null);
    assert_eq!(info["portrait"], serde_json::Value::Null);
    assert_eq!(info["sources"]["paper"], "unavailable");
    assert_eq!(info["sources"]["metadata"], "ipc");
    // The live half of the answer is unaffected by the missing file.
    assert_eq!(info["net_count"], json!(3));
}

/// #76: on KiCad 11 an unsaved change in Page Settings is reported, not the
/// page in the file. The replies are KiCad 11.0.0-rc1's
/// (`page_settings_kicad11_ipc.README.md`).
#[tokio::test]
async fn kicad_11s_unsaved_page_is_reported_instead_of_the_files() {
    const A3_PORTRAIT: &[u8] = include_bytes!(
        "../../../../../copperpour-core/tests/fixtures/page_settings_a3_portrait_kicad11_ipc.bin"
    );
    const US_LETTER: &[u8] = include_bytes!(
        "../../../../../copperpour-core/tests/fixtures/page_settings_us_letter_kicad11_ipc.bin"
    );
    const USER_TALL: &[u8] = include_bytes!(
        "../../../../../copperpour-core/tests/fixtures/page_settings_user_tall_kicad11_ipc.bin"
    );
    for (reply, paper, size, portrait) in [
        (A3_PORTRAIT, "A3", json!(null), true),
        (US_LETTER, "USLetter", json!(null), false),
        (
            USER_TALL,
            "User",
            json!({"width": 279.4, "height": 431.8}),
            true,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, SAVED_BOARD).unwrap(); // A4, landscape.
        let server = spawn_kicad_answering_page(&board, 2, 2, 3, move || {
            page_reply(ApiStatusCode::AsOk, Some(reply))
        });

        let (error, live) = served_board_info(&board, server.address(), None).await;

        assert!(!error, "{live}");
        assert_eq!(live["paper"], paper, "{live}");
        assert_eq!(live["paper_size_mm"], size, "{live}");
        assert_eq!(live["portrait"], portrait, "{live}");
        assert_eq!(live["sources"]["paper"], "ipc", "{live}");
    }
}

/// KiCad 10 does not know the command. Only that answer lets the saved page
/// stand in; any other failure is reported (#468).
#[tokio::test]
async fn only_an_unsupported_page_command_falls_back_to_the_saved_page() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::write(&board, SAVED_BOARD).unwrap();
    for status in [ApiStatusCode::AsUnhandled, ApiStatusCode::AsUnimplemented] {
        let server = spawn_kicad_answering_page(&board, 2, 2, 3, move || page_reply(status, None));
        let (error, live) = served_board_info(&board, server.address(), None).await;
        assert!(!error, "{status:?}: {live}");
        assert_eq!(live["source"], "ipc", "{status:?}: {live}");
        assert_eq!(live["paper"], "A4", "{status:?}: {live}");
        assert_eq!(
            live["sources"]["paper"], "saved_board",
            "{status:?}: {live}"
        );
    }

    let server = spawn_kicad_answering_page(&board, 2, 2, 3, || {
        page_reply(ApiStatusCode::AsBadRequest, None)
    });
    let (error, refused) = served_board_info(&board, server.address(), None).await;
    assert!(error, "{refused}");
    assert_eq!(refused["error"]["kind"], "editor_unavailable", "{refused}");
    assert!(
        refused.to_string().contains("KiCad's own reason"),
        "{refused}"
    );
}
