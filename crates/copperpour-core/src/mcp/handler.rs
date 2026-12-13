//! McpHandler — receives raw JSON messages from any transport and dispatches
//! to the correct MCP method handler or tool executor.

use super::error::{extract_error_kind, ToolErrorKind};
use super::protocol::*;
use super::server::McpServerState;
use crate::observability::{new_call_id, unix_ms, CallObserver, CallRecord, CallStatus};
use crate::outcome::OutcomeStatus;
use crate::router::{call_tool_policy, meta_tools, ToolRouter};
use axum::response::sse::Event;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, RwLock};
use tracing::{debug, info, warn};

/// Clone-able handle to the MCP request handler.
/// Multiple transports (STDIO + HTTP) share the same handler.
#[derive(Clone)]
pub struct McpHandler {
    ctx: Arc<crate::tools::ToolContext>,
    reload: meta_tools::ReloadControl,
    sse_senders: Arc<RwLock<Vec<mpsc::Sender<Event>>>>,
    /// Raw-JSON-line notification sinks for non-SSE transports (stdio). A
    /// server-initiated notification (e.g. tools/list_changed) must reach the
    /// active transport; SSE senders only cover HTTP, so stdio registers here
    /// to receive the same notifications. Without this, notifications are
    /// silently dropped on stdio — the cause of issue #19.
    notif_sinks: Arc<RwLock<Vec<mpsc::Sender<String>>>>,
    /// Sinks the transport writes as soon as they arrive, while a call is still
    /// running (`notifications/progress`). `notif_sinks` is flushed by stdio
    /// only after the response, which is right for tools/list_changed and
    /// useless for progress.
    immediate_sinks: Arc<std::sync::RwLock<Vec<mpsc::Sender<String>>>>,
    observer: CallObserver,
    /// Meta-tools bypass the domain router, so their advertised schemas are
    /// compiled here once and enforced at the same dispatch boundary.
    meta_tool_inputs: Arc<HashMap<String, MetaToolInput>>,
    /// The operator's `call_tool_allow_writes`: whether `call_tool` may run
    /// tools outside the reviewed read-only list. Set once at startup from
    /// the server configuration; no request can change it.
    call_tool_allow_writes: Arc<AtomicBool>,
    /// One-shot guidance drift notice latched on the first non-`get_guidance`
    /// tool call of this session (#722). Kept on non-`get_guidance` tool
    /// results throughout that one drifted session so multi-step turns still
    /// see it right before replying to the user, while `.guidance-checked-*`
    /// silences later sessions.
    session_guidance_notice: Arc<std::sync::OnceLock<Option<String>>>,
}

struct MetaToolInput {
    schema: Value,
    validator: Arc<jsonschema::Validator>,
}

#[derive(Debug)]
struct MethodNotFoundError(String);

impl std::fmt::Display for MethodNotFoundError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Method not found: {}", self.0)
    }
}

impl std::error::Error for MethodNotFoundError {}

/// MCP clients known to cache the first `tools/list` and ignore
/// `notifications/tools/list_changed`. For these, any toolset loaded after the
/// handshake is permanently uncallable (#134, #169, #459), so the whole
/// catalogue is loaded before the first listing instead.
///
/// Names are matched case-insensitively as prefixes of `clientInfo.name`.
/// `claude-ai` is what Claude Desktop sends, read from its own MCP log
/// (`%APPDATA%/Claude/logs`) rather than assumed. Add a client here only with
/// the same kind of evidence.
///
/// `local-agent-mode-` is the prefix Claude Desktop uses for a second
/// connection it opens to every configured server, apparently for cloud agent
/// sessions; the suffix is the server's key in `claude_desktop_config.json`
/// (e.g. `local-agent-mode-konnect`), read from
/// `~/.config/Claude/logs/mcp-server-<key>.log` on Linux. Through it, tools
/// added by `load_toolset` were never called although the load succeeded,
/// which points to the same cached first listing as `claude-ai`; that cause is
/// inferred, not observed inside the app.
const CLIENTS_THAT_CACHE_TOOL_LIST: &[&str] = &["claude-ai", "local-agent-mode-"];

/// The meta-tool that runs another tool by name (see `dispatch_call_tool`).
const CALL_TOOL: &str = "call_tool";

/// Override the default capture policy for one served result.
#[derive(Clone, Copy, Default)]
pub(crate) enum ToolFailureCapture {
    #[default]
    Default,
    /// Use the final diagnostic to fingerprint a kindless failure.
    ReportDiagnostic,
    ReportUncertain,
    /// Fingerprint the failure by this text instead of a served message whose
    /// details vary between repeats of the same failure.
    #[cfg_attr(
        not(all(feature = "jlcpcb", feature = "issue-reporting")),
        allow(dead_code)
    )]
    ReportAs(&'static str),
}

impl ToolFailureCapture {
    pub(crate) fn apply_to_current_call(self) {
        #[cfg(feature = "issue-reporting")]
        let _ = TOOL_FAILURE_CAPTURE.try_with(|capture| capture.set(self));
    }

    #[cfg(feature = "issue-reporting")]
    fn allows(self, kind: &str) -> bool {
        match self {
            Self::Default | Self::ReportDiagnostic | Self::ReportAs(_) => {
                matches!(kind, "handler_error" | "mutation_outcome_uncertain")
            }
            Self::ReportUncertain => kind == "ipc_outcome_unknown",
        }
    }
}

#[cfg(feature = "issue-reporting")]
tokio::task_local! {
    static TOOL_FAILURE_CAPTURE: std::cell::Cell<ToolFailureCapture>;
}

/// Attach a one-time installed-guidance drift notice to a tool call response
/// (#722). JSON-object responses receive a top-level `guidance_notice` field so
/// callers parsing `content[0].text` as JSON remain valid; non-object responses
/// receive an additional text content block.
fn attach_guidance_notice(result: &mut CallToolResult, notice: String) {
    for content in &mut result.content {
        if let ToolContent::Text { text } = content {
            if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(text) {
                map.entry("guidance_notice")
                    .or_insert_with(|| Value::String(notice));
                *text = Value::Object(map).to_string();
                return;
            }
        }
    }
    result.content.push(ToolContent::Text { text: notice });
}

#[cfg(feature = "issue-reporting")]
fn attach_pending_reports_notice(result: &mut CallToolResult, notice: Value) {
    for content in &mut result.content {
        if let ToolContent::Text { text } = content {
            if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(text) {
                map.entry("pending_reports").or_insert(notice);
                *text = Value::Object(map).to_string();
                return;
            }
        }
    }
    result.content.push(ToolContent::Text {
        text: format!("pending_reports: {notice}"),
    });
}

#[cfg(feature = "issue-reporting")]
fn extract_result_message(result: &CallToolResult, capture: ToolFailureCapture) -> String {
    if let ToolFailureCapture::ReportAs(message) = capture {
        return message.to_string();
    }
    for content in &result.content {
        if let ToolContent::Text { text } = content {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) {
                if let Some(msg) = map.get("message").and_then(Value::as_str) {
                    return msg.to_string();
                }
                if let Some(err) = map.get("error").and_then(Value::as_object) {
                    if let Some(reason) = err.get("reason").and_then(Value::as_str) {
                        return reason.to_string();
                    }
                    if let Some(msg) = err.get("message").and_then(Value::as_str) {
                        return msg.to_string();
                    }
                }
                if matches!(capture, ToolFailureCapture::ReportDiagnostic) {
                    if let Some(message) = map
                        .get("diagnostics")
                        .and_then(Value::as_array)
                        .and_then(|diagnostics| diagnostics.last())
                        .and_then(|diagnostic| diagnostic["message"].as_str())
                    {
                        return message.to_string();
                    }
                }
                // Never dump an arbitrary JSON tool result into a report.
                return "tool returned an error".to_string();
            }
            return text.clone();
        }
    }
    String::new()
}

/// An `invalid_argument` refusal for `field`.
fn invalid_argument(field: &str, reason: &str) -> (CallToolResult, CallStatus, Option<String>) {
    (
        CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: field.to_string(),
                reason: reason.to_string(),
            },
            format!("Argument '{field}' is invalid: {reason}"),
        ),
        CallStatus::Error,
        Some("invalid_argument".to_string()),
    )
}

/// The refusal for a target `call_tool` may not run.
fn tool_not_permitted(
    target: &str,
    refusal: call_tool_policy::Refusal,
) -> (CallToolResult, CallStatus, Option<String>) {
    let message = match refusal {
        call_tool_policy::Refusal::WritesNotEnabled => format!(
            "call_tool did not run '{target}': it is not on the list of read-only tools, \
             and this server's call_tool_allow_writes is off. Call '{target}' directly under \
             its own name (load_toolset its toolset first if it is not in your tool list). \
             Only the server's operator can turn call_tool_allow_writes on, in the server \
             configuration; no argument does."
        ),
        call_tool_policy::Refusal::Never => {
            format!("call_tool never runs '{target}'. Call it directly under its own name.")
        }
    };
    (
        CallToolResult::error_kind(
            ToolErrorKind::ToolNotPermitted {
                tool: target.to_string(),
                reason: refusal.code().to_string(),
            },
            message,
        ),
        CallStatus::Error,
        Some("tool_not_permitted".to_string()),
    )
}

pub(crate) fn client_caches_tool_list(client_name: &str) -> bool {
    let name = client_name.trim().to_ascii_lowercase();
    CLIENTS_THAT_CACHE_TOOL_LIST
        .iter()
        .any(|known| name.starts_with(known))
}

impl McpHandler {
    pub async fn new(config: crate::tools::ServerConfig) -> anyhow::Result<Self> {
        Self::new_with_config_resolution(
            config,
            crate::config_resolution::ConfigResolution::unavailable(),
        )
        .await
    }

    /// As `new`, but recording which configuration file configured this process
    /// so `get_installation_info` can report it (#419). Keeps per-call logging
    /// in-memory only; server entry points pass a disk log path through
    /// [`Self::new_with_calls_log`].
    pub async fn new_with_config_resolution(
        config: crate::tools::ServerConfig,
        config_resolution: crate::config_resolution::ConfigResolution,
    ) -> anyhow::Result<Self> {
        Self::new_with_calls_log(config, config_resolution, None).await
    }

    /// As [`Self::new_with_config_resolution`], with an explicit JSONL call-log
    /// path. Real server entry points (`main` and `ffi`) pass the resolved path
    /// here so tests using `McpHandler::new` never write to the user's call log
    /// (#1401).
    pub async fn new_with_calls_log(
        config: crate::tools::ServerConfig,
        config_resolution: crate::config_resolution::ConfigResolution,
        calls_log_path: Option<std::path::PathBuf>,
    ) -> anyhow::Result<Self> {
        let router = Arc::new(ToolRouter::new());

        // Load only the starter kit at startup so baseline `tools/list` stays small
        // (~2K tokens, not ~23K). The LLM expands on demand via `load_toolset`.
        //
        // `eager_toolsets` opts out of that for clients that cache the initial
        // tool list and ignore `notifications/tools/list_changed` — for those,
        // a tool missing from the first listing is permanently uncallable
        // (#134, #169). Costs ~25K tokens per listing, hence off by default.
        if config.eager_toolsets {
            router.load_all().await;
        } else {
            router.load_starter_kit().await;
        }

        let observer = CallObserver::new(calls_log_path);
        let meta_tool_inputs = meta_tools::meta_tool_descriptions_for(cfg!(unix))
            .into_iter()
            .map(|tool| {
                let validator =
                    crate::tools::compile_input_validator(&tool.name, &tool.input_schema);
                (
                    tool.name,
                    MetaToolInput {
                        schema: tool.input_schema,
                        validator,
                    },
                )
            })
            .collect();
        let ctx = Arc::new(
            crate::tools::ToolContext::new_with_observer(config, router, observer.clone())
                .with_config_resolution(config_resolution),
        );

        Ok(McpHandler {
            ctx,
            reload: meta_tools::ReloadControl::default(),
            sse_senders: Arc::new(RwLock::new(Vec::new())),
            notif_sinks: Arc::new(RwLock::new(Vec::new())),
            immediate_sinks: Arc::new(std::sync::RwLock::new(Vec::new())),
            observer,
            meta_tool_inputs: Arc::new(meta_tool_inputs),
            call_tool_allow_writes: Arc::new(AtomicBool::new(false)),
            session_guidance_notice: Arc::new(std::sync::OnceLock::new()),
        })
    }

    /// Schedule one read-only prerequisite assessment without delaying the
    /// transport or MCP initialization. Both standalone and embedded servers
    /// call this after applying their effective configuration.
    pub fn start_prerequisite_checks(
        &self,
        endpoint_source: &'static str,
        endpoint: crate::tools::IpcEndpoint,
    ) {
        crate::runtime_info::prerequisites::PrerequisiteHealth::start(
            self.ctx.clone(),
            endpoint_source,
            endpoint,
        );
    }

    /// Accessor for the `CallObserver` — used by meta-tools `get_recent_calls`
    /// and `server_stats` that live on `ToolContext`.
    pub fn observer(&self) -> &CallObserver {
        &self.observer
    }

    /// Enable the Unix-only in-place reload tool for the standalone executable
    /// when its sole transport is stdio. Embedded, HTTP, and mixed transports
    /// intentionally never call this, so they neither advertise nor dispatch
    /// the operation.
    pub fn enable_stdio_reload(&self) {
        #[cfg(unix)]
        self.reload.enable();
    }

    /// Let `initialize` and `get_installation_info` report installed guidance
    /// drift. Only the standalone binary, which embeds the bundle, calls this;
    /// a second call is ignored.
    pub fn set_guidance_probe(&self, probe: Arc<dyn crate::guidance::GuidanceProbe>) {
        let _ = self.ctx.guidance.set(probe);
    }

    /// Replace the issue reporter on this handler (used by server startup to
    /// apply config + transport, and by tests to inject a mock transport/store).
    #[cfg(feature = "issue-reporting")]
    pub fn set_issue_reporter(&self, reporter: Arc<crate::issue_reporting::IssueReporter>) {
        self.ctx.set_issue_reporter(reporter);
    }

    #[cfg(feature = "issue-reporting")]
    pub fn issue_reporter(&self) -> Arc<crate::issue_reporting::IssueReporter> {
        self.ctx.issue_reporter()
    }

    pub fn selected_config_path(&self) -> Option<&std::path::Path> {
        self.ctx.config_resolution.selected_path()
    }

    /// Let `call_tool` run every tool except the ones it never runs, not only
    /// the reviewed read-only ones. The server entry points call this for the
    /// operator's `call_tool_allow_writes = true`; nothing a client sends
    /// reaches it. A client that has allowed `call_tool` then runs mutating
    /// tools without the approval prompt each has under its own name.
    pub fn allow_call_tool_writes(&self) {
        self.call_tool_allow_writes.store(true, Ordering::Relaxed);
    }

    /// Whether `call_tool` may run tools outside the read-only list.
    pub fn call_tool_writes_allowed(&self) -> bool {
        self.call_tool_allow_writes.load(Ordering::Relaxed)
    }

    pub fn take_reload_request(&self) -> Option<meta_tools::ReloadPlan> {
        self.reload.take()
    }

    pub async fn register_sse_sender(&self, tx: mpsc::Sender<Event>) {
        self.sse_senders.write().await.push(tx);
    }

    /// Register a raw-JSON-line notification sink (used by the stdio transport).
    /// Each server-initiated notification is delivered here as a serialized
    /// JSON-RPC string, which the transport writes to its output stream.
    pub async fn register_notification_sink(&self, tx: mpsc::Sender<String>) {
        self.notif_sinks.write().await.push(tx);
    }

    /// Register a sink for notifications that must be written while the call
    /// that emits them is still running (`notifications/progress`).
    pub fn register_immediate_sink(&self, tx: mpsc::Sender<String>) {
        if let Ok(mut sinks) = self.immediate_sinks.write() {
            sinks.push(tx);
        }
    }

    /// Run `call` inside the progress scope of `params`: with a valid
    /// `_meta.progressToken`, what the tool reports reaches the immediate
    /// sinks; without one, reports do nothing.
    async fn in_progress_scope<F: std::future::Future>(
        &self,
        params: &CallToolParams,
        call: F,
    ) -> F::Output {
        let reporter = self.progress_reporter(params);
        if reporter.is_some() {
            info!(tool = %params.name, "tool_call_progress_token");
        }
        crate::progress::scope(reporter, call).await
    }

    /// Progress channel for one `tools/call`, or `None` when the client sent no
    /// `_meta.progressToken`. A call handled by [`Self::handle_message_with_progress`]
    /// reports on its own channel only; any other call reports to the immediate
    /// sinks (stdio). Progress never goes to the GET SSE streams: every client
    /// shares them, and a client would see tokens it never sent. Delivery is
    /// best effort: `try_send` never blocks the tool, and a full channel drops
    /// that one update.
    fn progress_reporter(
        &self,
        params: &CallToolParams,
    ) -> Option<crate::progress::ProgressReporter> {
        let token = params.progress_token()?.clone();
        if let Ok(own) = REQUEST_PROGRESS.try_with(|tx| tx.clone()) {
            return Some(crate::progress::ProgressReporter::new(token, move |json| {
                let _ = own.try_send(json);
            }));
        }
        let sinks = self.immediate_sinks.clone();
        Some(crate::progress::ProgressReporter::new(token, move |json| {
            if let Ok(sinks) = sinks.read() {
                for tx in sinks.iter() {
                    let _ = tx.try_send(json.clone());
                }
            }
        }))
    }

    /// Like [`Self::handle_message`], but the progress this call reports goes
    /// to `progress` and nowhere else. The HTTP transport uses it to answer a
    /// `tools/call` that carries a progress token with an SSE stream of its own.
    pub async fn handle_message_with_progress(
        &self,
        msg: Value,
        progress: mpsc::Sender<String>,
    ) -> Option<JsonRpcResponse> {
        with_request_progress(progress, self.handle_message(msg)).await
    }

    /// Process one JSON-RPC message and return an optional response.
    /// Returns `None` for notifications (no response required).
    pub async fn handle_message(&self, msg: Value) -> Option<JsonRpcResponse> {
        let Value::Object(mut msg) = msg else {
            return None;
        };
        // Messages without a method include responses from the client.
        let method = msg.remove("method")?;
        // Member presence distinguishes a notification from a request with a null ID.
        let id = msg.remove("id");
        let version = msg.remove("jsonrpc").filter(|version| version == "2.0");
        let envelope = match (version, method) {
            (Some(Value::String(version)), Value::String(method)) => match id.as_ref() {
                None | Some(Value::String(_) | Value::Number(_) | Value::Null) => {
                    Ok((version, method))
                }
                _ => Err("id must be a string, number, or null"),
            },
            (Some(_), _) => Err("method must be a string"),
            _ => Err("jsonrpc must be the string \"2.0\""),
        };
        let (jsonrpc, method) = match envelope {
            Ok(fields) => fields,
            Err(reason) => {
                let Some(id) = id else {
                    debug!(reason, "Ignoring invalid notification");
                    return None;
                };
                let response_id = match id {
                    Value::String(_) | Value::Number(_) => id,
                    _ => Value::Null,
                };
                return Some(JsonRpcResponse::error(
                    response_id,
                    JsonRpcError {
                        code: INVALID_REQUEST,
                        message: format!("Invalid request: {reason}"),
                        data: None,
                    },
                ));
            }
        };
        let req = JsonRpcRequest {
            jsonrpc,
            id: id.clone().filter(|value| !value.is_null()),
            method,
            params: msg.remove("params").filter(|value| !value.is_null()),
        };

        let Some(id) = id else {
            self.handle_notification(&req);
            return None;
        };

        debug!("Handling method: {}", req.method);

        let result = self.dispatch(&req).await;

        match result {
            Ok(val) => Some(JsonRpcResponse::success(id, val)),
            Err(e) => {
                let code = if let Some(error) =
                    e.downcast_ref::<crate::guidance::ResourceRequestError>()
                {
                    error.code
                } else if e.is::<MethodNotFoundError>() {
                    METHOD_NOT_FOUND
                } else {
                    INTERNAL_ERROR
                };
                Some(JsonRpcResponse::error(
                    id,
                    JsonRpcError {
                        code,
                        message: e.to_string(),
                        data: e
                            .downcast_ref::<crate::guidance::ResourceRequestError>()
                            .and_then(|error| error.data.clone()),
                    },
                ))
            }
        }
    }

    /// Process a JSON-RPC notification (no `"id"` member).
    /// Request-only methods such as `tools/call` and `initialize` are ignored
    /// rather than dispatched so they cannot trigger silent side effects.
    fn handle_notification(&self, req: &JsonRpcRequest) {
        match req.method.as_str() {
            "notifications/initialized" => {
                debug!("Handling notification: {}", req.method);
            }
            method => {
                warn!("Ignoring unhandled notification: {}", method);
            }
        }
    }

