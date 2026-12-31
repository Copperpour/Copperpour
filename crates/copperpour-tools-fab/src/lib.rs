//! Manufacturing tools, fabrication profiles and the local parts catalogue.
pub mod fab;
#[cfg(any(test, feature = "test-support"))]
pub mod order_test_support;
pub mod sourcing;
pub mod tools;
#[cfg(any(test, feature = "jlcpcb"))]
use copperpour_tool_api::app_dirs;
pub(crate) use copperpour_tool_api::mcp;
#[cfg(feature = "jlcpcb")]
pub(crate) use copperpour_tool_api::outcome;
pub(crate) use copperpour_tool_api::tool;
#[cfg(test)]
pub(crate) use copperpour_tool_api::{router, test_support};

#[cfg(test)]
pub(crate) async fn test_handler(
    config: copperpour_tool_api::tools::ServerConfig,
) -> anyhow::Result<copperpour_tool_api::mcp::handler::McpHandler> {
    use copperpour_tool_api::router::ToolsetMeta;
    use copperpour_tool_api::test_support::{SharedCatalogue, catalogue_of, served_handler};

    static CATALOGUE: SharedCatalogue = SharedCatalogue::new(|| {
        // Keep starter_kit empty so tests with eager_toolsets=false genuinely
        // exercise explicit load_toolset(...) and auto_load_toolsets dispatch.
        catalogue_of(
            vec![(
                ToolsetMeta {
                    name: "manufacturing",
                    description: "manufacturing",
                    category: "manufacturing",
                },
                tools::manufacturing::tools(),
            )],
            Vec::new(),
        )
    });
    served_handler(config, &CATALOGUE).await
}
