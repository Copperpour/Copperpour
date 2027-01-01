#![cfg(feature = "issue-reporting")]

use copperpour_core::issue_reporting::{
    DEFAULT_SENTRY_DSN, IssueReporter, IssueReportingConfig, VALID_CATEGORIES,
};
use copperpour_core::mcp::handler::McpHandler;
use copperpour_core::tools::ServerConfig;
use sentry::protocol::Event;
use sentry::{Envelope, Transport, TransportFactory};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct RecordingTransport {
    events: Arc<Mutex<Vec<Event<'static>>>>,
}

impl Transport for RecordingTransport {
    fn send_envelope(&self, envelope: Envelope) {
        if let Some(event) = envelope.event() {
            self.events.lock().unwrap().push(event.clone());
        }
    }
}

struct RecordingFactory {
    events: Arc<Mutex<Vec<Event<'static>>>>,
}

impl TransportFactory for RecordingFactory {
    fn create_transport(&self, _options: &sentry::ClientOptions) -> Arc<dyn Transport> {
        Arc::new(RecordingTransport {
            events: self.events.clone(),
        })
    }
}

async fn make_handler(
    cfg: IssueReportingConfig,
    store_dir: PathBuf,
    config_file: Option<PathBuf>,
    project_dir: Option<PathBuf>,
) -> (McpHandler, Arc<Mutex<Vec<Event<'static>>>>) {
    make_handler_with_server_config(
        cfg,
        store_dir,
        config_file,
        ServerConfig {
            project_dir,
            ..Default::default()
        },
    )
    .await
}

async fn make_handler_with_server_config(
    cfg: IssueReportingConfig,
    store_dir: PathBuf,
    config_file: Option<PathBuf>,
    server: ServerConfig,
) -> (McpHandler, Arc<Mutex<Vec<Event<'static>>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let project_dir = server.project_dir.clone();
    let handler = McpHandler::new(server).await.unwrap();
    let reporter = Arc::new(IssueReporter::with_overrides(
        cfg,
        config_file,
        Some(store_dir),
        Some(DEFAULT_SENTRY_DSN.to_string()),
        Some(Arc::new(RecordingFactory {
            events: events.clone(),
        })),
        "stdio".to_string(),
        project_dir,
    ));
    handler.set_issue_reporter(reporter);
    (handler, events)
}

async fn call_tool(handler: &McpHandler, name: &str, arguments: Value) -> (bool, Value) {
    let resp = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .expect("response");
    assert!(resp.error.is_none(), "unexpected rpc error: {resp:?}");
    let result = resp.result.unwrap();
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    (is_error, body)
}

async fn call_initialize(handler: &McpHandler) -> Value {
    let resp = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "clientInfo": { "name": "test-client" } }
        }))
        .await
        .expect("response");
    assert!(resp.error.is_none(), "unexpected rpc error: {resp:?}");
    resp.result.unwrap()
}

#[tokio::test]
async fn placed_footprint_model_refusals_do_not_change_the_report_store() {
    use copperpour_ipc::builders::{any_type_name, pack_any};
    use copperpour_ipc::proto::kiapi::common::{
        ApiResponse, ApiResponseStatus, ApiStatusCode, commands::GetItemsResponse,
    };
    use copperpour_tool_api::test_support::board_mock::spawn_kicad_holding_board_with_reply_override;
    use prost::Message;
    use std::cell::Cell;

    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("issue_96.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/issue_96.kicad_pcb"),
        &board,
    )
    .unwrap();
    let reads = Cell::new(0);
    let kicad = spawn_kicad_holding_board_with_reply_override(
        &board,
        Vec::new(),
        move |command| {
            if any_type_name(command) != "kiapi.common.commands.GetItems" {
                return None;
            }
            let read = reads.get();
            reads.set(read + 1);
            let (status, error_message) = match read {
                0 => (
                    ApiStatusCode::AsBadRequest,
                    "unexpected footprint read failure",
                ),
                1 => (
                    ApiStatusCode::AsBusy,
                    "KiCad is busy and cannot respond to API requests right now",
                ),
                _ => return None,
            };
            Some(ApiResponse {
                status: Some(ApiResponseStatus {
                    status: status as i32,
                    error_message: error_message.into(),
                }),
                ..Default::default()
            })
        },
        |command| {
            (any_type_name(command) == "kiapi.common.commands.GetItems").then(|| {
                pack_any(
                    &GetItemsResponse::decode(
                        include_bytes!("../fixtures/issue_96_footprints.ipc.bin").as_slice(),
                    )
                    .unwrap(),
                    "kiapi.common.commands.GetItemsResponse",
                )
            })
        },
    );
    let (handler, events) = make_handler_with_server_config(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        ServerConfig {
            ipc_address: kicad.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        },
    )
    .await;
    let reporter = handler.issue_reporter();
    let config = reporter.effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let name = "set_placed_footprint_models";
    let inspect = json!({"board": board, "reference": "R1", "mode": "inspect"});

    // Prove capture is enabled on this tool and seed an existing report.
    let (is_error, body) = call_tool(&handler, name, inspect.clone()).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let pending = reporter.list_pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].count, 1);

    let (is_error, body) = call_tool(&handler, name, inspect.clone()).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("KiCad is busy"),
        "{body}"
    );
    let after_busy = reporter.list_pending();
    assert_eq!(after_busy.len(), 1);
    assert_eq!(after_busy[0].id, pending[0].id);
    assert_eq!(after_busy[0].count, 1);

    let (is_error, inspected) = call_tool(&handler, name, inspect).await;
    assert!(!is_error, "{inspected}");
    let (is_error, body) = call_tool(
        &handler,
        name,
        json!({
            "board": board,
            "reference": "R1",
            "mode": "remove",
            "model_index": 1,
            "expected_models_revision": inspected["models_revision"],
        }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "model_index", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("1 is out of range"),
        "{body}"
    );
    let after_index = reporter.list_pending();
    assert_eq!(after_index.len(), 1);
    assert_eq!(after_index[0].id, pending[0].id);
    assert_eq!(after_index[0].count, 1);
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn add_layer_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/specctra_two_resistors.kicad_pcb"),
        &board,
    )
    .unwrap();
    let before = std::fs::read_to_string(&board).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "pcb_board"})).await;
    assert!(!is_error, "{body}");

    for (layer_name, layer_type, field, message) in [
        (
            "F.Cu",
            None,
            "layer_name",
            "'F.Cu' is already in the board's layer table. Nothing was written.",
        ),
        (
            "Rescue",
            None,
            "layer_name",
            "KiCad loads a board's Rescue layer but drops it at its next save. \
             Nothing was written.",
        ),
        (
            "User.1",
            Some("signal"),
            "layer_type",
            "KiCad does not give User.1 the type 'signal'; it takes one of user, front, back. \
             Nothing was written.",
        ),
        (
            "In1.Cu",
            None,
            "layer_name",
            "Adding In1.Cu would leave the board 3 copper layers (F.Cu, In1.Cu, B.Cu). KiCad \
             loads only an even copper count, and saves an odd one into a file it cannot open \
             again. Add In2.Cu with it in one call: layer_names [\"In1.Cu\",\"In2.Cu\"]. \
             Nothing was written.",
        ),
    ] {
        let mut arguments = json!({"board": board, "layer_name": layer_name});
        if let Some(layer_type) = layer_type {
            arguments["layer_type"] = json!(layer_type);
        }
        let (is_error, body) = call_tool(&handler, "add_layer", arguments).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(body["message"], message, "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }

    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    assert!(events.lock().unwrap().is_empty());
}

/// #1573: an SVG that cannot be read, or is not SVG text, is refused before
/// the board is touched and files no report; it used to be a captured
/// `handler_error`.
#[tokio::test]
async fn import_svg_logo_unreadable_or_malformed_svg_adds_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/specctra_two_resistors.kicad_pcb"),
        &board,
    )
    .unwrap();
    let before = std::fs::read_to_string(&board).unwrap();
    let missing = dir.path().join("missing.svg");
    let text = dir.path().join("text.svg");
    std::fs::write(&text, "not an svg at all").unwrap();
    let png = dir.path().join("logo.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n").unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "pcb_board"})).await;
    assert!(!is_error, "{body}");

    let missing_error = std::fs::read(&missing).unwrap_err();
    for (svg, kind, message) in [
        (
            &missing,
            "file_not_found",
            format!(
                "SVG file '{}' could not be read: {missing_error}. Nothing was written; check \
                 the path and retry.",
                missing.display()
            ),
        ),
        (
            &text,
            "invalid_argument",
            format!(
                "SVG file '{}' cannot be imported (Failed to parse SVG: SVG data parsing failed \
                 cause unknown token at 1:1); nothing was written. Pass a plain SVG file and retry.",
                text.display()
            ),
        ),
        (
            &png,
            "invalid_argument",
            format!(
                "SVG file '{}' cannot be imported (Not UTF-8 text: invalid utf-8 sequence of 1 \
                 bytes from index 0); nothing was written. Pass a plain SVG file and retry.",
                png.display()
            ),
        ),
    ] {
        let arguments = json!({"board": board, "svg": svg, "width_mm": 10.0});
        let (is_error, body) = call_tool(&handler, "import_svg_logo", arguments).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert_eq!(body["message"], message, "{body}");
        if kind == "invalid_argument" {
            assert_eq!(body["error"]["field"], "svg", "{body}");
        } else {
            assert_eq!(
                body["error"]["path"],
                missing.display().to_string(),
                "{body}"
            );
        }
        assert!(handler.issue_reporter().list_pending().is_empty());
    }

    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn board_page_fit_refusals_leave_the_report_store_alone() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.kicad_pcb");
    let empty = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    let wrong = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/page_fit_custom_marked.kicad_wks");
    let before = std::fs::read(&wrong).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let reporter = handler.issue_reporter();
    let config = reporter.effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (error, body) = call_tool(&handler, "load_toolset", json!({"name":"pcb_export"})).await;
    assert!(!error, "{body}");
    let name = "check_board_page_fit";
    #[cfg(unix)]
    {
        // A symlink loop fails the document read, not the format check.
        let link = dir.path().join("loop.kicad_pcb");
        std::os::unix::fs::symlink(&link, &link).unwrap();
        let (error, body) = call_tool(&handler, name, json!({"board":link})).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .starts_with("Tool error: IO error:"),
            "{body}"
        );
        assert_eq!(reporter.list_pending().len(), 1);
    }
    let reports = || {
        reporter
            .list_pending()
            .into_iter()
            .map(|r| (r.id, r.count))
            .collect::<Vec<_>>()
    };
    let initial = reports();
    for (args, kind, message) in [
        (
            json!({"board":dir.path()}),
            "invalid_argument",
            "expected a .kicad_pcb",
        ),
        (
            json!({"board":""}),
            "invalid_argument",
            "expected a .kicad_pcb",
        ),
        (
            json!({"board":missing}),
            "file_not_found",
            "missing.kicad_pcb",
        ),
        (
            json!({"board":wrong}),
            "malformed_file",
            "expected a kicad_pcb",
        ),
        (
            json!({"board":empty.path()}),
            "malformed_file",
            "Cannot check page fit",
        ),
        (
            json!({"board":wrong,"board_source":"live"}),
            "invalid_argument",
            "board_source",
        ),
    ] {
        let (error, body) = call_tool(&handler, name, args).await;
        assert!(error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert!(
            body["message"].as_str().unwrap().contains(message),
            "{body}"
        );
        assert_eq!(reports(), initial);
    }
    assert!(!missing.exists());
    assert_eq!(empty.as_file().metadata().unwrap().len(), 0);
    assert_eq!(std::fs::read(wrong).unwrap(), before);
    assert!(events.lock().unwrap().is_empty());
}

/// #1573: with no KiCad holding the board, a missing board or a directory
/// given as the board is refused on the saved-file path and files no report;
/// both used to be a captured `handler_error`.
#[tokio::test]
async fn import_svg_logo_missing_or_directory_board_adds_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let svg = dir.path().join("logo.svg");
    std::fs::write(
        &svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <path d="M0 0 L100 0 L100 100 L0 100 Z"/>
        </svg>"##,
    )
    .unwrap();
    let missing = dir.path().join("missing.kicad_pcb");
    let folder = dir.path().join("board.kicad_pcb");
    std::fs::create_dir(&folder).unwrap();
    // No KiCad answers, so the write takes the saved-file path.
    let (handler, events) = make_handler_with_server_config(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        ServerConfig {
            ipc_address: format!("ipc://{}", dir.path().join("no-kicad-here.sock").display()),
            ..Default::default()
        },
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "pcb_board"})).await;
    assert!(!is_error, "{body}");

    let arguments = json!({"board": missing, "svg": svg, "width_mm": 10.0});
    let (is_error, body) = call_tool(&handler, "import_svg_logo", arguments).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(
        body["error"]["path"],
        missing.display().to_string(),
        "{body}"
    );
    assert_eq!(
        body["message"],
        format!("Board file not found: '{}'", missing.display()),
        "{body}"
    );
    assert!(!missing.exists());

    let arguments = json!({"board": folder, "svg": svg, "width_mm": 10.0});
    let (is_error, body) = call_tool(&handler, "import_svg_logo", arguments).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "board", "{body}");
    assert_eq!(
        body["message"],
        format!(
            "Argument 'board' is invalid: expected a .kicad_pcb file, got a directory: '{}'; \
             nothing was written",
            folder.display()
        ),
        "{body}"
    );
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);

    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