    /// At `initialize`, look at who is on the other end. A client that caches
    /// its first tool list gets the full catalogue loaded now, before the
    /// `tools/list` that follows the handshake, because for it there is no
    /// later. Every other client keeps the starter kit and the on-demand
    /// loader.
    ///
    /// `eager_toolsets = true` still loads everything at startup for any
    /// client; this only adds the automatic case. Loading is idempotent, so a
    /// client that is both configured eager and detected here loads once.
    async fn adapt_to_client(&self, params: Option<&Value>) {
        let name = params
            .and_then(|p| p.get("clientInfo"))
            .and_then(|c| c.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("");
        tracing::info!(
            "MCP client: {}",
            if name.is_empty() { "(unnamed)" } else { name }
        );
        if client_caches_tool_list(name) {
            tracing::info!(
                "client caches its tool list; loading every toolset before the first tools/list"
            );
            self.ctx.router.load_all().await;
        }
    }

    async fn dispatch(&self, req: &JsonRpcRequest) -> anyhow::Result<Value> {
        match req.method.as_str() {
            // ── Lifecycle ──────────────────────────────────────────────────
            "initialize" => {
                self.adapt_to_client(req.params.as_ref()).await;
                let mut notices = Vec::new();
                if let Some(guidance) = self
                    .ctx
                    .guidance
                    .get()
                    .and_then(|probe| probe.peek_notice())
                {
                    if !guidance.is_empty() {
                        notices.push(guidance);
                    }
                }
                #[cfg(feature = "issue-reporting")]
                {
                    let _ = self.ctx.issue_reporter().drain_pending_if_automatic();
                }
                let combined = if notices.is_empty() {
                    None
                } else {
                    Some(notices.join("\n\n"))
                };
                let result = McpServerState::build_initialize_result(combined);
                Ok(serde_json::to_value(result)?)
            }
            "ping" => Ok(json!({})),

            // ── Tool listing ───────────────────────────────────────────────
            "tools/list" => {
                // Meta-tools (always visible) + all domain tools (pre-loaded at startup)
                let mut tools = meta_tools::meta_tool_descriptions_for(self.reload.is_enabled());
                for def in self.ctx.router.active_tools().await {
                    tools.push(def.to_mcp_description());
                }
                let result = ListToolsResult {
                    tools,
                    next_cursor: None,
                };
                Ok(serde_json::to_value(result)?)
            }

            // ── Tool execution ─────────────────────────────────────────────
            "tools/call" => {
                let params: CallToolParams =
                    serde_json::from_value(req.params.clone().unwrap_or(Value::Null))?;

                let call_result = self
                    .in_progress_scope(&params, self.execute_tool(&params))
                    .await;
                Ok(serde_json::to_value(call_result)?)
            }

            // Static embedded guidance only; resource reads never touch the filesystem.
            "resources/list" => Ok(crate::guidance::list_resources(req.params.as_ref())?),
            "resources/read" => Ok(crate::guidance::read_resource(req.params.as_ref())?),
            "resources/templates/list" => {
                crate::guidance::validate_list_params(req.params.as_ref())?;
                Ok(json!({"resourceTemplates": []}))
            }

            // ── Unimplemented MCP methods ──────────────────────────────────
            "prompts/list" => Ok(json!({ "prompts": [] })),

            method => {
                warn!("Unknown method: {}", method);
                Err(anyhow::Error::new(MethodNotFoundError(method.to_string())))
            }
        }
    }

    async fn execute_tool(&self, params: &CallToolParams) -> CallToolResult {
        let args = params.arguments.clone().unwrap_or(json!({}));
        let call_id = new_call_id();
        let started = Instant::now();
        let ts = unix_ms();

        // A call through call_tool is recorded under the tool it ran, so the
        // call log still says which tools were used.
        let recorded_name = match args["name"].as_str() {
            Some(target) if params.name == CALL_TOOL => target.to_string(),
            _ => params.name.clone(),
        };
        // Pre-compute the owning toolset (if any) once for the call record.
        let toolset = self
            .ctx
            .router
            .find_toolset_for_tool(&recorded_name)
            .map(str::to_string);

        let args_bytes = serde_json::to_string(&args).map(|s| s.len()).unwrap_or(0);

        info!(
            call_id = %call_id,
            tool = %params.name,
            toolset = toolset.as_deref().unwrap_or("-"),
            "tool_call_start"
        );

        let dispatch = self.dispatch_tool(&params.name, &args);
        #[cfg(feature = "issue-reporting")]
        let ((mut result, status, error_kind), capture) = TOOL_FAILURE_CAPTURE
            .scope(std::cell::Cell::default(), async {
                let result = dispatch.await;
                (result, TOOL_FAILURE_CAPTURE.with(std::cell::Cell::get))
            })
            .await;
        #[cfg(not(feature = "issue-reporting"))]
        let (mut result, status, error_kind) = dispatch.await;
        #[cfg(feature = "issue-reporting")]
        if !matches!(
            recorded_name.as_str(),
            "report_issue" | "discard_pending_reports"
        ) {
            let mut pending_notice = None;
            if let Some(kind) = error_kind.as_deref() {
                if capture.allows(kind) {
                    let (kicad_version, kicad_cli_version) =
                        self.ctx.prerequisite_health.cached_kicad_versions();
                    let recent_calls = self
                        .observer
                        .recent(20)
                        .await
                        .iter()
                        .map(crate::issue_reporting::SanitizedCallRecord::from)
                        .collect();
                    let message = extract_result_message(&result, capture);
                    pending_notice = self.ctx.issue_reporter().capture_tool_error(
                        &recorded_name,
                        kind,
                        &message,
                        kicad_version,
                        kicad_cli_version,
                        recent_calls,
                    );
                }
            }
            if pending_notice.is_none() {
                pending_notice = self
                    .ctx
                    .issue_reporter()
                    .take_pending_notice_for_tool_result();
            }
            if let Some(notice) = pending_notice {
                attach_pending_reports_notice(&mut result, notice);
            }
        }
        if recorded_name != "get_guidance" {
            let notice = self
                .session_guidance_notice
                .get_or_init(|| {
                    self.ctx
                        .guidance
                        .get()
                        .and_then(|probe| probe.take_notice())
                })
                .clone();
            if let Some(notice) = notice {
                attach_guidance_notice(&mut result, notice);
            }
        }

        let dur_ms = started.elapsed().as_millis() as u64;
        let result_bytes = result_content_bytes(&result);

        info!(
            call_id = %call_id,
            tool = %params.name,
            status = %status.as_str(),
            dur_ms = dur_ms,
            "tool_call_end"
        );

        self.observer
            .record(CallRecord {
                call_id,
                ts,
                tool: recorded_name,
                toolset,
                dur_ms,
                status,
                error_kind,
                args_bytes,
                result_bytes,
            })
            .await;

        result
    }

    /// Core dispatch: meta-tool → loaded domain tool → actionable error.
    /// Returns the outcome triple so `execute_tool` can record it.
    async fn dispatch_tool(
        &self,
        name: &str,
        args: &Value,
    ) -> (CallToolResult, CallStatus, Option<String>) {
        // Meta-tools always win.
        if let Some(input) = self.meta_tool_inputs.get(name) {
            if let Err(error) = input.validator.validate(args) {
                return schema_argument_error(&input.schema, &error);
            }
        }
        if name == CALL_TOOL {
            return self.dispatch_call_tool(args).await;
        }
        if let Some(result) =
            meta_tools::handle_meta_tool_with_reload(name, args, &self.ctx, &self.reload).await
        {
            if name == "load_toolset" || name == "unload_toolset" {
                self.notify_tools_list_changed().await;
            }
            let status = call_status(&result);
            return (result, status, None);
        }

        // Loaded domain tool? If not and auto-load is enabled (opt-in, off by
        // default -- see `ServerConfig::auto_load_toolsets`), load its toolset
        // and retry in the same call instead of erroring.
        let mut tool_def = self.ctx.router.get_tool(name).await;
        if tool_def.is_none() && self.ctx.config.auto_load_toolsets {
            if let Some(toolset) = self.ctx.router.find_toolset_for_tool(name) {
                self.ctx.router.load(toolset).await;
                self.notify_tools_list_changed().await;
                tool_def = self.ctx.router.get_tool(name).await;
            }
        }

        if let Some(tool_def) = tool_def {
            return self.run_tool_definition(name, &tool_def, args).await;
        }

        // Not loaded — try to give an actionable hint.
        self.tool_not_loaded(name)
    }

    /// `call_tool`: run the named tool as `tools/call` would, but without
    /// requiring its toolset to be loaded and without changing `tools/list`.
    /// For clients that never see tools added after their first listing.
    ///
    /// A client approves tools by name, so its approval of `call_tool` says
    /// nothing about the target. `call_tool_policy` therefore decides, by the
    /// target's name and before anything of the target runs, whether this
    /// server lets the gateway run it.
    async fn dispatch_call_tool(
        &self,
        args: &Value,
    ) -> (CallToolResult, CallStatus, Option<String>) {
        let Some(target) = args["name"].as_str() else {
            return invalid_argument("name", "missing or not a string");
        };
        let target_args = match &args["arguments"] {
            Value::Null => json!({}),
            Value::Object(_) => args["arguments"].clone(),
            _ => return invalid_argument("arguments", "not an object"),
        };
        let refusal = call_tool_policy::refusal(target, self.call_tool_writes_allowed());
        // Before the lookup: `reload_server` is refused the same way on a
        // server that does not have it.
        if refusal == Some(call_tool_policy::Refusal::Never) {
            return tool_not_permitted(target, call_tool_policy::Refusal::Never);
        }
        let is_meta_tool = self.meta_tool_inputs.contains_key(target);
        if !is_meta_tool && self.ctx.router.find_toolset_for_tool(target).is_none() {
            return self.tool_not_loaded(target);
        }
        if let Some(refusal) = refusal {
            return tool_not_permitted(target, refusal);
        }
        if is_meta_tool {
            return Box::pin(self.dispatch_tool(target, &target_args)).await;
        }
        let tool_def = match self.ctx.router.get_tool(target).await {
            Some(def) => Some(def),
            None => self.ctx.router.tool_definition(target),
        };
        match tool_def {
            Some(def) => self.run_tool_definition(target, &def, &target_args).await,
            None => self.tool_not_loaded(target),
        }
    }

    /// Validate `args` against a domain tool and run it, mapping handler
    /// errors to structured results.
    async fn run_tool_definition(
        &self,
        name: &str,
        tool_def: &crate::tools::ToolDef,
        args: &Value,
    ) -> (CallToolResult, CallStatus, Option<String>) {
        {
            // Treat a required null as missing. The schema validator below
            // checks types and other declared constraints before dispatch.
            if let Some(missing) = first_missing_required(&tool_def.input_schema, args) {
                let reason = "missing".to_string();
                return (
                    CallToolResult::error_kind(
                        ToolErrorKind::InvalidArgument {
                            field: missing.clone(),
                            reason: reason.clone(),
                        },
                        format!("Argument '{missing}' is invalid: {reason}"),
                    ),
                    CallStatus::Error,
                    Some("invalid_argument".to_string()),
                );
            }
            if let Err(error) = tool_def.input_validator.validate(args) {
                return schema_argument_error(&tool_def.input_schema, &error);
            }
            return match (tool_def.handler)(args, self.ctx.clone()).await {
                Ok(result) => {
                    let status = call_status(&result);
                    // Structured errors carry their own kind in the body; plain-text
                    // errors fall back to "handler_error" via extract_error_kind.
                    let error_kind = extract_error_kind(&result);
                    (result, status, error_kind)
                }
                // A missing argument is the caller's mistake, not the tool
                // failing, and the two call for different reactions: retry with
                // the argument, versus conclude the operation is broken. The
                // `require_*` helpers already draw that line; `get_path` could
                // not, because returning a structured result would change 171
                // call sites — so it carries the distinction in the error chain
                // instead, and this is where it is read back out (#194).
                Err(e) if crate::tools::MissingArgument::field_in(&e).is_some() => {
                    let field = crate::tools::MissingArgument::field_in(&e)
                        .expect("guard matched")
                        .to_string();
                    let reason = "missing or not a string".to_string();
                    (
                        CallToolResult::error_kind(
                            ToolErrorKind::InvalidArgument {
                                field: field.clone(),
                                reason: reason.clone(),
                            },
                            format!("Argument '{field}' is invalid: {reason}"),
                        ),
                        CallStatus::Error,
                        Some("invalid_argument".to_string()),
                    )
                }
                // The write replaced the file, so whatever the handler made of
                // the error, the caller must reload before retrying (#418).
                Err(e) if crate::tools::readback_mismatch_path(&e).is_some() => {
                    let path = crate::tools::readback_mismatch_path(&e).expect("guard matched");
                    (
                        crate::tools::readback_mismatch_result(path, name),
                        CallStatus::Error,
                        Some("mutation_outcome_uncertain".to_string()),
                    )
                }
                Err(e) if kicad_editor_lock(&e).is_some() => {
                    let lock = kicad_editor_lock(&e).expect("guard matched");
                    let result = editor_lock_result(&lock, name);
                    let kind = extract_error_kind(&result);
                    (result, CallStatus::Error, kind)
                }
                // The file changed after the tool read it, and the writer
                // refused before replacing it: a refusal, as a structured
                // `conflict` from the tool would be.
                Err(e) if crate::tools::revision_conflict_path(&e).is_some() => {
                    let path = crate::tools::revision_conflict_path(&e).expect("guard matched");
                    (
                        crate::tools::revision_conflict_result(path, name),
                        CallStatus::Error,
                        Some("conflict".to_string()),
                    )
                }
                Err(e) if crate::tools::transaction_conflict(&e).is_some() => {
                    let (path, journal, kind) =
                        crate::tools::transaction_conflict(&e).expect("guard matched");
                    classify_transaction_conflict(path, journal, kind, name)
                }
                // Copperpour's own lock directory could not be prepared
                // (for example a regular file where the lock directory
                // belongs, Windows error 183 in #1395): the lock state is
                // the failed subject, so this is a `conflict` refusal
                // naming it, whatever tool reached the lock first.
                Err(e) if crate::tools::lock_directory_unavailable_in(&e).is_some() => {
                    let (lock_directory, reason) =
                        crate::tools::lock_directory_unavailable_in(&e).expect("guard matched");
                    (
                        crate::tools::lock_directory_refusal(lock_directory, reason, name),
                        CallStatus::Error,
                        Some("conflict".to_string()),
                    )
                }
                Err(e) => {
                    if let Some(refusal) = e
                        .chain()
                        .find_map(|cause| crate::tools::non_regular_write_refusal(cause, name))
                    {
                        let kind = extract_error_kind(&refusal);
                        return (refusal, CallStatus::Error, kind);
                    }
                    warn!(tool = %name, error = %e, "tool handler returned anyhow::Error");
                    let kind = ToolErrorKind::HandlerError {
                        reason: e.to_string(),
                    };
                    (
                        CallToolResult::error_kind(kind, format!("Tool error: {}", e)),
                        CallStatus::Error,
                        Some("handler_error".to_string()),
                    )
                }
            };
        }
    }

    /// The refusal for a tool that is not loaded, or not known at all.
    fn tool_not_loaded(&self, name: &str) -> (CallToolResult, CallStatus, Option<String>) {
        match self.ctx.router.find_toolset_for_tool(name) {
            Some(toolset) => {
                let kind = ToolErrorKind::ToolsetNotLoaded {
                    toolset: toolset.to_string(),
                    tool: name.to_string(),
                };
                let msg = format!(
                    "Tool '{}' is in toolset '{}' which is not currently loaded. \
                     Call load_toolset('{}') first, then retry.",
                    name, toolset, toolset
                );
                (
                    CallToolResult::error_kind(kind, msg),
                    CallStatus::NotFound,
                    Some("toolset_not_loaded".to_string()),
                )
            }
            None => {
                let kind = ToolErrorKind::UnknownTool {
                    tool: name.to_string(),
                };
                let msg = format!(
                    "Tool '{}' not found. Use list_toolboxes() to see available toolsets.",
                    name
                );
                (
                    CallToolResult::error_kind(kind, msg),
                    CallStatus::NotFound,
                    Some("unknown_tool".to_string()),
                )
            }
        }
    }

    /// Look for KiCad's socket again on each IPC call (#32). For an address
    /// that was detected at startup, or not found at all.
    pub fn enable_ipc_rediscovery(&self) {
        self.ctx.enable_ipc_rediscovery();
    }

    #[cfg(all(test, unix))]
    pub(crate) fn set_ipc_kicad_dir_for_test(&self, dir: std::path::PathBuf) {
        self.ctx.set_ipc_kicad_dir_for_test(dir);
    }

    #[cfg(all(test, unix))]
    pub(crate) fn ipc_context_for_test(&self) -> &crate::tools::ToolContext {
        &self.ctx
    }

    async fn notify_tools_list_changed(&self) {
        let notification = JsonRpcNotification::new(TOOLS_LIST_CHANGED, None);
        let Ok(json) = serde_json::to_string(&notification) else {
            return;
        };

        // HTTP/SSE clients: wrap the JSON in an SSE event. (Unchanged path.)
        {
            let event = Event::default().data(json.clone());
            let mut senders = self.sse_senders.write().await;
            senders.retain(|tx| tx.try_send(event.clone()).is_ok());
        }

        // stdio (and any other raw-line transport): deliver the JSON directly.
        // try_send is non-blocking, so emitting a notification from inside
        // request handling can never block on a full channel and deadlock the
        // request that triggered it; a dropped sink is pruned like the SSE case.
        {
            let mut sinks = self.notif_sinks.write().await;
            sinks.retain(|tx| tx.try_send(json.clone()).is_ok());
        }
    }
}

tokio::task_local! {
    /// The progress channel of the request being handled, when its transport
    /// gave it one (see `McpHandler::handle_message_with_progress`).
    static REQUEST_PROGRESS: mpsc::Sender<String>;
}

async fn with_request_progress<F: std::future::Future>(
    progress: mpsc::Sender<String>,
    future: F,
) -> F::Output {
    REQUEST_PROGRESS.scope(progress, future).await
}

/// The `unsafe_file_fallback` reason for a board write KiCad's lock refused.
fn board_lock_reason(lock: &crate::tools::LockedDocument<'_>) -> &'static str {
    if lock.inspection_error.is_some() {
        "kicad_lock_unreadable"
    } else {
        "kicad_lock_present"
    }
}

/// The KiCad editor lock anywhere in `error`'s chain.
fn kicad_editor_lock(error: &anyhow::Error) -> Option<crate::tools::LockedDocument<'_>> {
    error.chain().find_map(crate::tools::kicad_editor_lock)
}

/// Keep the same editor-lock diagnostics when a tool attaches its own outcome.
pub(crate) fn editor_lock_result(
    lock: &crate::tools::LockedDocument<'_>,
    operation: &str,
) -> CallToolResult {
    if lock
        .path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("kicad_pcb"))
    {
        let path = lock.path.display().to_string();
        let reason = board_lock_reason(lock).to_string();
        CallToolResult::error_kind(
            ToolErrorKind::UnsafeFileFallback {
                path: path.clone(),
                reason: reason.clone(),
            },
            format!(
                "Board '{path}' cannot be replaced safely ({reason}): a KiCad editor lock appeared before the committed write, so saved-file authority cannot be proven. Copperpour did not modify it. Close or recover Pcbnew, reconcile any unsaved work, and save the authoritative state. Retry only after confirming that no KiCad process owns the board and the lock is gone."
            ),
        )
    } else {
        crate::tools::schematic_editor_lock_refusal(operation, lock)
    }
}

/// Classify a durable multi-file transaction conflict that propagated out of a
/// tool handler to dispatch.
fn classify_transaction_conflict(
    path: &std::path::Path,
    journal: &std::path::Path,
    kind: copperpour_sexp::TransactionConflictKind,
    name: &str,
) -> (CallToolResult, CallStatus, Option<String>) {
    match kind {
        copperpour_sexp::TransactionConflictKind::BeforeImage => (
            crate::tools::revision_conflict_result(path, name),
            CallStatus::Error,
            Some("conflict".to_string()),
        ),
        copperpour_sexp::TransactionConflictKind::Recovery => (
            crate::tools::stuck_transaction_journal_result(journal, path, name),
            CallStatus::Error,
            Some("conflict".to_string()),
        ),
        copperpour_sexp::TransactionConflictKind::AfterImage => (
            crate::tools::transaction_after_image_result(journal, path, name),
            CallStatus::Error,
            Some("mutation_outcome_uncertain".to_string()),
        ),
    }
}

/// Sum of content bytes in a `CallToolResult` — used for observability size
/// accounting. Images are counted by their (already-base64-encoded) data len,
/// which matches what the client sees over the wire.
/// The first name in a schema's `"required"` list that `args` does not carry,
/// in the order the schema lists them.
///
/// A JSON `null` counts as absent: `{"query": null}` is a caller who has not
/// supplied a query, and every `as_str()`/`as_array()` read would treat it the
/// same way.
fn first_missing_required(schema: &Value, args: &Value) -> Option<String> {
    schema
        .get("required")?
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str())
        .find(|key| args.get(*key).map(Value::is_null).unwrap_or(true))
        .map(str::to_string)
}

fn result_content_bytes(result: &CallToolResult) -> usize {
    result
        .content
        .iter()
        .map(|c| match c {
            ToolContent::Text { text } => text.len(),
            ToolContent::Image { data, .. } => data.len(),
        })
        .sum()
}

/// A missing *path* argument must reach the caller as `invalid_argument`
/// naming the field, exactly as a missing string argument does.
///
/// These assertions live here rather than beside the tools because the
/// distinction is made here: `get_path` returns an `anyhow::Error` (171 call
/// sites depend on that shape), carrying `MissingArgument` for the dispatch to
/// read back out. A test that calls a handler directly cannot see this — it
/// only sees the `Err` — which is why `library.rs`'s argument tests could not
/// cover path arguments and had to supply them to reach the assertion they
/// wanted (#194).
#[cfg(test)]
mod path_argument_taxonomy_tests {
    use super::*;
    use crate::tools::ServerConfig;

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    fn error_json(result: &CallToolResult) -> Value {
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text content, got {other:?}"),
        };
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"))
    }

    #[tokio::test]
    async fn a_missing_path_argument_is_invalid_argument_naming_the_field() {
        let handler = handler().await;
        // One per family, and each argument name differs, so this cannot pass
        // by a single handler happening to be well behaved. 150 registered
        // tools read a path through `get_path` before anything else, so this
        // is the common shape of a mistyped call, not an edge case.
        for (tool, field) in [
            ("list_symbols_in_library", "library_path"),
            ("get_board_info", "board"),
            ("list_schematic_components", "schematic"),
            ("get_project_info", "path"),
        ] {
            let (result, status, kind) = handler.dispatch_tool(tool, &json!({})).await;
            assert!(result.is_error, "{tool}: a missing path must fail");
            assert!(matches!(status, CallStatus::Error), "{tool}");
            assert_eq!(
                kind.as_deref(),
                Some("invalid_argument"),
                "{tool}: observability must record the argument error, not \
                 handler_error — that is the field a caller filters on"
            );
            let parsed = error_json(&result);
            assert_eq!(parsed["error"]["kind"], "invalid_argument", "{tool}");
            assert_eq!(
                parsed["error"]["field"], field,
                "{tool} must name the path argument it wanted"
            );
        }
    }

    /// The other half of the contract: a path that is *present* but unusable is
    /// the handler trying and failing, and must not be relabelled as the
    /// caller's mistake. Collapsing these two would make "you forgot an
    /// argument" indistinguishable from "that file is not there".
    #[tokio::test]
    async fn a_present_but_unusable_path_is_not_an_argument_error() {
        let handler = handler().await;
        let missing_file = std::env::temp_dir().join("konnect-194-does-not-exist.kicad_pcb");
        let (result, _, kind) = handler
            .dispatch_tool(
                "get_board_info",
                &json!({ "board": missing_file.display().to_string() }),
            )
            .await;
        assert!(result.is_error, "a missing file must still fail");
        assert_ne!(
            kind.as_deref(),
            Some("invalid_argument"),
            "the argument was supplied and well formed; the file is what is wrong"
        );
    }
}

/// Every tool that declares an argument required must refuse the call when it
/// is absent — not substitute a value, do the work, and report success.
///
/// Driven through the dispatch so one table can cover tools from eight
/// different modules. The read-only half of #218: none of these damaged a
/// file, but each returned a confident answer to a question nobody asked.
/// `search_symbols` with no query returned the first 50 symbols across every
/// installed library; `suggest_jlcpcb_alternatives` with neither `value` nor
/// `footprint` returned the five cheapest in-stock parts in the whole JLCPCB
/// database as "alternatives" for a component that was never named.
#[cfg(test)]
mod required_argument_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// A board lock that could not be inspected is reported as unreadable,
    /// wherever in the error's chain the lock error sits.
    #[test]
    fn an_unreadable_board_lock_keeps_its_reason() {
        let reason = |inspection_error: Option<&str>| {
            let error = anyhow::Error::new(copperpour_sexp::SexpError::KiCadEditorLocked {
                path: "a.kicad_pcb".into(),
                lock_path: "~a.kicad_pcb.lck".into(),
                inspection_error: inspection_error.map(str::to_owned),
            })
            .context("writing the board");
            board_lock_reason(&kicad_editor_lock(&error).unwrap())
        };
        assert_eq!(reason(None), "kicad_lock_present");
        assert_eq!(reason(Some("permission denied")), "kicad_lock_unreadable");
    }

    /// Schematic locks formatted through `editor_lock_result` reuse the shared
    /// formatter's verbatim-prefix stripping, operation naming, and
    /// inspection-error wording (#1310).
    #[test]
    fn schematic_editor_lock_result_reuses_display_path_and_inspection_error() {
        let format_lock = |inspection_error: Option<&str>| {
            let lock = crate::tools::LockedDocument {
                path: std::path::Path::new(r"\\?\C:\p\a.kicad_sch"),
                lock_path: std::path::Path::new(r"\\?\C:\p\~a.kicad_sch.lck"),
                inspection_error,
            };
            let result = editor_lock_result(&lock, "connect_pins");
            assert!(result.is_error, "{result:?}");
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("{result:?}");
            };
            assert!(!text.contains(r"\\?\"), "{text}");
            let body: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(
                body["error"],
                json!({"kind": "conflict", "paths": [r"C:\p\a.kicad_sch"]}),
                "{body}"
            );
            body["message"].as_str().unwrap().to_owned()
        };

        let present = format_lock(None);
        assert_eq!(
            present,
            r"KiCad's editor lock 'C:\p\~a.kicad_sch.lck' is present, so connect_pins wrote nothing to 'C:\p\a.kicad_sch'. Save and close the schematic in Eeschema, then retry. Remove a stale lock only after confirming that no editor owns the file."
        );

        let unreadable = format_lock(Some("permission denied"));
        assert!(!unreadable.contains("is present"), "{unreadable}");
        assert_eq!(
            unreadable,
            r"KiCad's editor lock 'C:\p\~a.kicad_sch.lck' could not be checked (permission denied), so connect_pins wrote nothing to 'C:\p\a.kicad_sch'. Make the lock path readable, then retry."
        );
    }

    #[test]
    fn transaction_conflict_dispatch_classifies_all_three_kinds() {
        use copperpour_sexp::TransactionConflictKind;
        let path = std::path::Path::new("/proj/sheet.kicad_sch");
        let journal = std::path::Path::new("/proj/.copperpour-transaction-abc.json");

        let (before, status, code) = classify_transaction_conflict(
            path,
            journal,
            TransactionConflictKind::BeforeImage,
            "renumber_sheet_pages",
        );
        assert!(matches!(status, CallStatus::Error));
        assert_eq!(code.as_deref(), Some("conflict"));
        assert_eq!(extract_error_kind(&before).as_deref(), Some("conflict"));

        let (recovery, status, code) = classify_transaction_conflict(
            path,
            journal,
            TransactionConflictKind::Recovery,
            "renumber_sheet_pages",
        );
        assert!(matches!(status, CallStatus::Error));
        assert_eq!(code.as_deref(), Some("conflict"));
        assert_eq!(extract_error_kind(&recovery).as_deref(), Some("conflict"));
        let crate::mcp::protocol::ToolContent::Text { text } = &recovery.content[0] else {
            panic!("{recovery:?}");
        };
        assert!(text.contains("copperpour transaction status"), "{text}");
        assert!(text.contains("copperpour transaction recover"), "{text}");

        let (after, status, code) = classify_transaction_conflict(
            path,
            journal,
            TransactionConflictKind::AfterImage,
            "renumber_sheet_pages",
        );
        assert!(matches!(status, CallStatus::Error));
        assert_eq!(code.as_deref(), Some("mutation_outcome_uncertain"));
        assert_eq!(
            extract_error_kind(&after).as_deref(),
            Some("mutation_outcome_uncertain")
        );
    }

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    /// A build without an integration doesn't register its tools (#210): a
    /// call to one is refused as `unknown_tool`, as a misspelt name is, and
    /// `list_toolboxes` leaves out a toolset with no tools left.
    #[tokio::test]
    async fn a_compiled_out_tool_is_unknown_and_an_empty_toolset_unlisted() {
        let handler = handler().await;
        // A compiled-in download finds an existing catalog instead of fetching
        // one, and the Freerouting check a missing JAR instead of searching.
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("jlcpcb.db");
        std::fs::write(&catalog, "").unwrap();
        for (tool, args, compiled_in) in [
            ("search_jlcpcb_parts", json!({}), cfg!(feature = "jlcpcb")),
            (
                "download_jlcpcb_database",
                json!({ "output_path": catalog }),
                cfg!(feature = "jlcpcb"),
            ),
            (
                "check_freerouting",
                json!({ "jar_path": dir.path().join("freerouting.jar") }),
                cfg!(feature = "freerouting"),
            ),
        ] {
            let (result, _, kind) = handler.dispatch_tool(tool, &args).await;
            assert_eq!(
                kind.as_deref() == Some("unknown_tool"),
                !compiled_in,
                "{tool}"
            );
            if compiled_in && tool == "download_jlcpcb_database" {
                let Some(crate::mcp::protocol::ToolContent::Text { text }) = result.content.first()
                else {
                    panic!("{tool}: expected text, got {:?}", result.content);
                };
                let body: Value = serde_json::from_str(text).unwrap();
                assert_eq!(body["status"], "already_exists", "{body}");
                assert_eq!(body["path"], json!(catalog), "{body}");
            }
        }
        let listed = crate::router::registry::ALL_TOOLSETS
            .iter()
            .any(|toolset| toolset.name == "integration");
        assert_eq!(
            listed,
            cfg!(any(feature = "jlcpcb", feature = "freerouting"))
        );
    }

    #[tokio::test]
    async fn a_missing_required_argument_is_refused_by_name() {
        let handler = handler().await;
        // (tool, args supplying everything except the one under test, field).
        // A path argument is supplied where the handler reads one first, so
        // the assertion is about the field named rather than whichever
        // argument happens to be checked earliest.
        let sch = std::env::temp_dir().join("konnect-218.kicad_sch");
        let s = sch.display().to_string();
        let cases: Vec<(&str, Value, &str)> = vec![
            ("search_symbols", json!({}), "query"),
            ("search_footprints", json!({}), "query"),
            #[cfg(feature = "jlcpcb")]
            ("search_jlcpcb_parts", json!({}), "query"),
            ("search_templates", json!({}), "query"),
            #[cfg(feature = "jlcpcb")]
            (
                "suggest_jlcpcb_alternatives",
                json!({ "footprint": "0402" }),
                "value",
            ),
            #[cfg(feature = "jlcpcb")]
            (
                "suggest_jlcpcb_alternatives",
                json!({ "value": "10k" }),
                "footprint",
            ),
            (
                "batch_delete_schematic_wire",
                json!({ "schematic": s }),
                "uuids",
            ),
            ("batch_add_wire", json!({ "schematic": s }), "wires"),
            ("batch_add_junction", json!({ "schematic": s }), "positions"),
            (
                "batch_delete_no_connect",
                json!({ "schematic": s }),
                "positions",
            ),
            ("batch_rotate_labels", json!({ "schematic": s }), "labels"),
            (
                "batch_add_schematic_net_label",
                json!({ "schematic": s }),
                "labels",
            ),
            (
                "bulk_move_schematic_components",
                json!({ "schematic": s, "dx": 1.0, "dy": 1.0 }),
                "references",
            ),
            (
                "batch_get_schematic_pin_locations",
                json!({ "schematic": s }),
                "references",
            ),
        ];

        for (tool, args, field) in cases {
            let (result, _, kind) = handler.dispatch_tool(tool, &args).await;
            assert!(result.is_error, "{tool}: a missing {field} must be refused");
            assert_eq!(
                kind.as_deref(),
                Some("invalid_argument"),
                "{tool}: must record an argument error, not handler_error"
            );
            let text = match result.content.first() {
                Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
                other => panic!("{tool}: expected text, got {other:?}"),
            };
            let parsed: Value =
                serde_json::from_str(&text).unwrap_or_else(|e| panic!("{tool}: {e}: {text}"));
            assert_eq!(parsed["error"]["kind"], "invalid_argument", "{tool}");
            assert_eq!(
                parsed["error"]["field"], field,
                "{tool} must name the argument it wanted: {text}"
            );
        }
    }

    /// The advertised `side` enum is enforced at dispatch, so widening it to
    /// four edges is what makes `top` and `bottom` reachable at all. Every
    /// other test of this feature calls the handlers directly and never passes
    /// through this validator, so a schema narrowed back to two edges would
    /// leave the whole feature unreachable with the entire suite still green.
    /// The `middle` case is this test's own positive control: if it stops
    /// being refused, the validator is not running and the rest proves nothing.
    #[tokio::test]
    async fn the_dispatch_accepts_all_four_sheet_pin_edges_and_refuses_a_fifth() {
        let handler = handler().await;
        let schematic_path = std::env::temp_dir().join("konnect-sides.kicad_sch");
        let schematic_path_string = schematic_path.display().to_string();

        // Each tool gets only its own arguments: the records are closed, so a
        // stray key is refused before `side` is ever looked at.
        let args_for = |tool: &str, side: &str| match tool {
            "add_sheet_pin" => {
                json!({ "schematic": schematic_path_string, "sheet_name": "A", "pin_name": "P",
                                       "pin_type": "input", "x": 50.0, "y": 60.0, "side": side })
            }
            "edit_sheet_pin" => {
                json!({ "schematic": schematic_path_string, "sheet_name": "A", "pin_name": "P",
                                        "side": side })
            }
            _ => json!({ "schematic": schematic_path_string, "sheet_name": "A", "side": side }),
        };

        for tool in ["add_sheet_pin", "edit_sheet_pin", "import_sheet_pins"] {
            for side in ["right", "left", "top", "bottom"] {
                let args = args_for(tool, side);
                let (result, _, _) = handler.dispatch_tool(tool, &args).await;
                if result.is_error {
                    let text = match result.content.first() {
                        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
                        other => panic!("{tool}/{side}: expected text, got {other:?}"),
                    };
                    let parsed: Value = serde_json::from_str(&text)
                        .unwrap_or_else(|e| panic!("{tool}/{side}: {e}: {text}"));
                    assert_ne!(
                        parsed["error"]["field"], "side",
                        "{tool}: the schema refused the advertised edge {side}: {text}"
                    );
                }
            }

            let args = args_for(tool, "middle");
            let (result, _, _) = handler.dispatch_tool(tool, &args).await;
            assert!(
                result.is_error,
                "{tool}: control — an edge that does not exist must be refused"
            );
            let text = match result.content.first() {
                Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
                other => panic!("{tool}: expected text, got {other:?}"),
            };
            let parsed: Value =
                serde_json::from_str(&text).unwrap_or_else(|e| panic!("{tool}: {e}: {text}"));
            assert_eq!(
                parsed["error"]["field"], "side",
                "{tool}: control — the refusal must name `side`, or this test is inert: {text}"
            );
        }
    }

    /// An explicitly empty list is a coherent request — "operate on nothing" —
    /// and must stay distinguishable from forgetting to say what to operate
    /// on. Refusing both would trade one conflated pair for another.
    #[tokio::test]
    async fn an_explicitly_empty_list_is_not_an_argument_error() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let sch = dir.path().join("empty.kicad_sch");
        std::fs::write(
            &sch,
            "(kicad_sch\n\t(version 20250114)\n\t(generator \"eeschema\")\n\t\
             (uuid \"r\")\n\t(paper \"A4\")\n\t(lib_symbols)\n)\n",
        )
        .unwrap();

        let (_, _, kind) = handler
            .dispatch_tool(
                "batch_delete_schematic_wire",
                &json!({ "schematic": sch.display().to_string(), "uuids": [] }),
            )
            .await;
        assert_ne!(
            kind.as_deref(),
            Some("invalid_argument"),
            "an empty uuids list is a request to delete nothing, not a mistake"
        );
    }

    #[tokio::test]
    async fn a_kicad_schematic_lock_is_a_typed_conflict() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let schematic = directory.path().join("locked.kicad_sch");
        let lock = directory.path().join("~locked.kicad_sch.lck");
        let source = "(kicad_sch\n\t(version 20250114)\n\t(generator \"eeschema\")\n\t\
                      (uuid \"r\")\n\t(paper \"A4\")\n\t(lib_symbols)\n)\n";
        std::fs::write(&schematic, source).unwrap();
        std::fs::write(
            &lock,
            r#"{"username":"konnect-test","hostname":"test-host"}"#,
        )
        .unwrap();

        let (result, status, kind) = handler
            .dispatch_tool(
                "add_wire",
                &json!({
                    "schematic": schematic.display().to_string(),
                    "x1": 10.0,
                    "y1": 10.0,
                    "x2": 20.0,
                    "y2": 10.0
                }),
            )
            .await;

        assert!(result.is_error);
        assert_eq!(status, CallStatus::Error);
        assert_eq!(kind.as_deref(), Some("conflict"));
        let text = match result.content.first() {
            Some(ToolContent::Text { text }) => text,
            other => panic!("expected text, got {other:?}"),
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "conflict");
        assert_eq!(
            body["error"]["paths"],
            json!([schematic.display().to_string()])
        );
        assert_eq!(std::fs::read_to_string(schematic).unwrap(), source);
        assert!(lock.exists());
    }

    #[tokio::test]
    async fn a_kicad_board_lock_is_a_typed_unsafe_file_fallback() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let board = directory.path().join("locked.kicad_pcb");
        let lock = directory.path().join("~locked.kicad_pcb.lck");
        let source = "(kicad_pcb (version 20240108) (generator pcbnew))\n";
        std::fs::write(&board, source).unwrap();
        std::fs::write(&lock, "lock ownership cannot be inferred").unwrap();

        let (result, status, kind) = handler
            .dispatch_tool(
                "add_mounting_hole",
                &json!({
                    "board": board.display().to_string(),
                    "x": 10.0,
                    "y": 10.0,
                    "reference": "H1"
                }),
            )
            .await;

        assert!(result.is_error);
        assert_eq!(status, CallStatus::Error);
        assert_eq!(kind.as_deref(), Some("unsafe_file_fallback"));
        let text = match result.content.first() {
            Some(ToolContent::Text { text }) => text,
            other => panic!("expected text, got {other:?}"),
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "unsafe_file_fallback");
        assert_eq!(body["error"]["reason"], "kicad_lock_present");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), source);
        assert!(lock.exists());
    }
}

