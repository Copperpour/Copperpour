//! Generic MCP request handler kernel — receives raw JSON messages from any
//! transport and dispatches to the configured [`ToolRouter`] and [`ServerHooks`].
//!
//! Area tool crates build a handler with [`McpHandler::from_tools`] to run served tests
//! without depending on `copperpour-core`. `copperpour-core` wraps this kernel
//! with the full 27-toolset registry and core hooks (guidance, runtime info,
//! issue reporting, stdio reload).

pub mod modern;

use super::error::{ToolErrorKind, extract_error_kind};
use super::protocol::*;
use super::server::McpServerState;
use crate::hooks::{GuidanceProbe, NoopServerHooks, ResourceRequestError, ServerHooks};
use crate::observability::{CallObserver, CallRecord, CallStatus, new_call_id, unix_ms};
use crate::outcome::OutcomeStatus;
use crate::router::startup::StartupCatalogue;
use crate::router::{DynamicCatalogue, ReloadControl, ReloadPlan, ToolRouter, call_tool_policy};
#[cfg(any(test, all(feature = "test-support", unix)))]
use crate::tools::ContextInternals;
use crate::tools::{ServerConfig, ToolContext, ToolDef};
use axum::response::sse::Event;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tokio::sync::{RwLock, mpsc};
use tracing::{debug, info, warn};

// Keep existing target-specific RUST_LOG and log_level directives working.
const LOG_TARGET: &str = "copperpour_core::mcp::handler";

/// Clone-able handle to the MCP request handler kernel.
/// Multiple transports (STDIO + HTTP) share the same handler.
#[derive(Clone)]
pub struct McpHandler {
    ctx: Arc<ToolContext>,
    hooks: Arc<dyn ServerHooks>,
    reload: ReloadControl,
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
    /// What `2026-07-28` requests list and call directly.
    startup: Arc<StartupCatalogue>,
    /// One-shot guidance drift notice latched on the first non-`get_guidance`
    /// tool call of this session (#722). Kept on non-`get_guidance` tool
    /// results throughout that one drifted session so multi-step turns still
    /// see it right before replying to the user, while `.guidance-checked-*`
    /// silences later sessions.
    session_guidance_notice: Arc<std::sync::OnceLock<Option<String>>>,
}

/// Which protocol a request came in on: the `initialize` session of
/// `2025-06-18` with its loadable toolsets, or a self-contained `2026-07-28`
/// request with the fixed startup tool list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    Legacy,
    Modern,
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
/// (e.g. `local-agent-mode-copperpour`), read from
/// `~/.config/Claude/logs/mcp-server-<key>.log` on Linux. Through it, tools
/// added by `load_toolset` were never called although the load succeeded,
/// which points to the same cached first listing as `claude-ai`; that cause is
/// inferred, not observed inside the app.
const CLIENTS_THAT_CACHE_TOOL_LIST: &[&str] = &["claude-ai", "local-agent-mode-"];

/// The meta-tool that runs another tool by name (see `dispatch_call_tool`).
const CALL_TOOL: &str = "call_tool";

/// Shared envelope for the dispatch gateway. The target validates its own arguments.
pub fn call_tool_input_schema() -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "name": {
                "type": "string",
                "description": "Tool name, e.g. 'get_component_nets'"
            },
            "arguments": {
                "type": "object",
                "additionalProperties": true,
                "description": "The tool's arguments (default: {})"
            }
        },
        "required": ["name"]
    });
    crate::tools::close_input_schema(&mut schema);
    schema
}

/// Override the default capture policy for one served result.
#[derive(Clone, Copy, Default)]
pub enum ToolFailureCapture {
    #[default]
    Default,
    /// Use the final diagnostic to fingerprint a kindless failure.
    ReportDiagnostic,
    ReportUncertain,
    /// Fingerprint the failure by this text instead of a served message whose
    /// details vary between repeats of the same failure.
    ReportAs(&'static str),
}

impl ToolFailureCapture {
    pub fn apply_to_current_call(self) {
        let _ = TOOL_FAILURE_CAPTURE.try_with(|capture| capture.set(self));
    }

