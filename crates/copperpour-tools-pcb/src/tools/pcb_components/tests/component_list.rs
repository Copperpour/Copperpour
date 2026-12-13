use super::fallback::EMPTY_BOARD;
use super::*;
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use copperpour_ipc::gen::kiapi;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

// ─── get_component_list: sheets and references ──────────────────────────

/// KiCad 10.0.8's `GetItems` answer for the footprints of
/// `repeat_layout_kicad10.kicad_pcb` (`repeat_layout_kicad10.README.md`):
/// three channel sheets, each with a stage sheet below it, R13 on the root
/// sheet and R14 with no symbol.
const FOOTPRINTS: &[u8] =
    include_bytes!("../../../../../copperpour-core/tests/fixtures/repeat_layout_kicad10.footprints.ipc.bin");

/// A Copperpour served against a KiCad that holds a board with the captured
/// footprints and `extra`, counting the footprint reads it answers.
struct Served {
    _dir: tempfile::TempDir,
    board: PathBuf,
    asked: Arc<AtomicUsize>,
    kicad: crate::test_support::MockIpcServer,
    handler: crate::mcp::handler::McpHandler,
}

impl Served {
    async fn new() -> Self {
        Self::with(Vec::new()).await
    }

    async fn with(extra: Vec<prost_types::Any>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("b.kicad_pcb");
        std::fs::write(&board, EMPTY_BOARD).unwrap();
        let mut items = kiapi::common::commands::GetItemsResponse::decode(FOOTPRINTS)
            .unwrap()
            .items;
        items.extend(extra);
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        let kicad = spawn_kicad_holding_board(&board, move |command| {
            command.type_url.ends_with("GetItems").then(|| {
                counter.fetch_add(1, Ordering::SeqCst);
                copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items: items.clone(),
                    },
                    "kiapi.common.commands.GetItemsResponse",
                )
            })
        });
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: kicad.address().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Self {
            _dir: dir,
            board,
            asked,
            kicad,
            handler,
        }
    }

    /// `get_component_list` on this board with `arguments`: whether it
    /// failed, and its body.
    async fn call(&self, mut arguments: serde_json::Value) -> (bool, serde_json::Value) {
        arguments["board"] = json!(self.board);
        let response = self
            .handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": "get_component_list", "arguments": arguments }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body = serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        (response["isError"] == true, body)
    }

    async fn listed(&self, arguments: serde_json::Value) -> serde_json::Value {
        let (is_error, body) = self.call(arguments).await;
        assert!(!is_error, "{body}");
        body
    }

    fn reads(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

fn references_of(body: &serde_json::Value) -> Vec<&str> {
    body["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["reference"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn each_row_names_the_sheet_its_symbol_is_on() {
    let body = Served::new().await.listed(json!({})).await;
    let sheets: Vec<_> = body["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| (row["reference"].clone(), row["sheet_name"].clone()))
        .collect();
    assert_eq!(
        sheets,
        [
            ("R2", json!("/Channel 1/")),
            ("R6", json!("/Channel 2/")),
            ("R10", json!("/Channel 3/")),
            ("R12", json!("/Channel 3/Stage/")),
            ("R9", json!("/Channel 3/")),
            ("R5", json!("/Channel 2/")),
            ("R14", json!(null)),
            ("R1", json!("/Channel 1/")),
            ("R13", json!("/")),
            ("R4", json!("/Channel 1/Stage/")),
            ("R8", json!("/Channel 2/Stage/")),
            ("R3", json!("/Channel 1/")),
            ("R7", json!("/Channel 2/")),
            ("R11", json!("/Channel 3/")),
        ]
        .map(|(reference, sheet_name)| (json!(reference), sheet_name))
    );
    assert_eq!(body["count"], json!(14), "{body}");
}

/// Given without its closing `/`, a sheet lists the sheets below it too.
#[tokio::test]
async fn a_sheet_lists_its_footprints_and_those_below_it() {
    let body = Served::new()
        .await
        .listed(json!({ "sheet_name": "/Channel 1" }))
        .await;
    assert_eq!(references_of(&body), ["R2", "R1", "R4", "R3"], "{body}");
    assert_eq!(body["count"], json!(4), "{body}");
}

/// A sheet is matched by whole names: `/Channel 1` does not list a sheet
/// whose name it begins. The fixture has no such sheet, so R20 on
/// `/Channel 10/` is added inline.
#[tokio::test]
async fn a_sheet_does_not_list_a_sheet_whose_name_it_begins() {
    let r20 = kiapi::board::types::FootprintInstance {
        reference_field: Some(kiapi::board::types::Field {
            name: "Reference".to_string(),
            text: Some(kiapi::board::types::BoardText {
                text: Some(kiapi::common::types::Text {
                    text: "R20".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
        symbol_sheet_name: "/Channel 10/".to_string(),
        ..Default::default()
    };
    let served = Served::with(vec![copperpour_ipc::builders::pack_any(
        &r20,
        "kiapi.board.types.FootprintInstance",
    )])
    .await;
    let body = served.listed(json!({ "sheet_name": "/Channel 1" })).await;
    assert_eq!(references_of(&body), ["R2", "R1", "R4", "R3"], "{body}");
    let body = served.listed(json!({ "sheet_name": "/Channel 10" })).await;
    assert_eq!(references_of(&body), ["R20"], "{body}");
}

#[tokio::test]
async fn references_narrow_the_list_and_with_a_sheet_both_apply() {
    let served = Served::new().await;
    let body = served.listed(json!({ "references": ["R4", "R13"] })).await;
    assert_eq!(references_of(&body), ["R13", "R4"], "{body}");

    let body = served
        .listed(json!({ "references": ["R4", "R13"], "sheet_name": "/Channel 1/" }))
        .await;
    assert_eq!(references_of(&body), ["R4"], "{body}");
}

/// Served with issue reporting on, an isolated report store, capture active
/// and automatic sending off, each refusal gives its kind, field and reason,
/// adds no pending report and sends nothing. Only a reference or a sheet
/// needs the board's footprints.
#[tokio::test]
async fn refusals_name_their_field_and_add_no_report() {
    let served = Served::new().await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&served.handler);

    for (arguments, field, reason, reads) in [
        (
            json!({ "references": ["R1", "R99"] }),
            "references",
            "not on this board: R99",
            1,
        ),
        (
            json!({ "references": [] }),
            "references",
            "[] has less than 1 item",
            0,
        ),
        (
            json!({ "references": ["R1", "R1"] }),
            "references",
            "[\"R1\",\"R1\"] has non-unique elements",
            0,
        ),
        (
            json!({ "references": [""] }),
            "references[0]",
            "\"\" is shorter than 1 character",
            0,
        ),
        (
            json!({ "sheet_name": "/Channel 9/" }),
            "sheet_name",
            "no footprint on this board is on /Channel 9/ or a sheet below it",
            1,
        ),
        (
            json!({ "sheet_name": "" }),
            "sheet_name",
            "\"\" is shorter than 1 character",
            0,
        ),
    ] {
        let before = served.reads();
        let (is_error, body) = served.call(arguments).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(body["error"]["reason"], reason, "{body}");
        assert_eq!(served.reads() - before, reads, "{body}");
        #[cfg(feature = "issue-reporting")]
        assert!(reporter.list_pending().is_empty(), "{body}");
    }
    #[cfg(feature = "issue-reporting")]
    assert_eq!(sent.load(Ordering::SeqCst), 0);
    assert_eq!(std::fs::read_to_string(&served.board).unwrap(), EMPTY_BOARD);
}

/// Called directly, past the schema, a malformed option is refused, not
/// taken as left out, before the board is read.
#[tokio::test]
async fn a_malformed_option_is_refused_not_ignored() {
    let served = Served::new().await;
    let ctx = ctx_talking_to(served.kicad.address().to_string());
    for (option, value, reason) in [
        ("references", json!("R1"), "expected an array of strings"),
        ("references", json!([1]), "every entry must be a string"),
        (
            "references",
            json!([""]),
            "every entry must be a non-empty string",
        ),
        ("sheet_name", json!(5), "must be a string"),
        ("sheet_name", json!(""), "must not be empty"),
    ] {
        let mut arguments = json!({ "board": served.board });
        arguments[option] = value;
        let res = handle_get_component_list(&arguments, &ctx).await.unwrap();
        assert!(res.is_error, "{option}");
        let body: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], option, "{body}");
        assert_eq!(body["error"]["reason"], reason, "{body}");
    }
    assert_eq!(served.reads(), 0);
}
