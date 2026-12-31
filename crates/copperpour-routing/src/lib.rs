//! Specctra DSN/SES lowering and import, Java runtime discovery, Freerouting
//! headless MCP routing, the native KiCad Specctra export bridge, and the
//! comparison of a board routed elsewhere.

#[cfg(feature = "freerouting")]
pub mod autorouting;
#[cfg(feature = "freerouting")]
pub mod java_runtime;
pub mod native_specctra_bridge;
pub mod routed_board;
pub mod specctra;
pub mod specctra_ses;

#[allow(unused_imports)]
pub(crate) use copperpour_tool_api::{
    app_dirs, config_resolution, design_hash, hex, hooks, kicad_install, mcp, observability,
    outcome, progress, router, tools,
};

#[cfg(test)]
pub(crate) use copperpour_tool_api::test_support;

#[cfg(all(test, feature = "freerouting"))]
pub(crate) async fn test_handler(
    config: copperpour_tool_api::tools::ServerConfig,
) -> anyhow::Result<copperpour_tool_api::mcp::handler::McpHandler> {
    use copperpour_tool_api::router::ToolsetMeta;
    use copperpour_tool_api::test_support::{SharedCatalogue, catalogue_of, served_handler};

    static CATALOGUE: SharedCatalogue = SharedCatalogue::new(|| {
        catalogue_of(
            vec![(
                ToolsetMeta {
                    name: "autorouting",
                    description: "autorouting",
                    category: "pcb",
                },
                autorouting::freerouting::tools(),
            )],
            Vec::new(),
        )
    });
    served_handler(config, &CATALOGUE).await
}
