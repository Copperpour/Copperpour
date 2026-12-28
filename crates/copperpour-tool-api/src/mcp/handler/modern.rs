//! MCP `2026-07-28`: every request carries its own protocol version and
//! client capabilities in `_meta`, and no request depends on an earlier one.
//!
//! Nothing here reads or changes the toolsets loaded by `2025-06-18` clients.
//! The tool list is fixed at startup, so `listChanged` is false and there is
//! nothing for `subscriptions/listen` to deliver: it is an unknown method.

use super::*;
use crate::router::call_tool_policy::LEGACY_ONLY_META_TOOLS;
use crate::router::startup::ToolAccess;

pub const PROTOCOL_VERSION: &str = "2026-07-28";

pub const HEADER_MISMATCH: i32 = -32020;
const UNSUPPORTED_PROTOCOL_VERSION: i32 = -32022;
/// `resources/read` of an unknown URI before `2026-07-28`, which uses
/// `INVALID_PARAMS` instead.
const LEGACY_RESOURCE_NOT_FOUND: i32 = -32002;

const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_INFO_KEY: &str = "io.modelcontextprotocol/clientInfo";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// How long a client may reuse a list. The lists are fixed while the server
/// runs; the limit covers a restart or `reload_server` with other settings.
const CACHE_TTL_MS: u64 = 60_000;

fn meta(params: Option<&Value>) -> Option<&Value> {
    params?.get("_meta")
}

/// The protocol version a request names in its `_meta`.
pub fn claimed_version(params: Option<&Value>) -> Option<&str> {
    meta(params)?.get(VERSION_KEY)?.as_str()
}

/// Whether a message belongs to the per-request `_meta` protocol. A partial
/// or malformed envelope does, so it is refused instead of being served as
/// legacy traffic.
pub fn is_modern(method: &str, params: Option<&Value>) -> bool {
    if claimed_version(params) == Some(crate::mcp::server::LEGACY_PROTOCOL_VERSION) {
        return false;
    }
    method == "server/discover"
        || meta(params).is_some_and(|meta| {
            [VERSION_KEY, CAPABILITIES_KEY, CLIENT_INFO_KEY]
                .iter()
                .any(|key| meta.get(key).is_some())
        })
}

fn invalid_params(message: impl Into<String>) -> JsonRpcError {
    JsonRpcError {
        code: INVALID_PARAMS,
        message: message.into(),
        data: None,
    }
}

/// Check the id and the `_meta` fields every request must carry.
pub fn check_envelope(id: &Value, params: Option<&Value>) -> Result<(), JsonRpcError> {
    if !(id.is_string() || id.is_i64()) {
        return Err(JsonRpcError {
            code: INVALID_REQUEST,
            message: "Invalid request: id must be a string or integer".to_string(),
            data: None,
        });
    }
    let field = |key: &str| meta(params).and_then(|meta| meta.get(key));
    let expected = |key: &str, what: &str| {
        Err(invalid_params(format!(
            "Invalid params: _meta[\"{key}\"] must be {what}"
        )))
    };
    if !field(VERSION_KEY).is_some_and(Value::is_string) {
        return expected(VERSION_KEY, "a protocol version string");
    }
    if !field(CAPABILITIES_KEY).is_some_and(Value::is_object) {
        return expected(CAPABILITIES_KEY, "an object");
    }
    if let Some(info) = field(CLIENT_INFO_KEY)
        && !(info["name"].is_string() && info["version"].is_string())
    {
        return expected(CLIENT_INFO_KEY, "an object with name and version strings");
    }
    Ok(())
}

fn supported_versions() -> Value {
    json!([
        PROTOCOL_VERSION,
        crate::mcp::server::LEGACY_PROTOCOL_VERSION
    ])
}

/// Refuse a protocol version this server does not speak.
pub fn check_version(params: Option<&Value>) -> Result<(), JsonRpcError> {
    match claimed_version(params) {
        Some(PROTOCOL_VERSION) => Ok(()),
        requested => Err(JsonRpcError {
            code: UNSUPPORTED_PROTOCOL_VERSION,
            message: "Unsupported protocol version".to_string(),
            data: Some(json!({ "supported": supported_versions(), "requested": requested })),
        }),
    }
}

fn cacheable(mut result: Value) -> Value {
    result["ttlMs"] = json!(CACHE_TTL_MS);
    result["cacheScope"] = json!("private");
    result
}

/// This server returns its lists whole, so no cursor it gets can be its own.
fn refuse_cursor(params: Option<&Value>) -> Result<(), JsonRpcError> {
    match params.and_then(|params| params.get("cursor")) {
        Some(_) => Err(invalid_params("Invalid params: unknown cursor")),
        None => Ok(()),
    }
}