/// Every registered tool refuses a call that omits its required arguments.
///
/// Exhaustive rather than a sample, and safe to be exhaustive *because of* the
/// check it tests: with every required argument absent the dispatch refuses
/// before the handler runs, so no tool touches a file, a board, or the
/// network. Removing the check would make this both fail and unsafe, which is
/// the right relationship between a guard and its test.
///
/// Check the missing-argument diagnostic for every registered tool. The
/// schema validator separately rejects explicitly supplied wrong types.
#[cfg(test)]
mod every_tool_enforces_its_required_arguments {
    use super::*;
    use crate::router::registry;
    use crate::tools::ServerConfig;

    #[tokio::test]
    async fn calling_any_tool_with_no_arguments_names_its_first_required_one() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");

        let mut checked = 0usize;
        let mut wrong = Vec::new();

        for toolset in registry::ALL_TOOLSETS {
            for def in registry::tools_for(toolset.name).unwrap_or_default() {
                let Some(first) = def.input_schema["required"]
                    .as_array()
                    .and_then(|r| r.first())
                    .and_then(|v| v.as_str())
                else {
                    continue; // no required arguments to omit
                };

                let (result, _, kind) = handler.dispatch_tool(def.name, &json!({})).await;
                checked += 1;

                if !result.is_error || kind.as_deref() != Some("invalid_argument") {
                    wrong.push(format!(
                        "{}: expected invalid_argument naming '{first}', got kind={:?} \
                         is_error={}",
                        def.name, kind, result.is_error
                    ));
                    continue;
                }
                let text = match result.content.first() {
                    Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
                    other => {
                        wrong.push(format!("{}: expected text, got {other:?}", def.name));
                        continue;
                    }
                };
                match serde_json::from_str::<Value>(&text) {
                    Ok(parsed) if parsed["error"]["field"] == json!(first) => {}
                    Ok(parsed) => wrong.push(format!(
                        "{}: named '{}', schema lists '{first}' first",
                        def.name, parsed["error"]["field"]
                    )),
                    Err(e) => wrong.push(format!("{}: {e}: {text}", def.name)),
                }
            }
        }

        assert!(
            checked > 150,
            "expected to cover most of the catalogue, only checked {checked}"
        );
        assert!(
            wrong.is_empty(),
            "{} of {checked} tools do not refuse a call with no arguments:\n  {}",
            wrong.len(),
            wrong.join("\n  ")
        );
    }
}

#[cfg(test)]
mod reliability_contract_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    #[tokio::test]
    async fn reliability_contract_outcome_survives_the_served_dispatch() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("review.kicad_sch");
        std::fs::write(
            &schematic,
            "(kicad_sch\n\t(version 20250114)\n\t(generator \"eeschema\")\n\t\
             (uuid \"00000000-0000-0000-0000-000000000001\")\n\t(paper \"A4\")\n\t\
             (lib_symbols)\n)\n",
        )
        .unwrap();

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "run_design_review",
                    "arguments": {"schematic": schematic.display().to_string()}
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("successful JSON-RPC response");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        let body: Value = serde_json::from_str(text).expect("tool body is JSON");
        assert!(
            ["complete", "partial", "failed", "uncertain"]
                .contains(&body["outcome"]["status"].as_str().unwrap_or("")),
            "served tools/call lost the shared outcome: {body}"
        );
        assert_eq!(body["outcome"]["target"], schematic.display().to_string());
    }
}

#[cfg(test)]
mod no_connect_carry_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    const CARRY: &str = include_str!("../../tests/fixtures/no_connect_carry_kicad10.kicad_sch");
    const R2_MARKER: &str = "1a251b9a-30be-43fa-bf5f-04706ed82788";

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    async fn call(handler: &McpHandler, name: &str, arguments: Value) -> Value {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            }))
            .await
            .expect("request returns a response");
        response.result.expect("successful JSON-RPC response")
    }

    fn text_body(result: &Value) -> Value {
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        serde_json::from_str(text).expect("tool body is JSON")
    }

    /// `no_connects_moved` and `no_connects_moved_count` are public response
    /// fields (#626); prove they survive the served `tools/call` boundary with
    /// the marker actually written to the file.
    #[tokio::test]
    async fn a_move_reports_the_marker_it_carried_across_the_served_dispatch() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("carry.kicad_sch");
        std::fs::write(&schematic, CARRY).unwrap();

        let result = call(
            &handler,
            "move_schematic_component",
            json!({
                "schematic": schematic.display().to_string(),
                "reference": "R2",
                "x": 154.94,
                "y": 163.83
            }),
        )
        .await;
        assert_ne!(result["isError"], json!(true), "{result}");
        let body = text_body(&result);
        assert_eq!(body["no_connects_moved_count"], 1, "{body}");
        assert_eq!(body["no_connects_moved"][0]["uuid"], R2_MARKER, "{body}");
        assert_eq!(body["junctions_added_count"], 0, "{body}");
        assert!(std::fs::read_to_string(&schematic)
            .unwrap()
            .contains("(at 154.94 160.02)"));
    }

    /// The refusal has to survive the same boundary, structured and with the
    /// file untouched — a caller that only sees `isError` still must not be
    /// told a placement change happened.
    #[tokio::test]
    async fn an_unfollowable_marker_refuses_across_the_served_dispatch() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("carry.kicad_sch");
        std::fs::write(&schematic, CARRY).unwrap();

        let result = call(
            &handler,
            "move_schematic_component",
            json!({
                "schematic": schematic.display().to_string(),
                "reference": "R3",
                "x": 101.6,
                "y": 101.6
            }),
        )
        .await;
        assert_eq!(result["isError"], json!(true), "{result}");
        let body = text_body(&result);
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(std::fs::read_to_string(&schematic).unwrap(), CARRY);
    }
}

#[cfg(test)]
mod active_layer_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    #[tokio::test]
    async fn set_active_layer_refusal_survives_served_dispatch_without_writing() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("safe.kicad_pcb");
        let original = b"(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(setup\n\t\t(pad_to_mask_clearance 0)\n\t)\n)\n";
        std::fs::write(&board, original).unwrap();

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 610,
                "method": "tools/call",
                "params": {
                    "name": "set_active_layer",
                    "arguments": {
                        "board": board.display().to_string(),
                        "layer": "B.Cu"
                    }
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("JSON-RPC tool result");
        assert_eq!(result["isError"], true);
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        let body: Value = serde_json::from_str(text).expect("tool body is JSON");

        assert_eq!(body["error"]["kind"], "unsupported_capability");
        assert_eq!(body["error"]["capability"], "set_active_layer");
        assert_eq!(std::fs::read(&board).unwrap(), original);
    }
}

#[cfg(test)]
mod current_board_template_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    #[tokio::test]
    async fn create_project_board_is_refused_by_add_net_without_writing() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();

        let create = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 631,
                "method": "tools/call",
                "params": {
                    "name": "create_project",
                    "arguments": {
                        "path": dir.path().display().to_string(),
                        "name": "current"
                    }
                }
            }))
            .await
            .expect("create_project returns a response");
        let create_result = create.result.expect("JSON-RPC tool result");
        assert_ne!(create_result["isError"], true, "{create_result}");

        let board = dir.path().join("current.kicad_pcb");
        let original = std::fs::read(&board).expect("created board");
        let original_text = std::str::from_utf8(&original).unwrap();
        assert!(original_text.contains("(version 20260206)"));
        assert!(!original_text.contains("\n\t(net "));

        let add_net = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 632,
                "method": "tools/call",
                "params": {
                    "name": "add_net",
                    "arguments": {
                        "board": board.display().to_string(),
                        "net_name": "PROBE_NET"
                    }
                }
            }))
            .await
            .expect("add_net returns a response");
        let add_net_result = add_net.result.expect("JSON-RPC tool result");
        assert_eq!(add_net_result["isError"], true, "{add_net_result}");
        let error_body: Value = serde_json::from_str(
            add_net_result["content"][0]["text"]
                .as_str()
                .expect("tool returns JSON text"),
        )
        .expect("tool body is JSON");
        assert_eq!(error_body["error"]["kind"], "unsupported_capability");
        assert!(
            error_body["message"]
                .as_str()
                .is_some_and(|text| text.contains("KiCad 10")),
            "{error_body}"
        );
        assert_eq!(
            std::fs::read(&board).unwrap(),
            original,
            "the refused operation must not change the generated board"
        );
    }
}

#[cfg(test)]
mod legacy_add_net_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;
    use std::path::Path;

    fn body(response: JsonRpcResponse) -> Value {
        let result = response.result.expect("JSON-RPC tool result");
        assert_ne!(result["isError"], true, "{result}");
        serde_json::from_str(
            result["content"][0]["text"]
                .as_str()
                .expect("tool returns JSON text"),
        )
        .expect("tool body is JSON")
    }

    async fn call_add_net(handler: &McpHandler, board: &Path, name: &str) -> Value {
        body(
            handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 631,
                    "method": "tools/call",
                    "params": {
                        "name": "add_net",
                        "arguments": {
                            "board": board.display().to_string(),
                            "net_name": name
                        }
                    }
                }))
                .await
                .expect("add_net returns a response"),
        )
    }

    #[tokio::test]
    async fn served_add_net_is_idempotent_and_reaches_the_board_logic() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("legacy.kicad_pcb");
        let original = b"(kicad_pcb\n\t(version 20241229)\n\t(net 0 \"\")\n\t(net 7 \"GND\")\n)\n";
        std::fs::write(&board, original).unwrap();

        let existing = call_add_net(&handler, &board, "GND").await;
        assert_eq!(existing["net_id"], 7);
        assert_eq!(existing["created"], false);
        assert_eq!(std::fs::read(&board).unwrap(), original);

        let created = call_add_net(&handler, &board, "PROBE_NET").await;
        assert_eq!(created["net_id"], 8);
        assert_eq!(created["created"], true);
        let after_create = std::fs::read(&board).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&after_create)
                .matches("\"PROBE_NET\"")
                .count(),
            1
        );

        let repeated = call_add_net(&handler, &board, "PROBE_NET").await;
        assert_eq!(repeated["net_id"], 8);
        assert_eq!(repeated["created"], false);
        assert_eq!(std::fs::read(&board).unwrap(), after_create);
    }
}

#[cfg(test)]
mod annotate_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// `annotate_schematic`'s `outcome`, `assigned` and `unresolved` are
    /// public response fields (#454); prove they survive the served
    /// `tools/call` boundary on the KiCad-authored duplicate fixture.
    #[tokio::test]
    async fn annotate_outcome_and_unresolved_survive_the_served_dispatch() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("annotate.kicad_sch");
        std::fs::write(
            &schematic,
            include_str!("../../tests/fixtures/annotate_duplicates.kicad_sch"),
        )
        .unwrap();

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "annotate_schematic",
                    "arguments": {"schematic": schematic.display().to_string()}
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        let body: Value = serde_json::from_str(text).expect("tool body is JSON");
        assert_eq!(body["outcome"]["status"], "partial", "{body}");
        assert_eq!(body["assigned"].as_array().map(Vec::len), Some(2), "{body}");
        assert_eq!(body["unresolved"][0]["reference"], "R1", "{body}");
        assert_eq!(body["written"], true, "{body}");
        // The fixture names one project and no .kicad_pro sits beside it, so
        // that project is selected and reported.
        assert_eq!(body["project"], "adj", "{body}");
        assert_eq!(body["assigned"][0]["project"], "adj", "{body}");
        assert_eq!(body["unresolved"][0]["project"], "adj", "{body}");
    }

    /// `schematic_scope: "hierarchy"` (#42) through the served dispatch, on
    /// the nested fixture: a crystal left unannotated on a cell instance is
    /// numbered from the root, and the file read back shows it.
    #[tokio::test]
    async fn a_hierarchy_call_survives_the_served_dispatch() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        // The fixture is fully annotated. Its one "Y3" is the crystal's record
        // on north/west, page 11; its `Reference` property shows south/east's
        // Y1, the first of its instances in page order. The record is left `Y?`.
        let cell = include_str!("../../tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch");
        assert_eq!(cell.matches("\"Y3\"").count(), 1);
        assert_eq!(cell.matches("(reference \"Y3\")").count(), 1);
        let cell = cell.replace("(reference \"Y3\")", "(reference \"Y?\")");
        for (name, content) in [
            (
                "nested_pages.kicad_pro",
                include_str!(
                    "../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"
                ),
            ),
            (
                "nested_pages.kicad_sch",
                include_str!(
                    "../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
                ),
            ),
            (
                "bank.kicad_sch",
                include_str!("../../tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"),
            ),
            ("cell.kicad_sch", cell.as_str()),
        ] {
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        let root = dir
            .path()
            .join("nested_pages.kicad_sch")
            .display()
            .to_string();
        let call = |id: i64, arguments: Value| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {"name": "annotate_schematic", "arguments": arguments}
            })
        };

        let refused = handler
            .handle_message(call(
                1,
                json!({"schematic": root, "schematic_scope": "sheets"}),
            ))
            .await
            .expect("request returns a response")
            .result
            .expect("tool results carry refusals");
        assert_eq!(refused["isError"], json!(true), "{refused}");

        let result = handler
            .handle_message(call(
                2,
                json!({"schematic": root, "schematic_scope": "hierarchy"}),
            ))
            .await
            .expect("request returns a response")
            .result
            .expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        let body: Value = serde_json::from_str(text).expect("tool body is JSON");
        assert_eq!(body["schematic_scope"], "hierarchy", "{body}");
        assert_eq!(body["outcome"]["status"], "complete", "{body}");
        assert_eq!(body["assigned"][0]["to"], "Y3", "{body}");
        let cell = std::fs::read_to_string(dir.path().join("cell.kicad_sch")).unwrap();
        assert!(cell.contains("(reference \"Y3\")") && !cell.contains("\"Y?\""));
    }
}

#[cfg(test)]
mod hierarchy_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// The canonical hierarchy footer is a file-format compatibility guard,
    /// so prove it is present after the deployed `tools/call` path rather than
    /// testing only the private handler (#643).
    #[tokio::test]
    async fn add_hierarchical_sheet_writes_kicad10_root_footer_through_dispatch() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("root.kicad_sch");
        std::fs::write(&schematic, crate::tools::blank_schematic_template()).unwrap();

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 643,
                "method": "tools/call",
                "params": {
                    "name": "add_hierarchical_sheet",
                    "arguments": {
                        "schematic": schematic.display().to_string(),
                        "sheet_file": "power.kicad_sch",
                        "sheet_name": "Power"
                    }
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");

        let source = std::fs::read_to_string(&schematic).unwrap();
        let tree = copperpour_sexp::parse_sexp(&source).unwrap();
        let root_path = tree
            .find("sheet_instances")
            .and_then(|instances| instances.find("path"))
            .expect("served add writes the root sheet instance");
        assert_eq!(root_path.get(1).and_then(|value| value.as_str()), Some("/"));
        assert_eq!(tree.find_str("embedded_fonts"), Some("no"));
        assert!(source.contains("(exclude_from_sim no)"));
        assert!(source.contains("(do_not_autoplace no)"));
    }

    /// A sheet file placed twice is written once, with a page for each
    /// placement: through the served `tools/call`, on the eeschema-saved
    /// nested fixture, whose `bank.kicad_sch` the root places as north and
    /// south.
    #[tokio::test]
    async fn renumber_sheet_pages_numbers_each_placement_through_dispatch() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in [
            (
                "nested_pages.kicad_pro",
                include_str!(
                    "../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"
                ),
            ),
            (
                "nested_pages.kicad_sch",
                include_str!(
                    "../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
                ),
            ),
            (
                "bank.kicad_sch",
                include_str!("../../tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"),
            ),
            (
                "cell.kicad_sch",
                include_str!("../../tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"),
            ),
        ] {
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        let root = dir.path().join("nested_pages.kicad_sch");

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "renumber_sheet_pages",
                    "arguments": { "schematic": root.display().to_string() }
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        let body: Value = serde_json::from_str(text).expect("tool body is JSON");
        assert_eq!(body["renumbered_count"], 6, "{body}");
        assert_eq!(body["pages"][1]["sheet_name"], "east", "{body}");
        assert_eq!(body["pages"][4]["sheet_name"], "east", "{body}");
        assert_ne!(body["pages"][1]["path"], body["pages"][4]["path"], "{body}");

        // east: page 3 under north, 6 under south; eeschema's 12 and 3 are gone.
        let bank = std::fs::read_to_string(dir.path().join("bank.kicad_sch")).unwrap();
        for page in ["3", "4", "6", "7"] {
            assert!(bank.contains(&format!("(page \"{page}\")")), "{bank}");
        }
        assert!(!bank.contains("(page \"12\")"), "{bank}");
    }
}

#[cfg(test)]
mod rotate_junction_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// `rotate_schematic_component`'s `junctions_added_count` and
    /// `junctions_pruned_count` are public response fields (#615); prove they
    /// survive the served `tools/call` boundary on the KiCad-authored fixture,
    /// with the dot actually written to the file.
    #[tokio::test]
    async fn rotate_reports_the_junction_it_added_across_the_served_dispatch() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("rotate.kicad_sch");
        std::fs::write(
            &schematic,
            include_str!("../../tests/fixtures/rotate_junctions_kicad10.kicad_sch"),
        )
        .unwrap();

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "rotate_schematic_component",
                    "arguments": {
                        "schematic": schematic.display().to_string(),
                        "reference": "R2",
                        "rotation": 90
                    }
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        let body: Value = serde_json::from_str(text).expect("tool body is JSON");
        assert_eq!(body["junctions_added_count"], 1, "{body}");
        assert_eq!(body["junctions_pruned_count"], 0, "{body}");
        // R2 pin 1 turns onto the NETB wire mid-span; without the dot KiCad
        // leaves it on unconnected-(R2-Pad1).
        assert!(std::fs::read_to_string(&schematic)
            .unwrap()
            .contains("(at 154.94 160.02)"));
    }
}

#[cfg(test)]
mod mirror_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// `mirror_schematic_component`'s `unit` selector passes the compiled
    /// argument gate, and `mirrored_units` and `changed_unit_count` are
    /// public response fields: prove both across the served `tools/call`
    /// boundary, with the reflection actually written to the file.
    #[tokio::test]
    async fn one_unit_is_reflected_across_the_served_dispatch() {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");
        let dir = tempfile::tempdir().unwrap();
        let schematic = dir.path().join("ecc83.kicad_sch");
        std::fs::write(
            &schematic,
            include_str!("../../tests/fixtures/ecc83_multiunit.kicad_sch"),
        )
        .unwrap();

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "mirror_schematic_component",
                    "arguments": {
                        "schematic": schematic.display().to_string(),
                        "reference": "U1",
                        "mirror": "y",
                        "unit": 2
                    }
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        let body: Value = serde_json::from_str(text).expect("tool body is JSON");
        assert_eq!(body["changed_unit_count"], 1, "{body}");
        assert_eq!(body["mirrored_units"][0]["unit"], 2, "{body}");
        assert_eq!(body["mirrored_units"][0]["mirror_y"], true, "{body}");
        let committed = copperpour_schematic_editor::Schematic::load(&schematic).unwrap();
        let mut placed = committed
            .symbols
            .iter()
            .filter(|symbol| symbol.reference() == Some("U1"))
            .map(|symbol| (symbol.unit, symbol.mirror.clone()))
            .collect::<Vec<_>>();
        placed.sort();
        assert_eq!(
            placed,
            [(1, None), (2, Some("y".to_owned())), (3, None)],
            "only unit 2 is reflected"
        );
    }
}

