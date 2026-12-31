//! Symbol, footprint, library-table, and approximate 3D STEP model tools.

pub mod model_3d;
pub mod step_reader;
pub mod tools;

pub(crate) use copperpour_tool_api::mcp;
#[cfg(test)]
pub(crate) use copperpour_tool_api::{app_dirs, router};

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
pub fn library_maintenance_tools<F: copperpour_tool_api::tools::ContextFlavor>()
-> Vec<copperpour_tool_api::tools::ToolDef<F>> {
    tools::library_upgrade::tools()
        .into_iter()
        .chain(tools::library::unregister_tools())
        .collect()
}

#[cfg(test)]
pub(crate) async fn test_handler(
    config: copperpour_tool_api::tools::ServerConfig,
) -> anyhow::Result<copperpour_tool_api::mcp::handler::McpHandler> {
    use copperpour_tool_api::router::ToolsetMeta;
    use copperpour_tool_api::test_support::{SharedCatalogue, catalogue_of, served_handler};

    static CATALOGUE: SharedCatalogue = SharedCatalogue::new(|| {
        // With no starter kit, tests exercise explicit router loads or auto-loading.
        catalogue_of(
            vec![
                (
                    ToolsetMeta {
                        name: "library",
                        description: "library",
                        category: "library",
                    },
                    tools::library::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "symbol_editing",
                        description: "symbol_editing",
                        category: "library",
                    },
                    tools::symbol_editing::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "footprint_editing",
                        description: "footprint_editing",
                        category: "library",
                    },
                    tools::footprint_editing::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "library_maintenance",
                        description: "library_maintenance",
                        category: "library",
                    },
                    library_maintenance_tools(),
                ),
                (
                    ToolsetMeta {
                        name: "model_3d",
                        description: "model_3d",
                        category: "library",
                    },
                    tools::model_3d::tools(),
                ),
            ],
            Vec::new(),
        )
    });
    served_handler(config, &CATALOGUE).await
}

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
