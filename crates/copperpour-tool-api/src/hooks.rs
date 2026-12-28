//! Extension traits decoupling the generic MCP server kernel in
//! `copperpour-tool-api` from `copperpour-core` features (embedded guidance,
//! runtime diagnostics, issue reporting, and stdio reload).

use crate::mcp::protocol::{CallToolResult, McpToolDescription};
use crate::observability::CallRecord;
use crate::router::ReloadControl;
use crate::router::startup::ToolAccess;
use crate::tools::{ContextFlavor, Standalone, ToolContext};
use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// Probe installed guidance files for drift against the running binary's
/// embedded bundle. Implemented by the standalone binary; absent in embedded
/// and test contexts (#728).
pub trait GuidanceProbe: Send + Sync {
    /// The `guidance` block of `get_installation_info`.
    fn detail(&self) -> Value;
    /// A pending drift notice for `initialize` instructions without consuming
    /// it or recording `.guidance-checked-<client>` before a tool call runs (#722).
    fn peek_notice(&self) -> Option<String> {
        self.take_notice()
    }
    /// A notice for the model when installed guidance differs from the bundle
    /// this server carries. Consumed and recorded on the first eligible tool
    /// call of a session, so a later call or a later start gets `None`.
    fn take_notice(&self) -> Option<String>;
}

/// Typed JSON-RPC error returned by MCP `resources/*` endpoints.
#[derive(Debug)]
pub struct ResourceRequestError {
    pub code: i32,
    pub message: String,
    pub data: Option<Value>,
}

impl std::fmt::Display for ResourceRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ResourceRequestError {}

/// Issue-reporting operations at the shared dispatch points.
/// Standalone tool tests can record captures without linking the core reporter.
pub trait IssueReportingHook<F: ContextFlavor = Standalone>: Send + Sync {
    fn on_initialize(&self) {}

    /// Record a served failure and optionally return a `pending_reports` JSON
    /// notice to attach to the tool result.
    fn capture_tool_error(
        &self,
        ctx: &ToolContext<F>,
        tool: &str,
        error_kind: &str,
        message: &str,
        recent_calls: &[CallRecord],
    ) -> Option<Value>;

    fn take_pending_notice(&self) -> Option<Value> {
        None
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Optional server-level extensions plugged into [`crate::mcp::handler::McpHandler`].
///
/// Tool-crate tests use [`NoopServerHooks`]. Core supplies the server's
/// meta-tools, guidance and resources.
pub trait ServerHooks<F: ContextFlavor = Standalone>: Send + Sync {
    /// Instructions returned in `initialize`.
    fn session_instructions(&self, notice: Option<&str>) -> String {
        notice.unwrap_or_default().to_string()
    }

    /// Meta-tools in the order advertised by `tools/list`.
    fn meta_tool_descriptions(&self, _reload_enabled: bool) -> Vec<McpToolDescription> {
        Vec::new()
    }

    /// Dispatch a core-supplied meta-tool (e.g. `get_guidance`,
    /// `get_installation_info`, `report_issue`, `discard_pending_reports`,
    /// `reload_server`). Returns `None` if `name` is not handled here.
    fn handle_meta_tool<'a>(
        &'a self,
        _name: &'a str,
        _args: &'a Value,
        _ctx: &'a Arc<ToolContext<F>>,
        _reload: &'a ReloadControl,
    ) -> BoxFuture<'a, Option<CallToolResult>> {
        Box::pin(async { None })
    }

    /// Instructions returned in `server/discover`.
    fn modern_instructions(&self, notice: Option<&str>) -> String {
        self.session_instructions(notice)
    }

    /// Meta-tools described for MCP `2026-07-28`, whose tool list is fixed.
    /// The handler leaves out the ones that change a session's list.
    fn modern_meta_tool_descriptions(&self, reload_enabled: bool) -> Vec<McpToolDescription> {
        self.meta_tool_descriptions(reload_enabled)
    }

    /// As [`Self::handle_meta_tool`], for a `2026-07-28` request. `access`
    /// replaces the router's loaded toolsets as the source of what is callable.
    fn handle_modern_meta_tool<'a>(
        &'a self,
        name: &'a str,
        args: &'a Value,
        ctx: &'a Arc<ToolContext<F>>,
        reload: &'a ReloadControl,
        _access: &'a ToolAccess<F>,
    ) -> BoxFuture<'a, Option<CallToolResult>> {
        self.handle_meta_tool(name, args, ctx, reload)
    }

    /// `resources/list`
    fn list_resources(&self, _params: Option<&Value>) -> anyhow::Result<Value> {
        Ok(json!({ "resources": [] }))
    }

    /// `resources/read`
    fn read_resource(&self, _params: Option<&Value>) -> anyhow::Result<Value> {
        Err(anyhow::Error::new(ResourceRequestError {
            code: -32002,
            message: "Resource not found".to_string(),
            data: None,
        }))
    }

    /// The MCP extensions this server declares in `server/discover`.
    fn extensions(&self) -> Value {
        json!({})
    }

    /// Dispatch a method of those extensions. `None` means an unknown method.
    fn handle_extension_method(
        &self,
        _method: &str,
        _params: Option<&Value>,
    ) -> Option<anyhow::Result<Value>> {
        None
    }

    /// `resources/templates/list` parameter validation
    fn validate_resource_list_params(&self, _params: Option<&Value>) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Standalone handlers expose the dispatch gateway without core's server services.
#[derive(Debug, Default)]
pub struct NoopServerHooks;

impl ServerHooks for NoopServerHooks {
    fn meta_tool_descriptions(&self, _reload_enabled: bool) -> Vec<McpToolDescription> {
        vec![McpToolDescription {
            name: "call_tool".to_string(),
            description: "Dispatch a tool from the supplied test catalogue.".to_string(),
            input_schema: crate::mcp::handler::call_tool_input_schema(),
        }]
    }
}