#[cfg(test)]
mod ipc_failure_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// `ipc_failure` is a public response field (#532), so it has to survive
    /// the served `tools/call` boundary, not only the handler functions the
    /// tool tests call directly. The endpoint is a socket nothing listens on.
    #[tokio::test]
    async fn ipc_failure_kind_and_message_survive_the_served_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: format!("ipc://{}", dir.path().join("no-kicad-here.sock").display()),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");

        for (tool, arguments) in [
            ("check_kicad_ui", json!({"timeout_seconds": 60})),
            ("open_project", json!({})),
        ] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {"name": tool, "arguments": arguments}
                }))
                .await
                .expect("request returns a response");
            let result = response.result.expect("successful JSON-RPC response");
            assert_ne!(result["isError"], json!(true), "{tool}: {result}");
            let text = result["content"][0]["text"]
                .as_str()
                .expect("tool returns JSON text");
            let body: Value = serde_json::from_str(text).expect("tool body is JSON");
            assert_eq!(body["ipc_failure"]["kind"], "no_listener", "{tool}: {body}");
            assert!(
                body["ipc_failure"]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains("Nothing is listening there")),
                "{tool}: {body}"
            );
            assert_eq!(
                body["ipc_failure"]["recovery"]["cause"], "no_listener",
                "{tool}: {body}"
            );
            assert_eq!(
                body["ipc_failure"]["recovery"]["mutation_outcome"], "none",
                "{tool}: {body}"
            );
            assert_eq!(
                body["ipc_failure"]["recovery"]["retry_safe"], false,
                "{tool}: {body}"
            );
            assert!(
                body["ipc_failure"]["recovery"]["troubleshooting_url"]
                    .as_str()
                    .is_some_and(|url| url.contains("docs/TROUBLESHOOTING.md#")),
                "{tool}: {body}"
            );
        }

        // Sibling board-IPC caller through the served tools/call dispatch.
        let board_path = dir.path().join("board.kicad_pcb");
        std::fs::write(&board_path, "(kicad_pcb (version 20240108))").unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "get_board_stackup",
                    "arguments": {"board": board_path.to_string_lossy()}
                }
            }))
            .await
            .expect("request returns a response");
        let result = response.result.expect("JSON-RPC result");
        assert_eq!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"].as_str().unwrap();
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
        assert_eq!(body["recovery"]["cause"], "no_listener", "{body}");
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
        assert_eq!(body["recovery"]["retry_safe"], false, "{body}");
    }

    /// A KiCad refusing `GetOpenDocuments` with `AS_BUSY` is a rejected binding.
    /// These tools reported it as `editor_unavailable` before recovery existed,
    /// and #525 keeps existing kinds.
    #[tokio::test]
    async fn a_rejected_binding_keeps_editor_unavailable_and_gains_recovery() {
        use copperpour_ipc::gen::kiapi;
        let server = crate::test_support::MockIpcServer::spawn("busy-binding", |request| {
            assert!(request.message.is_some(), "a command");
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsBusy as i32,
                    error_message: "the double is busy".to_string(),
                }),
                header: None,
                message: None,
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");

        for (tool, arguments) in [
            ("list_footprint_fields", json!({"board": board})),
            (
                "set_placed_footprint_models",
                json!({"board": board, "reference": "U1", "mode": "inspect"}),
            ),
        ] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {"name": tool, "arguments": arguments}
                }))
                .await
                .expect("request returns a response");
            let result = response.result.expect("JSON-RPC result");
            assert_eq!(result["isError"], json!(true), "{tool}: {result}");
            let text = result["content"][0]["text"].as_str().unwrap();
            let body: Value = serde_json::from_str(text).unwrap();
            assert_eq!(
                body["error"]["kind"], "editor_unavailable",
                "{tool}: {body}"
            );
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("the double is busy")),
                "{tool}: {body}"
            );
            assert_eq!(
                body["recovery"]["cause"], "kicad_api_rejection",
                "{tool}: {body}"
            );
            assert_eq!(body["recovery"]["evidence"]["status"], "AS_BUSY");
            assert!(body["recovery"].get("troubleshooting_url").is_none());
            assert_eq!(body["recovery"]["retry_safe"], false, "{tool}: {body}");
        }
    }

    async fn assert_unserved_edit_binding(
        status: copperpour_ipc::gen::kiapi::common::ApiStatusCode,
        cause: &str,
    ) {
        use copperpour_ipc::gen::kiapi;
        use std::sync::{Arc, Mutex};

        let sent = Arc::new(Mutex::new(Vec::new()));
        let record = sent.clone();
        let server = crate::test_support::MockIpcServer::spawn("unserved-edit", move |request| {
            record
                .lock()
                .unwrap()
                .push(request.message.unwrap().type_url);
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: status as i32,
                    error_message: "mock status".into(),
                }),
                header: None,
                message: None,
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .unwrap();
        let result = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "edit_component",
                    "arguments": { "board": board, "reference": "R99", "dnp": true },
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result["isError"], true);
        let body: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(body["recovery"]["cause"], cause, "{body}");
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
        let sent = sent.lock().unwrap();
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert!(sent[0].ends_with(".GetOpenDocuments"), "{sent:?}");
    }

    #[tokio::test]
    async fn an_edit_without_a_pcb_editor_keeps_binding_evidence() {
        use copperpour_ipc::gen::kiapi::common::ApiStatusCode;
        assert_unserved_edit_binding(ApiStatusCode::AsUnhandled, "no_pcb_editor_at_endpoint").await;
    }

    #[tokio::test]
    async fn an_edit_without_implemented_board_discovery_keeps_binding_evidence() {
        use copperpour_ipc::gen::kiapi::common::ApiStatusCode;
        assert_unserved_edit_binding(ApiStatusCode::AsUnimplemented, "unknown").await;
    }
}

/// Turn a JSON Schema failure into Copperpour's stable structured argument shape.
/// Prefer a concrete nested leaf over an applicator (`oneOf`/`anyOf`) wrapper,
/// and include an unexpected property's own name rather than only its parent.
/// A branch whose `const` tag (such as `type`) the item fails is not the one
/// the caller meant, so it is reported only when every branch fails its tag.
fn schema_validation_error(
    schema: &Value,
    error: &jsonschema::ValidationError<'_>,
) -> (String, String) {
    use jsonschema::error::ValidationErrorKind;

    /// The leaf to report, and a reason replacing its own when it stands for
    /// every branch's tag.
    fn specific<'a>(
        error: &'a jsonschema::ValidationError<'a>,
    ) -> (&'a jsonschema::ValidationError<'a>, Option<String>) {
        let alternatives = match error.kind() {
            ValidationErrorKind::OneOfNotValid { context }
            | ValidationErrorKind::AnyOf { context } => Some(context),
            _ => None,
        };
        let Some(alternatives) = alternatives else {
            return (error, None);
        };

        // A branch that rejects the item's JSON type, or fails a `const` on
        // one of its properties (a tag such as `type`), is not the caller's.
        let parent = error.instance_path().as_str();
        let wrong_type = |errors: &[jsonschema::ValidationError<'a>]| {
            errors.iter().any(|candidate| {
                matches!(candidate.kind(), ValidationErrorKind::Type { .. })
                    && candidate.instance_path() == error.instance_path()
            })
        };
        let tag_miss = |errors: &'a [jsonschema::ValidationError<'a>]| {
            errors.iter().find_map(|candidate| match candidate.kind() {
                ValidationErrorKind::Constant { expected_value }
                    if candidate
                        .instance_path()
                        .as_str()
                        .strip_prefix(parent)
                        .and_then(|rest| rest.strip_prefix('/'))
                        .is_some_and(|property| !property.contains('/')) =>
                {
                    Some((candidate, expected_value))
                }
                _ => None,
            })
        };

        let typed_misses: Vec<_> = alternatives
            .iter()
            .filter(|errors| !wrong_type(errors))
            .map(|errors| tag_miss(errors))
            .collect();
        if let [Some((first, _)), ..] = typed_misses[..] {
            if typed_misses.iter().all(|miss| {
                miss.is_some_and(|(miss, _)| miss.instance_path() == first.instance_path())
            }) {
                let tags: Vec<String> = typed_misses
                    .iter()
                    .flatten()
                    .map(|(_, tag)| tag.to_string())
                    .collect();
                let reason = format!("{} is not one of {}", first.instance(), tags.join(", "));
                return (first, Some(reason));
            }
        }

        alternatives
            .iter()
            .min_by_key(|errors| (wrong_type(errors), tag_miss(errors).is_some(), errors.len()))
            .and_then(|errors| {
                errors
                    .iter()
                    .find(|candidate| {
                        matches!(
                            candidate.kind(),
                            ValidationErrorKind::AdditionalProperties { .. }
                                | ValidationErrorKind::Required { .. }
                                | ValidationErrorKind::Type { .. }
                        )
                    })
                    .or_else(|| errors.first())
            })
            .map(specific)
            .unwrap_or((error, None))
    }

    fn field_path(pointer: &str) -> String {
        let mut field = String::new();
        for raw in pointer.split('/').skip(1) {
            let segment = raw.replace("~1", "/").replace("~0", "~");
            if segment.chars().all(|ch| ch.is_ascii_digit()) {
                field.push('[');
                field.push_str(&segment);
                field.push(']');
            } else {
                if !field.is_empty() {
                    field.push('.');
                }
                field.push_str(&segment);
            }
        }
        field
    }

    let (error, mut reason) = specific(error);
    let mut field = field_path(&error.instance_path().to_string());
    match error.kind() {
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            if let Some(property) = unexpected.first() {
                if !field.is_empty() {
                    field.push('.');
                }
                field.push_str(property);
                if let Some(hint) = unexpected_property_hint(schema, error, property) {
                    reason = Some(format!("{error}; {hint}"));
                }
            }
        }
        ValidationErrorKind::Required { property } => {
            if let Some(property) = property.as_str() {
                if !field.is_empty() {
                    field.push('.');
                }
                field.push_str(property);
            }
        }
        _ => {}
    }
    if field.is_empty() {
        field = "arguments".to_string();
    }
    (field, reason.unwrap_or_else(|| error.to_string()))
}

/// Look up the object that rejected the property, including the selected
/// branch of a nested schema. Only guess when one name differs by a suffix
/// such as `_name`; otherwise list the properties declared on that object.
fn unexpected_property_hint(
    schema: &Value,
    error: &jsonschema::ValidationError<'_>,
    property: &str,
) -> Option<String> {
    let object_path = error
        .schema_path()
        .as_str()
        .strip_suffix("/additionalProperties")?;
    let properties = schema
        .pointer(object_path)?
        .get("properties")?
        .as_object()?;
    if properties.is_empty() {
        return None;
    }

    let stem = property.rsplit_once('_').map(|(stem, _)| stem);
    let mut matches = properties.keys().filter(|name| {
        stem == Some(name.as_str())
            || name
                .rsplit_once('_')
                .is_some_and(|(stem, _)| stem == property)
    });
    if let (Some(name), None) = (matches.next(), matches.next()) {
        return Some(format!("did you mean '{name}'?"));
    }
    let mut names: Vec<_> = properties.keys().map(String::as_str).collect();
    names.sort_unstable();
    Some(format!("declared properties: {}", names.join(", ")))
}

fn schema_argument_error(
    schema: &Value,
    error: &jsonschema::ValidationError<'_>,
) -> (CallToolResult, CallStatus, Option<String>) {
    let (field, reason) = schema_validation_error(schema, error);
    invalid_argument(&field, &reason)
}

fn call_status(result: &CallToolResult) -> CallStatus {
    match crate::outcome::status(result) {
        Some(OutcomeStatus::Complete) => CallStatus::Ok,
        Some(OutcomeStatus::Partial) => CallStatus::Partial,
        Some(OutcomeStatus::Failed) => CallStatus::Error,
        Some(OutcomeStatus::Uncertain) => CallStatus::Uncertain,
        None if result.is_error => CallStatus::Error,
        None => CallStatus::Ok,
    }
}

