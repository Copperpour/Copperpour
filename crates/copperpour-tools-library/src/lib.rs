//! Symbol, footprint, library-table, and approximate 3D STEP model tools.

pub mod model_3d;
pub mod tools;

#[allow(unused_imports)]
pub(crate) use copperpour_tool_api::{
    app_dirs, config_resolution, design_hash, hex, hooks, kicad_install, mcp, observability,
    outcome, progress, router,
};

#[cfg(test)]
pub(crate) mod test_support {
    pub(crate) use copperpour_tool_api::test_support::*;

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

/// Build the `library_maintenance` toolset for any [`copperpour_tool_api::tools::ContextFlavor`].
pub fn library_maintenance_tools<F: copperpour_tool_api::tools::ContextFlavor>(
) -> Vec<copperpour_tool_api::tools::ToolDef<F>> {
    tools::library_upgrade::tools()
        .into_iter()
        .chain(tools::library::unregister_tools())
        .chain([
            tools::footprint_rename::tool(),
            tools::symbol_rename::tool(),
            tools::symbol_pins::batch_tool(),
            tools::symbol_pins::delete_tool(),
            tools::symbol_pins::add_tool(),
            tools::symbol_graphics::tool(),
            tools::symbol_derive::tool(),
            tools::symbol_copy::tool(),
        ])
        .collect()
}

#[cfg(test)]
pub(crate) async fn test_handler(
    config: copperpour_tool_api::tools::ServerConfig,
) -> anyhow::Result<copperpour_tool_api::mcp::handler::McpHandler> {
    copperpour_tool_api::mcp::handler::McpHandler::from_tools(
        config,
        vec![
            ("library", tools::library::tools()),
            ("library_maintenance", library_maintenance_tools()),
            ("model_3d", tools::model_3d::tools()),
        ],
    )
    .await
}
