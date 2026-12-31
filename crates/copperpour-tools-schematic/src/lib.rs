//! Schematic editing, analysis, export and ERC tools.
pub mod tools;
#[cfg(test)]
use copperpour_tool_api::kicad_install;
#[cfg(test)]
pub(crate) use copperpour_tool_api::router;
pub(crate) use copperpour_tool_api::{app_dirs, hex, mcp, outcome};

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
    use copperpour_tool_api::router::ToolsetMeta;
    use copperpour_tool_api::test_support::{SharedCatalogue, catalogue_of, served_handler};

    static CATALOGUE: SharedCatalogue = SharedCatalogue::new(|| {
        // With no starter kit, tests exercise explicit router loads or auto-loading.
        catalogue_of(
            vec![
                (
                    ToolsetMeta {
                        name: "sch_analysis",
                        description: "sch_analysis",
                        category: "schematic",
                    },
                    tools::sch_analysis::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_batch",
                        description: "sch_batch",
                        category: "schematic",
                    },
                    tools::sch_batch::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_bus",
                        description: "sch_bus",
                        category: "schematic",
                    },
                    tools::sch_bus::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_components",
                        description: "sch_components",
                        category: "schematic",
                    },
                    tools::sch_components::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_export",
                        description: "sch_export",
                        category: "schematic",
                    },
                    tools::sch_export::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_hierarchy",
                        description: "sch_hierarchy",
                        category: "schematic",
                    },
                    tools::sch_hierarchy::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_readability",
                        description: "sch_readability",
                        category: "schematic",
                    },
                    tools::sch_readability::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_tables",
                        description: "sch_tables",
                        category: "schematic",
                    },
                    tools::sch_tables::tools(),
                ),
                (
                    ToolsetMeta {
                        name: "sch_wiring",
                        description: "sch_wiring",
                        category: "schematic",
                    },
                    tools::sch_wiring::tools(),
                ),
            ],
            Vec::new(),
        )
    });
    served_handler(config, &CATALOGUE).await
}

#[cfg(test)]
pub(crate) mod test_support {
    pub use copperpour_tool_api::test_support::result_json as body_of;
    pub(crate) use copperpour_tool_api::test_support::*;
    /// `text` with every line ending in CRLF, as KiCad saves a file on
    /// Windows (#1513).
    pub(crate) fn crlf(text: &str) -> String {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    }
    /// Line breaks in `text` that are not CRLF: a bare LF, or a CR without
    /// its LF.
    pub(crate) fn breaks_other_than_crlf(text: &str) -> usize {
        let bytes = text.as_bytes();
        let bare_lf = (0..bytes.len())
            .filter(|&at| bytes[at] == b'\n' && (at == 0 || bytes[at - 1] != b'\r'));
        let lone_cr =
            (0..bytes.len()).filter(|&at| bytes[at] == b'\r' && bytes.get(at + 1) != Some(&b'\n'));
        bare_lf.count() + lone_cr.count()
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