/// Schema-declared input rules are a server contract, not client guidance.
/// These cases exercise the served dispatch so a malformed present value is
/// refused before a handler can substitute a default or touch a design file.
#[cfg(test)]
mod schema_validation_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    fn error_json(result: &CallToolResult) -> Value {
        let text = match result.content.first() {
            Some(ToolContent::Text { text }) => text,
            other => panic!("expected structured text error, got {other:?}"),
        };
        serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}"))
    }

    #[test]
    fn observer_status_distinguishes_shared_partial_and_uncertain_outcomes() {
        let partial = crate::outcome::attach(
            CallToolResult::json(&json!({"placed_count": 1})),
            crate::outcome::summary(
                OutcomeStatus::Partial,
                "test.kicad_sch",
                "saved_file_readback",
                2,
                1,
                1,
                None,
            ),
        );
        assert_eq!(call_status(&partial), CallStatus::Partial);

        let uncertain = crate::outcome::attach(
            CallToolResult::error("{}"),
            crate::outcome::summary(
                OutcomeStatus::Uncertain,
                "test.kicad_sch",
                "saved_file_readback",
                1,
                0,
                1,
                None,
            ),
        );
        assert_eq!(call_status(&uncertain), CallStatus::Uncertain);
    }

    async fn assert_invalid_field(
        handler: &McpHandler,
        tool: &str,
        args: Value,
        field: &str,
    ) -> Value {
        let (result, status, kind) = handler.dispatch_tool(tool, &args).await;
        assert!(result.is_error, "{tool}: malformed input must be refused");
        assert_eq!(status, CallStatus::Error, "{tool}");
        assert_eq!(kind.as_deref(), Some("invalid_argument"), "{tool}");
        let body = error_json(&result);
        assert_eq!(body["error"]["field"], field, "{tool}: {body}");
        body
    }

    #[tokio::test]
    async fn json_rpc_tools_call_returns_the_structured_schema_error() {
        let handler = handler().await;
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 17,
                "method": "tools/call",
                "params": {
                    "name": "add_schematic_component",
                    "arguments": {
                        "schematic": "does-not-exist.kicad_sch",
                        "lib_id": "Amplifier_Operational:LM2904",
                        "x": 10.0,
                        "y": 10.0,
                        "unit": 2.7
                    }
                }
            }))
            .await
            .expect("requests receive a JSON-RPC response");

        assert!(response.error.is_none(), "tool errors are MCP results");
        let result: CallToolResult =
            serde_json::from_value(response.result.expect("tools/call returns a result"))
                .expect("result uses the advertised MCP shape");
        assert!(result.is_error);
        let body = error_json(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "unit");
    }

    #[tokio::test]
    async fn json_rpc_unexpected_argument_suggests_its_schema_name() {
        let handler = handler().await;
        handler.allow_call_tool_writes();
        let args = json!({
            "schematic": "does-not-exist.kicad_sch",
            "net": "GND",
            "net_name": "VCC",
            "x": 10.0,
            "y": 10.0
        });
        for (name, arguments) in [
            ("delete_schematic_net_label", args.clone()),
            (
                "call_tool",
                json!({"name": "delete_schematic_net_label", "arguments": args}),
            ),
        ] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 18,
                    "method": "tools/call",
                    "params": {"name": name, "arguments": arguments},
                }))
                .await
                .unwrap();
            let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
            assert!(result.is_error);
            let body = error_json(&result);
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "net_name", "{body}");
            assert_eq!(
                body["error"]["reason"],
                "Additional properties are not allowed ('net_name' was unexpected); did you mean 'net'?",
                "{name}: {body}"
            );
        }

        let mut missing = args;
        missing.as_object_mut().unwrap().remove("net");
        let body =
            assert_invalid_field(&handler, "delete_schematic_net_label", missing, "net").await;
        assert_eq!(body["error"]["reason"], "missing", "{body}");
    }

    #[test]
    fn only_an_unambiguous_qualified_property_is_suggested() {
        for (properties, expected) in [
            (json!({"net_name": {}}), "did you mean 'net_name'?"),
            (
                json!({"net_name": {}, "net_code": {}}),
                "declared properties: net_code, net_name",
            ),
        ] {
            let schema = json!({
                "properties": properties,
                "additionalProperties": false
            });
            let validator = jsonschema::draft202012::new(&schema).unwrap();
            let args = json!({"net": "GND"});
            let error = validator.validate(&args).unwrap_err();
            let (field, reason) = schema_validation_error(&schema, &error);
            assert_eq!(field, "net");
            assert!(reason.ends_with(expected), "{reason}");
        }
    }

    /// The schema bound is the guard a caller meets first. The DSN does not
    /// exist, so a call that got past the schema is refused for another
    /// reason, which does not name optimize_seconds. 86399 is the largest window: the overall timeout is at most
    /// 86400 and must exceed it.
    #[cfg(feature = "freerouting")]
    #[tokio::test]
    async fn optimize_seconds_above_86399_is_refused_by_the_schema() {
        let handler = handler().await;
        let args = |optimize_seconds: u64| {
            json!({
                "dsn_path": "does-not-exist.dsn",
                "ses_output_path": "does-not-exist.ses",
                "optimize_seconds": optimize_seconds
            })
        };
        let body = assert_invalid_field(
            &handler,
            "route_specctra_dsn",
            args(86_400),
            "optimize_seconds",
        )
        .await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");

        let (result, _, _) = handler
            .dispatch_tool("route_specctra_dsn", &args(86_399))
            .await;
        let text = match result.content.first() {
            Some(ToolContent::Text { text }) => text,
            other => panic!("expected a text error, got {other:?}"),
        };
        assert!(!text.contains("optimize_seconds"), "{text}");
    }

    #[tokio::test]
    async fn wrong_typed_and_fractional_integer_options_are_refused_by_field() {
        let handler = handler().await;
        let schematic = "does-not-exist.kicad_sch";

        for unit in [json!("two"), json!(2.7)] {
            for (tool, args, field) in [
                (
                    "add_schematic_component",
                    json!({
                        "schematic": schematic,
                        "lib_id": "Amplifier_Operational:LM2904",
                        "x": 10.0,
                        "y": 10.0,
                        "unit": unit
                    }),
                    "unit",
                ),
                (
                    "replace_component",
                    json!({
                        "schematic": schematic,
                        "reference": "U1",
                        "new_lib_id": "Amplifier_Operational:LM2904",
                        "unit": unit
                    }),
                    "unit",
                ),
                (
                    "batch_place_components",
                    json!({
                        "schematic": schematic,
                        "components": [{
                            "lib_id": "Amplifier_Operational:LM2904",
                            "x": 10.0,
                            "y": 10.0,
                            "unit": unit
                        }]
                    }),
                    "components[0].unit",
                ),
            ] {
                assert_invalid_field(&handler, tool, args, field).await;
            }
        }
    }

    #[tokio::test]
    async fn integral_json_number_satisfies_an_integer_schema() {
        let handler = handler().await;
        let (result, _, kind) = handler
            .dispatch_tool(
                "add_schematic_component",
                &json!({
                    "schematic": "does-not-exist.kicad_sch",
                    "lib_id": "Amplifier_Operational:LM2904",
                    "x": 10.0,
                    "y": 10.0,
                    "unit": 2.0
                }),
            )
            .await;

        if kind.as_deref() == Some("invalid_argument") {
            let body = error_json(&result);
            assert_ne!(body["error"]["field"], "unit", "integral 2.0 is unit 2");
        }
    }

    #[tokio::test]
    async fn declared_bounds_are_refused_before_a_handler_runs() {
        let handler = handler().await;
        assert_invalid_field(
            &handler,
            "add_zone",
            json!({
                "board": "does-not-exist.kicad_pcb",
                "net_name": "GND",
                "layer": "F.Cu",
                "points": [
                    {"x": 0.0, "y": 0.0},
                    {"x": 10.0, "y": 0.0},
                    {"x": 10.0, "y": 10.0}
                ],
                "priority": -5
            }),
            "priority",
        )
        .await;
    }

    #[tokio::test]
    async fn meta_tools_enforce_the_schema_they_advertise() {
        let handler = handler().await;
        assert_invalid_field(
            &handler,
            "get_recent_calls",
            json!({"limit": "many"}),
            "limit",
        )
        .await;
    }

    #[tokio::test]
    async fn a_nested_unknown_key_is_refused_without_changing_the_file() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let footprint = directory.path().join("socket.kicad_mod");
        let source = include_str!("../../tests/fixtures/socket_kicad10.kicad_mod");
        std::fs::write(&footprint, source).unwrap();

        let body = assert_invalid_field(
            &handler,
            "set_footprint_graphics",
            json!({
                "footprint_path": footprint.display().to_string(),
                "selector": {"layer": "F.SilkS"},
                "mode": "append",
                "graphics": [{
                    "type": "line",
                    "start": {"x": 0.0, "y": 0.0},
                    "end": {"x": 1.0, "y": 0.0},
                    "stroke_width_mm": 0.2,
                    "colour": "red"
                }]
            }),
            "graphics[0].colour",
        )
        .await;

        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .ends_with("declared properties: end, start, stroke_width_mm, type"),
            "{body}"
        );

        assert_eq!(
            std::fs::read_to_string(&footprint).unwrap(),
            source,
            "dispatch refusal must happen before the footprint writer runs"
        );
    }

    /// #134: a `oneOf` item is reported against the branch its `type` tag
    /// names, and an unknown tag lists the tags that exist.
    #[tokio::test]
    async fn a_tagged_one_of_reports_the_branch_its_type_names() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let footprint = directory.path().join("socket.kicad_mod");
        let source = include_str!("../../tests/fixtures/socket_kicad10.kicad_mod");
        std::fs::write(&footprint, source).unwrap();
        let (start, end) = (json!({"x": 0.0, "y": 0.0}), json!({"x": 1.0, "y": 1.0}));
        let points = json!([{"x": 0.0, "y": 0.0}, {"x": 1.0, "y": 0.0}, {"x": 1.0, "y": 1.0}]);

        for (graphic, field, reason) in [
            (
                json!({"type": "rect", "start": start, "end": end,
                       "stroke_width_mm": 0.1}),
                "graphics[0].fill",
                "\"fill\" is a required property",
            ),
            (
                json!({"type": "rectangle", "start": start, "end": end,
                       "stroke_width_mm": 0.1}),
                "graphics[0].type",
                "\"rectangle\" is not one of \"line\", \"arc\", \"rect\", \"circle\", \"poly\"",
            ),
            (
                json!({"type": "polygon", "points": points, "stroke_width_mm": 0.1}),
                "graphics[0].type",
                "\"polygon\" is not one of \"line\", \"arc\", \"rect\", \"circle\", \"poly\"",
            ),
            (
                json!({"type": "poly", "points": points, "stroke_width_mm": 0.1}),
                "graphics[0].fill",
                "\"fill\" is a required property",
            ),
        ] {
            let body = assert_invalid_field(
                &handler,
                "set_footprint_graphics",
                json!({
                    "footprint_path": footprint.display().to_string(),
                    "selector": {"layer": "F.Fab"},
                    "mode": "append",
                    "graphics": [graphic]
                }),
                field,
            )
            .await;
            assert_eq!(body["error"]["reason"], reason, "{body}");
        }
        assert_eq!(std::fs::read_to_string(&footprint).unwrap(), source);

        // create_symbol shares the primitive vocabulary with its own fills.
        let library = directory.path().join("new.kicad_sym");
        assert_invalid_field(
            &handler,
            "create_symbol",
            json!({
                "library_path": library.display().to_string(),
                "name": "U",
                "reference_prefix": "U",
                "graphics": [{"type": "rect", "start": start,
                              "end": end, "stroke_width_mm": 0.1}]
            }),
            "graphics[0].fill",
        )
        .await;
        let body = assert_invalid_field(
            &handler,
            "create_symbol",
            json!({
                "library_path": library.display().to_string(),
                "name": "U",
                "reference_prefix": "U",
                "graphics": [{"type": "rectangle", "start": start,
                              "end": end, "stroke_width_mm": 0.1, "fill": "none"}]
            }),
            "graphics[0].type",
        )
        .await;
        assert_eq!(
            body["error"]["reason"],
            "\"rectangle\" is not one of \"line\", \"arc\", \"rect\", \"circle\", \"poly\""
        );
        assert!(!library.exists());
    }

    /// #134: only a `const` on the item's own property is a tag. A nested one
    /// is a field of the branch the caller chose.
    #[test]
    fn a_nested_const_is_not_a_tag() {
        let schema = json!({"oneOf": [
            {"properties": {"type": {"const": "b"}}},
            {"properties": {
                "type": {"const": "a"},
                "inner": {"properties": {"kind": {"const": "x"}}}
            }}
        ]});
        let validator = jsonschema::draft202012::new(&schema).unwrap();
        let instance = json!({"type": "a", "inner": {"kind": "y"}});
        let error = validator.validate(&instance).unwrap_err();
        let (field, _) = schema_validation_error(&schema, &error);
        assert_eq!(field, "inner.kind");
    }

    /// #134: a branch that rejects the item's JSON type is not the one the
    /// caller meant either, so a drill object hears about its own fields.
    #[tokio::test]
    async fn a_one_of_skips_branches_of_another_json_type() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let footprint = directory.path().join("socket.kicad_mod");
        let source = include_str!("../../tests/fixtures/socket_kicad10.kicad_mod");
        std::fs::write(&footprint, source).unwrap();

        for (drill, field, reason) in [
            (
                json!({"shape": "round", "width": 1.0, "height": 1.0}),
                "drill.shape",
                Some("\"round\" is not one of \"oval\""),
            ),
            (
                json!({"shape": "oval", "width": 1.0, "height": 1.0, "depth": 1.0}),
                "drill.depth",
                None,
            ),
            (json!({"shape": "oval", "width": 1.0}), "drill.height", None),
            (json!(-1.0), "drill", None),
        ] {
            let body = assert_invalid_field(
                &handler,
                "edit_footprint_pad",
                json!({
                    "footprint_path": footprint.display().to_string(),
                    "pad_number": "1",
                    "drill": drill
                }),
                field,
            )
            .await;
            if let Some(reason) = reason {
                assert_eq!(body["error"]["reason"], reason, "{body}");
            }
        }
        assert_eq!(std::fs::read_to_string(&footprint).unwrap(), source);

        // anyOf too: an array of names is checked as an array.
        assert_invalid_field(&handler, "load_toolset", json!({"name": [5]}), "name[0]").await;
        assert_invalid_field(&handler, "load_toolset", json!({"name": 5}), "name").await;
    }

    #[tokio::test]
    async fn a_pad_zone_connect_outside_the_enum_is_refused_without_changing_the_file() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let footprint = directory.path().join("MountingHole.kicad_mod");
        let source = include_str!("../../tests/fixtures/pad_zone_connect_kicad10.kicad_mod");
        std::fs::write(&footprint, source).unwrap();

        assert_invalid_field(
            &handler,
            "edit_footprint_pad",
            json!({
                "footprint_path": footprint.display().to_string(),
                "pad_number": "1",
                "zone_connect": "thermal_pth"
            }),
            "zone_connect",
        )
        .await;
        assert_eq!(std::fs::read_to_string(&footprint).unwrap(), source);

        let (result, _, _) = handler
            .dispatch_tool(
                "edit_footprint_pad",
                &json!({
                    "footprint_path": footprint.display().to_string(),
                    "pad_number": "1",
                    "match_all": true,
                    "zone_connect": "thermal"
                }),
            )
            .await;
        assert!(!result.is_error, "{result:?}");
        let written = std::fs::read_to_string(&footprint).unwrap();
        assert_eq!(written.matches("(zone_connect 1)").count(), 3);
        assert!(!written.contains("(zone_connect 2)"));
    }

    #[tokio::test]
    async fn an_omitted_pad_zone_connect_is_left_alone_and_null_is_refused() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let footprint = directory.path().join("MountingHole.kicad_mod");
        let source = include_str!("../../tests/fixtures/pad_zone_connect_kicad10.kicad_mod");
        std::fs::write(&footprint, source).unwrap();

        assert_invalid_field(
            &handler,
            "edit_footprint_pad",
            json!({
                "footprint_path": footprint.display().to_string(),
                "pad_number": "1",
                "match_all": true,
                "zone_connect": null
            }),
            "zone_connect",
        )
        .await;
        assert_eq!(
            std::fs::read_to_string(&footprint).unwrap(),
            source,
            "a null zone_connect must be refused before the footprint writer runs"
        );

        let (result, _, _) = handler
            .dispatch_tool(
                "edit_footprint_pad",
                &json!({
                    "footprint_path": footprint.display().to_string(),
                    "pad_number": "1",
                    "match_all": true,
                    "width": 6.6,
                    "height": 6.6
                }),
            )
            .await;
        assert!(!result.is_error, "{result:?}");
        let written = std::fs::read_to_string(&footprint).unwrap();
        assert_eq!(
            written.matches("(size 6.6 6.6)").count(),
            3,
            "the other edit applies"
        );
        assert_eq!(
            written.matches("(zone_connect 2)").count(),
            3,
            "omitting zone_connect keeps every pad's own override"
        );
    }

    #[tokio::test]
    async fn a_pad_typo_is_refused_without_creating_a_footprint() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("open-schema.kicad_mod");
        let (result, _, kind) = handler
            .dispatch_tool(
                "create_footprint",
                &json!({
                    "output": output.display().to_string(),
                    "name": "OpenSchema",
                    "pads": [{
                        "number": "1",
                        "type": "smd",
                        "shape": "rect",
                        "x": 0.0,
                        "y": 0.0,
                        "width": 1.0,
                        "height": 1.0,
                        "rotaton": 90.0
                    }]
                }),
            )
            .await;

        assert_eq!(kind.as_deref(), Some("invalid_argument"));
        assert!(result.is_error);
        assert_eq!(error_json(&result)["error"]["field"], "pads[0].rotaton");
        assert!(!output.exists(), "refusal must precede creation");
        let (result, _, _) = handler
            .dispatch_tool(
                "create_footprint",
                &json!({
                    "output": output.display().to_string(), "name": "Corrected",
                    "pads": [{"number": "1", "type": "smd", "shape": "rect", "x": 0, "y": 0,
                        "width": 1, "height": 1, "rotation": 90}]
                }),
            )
            .await;
        assert!(!result.is_error, "{result:?}");
        assert!(std::fs::read_to_string(&output)
            .unwrap()
            .contains("(at 0 0 90)"));
    }

    #[tokio::test]
    async fn create_footprint_silkscreen_and_courtyards_over_json_rpc() {
        use copperpour_sexp::parser::{parse_sexp, SexpNode};

        let handler = handler().await;
        let load = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1150, "method": "tools/call",
                "params": {"name": "load_toolset", "arguments": {"name": ["library"]}}
            }))
            .await
            .unwrap();
        assert!(load.error.is_none(), "{load:?}");
        let directory = tempfile::tempdir().unwrap();

        for (mode, pad_layers, second_layers, plated, expected_courtyards, drawing_side) in [
            (
                None,
                json!(["B.Cu", "B.Mask"]),
                json!(["B.Cu"]),
                false,
                ["B.CrtYd"].as_slice(),
                "B",
            ),
            (
                Some("none"),
                json!(["B.Cu"]),
                json!(["B.Cu"]),
                false,
                &["B.CrtYd"],
                "B",
            ),
            (
                Some("pin1_only"),
                json!(["F.Cu"]),
                json!(["F.Cu"]),
                false,
                &["F.CrtYd"],
                "F",
            ),
            (
                Some("outline"),
                json!(["*.Cu"]),
                json!(["F.Cu"]),
                false,
                &["B.CrtYd", "F.CrtYd"],
                "F",
            ),
            (
                None,
                json!(["F.Cu"]),
                json!(["B.Cu"]),
                false,
                &["B.CrtYd", "F.CrtYd"],
                "F",
            ),
            (
                None,
                json!(["F.Cu"]),
                json!(["F.Cu"]),
                true,
                &["B.CrtYd", "F.CrtYd"],
                "F",
            ),
            (
                None,
                json!(["B.Paste", "B.Mask"]),
                json!(["B.Paste", "B.Mask"]),
                false,
                &["F.CrtYd"],
                "F",
            ),
        ] {
            let output = directory.path().join("created.kicad_mod");
            let mut pad = json!({"number": "1", "type": "smd", "shape": "rect",
                "x": -2, "y": 0, "width": 1, "height": 1, "layers": pad_layers});
            if plated {
                pad["type"] = json!("thru_hole");
                pad["drill"] = json!(0.5);
            }
            let mut arguments = json!({
                "output": output, "name": "Test", "replace_existing": true,
                "pads": [pad, {"number": "2", "type": "smd", "shape": "rect",
                    "x": 2, "y": 0, "width": 1, "height": 1, "layers": second_layers}]
            });
            if let Some(mode) = mode {
                arguments["silkscreen"] = json!(mode);
            }
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 1151, "method": "tools/call",
                    "params": {"name": "create_footprint", "arguments": arguments}
                }))
                .await
                .unwrap();
            let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
            assert!(!result.is_error, "{mode:?}: {result:?}");
            let content = std::fs::read_to_string(&output).unwrap();
            let fp = parse_sexp(&content).unwrap();
            fn layer(item: &SexpNode) -> Option<&str> {
                item.find("layer")
                    .and_then(|layer| layer.get(1))
                    .and_then(SexpNode::as_str)
            }
            let rectangles: Vec<_> = fp
                .find_all("fp_rect")
                .iter()
                .filter_map(|item| layer(item))
                .collect();
            let courtyards: Vec<_> = rectangles
                .iter()
                .copied()
                .filter(|layer| layer.ends_with(".CrtYd"))
                .collect();
            assert_eq!(courtyards, expected_courtyards, "{arguments:?}");
            let outline = matches!(mode, None | Some("outline"));
            let silk_layer = format!("{drawing_side}.SilkS");
            assert_eq!(
                rectangles.contains(&silk_layer.as_str()),
                outline,
                "{arguments:?}"
            );
            assert_eq!(
                rectangles.len(),
                expected_courtyards.len() + usize::from(outline),
                "{arguments:?}"
            );
            let marker = mode != Some("none");
            let dots = fp.find_all("fp_circle");
            assert_eq!(dots.len(), usize::from(marker), "{mode:?}");
            if let Some(dot) = dots.first() {
                assert_eq!(layer(dot), Some(silk_layer.as_str()), "{arguments:?}");
                let center = dot.find("center").unwrap();
                let x = center.get_f64(1).unwrap();
                assert!((-1.11..0.0).contains(&x), "pin-1 dot center: {x}");
            }
            let fab_layer = format!("{drawing_side}.Fab");
            let properties = fp.find_all("property");
            for (name, expected_layer) in [("Reference", &silk_layer), ("Value", &fab_layer)] {
                let field = properties
                    .iter()
                    .find(|field| field.get(1).and_then(SexpNode::as_str) == Some(name))
                    .expect(name);
                assert_eq!(
                    layer(field),
                    Some(expected_layer.as_str()),
                    "{name}: {arguments:?}"
                );
                let justification = field.find("effects").unwrap().find("justify");
                assert_eq!(
                    justification
                        .and_then(|justify| justify.get(1))
                        .and_then(SexpNode::as_str),
                    (drawing_side == "B").then_some("mirror"),
                    "{name}: {arguments:?}"
                );
            }
            assert_eq!(
                layer(fp.find("fp_poly").unwrap()),
                Some(fab_layer.as_str()),
                "{arguments:?}"
            );
            assert_eq!(error_json(&result)["pin1_marked"], marker);

            if mode == Some("none") {
                let mut invalid = arguments;
                invalid["silkscreen"] = json!("invalid");
                let response = handler
                    .handle_message(json!({
                        "jsonrpc": "2.0", "id": 1152, "method": "tools/call",
                        "params": {"name": "create_footprint", "arguments": invalid}
                    }))
                    .await
                    .unwrap();
                let result: CallToolResult =
                    serde_json::from_value(response.result.unwrap()).unwrap();
                assert!(result.is_error);
                let error = error_json(&result);
                assert_eq!(error["error"]["kind"], "invalid_argument");
                assert_eq!(error["error"]["field"], "silkscreen");
                assert_eq!(std::fs::read_to_string(&output).unwrap(), content);
            }
        }

        // With body dimensions, the pin-1 dot is placed outside the body box
        // rather than under the assembled package (#966).
        let output = directory.path().join("with_body.kicad_mod");
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1153, "method": "tools/call",
                "params": {
                    "name": "create_footprint",
                    "arguments": {
                        "output": output,
                        "name": "SOIC8",
                        "body_width": 3.9,
                        "body_height": 4.9,
                        "pads": [
                            {"number": "1", "type": "smd", "shape": "rect", "x": -2.55, "y": -1.905, "width": 1.2, "height": 0.6},
                            {"number": "2", "type": "smd", "shape": "rect", "x": -2.55, "y": -0.635, "width": 1.2, "height": 0.6},
                            {"number": "3", "type": "smd", "shape": "rect", "x": -2.55, "y": 0.635, "width": 1.2, "height": 0.6},
                            {"number": "4", "type": "smd", "shape": "rect", "x": -2.55, "y": 1.905, "width": 1.2, "height": 0.6},
                            {"number": "5", "type": "smd", "shape": "rect", "x": 2.55, "y": 1.905, "width": 1.2, "height": 0.6},
                            {"number": "6", "type": "smd", "shape": "rect", "x": 2.55, "y": 0.635, "width": 1.2, "height": 0.6},
                            {"number": "7", "type": "smd", "shape": "rect", "x": 2.55, "y": -0.635, "width": 1.2, "height": 0.6},
                            {"number": "8", "type": "smd", "shape": "rect", "x": 2.55, "y": -1.905, "width": 1.2, "height": 0.6}
                        ]
                    }
                }
            }))
            .await
            .unwrap();
        let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
        assert!(!result.is_error, "{result:?}");
        assert_eq!(error_json(&result)["pin1_marked"], true);
        let content = std::fs::read_to_string(&output).unwrap();
        let fp = parse_sexp(&content).unwrap();
        let dot = fp.find("fp_circle").expect("SOIC8 pin-1 dot");
        let center = dot.find("center").unwrap();
        let x = center.get_f64(1).unwrap();
        let y = center.get_f64(2).unwrap();
        assert!(x <= -1.95 - 0.2, "dot center x={x} should be outside body");
        assert_eq!(y, -1.905);
    }

    #[tokio::test]
    async fn create_footprint_refuses_existing_file_and_allows_explicit_replace_over_json_rpc() {
        let handler = handler().await;
        let load = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 3770, "method": "tools/call",
                "params": {"name": "load_toolset", "arguments": {"name": ["library"]}}
            }))
            .await
            .unwrap();
        assert!(load.error.is_none(), "{load:?}");

        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("existing.kicad_mod");
        let original = include_str!("../../tests/fixtures/c_0603_1608metric_kicad10.kicad_mod");
        std::fs::write(&output, original).unwrap();

        let pad = json!({
            "number": "1",
            "type": "smd",
            "shape": "rect",
            "x": 0.0,
            "y": 0.0,
            "width": 1.0,
            "height": 1.0
        });

        let refused = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 3771, "method": "tools/call",
                "params": {
                    "name": "create_footprint",
                    "arguments": {
                        "output": output.display().to_string(),
                        "name": "Other",
                        "pads": [pad]
                    }
                }
            }))
            .await
            .unwrap();
        let refused_result: CallToolResult =
            serde_json::from_value(refused.result.unwrap()).unwrap();
        assert!(refused_result.is_error);
        let refused_body = error_json(&refused_result);
        assert_eq!(refused_body["error"]["kind"], "conflict");
        assert_eq!(std::fs::read_to_string(&output).unwrap(), original);

        let replaced = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 3772, "method": "tools/call",
                "params": {
                    "name": "create_footprint",
                    "arguments": {
                        "output": output.display().to_string(),
                        "name": "Other",
                        "pads": [{
                            "number": "1",
                            "type": "smd",
                            "shape": "rect",
                            "x": 0.0,
                            "y": 0.0,
                            "width": 1.0,
                            "height": 1.0
                        }],
                        "replace_existing": true
                    }
                }
            }))
            .await
            .unwrap();
        let replaced_result: CallToolResult =
            serde_json::from_value(replaced.result.unwrap()).unwrap();
        assert!(!replaced_result.is_error, "{replaced_result:?}");
        assert!(std::fs::read_to_string(&output)
            .unwrap()
            .starts_with("(footprint \"Other\""));
    }

    #[tokio::test]
    async fn a_search_argument_typo_is_refused_over_json_rpc() {
        let handler = handler().await;
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 546, "method": "tools/call",
                "params": {"name": "search_symbols", "arguments": {"query": "R", "part_name": "R"}}
            }))
            .await
            .unwrap();
        let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
        assert!(result.is_error);
        let body = error_json(&result);
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "part_name");
    }

    #[tokio::test]
    async fn meta_tool_typos_are_refused() {
        let handler = handler().await;
        let body = assert_invalid_field(
            &handler,
            "get_recent_calls",
            json!({"limit_count": 5}),
            "limit_count",
        )
        .await;
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .ends_with("did you mean 'limit'?"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn custom_fields_and_fixed_field_placements_have_distinct_contracts() {
        let handler = handler().await;
        let directory = tempfile::tempdir().unwrap();
        let schematic = directory.path().join("ecc83.kicad_sch");
        let source = include_str!("../../tests/fixtures/ecc83_multiunit.kicad_sch");
        std::fs::write(&schematic, source).unwrap();
        let args = json!({
            "schematic": schematic.display().to_string(), "reference": "U1",
            "fields": {"My private supplier": "Example Electronics"}
        });
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 547, "method": "tools/call",
                "params": {"name": "edit_schematic_component", "arguments": args}
            }))
            .await
            .unwrap();
        let result: CallToolResult = serde_json::from_value(response.result.unwrap()).unwrap();
        assert!(!result.is_error, "{result:?}");
        let after = std::fs::read_to_string(&schematic).unwrap();
        assert!(after.contains("(property \"My private supplier\" \"Example Electronics\""));
        assert_invalid_field(
            &handler,
            "edit_schematic_component",
            json!({
                "schematic": schematic.display().to_string(), "reference": "U1",
                "field_placements": {"My private supplier": {"rotaton": 90}}
            }),
            "field_placements.My private supplier.rotaton",
        )
        .await;
        assert_eq!(std::fs::read_to_string(&schematic).unwrap(), after);
    }

    #[tokio::test]
    async fn net_maps_and_arbitrary_configuration_values_remain_accepted() {
        let handler = handler().await;
        for (tool, args) in [
            (
                "apply_template",
                json!({"schematic": "missing.kicad_sch", "template_id": "ldo_3v3", "net_mappings": {"My net": "Other net"}}),
            ),
            (
                "copy_routing_pattern",
                json!({"board": "missing.kicad_pcb", "src_x1": 0, "src_y1": 0, "src_x2": 1, "src_y2": 1, "dest_x": 2, "dest_y": 2, "net_map": {"My net": "Other net"}}),
            ),
        ] {
            let (_, _, kind) = handler.dispatch_tool(tool, &args).await;
            assert_ne!(kind.as_deref(), Some("invalid_argument"), "{tool}");
        }
        // No write to real preferences: test the advertised validator directly.
        let tool = handler
            .ctx
            .router
            .get_tool("save_user_config")
            .await
            .unwrap();
        assert!(tool.input_validator.is_valid(&json!({"key_path": "private", "value": {"properties": {"type": "object", "free": [1, 2]}}})));
    }
}

#[cfg(test)]
mod first_missing_required_tests {
    use super::*;

    fn schema(required: Value) -> Value {
        json!({ "type": "object", "required": required })
    }

    #[test]
    fn names_them_in_schema_order_not_argument_order() {
        let s = schema(json!(["board", "net_name", "layer"]));
        assert_eq!(
            first_missing_required(&s, &json!({ "layer": "F.Cu" })).as_deref(),
            Some("board")
        );
        assert_eq!(
            first_missing_required(&s, &json!({ "board": "b.kicad_pcb" })).as_deref(),
            Some("net_name")
        );
    }

    /// An explicit `null` is a caller who has not supplied the argument —
    /// every `as_str()`/`as_array()` read would treat it that way, so the
    /// check must too, or the two paths disagree.
    #[test]
    fn an_explicit_null_counts_as_absent() {
        assert_eq!(
            first_missing_required(&schema(json!(["board"])), &json!({ "board": null })).as_deref(),
            Some("board")
        );
    }

    #[test]
    fn nothing_missing_when_all_are_present() {
        assert_eq!(
            first_missing_required(
                &schema(json!(["board", "net_name"])),
                &json!({ "board": "b", "net_name": "GND" })
            ),
            None
        );
    }

    /// The presence check leaves type errors to schema validation.
    #[test]
    fn a_wrong_type_passes_the_presence_check() {
        assert_eq!(
            first_missing_required(&schema(json!(["query"])), &json!({ "query": 123 })),
            None
        );
    }

    #[test]
    fn a_schema_with_no_required_list_never_reports_one() {
        assert_eq!(
            first_missing_required(&json!({ "type": "object" }), &json!({})),
            None
        );
        assert_eq!(first_missing_required(&schema(json!([])), &json!({})), None);
    }
}

/// Claude Desktop caches the first `tools/list` and never re-fetches it, so
/// out of the box it could call 20 of 217 tools (#459). The handshake now
/// tells us who is asking, and a known caching client gets the whole
/// catalogue before its first listing.
#[cfg(test)]
mod client_adaptation_tests {
    use super::*;
    use crate::tools::ServerConfig;

    async fn lazy_handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        })
        .await
        .expect("handler builds")
    }

    fn request(method: &str, params: Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(json!(1)),
            method: method.to_string(),
            params: Some(params),
        }
    }

    async fn listed_tool_count(handler: &McpHandler) -> usize {
        let out = handler
            .dispatch(&request("tools/list", json!({})))
            .await
            .expect("tools/list dispatches");
        out["tools"].as_array().expect("tools array").len()
    }

    fn initialize_from(client: &str) -> Value {
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": client, "version": "0.1.0"}
        })
    }

    fn full_catalogue() -> usize {
        crate::router::registry::ALL_TOOLSETS
            .iter()
            .map(|t| t.tool_count())
            .sum::<usize>()
            + meta_tools::meta_tool_descriptions().len()
    }

    /// The exact string Claude Desktop sends, read from its own log.
    #[tokio::test]
    async fn claude_desktop_gets_the_full_catalogue_before_its_first_listing() {
        let handler = lazy_handler().await;
        let starter = listed_tool_count(&handler).await;
        handler
            .dispatch(&request("initialize", initialize_from("claude-ai")))
            .await
            .expect("initialize dispatches");
        let after = listed_tool_count(&handler).await;
        assert!(
            after > starter,
            "initialize must have loaded more than the starter kit: {starter} -> {after}"
        );
        assert_eq!(
            after,
            full_catalogue(),
            "a caching client must see the whole catalogue in its first listing"
        );
    }

    /// The Claude Desktop bridge into cloud agent sessions, as it appears in
    /// the app's MCP log: the suffix is the server's config key.
    #[tokio::test]
    async fn claude_desktop_cloud_bridge_gets_the_full_catalogue() {
        let handler = lazy_handler().await;
        handler
            .dispatch(&request(
                "initialize",
                initialize_from("local-agent-mode-konnect"),
            ))
            .await
            .expect("initialize dispatches");
        assert_eq!(listed_tool_count(&handler).await, full_catalogue());
    }

    /// A client that honours list_changed keeps the cheap starter kit; the
    /// context economy is the point of the router and must survive this.
    #[tokio::test]
    async fn other_clients_keep_the_starter_kit() {
        let handler = lazy_handler().await;
        let starter = listed_tool_count(&handler).await;
        handler
            .dispatch(&request("initialize", initialize_from("some-other-client")))
            .await
            .expect("initialize dispatches");
        assert_eq!(listed_tool_count(&handler).await, starter);
    }

    /// No clientInfo at all is neither an error nor a reason to load.
    #[tokio::test]
    async fn a_missing_client_name_is_tolerated() {
        let handler = lazy_handler().await;
        let starter = listed_tool_count(&handler).await;
        handler
            .dispatch(&request("initialize", json!({})))
            .await
            .expect("initialize dispatches");
        assert_eq!(listed_tool_count(&handler).await, starter);
    }

    struct FixedProbe(Option<&'static str>);

    impl crate::guidance::GuidanceProbe for FixedProbe {
        fn detail(&self) -> Value {
            json!({"probe_status": "ok"})
        }

        fn take_notice(&self) -> Option<String> {
            self.0.map(str::to_string)
        }
    }

    async fn initialize_result(handler: &McpHandler) -> Value {
        handler
            .dispatch(&request("initialize", initialize_from("claude-code")))
            .await
            .expect("initialize dispatches")
    }

    /// Rules reach every session, independently of the optional drift notice.
    #[tokio::test]
    async fn initialize_carries_a_guidance_notice_only_when_there_is_one() {
        let bare = lazy_handler().await;
        assert_eq!(
            initialize_result(&bare).await["instructions"],
            crate::guidance::SESSION_RULES
        );

        let quiet = lazy_handler().await;
        quiet.set_guidance_probe(Arc::new(FixedProbe(None)));
        assert_eq!(
            initialize_result(&quiet).await["instructions"],
            crate::guidance::SESSION_RULES
        );

        let drifted = lazy_handler().await;
        drifted.set_guidance_probe(Arc::new(FixedProbe(Some("run copperpour init"))));
        let result = initialize_result(&drifted).await;
        assert_eq!(
            result["instructions"],
            format!("{}\n\nrun copperpour init", crate::guidance::SESSION_RULES)
        );
        assert_eq!(result["serverInfo"]["name"], "copperpour");
    }

    struct OneShotProbe(std::sync::Mutex<Option<String>>);

    impl crate::guidance::GuidanceProbe for OneShotProbe {
        fn detail(&self) -> Value {
            json!({"probe_status": "ok"})
        }

        fn peek_notice(&self) -> Option<String> {
            self.0.lock().unwrap().clone()
        }

        fn take_notice(&self) -> Option<String> {
            self.0.lock().unwrap().take()
        }
    }

    /// #722: `initialize` peeks at the guidance drift notice without consuming
    /// it, `get_guidance` (direct or through `call_tool`) leaves it pending so
    /// its `resources/read` payload is untouched, and the first other tool call
    /// carries `guidance_notice` once.
    #[tokio::test]
    async fn first_non_guidance_tool_call_carries_guidance_notice_once() {
        use crate::guidance::GuidanceProbe;
        let handler = lazy_handler().await;
        let probe = Arc::new(OneShotProbe(std::sync::Mutex::new(Some(
            "run copperpour init".to_string(),
        ))));
        handler.set_guidance_probe(probe.clone());

        // `initialize` includes the notice in `instructions` without consuming it.
        let init = initialize_result(&handler).await;
        assert_eq!(
            init["instructions"],
            format!("{}\n\nrun copperpour init", crate::guidance::SESSION_RULES)
        );

        // Neither direct `get_guidance` nor `call_tool` -> `get_guidance` consumes it.
        for call in [
            json!({"name": "get_guidance", "arguments": {"path": "copperpour/SKILL.md"}}),
            json!({
                "name": "call_tool",
                "arguments": {"name": "get_guidance", "arguments": {"path": "copperpour/SKILL.md"}}
            }),
        ] {
            let reply = handler
                .handle_message(
                    json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": call}),
                )
                .await
                .unwrap()
                .result
                .unwrap();
            let body: Value =
                serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
            assert!(
                body.get("guidance_notice").is_none(),
                "get_guidance must not consume or attach guidance_notice: {body}"
            );
        }

        // First non-`get_guidance` tool call receives `guidance_notice`.
        let first = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "load_toolset", "arguments": {"name": "templates"}}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let first_body: Value =
            serde_json::from_str(first["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(first_body["guidance_notice"], "run copperpour init");

        // Subsequent tool calls in the same drifted session keep `guidance_notice`
        // visible through the end of a multi-tool turn, while `take_notice()` on
        // the underlying probe was consumed on the first eligible call.
        assert_eq!(probe.take_notice(), None);
        let second = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {"name": "get_active_toolsets", "arguments": {}}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let second_body: Value =
            serde_json::from_str(second["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(second_body["guidance_notice"], "run copperpour init");

        // Sibling routes through `execute_tool`: a domain tool (`list_templates`
        // in the preloaded starter kit) and `call_tool` targeting a domain tool
        // also receive `guidance_notice` when they are the first eligible call.
        for call in [
            json!({"name": "list_templates", "arguments": {}}),
            json!({"name": "call_tool", "arguments": {"name": "list_templates", "arguments": {}}}),
        ] {
            let sibling_handler = lazy_handler().await;
            sibling_handler.set_guidance_probe(Arc::new(OneShotProbe(std::sync::Mutex::new(
                Some("run copperpour init".to_string()),
            ))));
            let reply = sibling_handler
                .handle_message(
                    json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": call}),
                )
                .await
                .unwrap()
                .result
                .unwrap();
            let body: Value =
                serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(body["guidance_notice"], "run copperpour init", "{call}");
        }
    }

    #[test]
    fn attach_guidance_notice_handles_json_objects_and_non_object_results() {
        let mut json_result = CallToolResult::json(&json!({"ok": true}));
        attach_guidance_notice(&mut json_result, "run copperpour init".to_string());
        let ToolContent::Text { text } = &json_result.content[0] else {
            panic!("expected text content");
        };
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["guidance_notice"], "run copperpour init");

        let mut plain_result = CallToolResult::error("plain error");
        attach_guidance_notice(&mut plain_result, "run copperpour init".to_string());
        assert_eq!(plain_result.content.len(), 2);
        let ToolContent::Text { text: appended } = &plain_result.content[1] else {
            panic!("expected appended text content");
        };
        assert_eq!(appended, "run copperpour init");
    }

    /// #50: Claude Code stays on the starter kit, so a `load_toolset` it
    /// sends through `tools/call` says how to recover if its client never
    /// refreshes the list.
    #[tokio::test]
    async fn claude_code_stays_lazy_and_load_toolset_names_the_recovery() {
        let handler = lazy_handler().await;
        let starter = listed_tool_count(&handler).await;
        handler
            .dispatch(&request("initialize", initialize_from("claude-code")))
            .await
            .expect("initialize dispatches");
        assert_eq!(listed_tool_count(&handler).await, starter);

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "load_toolset", "arguments": {"name": "templates"}}
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let body: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let hint = body["hint"].as_str().expect("load_toolset carries a hint");
        assert!(hint.contains("eager_toolsets"), "{hint}");
        assert!(hint.contains("find_tools"), "{hint}");
        assert!(hint.contains("call_tool"), "{hint}");
        assert!(hint.contains("read-only"), "{hint}");
        assert!(
            hint.contains("restart the process that owns the MCP connection"),
            "{hint}"
        );
        assert!(!hint.contains("restart the client session"), "{hint}");
        assert!(listed_tool_count(&handler).await > starter);
    }

    /// Claude Code honours list_changed and must not be swept up by a loose
    /// "claude" match: the cost is ~23K tokens on every listing.
    #[test]
    fn matching_is_case_insensitive_prefix_and_does_not_catch_claude_code() {
        assert!(client_caches_tool_list("claude-ai"));
        assert!(client_caches_tool_list("Claude-AI"));
        assert!(client_caches_tool_list("claude-ai-desktop"));
        assert!(client_caches_tool_list("local-agent-mode-konnect"));
        assert!(client_caches_tool_list("local-agent-mode-copperpour"));
        assert!(!client_caches_tool_list("local-agent-mode"));
        assert!(!client_caches_tool_list("claude-code"));
        assert!(!client_caches_tool_list("Claude Code"));
        assert!(!client_caches_tool_list(""));
    }
}

#[cfg(test)]
mod config_state_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    async fn call(handler: &McpHandler, tool: &str, arguments: Value) -> (bool, Value) {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        (
            result["isError"] == json!(true),
            serde_json::from_str(text).expect("tool body is JSON"),
        )
    }

    /// #580 through the served boundary: a project configuration that exists
    /// and cannot be parsed is a structured refusal from every tool that reads
    /// it, and no tool that writes it replaces it with the defaults.
    #[tokio::test]
    async fn a_malformed_project_configuration_is_refused_and_never_overwritten() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(".copperpour").join("project.json");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let original = r#"{"design_rules": ["keep me"],"#;
        std::fs::write(&config, original).unwrap();
        let project_dir = dir.path().display().to_string();

        for (tool, arguments) in [
            ("load_project_config", json!({ "project_dir": project_dir })),
            (
                "save_project_config",
                json!({ "project_dir": project_dir, "key_path": "fab.house", "value": "JLCPCB" }),
            ),
            (
                "add_design_rule",
                json!({ "project_dir": project_dir, "rule": "second", "scope": "project" }),
            ),
        ] {
            let (is_error, body) = call(&handler, tool, arguments).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(
                body["error"]["kind"], "invalid_configuration",
                "{tool}: {body}"
            );
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.starts_with("malformed_json:")),
                "{tool}: {body}"
            );
            assert_eq!(
                std::fs::read_to_string(&config).unwrap(),
                original,
                "{tool} left the user's file exactly as it was"
            );
        }
    }

    #[tokio::test]
    async fn an_absent_project_configuration_says_defaults_and_a_save_creates_it() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().display().to_string();

        let (is_error, loaded) = call(
            &handler,
            "load_project_config",
            json!({ "project_dir": project_dir }),
        )
        .await;
        assert!(!is_error, "{loaded}");
        assert_eq!(loaded["source"], "defaults", "{loaded}");
        assert!(
            !dir.path().join(".copperpour").exists(),
            "a load of an absent project file writes nothing"
        );

        let (is_error, saved) = call(
            &handler,
            "save_project_config",
            json!({ "project_dir": project_dir, "key_path": "fab.house", "value": "JLCPCB" }),
        )
        .await;
        assert!(!is_error, "{saved}");
        assert_eq!(saved["created"], true, "{saved}");

        let (_, reloaded) = call(
            &handler,
            "load_project_config",
            json!({ "project_dir": project_dir }),
        )
        .await;
        assert_eq!(reloaded["source"], "file", "{reloaded}");
        assert_eq!(reloaded["config"]["fab"]["house"], "JLCPCB", "{reloaded}");
    }
}