/// #856: a non-boolean `include_schema` is an expected refusal, so with
/// capture active it files no report.
#[tokio::test]
async fn find_tools_non_boolean_include_schema_adds_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);

    let (is_error, body) = call_tool(
        &handler,
        "find_tools",
        json!({"query": "board", "include_schema": "yes"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "include_schema", "{body}");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("boolean"),
        "{body}"
    );
    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

/// #1631: even a late source failure must refuse the earlier edit, not
/// become a local batch error with successful siblings written to disk.
#[tokio::test]
async fn style_from_refusals_neither_write_nor_capture_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    for name in ["sch_components", "sch_batch"] {
        let (error, body) = call_tool(&handler, "load_toolset", json!({"name":name})).await;
        assert!(!error, "{body}");
    }

    let ecc83 = dir.path().join("ecc83.kicad_sch");
    let bank = dir.path().join("bank.kicad_sch");
    // Inject an instance-only collision and corrupt original placements.
    // The editor would otherwise turn a bad stored angle into zero on move.
    let demo = include_str!("../fixtures/ecc83_multiunit.kicad_sch");
    let (_alias_dir, alias) = copperpour_tool_api::test_support::temp_file(
        "alias.kicad_sch",
        demo.replacen("(reference \"R3\")", "(reference \"R1\")", 1),
    );
    let (_bad_dir, bad_angle) = copperpour_tool_api::test_support::temp_file(
        "bad_angle.kicad_sch",
        demo.replacen("(at 157.48 85.09 90)", "(at 157.48 85.09 bad)", 1),
    );
    let (_extra_dir, extra) = copperpour_tool_api::test_support::temp_file(
        "extra.kicad_sch",
        demo.replacen("(at 157.48 85.09 180)", "(at 157.48 85.09 180 90)", 1),
    );
    let (_target_dir, target) = copperpour_tool_api::test_support::temp_file(
        "target.kicad_sch",
        demo.replacen("(at 157.48 85.09 180)", "(at 157.48 85.09 bad)", 1),
    );
    let (_short_dir, short) = copperpour_tool_api::test_support::temp_file(
        "truncated.kicad_sch",
        &demo[..demo.find("(lib_symbols").unwrap()],
    );
    let r1 = demo.find("(property \"Reference\" \"R1\"").unwrap();
    let sizes = ["(size bad 1.1)", "(size -1 1.1)", "(size 1.1 0)"].map(|size| {
        let changed = demo[r1..].replacen("(size 1.27 1.27)", size, 1);
        copperpour_tool_api::test_support::temp_file(
            "size.kicad_sch",
            format!("{}{changed}", &demo[..r1]),
        )
    });
    std::fs::copy("tests/fixtures/ecc83_multiunit.kicad_sch", &ecc83).unwrap();
    std::fs::copy(
        "tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch",
        &bank,
    )
    .unwrap();
    let cases = [
        (
            &short,
            json!({"reference":"R2","style_from":"R1"}),
            "malformed_file",
            "truncated.kicad_sch",
        ),
        (
            &target,
            json!({"reference":"R1","style_from":"R2"}),
            "malformed_file",
            "invalid placement for 'R1'",
        ),
        (
            &alias,
            json!({"reference":"R2","style_from":"R1"}),
            "ambiguous_target",
            "style_from R1",
        ),
        (
            &bad_angle,
            json!({"reference":"R2","style_from":"R1"}),
            "malformed_file",
            "invalid placement for 'Value'",
        ),
        (
            &extra,
            json!({"reference":"R2","style_from":"R1"}),
            "malformed_file",
            "invalid placement for 'R1'",
        ),
        (
            &ecc83,
            json!({"reference":"R2","style_from":"R99"}),
            "stale_target",
            "R99",
        ),
        (
            &ecc83,
            json!({"reference":"R2","style_from":"U1","unit":1}),
            "ambiguous_target",
            "style_from U1",
        ),
        (
            &bank,
            json!({"reference":"R4","style_from":"R3"}),
            "ambiguous_target",
            "sheet instances",
        ),
        (
            &ecc83,
            json!({"reference":"U1","style_from":"R2"}),
            "invalid_argument",
            "target unit",
        ),
        (
            &ecc83,
            json!({"reference":"U1","style_from":"R2","unit":4}),
            "invalid_argument",
            "no placed unit 4",
        ),
        (
            &ecc83,
            json!({"reference":"R2","style_from":" "}),
            "invalid_argument",
            "non-empty reference",
        ),
        (
            &ecc83,
            json!({"reference":"R2","style_from":null}),
            "invalid_argument",
            "style_from",
        ),
    ];
    let bad_sizes = sizes.iter().map(|(_, sheet)| {
        (
            sheet,
            json!({"reference":"R2","style_from":"R1"}),
            "malformed_file",
            "invalid text size for 'Reference'",
        )
    });
    for (sheet, mut edit, kind, diagnostic) in cases.into_iter().chain(bad_sizes) {
        let before = std::fs::read(sheet).unwrap();
        edit["value"] = json!("must not land");
        let mut single = edit.clone();
        single["schematic"] = json!(sheet);
        let batch = json!({"schematic":sheet, "edits":[
            {"reference":edit["reference"],"dnp":true}, edit
        ]});
        for (tool, args) in [
            ("edit_schematic_component", single),
            ("batch_edit_schematic_components", batch),
        ] {
            let (error, body) = call_tool(&handler, tool, args).await;
            assert!(error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], kind, "{body}");
            assert!(
                body["message"].as_str().unwrap().contains(diagnostic),
                "{body}"
            );
            if kind == "ambiguous_target" {
                assert!(body["error"]["candidates"].as_array().unwrap().len() > 1);
            }
            if kind == "invalid_argument" {
                let field = if edit["reference"] == "U1" {
                    "unit"
                } else {
                    "style_from"
                };
                let prefix = if tool == "edit_schematic_component" {
                    ""
                } else {
                    "edits[1]."
                };
                assert_eq!(body["error"]["field"], format!("{prefix}{field}"), "{body}");
            }
            assert_eq!(std::fs::read(sheet).unwrap(), before);
            assert!(handler.issue_reporter().list_pending().is_empty());
        }
    }
    assert!(events.lock().unwrap().is_empty());
}

/// #1417: the typed `batch_connect_to_net` refusals are expected failures,
/// so with capture active they file no report — the generic
/// `handler_error` they replaced was captured as a bug.
#[tokio::test]
async fn batch_connect_to_net_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("sheet.kicad_sch");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/batch_connect_kicad10.kicad_sch"),
        &sheet,
    )
    .unwrap();
    let before = std::fs::read(&sheet).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "sch_batch"})).await;
    assert!(!is_error, "{body}");

    let pins = json!([{"reference": "U1", "pin_number": "1"}]);
    for (schematic, pins, kind) in [
        (
            dir.path().join("missing.kicad_sch"),
            pins.clone(),
            "file_not_found",
        ),
        (
            sheet.clone(),
            json!([{"reference": "U9", "pin_number": "1"}]),
            "plan_blocked",
        ),
        (dir.path().to_path_buf(), pins, "invalid_argument"),
    ] {
        let (is_error, body) = call_tool(
            &handler,
            "batch_connect_to_net",
            json!({"schematic": schematic, "net": "N", "pins": pins}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty(), "{body}");
    }

    assert_eq!(std::fs::read(&sheet).unwrap(), before);
    assert!(events.lock().unwrap().is_empty());
}

/// #1459, #1516: the typed refusals of `batch_connect_pins`, `connect_to_net`,
/// `connect_passthrough`, `add_schematic_connection` and `connect_pins` are expected
/// failures, so with capture active they file no report — the generic
/// `handler_error` they replaced was captured as a bug.
#[tokio::test]
async fn connect_tools_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/batch_connect_kicad10.kicad_sch");
    let sheet = dir.path().join("sheet.kicad_sch");
    std::fs::copy(&fixture, &sheet).unwrap();
    let before = std::fs::read(&sheet).unwrap();
    // A truncated sheet derived from the committed fixture.
    let malformed = dir.path().join("malformed.kicad_sch");
    let fixture_text = std::fs::read_to_string(&fixture).unwrap();
    let malformed_bytes = fixture_text
        .chars()
        .take(fixture_text.chars().count() / 2)
        .collect::<String>()
        .into_bytes();
    std::fs::write(&malformed, &malformed_bytes).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    for toolset in ["sch_batch", "sch_wiring"] {
        let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": toolset})).await;
        assert!(!is_error, "{toolset}: {body}");
    }

    let missing = dir.path().join("missing.kicad_sch");
    let cases: [(&str, Value, &str); 9] = [
        (
            "batch_connect_pins",
            json!({"schematic": sheet, "connections": [
                {"ref1": "U9", "pin1": "1", "ref2": "U1", "pin2": "1"}
            ]}),
            "plan_blocked",
        ),
        (
            "batch_connect_pins",
            json!({"schematic": missing, "connections": [
                {"ref1": "U1", "pin1": "1", "ref2": "U1", "pin2": "2"}
            ]}),
            "file_not_found",
        ),
        (
            "connect_to_net",
            json!({"schematic": missing, "net": "N", "reference": "U1", "pin_number": "1"}),
            "file_not_found",
        ),
        (
            "connect_to_net",
            json!({"schematic": malformed, "net": "N", "reference": "U1", "pin_number": "1"}),
            "malformed_file",
        ),
        (
            "connect_passthrough",
            json!({"schematic": missing, "net_name": "N", "x": 30.0, "y": 30.0}),
            "file_not_found",
        ),
        (
            "add_schematic_connection",
            json!({"schematic": missing, "x1": 30.0, "y1": 30.0, "x2": 40.0, "y2": 30.0}),
            "file_not_found",
        ),
        (
            "connect_pins",
            json!({"schematic": missing, "ref1": "U1", "pin1": "1", "ref2": "U1", "pin2": "2"}),
            "file_not_found",
        ),
        (
            "connect_pins",
            json!({"schematic": malformed, "ref1": "U1", "pin1": "1", "ref2": "U1", "pin2": "2"}),
            "malformed_file",
        ),
        (
            "connect_pins",
            json!({"schematic": dir.path(), "ref1": "U1", "pin1": "1", "ref2": "U1", "pin2": "2"}),
            "invalid_argument",
        ),
    ];
    for (tool, arguments, kind) in cases {
        let (is_error, body) = call_tool(&handler, tool, arguments).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], kind, "{tool}: {body}");
        assert!(
            handler.issue_reporter().list_pending().is_empty(),
            "{tool}: {body}"
        );
    }

    assert_eq!(std::fs::read(&sheet).unwrap(), before);
    assert_eq!(std::fs::read(&malformed).unwrap(), malformed_bytes);
    assert!(events.lock().unwrap().is_empty());
}

async fn assert_collapsed_wire_refused(tool: &str, mut arguments: Value, field: &str) {
    let dir = tempfile::tempdir().unwrap();
    let schematic = dir.path().join("sheet.kicad_sch");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/wire_over_label_kicad10.kicad_sch"),
        &schematic,
    )
    .unwrap();
    let before = std::fs::read(&schematic).unwrap();
    arguments["schematic"] = json!(schematic);
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "sch_wiring"})).await;
    assert!(!is_error, "{body}");

    let (is_error, body) = call_tool(&handler, tool, arguments).await;
    let after = std::fs::read(&schematic).unwrap();
    assert!(
        is_error,
        "{tool}: {body}; schematic changed: {}",
        after != before
    );
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], field, "{body}");
    assert_eq!(
        body["message"],
        format!(
            "Argument '{field}' is invalid: wire endpoints coincide after snapping to the 1.27 mm grid"
        )
    );
    assert_eq!(after, before);
    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn add_wire_refuses_collapsed_wire_without_writing() {
    assert_collapsed_wire_refused(
        "add_wire",
        json!({"x1": 10, "y1": 10, "x2": 10.4, "y2": 10.3}),
        "x2",
    )
    .await;
}

#[tokio::test]
async fn batch_add_wire_refuses_collapsed_wire_without_writing_any_segment() {
    assert_collapsed_wire_refused(
        "batch_add_wire",
        json!({"wires": [
            {"x1": 20.32, "y1": 20.32, "x2": 25.4, "y2": 20.32},
            {"x1": 10, "y1": 10, "x2": 10.4, "y2": 10.3}
        ]}),
        "wires[1]",
    )
    .await;
}

#[tokio::test]
async fn schematic_analysis_directory_is_invalid_without_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let schematic = dir.path().join("sheet.kicad_sch");
    std::fs::create_dir(&schematic).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) =
        call_tool(&handler, "load_toolset", json!({"name": "sch_analysis"})).await;
    assert!(!is_error, "{body}");

    for path in [schematic.clone(), schematic.join("..")] {
        let (is_error, body) =
            call_tool(&handler, "list_schematic_wires", json!({"schematic": path})).await;
        let reason = format!(
            "expected a schematic file, got a directory: '{}'",
            path.display()
        );
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "schematic");
        assert_eq!(body["error"]["reason"], reason);
        assert_eq!(
            body["message"],
            format!("Argument 'schematic' is invalid: {reason}")
        );
        assert!(handler.issue_reporter().list_pending().is_empty());
    }

    assert_eq!(std::fs::read_dir(schematic).unwrap().count(), 0);
    assert!(events.lock().unwrap().is_empty());
}

const PLACEMENT_SHEET: &str = include_str!("../fixtures/pin_contact_kicad10/pin_contact.kicad_sch");

fn placement_with_fields(reference: &str, fields: Value) -> Value {
    json!({
        "lib_id": "Device:R", "reference": reference, "x": 124.46, "y": 140.97, "fields": fields
    })
}

