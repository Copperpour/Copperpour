//! Shared test helpers for `copperpour-tool-api` and downstream tool crates
//! (enabled via the dev-only `test-support` feature).

use crate::hooks::IssueReportingHook;
use crate::mcp::handler::McpHandler;
use crate::observability::CallRecord;
use crate::router::{DynamicCatalogue, ToolRouter, ToolsetMeta};
use crate::tools::{ServerConfig, ToolContext, ToolDef};
use copperpour_ipc::proto::kiapi;
use prost::Message;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

pub fn test_ctx() -> ToolContext {
    ctx_talking_to("")
}

pub fn test_ctx_arc() -> Arc<ToolContext> {
    Arc::new(test_ctx())
}

/// Points `KICAD_CONFIG_HOME` at a directory that does not exist, so that
/// no test of this binary reads the user's KiCad profile after this call.
pub fn without_kicad_profile() {
    use crate::tools::KICAD_ENV_LOCK;
    static NO_PROFILE: std::sync::Once = std::sync::Once::new();
    NO_PROFILE.call_once(|| {
        let _env = KICAD_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nowhere = tempfile::tempdir().unwrap().path().join("kicad");
        // SAFETY: serialized by `KICAD_ENV_LOCK`.
        unsafe { std::env::set_var("KICAD_CONFIG_HOME", nowhere) };
    });
}

/// An empty address selects the offline path.
pub fn ctx_talking_to(address: impl Into<String>) -> ToolContext {
    ToolContext::new(
        board_mock::mock_board_config(address.into()),
        Arc::new(ToolRouter::empty()),
    )
}

/// A tool crate's catalogue, built once per test binary. Building it compiles
/// every tool's input schema, too slow to repeat in each test (#2143).
pub type SharedCatalogue = LazyLock<Arc<DynamicCatalogue>>;

/// Build the value of a [`SharedCatalogue`].
pub fn catalogue_of(
    entries: Vec<(ToolsetMeta, Vec<ToolDef>)>,
    starter_kit: Vec<&'static str>,
) -> Arc<DynamicCatalogue> {
    let catalogue = DynamicCatalogue::from_toolsets(entries, starter_kit);
    Arc::new(catalogue.expect("the test catalogue is valid"))
}

/// Build a standalone handler without changing the catalogue's starter kit.
/// Each handler has its own router, so loaded toolsets are not shared.
pub async fn served_handler(
    config: ServerConfig,
    catalogue: &'static SharedCatalogue,
) -> anyhow::Result<McpHandler> {
    let catalogue: Arc<DynamicCatalogue> = Arc::clone(catalogue);
    let router = Arc::new(ToolRouter::from_catalogue(catalogue));
    McpHandler::with_hooks(
        ToolContext::new(config, router),
        Arc::new(crate::hooks::NoopServerHooks),
    )
    .await
}

#[cfg(unix)]
pub fn write_executable_script(path: &Path, script: impl AsRef<str>) {
    crate::write_executable_script::write_executable_script(path, script);
}

/// Invoke `tool` through served `tools/call` on an [`McpHandler`],
/// asserting that tool failures surface as MCP `CallToolResult`s rather than
/// JSON-RPC protocol errors.
pub async fn served_call(
    handler: &McpHandler,
    tool: &str,
    arguments: Value,
) -> crate::mcp::protocol::CallToolResult {
    let response = handler
        .handle_message(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    assert!(response.error.is_none(), "tool errors are MCP results");
    serde_json::from_value(response.result.expect("a result"))
        .expect("result uses the advertised MCP shape")
}

/// Extract the first text payload from a [`crate::mcp::protocol::CallToolResult`].
pub fn result_text(result: &crate::mcp::protocol::CallToolResult) -> &str {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
        other => panic!("expected text content, got {other:?}"),
    }
}

pub use result_text as text_of;

pub fn result_json(result: &crate::mcp::protocol::CallToolResult) -> Value {
    let text = result_text(result);
    serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}"))
}

pub fn ok_json(result: &crate::mcp::protocol::CallToolResult) -> Value {
    assert!(!result.is_error, "{}", result_text(result));
    result_json(result)
}

pub fn temp_file(
    name: impl AsRef<Path>,
    content: impl AsRef<[u8]>,
) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

/// `sheet` with the second placed unit of its `U1` under the free `U2`, so a
/// rename back joins a designator other placements hold.
pub fn with_a_unit_apart(sheet: &str) -> String {
    let (start, end) = crate::tools::find_all_symbol_instance_blocks(sheet, "U1")[1];
    let apart = sheet[start..end].replace("\"U1\"", "\"U2\"");
    format!("{}{apart}{}", &sheet[..start], &sheet[end..])
}

/// Root directory holding the shared KiCad test fixtures
/// (`crates/copperpour-core/tests/fixtures`).
pub fn core_fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour-core/tests/fixtures")
}

/// Resolve a relative path under `crates/copperpour-core/tests/fixtures`.
pub fn core_fixture(rel: impl AsRef<Path>) -> PathBuf {
    core_fixtures_dir().join(rel)
}

pub use core_fixture as fixture_path;