    pub fn allows(self, kind: &str) -> bool {
        match self {
            Self::Default | Self::ReportDiagnostic | Self::ReportAs(_) => {
                matches!(kind, "handler_error" | "mutation_outcome_uncertain")
            }
            Self::ReportUncertain => kind == "ipc_outcome_unknown",
        }
    }
}

tokio::task_local! {
    static TOOL_FAILURE_CAPTURE: std::cell::Cell<ToolFailureCapture>;
    static SETTINGS_RESET: std::cell::RefCell<copperpour_ipc::client::ResetSettings>;
}

/// Name what KiCad reset in the served reply's `not_carried`. Called on the
/// serving task, not its blocking worker.
pub(crate) fn note_settings_reset(reset: copperpour_ipc::client::ResetSettings) {
    let _ = SETTINGS_RESET.try_with(|noted| noted.borrow_mut().merge(reset));
}

fn attach_not_carried(result: &mut CallToolResult, notes: Vec<String>) {
    if notes.is_empty() {
        return;
    }
    for content in &mut result.content {
        if let ToolContent::Text { text } = content
            && let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(text)
            && let Value::Array(listed) = map.entry("not_carried").or_insert(json!([]))
        {
            listed.extend(notes.into_iter().map(Value::String));
            *text = Value::Object(map).to_string();
            return;
        }
    }
    result.content.push(ToolContent::Text {
        text: format!("not_carried: {}", notes.join("; ")),
    });
}

#[doc(hidden)]
pub fn attach_guidance_notice(result: &mut CallToolResult, notice: String) {
    for content in &mut result.content {
        if let ToolContent::Text { text } = content
            && let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(text)
        {
            map.entry("guidance_notice")
                .or_insert_with(|| Value::String(notice));
            *text = Value::Object(map).to_string();
            return;
        }
    }
    result.content.push(ToolContent::Text { text: notice });
}

fn attach_pending_reports_notice(result: &mut CallToolResult, notice: Value) {
    for content in &mut result.content {
        if let ToolContent::Text { text } = content
            && let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(text)
        {
            map.entry("pending_reports").or_insert(notice);
            *text = Value::Object(map).to_string();
            return;
        }
    }
    result.content.push(ToolContent::Text {
        text: format!("pending_reports: {notice}"),
    });
}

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
                if matches!(capture, ToolFailureCapture::ReportDiagnostic)
                    && let Some(message) = map
                        .get("diagnostics")
                        .and_then(Value::as_array)
                        .and_then(|diagnostics| diagnostics.last())
                        .and_then(|diagnostic| diagnostic["message"].as_str())
                {
                    return message.to_string();
                }
                // Never dump an arbitrary JSON tool result into a report.
                return "tool returned an error".to_string();
            }
            return text.clone();
        }
    }
    String::new()
}

/// The JSON-RPC error for a request that failed outside a tool.
fn rpc_error(error: &anyhow::Error) -> JsonRpcError {
    let resource = error.downcast_ref::<ResourceRequestError>();
    let code = match resource {
        Some(resource) => resource.code,
        None if error.is::<MethodNotFoundError>() => METHOD_NOT_FOUND,
        None => INTERNAL_ERROR,
    };
    JsonRpcError {
        code,
        message: error.to_string(),
        data: resource.and_then(|resource| resource.data.clone()),
    }
}

/// An `invalid_argument` refusal for `field`.
fn invalid_argument(field: &str, reason: &str) -> (CallToolResult, CallStatus, Option<String>) {
    (
        crate::tools::invalid_arg(field, reason),
        CallStatus::Error,
        Some("invalid_argument".to_string()),
    )
}

const LEGACY_ONLY_REASON: &str = "It changes or reports the toolsets of a 2025-06-18 session. \
     Over MCP 2026-07-28 the tool list is fixed when the server starts: use find_tools and \
     call_tool to reach other tools.";

const OPERATOR_CAN_ENABLE: &str = "Only the server's operator can make it available, in the \
     server configuration: add it to startup_tools, or turn call_tool_allow_writes on, and \
     restart the server.";