async fn assert_invalid_placement_fields(fields: Value, reason: &str) {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("pin_contact.kicad_sch");
    std::fs::write(&sheet, PLACEMENT_SHEET).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) =
        call_tool(&handler, "load_toolset", json!({"name": "sch_components"})).await;
    assert!(!is_error, "{body}");

    let mut args = placement_with_fields("R30", fields);
    args["schematic"] = json!(sheet);
    let (is_error, body) = call_tool(&handler, "add_schematic_component", args).await;
    let saved = std::fs::read_to_string(&sheet).unwrap();
    let pending = handler.issue_reporter().list_pending();
    assert!(
        is_error && body["error"]["kind"] == "invalid_argument",
        "response: {body}; sheet changed: {}; pending reports: {}",
        saved != PLACEMENT_SHEET,
        pending.iter().map(|report| report.count).sum::<u32>()
    );
    assert_eq!(body["error"]["field"], "fields", "{body}");
    assert_eq!(
        body["message"],
        format!("Argument 'fields' is invalid: {reason}")
    );
    assert_eq!(body["outcome"]["status"], "failed", "{body}");
    assert_eq!(body["outcome"]["completed"], 0, "{body}");
    assert!(saved == PLACEMENT_SHEET, "refusal changed the saved sheet");
    assert!(pending.is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn placement_fields_refuse_dnp_before_write() {
    assert_invalid_placement_fields(
        json!({"DNP": "yes"}),
        "'DNP' is reserved; set DNP with the 'dnp' argument of edit_schematic_component",
    )
    .await;
}

#[tokio::test]
async fn placement_fields_refuse_reference_before_write() {
    assert_invalid_placement_fields(
        json!({"Reference": "R31"}),
        "'Reference' is reserved; use the placement's 'reference' argument",
    )
    .await;
}

/// KiCad 10.0.8 exports a lowercase `value` property as the symbol's Value.
#[tokio::test]
async fn placement_fields_refuse_lowercase_value_before_write() {
    assert_invalid_placement_fields(
        json!({"value": "LOWERVAL"}),
        "'value' is reserved; use the placement's 'value' argument",
    )
    .await;
}

#[tokio::test]
async fn placement_fields_refuse_numeric_mpn_before_write() {
    assert_invalid_placement_fields(json!({"MPN": 12345}), "'MPN' must have a string value").await;
}

#[tokio::test]
async fn placement_fields_batch_with_every_entry_refused_is_invalid_argument() {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("pin_contact.kicad_sch");
    std::fs::write(&sheet, PLACEMENT_SHEET).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "sch_batch"})).await;
    assert!(!is_error, "{body}");

    let (is_error, body) = call_tool(
        &handler,
        "batch_place_components",
        json!({"schematic": sheet, "components": [
            placement_with_fields("R30", json!({"MPN": 12345})),
        ]}),
    )
    .await;
    let pending = handler.issue_reporter().list_pending();
    assert!(
        is_error && body["error"]["kind"] == "invalid_argument",
        "response: {body}; pending reports: {}",
        pending.iter().map(|report| report.count).sum::<u32>()
    );
    assert_eq!(body["error"]["field"], "components", "{body}");
    assert_eq!(
        body["message"],
        "Argument 'components' is invalid: every entry was refused; see 'failures'"
    );
    assert_eq!(body["outcome"]["status"], "failed", "{body}");
    assert_eq!(body["outcome"]["retry"]["scope"], "whole_request", "{body}");
    let detail: Value =
        serde_json::from_str(body["failures"][0]["message"].as_str().unwrap()).unwrap();
    assert_eq!(
        detail["message"],
        "Argument 'fields' is invalid: 'MPN' must have a string value"
    );
    assert!(std::fs::read_to_string(&sheet).unwrap() == PLACEMENT_SHEET);
    assert!(pending.is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn placement_fields_batch_refuses_bad_items_and_saves_valid_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("pin_contact.kicad_sch");
    std::fs::write(&sheet, PLACEMENT_SHEET).unwrap();
    let before = copperpour_schematic_editor::Schematic::load(&sheet).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "sch_batch"})).await;
    assert!(!is_error, "{body}");

    let (is_error, body) = call_tool(
        &handler,
        "batch_place_components",
        json!({"schematic": sheet, "components": [
            placement_with_fields("R30", json!({"dnp": "yes"})),
            placement_with_fields("R31", json!({"Value": "1k"})),
            placement_with_fields("R32", json!({"Footprint": "Resistor_SMD:R_0603_1608Metric"})),
            // KiCad 10.0.8 reads a lowercase `datasheet` or `description` as that field.
            placement_with_fields("R30", json!({
                "MPN": "12345",
                "datasheet": "https://example.com/resistor.pdf",
                "description": "Thin film resistor"
            })),
        ]}),
    )
    .await;
    let pending = handler.issue_reporter().list_pending();
    assert!(
        !is_error && body["outcome"]["status"] == "partial",
        "response: {body}; pending reports: {}",
        pending.iter().map(|report| report.count).sum::<u32>()
    );
    assert_eq!(body["placed_count"], 1, "{body}");
    assert_eq!(body["placed"][0]["reference"], "R30", "{body}");
    assert_eq!(
        body["outcome"]["retry"]["item_indexes"],
        json!([0, 1, 2]),
        "{body}"
    );
    let failures = body["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 3, "{body}");
    for (index, (failure, reason)) in failures
        .iter()
        .zip([
            "'dnp' is reserved; set DNP with the 'dnp' argument of edit_schematic_component",
            "'Value' is reserved; use the placement's 'value' argument",
            "'Footprint' is reserved; use the placement's 'footprint' argument",
        ])
        .enumerate()
    {
        assert_eq!(failure["index"], index, "{failure}");
        assert_eq!(failure["kind"], "invalid_argument", "{failure}");
        let detail: Value = serde_json::from_str(failure["message"].as_str().unwrap()).unwrap();
        assert_eq!(detail["error"]["field"], "fields", "{detail}");
        assert_eq!(
            detail["message"],
            format!("Argument 'fields' is invalid: {reason}")
        );
    }

    let saved = copperpour_schematic_editor::Schematic::load(&sheet).unwrap();
    assert_eq!(saved.symbols.len(), before.symbols.len() + 1);
    let placed = saved
        .symbols
        .iter()
        .find(|symbol| symbol.reference() == Some("R30"))
        .unwrap();
    assert_eq!(placed.property("MPN"), Some("12345"));
    assert_eq!(
        placed.property("Datasheet"),
        Some("https://example.com/resistor.pdf")
    );
    assert_eq!(placed.property("Description"), Some("Thin film resistor"));
    assert_eq!(placed.property("datasheet"), None);
    assert_eq!(placed.property("description"), None);
    assert_eq!(placed.property("dnp"), None);
    assert!(pending.is_empty());
    assert!(events.lock().unwrap().is_empty());
}

/// #1200, inline because the stock libraries carry no such value: a
/// footprint whose own `zone_connect` is not a connection KiCad defines is
/// refused as `malformed_file` before any board access, with no report.
#[tokio::test]
async fn place_component_malformed_footprint_zone_connect_is_refused_without_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let jumper = include_str!("../fixtures/solder_jumper_open_kicad10.kicad_mod");
    assert_eq!(jumper.matches("\t(zone_connect 1)").count(), 1);
    let pretty = dir.path().join("Jumper.pretty");
    std::fs::create_dir(&pretty).unwrap();
    std::fs::write(
        pretty.join("Jumper.kicad_mod"),
        jumper.replace("\t(zone_connect 1)", "\t(zone_connect 7)"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("fp-lib-table"),
        "(fp_lib_table\n  (version 7)\n  (lib (name \"Jumper\")(type \"KiCad\")(uri \"${KIPRJMOD}/Jumper.pretty\")(options \"\")(descr \"\")))\n",
    )
    .unwrap();
    let board = dir.path().join("board.kicad_pcb");
    let source = "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n";
    std::fs::write(&board, source).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) =
        call_tool(&handler, "load_toolset", json!({"name": "pcb_components"})).await;
    assert!(!is_error, "{body}");

    let (is_error, body) = call_tool(
        &handler,
        "place_component",
        json!({
            "board": board,
            "footprint": "Jumper:Jumper",
            "reference": "JP1",
            "x": 10.0,
            "y": 10.0,
        }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("footprint zone_connect '7' is not a zone connection KiCad defines"),
        "{body}"
    );
    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
    assert_eq!(std::fs::read_to_string(&board).unwrap(), source);
}

/// #1223: a pad layer create_footprint cannot write is the caller's to
/// correct, named by its place in the request, before any file is written.
#[tokio::test]
async fn create_footprint_unsupported_pad_layer_is_refused_without_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("House.pretty").join("TP.kicad_mod");
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(
        &handler,
        "load_toolset",
        json!({"name": "footprint_editing"}),
    )
    .await;
    assert!(!is_error, "{body}");

    let (is_error, body) = call_tool(
        &handler,
        "create_footprint",
        json!({"output": output, "name": "TP", "pads": [{
            "number": "1", "type": "smd", "shape": "rect", "x": 0, "y": 0,
            "width": 1.5, "height": 1.5, "layers": ["F.Cu", "F.SilkS"]
        }]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "pads[0].layers[1]", "{body}");
    assert!(!output.exists());
    assert!(!output.parent().unwrap().exists());

    let (is_error, body) = call_tool(
        &handler,
        "create_footprint",
        json!({"output": output, "name": "TP", "pads": [{
            "number": "1", "type": "smd", "shape": "rect", "x": 0, "y": 0,
            "width": 1.5, "height": 1.5, "layers": []
        }]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "pads[0].layers", "{body}");
    assert!(!output.parent().unwrap().exists());

    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn footprint_graphics_access_refusals_leave_the_file_and_add_no_report() {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("Parts.pretty");
    fs::create_dir(&library).unwrap();
    let path = library.join("Part.kicad_mod");
    let source = include_bytes!("../fixtures/easyeda_mapped_graphics_kicad10.kicad_mod");
    fs::write(&path, source).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(
        &handler,
        "load_toolset",
        json!({"name": "footprint_editing"}),
    )
    .await;
    assert!(!is_error, "{body}");
    let tool = "set_footprint_graphics";
    let mut args =
        json!({"footprint_path": path, "mode": "delete", "selector": {"layer": "B.SilkS"}});

    for (mode, kind, diagnostic) in [
        (0o000, "file_not_found", "Cannot inspect"),
        (0o555, "plan_blocked", "Cannot replace"),
    ] {
        fs::set_permissions(&library, Permissions::from_mode(mode)).unwrap();
        if mode == 0 && path.metadata().is_ok() {
            fs::set_permissions(&library, Permissions::from_mode(0o700)).unwrap();
            eprintln!("Skipping: this account bypasses directory permissions");
            return;
        }
        let (is_error, body) = call_tool(&handler, tool, args.clone()).await;
        fs::set_permissions(&library, Permissions::from_mode(0o700)).unwrap();
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(diagnostic), "{body}");
        assert!(message.contains(path.to_str().unwrap()), "{body}");
        assert!(message.contains("permissions"), "{body}");
        if mode == 0 {
            assert_eq!(body["error"]["path"], json!(path));
            assert!(message.contains("Do not assume it is missing"), "{body}");
        } else {
            assert_eq!(body["error"]["operation"], tool);
            assert!(message.contains("not changed"), "{body}");
        }
        assert_eq!(fs::read(&path).unwrap(), source);
        assert!(handler.issue_reporter().list_pending().is_empty());
    }

    let (is_error, body) = call_tool(&handler, tool, args.clone()).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["matched_count"], 1);
    let saved = fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("B.SilkS"));
    assert!(saved.contains("(pad \"1\""));

    // A symlink loop fails inspection for a reason other than access.
    let loop_path = library.join("Loop.kicad_mod");
    symlink(&loop_path, &loop_path).unwrap();
    args["footprint_path"] = json!(loop_path);
    let (is_error, body) = call_tool(&handler, tool, args).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let pending = handler.issue_reporter().list_pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].count, 1);
    assert_eq!(pending[0].payload.tool.as_deref(), Some(tool));
    assert!(events.lock().unwrap().is_empty());
}

#[cfg(windows)]
#[tokio::test]
async fn footprint_graphics_held_file_refuses_replacement_on_windows_without_a_report() {
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_SHARE_READ: u32 = 1;

    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("Parts.pretty");
    fs::create_dir(&library).unwrap();
    let path = library.join("Part.kicad_mod");
    let source = include_bytes!("../fixtures/easyeda_mapped_graphics_kicad10.kicad_mod");
    fs::write(&path, source).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(
        &handler,
        "load_toolset",
        json!({"name": "footprint_editing"}),
    )
    .await;
    assert!(!is_error, "{body}");
    let tool = "set_footprint_graphics";
    let args = json!({"footprint_path": path, "mode": "delete", "selector": {"layer": "B.SilkS"}});

    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .unwrap();
    let (is_error, body) = call_tool(&handler, tool, args.clone()).await;
    drop(held);
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], tool, "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("Cannot replace"), "{body}");
    assert!(message.contains("not changed"), "{body}");
    assert!(message.contains(path.to_str().unwrap()), "{body}");
    assert_eq!(fs::read(&path).unwrap(), source);
    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());

    let (is_error, body) = call_tool(&handler, tool, args).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["matched_count"], 1);
    let saved = fs::read_to_string(&path).unwrap();
    assert!(!saved.contains("B.SilkS"));
    assert!(saved.contains("(pad \"1\""));
}

