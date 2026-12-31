//! Tools that work across projects, schematics, libraries and boards.
#[cfg(feature = "jlcpcb")]
mod sourcing;
pub mod tools;
use copperpour_tool_api::{app_dirs, hex, kicad_install, mcp, outcome};
#[cfg(test)]
use copperpour_tool_api::{router, test_support};
use copperpour_tools_fab::fab;
#[cfg(all(test, unix))]
#[path = "../../test-support/write_executable_script.rs"]
mod write_executable_script;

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
        let mut sync = copperpour_tools_schematic::tools::sch_export::tools();
        sync.push(tools::pcb_sync::tool());
        let areas = [
            ("config", tools::config::tools()),
            ("design_review", tools::design_review::tools()),
            ("editor_navigation", tools::editor_navigation::tools()),
            ("project", tools::project::tools()),
            ("templates", tools::templates::tools()),
            #[cfg(feature = "jlcpcb")]
            ("integration", tools::integration::tools()),
            ("sch_export", sync),
            ("pcb_board", tools::pcb_board::tools()),
            (
                "sch_wiring",
                copperpour_tools_schematic::tools::sch_wiring::tools(),
            ),
            ("sch_batch", tools::sch_batch::tools()),
            ("sch_components", tools::sch_components::tools()),
            ("sch_analysis", tools::sch_analysis::tools()),
            (
                "manufacturing",
                copperpour_tools_fab::tools::manufacturing::tools(),
            ),
        ];
        catalogue_of(
            areas
                .into_iter()
                .map(|(name, tools)| {
                    (
                        ToolsetMeta {
                            name,
                            description: name,
                            category: "design",
                        },
                        tools,
                    )
                })
                .collect(),
            vec!["project", "config"],
        )
    });
    served_handler(config, &CATALOGUE).await
}
