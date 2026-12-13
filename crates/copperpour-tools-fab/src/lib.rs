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
#[cfg(test)]
pub(crate) use copperpour_tool_api::{router, test_support};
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
    use copperpour_tool_api::hooks::NoopServerHooks;
    use copperpour_tool_api::mcp::handler::McpHandler;
    use copperpour_tool_api::router::{DynamicCatalogue, ToolRouter, ToolsetMeta};
    use copperpour_tool_api::tools::ToolContext;
    use std::sync::Arc;

    // Keep starter_kit empty so tests with eager_toolsets=false genuinely
    // exercise explicit load_toolset(...) and auto_load_toolsets dispatch.
    let catalogue = Arc::new(DynamicCatalogue::from_toolsets(
        vec![(
            ToolsetMeta {
                name: "manufacturing",
                description: "manufacturing",
                category: "manufacturing",
            },
            tools::manufacturing::tools(),
        )],
        Vec::new(),
    )?);
    let router = Arc::new(ToolRouter::from_catalogue(catalogue));
    McpHandler::with_hooks(ToolContext::new(config, router), Arc::new(NoopServerHooks)).await
}