impl<F: ContextFlavor> McpHandler<F> {
    pub(super) async fn handle_modern(
        &self,
        id: Value,
        method: &str,
        params: Option<Value>,
    ) -> JsonRpcResponse {
        let outcome = match check_envelope(&id, params.as_ref())
            .and_then(|()| check_version(params.as_ref()))
        {
            Ok(()) => self.dispatch_modern(method, params).await,
            Err(error) => Err(error),
        };
        match outcome {
            Ok(mut result) => {
                result["resultType"] = json!("complete");
                result["_meta"][SERVER_INFO_KEY] = json!(crate::mcp::server::server_info());
                JsonRpcResponse::success(id, result)
            }
            Err(error) => JsonRpcResponse::error(id, error),
        }
    }

    async fn dispatch_modern(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, JsonRpcError> {
        let hook_result = |result: anyhow::Result<Value>| {
            result.map(cacheable).map_err(|error| {
                let mut error = rpc_error(&error);
                if error.code == LEGACY_RESOURCE_NOT_FOUND {
                    error.code = INVALID_PARAMS;
                }
                error
            })
        };
        match method {
            "server/discover" => {
                let notice = self.connection_notice();
                Ok(cacheable(json!({
                    "supportedVersions": supported_versions(),
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": {},
                        "extensions": self.hooks.extensions(),
                    },
                    "instructions": self.hooks.modern_instructions(notice.as_deref()),
                })))
            }
            "tools/list" => {
                refuse_cursor(params.as_ref())?;
                let mut tools = self.modern_meta_tools();
                tools.extend(self.startup.tools().iter().map(ToolDef::to_mcp_description));
                Ok(cacheable(json!({ "tools": tools })))
            }
            "tools/call" => self.call_modern_tool(params).await,
            "resources/list" => hook_result(self.hooks.list_resources(params.as_ref())),
            "resources/read" => hook_result(self.hooks.read_resource(params.as_ref())),
            "resources/templates/list" => hook_result(
                self.hooks
                    .validate_resource_list_params(params.as_ref())
                    .map(|()| json!({ "resourceTemplates": [] })),
            ),
            method => match self.hooks.handle_extension_method(method, params.as_ref()) {
                Some(result) => hook_result(result),
                None => Err(rpc_error(&anyhow::Error::new(MethodNotFoundError(
                    method.to_string(),
                )))),
            },
        }
    }

    async fn call_modern_tool(&self, params: Option<Value>) -> Result<Value, JsonRpcError> {
        let params = params.unwrap_or_default();
        // Before parsing, which reads a null as no arguments.
        if params
            .get("arguments")
            .is_some_and(|args| !args.is_object())
        {
            return Err(invalid_params(
                "Invalid params: arguments must be an object",
            ));
        }
        let params: CallToolParams = serde_json::from_value(params)
            .map_err(|error| invalid_params(format!("Invalid params: {error}")))?;
        if !self.lists_modern(&params.name) {
            return Err(self.not_in_startup_catalogue(&params.name));
        }
        let result = self
            .in_progress_scope(&params, self.execute_tool_in(Era::Modern, &params))
            .await;
        serde_json::to_value(result).map_err(|error| rpc_error(&error.into()))
    }

    fn modern_meta_tools(&self) -> Vec<McpToolDescription> {
        let mut tools = self
            .hooks
            .modern_meta_tool_descriptions(self.reload.is_enabled());
        tools.retain(|tool| !LEGACY_ONLY_META_TOOLS.contains(&tool.name.as_str()));
        tools
    }

    pub(super) fn lists_modern(&self, name: &str) -> bool {
        self.startup.get(name).is_some()
            || self
                .modern_meta_tools()
                .iter()
                .any(|tool| tool.name == name)
    }

    pub(super) fn tool_access(&self) -> ToolAccess<F> {
        ToolAccess {
            startup: self.startup.clone(),
            allow_writes: self.call_tool_writes_allowed(),
        }
    }

    /// The refusal of a direct call to a tool `tools/list` does not have.
    fn not_in_startup_catalogue(&self, name: &str) -> JsonRpcError {
        info!(target: LOG_TARGET, tool = %name, "refused: not in the startup tool list");
        let reason = if LEGACY_ONLY_META_TOOLS.contains(&name) {
            LEGACY_ONLY_REASON.to_string()
        } else if self.ctx.tool_router().find_toolset_for_tool(name).is_none() {
            return invalid_params(format!(
                "Unknown tool: {name}. Search the available tools with find_tools."
            ));
        } else if self.tool_access().call_tool_refusal(name).is_none() {
            "It is not in this server's tool list. Run it with call_tool.".to_string()
        } else {
            format!("It is not in this server's tool list. {OPERATOR_CAN_ENABLE}")
        };
        invalid_params(format!("Tool '{name}' cannot be called. {reason}"))
    }
}
