//! MCP server session context.

use super::protocol::*;
use crate::router::ToolRouter;
use std::sync::Arc;

pub struct McpServerState {
    pub router: Arc<ToolRouter>,
}

impl McpServerState {
    pub fn new(router: Arc<ToolRouter>) -> Self {
        Self { router }
    }

    pub fn build_initialize_result(instructions: Option<String>) -> InitializeResult {
        copperpour_tool_api::mcp::server::McpServerState::build_initialize_result(
            crate::guidance::session_instructions(instructions.as_deref()),
        )
    }
}
