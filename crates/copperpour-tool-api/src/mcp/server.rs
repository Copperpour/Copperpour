//! MCP server session context.

use super::protocol::*;
use crate::router::ToolRouter;
use std::sync::Arc;

/// The revision the `initialize` handshake negotiates.
pub const LEGACY_PROTOCOL_VERSION: &str = "2025-06-18";

pub(crate) fn server_info() -> ServerInfo {
    ServerInfo {
        name: crate::app_dirs::APP_NAME.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
    }
}

pub struct McpServerState {
    pub router: Arc<ToolRouter>,
}

impl McpServerState {
    pub fn new(router: Arc<ToolRouter>) -> Self {
        Self { router }
    }

    pub fn build_initialize_result(instructions: String) -> InitializeResult {
        InitializeResult {
            protocol_version: LEGACY_PROTOCOL_VERSION.to_string(),
            capabilities: ServerCapabilities {
                tools: Some(ToolsCapability {
                    list_changed: Some(true),
                }),
                resources: Some(serde_json::json!({})),
                ..Default::default()
            },
            server_info: server_info(),
            instructions: Some(instructions),
        }
    }
}