/// The refusal for a target `call_tool` may not run. `listed` says whether a
/// `2026-07-28` client has the target in its tool list, and is `None` for a
/// legacy client, which can load it.
fn tool_not_permitted(
    target: &str,
    refusal: call_tool_policy::Refusal,
    listed: Option<bool>,
) -> (CallToolResult, CallStatus, Option<String>) {
    let message = match refusal {
        call_tool_policy::Refusal::LegacyOnly => {
            format!("call_tool did not run '{target}'. {LEGACY_ONLY_REASON}")
        }
        call_tool_policy::Refusal::WritesNotEnabled if let Some(listed) = listed => format!(
            "call_tool did not run '{target}': it is not on the list of read-only tools, \
             and this server's call_tool_allow_writes is off. {}",
            if listed {
                "It is in your tool list: call it directly under its own name."
            } else {
                OPERATOR_CAN_ENABLE
            }
        ),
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

pub fn client_caches_tool_list(client_name: &str) -> bool {
    let name = client_name.trim().to_ascii_lowercase();
    CLIENTS_THAT_CACHE_TOOL_LIST
        .iter()
        .any(|known| name.starts_with(known))
}

impl McpHandler {
    /// Build a standalone handler over explicit `(toolset_name, tools)` groups
    /// with in-memory observability and [`NoopServerHooks`]. Intended for area
    /// tool crates' served tests. Supply the actual tool definitions: the
    /// gateway applies the same name-based read-only policy as core.
    pub async fn from_tools(
        config: ServerConfig,
        toolsets: Vec<(&'static str, Vec<ToolDef>)>,
    ) -> anyhow::Result<Self> {
        let catalogue = Arc::new(DynamicCatalogue::from_named_tools(toolsets)?);
        let router = Arc::new(ToolRouter::from_catalogue(catalogue));
        Self::with_hooks(ToolContext::new(config, router), Arc::new(NoopServerHooks)).await
    }

    /// Serve an already configured context using its own router and observer.
    pub async fn with_hooks(ctx: ToolContext, hooks: Arc<dyn ServerHooks>) -> anyhow::Result<Self> {
        // Load only the starter kit at startup so baseline `tools/list` stays small
        // (~5K tokens, not ~127K). The LLM expands on demand via `load_toolset`.
        //
        // `eager_toolsets` opts out of that for clients that cache the initial
        // tool list and ignore `notifications/tools/list_changed` — for those,
        // a tool missing from the first listing is permanently uncallable
        // (#134, #169). Costs ~127K tokens per listing, hence off by default.
        if ctx.config.eager_toolsets {
            ctx.router.load_all().await;
        } else {
            ctx.router.load_starter_kit().await;
        }

        let meta_descriptions = hooks.meta_tool_descriptions(cfg!(unix));
        let meta_tool_inputs = meta_descriptions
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

        let startup = ctx.router.startup_catalogue(None)?;

        Ok(McpHandler {
            startup: Arc::new(startup),
            observer: ctx.observer.clone(),
            ctx: Arc::new(ctx),
            hooks,
            reload: ReloadControl::default(),
            sse_senders: Arc::new(RwLock::new(Vec::new())),
            notif_sinks: Arc::new(RwLock::new(Vec::new())),
            immediate_sinks: Arc::new(std::sync::RwLock::new(Vec::new())),
            meta_tool_inputs: Arc::new(meta_tool_inputs),
            call_tool_allow_writes: Arc::new(AtomicBool::new(false)),
            session_guidance_notice: Arc::new(std::sync::OnceLock::new()),
        })
    }

    /// Borrow the handler's [`ToolContext`].
    pub fn context(&self) -> &Arc<ToolContext> {
        &self.ctx
    }

    /// Accessor for the `CallObserver`.
    pub fn observer(&self) -> &CallObserver {
        &self.observer
    }

    /// Enable the Unix-only in-place reload tool for the standalone executable
    /// when its sole transport is stdio.
    pub fn enable_stdio_reload(&self) {
        #[cfg(unix)]
        self.reload.enable();
    }

    /// Let `initialize` and `get_installation_info` report installed guidance
    /// drift. A second call is ignored.
    pub fn set_guidance_probe(&self, probe: Arc<dyn GuidanceProbe>) {
        let _ = self.ctx.guidance.set(probe);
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

    /// Limit the tools `2026-07-28` requests list and call directly to the
    /// starter kit plus these tools or whole toolsets. Takes `&mut self` because the list
    /// must be settled before the handler is shared with a transport.
    pub fn set_startup_tools(&mut self, names: &[String]) -> anyhow::Result<()> {
        self.startup = Arc::new(self.ctx.router.startup_catalogue(Some(names))?);
        Ok(())
    }

    pub fn take_reload_request(&self) -> Option<ReloadPlan> {
        self.reload.take()
    }

    pub async fn register_sse_sender(&self, tx: mpsc::Sender<Event>) {
        self.sse_senders.write().await.push(tx);
    }

    pub async fn register_notification_sink(&self, tx: mpsc::Sender<String>) {
        self.notif_sinks.write().await.push(tx);
    }

    pub fn register_immediate_sink(&self, tx: mpsc::Sender<String>) {
        if let Ok(mut sinks) = self.immediate_sinks.write() {
            sinks.push(tx);
        }
    }

    #[doc(hidden)]
    pub async fn in_progress_scope<Call: std::future::Future>(
        &self,
        params: &CallToolParams,
        call: Call,
    ) -> Call::Output {
        let reporter = self.progress_reporter(params);
        if reporter.is_some() {
            info!(target: LOG_TARGET, tool = %params.name, "tool_call_progress_token");
        }
        crate::progress::scope(reporter, call).await
    }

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
        let method = msg.remove("method")?;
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
                    debug!(target: LOG_TARGET, reason, "Ignoring invalid notification");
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

        debug!(target: LOG_TARGET, "Handling method: {}", req.method);

        if modern::is_modern(&req.method, req.params.as_ref()) {
            return Some(self.handle_modern(id, &req.method, req.params).await);
        }

        let result = self.dispatch(&req).await;

        match result {
            Ok(val) => Some(JsonRpcResponse::success(id, val)),
            Err(e) => Some(JsonRpcResponse::error(id, rpc_error(&e))),
        }
    }

    fn handle_notification(&self, req: &JsonRpcRequest) {
        match req.method.as_str() {
            "notifications/initialized" => {
                debug!(target: LOG_TARGET, "Handling notification: {}", req.method);
            }
            method => {
                warn!(target: LOG_TARGET, "Ignoring unhandled notification: {}", method);
            }
        }
    }

    async fn adapt_to_client(&self, params: Option<&Value>) {
        let name = params
            .and_then(|p| p.get("clientInfo"))
            .and_then(|c| c.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("");
        tracing::info!(
            target: LOG_TARGET,
            "MCP client: {}",
            if name.is_empty() { "(unnamed)" } else { name }
        );
        if client_caches_tool_list(name) {
            tracing::info!(
                target: LOG_TARGET,
                "client caches its tool list; loading every toolset before the first tools/list"
            );
            self.ctx.router.load_all().await;
        }
    }

    /// What a connecting client is told once: a pending guidance notice. Also
    /// lets the issue reporter send what earlier runs left behind.
    fn connection_notice(&self) -> Option<String> {
        if let Some(hook) = self.ctx.issue_reporting_hook() {
            hook.on_initialize();
        }
        self.ctx
            .guidance
            .get()
            .and_then(|probe| probe.peek_notice())
            .filter(|notice| !notice.is_empty())
    }

    #[doc(hidden)]
    pub async fn dispatch(&self, req: &JsonRpcRequest) -> anyhow::Result<Value> {
        match req.method.as_str() {
            "initialize" => {
                self.adapt_to_client(req.params.as_ref()).await;
                let notice = self.connection_notice();
                let instructions = self.hooks.session_instructions(notice.as_deref());
                let result = McpServerState::build_initialize_result(instructions);
                Ok(serde_json::to_value(result)?)
            }
            "ping" => Ok(json!({})),

            "tools/list" => {
                let mut tools = self.hooks.meta_tool_descriptions(self.reload.is_enabled());
                for def in self.ctx.router.active_tools().await {
                    tools.push(def.to_mcp_description());
                }
                let result = ListToolsResult {
                    tools,
                    next_cursor: None,
                };
                Ok(serde_json::to_value(result)?)
            }

            "tools/call" => {
                let params: CallToolParams =
                    serde_json::from_value(req.params.clone().unwrap_or(Value::Null))?;

                let call_result = self
                    .in_progress_scope(&params, self.execute_tool(&params))
                    .await;
                Ok(serde_json::to_value(call_result)?)
            }

            "resources/list" => Ok(self.hooks.list_resources(req.params.as_ref())?),
            "resources/read" => Ok(self.hooks.read_resource(req.params.as_ref())?),
            "resources/templates/list" => {
                self.hooks
                    .validate_resource_list_params(req.params.as_ref())?;
                Ok(json!({"resourceTemplates": []}))
            }

            "prompts/list" => Ok(json!({ "prompts": [] })),

            method => {
                warn!(target: LOG_TARGET, "Unknown method: {}", method);
                Err(anyhow::Error::new(MethodNotFoundError(method.to_string())))
            }
        }
    }

    pub async fn execute_tool(&self, params: &CallToolParams) -> CallToolResult {
        self.execute_tool_in(Era::Legacy, params).await
    }

    async fn execute_tool_in(&self, era: Era, params: &CallToolParams) -> CallToolResult {
        let args = params.arguments.clone().unwrap_or(json!({}));
        let call_id = new_call_id();
        let started = Instant::now();
        let ts = unix_ms();

        let recorded_name = match args["name"].as_str() {
            Some(target) if params.name == CALL_TOOL => target.to_string(),
            _ => params.name.clone(),
        };
        let toolset = self
            .ctx
            .router
            .find_toolset_for_tool(&recorded_name)
            .map(str::to_string);

        let args_bytes = serde_json::to_string(&args).map(|s| s.len()).unwrap_or(0);

        info!(
            target: LOG_TARGET,
            call_id = %call_id,
            tool = %params.name,
            toolset = toolset.as_deref().unwrap_or("-"),
            "tool_call_start"
        );

        let dispatch = self.dispatch_tool_in(era, &params.name, &args);
        let dispatch = SETTINGS_RESET.scope(Default::default(), async {
            let mut outcome = dispatch.await;
            attach_not_carried(
                &mut outcome.0,
                SETTINGS_RESET.with(std::cell::RefCell::take).notes(),
            );
            outcome
        });
        let ((mut result, status, error_kind), capture) = TOOL_FAILURE_CAPTURE
            .scope(std::cell::Cell::default(), async {
                let result = dispatch.await;
                (result, TOOL_FAILURE_CAPTURE.with(std::cell::Cell::get))
            })
            .await;

        if !matches!(
            recorded_name.as_str(),
            "report_issue" | "discard_pending_reports"
        ) && let Some(hook) = self.ctx.issue_reporting_hook()
        {
            let mut pending_notice = None;
            if let Some(kind) = error_kind.as_deref().filter(|kind| capture.allows(kind)) {
                let recent_calls = self.observer.recent(20).await;
                let message = extract_result_message(&result, capture);
                pending_notice = hook.capture_tool_error(
                    &self.ctx,
                    &recorded_name,
                    kind,
                    &message,
                    &recent_calls,
                );
            }
            if let Some(notice) = pending_notice.or_else(|| hook.take_pending_notice()) {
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
            target: LOG_TARGET,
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
    pub async fn dispatch_tool(
        &self,
        name: &str,
        args: &Value,
    ) -> (CallToolResult, CallStatus, Option<String>) {
        self.dispatch_tool_in(Era::Legacy, name, args).await
    }

    async fn dispatch_tool_in(
        &self,
        era: Era,
        name: &str,
        args: &Value,
    ) -> (CallToolResult, CallStatus, Option<String>) {
        if let Some(input) = self.meta_tool_inputs.get(name) {
            if let Err(error) = input.validator.validate(args) {
                return schema_argument_error(&input.schema, &error);
            }
            if name == CALL_TOOL {
                return self.dispatch_call_tool(era, args).await;
            }
        }
        let access = self.tool_access();
        let meta_result = match era {
            Era::Legacy => self
                .hooks
                .handle_meta_tool(name, args, &self.ctx, &self.reload),
            Era::Modern => {
                self.hooks
                    .handle_modern_meta_tool(name, args, &self.ctx, &self.reload, &access)
            }
        };
        if let Some(result) = meta_result.await {
            if name == "load_toolset" || name == "unload_toolset" {
                self.notify_tools_list_changed().await;
            }
            let status = call_status(&result);
            return (result, status, None);
        }

        if era == Era::Modern {
            return match self.startup.get(name) {
                Some(def) => self.run_tool_definition(name, def, args).await,
                None => self.tool_not_loaded(name),
            };
        }

        let router = &self.ctx.router;
        let mut tool_def = router.get_tool(name).await;
        if tool_def.is_none()
            && self.ctx.config.auto_load_toolsets
            && let Some(toolset) = router.find_toolset_for_tool(name)
        {
            router.load(toolset).await;
            self.notify_tools_list_changed().await;
            tool_def = router.get_tool(name).await;
        }

        if let Some(tool_def) = tool_def {
            return self.run_tool_definition(name, &tool_def, args).await;
        }

        self.tool_not_loaded(name)
    }

    async fn dispatch_call_tool(
        &self,
        era: Era,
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
        let access = self.tool_access();
        let (refusal, listed) = match era {
            Era::Legacy => (
                call_tool_policy::refusal(target, self.call_tool_writes_allowed()),
                None,
            ),
            Era::Modern => (
                access.call_tool_refusal(target),
                Some(self.lists_modern(target)),
            ),
        };
        if let Some(
            refusal @ (call_tool_policy::Refusal::Never | call_tool_policy::Refusal::LegacyOnly),
        ) = refusal
        {
            return tool_not_permitted(target, refusal, listed);
        }
        let is_meta_tool = self.meta_tool_inputs.contains_key(target);
        let router = &self.ctx.router;
        if !is_meta_tool && router.find_toolset_for_tool(target).is_none() {
            return self.tool_not_loaded(target);
        }
        if let Some(refusal) = refusal {
            return tool_not_permitted(target, refusal, listed);
        }
        if is_meta_tool {
            return Box::pin(self.dispatch_tool_in(era, target, &target_args)).await;
        }
        let tool_def = match router.get_tool(target).await {
            Some(def) => Some(def),
            None => router.tool_definition(target),
        };
        match tool_def {
            Some(def) => self.run_tool_definition(target, &def, &target_args).await,
            None => self.tool_not_loaded(target),
        }
    }

    async fn run_tool_definition(
        &self,
        name: &str,
        tool_def: &ToolDef,
        args: &Value,
    ) -> (CallToolResult, CallStatus, Option<String>) {
        if let Some(missing) = first_missing_required(&tool_def.input_schema, args) {
            return invalid_argument(&missing, "missing");
        }
        if let Err(error) = tool_def.input_validator.validate(args) {
            return schema_argument_error(&tool_def.input_schema, &error);
        }
        let call = (tool_def.handler)(args, self.ctx.clone());
        match crate::tools::open_schematics::scope(self.ctx.clone(), call).await {
            Ok(result) => {
                let status = call_status(&result);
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
                let field = crate::tools::MissingArgument::field_in(&e).expect("guard matched");
                invalid_argument(field, "missing or not a string")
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
                warn!(target: LOG_TARGET, tool = %name, error = %e, "tool handler returned anyhow::Error");
                let kind = ToolErrorKind::HandlerError {
                    reason: e.to_string(),
                };
                (
                    CallToolResult::error_kind(kind, format!("Tool error: {}", e)),
                    CallStatus::Error,
                    Some("handler_error".to_string()),
                )
            }
        }
    }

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

    pub fn enable_ipc_rediscovery(&self) {
        self.ctx.enable_ipc_rediscovery();
    }

    #[cfg(all(any(test, feature = "test-support"), unix))]
    pub fn set_ipc_kicad_dir_for_test(&self, dir: std::path::PathBuf) {
        self.ctx.set_ipc_kicad_dir_for_test(dir);
    }

    #[cfg(all(any(test, feature = "test-support"), unix))]
    pub fn ipc_context_for_test(&self) -> &ToolContext {
        &self.ctx
    }

    async fn notify_tools_list_changed(&self) {
        let notification = JsonRpcNotification::new(TOOLS_LIST_CHANGED, None);
        let Ok(json) = serde_json::to_string(&notification) else {
            return;
        };

        {
            let event = Event::default().data(json.clone());
            let mut senders = self.sse_senders.write().await;
            senders.retain(|tx| tx.try_send(event.clone()).is_ok());
        }

        {
            let mut sinks = self.notif_sinks.write().await;
            // Only `list_changed` is queued here, so a full queue already
            // holds one that covers this change. Drop only a closed sink.
            sinks.retain(|tx| {
                !matches!(
                    tx.try_send(json.clone()),
                    Err(mpsc::error::TrySendError::Closed(_))
                )
            });
        }
    }
}

tokio::task_local! {
    static REQUEST_PROGRESS: mpsc::Sender<String>;
}

#[doc(hidden)]
pub async fn with_request_progress<F: std::future::Future>(
    progress: mpsc::Sender<String>,
    future: F,
) -> F::Output {
    REQUEST_PROGRESS.scope(progress, future).await
}

#[doc(hidden)]
pub fn board_lock_reason(lock: &crate::tools::LockedDocument<'_>) -> &'static str {
    if lock.inspection_error.is_some() {
        "kicad_lock_unreadable"
    } else {
        "kicad_lock_present"
    }
}

#[doc(hidden)]
pub fn kicad_editor_lock(error: &anyhow::Error) -> Option<crate::tools::LockedDocument<'_>> {
    error.chain().find_map(crate::tools::kicad_editor_lock)
}

/// Keep the same editor-lock diagnostics when a tool attaches its own outcome.
pub fn editor_lock_result(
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

#[doc(hidden)]
pub fn classify_transaction_conflict(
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

pub fn first_missing_required(schema: &Value, args: &Value) -> Option<String> {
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

/// Turn a JSON Schema failure into Copperpour's stable structured argument shape.
/// Prefer a concrete nested leaf over an applicator (`oneOf`/`anyOf`) wrapper,
/// and include an unexpected property's own name rather than only its parent.
/// A branch whose `const` tag (such as `type`) the item fails is not the one
/// the caller meant, so it is reported only when every branch fails its tag.
#[doc(hidden)]
pub fn schema_validation_error(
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
        if let [Some((first, _)), ..] = typed_misses[..]
            && typed_misses.iter().all(|miss| {
                miss.is_some_and(|(miss, _)| miss.instance_path() == first.instance_path())
            })
        {
            let tags: Vec<String> = typed_misses
                .iter()
                .flatten()
                .map(|(_, tag)| tag.to_string())
                .collect();
            let reason = format!("{} is not one of {}", first.instance(), tags.join(", "));
            return (first, Some(reason));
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

pub fn call_status(result: &CallToolResult) -> CallStatus {
    match crate::outcome::status(result) {
        Some(OutcomeStatus::Complete) => CallStatus::Ok,
        Some(OutcomeStatus::Partial) => CallStatus::Partial,
        Some(OutcomeStatus::Failed) => CallStatus::Error,
        Some(OutcomeStatus::Uncertain) => CallStatus::Uncertain,
        None if result.is_error => CallStatus::Error,
        None => CallStatus::Ok,
    }
}

#[cfg(test)]
mod kernel_tests {
    use super::*;
    use crate::test_support::RecordingCaptureSink;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[derive(Default)]
    struct CounterExt(AtomicUsize);

    #[test]
    fn reset_settings_are_added_to_not_carried() {
        let attached = |mut reply: CallToolResult, notes: &[&str]| {
            attach_not_carried(&mut reply, notes.iter().map(|n| n.to_string()).collect());
            let text = |content: &ToolContent| match content {
                ToolContent::Text { text } => text.clone(),
                other => panic!("not text: {other:?}"),
            };
            reply.content.iter().map(text).collect::<Vec<_>>()
        };
        let own = CallToolResult::json(&json!({"not_carried": ["own"]}));
        assert_eq!(
            attached(own, &["new"]),
            [r#"{"not_carried":["own","new"]}"#]
        );
        assert_eq!(attached(CallToolResult::json(&json!({})), &[]), ["{}"]);
        let plain = attached(CallToolResult::error("no JSON"), &["new"]);
        assert_eq!(plain, ["no JSON", "not_carried: new"]);
    }

    fn sample_tools() -> Vec<ToolDef> {
        vec![
            crate::tool!(
                "echo_count",
                "Increment a context extension counter and return its value.",
                json!({
                    "type": "object",
                    "properties": {
                        "tag": { "type": "string", "minLength": 1 }
                    },
                    "required": ["tag"]
                }),
                |args: &Value, ctx: &ToolContext| {
                    let args = args.clone();
                    let ext = ctx.get_or_init_extension::<CounterExt>();
                    async move {
                        let tag = match crate::tools::require_str(&args, "tag") {
                            Ok(v) => v,
                            Err(e) => return Ok(e),
                        };
                        let count = ext.0.fetch_add(1, Ordering::SeqCst) + 1;
                        Ok(CallToolResult::json(&json!({ "tag": tag, "count": count })))
                    }
                }
            ),
            crate::tool!(
                "fail_refusal",
                "Return an expected typed refusal.",
                json!({ "type": "object", "properties": {} }),
                |_args, _ctx| async move {
                    Ok(CallToolResult::error_kind(
                        ToolErrorKind::Conflict {
                            paths: vec!["board.kicad_pcb".to_string()],
                        },
                        "board changed",
                    ))
                }
            ),
            crate::tool!(
                "fail_unexpected",
                "Return an unclassified handler error.",
                json!({ "type": "object", "properties": {} }),
                |_args, _ctx| async move { anyhow::bail!("boom") }
            ),
        ]
    }

    async fn call_json(handler: &McpHandler, method: &str, params: Value) -> Value {
        let resp = tokio::time::timeout(
            Duration::from_secs(5),
            handler.handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": method,
                "params": params
            })),
        )
        .await
        .expect("JSON-RPC call timed out")
        .expect("JSON-RPC response");
        assert!(
            resp.error.is_none(),
            "unexpected RPC error: {:?}",
            resp.error
        );
        resp.result.expect("JSON-RPC result")
    }

    #[tokio::test]
    async fn standalone_kernel_serves_supplied_tools_and_preserves_extensions() {
        let handler =
            McpHandler::from_tools(ServerConfig::default(), vec![("sample", sample_tools())])
                .await
                .expect("standalone handler builds");

        let listed = call_json(&handler, "tools/list", json!({})).await;
        let names: Vec<&str> = listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert!(names.contains(&"echo_count"), "{names:?}");
        assert!(!names.contains(&"list_toolboxes"), "{names:?}");

        // Context extensions persist across calls on the same handler.
        let first = call_json(
            &handler,
            "tools/call",
            json!({ "name": "echo_count", "arguments": { "tag": "a" } }),
        )
        .await;
        assert_ne!(first["isError"], true, "{first}");
        let body1: Value =
            serde_json::from_str(first["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body1, json!({ "tag": "a", "count": 1 }));

        let second = call_json(
            &handler,
            "tools/call",
            json!({ "name": "echo_count", "arguments": { "tag": "b" } }),
        )
        .await;
        let body2: Value =
            serde_json::from_str(second["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body2, json!({ "tag": "b", "count": 2 }));
    }

    #[tokio::test]
    async fn standalone_kernel_enforces_schema_and_capture_policy() {
        let handler =
            McpHandler::from_tools(ServerConfig::default(), vec![("sample", sample_tools())])
                .await
                .expect("standalone handler builds");
        let sink = RecordingCaptureSink::install(&handler);

        // Missing required argument -> invalid_argument, handler never runs, NOT captured.
        let missing = call_json(
            &handler,
            "tools/call",
            json!({ "name": "echo_count", "arguments": {} }),
        )
        .await;
        assert_eq!(missing["isError"], true);
        let missing_body: Value =
            serde_json::from_str(missing["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(missing_body["error"]["kind"], "invalid_argument");
        assert_eq!(missing_body["error"]["field"], "tag");
        assert!(
            missing_body["message"]
                .as_str()
                .unwrap()
                .contains("Argument 'tag' is invalid: missing"),
            "{missing_body}"
        );
        assert!(sink.captured().is_empty());

        // Present, schema-invalid value (empty string violates minLength: 1 even though
        // the handler's require_str would accept it) -> refused by JSON Schema before
        // the handler runs, NOT captured.
        let empty_tag = call_json(
            &handler,
            "tools/call",
            json!({ "name": "echo_count", "arguments": { "tag": "" } }),
        )
        .await;
        assert_eq!(empty_tag["isError"], true);
        let empty_body: Value =
            serde_json::from_str(empty_tag["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(empty_body["error"]["kind"], "invalid_argument");
        assert_eq!(empty_body["error"]["field"], "tag");
        assert!(
            empty_body["message"]
                .as_str()
                .unwrap()
                .contains("Argument 'tag' is invalid"),
            "{empty_body}"
        );
        assert!(sink.captured().is_empty());

        // Closed-object schema rejects unknown properties before handler runs.
        let unknown_prop = call_json(
            &handler,
            "tools/call",
            json!({ "name": "echo_count", "arguments": { "tag": "ok", "extra": 1 } }),
        )
        .await;
        assert_eq!(unknown_prop["isError"], true);
        let unknown_body: Value =
            serde_json::from_str(unknown_prop["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(unknown_body["error"]["kind"], "invalid_argument");
        assert!(
            unknown_body["message"].as_str().unwrap().contains("extra"),
            "{unknown_body}"
        );
        assert!(sink.captured().is_empty());

        // None of the three refused calls ran the handler.
        assert!(handler.context().extension::<CounterExt>().is_none());

        // Expected typed refusal -> conflict, NOT captured.
        let refused = call_json(
            &handler,
            "tools/call",
            json!({ "name": "fail_refusal", "arguments": {} }),
        )
        .await;
        assert_eq!(refused["isError"], true);
        let refused_body: Value =
            serde_json::from_str(refused["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(refused_body["error"]["kind"], "conflict");
        assert!(
            refused_body["message"]
                .as_str()
                .unwrap()
                .contains("board changed"),
            "{refused_body}"
        );
        assert!(sink.captured().is_empty());

        // Unclassified handler_error -> served as handler_error with diagnostic AND captured.
        let boom = call_json(
            &handler,
            "tools/call",
            json!({ "name": "fail_unexpected", "arguments": {} }),
        )
        .await;
        assert_eq!(boom["isError"], true);
        let boom_body: Value =
            serde_json::from_str(boom["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(boom_body["error"]["kind"], "handler_error");
        assert!(
            boom_body["message"].as_str().unwrap().contains("boom"),
            "{boom_body}"
        );
        let captured = sink.captured();
        assert_eq!(captured.len(), 1);
        assert_eq!(captured[0].tool, "fail_unexpected");
        assert_eq!(captured[0].error_kind, "handler_error");
        assert!(captured[0].message.contains("boom"), "{:?}", captured[0]);
    }

    #[tokio::test]
    async fn standalone_rejects_ambiguous_registrations() {
        let mut reserved = sample_tools();
        reserved[0].name = CALL_TOOL;
        for (groups, message) in [
            (
                vec![("a", vec![]), ("a", sample_tools())],
                "duplicate toolset: a",
            ),
            (
                vec![("a", sample_tools()), ("b", sample_tools())],
                "duplicate tool: echo_count",
            ),
            (vec![("a", reserved)], "reserved meta-tool name: call_tool"),
        ] {
            let result = McpHandler::from_tools(ServerConfig::default(), groups).await;
            assert_eq!(
                result.err().expect("ambiguous registration").to_string(),
                message
            );
        }
    }

    #[tokio::test]
    async fn standalone_kernel_enforces_call_tool_write_policy() {
        let handler =
            McpHandler::from_tools(ServerConfig::default(), vec![("sample", sample_tools())])
                .await
                .expect("standalone handler builds");
        let sink = RecordingCaptureSink::install(&handler);

        // Unlisted tool is refused through call_tool while writes are off, without running.
        let blocked = call_json(
            &handler,
            "tools/call",
            json!({ "name": "call_tool", "arguments": { "name": "echo_count", "arguments": { "tag": "x" } } }),
        )
        .await;
        assert_eq!(blocked["isError"], true);
        let blocked_body: Value =
            serde_json::from_str(blocked["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(blocked_body["error"]["kind"], "tool_not_permitted");
        assert_eq!(blocked_body["error"]["reason"], "writes_not_enabled");
        assert!(
            blocked_body["message"]
                .as_str()
                .unwrap()
                .contains("call_tool_allow_writes is off"),
            "{blocked_body}"
        );
        assert!(sink.captured().is_empty());
        assert!(handler.context().extension::<CounterExt>().is_none());

        handler.allow_call_tool_writes();
        let invalid = call_json(
            &handler,
            "tools/call",
            json!({ "name": "call_tool", "arguments": { "name": "echo_count", "arguments": { "tag": "x" }, "extra": true } }),
        )
        .await;
        assert_eq!(invalid["isError"], true, "{invalid}");
        let body: Value =
            serde_json::from_str(invalid["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert!(
            body["message"].as_str().unwrap().contains("extra"),
            "{body}"
        );
        assert!(sink.captured().is_empty());
        assert!(handler.context().extension::<CounterExt>().is_none());

        // A valid envelope dispatches the target exactly once.
        let ok = call_json(
            &handler,
            "tools/call",
            json!({ "name": "call_tool", "arguments": { "name": "echo_count", "arguments": { "tag": "x" } } }),
        )
        .await;
        assert_ne!(ok["isError"], true, "{ok}");
        let ok_body: Value =
            serde_json::from_str(ok["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(ok_body, json!({ "tag": "x", "count": 1 }));
    }
}