/// #1466: a net-tie pad group naming a pad the footprint lacks is the
/// caller's to correct, refused on its argument before anything is written.
#[tokio::test]
async fn set_footprint_metadata_net_tie_missing_pad_is_refused_without_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let footprint = dir.path().join("NetTie.kicad_mod");
    let source = include_str!("../fixtures/net_tie_2_smd_pad0.5mm_kicad10.kicad_mod");
    std::fs::write(&footprint, source).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(
        &handler,
        "load_toolset",
        json!({"name": "footprint_editing"}),
    )
    .await;
    assert!(!is_error, "{body}");

    for (groups, field, reason) in [
        (
            json!("1, 2"),
            "net_tie_pad_groups",
            "\"1, 2\" is not of type \"array\"",
        ),
        (
            json!(["1, 2", 5]),
            "net_tie_pad_groups[1]",
            "5 is not of type \"string\"",
        ),
    ] {
        let (is_error, body) = call_tool(
            &handler,
            "set_footprint_metadata",
            json!({"footprint_path": footprint, "net_tie_pad_groups": groups}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(body["error"]["reason"], reason, "{body}");
    }

    let (is_error, body) = call_tool(
        &handler,
        "set_footprint_metadata",
        json!({"footprint_path": footprint, "net_tie_pad_groups": ["1, 3"]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "net_tie_pad_groups", "{body}");
    assert_eq!(
        body["error"]["reason"],
        "net-tie pad group \"1, 3\" names pad '3', which the footprint does not have",
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&footprint).unwrap(), source);
    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn footprint_chamfer_refusals_do_not_change_the_report_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ST_CCLGA.kicad_mod");
    let before = include_str!("../fixtures/issue_85_pad_chamfer.kicad_mod");
    std::fs::write(&path, before).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(
        &handler,
        "load_toolset",
        json!({"name": "footprint_editing"}),
    )
    .await;
    assert!(!is_error, "{body}");
    for (tool, args, field, reason) in [
        (
            "create_footprint",
            json!({"output": path, "name": "ST_CCLGA", "replace_existing": true, "pads": [{
                "number": "1", "type": "smd", "shape": "rect",
                "x": 0, "y": 0, "width": 1.4, "height": 0.35, "chamfer_ratio": 0.3
            }]}),
            "pads[0].chamfered_corners",
            "is required with chamfer_ratio",
        ),
        (
            "edit_footprint_pad",
            json!({"footprint_path": path, "pad_number": "2", "chamfer_ratio": 0.3}),
            "chamfered_corners",
            "pad '2' has no saved chamfered_corners to keep",
        ),
    ] {
        let (is_error, body) = call_tool(&handler, tool, args).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert!(
            body["error"]["reason"].as_str().unwrap().contains(reason),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(handler.issue_reporter().list_pending().is_empty());
        assert!(events.lock().unwrap().is_empty());
    }
}

/// #1226: deleting a symbol the library does not hold, or from a library
/// that does not exist yet, is the caller's to correct, not a tool failure;
/// a library that does not parse is refused as malformed.
#[tokio::test]
async fn delete_symbol_absent_symbol_or_library_is_refused_without_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("House.kicad_sym");
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) =
        call_tool(&handler, "load_toolset", json!({"name": "symbol_editing"})).await;
    assert!(!is_error, "{body}");
    let delete = json!({"library_path": library, "symbol_name": "R_10k"});

    let (is_error, body) = call_tool(&handler, "delete_symbol", delete.clone()).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(
        body["message"],
        format!("Symbol library not found: {}", library.display())
    );
    assert!(!library.exists());

    let (is_error, body) = call_tool(
        &handler,
        "create_symbol",
        json!({"library_path": library, "name": "RealPart", "reference_prefix": "U",
               "pins": [{"number": "1", "name": "A", "type": "passive"}]}),
    )
    .await;
    assert!(!is_error, "{body}");
    let source = std::fs::read_to_string(&library).unwrap();

    let (is_error, body) = call_tool(&handler, "delete_symbol", delete).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "symbol_name", "{body}");
    assert_eq!(
        body["error"]["reason"],
        format!(
            "Symbol 'R_10k' not found in library '{}'; nothing was deleted. \
             Run list_symbols_in_library to see the names it holds",
            library.display()
        )
    );
    assert_eq!(std::fs::read_to_string(&library).unwrap(), source);

    // A library cut short is malformed, not a library without the symbol.
    let truncated = &source[..source.trim_end().len() - 1];
    std::fs::write(&library, truncated).unwrap();
    let (is_error, body) = call_tool(
        &handler,
        "delete_symbol",
        json!({"library_path": library, "symbol_name": "RealPart"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], library.display().to_string());
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .starts_with("the symbol library does not parse: "),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&library).unwrap(), truncated);

    // A well-formed file that is not a symbol library is not one without the
    // symbol: the wrong file was named, whatever its extension.
    for (name, text, root) in [
        (
            "a.kicad_mod",
            "(footprint \"R_10k\" (layer \"F.Cu\"))\n",
            "footprint",
        ),
        (
            "b.kicad_sym",
            "(kicad_sch (version 20231120) (generator \"eeschema\"))\n",
            "kicad_sch",
        ),
    ] {
        let other = dir.path().join(name);
        std::fs::write(&other, text).unwrap();
        let (is_error, body) = call_tool(
            &handler,
            "delete_symbol",
            json!({"library_path": other, "symbol_name": "R_10k"}),
        )
        .await;
        assert!(is_error, "{name}: {body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{name}: {body}");
        assert_eq!(body["error"]["path"], other.display().to_string());
        assert_eq!(
            body["message"],
            format!(
                "the file is not a symbol library: its root is ({root} ...), \
                 not (kicad_symbol_lib ...); nothing was deleted"
            )
        );
        assert_eq!(std::fs::read_to_string(&other).unwrap(), text);
    }

    // A library followed by stray content is not one document, whatever its
    // first item is.
    let trailing = format!("{source})\n");
    std::fs::write(&library, &trailing).unwrap();
    let (is_error, body) = call_tool(
        &handler,
        "delete_symbol",
        json!({"library_path": library, "symbol_name": "RealPart"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(
        body["message"],
        "the file is not a single (kicad_symbol_lib ...) document: it has content after or \
         around its top-level item; nothing was deleted"
    );
    assert_eq!(std::fs::read_to_string(&library).unwrap(), trailing);

    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

/// #1063: a DSN that is missing or not a DSN, and an SES left by an earlier
/// run, are refused before Freerouting starts, as the caller's to correct.
#[cfg(feature = "freerouting")]
#[tokio::test]
async fn route_specctra_dsn_path_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let jar = dir.path().join("freerouting.jar");
    let dsn = dir.path().join("board.dsn");
    let ses = dir.path().join("board.ses");
    let board = dir.path().join("board.kicad_pcb");
    for path in [&jar, &dsn, &board] {
        std::fs::write(path, "never read").unwrap();
    }
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) =
        call_tool(&handler, "load_toolset", json!({"name": "autorouting"})).await;
    assert!(!is_error, "{body}");
    let route =
        |dsn: &std::path::Path| json!({"dsn_path": dsn, "ses_output_path": ses, "jar_path": jar});

    let missing = dir.path().join("missing.dsn");
    let (is_error, body) = call_tool(&handler, "route_specctra_dsn", route(&missing)).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(
        body["message"],
        format!(
            "DSN input must be an existing .dsn file: {}. Nothing was routed.",
            missing.display()
        )
    );

    let (is_error, body) = call_tool(&handler, "route_specctra_dsn", route(&board)).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "dsn_path", "{body}");
    assert_eq!(
        body["message"],
        format!(
            "DSN input must be an existing .dsn file: {}. Nothing was routed.",
            board.display()
        )
    );

    std::fs::write(&ses, "earlier run").unwrap();
    let (is_error, body) = call_tool(&handler, "route_specctra_dsn", route(&dsn)).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(body["error"]["paths"], json!([ses.display().to_string()]));
    assert_eq!(
        body["message"],
        format!(
            "SES output already exists: {}. Nothing was routed.",
            ses.display()
        )
    );
    assert_eq!(std::fs::read_to_string(&ses).unwrap(), "earlier run");

    // The earlier run's log alone, beside an SES the caller removed.
    std::fs::remove_file(&ses).unwrap();
    let log = dir.path().join("board.freerouting.log");
    std::fs::write(&log, "earlier run").unwrap();
    let (is_error, body) = call_tool(&handler, "route_specctra_dsn", route(&dsn)).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(body["error"]["paths"], json!([log.display().to_string()]));
    assert_eq!(
        body["message"],
        format!(
            "Freerouting diagnostics output already exists: {}. Nothing was routed.",
            log.display()
        )
    );

    let text = dir.path().join("board.txt");
    let (is_error, body) = call_tool(
        &handler,
        "route_specctra_dsn",
        json!({"dsn_path": dsn, "ses_output_path": text, "jar_path": jar}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "ses_output_path", "{body}");
    assert_eq!(
        body["message"],
        "SES output must have the .ses extension. Nothing was routed."
    );

    assert!(handler.issue_reporter().list_pending().is_empty());
    assert!(events.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn schematic_analysis_permission_denied_distinguishes_document_and_lock() {
    use std::fs::{self, File, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;

    // The cooperative reader takes its lock directory from the environment.
    // Set it only for this test's subprocess, outside the parallel test runner.
    const CHILD_FIXTURE: &str = "COPPERPOUR_TEST_SCHEMATIC_PERMISSION_FIXTURE";
    let Some(fixture) = std::env::var_os(CHILD_FIXTURE) else {
        let fixture = tempfile::tempdir().unwrap();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            tokio::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "issue_reporting::schematic_analysis_permission_denied_distinguishes_document_and_lock",
                    "--nocapture",
                ])
                .env(CHILD_FIXTURE, fixture.path())
                .env("COPPERPOUR_STATE_DIR", fixture.path())
                .env("HOME", fixture.path())
                .env("COPPERPOUR_HOME", fixture.path())
                .env("XDG_CONFIG_HOME", fixture.path())
                .env("XDG_DATA_HOME", fixture.path())
                .env("XDG_CACHE_HOME", fixture.path())
                .env("XDG_STATE_HOME", fixture.path())
                .env("COPPERPOUR_ISSUE_REPORTING", "1")
                .env("DO_NOT_TRACK", "1")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("permission test subprocess timed out")
        .unwrap();
        // A failed assertion in the child can leave one of these unreadable.
        for name in ["directory.kicad_sch", "locks"] {
            let path = fixture.path().join(name);
            if path.exists() {
                fs::set_permissions(path, Permissions::from_mode(0o700)).unwrap();
            }
        }
        fixture.close().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(stdout.contains("1 passed;"), "{stdout}");
        print!("{stdout}");
        return;
    };

    let fixture = PathBuf::from(fixture);
    let file = fixture.join("file.kicad_sch");
    fs::write(
        &file,
        include_bytes!("../fixtures/ecc83_multiunit.kicad_sch"),
    )
    .unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o000)).unwrap();
    match File::open(&file) {
        Ok(_) => {
            println!("Skipping permission test: the mode-000 file remains readable");
            return;
        }
        Err(error) => assert_eq!(error.kind(), ErrorKind::PermissionDenied),
    }

    let directory = fixture.join("directory.kicad_sch");
    fs::create_dir(&directory).unwrap();
    fs::set_permissions(&directory, Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        File::open(&directory).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    let (handler, events) = make_handler_with_server_config(
        IssueReportingConfig::default(),
        fixture.join("reports"),
        None,
        ServerConfig {
            ipc_address: format!("ipc://{}", fixture.join("no-kicad.sock").display()),
            ..Default::default()
        },
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) =
        call_tool(&handler, "load_toolset", json!({"name": "sch_analysis"})).await;
    assert!(!is_error, "{body}");
    let args = json!({"schematic": directory});

    let (is_error, body) = call_tool(&handler, "list_schematic_wires", args.clone()).await;
    fs::set_permissions(&directory, Permissions::from_mode(0o700)).unwrap();
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"]["kind"], "invalid_argument",
        "directory: {body}"
    );
    assert_eq!(body["error"]["field"], "schematic");
    assert!(handler.issue_reporter().list_pending().is_empty());

    // The same directory gives a typed `conflict` naming the lock
    // directory if preparing the cooperative lock state fails before the
    // document can be read (#1395): the lock state is the failed subject,
    // and the refusal is expected, so nothing is captured.
    let locks = fixture.join("locks");
    fs::set_permissions(&locks, Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        File::open(&locks).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    let (is_error, body) = call_tool(&handler, "list_schematic_wires", args).await;
    let (project_error, project) = call_tool(
        &handler,
        "find_single_pin_nets",
        json!({"schematic":file, "scope":"project"}),
    )
    .await;
    fs::set_permissions(&locks, Permissions::from_mode(0o700)).unwrap();
    assert!(project_error, "{project}");
    assert_eq!(project["error"]["kind"], "conflict", "{project}");
    assert_eq!(
        project["error"]["paths"],
        json!([locks.display().to_string()])
    );
    assert!(
        project["message"]
            .as_str()
            .unwrap()
            .contains("COPPERPOUR_STATE_DIR")
    );
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "lock: {body}");
    assert_eq!(
        body["error"]["paths"],
        serde_json::json!([locks.display().to_string()]),
        "lock: {body}"
    );
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("COPPERPOUR_STATE_DIR"),
        "lock: {body}"
    );
    assert!(handler.issue_reporter().list_pending().is_empty());

    let board = fixture.join("board.kicad_pcb");
    let original = include_bytes!("../fixtures/specctra_two_resistors.kicad_pcb");
    fs::write(&board, original).unwrap();
    fs::set_permissions(&board, Permissions::from_mode(0o000)).unwrap();
    for toolset in ["pcb_components", "pcb_board"] {
        let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": toolset})).await;
        assert!(!is_error, "{body}");
    }
    let move_args = json!({"board": board, "reference": "R1", "x": 10, "y": 20});
    for (tool, path, args) in [
        ("list_schematic_wires", &file, json!({"schematic": file})),
        ("move_component", &board, move_args.clone()),
        (
            "add_mounting_hole",
            &board,
            json!({"board": board, "x": 10, "y": 20, "drill_diameter": 2.2, "reference": "H1"}),
        ),
    ] {
        let (is_error, body) = call_tool(&handler, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
        assert_eq!(body["error"]["path"], json!(path));
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("exists but could not be read"), "{body}");
        assert!(message.contains("read permissions"), "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }
    fs::set_permissions(&board, Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(&board).unwrap(), original);

    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/project_connectivity_kicad10");
    let sheets = ["channels.kicad_sch", "cell.kicad_sch", "gate.kicad_sch"];
    for name in sheets {
        fs::copy(source.join(name), directory.join(name)).unwrap();
    }
    let root = directory.join("channels.kicad_sch");
    let child = directory.join("cell.kicad_sch");
    for (deny, failed, state) in [
        (&child, &child, "exists but could not be read"),
        (&directory, &root, "do not assume it is missing"),
    ] {
        let permissions = fs::metadata(deny).unwrap().permissions();
        fs::set_permissions(deny, Permissions::from_mode(0o000)).unwrap();
        let (is_error, body) = call_tool(
            &handler,
            "find_single_pin_nets",
            json!({"schematic":root, "scope":"project"}),
        )
        .await;
        fs::set_permissions(deny, permissions).unwrap();
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(body["error"]["path"], json!(failed));
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(state), "{body}");
        assert!(message.contains("read permissions"), "{body}");
        assert!(message.contains(failed.to_str().unwrap()), "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }
    for name in sheets {
        assert_eq!(
            fs::read(directory.join(name)).unwrap(),
            fs::read(source.join(name)).unwrap()
        );
    }

    // Deny the lock file itself, not the document or lock directory.
    for entry in fs::read_dir(&locks).unwrap() {
        fs::set_permissions(entry.unwrap().path(), Permissions::from_mode(0o000)).unwrap();
    }
    let (is_error, body) = call_tool(&handler, "move_component", move_args).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains(locks.to_str().unwrap()), "{body}");
    assert_eq!(fs::read(&board).unwrap(), original);
    let pending = handler.issue_reporter().list_pending();
    assert_eq!(pending.iter().map(|report| report.count).sum::<u32>(), 1);
    assert!(pending.iter().all(|report| {
        report.payload.tool.as_deref() == Some("move_component")
            && report.payload.error_kind.as_deref() == Some("handler_error")
    }));
    assert!(events.lock().unwrap().is_empty());
    println!("Verified document refusals, lock-directory conflict and captured lock-file denial");
}

#[tokio::test]
async fn set_custom_rule_disallow_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/specctra_two_resistors.kicad_pcb"),
        &board,
    )
    .unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "pcb_rules"})).await;
    assert!(!is_error, "{body}");

    for (constraints, field, reason) in [
        (
            json!([{"type": "disallow"}]),
            "constraints[0].items",
            "disallow needs items, one or more of the item types it disallows: track, via, \
             through_via, blind_via, buried_via, micro_via, pad, zone, text, graphic, hole, \
             footprint",
        ),
        (
            json!([{"type": "disallow", "items": []}]),
            "constraints[0].items",
            "[] has less than 1 item",
        ),
        (
            json!([{"type": "disallow", "items": ["trace"]}]),
            "constraints[0].items[0]",
            "\"trace\" is not one of \"track\", \"via\" or 10 other candidates",
        ),
        (
            json!([{"type": "disallow", "items": ["track"], "min": 0.1}]),
            "constraints[0].min",
            "disallow takes no min, opt or max; it takes the item types it disallows in items",
        ),
        (
            json!([{"type": "clearance", "min": 0.1, "items": ["track"]}]),
            "constraints[0].items",
            "clearance takes no items; only disallow does",
        ),
    ] {
        let (is_error, body) = call_tool(
            &handler,
            "set_custom_rule",
            json!({"board": board, "name": "keepout", "constraints": constraints}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(body["error"]["reason"], reason, "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }

    assert!(!board.with_extension("kicad_dru").exists());
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn report_issue_validates_categories_and_conditional_required_fields() {
    let dir = tempfile::tempdir().unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().to_path_buf(),
        None,
        None,
    )
    .await;

    // Unknown category rejected by the schema gate.
    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"category": "bogus_category", "summary": "test"}),
    )
    .await;
    assert!(is_err, "unknown category must be refused: {body}");
    assert_eq!(body["error"]["kind"], "invalid_argument");

    // missing_tool requires capability.
    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"category": "missing_tool", "summary": "need something"}),
    )
    .await;
    assert!(is_err);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "capability");

    // missing_argument requires tool and argument.
    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"category": "missing_argument", "summary": "need opt", "tool": "add_wire"}),
    )
    .await;
    assert!(is_err);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "argument");

    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"category": "missing_argument", "summary": "need opt", "argument": "width"}),
    )
    .await;
    assert!(is_err);
    assert_eq!(body["error"]["kind"], "invalid_argument");
    assert_eq!(body["error"]["field"], "tool");

    // Every valid category is accepted when required fields are supplied.
    for cat in VALID_CATEGORIES {
        let mut args = json!({
            "category": cat,
            "summary": format!("report for {cat}"),
        });
        if *cat == "missing_tool" {
            args["capability"] = json!("impedance solver");
        } else if *cat == "missing_argument" {
            args["tool"] = json!("add_wire");
            args["argument"] = json!("stroke_style");
        }
        let (is_err, body) = call_tool(&handler, "report_issue", args).await;
        assert!(!is_err, "category {cat} should succeed: {body}");
        assert_eq!(body["sent"], true);
        assert!(!body["event_id"].as_str().unwrap_or("").is_empty());
        let expected_type = if matches!(*cat, "missing_tool" | "missing_argument") {
            "feature_request"
        } else {
            "bug"
        };
        assert_eq!(body["report_type"], expected_type);
    }

    assert_eq!(events.lock().unwrap().len(), VALID_CATEGORIES.len());
}

