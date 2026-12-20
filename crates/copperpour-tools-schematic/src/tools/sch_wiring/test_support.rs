//! Shared test helpers for the `sch_wiring` toolset (#1106): `handler`
//! builds a served MCP handler with eager toolsets, `serve` calls one tool
//! through `McpHandler::handle_message` and returns the parsed JSON body
//! with `is_error`, and `pins` builds a `[{reference, pin_number}]`
//! argument.

use serde_json::json;

use crate::test_support::{result_json, served_call};
use crate::tools::ServerConfig;

pub(crate) async fn handler() -> crate::mcp::handler::McpHandler {
    crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .expect("handler builds")
}

pub(crate) async fn serve(
    handler: &crate::mcp::handler::McpHandler,
    tool: &str,
    path: &std::path::Path,
    mut arguments: serde_json::Value,
) -> serde_json::Value {
    arguments["schematic"] = json!(path.display().to_string());
    let result = served_call(handler, tool, arguments).await;
    let mut body = result_json(&result);
    body["is_error"] = json!(result.is_error);
    body
}

pub(crate) fn pins(list: &[&str]) -> serde_json::Value {
    json!(
        list.iter()
            .map(|p| {
                let (reference, pin) = p.split_once('.').unwrap();
                json!({"reference": reference, "pin_number": pin})
            })
            .collect::<Vec<_>>()
    )
}
