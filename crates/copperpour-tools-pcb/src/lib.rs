//! PCB editing, placement, routing, export and verification tools.
pub mod tools;
#[cfg(test)]
use copperpour_tool_api::app_dirs;
use copperpour_tool_api::kicad_install;
#[cfg(test)]
pub(crate) use copperpour_tool_api::router;
pub(crate) use copperpour_tool_api::{hex, mcp, outcome};

/// Define a tool whose handler is generic over the host's [`copperpour_tool_api::tools::ContextFlavor`].
macro_rules! tool {
    ($name:expr, $desc:expr, $schema:expr, $handler:expr) => {{
        let h: copperpour_tool_api::tools::ToolHandlerFn<_> =
            std::sync::Arc::new(move |args, ctx| {
                let args = args.clone();
                let ctx = ctx.clone();
                Box::pin(async move { ($handler)(&args, &*ctx).await })
            });
        copperpour_tool_api::tools::ToolDef::new($name, $desc, $schema, h)
    }};
}
pub(crate) use tool;

#[cfg(test)]
pub(crate) async fn test_handler(
    config: copperpour_tool_api::tools::ServerConfig,
) -> anyhow::Result<copperpour_tool_api::mcp::handler::McpHandler> {
    test_handler_with(config, Vec::new()).await
}

/// The PCB toolsets plus `extra`, for a test that calls another crate's tool.
#[cfg(test)]
pub(crate) async fn test_handler_with(
    config: copperpour_tool_api::tools::ServerConfig,
    extra: Vec<(
        copperpour_tool_api::router::ToolsetMeta,
        Vec<copperpour_tool_api::tools::ToolDef>,
    )>,
) -> anyhow::Result<copperpour_tool_api::mcp::handler::McpHandler> {
    use copperpour_tool_api::hooks::NoopServerHooks;
    use copperpour_tool_api::mcp::handler::McpHandler;
    use copperpour_tool_api::router::{DynamicCatalogue, ToolRouter, ToolsetMeta};
    use copperpour_tool_api::tools::ToolContext;
    use std::sync::Arc;

    // Keep starter_kit empty so tests with eager_toolsets=false genuinely
    // exercise explicit load_toolset(...) and auto_load_toolsets dispatch.
    let catalogue = Arc::new(DynamicCatalogue::from_toolsets(
        vec![
            (
                ToolsetMeta {
                    name: "pcb_board",
                    description: "pcb_board",
                    category: "pcb",
                },
                tools::pcb_board::tools(),
            ),
            (
                ToolsetMeta {
                    name: "pcb_rule_areas",
                    description: "pcb_rule_areas",
                    category: "pcb",
                },
                tools::pcb_board_rule_area::tools(),
            ),
            (
                ToolsetMeta {
                    name: "pcb_components",
                    description: "pcb_components",
                    category: "pcb",
                },
                tools::pcb_components::tools(),
            ),
            (
                ToolsetMeta {
                    name: "pcb_copper",
                    description: "pcb_copper",
                    category: "pcb",
                },
                tools::pcb_copper::tools(),
            ),
            (
                ToolsetMeta {
                    name: "pcb_export",
                    description: "pcb_export",
                    category: "pcb",
                },
                tools::pcb_export::tools(),
            ),
            (
                ToolsetMeta {
                    name: "pcb_routing",
                    description: "pcb_routing",
                    category: "pcb",
                },
                tools::pcb_routing::tools(),
            ),
            (
                ToolsetMeta {
                    name: "pcb_text",
                    description: "pcb_text",
                    category: "pcb",
                },
                tools::pcb_text::tools(),
            ),
            (
                ToolsetMeta {
                    name: "placement",
                    description: "placement",
                    category: "pcb",
                },
                tools::placement::tools(),
            ),
            (
                ToolsetMeta {
                    name: "verification",
                    description: "verification",
                    category: "pcb",
                },
                tools::verification::tools(),
            ),
        ]
        .into_iter()
        .chain(extra)
        .collect(),
        Vec::new(),
    )?);
    let router = Arc::new(ToolRouter::from_catalogue(catalogue));
    McpHandler::with_hooks(ToolContext::new(config, router), Arc::new(NoopServerHooks)).await
}

#[cfg(all(test, feature = "freerouting"))]
pub(crate) use copperpour_routing::autorouting;
pub(crate) use copperpour_routing::{native_specctra_bridge, specctra, specctra_ses};

#[cfg(test)]
pub(crate) mod test_support {
    pub(crate) use copperpour_tool_api::test_support::*;
    pub fn body_of(result: &crate::mcp::protocol::CallToolResult) -> serde_json::Value {
        serde_json::from_str(text_of(result)).expect("a structured refusal")
    }
    pub(crate) async fn served_tool(
        tool: &str,
        arguments: serde_json::Value,
    ) -> (bool, serde_json::Value, usize) {
        let handler = crate::test_handler(copperpour_tool_api::tools::ServerConfig {
            ipc_address: "ipc:///nonexistent-copperpour-served-tool.sock".to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let capture_sink = RecordingCaptureSink::install(&handler);
        let result = handler
            .handle_message(serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .unwrap()
            .result
            .expect("tools/call returned a JSON-RPC result");
        let captured = capture_sink.captured().len();
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let text = result["content"][0]["text"].as_str().unwrap_or_default();
        let parsed = serde_json::from_str::<serde_json::Value>(text)
            .unwrap_or_else(|_| serde_json::json!({ "text": text }));
        (is_error, parsed, captured)
    }
}