#[tokio::test]
async fn footprint_courtyards_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/specctra_two_resistors.kicad_pcb"),
        &board,
    )
    .unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "placement"})).await;
    assert!(!is_error, "{body}");

    for (references, field, reason) in [
        (
            json!(["R1", "R9", "U1"]),
            "references",
            "not on this board: R9, U1",
        ),
        (json!([]), "references", "[] has less than 1 item"),
        (
            json!(["R1", "R1"]),
            "references",
            "[\"R1\",\"R1\"] has non-unique elements",
        ),
        (
            json!([""]),
            "references[0]",
            "\"\" is shorter than 1 character",
        ),
    ] {
        let (is_error, body) = call_tool(
            &handler,
            "list_footprint_courtyards",
            json!({"board": board, "references": references, "board_source": "saved"}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(body["error"]["reason"], reason, "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }

    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn net_lengths_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb"),
        &board,
    )
    .unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) =
        call_tool(&handler, "load_toolset", json!({"name": "verification"})).await;
    assert!(!is_error, "{body}");

    let too_many: Vec<String> = (0..200).map(|index| format!("N{index}")).collect();
    for (arguments, field, reason) in [
        (
            json!({"nets": ["ARCS", "NOPE"]}),
            "nets",
            "the board has no net named 'NOPE'".to_string(),
        ),
        (
            json!({"nets": ["arcs"]}),
            "nets",
            "a KiCad rule condition naming 'arcs' also covers 'ARCS'".to_string(),
        ),
        (
            json!({"nets": ["R?_PAD1"]}),
            "nets",
            "a KiCad rule condition naming 'R?_PAD1' also covers 'R1_PAD1', 'R2_PAD1'".to_string(),
        ),
        (
            json!({"nets": ["${NET}"]}),
            "nets",
            "'${NET}' holds '${', which KiCad expands as a text variable in a rule".to_string(),
        ),
        (
            json!({"nets": ["ARCS\\"]}),
            "nets",
            "'ARCS\\' ends in a backslash, which a KiCad rule condition cannot quote".to_string(),
        ),
        (
            json!({"nets": ["ARCS", "THREE"], "net_groups": {"lane": ["ARCS", "FLAT"]}}),
            "net_groups",
            "group 'lane' names nets not in `nets`: 'FLAT'".to_string(),
        ),
        (
            json!({"nets": ["ARCS", "THREE"], "net_groups": {"lane": ["ARCS"]}}),
            "net_groups.lane",
            "[\"ARCS\"] has less than 2 items".to_string(),
        ),
        (
            json!({"nets": ["ARCS", "THREE"], "net_groups": {"lane": ["ARCS", "ARCS"]}}),
            "net_groups.lane",
            "[\"ARCS\",\"ARCS\"] has non-unique elements".to_string(),
        ),
        (
            json!({"nets": []}),
            "nets",
            "[] has less than 1 item".to_string(),
        ),
        (
            json!({"nets": ["ARCS", "ARCS"]}),
            "nets",
            "[\"ARCS\",\"ARCS\"] has non-unique elements".to_string(),
        ),
        (
            json!({"nets": [""]}),
            "nets[0]",
            "\"\" is shorter than 1 character".to_string(),
        ),
        (
            json!({"nets": too_many}),
            "nets",
            format!("{} has more than 199 items", json!(too_many)),
        ),
    ] {
        let mut arguments = arguments;
        arguments["board"] = json!(board);
        let (is_error, body) = call_tool(&handler, "list_net_lengths", arguments).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert_eq!(body["error"]["reason"], reason, "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }
    let (is_error, body) = call_tool(
        &handler,
        "list_net_lengths",
        json!({"board": dir.path().join("missing.kicad_pcb"), "nets": ["ARCS"]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert!(handler.issue_reporter().list_pending().is_empty());
    std::fs::write(board.with_extension("kicad_pro"), "{").unwrap();
    let (is_error, body) = call_tool(
        &handler,
        "list_net_lengths",
        json!({"board": board, "nets": ["ARCS"]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(handler.issue_reporter().list_pending().is_empty());
    // KiCad never writes a board that does not parse.
    let broken = dir.path().join("broken.kicad_pcb");
    std::fs::write(&broken, "(").unwrap();
    let (is_error, body) = call_tool(
        &handler,
        "list_net_lengths",
        json!({"board": broken, "nets": ["ARCS"]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(handler.issue_reporter().list_pending().is_empty());
    let unnamable = if cfg!(windows) {
        "a?b.kicad_pcb".to_string()
    } else {
        format!("{}.kicad_pcb", "a".repeat(300))
    };
    for (path, reason) in [
        (dir.path().to_path_buf(), "must name a regular file"),
        (dir.path().join(unnamable), "shorter, valid filename"),
        (PathBuf::new(), "must name a board file"),
    ] {
        let (is_error, body) = call_tool(
            &handler,
            "list_net_lengths",
            json!({"board": path, "nets": ["ARCS"]}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "board", "{body}");
        let given = body["error"]["reason"].as_str().unwrap();
        assert!(given.contains(reason), "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }

    assert!(events.lock().unwrap().is_empty());
}

/// #1774: a missing kicad-cli and a board it cannot load are refusals that file
/// no report; any other failure of the run still files one.
#[tokio::test]
async fn net_lengths_types_a_missing_cli_and_an_unloadable_board_and_reports_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/pcb_item_transform_kicad10/pcb_item_transform_kicad10.kicad_pcb"),
        &board,
    )
    .unwrap();
    let failing = |code: i32| {
        copperpour_tool_api::tools::cli::test_support::write_script(
            dir.path(),
            &format!("kicad-cli-{code}"),
            &format!("#!/bin/sh\necho 'Some reason' >&2\nexit {code}\n"),
            &format!("@echo off\r\necho Some reason 1>&2\r\nexit /b {code}\r\n"),
        )
    };
    let silent_missing = copperpour_tool_api::tools::cli::test_support::write_script(
        dir.path(),
        "kicad-cli-no-report",
        "#!/bin/sh\nprintf 'Found 0 violations\\n'\nexit 0\n",
        "@echo off\r\necho Found 0 violations\r\nexit /b 0\r\n",
    );
    let temp_env = if cfg!(windows) { "TMP/TEMP" } else { "TMPDIR" };
    for (kicad_cli, kind, part) in [
        (
            dir.path().join("no-such-kicad-cli"),
            "plan_blocked",
            "Install KiCad 10",
        ),
        (silent_missing, "plan_blocked", temp_env),
        (failing(3), "malformed_file", "Some reason"),
        (failing(1), "handler_error", "Some reason"),
        (failing(4), "handler_error", "Some reason"),
    ] {
        let store = tempfile::tempdir().unwrap();
        let (handler, _events) = make_handler_with_server_config(
            IssueReportingConfig::default(),
            store.path().join("reports"),
            None,
            ServerConfig {
                eager_toolsets: true,
                kicad_cli: kicad_cli.display().to_string(),
                ..Default::default()
            },
        )
        .await;
        let (is_error, body) = call_tool(
            &handler,
            "list_net_lengths",
            json!({"board": board, "nets": ["ARCS"]}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains(part), "{body}");
        if kind == "plan_blocked" {
            assert_eq!(body["error"]["operation"], "list_net_lengths", "{body}");
        }
        if kind == "malformed_file" {
            assert_eq!(
                body["error"]["path"],
                copperpour_sexp::paths::display_path(&board),
                "{body}"
            );
        }
        let pending = handler.issue_reporter().list_pending();
        assert_eq!(
            pending.len(),
            usize::from(kind == "handler_error"),
            "{body}"
        );
    }
}

/// #1575: a saved board path `delete_graphics` cannot read as a board, and a
/// live graphic it cannot name for deletion, are expected refusals made before
/// anything is deleted, so with capture active they file no report.
#[tokio::test]
async fn delete_graphics_refusals_add_no_report() {
    use copperpour_ipc::builders::{any_type_name, board_segment, pack_any};
    use copperpour_ipc::proto::kiapi::common::{commands::GetItemsResponse, types};
    use copperpour_tool_api::test_support::board_mock::spawn_kicad_holding_board;

    let dir = tempfile::tempdir().unwrap();
    // A socket nothing listens on, so the saved board is what gets read.
    let (handler, events) = make_handler_with_server_config(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        ServerConfig {
            ipc_address: format!("ipc://{}", dir.path().join("no-kicad.sock").display()),
            eager_toolsets: true,
            ..Default::default()
        },
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);

    let missing = dir.path().join("missing.kicad_pcb");
    let (is_error, body) = call_tool(
        &handler,
        "delete_graphics",
        json!({"board": missing, "layer": "Edge.Cuts"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(
        body["message"],
        format!(
            "Nothing was deleted: board file not found: '{}'. Check the path and retry.",
            missing.display()
        ),
        "{body}"
    );
    assert!(!missing.exists());
    assert!(handler.issue_reporter().list_pending().is_empty());

    let folder = dir.path().join("project");
    std::fs::create_dir(&folder).unwrap();
    let (is_error, body) = call_tool(
        &handler,
        "delete_graphics",
        json!({"board": folder, "layer": "Edge.Cuts"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "board", "{body}");
    assert_eq!(
        body["message"],
        format!(
            "Nothing was deleted: expected a .kicad_pcb file, got a directory: '{}'. Pass the \
             board file and retry.",
            folder.display()
        ),
        "{body}"
    );
    assert!(handler.issue_reporter().list_pending().is_empty());

    let (is_error, body) = call_tool(
        &handler,
        "delete_graphics",
        json!({"board": "", "layer": "Edge.Cuts"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "board", "{body}");
    assert_eq!(
        body["message"],
        "Nothing was deleted: expected a .kicad_pcb file, got an empty path. Pass the board \
         file and retry.",
        "{body}"
    );
    assert!(handler.issue_reporter().list_pending().is_empty());

    let binary = dir.path().join("binary.kicad_pcb");
    let bytes = b"(kicad_pcb \xff)\n";
    std::fs::write(&binary, bytes).unwrap();
    let (is_error, body) = call_tool(
        &handler,
        "delete_graphics",
        json!({"board": binary, "layer": "Edge.Cuts"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert_eq!(body["error"]["path"], json!(binary.display().to_string()));
    assert_eq!(
        body["message"],
        format!(
            "Nothing was deleted: cannot read board '{}': stream did not contain valid UTF-8. \
             Restore a good copy of the board and retry.",
            binary.display()
        ),
        "{body}"
    );
    assert_eq!(std::fs::read(&binary).unwrap(), bytes);
    assert!(handler.issue_reporter().list_pending().is_empty());

    // KiCad lists a matching graphic without a KIID beside one it can name:
    // the refusal comes before DeleteItems, so neither is deleted.
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/specctra_two_resistors.kicad_pcb"),
        &board,
    )
    .unwrap();
    let before = std::fs::read_to_string(&board).unwrap();
    let mut named = board_segment("Edge.Cuts", 0.05, 0.0, 0.0, 10.0, 0.0);
    named.id = Some(types::Kiid {
        value: "named-edge".to_string(),
    });
    let shapes = vec![
        pack_any(&named, "kiapi.board.types.BoardGraphicShape"),
        pack_any(
            &board_segment("Edge.Cuts", 0.05, 10.0, 0.0, 10.0, 10.0),
            "kiapi.board.types.BoardGraphicShape",
        ),
    ];
    let deletes = Arc::new(Mutex::new(0));
    let seen = deletes.clone();
    let kicad = spawn_kicad_holding_board(&board, move |command| match any_type_name(command) {
        "kiapi.common.commands.GetItems" => Some(pack_any(
            &GetItemsResponse {
                header: None,
                status: types::ItemRequestStatus::IrsOk as i32,
                items: shapes.clone(),
            },
            "kiapi.common.commands.GetItemsResponse",
        )),
        "kiapi.common.commands.DeleteItems" => {
            *seen.lock().unwrap() += 1;
            None
        }
        _ => None,
    });
    let (live, live_events) = make_handler_with_server_config(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        ServerConfig {
            ipc_address: kicad.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        },
    )
    .await;
    let (is_error, body) = call_tool(
        &live,
        "delete_graphics",
        json!({"board": board, "layer": "Edge.Cuts"}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        body["message"],
        "The graphic deletion was not written: KiCad returned a line on Edge.Cuts with no \
         identifier, so it cannot be deleted; nothing was deleted. Delete it in KiCad, or \
         narrow the filter so it does not match. The board file was not modified.",
        "{body}"
    );
    assert_eq!(*deletes.lock().unwrap(), 0);
    assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    assert!(live.issue_reporter().list_pending().is_empty());

    assert!(events.lock().unwrap().is_empty());
    assert!(live_events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn report_issue_refuses_when_disabled_and_sends_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig {
            enabled: false,
            capture: false,
            automatic: false,
        },
        dir.path().to_path_buf(),
        None,
        None,
    )
    .await;

    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"category": "other", "summary": "should not send"}),
    )
    .await;
    assert!(is_err);
    assert_eq!(body["error"]["kind"], "invalid_configuration");
    assert_eq!(body["error"]["reason"], "issue_reporting_disabled");
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn scrubbing_strips_project_path_home_and_prior_tool_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let fake_project = PathBuf::from("/tmp/unique_project_root_94827/secret_board_name");
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().to_path_buf(),
        None,
        Some(fake_project.clone()),
    )
    .await;

    // Make a prior tool call carrying unique secret net & schematic names in its arguments.
    let _ = call_tool(
        &handler,
        "find_tools",
        json!({"query": "SECRET_NET_ALPHA_998877 /tmp/unique_project_root_94827/secret_board_name/main.kicad_sch"}),
    )
    .await;

    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({
            "category": "wrong_result",
            "summary": "Failed on /tmp/unique_project_root_94827/secret_board_name/main.kicad_sch",
            "tool": "find_tools",
            "actual": "Bad output for /tmp/unique_project_root_94827/secret_board_name/sheet2.kicad_sch at 10.20.30.40"
        }),
    )
    .await;
    assert!(!is_err, "{body}");

    let captured = events.lock().unwrap();
    assert_eq!(captured.len(), 1);
    let serialized = serde_json::to_string(&captured[0]).unwrap();
    assert!(
        !serialized.contains("unique_project_root_94827"),
        "project root leaked: {serialized}"
    );
    assert!(
        !serialized.contains("secret_board_name"),
        "board dir leaked: {serialized}"
    );
    assert!(
        !serialized.contains("main.kicad_sch"),
        "filename leaked: {serialized}"
    );
    assert!(
        !serialized.contains("sheet2.kicad_sch"),
        "filename leaked: {serialized}"
    );
    assert!(
        !serialized.contains("SECRET_NET_ALPHA_998877"),
        "prior tool args leaked: {serialized}"
    );
    assert!(
        !serialized.contains("10.20.30.40"),
        "IP leaked: {serialized}"
    );
    assert!(captured[0].server_name.is_none());
    assert!(captured[0].user.is_none());
    let expected_version = copperpour_core::guidance::build_version_label();
    assert_eq!(
        captured[0].release.as_deref(),
        Some(format!("copperpour@{expected_version}").as_str())
    );
}

#[tokio::test]
async fn pending_panic_surfaces_on_first_tool_call_and_sends_or_discards() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");
    let config_file = dir.path().join("config.toml");

    // Session 1: panic captured locally, nothing sent.
    let (handler1, events1) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        Some(config_file.clone()),
        None,
    )
    .await;
    let stored = handler1
        .issue_reporter()
        .capture_panic(
            "forced test panic",
            Some("crates/copperpour-core/src/tools/foo.rs:42:1"),
        )
        .expect("pending report stored");
    assert!(events1.lock().unwrap().is_empty());

    // Session 2: initialize does NOT bake pending_reports into static instructions.
    let (handler2, events2) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        Some(config_file.clone()),
        None,
    )
    .await;
    let init = call_initialize(&handler2).await;
    let instructions = init["instructions"].as_str().unwrap();
    assert!(
        !instructions.contains("pending_reports:"),
        "initialize must not embed static pending_reports: {instructions}"
    );

    // First tool call reads live pending reports from disk and attaches the notice.
    let (is_err, first_body) = call_tool(&handler2, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{first_body}");
    let notice = first_body
        .get("pending_reports")
        .expect("first tool call must attach pending_reports notice");
    let notice_text = notice.to_string();
    assert!(notice_text.contains(&stored.id), "{notice}");
    assert!(notice_text.contains("always_send"), "{notice}");
    assert!(notice_text.contains("never_ask"), "{notice}");

    // Second tool call in the same session does not repeat the notice.
    let (is_err, second_body) = call_tool(&handler2, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{second_body}");
    assert!(
        second_body.get("pending_reports").is_none(),
        "pending_reports must not repeat on subsequent tool calls: {second_body}"
    );

    // Send pending report + enable always_send.
    let (is_err, body) = call_tool(
        &handler2,
        "report_issue",
        json!({"pending_ids": [stored.id], "always_send": true}),
    )
    .await;
    assert!(!is_err, "{body}");
    assert_eq!(body["always_send_enabled"], true);
    assert_eq!(body["remaining_pending"], 0);
    assert_eq!(body["sent"].as_array().unwrap().len(), 1);
    let sent_event_id = body["sent"][0]["event_id"].as_str().unwrap().to_string();
    assert_eq!(body["already_sent"], json!([]));
    assert_eq!(body["already_discarded"], json!([]));
    assert_eq!(events2.lock().unwrap().len(), 1);
    assert!(handler2.issue_reporter().list_pending().is_empty());
    assert!(handler2.issue_reporter().effective_config().automatic);

    // Acting on the same stale ID again succeeds with already_sent instead of invalid_argument.
    let (is_err, repeat_body) = call_tool(
        &handler2,
        "report_issue",
        json!({"pending_ids": [stored.id]}),
    )
    .await;
    assert!(!is_err, "{repeat_body}");
    assert_eq!(repeat_body["sent"], json!([]));
    assert_eq!(
        repeat_body["already_sent"],
        json!([{"pending_id": stored.id, "event_id": sent_event_id}])
    );
    assert_eq!(repeat_body["already_discarded"], json!([]));
    assert_eq!(repeat_body["not_found_ids"], json!([]));
    assert_eq!(
        events2.lock().unwrap().len(),
        1,
        "already_sent must not resend to Sentry"
    );

    // Discarding an already-sent ID reports it in already_sent, not not_found_ids.
    let (is_err, discard_sent_body) = call_tool(
        &handler2,
        "discard_pending_reports",
        json!({"pending_ids": [stored.id]}),
    )
    .await;
    assert!(!is_err, "{discard_sent_body}");
    assert_eq!(discard_sent_body["discarded_ids"], json!([]));
    assert_eq!(
        discard_sent_body["already_sent"],
        json!([{"pending_id": stored.id, "event_id": sent_event_id}])
    );
    assert_eq!(discard_sent_body["not_found_ids"], json!([]));

    // Config file now has issue_reporting.automatic = true.
    let cfg_text = std::fs::read_to_string(&config_file).unwrap();
    assert!(cfg_text.contains("automatic = true"), "{cfg_text}");

    // Discard + never_ask flow.
    let (handler3, events3) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        Some(config_file.clone()),
        None,
    )
    .await;
    let stored2 = handler3
        .issue_reporter()
        .capture_panic(
            "second panic",
            Some("crates/copperpour-core/src/tools/bar.rs:99:1"),
        )
        .expect("stored");
    let (is_err, body) = call_tool(
        &handler3,
        "discard_pending_reports",
        json!({"pending_ids": [stored2.id], "never_ask": true}),
    )
    .await;
    assert!(!is_err, "{body}");
    assert_eq!(body["never_ask_enabled"], true);
    assert_eq!(body["remaining_count"], 0);
    assert_eq!(body["discarded_ids"], json!([stored2.id]));
    assert!(events3.lock().unwrap().is_empty(), "discard must not send");
    assert!(!handler3.issue_reporter().effective_config().capture);
    let cfg_text2 = std::fs::read_to_string(&config_file).unwrap();
    assert!(cfg_text2.contains("capture = false"), "{cfg_text2}");

    // Acting on a discarded ID via report_issue or discard_pending_reports succeeds with already_discarded.
    let (is_err, send_discarded) = call_tool(
        &handler3,
        "report_issue",
        json!({"pending_ids": [stored2.id]}),
    )
    .await;
    assert!(!is_err, "{send_discarded}");
    assert_eq!(send_discarded["sent"], json!([]));
    assert_eq!(send_discarded["already_sent"], json!([]));
    assert_eq!(send_discarded["already_discarded"], json!([stored2.id]));
    assert_eq!(send_discarded["not_found_ids"], json!([]));
    assert!(events3.lock().unwrap().is_empty());

    let (is_err, discard_again) = call_tool(
        &handler3,
        "discard_pending_reports",
        json!({"pending_ids": [stored2.id]}),
    )
    .await;
    assert!(!is_err, "{discard_again}");
    assert_eq!(discard_again["discarded_ids"], json!([]));
    assert_eq!(discard_again["already_discarded"], json!([stored2.id]));
    assert_eq!(discard_again["not_found_ids"], json!([]));
}

#[tokio::test]
async fn call_tool_policy_requires_allow_writes_for_issue_reporting_tools() {
    let dir = tempfile::tempdir().unwrap();
    let (handler, _events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().to_path_buf(),
        None,
        None,
    )
    .await;

    for target in ["report_issue", "discard_pending_reports"] {
        let (is_err, body) = call_tool(
            &handler,
            "call_tool",
            json!({"name": target, "arguments": {}}),
        )
        .await;
        assert!(
            is_err,
            "{target} must be refused through call_tool by default"
        );
        assert_eq!(body["error"]["kind"], "tool_not_permitted");
    }

    handler.allow_call_tool_writes();
    let (is_err, body) = call_tool(
        &handler,
        "call_tool",
        json!({
            "name": "report_issue",
            "arguments": {"category": "other", "summary": "via call_tool with writes allowed"}
        }),
    )
    .await;
    assert!(
        !is_err,
        "should succeed with call_tool_allow_writes: {body}"
    );
    assert_eq!(body["sent"], true);
}

#[tokio::test]
async fn handler_error_capture_attaches_pending_reports_at_most_once_per_session() {
    let dir = tempfile::tempdir().unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().to_path_buf(),
        None,
        None,
    )
    .await;

    // Directly invoke capture_tool_error twice in one session (simulating two
    // failing tool calls): first returns the notice, second returns None while
    // still deduplicating/updating the pending store.
    let first = handler.issue_reporter().capture_tool_error(
        "add_wire",
        "handler_error",
        "unexpected error in /tmp/secret_proj/a.kicad_sch",
        None,
        None,
        Vec::new(),
    );
    assert!(
        first.is_some(),
        "first runtime error must produce pending_reports notice"
    );
    let first_notice = first.unwrap();
    assert_eq!(first_notice["reports"].as_array().unwrap().len(), 1);
    assert!(
        !first_notice.to_string().contains("secret_proj"),
        "notice payload must be scrubbed: {first_notice}"
    );

    let second = handler.issue_reporter().capture_tool_error(
        "add_wire",
        "handler_error",
        "unexpected error in /tmp/secret_proj/a.kicad_sch",
        None,
        None,
        Vec::new(),
    );
    assert!(
        second.is_none(),
        "pending_reports question must not be repeated in the same session"
    );
    assert!(
        events.lock().unwrap().is_empty(),
        "default mode must not send"
    );
    let pending = handler.issue_reporter().list_pending();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].count, 2);
}

#[tokio::test]
async fn duplicate_pending_ids_send_once_and_capture_false_silences_notice() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");
    let config_file = dir.path().join("config.toml");

    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        Some(config_file.clone()),
        None,
    )
    .await;
    let stored = handler
        .issue_reporter()
        .capture_panic(
            "dup test",
            Some("crates/copperpour-core/src/tools/x.rs:7:1"),
        )
        .unwrap();

    // Initialize never embeds pending_reports.
    let init1 = call_initialize(&handler).await;
    assert!(
        !init1["instructions"]
            .as_str()
            .unwrap()
            .contains("pending_reports:")
    );

    // First tool call shows pending_reports; second tool call in same session does not.
    let (is_err, call1) = call_tool(&handler, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{call1}");
    assert!(call1.get("pending_reports").is_some(), "{call1}");
    let (is_err, call2) = call_tool(&handler, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{call2}");
    assert!(call2.get("pending_reports").is_none(), "{call2}");

    // Duplicate pending_ids must send once, not twice.
    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"pending_ids": [stored.id, stored.id]}),
    )
    .await;
    assert!(!is_err, "{body}");
    assert_eq!(events.lock().unwrap().len(), 1);

    // Unknown pending_ids returns invalid_argument.
    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"pending_ids": ["rep_does_not_exist"]}),
    )
    .await;
    assert!(is_err);
    assert_eq!(body["error"]["kind"], "invalid_argument");

    // Empty discard_pending_reports returns invalid_argument.
    let (is_err, body) = call_tool(&handler, "discard_pending_reports", json!({})).await;
    assert!(is_err);
    assert_eq!(body["error"]["kind"], "invalid_argument");

    // When capture = false, leftover pending reports on disk are NOT surfaced.
    let (handler_cap_off, _events_off) = make_handler(
        IssueReportingConfig {
            enabled: true,
            capture: false,
            automatic: false,
        },
        store_dir.clone(),
        Some(config_file),
        None,
    )
    .await;
    // Plant a report via handler (capture=true) then inspect via handler_cap_off.
    let _ = handler
        .issue_reporter()
        .capture_panic(
            "leftover",
            Some("crates/copperpour-core/src/tools/y.rs:8:1"),
        )
        .unwrap();
    let init_off = call_initialize(&handler_cap_off).await;
    assert!(
        !init_off["instructions"]
            .as_str()
            .unwrap()
            .contains("pending_reports:"),
        "capture=false must not surface pending_reports on initialize"
    );
    let (is_err, call_off) = call_tool(&handler_cap_off, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{call_off}");
    assert!(
        call_off.get("pending_reports").is_none(),
        "capture=false must not surface pending_reports on tool call"
    );

    // discard_pending_reports(all: true) clears all remaining reports.
    let (is_err, body) = call_tool(&handler, "discard_pending_reports", json!({"all": true})).await;
    assert!(!is_err, "{body}");
    assert_eq!(body["remaining_count"], 0);
}

#[tokio::test]
async fn automatic_mode_drains_pending_reports_on_initialize_and_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");

    // Session 1 (automatic=false): capture two reports locally.
    let (handler_manual, events_manual) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        None,
        None,
    )
    .await;
    let first = handler_manual
        .issue_reporter()
        .capture_panic(
            "auto drain on init",
            Some("crates/copperpour-core/src/tools/a.rs:10:1"),
        )
        .expect("stored");
    assert!(events_manual.lock().unwrap().is_empty());

    // Session 2 (automatic=true): initialize automatically sends and clears the pending report.
    let (handler_auto, events_auto) = make_handler(
        IssueReportingConfig {
            enabled: true,
            capture: true,
            automatic: true,
        },
        store_dir.clone(),
        None,
        None,
    )
    .await;
    let init = call_initialize(&handler_auto).await;
    assert!(
        !init["instructions"]
            .as_str()
            .unwrap()
            .contains("pending_reports:")
    );
    assert_eq!(events_auto.lock().unwrap().len(), 1);
    assert!(handler_auto.issue_reporter().list_pending().is_empty());

    // Subsequent tool call attaches no pending_reports notice.
    let (is_err, tool_body) = call_tool(&handler_auto, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{tool_body}");
    assert!(tool_body.get("pending_reports").is_none());

    // Acting on the auto-sent ID later succeeds with already_sent and its event_id.
    let (is_err, stale_body) = call_tool(
        &handler_auto,
        "report_issue",
        json!({"pending_ids": [first.id]}),
    )
    .await;
    assert!(!is_err, "{stale_body}");
    assert_eq!(stale_body["sent"], json!([]));
    let already_sent = stale_body["already_sent"].as_array().unwrap();
    assert_eq!(already_sent.len(), 1);
    assert_eq!(already_sent[0]["pending_id"], first.id);
    assert!(
        already_sent[0]["event_id"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert_eq!(events_auto.lock().unwrap().len(), 1);

    // If a new report arrives on disk later while automatic=true, a tool call drains it too.
    let second = handler_manual
        .issue_reporter()
        .capture_panic(
            "auto drain on tool call",
            Some("crates/copperpour-core/src/tools/b.rs:20:1"),
        )
        .expect("stored");
    let (is_err, tool_body2) = call_tool(&handler_auto, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{tool_body2}");
    assert!(tool_body2.get("pending_reports").is_none());
    assert_eq!(events_auto.lock().unwrap().len(), 2);
    assert!(handler_auto.issue_reporter().list_pending().is_empty());

    let (is_err, stale_body2) = call_tool(
        &handler_auto,
        "report_issue",
        json!({"pending_ids": [second.id]}),
    )
    .await;
    assert!(!is_err, "{stale_body2}");
    assert_eq!(stale_body2["already_sent"].as_array().unwrap().len(), 1);
    assert_eq!(stale_body2["already_sent"][0]["pending_id"], second.id);

    // When automatic=true but capture=false, pending reports on disk must NOT be drained.
    let third = handler_manual
        .issue_reporter()
        .capture_panic(
            "blocked by capture=false",
            Some("crates/copperpour-core/src/tools/c.rs:30:1"),
        )
        .expect("stored");
    let (handler_auto_no_capture, events_no_capture) = make_handler(
        IssueReportingConfig {
            enabled: true,
            capture: false,
            automatic: true,
        },
        store_dir.clone(),
        None,
        None,
    )
    .await;
    let _ = call_initialize(&handler_auto_no_capture).await;
    let (is_err, body_no_cap) =
        call_tool(&handler_auto_no_capture, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{body_no_cap}");
    assert!(body_no_cap.get("pending_reports").is_none());
    assert!(
        events_no_capture.lock().unwrap().is_empty(),
        "capture=false must not auto-send pending reports"
    );
    assert!(
        handler_manual
            .issue_reporter()
            .list_pending()
            .iter()
            .any(|r| r.id == third.id),
        "report must remain on disk when capture=false"
    );
}

#[tokio::test]
async fn automatic_drain_sends_once_when_report_remains_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");

    let (handler_manual, _events_manual) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        None,
        None,
    )
    .await;
    let stored = handler_manual
        .issue_reporter()
        .capture_panic(
            "persistent removal failure",
            Some("crates/copperpour-core/src/tools/drain_dedup.rs:12:1"),
        )
        .expect("stored");
    let report_path = store_dir.join(format!("{}.json", stored.id));
    let saved_json = std::fs::read_to_string(&report_path).expect("saved report json");

    let (handler_auto, events_auto) = make_handler(
        IssueReportingConfig {
            enabled: true,
            capture: true,
            automatic: true,
        },
        store_dir.clone(),
        None,
        None,
    )
    .await;

    // First drain via initialize sends the report once.
    let _ = call_initialize(&handler_auto).await;
    assert_eq!(events_auto.lock().unwrap().len(), 1);

    // Simulate a removal failure leaving the same report on disk, then trigger
    // another drain via a tool call: session_sent_signatures must prevent re-sending.
    std::fs::write(&report_path, saved_json).expect("restore pending report file");
    let (is_err, body) = call_tool(&handler_auto, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{body}");
    assert!(body.get("pending_reports").is_none());
    assert_eq!(
        events_auto.lock().unwrap().len(),
        1,
        "second drain must not re-send a signature already sent in this session"
    );
}

#[tokio::test]
async fn automatic_drain_skips_report_already_sent_by_report_issue() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");
    let config_file = dir.path().join("config.toml");

    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        Some(config_file),
        None,
    )
    .await;
    let stored = handler
        .issue_reporter()
        .capture_panic(
            "explicit send followed by drain",
            Some("crates/copperpour-core/src/tools/explicit_drain.rs:24:1"),
        )
        .expect("stored");
    let report_path = store_dir.join(format!("{}.json", stored.id));
    let saved_json = std::fs::read_to_string(&report_path).expect("saved report json");

    // Explicit send with always_send: true sends once and enables automatic mode.
    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"pending_ids": [stored.id], "always_send": true}),
    )
    .await;
    assert!(!is_err, "{body}");
    assert_eq!(body["sent"].as_array().unwrap().len(), 1);
    assert_eq!(body["always_send_enabled"], true);
    assert_eq!(events.lock().unwrap().len(), 1);

    // Simulate a removal failure leaving the same report on disk, then trigger
    // automatic drain via a tool call: session_sent_signatures must prevent re-sending.
    std::fs::write(&report_path, &saved_json).expect("restore pending report file");
    let (is_err, body) = call_tool(&handler, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{body}");
    assert!(body.get("pending_reports").is_none());
    assert_eq!(
        events.lock().unwrap().len(),
        1,
        "automatic drain must not re-send a report already sent by report_issue"
    );

    // An explicit report_issue call for the same pending file is still honored.
    let (is_err, body) = call_tool(
        &handler,
        "report_issue",
        json!({"pending_ids": [stored.id]}),
    )
    .await;
    assert!(!is_err, "{body}");
    assert_eq!(body["sent"].as_array().unwrap().len(), 1);
    assert_eq!(events.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn capture_tool_error_includes_prior_pending_reports_in_first_notice() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");

    let (handler, _events) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        None,
        None,
    )
    .await;
    let prior = handler
        .issue_reporter()
        .capture_panic(
            "prior panic",
            Some("crates/copperpour-core/src/tools/prior.rs:1:1"),
        )
        .expect("prior stored");

    let notice = handler
        .issue_reporter()
        .capture_tool_error("add_wire", "handler_error", "boom", None, None, Vec::new())
        .expect("first notice");
    let reports = notice["reports"].as_array().unwrap();
    assert_eq!(reports.len(), 2, "must include both prior and new report");
    assert!(reports.iter().any(|r| r["id"] == prior.id));
    assert!(
        reports
            .iter()
            .any(|r| r["payload"]["tool"].as_str() == Some("add_wire"))
    );
}

#[tokio::test]
async fn live_store_read_skips_notice_if_resolved_before_first_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");

    let (handler_a, _events_a) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        None,
        None,
    )
    .await;
    let stored = handler_a
        .issue_reporter()
        .capture_panic(
            "resolved elsewhere",
            Some("crates/copperpour-core/src/tools/c.rs:30:1"),
        )
        .expect("stored");

    // Session B initializes while the report is on disk, then Session A resolves it.
    let (handler_b, _events_b) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        None,
        None,
    )
    .await;
    let _ = call_initialize(&handler_b).await;

    let (is_err, _) = call_tool(
        &handler_a,
        "discard_pending_reports",
        json!({"pending_ids": [stored.id]}),
    )
    .await;
    assert!(!is_err);

    // Session B's first tool call reads the store live and attaches no stale notice.
    let (is_err, body) = call_tool(&handler_b, "get_active_toolsets", json!({})).await;
    assert!(!is_err, "{body}");
    assert!(
        body.get("pending_reports").is_none(),
        "already-resolved report must not surface on first tool call: {body}"
    );
}

#[tokio::test]
async fn report_issue_mixed_live_resolved_and_unknown_ids() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("pending");
    let config_file = dir.path().join("config.toml");

    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        store_dir.clone(),
        Some(config_file.clone()),
        None,
    )
    .await;
    let live = handler
        .issue_reporter()
        .capture_panic("live", Some("crates/copperpour-core/src/tools/m1.rs:1:1"))
        .unwrap();
    let to_send = handler
        .issue_reporter()
        .capture_panic("sent", Some("crates/copperpour-core/src/tools/m2.rs:2:1"))
        .unwrap();
    let to_discard = handler
        .issue_reporter()
        .capture_panic("disc", Some("crates/copperpour-core/src/tools/m3.rs:3:1"))
        .unwrap();

    let (is_err, first_send) = call_tool(
        &handler,
        "report_issue",
        json!({"pending_ids": [to_send.id]}),
    )
    .await;
    assert!(!is_err, "{first_send}");
    let first_event_id = first_send["sent"][0]["event_id"]
        .as_str()
        .unwrap()
        .to_string();

    let (is_err, _) = call_tool(
        &handler,
        "discard_pending_reports",
        json!({"pending_ids": [to_discard.id]}),
    )
    .await;
    assert!(!is_err);

    // Mixed call: live is sent, to_send is already_sent, to_discard is already_discarded,
    // unknown is not_found_ids.
    let (is_err, mixed) = call_tool(
        &handler,
        "report_issue",
        json!({
            "pending_ids": [live.id, to_send.id, to_discard.id, "rep_unknown"],
            "always_send": true
        }),
    )
    .await;
    assert!(!is_err, "{mixed}");
    assert_eq!(mixed["sent"].as_array().unwrap().len(), 1);
    assert_eq!(mixed["sent"][0]["pending_id"], live.id);
    assert_eq!(
        mixed["already_sent"],
        json!([{"pending_id": to_send.id, "event_id": first_event_id}])
    );
    assert_eq!(mixed["already_discarded"], json!([to_discard.id]));
    assert_eq!(mixed["not_found_ids"], json!(["rep_unknown"]));
    assert_eq!(mixed["always_send_enabled"], true);
    assert_eq!(mixed["remaining_pending"], 0);
    assert_eq!(events.lock().unwrap().len(), 2);
}

const WRITER_ROLE: &str = "COPPERPOUR_TEST_PENDING_STORE_ROLE";
const WRITER_DIR: &str = "COPPERPOUR_TEST_PENDING_STORE_DIR";
const CAPTURES: u32 = 100;

fn store_reporter(dir: PathBuf) -> IssueReporter {
    IssueReporter::with_overrides(
        IssueReportingConfig::default(),
        None,
        Some(dir),
        None,
        None,
        "stdio".to_string(),
        None,
    )
}

/// In a process started by `spawn_writer`, run `role` on its store and
/// return true.
fn as_store_writer(role: impl FnOnce(&str, PathBuf)) -> bool {
    let (Ok(name), Some(dir)) = (std::env::var(WRITER_ROLE), std::env::var_os(WRITER_DIR)) else {
        return false;
    };
    role(&name, PathBuf::from(dir));
    true
}

/// Run this test binary's `test` in another process as a `role` writer.
fn spawn_writer(test: &str, role: &str, dir: &std::path::Path) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test])
        .env(WRITER_ROLE, role)
        .env(WRITER_DIR, dir)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