pub fn read_fixture(rel: impl AsRef<Path>) -> String {
    let path = fixture_path(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// `sheet` with a second, much larger body style in each library symbol. No
/// placed symbol selects it, so KiCad draws the sheet as before.
pub fn with_unplaced_body_style(sheet: &str) -> String {
    let mut parts = sheet.split("(symbol \"");
    let mut out = parts.next().unwrap().to_owned();
    for part in parts {
        let (name, rest) = part.split_once('"').unwrap();
        out += &format!("(symbol \"{name}\"");
        // Only library symbols have a name with a library in it.
        if let Some((_, name)) = name.split_once(':') {
            out += &format!(
                "(symbol \"{name}_1_2\" (rectangle (start -20 20) (end 20 -20)
                    (stroke (width 0) (type default)) (fill (type none))))"
            );
        }
        out += rest;
    }
    assert_ne!(out, sheet);
    out
}

/// Copy the KiCad `project_ownership` complex-hierarchy fixture into `directory`,
/// returning `(root_schematic, child_schematic)`.
pub fn native_project(directory: &Path) -> (PathBuf, PathBuf) {
    std::fs::create_dir_all(directory).unwrap();
    for name in [
        "complex_hierarchy.kicad_pro",
        "complex_hierarchy.kicad_sch",
        "ampli_ht.kicad_sch",
    ] {
        let src = core_fixture(Path::new("project_ownership").join(name));
        let bytes = std::fs::read(&src)
            .unwrap_or_else(|err| panic!("failed to read fixture {}: {err}", src.display()));
        std::fs::write(directory.join(name), bytes).unwrap();
    }
    (
        directory.join("complex_hierarchy.kicad_sch"),
        directory.join("ampli_ht.kicad_sch"),
    )
}

/// Copy the `shared_sheet_kicad10` projects `alpha` and `beta` into
/// `directory`, returning the sheet both place.
pub fn shared_sheet_project(directory: &Path) -> PathBuf {
    std::fs::create_dir_all(directory).unwrap();
    for name in [
        "alpha.kicad_pro",
        "alpha.kicad_sch",
        "beta.kicad_pro",
        "beta.kicad_sch",
        "shared.kicad_sch",
    ] {
        let source = read_fixture(Path::new("shared_sheet_kicad10").join(name));
        std::fs::write(directory.join(name), source).unwrap();
    }
    directory.join("shared.kicad_sch")
}

/// Copy [`native_project`] and move its child sheet into `sheets/deep/`,
/// returning `(root_schematic, nested_child_schematic)`.
pub fn native_deep_project(directory: &Path) -> (PathBuf, PathBuf) {
    let (root, child) = native_project(directory);
    let nested = directory.join("sheets/deep/ampli_ht.kicad_sch");
    std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
    std::fs::rename(child, &nested).unwrap();
    let content = std::fs::read_to_string(&root).unwrap();
    assert_eq!(content.matches("\"ampli_ht.kicad_sch\"").count(), 2);
    std::fs::write(
        &root,
        content.replace(
            "\"ampli_ht.kicad_sch\"",
            "\"sheets/deep/ampli_ht.kicad_sch\"",
        ),
    )
    .unwrap();
    (root, nested)
}

/// Copy the KiCad `annotate_nested_hierarchy` fixture into `directory` and
/// return it. Its root places `bank` on page 2 and again on page 10, each with
/// two `cell` sheets below.
pub fn nested_pages_project(directory: &Path) -> PathBuf {
    for name in [
        "nested_pages.kicad_pro",
        "nested_pages.kicad_sch",
        "bank.kicad_sch",
        "cell.kicad_sch",
    ] {
        let source = core_fixture(Path::new("annotate_nested_hierarchy").join(name));
        std::fs::write(directory.join(name), std::fs::read(source).unwrap()).unwrap();
    }
    directory.to_path_buf()
}

/// A fake kicad-cli that treats [`nested_pages_project`] as 11.0.0-rc1 was
/// measured to: a sheet is refused with exit 3 and a message naming it (here
/// the German one), a file it cannot load (here one holding `unloadable`) with
/// the second line alone, and `--pages` picks the root's pages. An SVG or PDF
/// holds the pages plotted. `<cli>.calls` lists each input and its pages.
#[cfg(unix)]
pub fn kicad_11_cli(directory: &Path) -> PathBuf {
    let script = r##"#!/bin/sh
prev=; out=; pages=all
for arg in "$@"; do
  case "$prev" in --output) out=$arg ;; --pages) pages=$arg ;; esac
  prev=$arg
done
echo "$(basename "$prev") $pages" >> "$0.calls"
if [ "$(basename "$prev")" != nested_pages.kicad_sch ]; then
  grep -q unloadable "$prev" || echo "Stromlaufplan \"$prev\" ist ein hierarchisch untergeordnetes Schaltplanblatt; Laden Sie seinen Stammschaltplan." >&2
  echo "Konnte Schaltplan nicht laden" >&2
  exit 3
fi
[ "$3" = svg ] || { echo "pages $pages" > "$out"; exit 0; }
for sheet in 1: 2:-south 3:-south-east 4:-south-west 10:-north 11:-north-west 12:-north-east; do
  page=${sheet%%:*}
  case ",$pages," in *,all,*|*,$page,*) ;; *) continue ;; esac
  echo "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 80\"><text opacity=\"0\">page $page</text></svg>" > "$out/nested_pages${sheet#*:}.svg"
done
"##;
    crate::tools::cli::test_support::write_script(directory, "kicad-11-cli", script, "")
}