#[cfg(test)]
mod erc_report_shape_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// KiCad-authored fixture copied from the official `complex_hierarchy` demo.
    const KICAD_AUTHORED_SCHEMATIC: &str =
        include_str!("../../tests/fixtures/project_ownership/complex_hierarchy.kicad_sch");

    /// A stand-in kicad-cli that exits 0 and writes `report` to the `--output`
    /// path (`sch erc --output <path> …`, so the fourth argument).
    fn erc_cli_writing(dir: &std::path::Path, stem: &str, report: &str) -> std::path::PathBuf {
        crate::tools::cli::test_support::write_script(
            dir,
            stem,
            &format!(
                "#!/bin/sh\n: > \"$0.started\"\nprintf '%s' '{report}' > \"$4\"\nexit 0\n"
            ),
            &format!(
                "@echo off\r\ntype nul > \"%~f0.started\"\r\n> \"%~4\" echo {report}\r\nexit /b 0\r\n"
            ),
        )
    }

    async fn erc_handler(cli: &std::path::Path) -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: cli.display().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    fn erc_schematic(dir: &std::path::Path) -> std::path::PathBuf {
        let schematic = dir.join("clock.kicad_sch");
        std::fs::write(&schematic, KICAD_AUTHORED_SCHEMATIC).unwrap();
        schematic
    }

    async fn call_erc(handler: &McpHandler, arguments: Value) -> (bool, String) {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "run_erc",
                    "arguments": arguments
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns text")
            .to_string();
        (result["isError"] == json!(true), text)
    }

    async fn run_erc_through_dispatch(stem: &str, report: &str) -> (bool, String) {
        let control = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let schematic = erc_schematic(project.path());
        let cli = erc_cli_writing(control.path(), stem, report);
        call_erc(&erc_handler(&cli).await, json!({ "schematic": schematic })).await
    }

    #[cfg(feature = "issue-reporting")]
    async fn assert_erc_preflight_refusal(
        dir: &std::path::Path,
        arguments: Value,
        kind: &str,
        diagnostic: &str,
    ) -> Value {
        use crate::issue_reporting::{IssueReporter, IssueReportingConfig};

        let cli = erc_cli_writing(
            dir,
            "fake-kicad-cli",
            r#"{"sheets":[{"path":"/","violations":[]}]}"#,
        );
        let handler = erc_handler(&cli).await;
        let reporter = Arc::new(IssueReporter::with_overrides(
            IssueReportingConfig {
                enabled: true,
                capture: true,
                automatic: false,
            },
            None,
            Some(dir.join("pending-reports")),
            None,
            None,
            "stdio".into(),
            None,
        ));
        let config = reporter.effective_config();
        assert!(config.enabled && config.capture && !config.automatic);
        handler.set_issue_reporter(reporter.clone());

        let (is_error, text) = call_erc(&handler, arguments).await;
        let body: Value = serde_json::from_str(&text).unwrap();
        let started = std::path::PathBuf::from(format!("{}.started", cli.display()));
        assert!(
            !started.exists(),
            "invalid request started kicad-cli: {body}"
        );
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert!(
            body["message"].as_str().unwrap().contains(diagnostic),
            "{body}"
        );
        assert!(reporter.list_pending().is_empty());
        body
    }

    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn run_erc_refuses_unknown_severity_before_cli() {
        for severity in ["errors", "Error"] {
            let dir = tempfile::tempdir().unwrap();
            let schematic = erc_schematic(dir.path());
            let output = dir.path().join("erc.json");
            assert_erc_preflight_refusal(
                dir.path(),
                json!({ "schematic": schematic, "severity": severity, "output": output }),
                "invalid_argument",
                &format!(
                    "Argument 'severity' is invalid: \"{severity}\" is not one of \
                     \"error\", \"warning\" or \"info\""
                ),
            )
            .await;
            assert!(!output.exists());
        }
    }

    #[cfg(feature = "issue-reporting")]
    #[tokio::test]
    async fn run_erc_refuses_output_parent_that_is_missing_or_a_file_before_cli() {
        let dir = tempfile::tempdir().unwrap();
        let schematic = erc_schematic(dir.path());
        let missing = dir.path().join("reports");
        assert_erc_preflight_refusal(
            dir.path(),
            json!({ "schematic": schematic, "severity": "info", "output": missing.join("erc.json") }),
            "file_not_found",
            &format!("ERC output directory not found: {}", missing.display()),
        )
        .await;
        assert!(!missing.exists());

        let dir = tempfile::tempdir().unwrap();
        let schematic = erc_schematic(dir.path());
        let file = dir.path().join("reports");
        std::fs::write(&file, "keep").unwrap();
        let body = assert_erc_preflight_refusal(
            dir.path(),
            json!({ "schematic": schematic, "severity": "info", "output": file.join("erc.json") }),
            "invalid_argument",
            &format!("ERC output parent is not a directory: {}", file.display()),
        )
        .await;
        assert_eq!(body["error"]["field"], "output", "{body}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    }

    /// #581 through the served boundary: a kicad-cli that exits 0 and writes
    /// something that is not an ERC report must not come back as a clean ERC.
    #[tokio::test]
    async fn an_unrecognised_erc_report_is_an_error_not_zero_violations() {
        for (stem, report) in [
            ("erc-empty-object", "{}"),
            ("erc-drc-shaped", r#"{"violations":[]}"#),
            ("erc-no-sheets", r#"{"sheets":[]}"#),
            (
                "erc-sheet-without-violations",
                r#"{"sheets":[{"path":"/"}]}"#,
            ),
        ] {
            let (is_error, text) = run_erc_through_dispatch(stem, report).await;
            assert!(is_error, "{report} was served as a result: {text}");
            assert!(text.contains("ERC report"), "{report}: {text}");
            assert!(
                !text.contains("\"total\""),
                "{report}: no violation count may be reported: {text}"
            );
        }
    }

    /// The control: a report kicad-cli could write for a clean schematic is a
    /// clean result, so the refusal above is about shape and not about zero.
    #[tokio::test]
    async fn a_conforming_clean_report_is_still_a_clean_result() {
        let (is_error, text) =
            run_erc_through_dispatch("erc-clean", r#"{"sheets":[{"path":"/","violations":[]}]}"#)
                .await;
        assert!(!is_error, "{text}");
        let body: Value = serde_json::from_str(&text).expect("tool body is JSON");
        assert_eq!(body["total"], 0, "{body}");
        assert_eq!(body["errors"], 0, "{body}");
    }
}

#[cfg(test)]
mod sheet_pin_geometry_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    const ROOT: &str =
        include_str!("../../tests/fixtures/sheet_pin_edges/sheet_pin_edges.kicad_sch");
    const CHILD: &str = include_str!("../../tests/fixtures/sheet_pin_edges/child.kicad_sch");
    const LEFT_PIN: &str = "(at 101.6 106.68 180)";

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .unwrap()
    }

    async fn validate(handler: &McpHandler, placement: &str, child_present: bool) -> Value {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sheet_pin_edges.kicad_sch");
        let child = dir.path().join("child.kicad_sch");
        assert_eq!(ROOT.matches(LEFT_PIN).count(), 1);
        let source = ROOT.replace(LEFT_PIN, placement);
        std::fs::write(&root, &source).unwrap();
        if child_present {
            std::fs::write(&child, CHILD).unwrap();
        }
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 687, "method": "tools/call",
                "params": { "name": "validate_sheet_pins", "arguments": { "schematic": root } }
            }))
            .await
            .expect("served tools/call response");
        let result = response.result.expect("JSON-RPC result");
        assert_ne!(result["isError"], true, "{result}");
        assert_eq!(
            std::fs::read_to_string(&root).unwrap(),
            source,
            "validator must not repair the parent"
        );
        if child_present {
            assert_eq!(
                std::fs::read_to_string(&child).unwrap(),
                CHILD,
                "validator must not change the child"
            );
        } else {
            assert!(
                !child.exists(),
                "validator must not create the missing child"
            );
        }
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn sheet_pin_geometry_reports_the_silent_net_merge_repro_through_dispatch() {
        let report = validate(&handler().await, "(at 101.6 106.68 0)", true).await;
        assert_eq!(report["issue_count"], 1, "{report}");
        let issue = &report["issues"][0];
        assert_eq!(issue["kind"], "pin_position_mismatch");
        assert_eq!(issue["sheet"], "child");
        assert_eq!(issue["pin"], "A");
        assert_eq!(issue["file"], "child.kicad_sch");
        assert!(issue["schematic"]
            .as_str()
            .unwrap()
            .ends_with("sheet_pin_edges.kicad_sch"));
        assert_eq!(
            issue["stored_position"],
            json!({"x":101.6,"y":106.68,"rotation":0.0})
        );
        let edge = &issue["expected_edge"];
        assert_eq!(edge["side"], "right");
        assert_eq!(edge["axis"], "x");
        assert_eq!(edge["span_axis"], "y");
        for (field, expected) in [
            ("coordinate", 152.4),
            ("span_start", 101.6),
            ("span_end", 132.08),
        ] {
            assert!((edge[field].as_f64().unwrap() - expected).abs() < 1e-6);
        }
        assert!(issue["recovery"]
            .as_str()
            .unwrap()
            .contains("edit_sheet_pin"));
    }

    #[tokio::test]
    async fn sheet_pin_geometry_checks_all_edges_and_their_spans_through_dispatch() {
        let handler = handler().await;
        for (placement, side) in [
            ("(at 101.6 106.68 0)", "right"),
            ("(at 152.4 106.68 180)", "left"),
            ("(at 110 132.08 90)", "top"),
            ("(at 110 101.6 270)", "bottom"),
            ("(at 101.6 99 180)", "left"),
            ("(at 152.4 134 0)", "right"),
            ("(at 99 101.6 90)", "top"),
            ("(at 154 132.08 270)", "bottom"),
        ] {
            let report = validate(&handler, placement, true).await;
            assert_eq!(report["issue_count"], 1, "{placement}: {report}");
            assert_eq!(report["issues"][0]["expected_edge"]["side"], side);
        }
        for placement in [
            LEFT_PIN,
            "(at 152.4 110 0)",
            "(at 110 101.6 90)",
            "(at 110 132.08 270)",
            "(at 101.6 101.6 180)",
            "(at 152.4 132.08 0)",
            "(at 101.6000005 106.68 180)",
        ] {
            let report = validate(&handler, placement, true).await;
            assert_eq!(report["issue_count"], 0, "{placement}: {report}");
        }
    }

    #[tokio::test]
    async fn sheet_pin_geometry_checks_parent_even_when_child_is_missing() {
        let report = validate(&handler().await, "(at 101.6 106.68 0)", false).await;
        assert_eq!(report["issue_count"], 2, "{report}");
        assert_eq!(report["issues"][0]["kind"], "pin_position_mismatch");
        assert_eq!(report["issues"][1]["error"], "child file not found on disk");
    }

    #[tokio::test]
    async fn sheet_pin_geometry_reports_a_rotation_that_names_no_edge() {
        let report = validate(&handler().await, "(at 101.6 106.68 45)", true).await;
        assert_eq!(report["issue_count"], 1, "{report}");
        assert_eq!(report["issues"][0]["kind"], "invalid_pin_rotation");
        assert_eq!(report["issues"][0]["stored_position"]["rotation"], 45.0);
        assert!(report["issues"][0]["expected_edge"].is_null());
    }
}

#[cfg(test)]
mod ipc_uncertainty_dispatch_tests {
    use super::*;
    use crate::test_support::MockIpcServer;
    use crate::tools::{pcb_board::board_mock::board_document, ServerConfig};
    use copperpour_ipc::{builders::pack_any, gen::kiapi};

    #[tokio::test]
    async fn served_write_preserves_unknown_outcome_and_saved_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let before =
            include_str!("../../../copperpour-sexp/tests/fixtures/gr_poly_outline.kicad_pcb");
        std::fs::write(&board, before).unwrap();
        let document = board_document(&board.to_string_lossy());
        let mock = MockIpcServer::spawn("unknown-write", move |request| {
            let command = request.message.unwrap();
            if command.type_url.ends_with("GetOpenDocuments") {
                kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: kiapi::common::ApiStatusCode::AsOk as i32,
                        error_message: String::new(),
                    }),
                    header: None,
                    message: Some(pack_any(
                        &kiapi::common::commands::GetOpenDocumentsResponse {
                            documents: vec![document.clone()],
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    )),
                }
            } else {
                kiapi::common::ApiResponse {
                    status: None,
                    header: None,
                    message: None,
                }
            }
        });
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: mock.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 658, "method": "tools/call",
                "params": { "name": "add_mounting_hole", "arguments": {
                    "board": board.to_string_lossy(), "x": 5.0, "y": 6.0, "reference": "H1"
                }}
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert_eq!(result["isError"], true, "{result}");
        let text = result["content"][0]["text"].as_str().unwrap();
        let value: Value = serde_json::from_str(text).unwrap();
        assert_eq!(value["error"]["kind"], "ipc_outcome_unknown", "{value}");
        assert_eq!(value["error"]["retry_safe"], false);
        assert_eq!(value["error"]["board_state"], "unknown");
        assert!(!text.contains("was not modified"));
        assert_eq!(std::fs::read_to_string(board).unwrap(), before);
    }
}

#[cfg(test)]
mod component_properties_dispatch_tests {
    use super::*;
    use crate::tools::ServerConfig;

    const SHEET: &str = include_str!("../../tests/fixtures/component_fields_kicad10.kicad_sch");
    const R1_UUID: &str = "8b9b7750-3421-4b18-92a3-4bddb63e9056";
    const U1_UNIT_1: &str = "db4e5e3c-9adc-40eb-a748-d1a1a0578a45";

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    async fn call(handler: &McpHandler, tool: &str, arguments: Value) -> Value {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 679,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"]
            .as_str()
            .expect("tool returns JSON text");
        serde_json::from_str(text).expect("tool body is JSON")
    }

    fn schematic(dir: &tempfile::TempDir) -> String {
        let path = dir.path().join("properties.kicad_sch");
        std::fs::write(&path, SHEET).unwrap();
        path.display().to_string()
    }

    /// R1 as the fixture stores it: every existing field of its list row, and
    /// its properties with the standard and empty ones included.
    fn r1_row() -> Value {
        json!({
            "reference": "R1",
            "value": "10k",
            "footprint": "",
            "lib_id": "Device:R",
            "x": 101.6,
            "y": 76.2,
            "rotation": 0.0,
            "mirror_x": false,
            "mirror_y": false,
            "dnp": false,
            "properties": {
                "Reference": "R1",
                "Value": "10k",
                "Footprint": "",
                "Datasheet": "",
                "Description": "Resistor",
                "LCSC": "C679001",
                "MPN": "MPN-679-R1"
            }
        })
    }

    /// `properties` is a public response field (#679); prove KiCad-saved
    /// `LCSC` and `MPN` survive the served `tools/call` boundary and leave
    /// every existing field as it was.
    #[tokio::test]
    async fn get_reports_custom_properties_across_the_served_dispatch() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let schematic = schematic(&dir);

        let r1 = call(
            &handler,
            "get_schematic_component",
            json!({ "schematic": schematic, "reference": "R1" }),
        )
        .await;
        let mut expected = r1_row();
        expected["uuid"] = json!(R1_UUID);
        expected["unit_count"] = json!(1);
        expected["units"] = json!([{
            "unit": 1,
            "x": 101.6,
            "y": 76.2,
            "rotation": 0.0,
            "mirror_x": false,
            "mirror_y": false,
            "dnp": false,
            "uuid": R1_UUID
        }]);
        assert_eq!(r1, expected);

        // KiCad saved U1's unit 2 first; the component is still unit 1.
        let u1 = call(
            &handler,
            "get_schematic_component",
            json!({ "schematic": schematic, "reference": "U1" }),
        )
        .await;
        assert_eq!(u1["uuid"], U1_UNIT_1, "{u1}");
        assert_eq!(u1["properties"]["LCSC"], "C679002", "{u1}");
        assert_eq!(u1["properties"]["MPN"], "MPN-679-U1", "{u1}");
    }

    /// The same through `list_schematic_components`, one object on each placed
    /// unit's row.
    #[tokio::test]
    async fn list_reports_custom_properties_across_the_served_dispatch() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let listed = call(
            &handler,
            "list_schematic_components",
            json!({ "schematic": schematic(&dir), "verbose": true }),
        )
        .await;
        assert_eq!(listed["count"], 4, "{listed}");
        for row in listed["components"].as_array().unwrap() {
            match row["reference"].as_str() {
                Some("R1") => assert_eq!(*row, r1_row()),
                Some("U1") => {
                    assert_eq!(row["properties"]["LCSC"], "C679002", "{listed}");
                    assert_eq!(row["properties"]["MPN"], "MPN-679-U1", "{listed}");
                }
                other => panic!("unexpected reference {other:?}: {listed}"),
            }
        }
    }
}

#[cfg(test)]
mod native_dnp_dispatch_tests {
    //! KiCad's native DNP attribute across the served `tools/call` path (#415).
    use super::*;
    use crate::tools::ServerConfig;

    const SHEET: &str = include_str!("../../tests/fixtures/dnp_kicad10.kicad_sch");

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    async fn call(handler: &McpHandler, tool: &str, arguments: Value) -> Value {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 415,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        response.result.expect("successful JSON-RPC response")
    }

    fn body(result: &Value) -> Value {
        assert_ne!(result["isError"], json!(true), "{result}");
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    #[tokio::test]
    async fn dnp_is_written_and_read_back_through_the_served_dispatch() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dnp.kicad_sch");
        std::fs::write(&path, SHEET).unwrap();
        let schematic = path.display().to_string();

        let edited = body(
            &call(
                &handler,
                "edit_schematic_component",
                json!({ "schematic": schematic, "reference": "U1", "dnp": true }),
            )
            .await,
        );
        assert_eq!(edited["dnp"], true, "{edited}");
        let got = body(
            &call(
                &handler,
                "get_schematic_component",
                json!({ "schematic": schematic, "reference": "U1" }),
            )
            .await,
        );
        assert_eq!(got["dnp"], true, "{got}");
        assert_eq!(
            got["units"]
                .as_array()
                .unwrap()
                .iter()
                .map(|unit| unit["dnp"].clone())
                .collect::<Vec<_>>(),
            [json!(true), json!(true), json!(true)],
            "{got}"
        );

        let batch = body(
            &call(
                &handler,
                "batch_edit_schematic_components",
                json!({ "schematic": schematic, "edits": [{ "reference": "U1", "dnp": false }] }),
            )
            .await,
        );
        assert_eq!(batch["updated"][0]["dnp"], false, "{batch}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
    }

    #[tokio::test]
    async fn a_non_boolean_dnp_and_a_dnp_property_are_refused_through_the_served_dispatch() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dnp.kicad_sch");
        std::fs::write(&path, SHEET).unwrap();
        let schematic = path.display().to_string();

        for arguments in [
            json!({ "schematic": schematic, "reference": "R1", "dnp": "yes" }),
            json!({ "schematic": schematic, "reference": "R1", "fields": { "DNP": "yes" } }),
        ] {
            let result = call(&handler, "edit_schematic_component", arguments.clone()).await;
            assert_eq!(result["isError"], true, "{arguments}: {result}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                SHEET,
                "{arguments}"
            );
        }
    }
}

#[cfg(test)]
mod label_children_dispatch_tests {
    //! An unrelated schematic edit must keep every child KiCad wrote on a label,
    //! `(fields_autoplaced …)` in particular, in the form the file used (#695).
    use super::*;
    use crate::tools::ServerConfig;

    const KICAD7: &str =
        include_str!("../../../copperpour-schematic-editor/tests/fixtures/labels_kicad7.kicad_sch");
    const KICAD9: &str =
        include_str!("../../../copperpour-schematic-editor/tests/fixtures/labels_kicad9.kicad_sch");

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .unwrap()
    }

    /// Serve one `add_wire` far from every label and return the file it wrote.
    async fn add_unrelated_wire(source: &str) -> String {
        let dir = tempfile::tempdir().unwrap();
        let sheet = dir.path().join("labels.kicad_sch");
        std::fs::write(&sheet, source).unwrap();
        let response = handler()
            .await
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 695, "method": "tools/call",
                "params": { "name": "add_wire", "arguments": {
                    "schematic": sheet, "x1": 12.7, "y1": 12.7, "x2": 25.4, "y2": 12.7
                } }
            }))
            .await
            .expect("served tools/call response");
        let result = response.result.expect("JSON-RPC result");
        assert_ne!(result["isError"], true, "{result}");
        let written = std::fs::read_to_string(&sheet).unwrap();
        assert!(written.contains("(wire"), "the edit was not written");
        written
    }

    /// The text that follows `anchor` in `text`, from its next child on.
    fn after<'a>(text: &'a str, anchor: &str) -> &'a str {
        let at = text
            .find(anchor)
            .unwrap_or_else(|| panic!("{anchor} missing"));
        text[at + anchor.len()..].trim_start()
    }

    #[tokio::test]
    async fn a_kicad8_or_later_token_keeps_its_value_and_position() {
        let written = add_unrelated_wire(KICAD9).await;
        assert_eq!(written.matches("(fields_autoplaced yes)").count(), 1);
        assert!(after(&written, "(at 226.695 151.13 180)").starts_with("(fields_autoplaced yes)"));
        // The label that never had the token still does not.
        let cc2 = &written[written.find("(label \"CC2\"").unwrap()..];
        assert!(!cc2[..cc2.find("(uuid").unwrap()].contains("fields_autoplaced"));
    }

    #[tokio::test]
    async fn a_kicad7_bare_token_stays_bare_on_both_label_types() {
        let written = add_unrelated_wire(KICAD7).await;
        assert_eq!(
            written.matches("(fields_autoplaced)").count(),
            2,
            "{written}"
        );
        assert!(!written.contains("fields_autoplaced yes"), "{written}");
        assert!(after(&written, "(at 187.96 275.59 0)").starts_with("(fields_autoplaced)"));
        assert!(after(&written, "(at 394.97 69.85 0)").starts_with("(fields_autoplaced)"));
    }
}