fn capture(reporter: &IssueReporter) {
    assert!(
        reporter
            .capture_panic("boom", Some("src/x.rs:1:1"))
            .is_some()
    );
}

#[test]
fn pending_store_counts_every_capture_from_two_processes() {
    const TEST: &str = "issue_reporting::pending_store_counts_every_capture_from_two_processes";
    let is_writer = as_store_writer(|_, dir| {
        let reporter = store_reporter(dir);
        for _ in 0..CAPTURES {
            capture(&reporter);
        }
    });
    if is_writer {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let writers = [
        spawn_writer(TEST, "a", dir.path()),
        spawn_writer(TEST, "b", dir.path()),
    ];
    let statuses = writers.map(|mut writer| writer.wait().unwrap());
    assert!(statuses.iter().all(|s| s.success()), "{statuses:?}");
    let counts: Vec<u32> = store_reporter(dir.path().to_path_buf())
        .list_pending()
        .iter()
        .map(|r| r.count)
        .collect();
    assert_eq!(counts, [2 * CAPTURES]);
}

#[test]
fn a_discarded_pending_report_stays_discarded_while_another_process_captures() {
    const TEST: &str = "issue_reporting::a_discarded_pending_report_stays_discarded_while_another_process_captures";
    // Not a report: the store reads only `.json` files.
    const DISCARDS_DONE: &str = "discards-done";
    let is_writer = as_store_writer(|role, dir| {
        let reporter = store_reporter(dir.clone());
        if role == "capture" {
            while !dir.join(DISCARDS_DONE).exists() {
                capture(&reporter);
            }
            return;
        }
        let mut discarded = std::collections::HashSet::new();
        while discarded.len() < 20 {
            // Discard while the other process rewrites an existing report:
            // the store writes a temporary file, then renames it over the report.
            let names: Vec<String> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            if !names.iter().any(|n| n.ends_with(".tmp"))
                || !names.iter().any(|n| n.ends_with(".json"))
            {
                continue;
            }
            for id in reporter.store().unwrap().remove(&[], true).unwrap().0 {
                assert!(
                    discarded.insert(id.clone()),
                    "{id} came back after its discard"
                );
            }
        }
        std::fs::write(dir.join(DISCARDS_DONE), "").unwrap();
    });
    if is_writer {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let mut capturer = spawn_writer(TEST, "capture", dir.path());
    let mut discarder = spawn_writer(TEST, "discard", dir.path());
    let discarded = loop {
        if let Some(status) = discarder.try_wait().unwrap() {
            break status;
        }
        // The capturing process stops only once the discards are done.
        if capturer.try_wait().unwrap().is_some() && !dir.path().join(DISCARDS_DONE).exists() {
            discarder.kill().unwrap();
            discarder.wait().unwrap();
            panic!("the capturing process stopped first");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let done = dir.path().join(DISCARDS_DONE).exists();
    if !done {
        capturer.kill().unwrap();
    }
    let captured = capturer.wait().unwrap();
    assert!(discarded.success() && done, "{discarded}");
    assert!(captured.success());
}

#[tokio::test]
async fn set_footprint_rule_areas_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let footprint = dir.path().join("Part.kicad_mod");
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    std::fs::copy(
        fixtures.join("footprint_rule_areas_source_kicad10.kicad_mod"),
        &footprint,
    )
    .unwrap();
    let before = std::fs::read_to_string(&footprint).unwrap();
    let bad_utf8 = dir.path().join("BadUtf8.kicad_mod");
    std::fs::write(&bad_utf8, [0xff, 0xfe, 0x00, 0x28]).unwrap();
    let missing = dir.path().join("Missing.kicad_mod");

    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(
        &handler,
        "load_toolset",
        json!({"name": "footprint_editing"}),
    )
    .await;
    assert!(!is_error, "{body}");

    for (args, expected_kind) in [
        (
            json!({
                "footprint_path": footprint,
                "mode": "append",
                "rule_areas": [{"layers": ["NoSuchLayer"], "rect": {"x1": 0, "y1": 0, "x2": 1, "y2": 1}}]
            }),
            "invalid_argument",
        ),
        (
            json!({ "footprint_path": missing, "mode": "delete" }),
            "file_not_found",
        ),
        (
            json!({ "footprint_path": bad_utf8, "mode": "delete" }),
            "malformed_file",
        ),
        (
            json!({ "footprint_path": footprint, "mode": "delete", "item_id": "missing-id" }),
            "stale_target",
        ),
    ] {
        let (is_error, body) = call_tool(&handler, "set_footprint_rule_areas", args).await;
        assert!(is_error, "{expected_kind}: {body}");
        assert_eq!(body["error"]["kind"], expected_kind, "{body}");
        assert!(
            handler.issue_reporter().list_pending().is_empty(),
            "{expected_kind} must not capture a pending report"
        );
    }

    assert_eq!(std::fs::read_to_string(&footprint).unwrap(), before);
    assert!(events.lock().unwrap().is_empty());
}

/// #89: a template placed where its parts cannot fit inside the sheet's
/// drawing frame is an expected refusal, made before anything is written,
/// so with capture active it files no report.
#[tokio::test]
async fn apply_template_page_fit_refusal_adds_no_report() {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("pullups.kicad_sch");
    for (source, destination) in [
        ("template_wiring_kicad10.kicad_sch", &sheet),
        (
            "template_wiring_kicad10.kicad_pro",
            &sheet.with_extension("kicad_pro"),
        ),
    ] {
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures")
                .join(source),
            destination,
        )
        .unwrap();
    }
    let before = std::fs::read(&sheet).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": "templates"})).await;
    assert!(!is_error, "{body}");

    // By each edge of the A4 frame; the last fits with the template's own
    // net names, but a long mapped name needs more room for its label.
    for (x, y, mappings, edge) in [
        (20.32, 100.33, json!({}), "left edge"),
        (274.32, 100.33, json!({}), "right edge"),
        (100.33, 25.4, json!({}), "top edge"),
        (100.33, 182.88, json!({}), "bottom edge or title block"),
        (
            264.16,
            100.33,
            json!({"SDA": "I2C_EXTERNAL_SENSOR_SDA"}),
            "right edge",
        ),
    ] {
        let (is_error, body) = call_tool(
            &handler,
            "apply_template",
            json!({"schematic": sheet, "template_id": "i2c_pullups",
                "position_x": x, "position_y": y, "net_mappings": mappings}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], "apply_template", "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(
            message.starts_with("apply_template wrote nothing:")
                && message.contains(&format!(
                    "R3 (Device:R) would come too close to the frame's {edge}."
                )),
            "{body}"
        );
        // A larger page moves only the right and bottom edges.
        assert_eq!(
            message.contains("use a larger page"),
            !matches!(edge, "left edge" | "top edge"),
            "{body}"
        );
        assert_eq!(body["error"]["reasons"], json!([message]), "{body}");
        assert!(handler.issue_reporter().list_pending().is_empty(), "{body}");
        assert_eq!(std::fs::read(&sheet).unwrap(), before, "({x}, {y})");
    }
    assert!(events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn two_pin_power_symbol_refusal_names_explicit_lib_id() {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("schematic_wire_runs_mixed-power.kicad_sch");
    let before = include_str!("../fixtures/schematic_wire_runs_mixed-power.kicad_sch");
    std::fs::write(&sheet, before).unwrap();
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    for toolset in ["sch_wiring", "sch_batch"] {
        let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": toolset})).await;
        assert!(!is_error, "{body}");
    }

    let pin = json!({"reference": "R1", "pin_number": "2"});
    let mut single = pin.clone();
    single["stub_length"] = json!(0);
    for (tool, mut args, suffix) in [
        ("add_power_symbol", single, "; give x + y instead"),
        ("batch_add_power_symbol", json!({"pins": [pin]}), ""),
    ] {
        args["schematic"] = json!(sheet);
        args["lib_id"] = json!("Test:RAIL");
        args["power_net"] = json!("TWO_PIN_RAIL");
        let (is_error, body) = call_tool(&handler, tool, args).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
        assert_eq!(body["error"]["field"], "lib_id", "{tool}: {body}");
        assert_eq!(
            body["message"],
            format!(
                "Argument 'lib_id' is invalid: 'Test:RAIL' does not have exactly one pin{suffix}"
            )
        );
        assert_eq!(std::fs::read_to_string(&sheet).unwrap(), before);
        assert!(handler.issue_reporter().list_pending().is_empty());
    }
    assert!(events.lock().unwrap().is_empty());
}

/// Both power placers refuse a `lib_id` that is not a power symbol, and an
/// empty `power_net`, before writing (#854).
#[tokio::test]
async fn power_symbol_lib_id_refusals_add_no_report() {
    let dir = tempfile::tempdir().unwrap();
    // Apart from the nested project, which would otherwise claim it.
    let ecc83_dir = tempfile::tempdir().unwrap();
    let ecc83 = ecc83_dir.path().join("ecc83-pp.kicad_sch");
    std::fs::write(
        &ecc83,
        include_str!("../fixtures/ecc83_multiunit.kicad_sch"),
    )
    .unwrap();
    for (name, content) in [
        (
            "nested_pages.kicad_pro",
            include_str!("../fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"),
        ),
        (
            "nested_pages.kicad_sch",
            include_str!("../fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"),
        ),
        (
            "bank.kicad_sch",
            include_str!("../fixtures/annotate_nested_hierarchy/bank.kicad_sch"),
        ),
        (
            "cell.kicad_sch",
            include_str!("../fixtures/annotate_nested_hierarchy/cell.kicad_sch"),
        ),
    ] {
        std::fs::write(dir.path().join(name), content).unwrap();
    }
    let cell = dir.path().join("cell.kicad_sch");
    let (handler, events) = make_handler(
        IssueReportingConfig::default(),
        dir.path().join("reports"),
        None,
        None,
    )
    .await;
    let config = handler.issue_reporter().effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    for toolset in ["sch_wiring", "sch_batch"] {
        let (is_error, body) = call_tool(&handler, "load_toolset", json!({"name": toolset})).await;
        assert!(!is_error, "{body}");
    }

    let not_power = |lib_id: &str| {
        format!(
            "Argument 'lib_id' is invalid: '{lib_id}' is not a power symbol: \
             its definition has no (power) flag"
        )
    };
    const EMPTY_POWER_NET: &str =
        "Argument 'power_net' is invalid: \"\" is shorter than 1 character";
    let pins = json!([{"reference": "R6", "pin_number": "1"}]);
    for (tool, sheet, arguments, field, message) in [
        (
            "add_power_symbol",
            &ecc83,
            json!({"power_net": "GND", "lib_id": "ecc83-pp:R", "x": 25.4, "y": 25.4}),
            "lib_id",
            not_power("ecc83-pp:R"),
        ),
        (
            "batch_add_power_symbol",
            &cell,
            json!({"power_net": "+3V3", "lib_id": "Device:R", "pins": pins.clone()}),
            "lib_id",
            not_power("Device:R"),
        ),
        (
            "add_power_symbol",
            &ecc83,
            json!({"power_net": "", "lib_id": "ecc83-pp:GND", "x": 25.4, "y": 25.4}),
            "power_net",
            EMPTY_POWER_NET.to_string(),
        ),
        (
            "batch_add_power_symbol",
            &cell,
            json!({"power_net": "", "lib_id": "power:+3V3", "pins": pins.clone()}),
            "power_net",
            EMPTY_POWER_NET.to_string(),
        ),
    ] {
        let before = std::fs::read_to_string(sheet).unwrap();
        let mut arguments = arguments;
        arguments["schematic"] = json!(sheet);
        let (is_error, body) = call_tool(&handler, tool, arguments).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
        assert_eq!(body["error"]["field"], field, "{tool}: {body}");
        assert_eq!(body["message"], message, "{tool}: {body}");
        assert_eq!(std::fs::read_to_string(sheet).unwrap(), before, "{tool}");
        assert!(handler.issue_reporter().list_pending().is_empty());
    }
    assert!(events.lock().unwrap().is_empty());
}

/// #2020: a report keeps only a fingerprint, so `replace_board_outline` gives
/// each cause of an uncertain outcome its own, the same for every board. Look
/// a report's fingerprint up in this table.
#[tokio::test]
async fn outline_reports_name_their_cause() {
    use copperpour_ipc::builders::{any_type_name, pack_any};
    use copperpour_ipc::proto::kiapi::common::{commands, types};
    use copperpour_tool_api::test_support::{MockIpcServer, board_mock};
    use prost::Message;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A contour of `sides` lines, unlike any outline in the fixtures.
    fn polygon(sides: usize) -> Value {
        let corner = |n: usize| {
            let angle = std::f64::consts::TAU * (n % sides) as f64 / sides as f64;
            json!({"x": 400.0 + 20.0 * angle.cos(), "y": 400.0 + 20.0 * angle.sin()})
        };
        (0..sides)
            .map(|n| json!({"type": "line", "start": corner(n), "end": corner(n + 1)}))
            .collect()
    }

    /// A KiCad that acknowledges the write and still holds `text`, or, with
    /// `unreadable`, sends no board text once the commit has ended.
    fn kicad(board: &std::path::Path, text: String, unreadable: bool) -> MockIpcServer {
        fn reply(name: &str, message: impl Message) -> Option<prost_types::Any> {
            Some(pack_any(
                &message,
                &format!("kiapi.common.commands.{name}Response"),
            ))
        }
        let ended = AtomicBool::new(false);
        let ok = types::ItemRequestStatus::IrsOk as i32;
        let document = board_mock::board_document(&board.to_string_lossy());
        board_mock::spawn_kicad_holding_board(board, move |command| {
            match any_type_name(command).rsplit('.').next().unwrap() {
                "SaveDocumentToString" if unreadable && ended.load(Ordering::SeqCst) => {
                    reply("EndCommit", commands::EndCommitResponse {})
                }
                "SaveDocumentToString" => {
                    let contents = text.clone();
                    let saved = commands::SavedDocumentResponse {
                        document: Some(document.clone()),
                        contents,
                    };
                    reply("SavedDocument", saved)
                }
                "BeginCommit" => {
                    let id = Some(types::Kiid {
                        value: "commit".to_string(),
                    });
                    reply("BeginCommit", commands::BeginCommitResponse { id })
                }
                "DeleteItems" => {
                    let deleted = commands::DeleteItemsResponse {
                        status: ok,
                        ..Default::default()
                    };
                    reply("DeleteItems", deleted)
                }
                "CreateItems" => {
                    let asked = commands::CreateItems::decode(command.value.as_slice()).unwrap();
                    let code = commands::ItemStatusCode::IscOk as i32;
                    let status = Some(commands::ItemStatus {
                        code,
                        ..Default::default()
                    });
                    let created = commands::ItemCreationResult { status, item: None };
                    let created_items = vec![created; asked.items.len()];
                    let created = commands::CreateItemsResponse {
                        header: None,
                        status: ok,
                        created_items,
                    };
                    reply("CreateItems", created)
                }
                "EndCommit" => {
                    ended.store(true, Ordering::SeqCst);
                    reply("EndCommit", commands::EndCommitResponse {})
                }
                _ => None,
            }
        })
    }

    // (cause, whether KiCad holds the board, reason served, fingerprint)
    for (cause, live, reason, fingerprint) in [
        ("shape count", true, "Edge.Cuts holds", "da2611b343c6e096"),
        ("shape count", false, "Edge.Cuts holds", "da2611b343c6e096"),
        (
            "shape",
            true,
            "no Edge.Cuts shape read back",
            "af0fc780e71bc290",
        ),
        ("read", true, "could not be read back", "a6dc24faf5cb40b0"),
        ("file check", false, "file was replaced", "403b8782411f1ae5"),
    ] {
        // Two boards, and how many shapes the outline of each has.
        for (fixture, shapes) in [
            ("board_outline_kicad10.kicad_pcb", 8),
            ("specctra_two_resistors.kicad_pcb", 4),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join(fixture);
            let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
            let mut text = std::fs::read_to_string(fixtures.join(fixture)).unwrap();
            if !live && cause == "shape count" {
                // The tool draws before the last `)`, here outside the board.
                text.push_str("(tail)\n");
            }
            std::fs::write(&board, &text).unwrap();
            let kicad = live.then(|| kicad(&board, text, cause == "read"));
            let no_kicad = format!("ipc://{}", dir.path().join("no-kicad.sock").display());
            let server = ServerConfig {
                ipc_address: kicad
                    .as_ref()
                    .map_or(no_kicad, |kicad| kicad.address().into()),
                eager_toolsets: true,
                ..Default::default()
            };
            let store = dir.path().join("reports");
            let config = IssueReportingConfig::default();
            let (handler, events) =
                make_handler_with_server_config(config, store.clone(), None, server).await;

            let tool = "replace_board_outline";
            let sides = if cause == "shape" { shapes } else { shapes + 1 };
            let mut arguments = json!({"board": board, "contours": [polygon(sides)]});
            let (is_error, plan) = call_tool(&handler, tool, arguments.clone()).await;
            assert!(!is_error, "{cause}: {plan}");
            arguments["dry_run"] = json!(false);
            arguments["expected_plan_revision"] = plan["plan_revision"].clone();
            if cause == "file check" {
                copperpour_sexp::writer::test_hooks::fail_directory_sync_after_replace(&board);
            }
            let (is_error, body) = call_tool(&handler, tool, arguments).await;
            let kind = "mutation_outcome_uncertain";
            assert!(is_error && body["error"]["kind"] == kind, "{cause}: {body}");
            let message = body["message"].as_str().unwrap();
            assert!(
                message.contains(reason) && message.contains(fixture),
                "{body}"
            );

            let pending = handler.issue_reporter().list_pending();
            assert_eq!(pending.len(), 1, "{cause}: {pending:?}");
            assert_eq!(
                pending[0].signature,
                format!("{kind}:{tool}:{fingerprint}"),
                "{cause}"
            );
            let report = store.join(format!("{}.json", pending[0].id));
            let report = std::fs::read_to_string(report).unwrap();
            let served = body["error"]["reason"].as_str().unwrap();
            for private in [served, reason, fixture, "Edge.Cuts", "400000000"] {
                assert!(!report.contains(private), "{cause}: {private} in {report}");
            }
            assert!(events.lock().unwrap().is_empty());
        }
    }
}

#[cfg(feature = "jlcpcb")]
#[tokio::test]
async fn download_jlcpcb_database_refusals_do_not_capture_and_unexpected_errors_do() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("existing_dir");
    std::fs::create_dir(&folder).unwrap();
    let blocking_file = dir.path().join("not_a_dir");
    std::fs::write(&blocking_file, "x").unwrap();
    let blocked = blocking_file.join("jlcpcb.db");

    let store = dir.path().join("reports");
    let (handler, events) = make_handler_with_server_config(
        IssueReportingConfig::default(),
        store.clone(),
        None,
        ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        },
    )
    .await;

    for (args, expected_kind) in [
        (json!({ "output_path": folder }), "invalid_argument"),
        (json!({ "output_path": blocked }), "invalid_argument"),
    ] {
        let (is_error, body) = call_tool(&handler, "download_jlcpcb_database", args).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], expected_kind, "{body}");
    }
    assert!(
        handler.issue_reporter().list_pending().is_empty(),
        "expected refusals must not capture pending reports"
    );

    let cfg_store = dir.path().join("cfg_reports");
    let (cfg_handler, _) = make_handler_with_server_config(
        IssueReportingConfig::default(),
        cfg_store,
        None,
        ServerConfig {
            jlcpcb_db_path: Some(blocked),
            eager_toolsets: true,
            ..Default::default()
        },
    )
    .await;
    let (is_error, body) = call_tool(&cfg_handler, "download_jlcpcb_database", json!({})).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(cfg_handler.issue_reporter().list_pending().is_empty());

    #[cfg(unix)]
    {
        let loop_link = dir.path().join("loop");
        std::os::unix::fs::symlink(&loop_link, &loop_link).unwrap();
        let (is_error, body) = call_tool(
            &handler,
            "download_jlcpcb_database",
            json!({ "output_path": loop_link.join("jlcpcb.db") }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        let pending = handler.issue_reporter().list_pending();
        assert_eq!(pending.len(), 1, "{pending:?}");
        assert!(
            pending[0]
                .signature
                .starts_with("handler_error:download_jlcpcb_database:"),
            "{pending:?}"
        );
    }

    assert!(events.lock().unwrap().is_empty());
}
