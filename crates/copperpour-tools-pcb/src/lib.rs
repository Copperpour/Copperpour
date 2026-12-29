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
#[path = "../../test-support/live_kicad_socket.rs"]
mod live_kicad_socket;

#[cfg(test)]
pub(crate) async fn test_handler(
    config: copperpour_tool_api::tools::ServerConfig,
) -> anyhow::Result<copperpour_tool_api::mcp::handler::McpHandler> {
    use copperpour_tool_api::router::ToolsetMeta;
    use copperpour_tool_api::test_support::served_handler;

    let areas = [
        ("pcb_board", tools::pcb_board::tools()),
        ("pcb_rule_areas", tools::pcb_board_rule_area::tools()),
        ("pcb_components", tools::pcb_components::tools()),
        ("pcb_copper", tools::pcb_copper::tools()),
        ("pcb_export", tools::pcb_export::tools()),
        ("pcb_routing", tools::pcb_routing::tools()),
        ("pcb_text", tools::pcb_text::tools()),
        ("placement", tools::placement::tools()),
        ("verification", tools::verification::tools()),
        ("pcb_rules", tools::pcb_rules::tools()),
        ("pcb_zones", tools::pcb_zones::tools()),
        ("autorouting", tools::autorouting::tools()),
        ("editor_navigation", tools::verification::kicad_ui_tools()),
    ];
    // Keep starter_kit empty so tests with eager_toolsets=false genuinely
    // exercise explicit load_toolset(...) and auto_load_toolsets dispatch.
    served_handler(
        config,
        areas
            .into_iter()
            .map(|(name, tools)| {
                (
                    ToolsetMeta {
                        name,
                        description: name,
                        category: "pcb",
                    },
                    tools,
                )
            })
            .collect(),
        Vec::new(),
    )
    .await
}

#[cfg(all(test, feature = "freerouting"))]
pub(crate) use copperpour_routing::autorouting;
pub(crate) use copperpour_routing::{native_specctra_bridge, specctra, specctra_ses};

#[cfg(test)]
pub(crate) mod test_support {
    pub use copperpour_tool_api::test_support::result_json as body_of;
    pub(crate) use copperpour_tool_api::test_support::*;

    /// Points `KICAD_CONFIG_HOME` at a directory that does not exist, so that
    /// no test of this binary reads the user's KiCad profile after this call.
    pub(crate) fn without_kicad_profile() {
        use copperpour_tool_api::tools::KICAD_ENV_LOCK;
        static NO_PROFILE: std::sync::Once = std::sync::Once::new();
        NO_PROFILE.call_once(|| {
            let _env = KICAD_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let nowhere = tempfile::tempdir().unwrap().path().join("kicad");
            // SAFETY: serialized by `KICAD_ENV_LOCK`.
            unsafe { std::env::set_var("KICAD_CONFIG_HOME", nowhere) };
        });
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
