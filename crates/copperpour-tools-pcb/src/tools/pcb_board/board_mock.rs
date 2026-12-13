//! Re-exported from `copperpour-tool-api::test_support::board_mock` so every
//! existing board test in `copperpour-core` keeps its path unchanged.

pub use copperpour_tool_api::test_support::board_mock::*;

pub fn ctx_talking_to(address: String) -> crate::tools::ToolContext {
    crate::tools::ToolContext::new(
        mock_board_config(address),
        std::sync::Arc::new(crate::router::ToolRouter::empty()),
    )
}
