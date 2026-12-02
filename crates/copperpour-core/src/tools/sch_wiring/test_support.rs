//! Shared test helpers for the `sch_wiring` toolset (#1106): `handler`
//! builds a served MCP handler with eager toolsets, `serve` calls one tool
//! through `McpHandler::handle_message` and returns the parsed JSON body
//! with `is_error`, and `pins` builds a `[{reference, pin_number}]`
//! argument.

use serde_json::json;

use crate::tools::ServerConfig;

pub(crate) async fn handler() -> crate::mcp::handler::McpHandler {
    crate::mcp::handler::McpHandler::new(ServerConfig {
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
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 856,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    let mut body: serde_json::Value =
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    body["is_error"] = json!(result["isError"] == json!(true));
    body
}

pub(crate) fn pins(list: &[&str]) -> serde_json::Value {
    json!(list
        .iter()
        .map(|p| {
            let (reference, pin) = p.split_once('.').unwrap();
            json!({"reference": reference, "pin_number": pin})
        })
        .collect::<Vec<_>>())
}