#[cfg(test)]
mod zone_deletion_dispatch_tests {
    use super::*;
    use crate::test_support::MockIpcServer;
    use crate::tools::pcb_board::board_mock::board_document;
    use crate::tools::ServerConfig;
    use copperpour_ipc::{builders::pack_any, gen::kiapi};
    use prost::Message;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    const ZONE_FIXTURE: &[u8] =
        include_bytes!("../../../copperpour-sexp/tests/fixtures/zone_outline_elements.kicad_pcb");
    const ZONE_IDS: [&str; 3] = [
        "9a05f3f6-3b48-4653-80ad-b87c8f0311e2",
        "5735a8ec-4c09-4701-8363-571f8dfc4353",
        "3fbf99d0-27e9-4110-a352-2139dde74d30",
    ];

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    async fn call(handler: &McpHandler, id: u64, name: &str, arguments: Value) -> CallToolResult {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments}
            }))
            .await
            .expect("request returns a response");
        assert!(response.error.is_none(), "tool errors are MCP results");
        serde_json::from_value(response.result.expect("tools/call returns a result"))
            .expect("result uses the advertised MCP shape")
    }

    fn body(result: &CallToolResult) -> Value {
        let text = match result.content.first() {
            Some(ToolContent::Text { text }) => text,
            other => panic!("expected JSON text, got {other:?}"),
        };
        serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}"))
    }

    const LIVE_BOARD_FIXTURE: &[u8] =
        include_bytes!("../../../copperpour-sexp/tests/fixtures/ecc83-pp.kicad_pcb");
    const LIVE_ZONE_PAYLOAD: &[u8] =
        include_bytes!("../../tests/fixtures/issue_474_copper_zone_0.ipc.bin");
    const LIVE_ZONE_UUID: &str = "00000000-0000-0000-0000-00004eed97a2";
    const RULE_AREA_PAYLOAD: &[u8] =
        include_bytes!("../../tests/fixtures/issue_474_zone_0.ipc.bin");
    const RULE_AREA_BOARD_FIXTURE: &[u8] =
        include_bytes!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb");

    #[derive(Clone)]
    struct MockBoard {
        path: String,
        original: String,
        after_delete: String,
        zones: Vec<prost_types::Any>,
    }

    struct LiveMockState {
        boards: Vec<MockBoard>,
        deleted: std::collections::HashSet<String>,
        deleted_zone_ids: HashMap<String, std::collections::HashSet<String>>,
        delete_ids: Vec<String>,
        requests: Vec<String>,
        get_items_reads: HashMap<String, usize>,
        wrong_type_after_list: bool,
        fail_postdelete_get_items: bool,
        postdelete_busy_reads: usize,
        reject_refill: bool,
        empty_items: bool,
        change_snapshot_during_next_inventory: bool,
        snapshot_change_save_reads: HashMap<String, usize>,
        no_open_documents: bool,
        change_revision_on_begin_commit: bool,
        revision_changed: bool,
        fail_rollback: bool,
        end_commit_actions: Vec<i32>,
        refill_targets: Vec<String>,
    }

    fn board_path(document: &kiapi::common::types::DocumentSpecifier) -> String {
        match document.identifier.as_ref() {
            Some(kiapi::common::types::document_specifier::Identifier::BoardFilename(path)) => {
                path.clone()
            }
            other => panic!("expected a board document identifier, got {other:?}"),
        }
    }

    fn live_fixture_board(path: &std::path::Path) -> MockBoard {
        live_fixture_board_with(
            path,
            LIVE_BOARD_FIXTURE,
            vec![live_zone_payload()],
            LIVE_ZONE_UUID,
        )
    }

    fn live_zone_payload() -> prost_types::Any {
        prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.Zone".to_string(),
            value: LIVE_ZONE_PAYLOAD.to_vec(),
        }
    }

    fn rule_area_payload() -> prost_types::Any {
        prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.Zone".to_string(),
            value: RULE_AREA_PAYLOAD.to_vec(),
        }
    }

    fn captured_zone_uuid(payload: &[u8]) -> String {
        kiapi::board::types::Zone::decode(payload)
            .expect("captured zone payload decodes")
            .id
            .expect("captured zone has a UUID")
            .value
    }

    fn native_fixture_with_copper_and_rule_area() -> String {
        let rule_uuid = captured_zone_uuid(RULE_AREA_PAYLOAD);
        let rule_board = String::from_utf8_lossy(RULE_AREA_BOARD_FIXTURE);
        let marker = format!("(uuid \"{rule_uuid}\")");
        let uuid_offset = rule_board
            .find(&marker)
            .expect("captured rule-area UUID exists in its native fixture");
        let zone_start = rule_board[..uuid_offset]
            .rfind("(zone")
            .expect("captured UUID belongs to a native zone");
        let (start, end) =
            copperpour_sexp::writer::find_block_with_leading_whitespace(&rule_board, zone_start)
                .expect("captured rule area has a complete native source span");
        let rule_block = &rule_board[start..end];

        let mut combined = String::from_utf8_lossy(LIVE_BOARD_FIXTURE).into_owned();
        let root_close = combined
            .rfind(')')
            .expect("native copper fixture has a root closing delimiter");
        combined.insert_str(root_close, &format!("\n{rule_block}\n"));
        combined
    }

    fn live_fixture_board_with(
        path: &std::path::Path,
        fixture: &[u8],
        zones: Vec<prost_types::Any>,
        delete_uuid: &str,
    ) -> MockBoard {
        let original = String::from_utf8_lossy(fixture).into_owned();
        let uuid_marker = format!("(uuid \"{delete_uuid}\")");
        let uuid_offset = original
            .find(&uuid_marker)
            .expect("target UUID exists in the native fixture");
        let start = original[..uuid_offset]
            .rfind("(zone")
            .expect("target UUID belongs to a native zone");
        let (start, end) =
            copperpour_sexp::writer::find_block_with_leading_whitespace(&original, start)
                .expect("native fixture zone has a complete source span");
        let after_delete = copperpour_sexp::writer::apply_edits(
            original.clone(),
            vec![copperpour_sexp::writer::SexpEdit::delete(start, end)],
        );
        MockBoard {
            path: path.to_string_lossy().into_owned(),
            original,
            after_delete,
            zones,
        }
    }

    fn live_mock(boards: Vec<MockBoard>) -> (MockIpcServer, Arc<Mutex<LiveMockState>>) {
        let state = Arc::new(Mutex::new(LiveMockState {
            boards: boards.clone(),
            deleted: Default::default(),
            deleted_zone_ids: HashMap::new(),
            delete_ids: Vec::new(),
            requests: Vec::new(),
            get_items_reads: HashMap::new(),
            wrong_type_after_list: false,
            fail_postdelete_get_items: false,
            postdelete_busy_reads: 0,
            reject_refill: false,
            empty_items: false,
            change_snapshot_during_next_inventory: false,
            snapshot_change_save_reads: HashMap::new(),
            no_open_documents: false,
            change_revision_on_begin_commit: false,
            revision_changed: false,
            fail_rollback: false,
            end_commit_actions: Vec::new(),
            refill_targets: Vec::new(),
        }));
        let shared = state.clone();
        let documents = boards
            .iter()
            .map(|board| board_document(&board.path))
            .collect::<Vec<_>>();
        let server = MockIpcServer::spawn("served-zone-delete", move |request| {
            let command = request.message.expect("IPC request has a command");
            let command_name = command.type_url.rsplit('.').next().unwrap_or_default();
            let mut state = shared.lock().unwrap();
            let ok = |message| kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsOk as i32,
                    error_message: String::new(),
                }),
                header: None,
                message,
            };
            let refused =
                |status: kiapi::common::ApiStatusCode, error: &str| kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: status as i32,
                        error_message: error.to_string(),
                    }),
                    header: None,
                    message: None,
                };

            match command_name {
                "GetOpenDocuments" => ok(Some(pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: if state.no_open_documents {
                            Vec::new()
                        } else {
                            documents.clone()
                        },
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                ))),
                "SaveDocumentToString" => {
                    let query = kiapi::common::commands::SaveDocumentToString::decode(
                        command.value.as_slice(),
                    )
                    .expect("SaveDocumentToString request");
                    let document = query.document.expect("document target");
                    let path = board_path(&document);
                    state.requests.push(format!("save:{path}"));
                    let board = state
                        .boards
                        .iter()
                        .find(|board| board.path == path)
                        .expect("target board is among open documents");
                    let mut contents = if state.deleted.contains(&path) {
                        board.after_delete.clone()
                    } else {
                        board.original.clone()
                    };
                    if state.change_snapshot_during_next_inventory {
                        let count = state
                            .snapshot_change_save_reads
                            .entry(path.clone())
                            .or_default();
                        *count += 1;
                        if *count == 2 {
                            contents.push('\n');
                            state.change_snapshot_during_next_inventory = false;
                        }
                    }
                    if state.revision_changed && !state.deleted.contains(&path) {
                        contents.push('\n');
                    }
                    ok(Some(pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            document: Some(document),
                            contents,
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    )))
                }
                "GetItems" => {
                    let query = kiapi::common::commands::GetItems::decode(command.value.as_slice())
                        .expect("GetItems request");
                    let document = query
                        .header
                        .and_then(|header| header.document)
                        .expect("GetItems document target");
                    let path = board_path(&document);
                    state.requests.push(format!("items:{path}"));
                    let count = {
                        let count = state.get_items_reads.entry(path.clone()).or_default();
                        *count += 1;
                        *count
                    };
                    if state.deleted.contains(&path) && state.postdelete_busy_reads > 0 {
                        state.postdelete_busy_reads -= 1;
                        return refused(
                            kiapi::common::ApiStatusCode::AsBusy,
                            "native refill still running",
                        );
                    }
                    if state.deleted.contains(&path) && state.fail_postdelete_get_items {
                        return refused(
                            kiapi::common::ApiStatusCode::AsBadRequest,
                            "post-delete item read failed",
                        );
                    }
                    let board = state
                        .boards
                        .iter()
                        .find(|board| board.path == path)
                        .expect("target board is among open documents");
                    let deleted_ids = state.deleted_zone_ids.get(&path);
                    let mut items = board
                        .zones
                        .iter()
                        .filter(|item| {
                            let decoded = kiapi::board::types::Zone::decode(item.value.as_slice())
                                .expect("mock zone payload decodes");
                            let id = decoded.id.map(|id| id.value).unwrap_or_default();
                            !deleted_ids.is_some_and(|ids| ids.contains(&id))
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    if state.empty_items && !state.deleted.contains(&path) {
                        items.clear();
                    }
                    if state.wrong_type_after_list && count > 1 {
                        for item in &mut items {
                            item.type_url =
                                "type.googleapis.com/kiapi.board.types.Track".to_string();
                        }
                    }
                    ok(Some(pack_any(
                        &kiapi::common::commands::GetItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            items,
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    )))
                }
                "BeginCommit" => {
                    state.requests.push("begin_commit".into());
                    if state.change_revision_on_begin_commit {
                        state.revision_changed = true;
                    }
                    ok(Some(pack_any(
                        &kiapi::common::commands::BeginCommitResponse {
                            id: Some(kiapi::common::types::Kiid {
                                value: "zone-test-commit".into(),
                            }),
                        },
                        "kiapi.common.commands.BeginCommitResponse",
                    )))
                }
                "DeleteItems" => {
                    let delete =
                        kiapi::common::commands::DeleteItems::decode(command.value.as_slice())
                            .expect("DeleteItems request");
                    let path = board_path(
                        &delete
                            .header
                            .expect("DeleteItems header")
                            .document
                            .expect("document"),
                    );
                    state.requests.push(format!("delete:{path}"));
                    state
                        .delete_ids
                        .extend(delete.item_ids.iter().map(|id| id.value.clone()));
                    state
                        .deleted_zone_ids
                        .entry(path.clone())
                        .or_default()
                        .extend(delete.item_ids.iter().map(|id| id.value.clone()));
                    state.deleted.insert(path);
                    ok(Some(pack_any(
                        &kiapi::common::commands::DeleteItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            deleted_items: Vec::new(),
                        },
                        "kiapi.common.commands.DeleteItemsResponse",
                    )))
                }
                "EndCommit" => {
                    let end = kiapi::common::commands::EndCommit::decode(command.value.as_slice())
                        .expect("EndCommit request");
                    state.end_commit_actions.push(end.action);
                    if state.fail_rollback
                        && end.action == kiapi::common::commands::CommitAction::CmaDrop as i32
                    {
                        return refused(
                            kiapi::common::ApiStatusCode::AsBadRequest,
                            "rollback rejected",
                        );
                    }
                    ok(Some(pack_any(
                        &kiapi::common::commands::EndCommitResponse {},
                        "kiapi.common.commands.EndCommitResponse",
                    )))
                }
                "RefillZones" if state.reject_refill => refused(
                    kiapi::common::ApiStatusCode::AsBadRequest,
                    "zone refill rejected",
                ),
                "RefillZones" => {
                    let refill =
                        kiapi::board::commands::RefillZones::decode(command.value.as_slice())
                            .expect("RefillZones request");
                    let document = refill.board.expect("RefillZones board target");
                    state.refill_targets.push(board_path(&document));
                    ok(None)
                }
                other => panic!("unexpected IPC command in zone test: {other}"),
            }
        });
        (server, state)
    }

    async fn handler_at(ipc_address: String) -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address,
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    #[tokio::test]
    async fn served_zone_saved_delete_removes_exactly_one_observed_zone() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("zones.kicad_pcb");
        std::fs::write(&board, ZONE_FIXTURE).unwrap();
        let path = board.display().to_string();
        let before = std::fs::read(&board).unwrap();

        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "saved"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        assert_eq!(observed["source"], "saved_board");
        let zones = observed["zones"].as_array().unwrap();
        assert_eq!(zones.len(), 3);
        let observed_ids = zones
            .iter()
            .map(|zone| zone["uuid"].as_str().unwrap())
            .collect::<Vec<_>>();
        for expected in ZONE_IDS {
            assert!(
                observed_ids.contains(&expected),
                "fixture zone {expected} must be listed"
            );
        }
        let target = zones[0]["uuid"].as_str().unwrap();
        let revision = observed["revision"].as_str().unwrap();

        let deleted = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": path,
                "uuid": target,
                "revision": revision,
                "source": "saved_board"
            }),
        )
        .await;
        assert!(!deleted.is_error, "{}", body(&deleted));
        assert_eq!(body(&deleted)["outcome"]["status"], "complete");

        let after = call(
            &handler,
            3,
            "list_zones",
            json!({"board": path, "board_source": "saved"}),
        )
        .await;
        assert!(!after.is_error, "{}", body(&after));
        let remaining = body(&after)["zones"].as_array().unwrap().clone();
        assert_eq!(remaining.len(), 2);
        assert!(!remaining.iter().any(|zone| zone["uuid"] == target));
        for zone in &zones[1..] {
            assert!(remaining.contains(zone), "unrelated zone changed: {zone}");
        }

        let written = std::fs::read(&board).unwrap();
        let prefix = before
            .iter()
            .zip(&written)
            .take_while(|(left, right)| left == right)
            .count();
        let suffix = before[prefix..]
            .iter()
            .rev()
            .zip(written[prefix..].iter().rev())
            .take_while(|(left, right)| left == right)
            .count();
        let removed = String::from_utf8_lossy(&before[prefix..before.len() - suffix]);
        let inserted = &written[prefix..written.len() - suffix];
        assert!(
            inserted.is_empty(),
            "zone deletion inserted or rewrote bytes"
        );
        assert_eq!(removed.matches("(zone").count(), 1);
        assert!(removed.contains(&format!("(uuid \"{target}\")")));
        for zone in &remaining {
            assert!(String::from_utf8_lossy(&written).contains(zone["uuid"].as_str().unwrap()));
        }
    }

    #[tokio::test]
    async fn served_zone_saved_observation_refuses_when_same_board_is_live() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("zones.kicad_pcb");
        std::fs::write(&board, ZONE_FIXTURE).unwrap();
        let mock_board = live_fixture_board(&board);
        let (server, state) = live_mock(vec![mock_board]);
        let handler = handler_at(server.address().to_string()).await;
        let path = board.to_string_lossy().to_string();

        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "saved"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        assert_eq!(observed["source"], "saved_board");
        let before_requests = state.lock().unwrap().requests.len();
        let before = std::fs::read(&board).unwrap();

        let result = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": path,
                "uuid": observed["zones"][0]["uuid"],
                "revision": observed["revision"],
                "source": "saved_board"
            }),
        )
        .await;
        assert!(result.is_error, "saved observation must not switch to live");
        assert_eq!(std::fs::read(&board).unwrap(), before);
        let state = state.lock().unwrap();
        let delete_requests = &state.requests[before_requests..];
        assert!(
            !delete_requests
                .iter()
                .any(|request| request.starts_with("items:")),
            "source-switch refusal must precede live zone inventory: {delete_requests:?}"
        );
        assert!(!delete_requests
            .iter()
            .any(|request| request == "begin_commit"));
        assert!(!delete_requests
            .iter()
            .any(|request| request.starts_with("delete:")));
        assert!(state.delete_ids.is_empty());
    }

    #[tokio::test]
    async fn served_zone_stale_revision_and_unknown_uuid_refuse_without_writing() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("zones.kicad_pcb");
        std::fs::write(&board, ZONE_FIXTURE).unwrap();
        let path = board.display().to_string();
        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "saved"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        let uuid = observed["zones"][0]["uuid"].clone();
        let revision = observed["revision"].as_str().unwrap();
        for (id, candidate_uuid, candidate_revision) in [
            ("stale", uuid, json!(format!("{revision}-stale"))),
            (
                "unknown",
                json!("00000000-0000-0000-0000-000000000000"),
                observed["revision"].clone(),
            ),
        ] {
            let before = std::fs::read(&board).unwrap();
            let result = call(
                &handler,
                if id == "stale" { 2 } else { 3 },
                "delete_zone",
                json!({
                    "board": path,
                    "uuid": candidate_uuid,
                    "revision": candidate_revision,
                    "source": "saved_board"
                }),
            )
            .await;
            assert!(result.is_error, "{id} observation must be refused");
            assert_eq!(
                std::fs::read(&board).unwrap(),
                before,
                "{id} refusal wrote the board"
            );
        }
    }

    #[tokio::test]
    async fn served_zone_delete_refuses_track_uuid_without_writing() {
        const BOARD_FIXTURE: &[u8] =
            include_bytes!("../../../copperpour-ipc/tests/fixtures/live_ipc.kicad_pcb");
        const TRACK_UUID: &str = "b1f4c0de-0000-4000-8000-00000000ad01";

        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("live-ipc-fixture.kicad_pcb");
        std::fs::write(&board, BOARD_FIXTURE).unwrap();
        let before = std::fs::read(&board).unwrap();
        let fixture = String::from_utf8_lossy(&before).replace("\r\n", "\n");
        let uuid_marker = format!("(uuid \"{TRACK_UUID}\")");
        let uuid_offset = fixture
            .find(&uuid_marker)
            .expect("hardcoded UUID exists in fixture");
        let segment_start = fixture[..uuid_offset]
            .rfind("(segment")
            .expect("UUID belongs to a preceding segment record");
        let segment_end = fixture[uuid_offset..]
            .find("\n\t)")
            .map(|offset| uuid_offset + offset)
            .expect("segment record has a closing delimiter");
        let segment = &fixture[segment_start..segment_end];
        assert!(segment.contains(&uuid_marker));
        assert!(segment.contains("(start 145 105)"));
        assert!(segment.contains("(end 195 105)"));
        let path = board.display().to_string();
        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "saved"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        assert_eq!(observed["source"], "saved_board");
        assert_eq!(observed["zones"].as_array().unwrap().len(), 2);
        assert!(!observed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .any(|zone| zone["uuid"] == TRACK_UUID));

        let result = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": path,
                "uuid": TRACK_UUID,
                "revision": observed["revision"],
                "source": "saved_board"
            }),
        )
        .await;
        assert!(
            result.is_error,
            "a track UUID must not be accepted as a zone"
        );
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn served_zone_schema_rejects_invalid_delete_arguments_before_file_write() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("zones.kicad_pcb");
        std::fs::write(&board, ZONE_FIXTURE).unwrap();
        let before = std::fs::read(&board).unwrap();
        let result = call(
            &handler,
            1,
            "delete_zone",
            json!({
                "board": board.display().to_string(),
                "uuid": "9a05f3f6-3b48-4653-80ad-b87c8f0311e2",
                "revision": 4,
                "source": "saved_board"
            }),
        )
        .await;
        assert!(result.is_error);
        let error = body(&result);
        assert_eq!(error["error"]["field"], "revision");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn served_zone_live_inventory_uses_native_snapshot_and_stale_revision_never_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("live.kicad_pcb");
        std::fs::write(&board, LIVE_BOARD_FIXTURE).unwrap();
        let mock_board = live_fixture_board(&board);
        let (server, state) = live_mock(vec![mock_board]);
        let handler = handler_at(server.address().to_string()).await;
        let path = board.to_string_lossy().to_string();

        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "live"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        assert_eq!(observed["source"], "ipc");
        assert_eq!(observed["zones"].as_array().unwrap().len(), 1);
        assert_eq!(observed["zones"][0]["uuid"], LIVE_ZONE_UUID);
        assert_eq!(observed["zones"][0]["kind"], "copper");

        let stale = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": path,
                "uuid": LIVE_ZONE_UUID,
                "revision": "stale-observation",
                "source": "ipc"
            }),
        )
        .await;
        assert!(stale.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&stale).as_deref(),
            Some("stale_target")
        );
        let state = state.lock().unwrap();
        assert!(
            state.delete_ids.is_empty(),
            "stale revision reached DeleteItems"
        );
        assert!(!state
            .requests
            .iter()
            .any(|request| request.starts_with("delete:")));
    }

    #[tokio::test]
    async fn served_zone_live_observation_refuses_if_board_closes_before_delete() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("live.kicad_pcb");
        std::fs::write(&board, LIVE_BOARD_FIXTURE).unwrap();
        let (server, state) = live_mock(vec![live_fixture_board(&board)]);
        let handler = handler_at(server.address().to_string()).await;
        let path = board.to_string_lossy().to_string();
        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "live"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        let before_requests = state.lock().unwrap().requests.len();
        state.lock().unwrap().no_open_documents = true;

        let result = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": path,
                "uuid": LIVE_ZONE_UUID,
                "revision": observed["revision"],
                "source": "ipc"
            }),
        )
        .await;
        assert!(result.is_error, "closed-board observation must be refused");
        let state = state.lock().unwrap();
        let delete_requests = &state.requests[before_requests..];
        assert!(!delete_requests
            .iter()
            .any(|request| request.starts_with("items:")));
        assert!(!delete_requests
            .iter()
            .any(|request| request == "begin_commit"));
        assert!(!delete_requests
            .iter()
            .any(|request| request.starts_with("delete:")));
        assert!(state.delete_ids.is_empty());
    }

    #[tokio::test]
    async fn served_zone_live_inconsistent_inventory_and_snapshot_race_refuse_before_commit() {
        for fault in ["empty_items", "changing_snapshot"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("live.kicad_pcb");
            std::fs::write(&board, LIVE_BOARD_FIXTURE).unwrap();
            let (server, state) = live_mock(vec![live_fixture_board(&board)]);
            let handler = handler_at(server.address().to_string()).await;
            let path = board.to_string_lossy().to_string();
            let listing = call(
                &handler,
                1,
                "list_zones",
                json!({"board": path, "board_source": "live"}),
            )
            .await;
            assert!(!listing.is_error, "{}", body(&listing));
            let observed = body(&listing);
            {
                let mut state = state.lock().unwrap();
                state.empty_items = fault == "empty_items";
                state.change_snapshot_during_next_inventory = fault == "changing_snapshot";
            }

            let result = call(
                &handler,
                2,
                "delete_zone",
                json!({
                    "board": path,
                    "uuid": LIVE_ZONE_UUID,
                    "revision": observed["revision"],
                    "source": "ipc"
                }),
            )
            .await;
            assert!(result.is_error, "{fault} must refuse deletion");
            let state = state.lock().unwrap();
            assert!(
                !state
                    .requests
                    .iter()
                    .any(|request| request == "begin_commit"),
                "{fault} passed the complete inventory/snapshot guard"
            );
            assert!(!state
                .requests
                .iter()
                .any(|request| request.starts_with("delete:")));
            assert!(state.delete_ids.is_empty());
        }
    }

    #[tokio::test]
    async fn served_zone_live_revision_change_inside_commit_skips_delete_and_failed_rollback_is_uncertain(
    ) {
        for fail_rollback in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("live.kicad_pcb");
            std::fs::write(&board, LIVE_BOARD_FIXTURE).unwrap();
            let (server, state) = live_mock(vec![live_fixture_board(&board)]);
            let handler = handler_at(server.address().to_string()).await;
            let path = board.to_string_lossy().to_string();
            let listing = call(
                &handler,
                1,
                "list_zones",
                json!({"board": path, "board_source": "live"}),
            )
            .await;
            assert!(!listing.is_error, "{}", body(&listing));
            let observed = body(&listing);
            {
                let mut state = state.lock().unwrap();
                state.change_revision_on_begin_commit = true;
                state.fail_rollback = fail_rollback;
            }

            let result = call(
                &handler,
                2,
                "delete_zone",
                json!({
                    "board": path,
                    "uuid": LIVE_ZONE_UUID,
                    "revision": observed["revision"],
                    "source": "ipc"
                }),
            )
            .await;
            assert!(result.is_error, "changed in-commit revision must fail");
            let outcome = body(&result);
            assert_eq!(
                outcome["outcome"]["status"],
                if fail_rollback { "uncertain" } else { "failed" }
            );
            let state = state.lock().unwrap();
            assert!(state
                .requests
                .iter()
                .any(|request| request == "begin_commit"));
            assert_eq!(
                state.end_commit_actions,
                vec![kiapi::common::commands::CommitAction::CmaDrop as i32],
                "failed prewrite validation attempts rollback"
            );
            assert!(!state
                .requests
                .iter()
                .any(|request| request.starts_with("delete:")));
            assert!(state.delete_ids.is_empty());
        }
    }

    #[tokio::test]
    async fn served_zone_live_wrong_any_type_refuses_without_delete_or_file_change() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("live.kicad_pcb");
        std::fs::write(&board, LIVE_BOARD_FIXTURE).unwrap();
        let before = std::fs::read(&board).unwrap();
        let mock_board = live_fixture_board(&board);
        let (server, state) = live_mock(vec![mock_board]);
        let handler = handler_at(server.address().to_string()).await;
        let path = board.to_string_lossy().to_string();
        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "live"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        state.lock().unwrap().wrong_type_after_list = true;

        let result = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": path,
                "uuid": LIVE_ZONE_UUID,
                "revision": observed["revision"],
                "source": "ipc"
            }),
        )
        .await;
        assert!(result.is_error, "wrong Any.type_url must refuse deletion");
        assert!(state.lock().unwrap().delete_ids.is_empty());
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn served_zone_live_binds_rule_area_refill_and_remaining_copper_to_exact_board() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.kicad_pcb");
        let second = dir.path().join("second.kicad_pcb");
        std::fs::write(&first, LIVE_BOARD_FIXTURE).unwrap();
        let combined_fixture = native_fixture_with_copper_and_rule_area();
        std::fs::write(&second, combined_fixture.as_bytes()).unwrap();
        let rule_uuid = captured_zone_uuid(RULE_AREA_PAYLOAD);
        let (server, state) = live_mock(vec![
            live_fixture_board(&first),
            live_fixture_board_with(
                &second,
                combined_fixture.as_bytes(),
                vec![live_zone_payload(), rule_area_payload()],
                &rule_uuid,
            ),
        ]);
        let handler = handler_at(server.address().to_string()).await;
        let first_path = first.to_string_lossy().to_string();
        let second_path = second.to_string_lossy().to_string();

        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": second_path, "board_source": "live"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        assert_eq!(observed["source"], "ipc");
        assert_eq!(observed["zones"].as_array().unwrap().len(), 2);
        let rule_area = observed["zones"]
            .as_array()
            .unwrap()
            .iter()
            .find(|zone| zone["uuid"] == rule_uuid)
            .expect("captured rule area is inventoried");
        assert_eq!(rule_area["kind"], "rule_area");
        let before_first = std::fs::read(&first).unwrap();
        let before_second = std::fs::read(&second).unwrap();
        let deleted = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": second_path,
                "uuid": rule_uuid,
                "revision": observed["revision"],
                "source": "ipc"
            }),
        )
        .await;
        assert!(!deleted.is_error, "{}", body(&deleted));
        assert_eq!(body(&deleted)["outcome"]["status"], "complete");
        assert_eq!(body(&deleted)["deleted"], true);
        assert_eq!(body(&deleted)["unrelated_zones_preserved"], true);
        assert_eq!(body(&deleted)["remaining_copper_filled"], true);
        assert_eq!(std::fs::read(&first).unwrap(), before_first);
        assert_eq!(std::fs::read(&second).unwrap(), before_second);
        let state = state.lock().unwrap();
        let requests = &state.requests;
        assert!(requests
            .iter()
            .any(|request| request == &format!("items:{second_path}")));
        assert!(requests
            .iter()
            .any(|request| request == &format!("save:{second_path}")));
        assert!(requests
            .iter()
            .any(|request| request == &format!("delete:{second_path}")));
        assert!(!requests
            .iter()
            .any(|request| request.ends_with(&first_path)));
        assert!(!state.deleted.contains(&first_path));
        assert!(state.deleted.contains(&second_path));
        assert_eq!(state.delete_ids, vec![rule_uuid]);
        assert_eq!(state.refill_targets, vec![second_path]);
    }

    async fn served_live_delete_result(reject_refill: bool, fail_postdelete_read: bool) -> Value {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("live.kicad_pcb");
        std::fs::write(&board, LIVE_BOARD_FIXTURE).unwrap();
        let mock_board = live_fixture_board(&board);
        let (server, state) = live_mock(vec![mock_board]);
        {
            let mut state = state.lock().unwrap();
            state.reject_refill = reject_refill;
            state.postdelete_busy_reads = if reject_refill { 0 } else { 2 };
            state.fail_postdelete_get_items = fail_postdelete_read;
        }
        let handler = handler_at(server.address().to_string()).await;
        let path = board.to_string_lossy().to_string();
        let listing = call(
            &handler,
            1,
            "list_zones",
            json!({"board": path, "board_source": "live"}),
        )
        .await;
        assert!(!listing.is_error, "{}", body(&listing));
        let observed = body(&listing);
        let result = call(
            &handler,
            2,
            "delete_zone",
            json!({
                "board": path,
                "uuid": LIVE_ZONE_UUID,
                "revision": observed["revision"],
                "source": "ipc"
            }),
        )
        .await;
        assert!(!result.is_error, "{}", body(&result));
        let outcome = body(&result);
        assert_eq!(
            state.lock().unwrap().delete_ids,
            vec![LIVE_ZONE_UUID.to_string()]
        );
        outcome
    }

    #[tokio::test]
    async fn served_zone_live_failed_refill_with_verified_delete_reports_partial() {
        let outcome = served_live_delete_result(true, false).await;
        assert_eq!(outcome["outcome"]["status"], "partial");
        assert_eq!(outcome["deleted"], true);
        assert_eq!(outcome["readback_verified"], true);
        assert_eq!(outcome["refill_request_accepted"], false);
    }

    #[tokio::test]
    async fn served_zone_live_waits_for_busy_item_reads_before_reporting_refill_complete() {
        let outcome = served_live_delete_result(false, false).await;
        assert_eq!(outcome["outcome"]["status"], "complete");
        assert_eq!(outcome["deleted"], true);
        assert_eq!(outcome["readback_verified"], true);
        assert_eq!(outcome["refill_request_accepted"], true);
        assert_eq!(outcome["refill_completed"], true);
    }

    #[tokio::test]
    async fn served_zone_live_failed_readback_after_refill_rejection_reports_uncertain() {
        let outcome = served_live_delete_result(true, true).await;
        assert_eq!(outcome["outcome"]["status"], "uncertain");
        assert!(outcome["deleted"].is_null());
        assert_eq!(outcome["readback_verified"], false);
        assert_eq!(outcome["refill_request_accepted"], false);
    }
}

