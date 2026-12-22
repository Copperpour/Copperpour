//! Meta-tools as MCP `2026-07-28` requests see them: the tool list is fixed
//! at startup, so they point to `find_tools` and `call_tool` instead of
//! `load_toolset`.

use super::{ToolRouter, find_tools, meta_tools, registry};
use crate::mcp::protocol::{CallToolResult, McpToolDescription};
use crate::tools::ToolContext;
use copperpour_tool_api::router::{ReloadControl, startup::ToolAccess};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) fn meta_tool_descriptions(reload_enabled: bool) -> Vec<McpToolDescription> {
    let mut tools = meta_tools::meta_tool_descriptions_for(reload_enabled);
    for tool in &mut tools {
        match tool.name.as_str() {
            "list_toolboxes" => {
                tool.description = "List all KiCad toolsets with descriptions, categories, tool \
                     counts, and how many of each toolset's tools are in your tool list. Your tool \
                     list is fixed when the server starts. Use find_tools to search every tool, \
                     and call_tool to run one that is not in your tool list."
                    .to_string();
            }
            "find_tools" => find_tools::describe_modern(tool),
            "call_tool" => {
                tool.description = "Call a Copperpour tool by name when it is not in your tool \
                     list. Get its name and input schema from find_tools. arguments are the \
                     tool's own arguments; the result is the tool's own result. By default it \
                     runs only read-only tools (queries, listings, checks that write nothing) and \
                     refuses every other tool with tool_not_permitted. Only the server's operator \
                     can widen this, in the server configuration: startup_tools adds tools to \
                     your tool list, and call_tool_allow_writes = true lets call_tool run tools \
                     that write. No argument does. call_tool never runs itself or reload_server."
                    .to_string();
            }
            _ => {}
        }
    }
    tools
}

pub(crate) async fn handle_meta_tool(
    name: &str,
    args: &Value,
    ctx: &Arc<ToolContext>,
    reload: &ReloadControl,
    access: &ToolAccess<ToolRouter>,
) -> Option<CallToolResult> {
    match name {
        "find_tools" => Some(find_tools::handle_modern(args, access)),
        "list_toolboxes" => Some(list_toolboxes(access)),
        _ => meta_tools::handle_meta_tool_with_reload(name, args, ctx, reload).await,
    }
}

fn list_toolboxes(access: &ToolAccess<ToolRouter>) -> CallToolResult {
    let toolsets: Vec<Value> = registry::ALL_TOOLSETS
        .iter()
        .map(|toolset| {
            let tools = registry::tools_for(toolset.name).unwrap_or_default();
            json!({
                "name": toolset.name,
                "description": toolset.description,
                "category": toolset.category,
                "tool_count": tools.len(),
                "listed_count": tools.iter().filter(|def| access.listed(def.name)).count(),
            })
        })
        .collect();
    let total = |key: &str| -> u64 { toolsets.iter().filter_map(|t| t[key].as_u64()).sum() };
    CallToolResult::json(&json!({
        "total_tools": total("tool_count"),
        "total_listed": total("listed_count"),
        "toolsets": toolsets,
        "hint": "Your tool list is fixed while the server runs. Use find_tools for a tool's name \
                 and schema, and call_tool to run one that is not in your tool list.",
    }))
}