/// The calls [`kicad_11_cli`] has taken.
#[cfg(unix)]
pub fn kicad_11_calls(cli: &Path) -> Vec<String> {
    std::fs::read_to_string(cli.with_extension("calls"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// `dir` as Copperpour spells a path it derived from a file under it: resolved,
/// so a symlink or an 8.3 short name such as `RUNNER~1` in `%TEMP%` is expanded,
/// and without Windows' `\\?\` prefix (#598).
pub fn resolved_dir(dir: &Path) -> PathBuf {
    let resolved = dir.canonicalize().unwrap();
    let text = resolved.to_str().unwrap();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
}

/// An older journal whose second target receives an external save during replay.
pub fn arm_late_save_during_recovery(dir: &Path) -> PathBuf {
    let journal = write_recovery_journal(dir, "before");
    copperpour_sexp::writer::test_hooks::save_before_final_check(&dir.join("b.txt"), "external");
    journal
}

pub fn write_recovery_journal(dir: &Path, second_on_disk: &str) -> PathBuf {
    let journal = dir.join(".copperpour-transaction-interrupted.json");
    let contents = serde_json::json!({
        "version": 1, "id": "interrupted",
        "entries": [
            {"path": "a.txt", "expected": "before", "replacement": "after"},
            {"path": "b.txt", "expected": "before", "replacement": "after"}
        ]
    });
    std::fs::write(dir.join("a.txt"), "before").unwrap();
    std::fs::write(dir.join("b.txt"), second_on_disk).unwrap();
    std::fs::write(&journal, contents.to_string()).unwrap();
    journal
}

pub fn assert_recovery_targets(dir: &Path, first_applied: bool) {
    let first = if first_applied { "after" } else { "before" };
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), first);
    assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"external");
}

/// One tool failure captured by [`RecordingCaptureSink`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedToolFailure {
    pub tool: String,
    pub error_kind: String,
    pub message: String,
}

/// In-memory [`IssueReportingHook`] for area tool crates' served tests,
/// letting refusal and uncertainty tests assert capture policy without
/// depending on `sentry` or `copperpour-core`.
#[derive(Debug, Default)]
pub struct RecordingCaptureSink {
    captured: Mutex<Vec<CapturedToolFailure>>,
}

impl RecordingCaptureSink {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn install(handler: &McpHandler) -> Arc<Self> {
        let sink = Self::new();
        assert!(
            handler.context().failure_capture.set(sink.clone()).is_ok(),
            "reporting hook already installed"
        );
        sink
    }

    pub fn captured(&self) -> Vec<CapturedToolFailure> {
        self.captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl IssueReportingHook for RecordingCaptureSink {
    fn capture_tool_error(
        &self,
        _ctx: &ToolContext,
        tool: &str,
        error_kind: &str,
        message: &str,
        _recent_calls: &[CallRecord],
    ) -> Option<Value> {
        self.captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(CapturedToolFailure {
                tool: tool.to_string(),
                error_kind: error_kind.to_string(),
                message: message.to_string(),
            });
        None
    }
}

/// `source` with the symbol `old` named `new`, and every symbol whose name
/// starts with `old_` and a digit, as its unit blocks are (`old_<unit>_<body style>`).
pub fn spelled(source: &str, old: &str, new: &str) -> String {
    (0..10).fold(
        source.replace(
            &format!("(symbol \"{old}\"\n"),
            &format!("(symbol \"{new}\"\n"),
        ),
        |text, unit| {
            text.replace(
                &format!("(symbol \"{old}_{unit}"),
                &format!("(symbol \"{new}_{unit}"),
            )
        },
    )
}

/// An already-listening in-process KiCad IPC double.
pub struct MockIpcServer {
    address: String,
    control: nng::Socket,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl MockIpcServer {
    pub fn spawn(
        purpose: &str,
        respond: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
    ) -> Self {
        static NEXT_SERVER: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT_SERVER.fetch_add(1, Ordering::Relaxed);
        Self::spawn_at(
            format!(
                "inproc://copperpour-core-{}-{sequence}-{purpose}",
                std::process::id()
            ),
            respond,
        )
    }

    pub fn not_ready(purpose: &str) -> Self {
        Self::spawn(purpose, |_| kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsNotReady as i32,
                error_message: "KiCad is not ready".to_string(),
            }),
            header: None,
            message: None,
        })
    }

    pub fn spawn_at(
        address: String,
        respond: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
    ) -> Self {
        Self::spawn_at_with_optional_reply(address, move |request| Some(respond(request)))
    }

    pub fn spawn_at_with_optional_reply(
        address: String,
        respond: impl Fn(kiapi::common::ApiRequest) -> Option<kiapi::common::ApiResponse>
        + Send
        + 'static,
    ) -> Self {
        Self::spawn_at_raw(address, move |request| {
            respond(request).map(|response| response.encode_to_vec())
        })
    }