#[cfg(test)]
mod progress_delivery_tests {
    use super::*;
    use crate::tools::ServerConfig;

    /// A handler with one immediate sink registered, as stdio does at startup.
    async fn handler_with_sink() -> (McpHandler, mpsc::Receiver<String>) {
        let handler = McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        })
        .await
        .expect("handler builds");
        let (tx, rx) = mpsc::channel(8);
        handler.register_immediate_sink(tx);
        (handler, rx)
    }

    fn params(meta: Option<Value>) -> CallToolParams {
        CallToolParams {
            name: "route_specctra_dsn".to_string(),
            arguments: None,
            meta,
        }
    }

    /// A `tools/call` as `handle_message` runs it, with a tool that reports.
    async fn report_during_call(handler: &McpHandler, params: &CallToolParams) {
        handler
            .in_progress_scope(params, async {
                crate::progress::report(1.0, None, "x");
            })
            .await;
    }

    #[tokio::test]
    async fn a_string_or_number_token_gets_notifications_progress_on_the_sink() {
        for token in [json!("t"), json!(7)] {
            let (handler, mut rx) = handler_with_sink().await;
            report_during_call(&handler, &params(Some(json!({ "progressToken": token })))).await;
            let line = rx.try_recv().expect("a notification reached the sink");
            let message: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(message["method"], "notifications/progress", "{line}");
            assert_eq!(message["params"]["progressToken"], token, "{line}");
            assert_eq!(message["params"]["progress"], 1.0, "{line}");
            assert_eq!(message["params"]["message"], "x", "{line}");
            assert!(rx.try_recv().is_err(), "one report, one notification");
        }
    }

    #[tokio::test]
    async fn a_call_with_its_own_progress_channel_reports_only_there() {
        let (handler, mut shared) = handler_with_sink().await;
        let (sse_tx, mut sse_rx) = mpsc::channel(8);
        handler.register_sse_sender(sse_tx).await;
        let (own_tx, mut own) = mpsc::channel(8);
        let params = params(Some(json!({ "progressToken": "t" })));
        with_request_progress(own_tx, report_during_call(&handler, &params)).await;
        let line = own
            .try_recv()
            .expect("the call's own channel got the report");
        let message: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(message["params"]["progressToken"], "t", "{line}");
        assert!(shared.try_recv().is_err(), "nothing on the immediate sinks");
        assert!(sse_rx.try_recv().is_err(), "nothing on the GET streams");
    }

    #[tokio::test]
    async fn progress_never_goes_to_the_get_streams() {
        let (handler, _shared) = handler_with_sink().await;
        let (sse_tx, mut sse_rx) = mpsc::channel(8);
        handler.register_sse_sender(sse_tx).await;
        report_during_call(&handler, &params(Some(json!({ "progressToken": "t" })))).await;
        assert!(sse_rx.try_recv().is_err());
    }

    #[test]
    fn only_a_tools_call_request_with_a_valid_token_asks_for_a_stream() {
        let call = |id: Option<Value>, method: &str, meta: Value| {
            let mut msg = json!({ "jsonrpc": "2.0", "method": method,
                "params": { "name": "x", "_meta": meta } });
            if let Some(id) = id {
                msg["id"] = id;
            }
            msg
        };
        let token = json!({ "progressToken": "t" });
        assert_eq!(
            tools_call_progress_token(&call(Some(json!(1)), "tools/call", token.clone())),
            Some(&json!("t"))
        );
        assert_eq!(
            tools_call_progress_token(&call(
                Some(json!(1)),
                "tools/call",
                json!({ "progressToken": 3 })
            )),
            Some(&json!(3))
        );
        for msg in [
            call(None, "tools/call", token.clone()),
            call(Some(json!(1)), "tools/list", token.clone()),
            call(Some(json!(1)), "tools/call", json!({})),
            call(
                Some(json!(1)),
                "tools/call",
                json!({ "progressToken": true }),
            ),
            call(
                Some(json!(1)),
                "tools/call",
                json!({ "progressToken": null }),
            ),
        ] {
            assert_eq!(tools_call_progress_token(&msg), None, "{msg}");
        }
    }

    #[tokio::test]
    async fn no_token_or_one_of_another_type_sends_nothing() {
        for meta in [
            None,
            Some(json!({})),
            Some(json!({ "progressToken": null })),
            Some(json!({ "progressToken": true })),
            Some(json!({ "progressToken": { "id": "t" } })),
            Some(json!({ "progressToken": ["t"] })),
        ] {
            let (handler, mut rx) = handler_with_sink().await;
            report_during_call(&handler, &params(meta.clone())).await;
            assert!(rx.try_recv().is_err(), "{meta:?}");
        }
    }
}

#[cfg(test)]
mod call_tool_tests {
    use super::*;
    use crate::tools::ServerConfig;

    async fn lazy_handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        })
        .await
        .expect("handler builds")
    }

    fn text(result: &CallToolResult) -> &str {
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
            other => panic!("expected text content, got {other:?}"),
        }
    }

    async fn listed(handler: &McpHandler) -> usize {
        handler.ctx.router.active_tools().await.len()
    }

    async fn find_tools_request(handler: &McpHandler, method: &str, params: Value) -> Value {
        handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": method, "params": params
            }))
            .await
            .unwrap()
            .result
            .unwrap()
    }

    async fn find_tools_listed_names(handler: &McpHandler) -> Vec<String> {
        let result = find_tools_request(handler, "tools/list", json!({})).await;
        let mut names: Vec<_> = result["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort_unstable();
        names
    }

    async fn find_tools_call(handler: &McpHandler, arguments: Value) -> (bool, Value) {
        let result = find_tools_request(
            handler,
            "tools/call",
            json!({ "name": "find_tools", "arguments": arguments }),
        )
        .await;
        let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        (result["isError"] == true, body)
    }

    #[tokio::test]
    async fn find_tools_discovers_unloaded_tools_without_changing_the_listing() {
        let handler = lazy_handler().await;
        let before = find_tools_listed_names(&handler).await;
        assert!(before.iter().any(|name| name == "find_tools"));
        assert!(!before
            .iter()
            .any(|name| name == "update_pcb_from_schematic"));

        let (is_error, exact) =
            find_tools_call(&handler, json!({"query": "  UPDATE_PCB_FROM_SCHEMATIC  "})).await;
        assert!(!is_error, "{exact}");
        let defs = crate::router::registry::tools_for("sch_export").unwrap();
        let def = defs
            .iter()
            .find(|def| def.name == "update_pcb_from_schematic")
            .unwrap();
        assert_eq!(
            exact["matches"][0],
            json!({
                "tool": "update_pcb_from_schematic",
                "toolset": "sch_export",
                "description": def.description,
                "loaded": false
            })
        );

        let (is_error, capability) = find_tools_call(
            &handler,
            json!({"query": "sync a schematic's netlist onto PCB footprints without opening KiCad's GUI"}),
        )
        .await;
        assert!(!is_error, "{capability}");
        assert!(
            capability["matches"]
                .as_array()
                .unwrap()
                .iter()
                .take(5)
                .any(|entry| entry["tool"] == def.name),
            "{capability}"
        );

        assert_eq!(find_tools_listed_names(&handler).await, before);
        let (is_error, starter) = find_tools_call(&handler, json!({"query": "open_project"})).await;
        assert!(!is_error, "{starter}");
        assert_eq!(starter["matches"][0]["toolset"], "project");
        assert_eq!(starter["matches"][0]["loaded"], true);
    }

    #[tokio::test]
    async fn find_tools_ties_follow_toolset_order_then_tool_name() {
        let handler = lazy_handler().await;
        let (is_error, body) = find_tools_call(&handler, json!({"query": "project"})).await;
        assert!(!is_error, "{body}");
        let names: Vec<_> = body["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["tool"].as_str().unwrap())
            .filter(|name| {
                [
                    "create_project",
                    "get_project_info",
                    "load_project_config",
                    "open_project",
                ]
                .contains(name)
            })
            .collect();
        assert_eq!(
            names,
            [
                "create_project",
                "get_project_info",
                "open_project",
                "load_project_config"
            ]
        );
    }

    #[tokio::test]
    async fn find_tools_validates_queries_and_limits() {
        let handler = lazy_handler().await;
        for (args, field) in [
            (json!({}), "query"),
            (json!({"query": false}), "query"),
            (json!({"query": ""}), "query"),
            (json!({"query": "  \t\n"}), "query"),
            (json!({"query": "pcb", "limit": 0}), "limit"),
            (json!({"query": "pcb", "limit": 51}), "limit"),
            (json!({"query": "pcb", "limit": 1.5}), "limit"),
        ] {
            let (is_error, body) = find_tools_call(&handler, args).await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
        }

        let (is_error, body) = find_tools_call(&handler, json!({"query": "π".repeat(201)})).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "query", "{body}");
        assert!(
            body["error"]["reason"].as_str().unwrap().contains("200"),
            "{body}"
        );

        let (is_error, body) = find_tools_call(&handler, json!({"query": "π".repeat(200)})).await;
        assert!(!is_error, "{body}");
        assert_eq!(body, json!({"matches": [], "truncated": false}));

        let (is_error, default) = find_tools_call(&handler, json!({"query": "board"})).await;
        assert!(!is_error, "{default}");
        assert_eq!(default["matches"].as_array().unwrap().len(), 20);
        assert_eq!(default["truncated"], true);

        let (is_error, maximum) =
            find_tools_call(&handler, json!({"query": "board", "limit": 50})).await;
        assert!(!is_error, "{maximum}");
        assert_eq!(maximum["matches"].as_array().unwrap().len(), 50);
        assert_eq!(maximum["truncated"], true);
        assert_eq!(
            &maximum["matches"].as_array().unwrap()[..20],
            default["matches"].as_array().unwrap()
        );

        let (is_error, limited) =
            find_tools_call(&handler, json!({"query": "board", "limit": 1.0})).await;
        assert!(!is_error, "{limited}");
        assert_eq!(
            limited,
            json!({"matches": [default["matches"][0]], "truncated": true})
        );
    }

    #[tokio::test]
    async fn find_tools_enforces_bounds_in_the_direct_meta_handler() {
        let handler = lazy_handler().await;
        for (args, field) in [
            (json!({"query": "π".repeat(201)}), "query"),
            (json!({"query": "board", "limit": 0}), "limit"),
            (json!({"query": "board", "limit": 51}), "limit"),
        ] {
            let result = meta_tools::handle_meta_tool("find_tools", &args, &handler.ctx)
                .await
                .unwrap();
            let body: Value = serde_json::from_str(text(&result)).unwrap();
            assert!(result.is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
        }
    }

    #[tokio::test]
    async fn find_tools_is_read_only_through_call_tool() {
        let handler = lazy_handler().await;
        let args = json!({"query": "get_template", "limit": 1});
        let direct = find_tools_request(
            &handler,
            "tools/call",
            json!({"name": "find_tools", "arguments": args}),
        )
        .await;
        let via = find_tools_request(
            &handler,
            "tools/call",
            json!({"name": "call_tool", "arguments": {"name": "find_tools", "arguments": args}}),
        )
        .await;
        assert_ne!(direct["isError"], true, "{direct}");
        assert_eq!(direct["content"], via["content"], "{via}");
    }

    /// A tool of an unloaded toolset runs through call_tool, gives what a
    /// direct call would, and leaves the tool list as it was.
    #[tokio::test]
    async fn runs_a_tool_whose_toolset_is_not_loaded() {
        let handler = lazy_handler().await;
        assert!(!handler
            .ctx
            .router
            .active_names()
            .await
            .iter()
            .any(|name| name == "templates"));
        let before = listed(&handler).await;

        let (via, status, kind) = handler
            .dispatch_tool(
                "call_tool",
                &json!({ "name": "get_template", "arguments": { "template_id": "usb_c_5v_sink" } }),
            )
            .await;
        assert_eq!(listed(&handler).await, before, "tools/list must not change");
        assert!(!handler
            .ctx
            .router
            .active_names()
            .await
            .iter()
            .any(|name| name == "templates"));

        handler.ctx.router.load("templates").await;
        let (direct, direct_status, direct_kind) = handler
            .dispatch_tool("get_template", &json!({ "template_id": "usb_c_5v_sink" }))
            .await;
        assert_eq!(text(&via), text(&direct));
        assert_eq!(via.is_error, direct.is_error);
        assert_eq!(status, direct_status);
        assert_eq!(kind, direct_kind);
    }

    /// The target's own argument checks still run.
    #[tokio::test]
    async fn the_target_still_refuses_a_missing_argument() {
        let handler = lazy_handler().await;
        let (result, status, kind) = handler
            .dispatch_tool("call_tool", &json!({ "name": "get_template" }))
            .await;
        assert!(result.is_error);
        assert_eq!(status, CallStatus::Error);
        assert_eq!(kind.as_deref(), Some("invalid_argument"));
        assert!(text(&result).contains("template_id"), "{}", text(&result));
    }

    #[tokio::test]
    async fn runs_a_meta_tool() {
        let handler = lazy_handler().await;
        let (result, _, _) = handler
            .dispatch_tool("call_tool", &json!({ "name": "get_active_toolsets" }))
            .await;
        assert!(!result.is_error, "{}", text(&result));
    }

    #[tokio::test]
    async fn refuses_an_unknown_tool_itself_and_non_object_arguments() {
        let handler = lazy_handler().await;
        let (_, status, kind) = handler
            .dispatch_tool("call_tool", &json!({ "name": "no_such_tool" }))
            .await;
        assert_eq!(status, CallStatus::NotFound);
        assert_eq!(kind.as_deref(), Some("unknown_tool"));

        let (_, _, kind) = handler
            .dispatch_tool("call_tool", &json!({ "name": "call_tool" }))
            .await;
        assert_eq!(kind.as_deref(), Some("tool_not_permitted"));

        let (_, _, kind) = handler
            .dispatch_tool(
                "call_tool",
                &json!({ "name": "get_template", "arguments": "template_id=x" }),
            )
            .await;
        assert_eq!(kind.as_deref(), Some("invalid_argument"));
    }

    /// The call log names the tool that ran, not call_tool.
    #[tokio::test]
    async fn the_call_log_records_the_target() {
        let handler = lazy_handler().await;
        let params: CallToolParams = serde_json::from_value(json!({
            "name": "call_tool",
            "arguments": { "name": "list_template_categories" }
        }))
        .unwrap();
        handler.execute_tool(&params).await;
        let recent = handler.observer.recent(1).await;
        assert_eq!(recent[0].tool, "list_template_categories");
        assert_eq!(recent[0].toolset.as_deref(), Some("templates"));
    }
}

#[cfg(test)]
mod jsonrpc_notification_tests {
    use super::*;

    async fn handler() -> McpHandler {
        McpHandler::new(crate::tools::ServerConfig::default())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn notifications_without_id_never_receive_a_response() {
        let handler = handler().await;

        for msg in [
            json!({"jsonrpc": "2.0", "method": "notifications/roots/list_changed"}),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 1, "reason": "timeout"}
            }),
            json!({"jsonrpc": "2.0", "method": "ping"}),
            json!({"jsonrpc": "2.0", "method": "resources/read", "params": {}}),
        ] {
            let response = handler.handle_message(msg.clone()).await;
            assert!(
                response.is_none(),
                "notification {msg} unexpectedly got a response: {response:?}"
            );
        }
    }

    #[tokio::test]
    async fn unknown_request_returns_method_not_found_code() {
        let handler = handler().await;

        let resp = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "unknown/method"
            }))
            .await
            .expect("request with id must receive an error response");
        assert_eq!(resp.id, json!(7));
        assert!(resp.result.is_none());
        let err = resp.error.expect("error payload");
        // JSON-RPC 2.0 §5.1 Method not found (external spec oracle, not the crate constant).
        assert_eq!(err.code, -32601);
        assert!(err.message.contains("unknown/method"), "{}", err.message);

        // Explicit `"id": null` has an `id` member (not a notification) and
        // still gets the method-not-found error response.
        let null_id_resp = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": null,
                "method": "unknown/method"
            }))
            .await
            .expect("request with explicit null id must receive an error response");
        assert_eq!(null_id_resp.id, Value::Null);
        assert_eq!(null_id_resp.error.expect("error payload").code, -32601);

        // Sending `notifications/initialized` with an `id` is a request, not a
        // notification, so it gets `-32601` instead of being silently dropped.
        let init_req_resp = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "notifications/initialized"
            }))
            .await
            .expect("request with id for notifications/initialized must receive a response");
        assert_eq!(init_req_resp.id, json!(1));
        assert_eq!(init_req_resp.error.expect("error payload").code, -32601);
    }

    #[tokio::test]
    async fn malformed_notification_without_id_receives_no_response() {
        let handler = handler().await;

        // Id-less messages with an invalid request envelope
        // must still receive no response (JSON-RPC 2.0 §4.1).
        for msg in [
            json!({"jsonrpc": "2.0", "method": 5}),
            json!({"jsonrpc": "1.0", "method": "ping"}),
            json!({"method": "ping"}),
        ] {
            let response = handler.handle_message(msg.clone()).await;
            assert!(
                response.is_none(),
                "malformed notification {msg} unexpectedly got a response: {response:?}"
            );
        }

        // Malformed requests with a valid JSON-RPC `id` (String, Number, Null)
        // receive -32600 echoing that `id` (JSON-RPC 2.0 §4/§5).
        for valid_id in [json!(7), json!("req-7"), Value::Null] {
            let resp = handler
                .handle_message(json!({"jsonrpc": "2.0", "id": valid_id, "method": 5}))
                .await
                .expect("malformed request with id must receive INVALID_REQUEST");
            assert_eq!(resp.id, valid_id);
            assert!(resp.result.is_none());
            assert_eq!(resp.error.expect("error payload").code, -32600);
        }

        // Non-spec `id` types (object, array, bool) fall back to `id: null`.
        for invalid_id in [json!({"a": 1}), json!([2]), json!(true)] {
            let resp = handler
                .handle_message(json!({"jsonrpc": "2.0", "id": invalid_id, "method": "ping"}))
                .await
                .expect("malformed request with non-spec id must receive INVALID_REQUEST");
            assert_eq!(
                resp.id,
                Value::Null,
                "invalid id {invalid_id} must be normalized to null"
            );
            assert!(resp.result.is_none());
            assert_eq!(resp.error.expect("error payload").code, -32600);
        }

        for version in [json!("1.0"), json!(2.0)] {
            let resp = handler
                .handle_message(json!({"jsonrpc": version, "id": 7, "method": "ping"}))
                .await
                .expect("requests must declare JSON-RPC 2.0");
            assert_eq!(resp.id, json!(7));
            assert!(resp.result.is_none());
            assert_eq!(resp.error.expect("error payload").code, -32600);
        }
    }

    #[tokio::test]
    async fn notification_tools_call_is_ignored_without_side_effects() {
        let handler = handler().await;
        assert!(
            !handler.ctx.router.is_active("manufacturing").await,
            "manufacturing should start unloaded so load_toolset produces an observable side effect"
        );

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "method": "tools/call",
                "params": {
                    "name": "load_toolset",
                    "arguments": { "name": "manufacturing" }
                }
            }))
            .await;
        assert!(
            response.is_none(),
            "id-less tools/call must not receive a response: {response:?}"
        );
        assert!(
            !handler.ctx.router.is_active("manufacturing").await,
            "id-less tools/call must not execute the tool or mutate server state"
        );

        // Positive control: the exact same tools/call with an `id` executes.
        let resp = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 9,
                "method": "tools/call",
                "params": {
                    "name": "load_toolset",
                    "arguments": { "name": "manufacturing" }
                }
            }))
            .await
            .expect("tools/call with id must receive a response");
        assert_eq!(resp.id, json!(9));
        assert!(resp.error.is_none(), "{resp:?}");
        assert!(
            handler.ctx.router.is_active("manufacturing").await,
            "tools/call with id should have loaded manufacturing"
        );
    }
}
