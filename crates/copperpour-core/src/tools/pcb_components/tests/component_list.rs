use super::fallback::EMPTY_BOARD;
use super::*;
use crate::tools::pcb_board::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
use copperpour_ipc::gen::kiapi;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

// ─── get_component_list: sheets, references and output ──────────────────

/// KiCad 10.0.8's `GetItems` answer for the footprints of
/// `repeat_layout_kicad10.kicad_pcb` (`repeat_layout_kicad10.README.md`):
/// three channel sheets, each with a stage sheet below it, R13 on the root
/// sheet and R14 with no symbol.
const FOOTPRINTS: &[u8] =
    include_bytes!("../../../../tests/fixtures/repeat_layout_kicad10.footprints.ipc.bin");

/// A Copperpour served against a KiCad that holds a board with the captured
/// footprints and `extra`, counting the footprint reads it answers.
struct Served {
    dir: tempfile::TempDir,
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
        Self::reading(extra, |_| ()).await
    }

    /// As [`Self::with`], running `during_read` in the board's directory
    /// while KiCad answers each footprint read.
    async fn reading(
        extra: Vec<prost_types::Any>,
        during_read: impl Fn(&std::path::Path) + Send + 'static,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("b.kicad_pcb");
        std::fs::write(&board, EMPTY_BOARD).unwrap();
        let mut items = kiapi::common::commands::GetItemsResponse::decode(FOOTPRINTS)
            .unwrap()
            .items;
        items.extend(extra);
        let asked = Arc::new(AtomicUsize::new(0));
        let counter = asked.clone();
        let held = dir.path().to_path_buf();
        let kicad = spawn_kicad_holding_board(&board, move |command| {
            command.type_url.ends_with("GetItems").then(|| {
                counter.fetch_add(1, Ordering::SeqCst);
                during_read(&held);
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
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: kicad.address().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        Self {
            dir,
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

#[tokio::test]
async fn output_holds_the_whole_response_and_the_answer_its_count() {
    let served = Served::new().await;
    let path = served.dir.path().join("reports").join("components.json");
    let body = served
        .listed(json!({ "sheet_name": "/Channel 2/", "output": path }))
        .await;
    assert_eq!(body, json!({ "count": 4 }));
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["count"], json!(4), "{written}");
    assert_eq!(
        references_of(&written),
        ["R6", "R5", "R8", "R7"],
        "{written}"
    );
    assert_eq!(
        written["components"][2]["sheet_name"],
        json!("/Channel 2/Stage/")
    );
}

/// Served with issue reporting on, an isolated report store, capture active
/// and automatic sending off, each refusal gives its kind, field and reason,
/// adds no pending report and sends nothing. Only a reference or a sheet
/// needs the board's footprints: an `output` is refused before KiCad is
/// asked for them.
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
        (
            json!({ "output": "" }),
            "output",
            "\"\" is shorter than 1 character",
            0,
        ),
        (
            json!({ "output": served.board }),
            "output",
            "destination overlaps the board or its project or custom-rules file, is a \
             schematic file or a directory, has a non-directory ancestor, or cannot be \
             resolved safely",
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
        ("output", json!(5), "must be a string"),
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

/// A destination the check passes but the write cannot take, as on a full
/// disk: the call fails, saying where, and that the output was not replaced.
#[cfg(unix)]
#[tokio::test]
async fn an_output_that_cannot_be_written_fails_the_call() {
    let served = Served::new().await;
    // The path resolves at the check, but the writer's sibling scratch file
    // takes a name longer than the filesystem allows.
    let output = served.dir.path().join("x".repeat(250));
    let (is_error, body) = served.call(json!({ "output": output })).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("the full response was not written"),
        "{reason}"
    );
    assert!(reason.contains(output.to_str().unwrap()), "{reason}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("The output was not replaced"),
        "{body}"
    );
    assert!(!output.exists());
}

/// A destination whose directory becomes a link to the board's own while
/// KiCad is read is checked again as the response is published: the call is
/// a conflict, and the board's custom rules stay as they were. The rules file
/// is a stand-in nothing parses, written inline only to be compared after.
#[cfg(unix)]
#[tokio::test]
async fn an_output_redirected_during_the_read_is_a_conflict() {
    let served = Served::reading(Vec::new(), |dir| {
        std::fs::remove_dir(dir.join("reports")).unwrap();
        std::os::unix::fs::symlink(dir, dir.join("reports")).unwrap();
    })
    .await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, _) = crate::test_support::isolated_issue_reporter(&served.handler);
    let rules = served.board.with_extension("kicad_dru");
    std::fs::write(&rules, "source rules").unwrap();
    let parent = served.dir.path().join("reports");
    std::fs::create_dir(&parent).unwrap();
    let output = parent.join("b.kicad_dru");
    let (is_error, body) = served.call(json!({ "output": output })).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert!(std::fs::symlink_metadata(&parent).unwrap().is_symlink());
    assert_eq!(std::fs::read_to_string(&rules).unwrap(), "source rules");
    #[cfg(feature = "issue-reporting")]
    assert!(reporter.list_pending().is_empty());
}

/// A write that fails after it replaced the output, as on a directory sync
/// that fails after the rename, is uncertain: the call says to inspect the
/// output, which holds the response.
#[tokio::test]
async fn a_failure_after_the_output_is_replaced_is_uncertain() {
    let served = Served::new().await;
    let output = served.dir.path().join("components.json");
    copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&output);
    let (is_error, body) = served.call(json!({ "output": output })).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["error"]["path"], json!(output), "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Inspect the output before running the call again"),
        "{body}"
    );
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&output).unwrap()).unwrap();
    assert_eq!(written, served.listed(json!({})).await);
}

/// A destination that cannot be inspected is an unexpected failure,
/// reported with its cause and captured, not a refusal of the argument.
#[cfg(unix)]
#[tokio::test]
async fn an_output_that_cannot_be_inspected_remains_reportable() {
    let served = Served::new().await;
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, _) = crate::test_support::isolated_issue_reporter(&served.handler);
    // A link to itself cannot be resolved.
    let parent = served.dir.path().join("loop");
    std::os::unix::fs::symlink(&parent, &parent).unwrap();
    let output = parent.join("components.json");
    let error = output.canonicalize().unwrap_err();
    let (is_error, body) = served.call(json!({ "output": output })).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let reason = body["error"]["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("could not resolve report destination"),
        "{reason}"
    );
    assert!(reason.contains(&error.to_string()), "{reason}");
    assert_eq!(served.reads(), 0);
    #[cfg(feature = "issue-reporting")]
    assert_eq!(reporter.list_pending().len(), 1);
}