    pub fn spawn_at_raw(
        address: String,
        respond: impl Fn(kiapi::common::ApiRequest) -> Option<Vec<u8>> + Send + 'static,
    ) -> Self {
        let socket = nng::Socket::new(nng::Protocol::Rep0).expect("mock rep socket");
        socket.listen(&address).expect("mock listen");

        let control = socket.clone();
        let worker = std::thread::spawn(move || {
            while let Ok(message) = socket.recv() {
                let Ok(request) = kiapi::common::ApiRequest::decode(message.as_slice()) else {
                    break;
                };
                let Some(response) = respond(request) else {
                    socket.close();
                    break;
                };
                let output = nng::Message::from(response.as_slice());
                if socket.send(output).is_err() {
                    break;
                }
            }
        });

        Self {
            address,
            control,
            worker: Some(worker),
        }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// Make the client judge this server's reply to one `command` late, after
    /// `skip` earlier ones, without waiting for the 30 s receive timeout.
    pub fn make_reply_late(&self, command: &str, skip: usize) {
        copperpour_ipc::client::test_hooks::make_reply_late(&self.address, command, skip);
    }
}

impl Drop for MockIpcServer {
    fn drop(&mut self) {
        self.control.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub mod board_mock {
    //! Shared scaffolding for this module's tests: a `ToolContext` pointed at a
    //! given IPC address, and a mock KiCad that answers `GetOpenDocuments` with
    //! one board and delegates every other command to the test.
    use super::ServerConfig;
    use crate::test_support::MockIpcServer;
    use copperpour_ipc::proto::kiapi;

    pub use super::ctx_talking_to;

    pub fn mock_board_config(address: String) -> ServerConfig {
        ServerConfig {
            ipc_address: address,
            ..Default::default()
        }
    }

    /// A rep0 endpoint playing a KiCad that holds `board` open. `respond`
    /// answers the commands the test cares about and returns `None` for the
    /// rest; the socket, the envelope, and the `GetOpenDocuments` answer are
    /// handled here so each test only writes its own command arms.
    pub fn spawn_kicad_holding_board(
        board: &std::path::Path,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        spawn_kicad_holding_boards(&[board], respond)
    }

    /// What KiCad 10.0.5 answers `GetItems` with for a class it will not list
    /// on a board (tables and generators among them), measured 2026-10-03.
    pub const KICAD_CLASS_REFUSAL: &str =
        "none of the requested types are valid for a Board object";

    /// As [`spawn_kicad_holding_board`], refusing `GetItems` for each class in
    /// `refused` with `AS_BAD_REQUEST` and [`KICAD_CLASS_REFUSAL`], as KiCad
    /// 10.0.5 refuses tables and generators.
    pub fn spawn_kicad_holding_board_refusing(
        board: &std::path::Path,
        refused: Vec<kiapi::common::types::KiCadObjectType>,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        spawn_kicad_holding_board_with_reply_override(board, refused, |_| None, respond)
    }

    /// Also let a test replace the IPC envelope for selected commands.
    pub fn spawn_kicad_holding_board_with_reply_override(
        board: &std::path::Path,
        refused: Vec<kiapi::common::types::KiCadObjectType>,
        override_reply: impl Fn(&prost_types::Any) -> Option<kiapi::common::ApiResponse>
        + Send
        + 'static,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        use prost::Message;
        let documents = vec![board_document(&board.to_string_lossy())];
        MockIpcServer::spawn("board-refusing-classes", move |request| {
            let command = request.message.expect("a command");
            let reply = |status: kiapi::common::ApiStatusCode, error: &str, message| {
                kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: status as i32,
                        error_message: error.to_string(),
                    }),
                    header: None,
                    message,
                }
            };
            if let Some(response) = override_reply(&command) {
                return response;
            }
            if command.type_url.ends_with("GetOpenDocuments") {
                return reply(
                    kiapi::common::ApiStatusCode::AsOk,
                    "",
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::GetOpenDocumentsResponse {
                            documents: documents.clone(),
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    )),
                );
            }
            if command.type_url.ends_with("GetItems") {
                let asked = kiapi::common::commands::GetItems::decode(command.value.as_slice())
                    .expect("GetItems request");
                if refused
                    .iter()
                    .any(|kind| asked.types.contains(&(*kind as i32)))
                {
                    return reply(
                        kiapi::common::ApiStatusCode::AsBadRequest,
                        KICAD_CLASS_REFUSAL,
                        None,
                    );
                }
            }
            reply(
                kiapi::common::ApiStatusCode::AsOk,
                "",
                respond(&command)
                    .or_else(|| empty_saved_board(&command))
                    .or_else(|| kicad_version(&command, 10)),
            )
        })
    }

    /// The board text [`empty_saved_board`] answers with.
    pub const EMPTY_SAVED_BOARD: &str =
        "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n)\n";

    /// KiCad's answer to a `SaveDocumentToString` the test left unanswered: a
    /// board with nothing on it. A tool that reads the board text before it
    /// edits a footprint (the groups a footprint owns, #701) then finds
    /// nothing to refuse; a test about that read answers it itself.
    pub fn empty_saved_board(command: &prost_types::Any) -> Option<prost_types::Any> {
        use prost::Message;
        if !command.type_url.ends_with("SaveDocumentToString") {
            return None;
        }
        let request =
            kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice())
                .expect("SaveDocumentToString request");
        Some(copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::SavedDocumentResponse {
                document: request.document,
                contents: EMPTY_SAVED_BOARD.to_string(),
            },
            "kiapi.common.commands.SavedDocumentResponse",
        ))
    }

    /// KiCad `major`.0.0's answer to a `GetVersion`.
    pub fn kicad_version(command: &prost_types::Any, major: u32) -> Option<prost_types::Any> {
        command.type_url.ends_with("GetVersion").then(|| {
            copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetVersionResponse {
                    version: Some(kiapi::common::types::KiCadVersion {
                        major,
                        full_version: format!("{major}.0.0"),
                        ..Default::default()
                    }),
                },
                "kiapi.common.commands.GetVersionResponse",
            )
        })
    }

    /// As [`spawn_kicad_holding_board`], for the two answers that are not
    /// "the board you asked about": some other project, and nothing at all.
    pub fn spawn_kicad_holding_boards(
        boards: &[&std::path::Path],
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        spawn_kicad_reporting_documents(
            boards
                .iter()
                .map(|board| board_document(&board.to_string_lossy()))
                .collect(),
            respond,
        )
    }

    /// KiCad's answer to a `GetBoundingBox` request: one box for each KIID the
    /// request names, in its order, and nothing else. An empty request gets an
    /// empty answer, which is what KiCad 10.0.5 does on every board and why an
    /// empty request can never measure one (#688). `box_of` gives each KIID's
    /// box as `(x, y, width, height)` in millimetres.
    pub fn kicad_bounding_boxes(
        command: &prost_types::Any,
        box_of: impl Fn(&str) -> (f64, f64, f64, f64),
    ) -> prost_types::Any {
        use prost::Message;
        let request = kiapi::common::commands::GetBoundingBox::decode(command.value.as_slice())
            .expect("GetBoundingBox request");
        let boxes = request
            .items
            .iter()
            .map(|id| {
                let (x, y, w, h) = box_of(&id.value);
                kiapi::common::types::Box2 {
                    position: Some(copperpour_ipc::builders::vec2(x, y)),
                    size: Some(copperpour_ipc::builders::vec2(w, h)),
                }
            })
            .collect();
        copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::GetBoundingBoxResponse {
                items: request.items,
                boxes,
            },
            "kiapi.common.commands.GetBoundingBoxResponse",
        )
    }

    /// KiCad's answers to the copper check's other reads, beside `GetItems`, on a
    /// two-layer board: every via has copper on both layers, and every footprint
    /// lies far from the planned copper. `None` for any other command.
    pub fn copper_check_reads(command: &prost_types::Any) -> Option<prost_types::Any> {
        use copperpour_ipc::builders::pack_any;
        use kiapi::board::commands;
        use prost::Message;
        let url = command.type_url.as_str();
        if url.ends_with("GetBoardEnabledLayers") {
            use kiapi::board::types::BoardLayer;
            return Some(pack_any(
                &commands::BoardEnabledLayersResponse {
                    copper_layer_count: 2,
                    layers: vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32],
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            ));
        }
        if url.ends_with("GetBoundingBox") {
            return Some(kicad_bounding_boxes(command, |_| {
                (-999.0, -999.0, 1.0, 1.0)
            }));
        }
        if url.ends_with("CheckPadstackPresenceOnLayers") {
            let asked =
                commands::CheckPadstackPresenceOnLayers::decode(command.value.as_slice()).unwrap();
            let entries = asked
                .items
                .iter()
                .flat_map(|item| {
                    asked
                        .layers
                        .iter()
                        .map(|&layer| commands::PadstackPresenceEntry {
                            item: Some(item.clone()),
                            layer,
                            presence: commands::PadstackPresence::PspPresent as i32,
                        })
                })
                .collect();
            return Some(pack_any(
                &commands::PadstackPresenceResponse { entries },
                "kiapi.board.commands.PadstackPresenceResponse",
            ));
        }
        None
    }

    /// One item as `GetItems` lists it: a message of the type KiCad answers `kind` with, carrying
    /// only its KIID.
    pub fn listed_item(
        kind: kiapi::common::types::KiCadObjectType,
        kiid: &str,
    ) -> prost_types::Any {
        let id = Some(kiapi::common::types::Kiid {
            value: kiid.to_string(),
        });
        use kiapi::board::types as board;
        match kind {
            kiapi::common::types::KiCadObjectType::KotPcbFootprint => {
                copperpour_ipc::builders::pack_any(
                    &board::FootprintInstance {
                        id,
                        ..Default::default()
                    },
                    "kiapi.board.types.FootprintInstance",
                )
            }
            kiapi::common::types::KiCadObjectType::KotPcbShape => {
                copperpour_ipc::builders::pack_any(
                    &board::BoardGraphicShape {
                        id,
                        ..Default::default()
                    },
                    "kiapi.board.types.BoardGraphicShape",
                )
            }
            kiapi::common::types::KiCadObjectType::KotPcbTrace => {
                copperpour_ipc::builders::pack_any(
                    &board::Track {
                        id,
                        ..Default::default()
                    },
                    "kiapi.board.types.Track",
                )
            }
            kiapi::common::types::KiCadObjectType::KotPcbTable => {
                copperpour_ipc::builders::pack_any(
                    &board::Table {
                        id,
                        column_count: 1,
                        column_widths: vec![20_000_000],
                        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                        ..Default::default()
                    },
                    "kiapi.board.types.Table",
                )
            }
            other => panic!("the double lists no {other:?}"),
        }
    }

    /// One open PCB document in the form KiCad sends: a `board_filename` and,
    /// when the name is relative, the project directory that places it.
    pub fn board_document(filename: &str) -> kiapi::common::types::DocumentSpecifier {
        kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: None,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    filename.to_string(),
                ),
            ),
        }
    }

    /// As [`spawn_kicad_holding_boards`], but the caller supplies the open
    /// documents verbatim — including the shapes Copperpour cannot place on
    /// disk, which is the whole subject of the ambiguity gate.
    pub fn spawn_kicad_reporting_documents(
        documents: Vec<kiapi::common::types::DocumentSpecifier>,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        MockIpcServer::spawn("board-documents", move |request| {
            let command = request.message.expect("a command");
            let body = if command.type_url.ends_with("GetOpenDocuments") {
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: documents.clone(),
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                ))
            } else {
                respond(&command)
                    .or_else(|| empty_saved_board(&command))
                    .or_else(|| kicad_version(&command, 10))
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

    /// Every item a [`spawn_kicad_holding_items`] board holds, and how many of
    /// each mutating command it received.
    #[derive(Default)]
    pub struct ItemStore {
        pub items: Vec<prost_types::Any>,
        pub creates: usize,
        pub updates: usize,
        pub deletes: usize,
        /// The last KIID number `CreateItems` handed out.
        pub next_id: usize,
    }

    /// The KIID of a via, track, arc or footprint message.
    pub fn item_kiid(item: &prost_types::Any) -> Option<String> {
        use kiapi::board::types as board;
        use prost::Message;
        let id = if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Via") {
            board::Via::decode(item.value.as_slice()).ok()?.id
        } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Track") {
            board::Track::decode(item.value.as_slice()).ok()?.id
        } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Arc") {
            board::Arc::decode(item.value.as_slice()).ok()?.id
        } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.FootprintInstance") {
            board::FootprintInstance::decode(item.value.as_slice())
                .ok()?
                .id
        } else {
            None
        };
        id.map(|id| id.value)
    }

    /// The KIID `GetItemsById` finds an item by: [`item_kiid`]'s items, and
    /// groups and zones, which KiCad also resolves by KIID.
    fn resolvable_kiid(item: &prost_types::Any) -> Option<String> {
        use kiapi::board::types as board;
        use prost::Message;
        if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Group") {
            board::Group::decode(item.value.as_slice())
                .ok()?
                .id
                .map(|id| id.value)
        } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Zone") {
            board::Zone::decode(item.value.as_slice())
                .ok()?
                .id
                .map(|id| id.value)
        } else {
            item_kiid(item)
        }
    }

    /// A KiCad holding `board` whose items live in `store`: `GetItems` lists
    /// them by class, `CreateItems` gives each new item a KIID and keeps it,
    /// `UpdateItems` replaces by KIID, `DeleteItems` removes, and commits
    /// succeed. `GetNets` names `nets`. `settle` runs on every created or
    /// updated item before it is stored, standing in for what KiCad does on
    /// commit — re-netting a via that landed on another net's copper, say.
    /// `extra` is asked first and answers any other command it knows, such as
    /// `FlipItems`, against the same store.
    pub fn spawn_kicad_holding_items(
        board: &std::path::Path,
        nets: Vec<&'static str>,
        store: std::sync::Arc<std::sync::Mutex<ItemStore>>,
        settle: impl Fn(&mut prost_types::Any) + Send + 'static,
        extra: impl Fn(&prost_types::Any, &mut ItemStore) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        spawn_kicad_holding_board(board, item_responder(nets, store, settle, extra))
    }

    /// The same item replies for a board mock that also overrides API statuses.
    pub fn item_responder(
        nets: Vec<&'static str>,
        store: std::sync::Arc<std::sync::Mutex<ItemStore>>,
        settle: impl Fn(&mut prost_types::Any) + Send + 'static,
        extra: impl Fn(&prost_types::Any, &mut ItemStore) -> Option<prost_types::Any> + Send + 'static,
    ) -> impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static {
        use copperpour_ipc::builders::{any_is, pack_any};
        use kiapi::common::commands;
        use kiapi::common::types::KiCadObjectType as Kot;
        use prost::Message;

        let with_id = move |item: &mut prost_types::Any, id: String| {
            use kiapi::board::types as board;
            let kiid = Some(kiapi::common::types::Kiid { value: id });
            if any_is(item, "kiapi.board.types.Via") {
                let mut via = board::Via::decode(item.value.as_slice()).unwrap();
                via.id = kiid;
                *item = pack_any(&via, "kiapi.board.types.Via");
            } else if any_is(item, "kiapi.board.types.Track") {
                let mut track = board::Track::decode(item.value.as_slice()).unwrap();
                track.id = kiid;
                *item = pack_any(&track, "kiapi.board.types.Track");
            } else if any_is(item, "kiapi.board.types.Arc") {
                let mut arc = board::Arc::decode(item.value.as_slice()).unwrap();
                arc.id = kiid;
                *item = pack_any(&arc, "kiapi.board.types.Arc");
            } else if any_is(item, "kiapi.board.types.FootprintInstance") {
                let mut fp = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
                fp.id = kiid;
                *item = pack_any(&fp, "kiapi.board.types.FootprintInstance");
            }
        };
        let ok_status = || {
            Some(commands::ItemStatus {
                code: commands::ItemStatusCode::IscOk as i32,
                error_message: String::new(),
            })
        };
        move |command| {
            let mut held = store.lock().unwrap();
            if let Some(answer) = extra(command, &mut held) {
                return Some(answer);
            }
            let url = command.type_url.as_str();
            if url.ends_with("GetNets") {
                return Some(pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: nets
                            .iter()
                            .enumerate()
                            .map(|(code, name)| copperpour_ipc::builders::net(name, code as i32))
                            .collect(),
                    },
                    "kiapi.board.commands.NetsResponse",
                ));
            }
            if url.ends_with("BeginCommit") {
                return Some(pack_any(
                    &commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "mock-commit".to_string(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                ));
            }
            if url.ends_with("EndCommit") {
                return Some(pack_any(
                    &commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                ));
            }
            if url.ends_with("GetItems") {
                let request = commands::GetItems::decode(command.value.as_slice()).unwrap();
                let wants = |kind: Kot| request.types.contains(&(kind as i32));
                let items = held
                    .items
                    .iter()
                    .filter(|item| {
                        (wants(Kot::KotPcbVia) && any_is(item, "kiapi.board.types.Via"))
                            || (wants(Kot::KotPcbTrace) && any_is(item, "kiapi.board.types.Track"))
                            || (wants(Kot::KotPcbArc) && any_is(item, "kiapi.board.types.Arc"))
                            || (wants(Kot::KotPcbFootprint)
                                && any_is(item, "kiapi.board.types.FootprintInstance"))
                            || (wants(Kot::KotPcbGroup) && any_is(item, "kiapi.board.types.Group"))
                    })
                    .cloned()
                    .collect();
                return Some(pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if url.ends_with("GetItemsById") {
                let request = commands::GetItemsById::decode(command.value.as_slice()).unwrap();
                let ids: Vec<String> = request.items.into_iter().map(|id| id.value).collect();
                let items = held
                    .items
                    .iter()
                    .filter(|item| resolvable_kiid(item).is_some_and(|id| ids.contains(&id)))
                    .cloned()
                    .collect();
                return Some(pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if url.ends_with("CreateItems") {
                let request = commands::CreateItems::decode(command.value.as_slice()).unwrap();
                held.creates += 1;
                let mut created = Vec::new();
                for mut item in request.items {
                    held.next_id += 1;
                    with_id(&mut item, format!("created-{}", held.next_id));
                    let reply = item.clone();
                    settle(&mut item);
                    held.items.push(item);
                    created.push(commands::ItemCreationResult {
                        status: ok_status(),
                        item: Some(reply),
                    });
                }
                return Some(pack_any(
                    &commands::CreateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        created_items: created,
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                ));
            }
            if url.ends_with("UpdateItems") {
                let request = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                held.updates += 1;
                let mut updated = Vec::new();
                for mut item in request.items {
                    let id = item_kiid(&item);
                    settle(&mut item);
                    if let Some(slot) = held
                        .items
                        .iter_mut()
                        .find(|existing| item_kiid(existing) == id)
                    {
                        *slot = item.clone();
                    }
                    updated.push(commands::ItemUpdateResult {
                        status: ok_status(),
                        item: Some(item),
                    });
                }
                return Some(pack_any(
                    &commands::UpdateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: updated,
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                ));
            }
            if url.ends_with("DeleteItems") {
                let request = commands::DeleteItems::decode(command.value.as_slice()).unwrap();
                held.deletes += 1;
                let ids: Vec<String> = request.item_ids.into_iter().map(|id| id.value).collect();
                held.items
                    .retain(|item| !item_kiid(item).is_some_and(|id| ids.contains(&id)));
                return Some(pack_any(
                    &commands::DeleteItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        deleted_items: vec![],
                    },
                    "kiapi.common.commands.DeleteItemsResponse",
                ));
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nng::options::Options;
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    #[tokio::test]
    async fn handlers_on_one_catalogue_do_not_share_loaded_toolsets() {
        static CATALOGUE: SharedCatalogue = SharedCatalogue::new(|| {
            let meta = ToolsetMeta {
                name: "probe_set",
                description: "probe_set",
                category: "test",
            };
            let probe = ToolDef::new(
                "probe",
                "probe",
                serde_json::json!({"type": "object", "properties": {}}),
                Arc::new(|_, _| {
                    Box::pin(async { Ok(crate::mcp::protocol::CallToolResult::text("ok")) })
                }),
            );
            catalogue_of(vec![(meta, vec![probe])], Vec::new())
        });
        async fn lists_probe(handler: &McpHandler) -> bool {
            let request = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
            let response = handler.handle_message(request).await.unwrap();
            let response = serde_json::to_value(response).unwrap();
            let tools = response["result"]["tools"].as_array().unwrap();
            tools.iter().any(|tool| tool["name"] == "probe")
        }

        let config = || board_mock::mock_board_config(String::new());
        let loaded = served_handler(config(), &CATALOGUE).await.unwrap();
        let untouched = served_handler(config(), &CATALOGUE).await.unwrap();
        let router = &loaded.context().router;
        assert!(router.load("probe_set").await.is_some());

        assert!(lists_probe(&loaded).await);
        assert!(!lists_probe(&untouched).await);
    }

    /// How long closing the socket and joining the worker may take.
    const PROMPT_RELEASE: Duration = Duration::from_secs(1);

    /// Drops the guard and asserts it finished promptly. The drop runs on its
    /// own thread: with no receive timeout, a guard that never woke the worker
    /// would otherwise hang the test instead of failing it.
    fn drop_promptly(server: MockIpcServer) {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(server);
            let _ = done.send(());
        });
        assert!(
            finished.recv_timeout(PROMPT_RELEASE).is_ok(),
            "dropping the guard took over {PROMPT_RELEASE:?}; it must close the socket to wake the worker"
        );
    }

    /// Under `PROMPT_RELEASE`, so a joining guard sets the flag in time.
    const WORKER_EXIT_PAUSE: Duration = Duration::from_millis(200);

    /// How long `responder_failure_still_releases_the_endpoint` waits for a
    /// panicked worker to finish unwinding after the client's receive times out.
    const WORKER_EXIT_WAIT: Duration = Duration::from_secs(5);

    /// Polls `exited` until it turns `true` or `timeout` elapses.
    fn wait_for_exit(exited: &AtomicBool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if exited.load(Ordering::SeqCst) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Moved into a responder, so the worker drops it only as it exits. The
    /// pause keeps the flag clear for a guard that detaches the worker instead
    /// of joining it.
    struct WorkerExit(Arc<AtomicBool>);

    impl Drop for WorkerExit {
        fn drop(&mut self) {
            std::thread::sleep(WORKER_EXIT_PAUSE);
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// As [`MockIpcServer::spawn`], with a flag the worker sets as it exits.
    fn spawn_witnessed(
        purpose: &str,
        respond: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
    ) -> (MockIpcServer, Arc<AtomicBool>) {
        let exited = Arc::new(AtomicBool::new(false));
        let witness = WorkerExit(Arc::clone(&exited));
        let server = MockIpcServer::spawn(purpose, move |request| {
            let _ = &witness;
            respond(request)
        });
        (server, exited)
    }

    fn ok_response() -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: None,
        }
    }

    fn round_trip(server: &MockIpcServer) {
        let socket = nng::Socket::new(nng::Protocol::Req0).expect("mock client socket");
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(Duration::from_secs(1)))
            .expect("client timeout");
        socket.dial(server.address()).expect("server is ready");
        let request = kiapi::common::ApiRequest {
            header: None,
            message: None,
        };
        socket
            .send(nng::Message::from(request.encode_to_vec().as_slice()))
            .expect("request");
        let response = socket.recv().expect("response");
        let response = kiapi::common::ApiResponse::decode(response.as_slice()).expect("decode");
        assert_eq!(
            response.status.expect("status").status,
            kiapi::common::ApiStatusCode::AsOk as i32
        );
    }

    #[test]
    fn returned_server_is_already_bound_and_responsive() {
        let server = MockIpcServer::spawn("ready", |_| ok_response());
        round_trip(&server);
    }

    /// Checks the option, since no idle test can outwait every finite timeout.
    #[test]
    fn worker_has_no_idle_deadline() {
        let server = MockIpcServer::spawn("idle", |_| ok_response());
        assert_eq!(
            server
                .control
                .get_opt::<nng::options::RecvTimeout>()
                .expect("receive timeout"),
            None,
            "the worker must wait for requests until the guard closes its socket"
        );
    }

    #[test]
    fn concurrent_servers_own_distinct_endpoints() {
        let servers: Vec<_> = (0..64)
            .map(|_| MockIpcServer::spawn("parallel", |_| ok_response()))
            .collect();
        let addresses: HashSet<_> = servers.iter().map(MockIpcServer::address).collect();
        assert_eq!(addresses.len(), servers.len());
        for server in &servers {
            round_trip(server);
        }
    }

    #[test]
    fn dropping_the_guard_closes_and_releases_its_endpoint() {
        let (server, exited) = spawn_witnessed("release", |_| ok_response());
        let address = server.address().to_string();
        drop_promptly(server);
        assert!(exited.load(Ordering::SeqCst), "the worker must have exited");

        let replacement = nng::Socket::new(nng::Protocol::Rep0).expect("replacement socket");
        replacement
            .listen(&address)
            .expect("the dropped guard releases the in-process endpoint");
    }

    #[test]
    fn responder_failure_still_releases_the_endpoint() {
        let (server, exited) =
            spawn_witnessed("failed-response", |_| panic!("mock responder failed"));
        let address = server.address().to_string();
        let socket = nng::Socket::new(nng::Protocol::Req0).expect("mock client socket");
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(Duration::from_millis(100)))
            .expect("client timeout");
        socket.dial(server.address()).expect("server is ready");
        let request = kiapi::common::ApiRequest {
            header: None,
            message: None,
        };
        socket
            .send(nng::Message::from(request.encode_to_vec().as_slice()))
            .expect("request");
        assert!(socket.recv().is_err(), "failed responder must not reply");
        // The panic ends the worker on its own, before the guard is dropped;
        // only the endpoint check below depends on `Drop` here. Wait with a
        // deadline because `socket.recv()` returns on the client's
        // `RecvTimeout`, which can fire before the worker finishes unwinding
        // and dropping `WorkerExit` (#727).
        assert!(
            wait_for_exit(&exited, WORKER_EXIT_WAIT),
            "the failed worker must have exited within {WORKER_EXIT_WAIT:?}"
        );
        drop(socket);
        drop_promptly(server);

        let replacement = nng::Socket::new(nng::Protocol::Rep0).expect("replacement socket");
        replacement
            .listen(&address)
            .expect("a failed worker must not leak its endpoint");
    }

    #[test]
    fn repeated_fixture_lifecycles_remain_ready_and_releasable() {
        for _ in 0..32 {
            let server = MockIpcServer::spawn("repeated", |_| ok_response());
            round_trip(&server);
            let address = server.address().to_string();
            drop_promptly(server);

            let replacement = nng::Socket::new(nng::Protocol::Rep0).expect("replacement socket");
            replacement
                .listen(&address)
                .expect("each fixture lifecycle releases its endpoint");
        }
    }

    #[test]
    fn wait_for_exit_observes_delayed_flag() {
        let exited = Arc::new(AtomicBool::new(false));
        let setter = Arc::clone(&exited);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            setter.store(true, Ordering::SeqCst);
        });
        assert!(
            wait_for_exit(&exited, Duration::from_secs(2)),
            "wait_for_exit must wait for a flag set before the deadline"
        );
        handle.join().expect("setter thread");
    }

    #[test]
    fn wait_for_exit_times_out_when_flag_never_sets() {
        let exited = AtomicBool::new(false);
        assert!(
            !wait_for_exit(&exited, Duration::from_millis(30)),
            "wait_for_exit must return false once the deadline expires"
        );
    }
}
