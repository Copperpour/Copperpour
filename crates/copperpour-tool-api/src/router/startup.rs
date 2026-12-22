//! The tools MCP `2026-07-28` requests list and call directly.
//!
//! That revision has no session, so its tool list may not depend on what an
//! earlier request did. The catalogue is therefore built once from the server
//! configuration and never reads which toolsets the router has loaded.

use super::call_tool_policy::{self, Refusal};
use super::{ToolCatalogue, ToolRouter};
use crate::tools::{ContextFlavor, Standalone, ToolDef};
use std::sync::Arc;

/// Tools in registry order: by toolset, then as the toolset declares them.
pub struct StartupCatalogue<F: ContextFlavor = Standalone> {
    tools: Vec<ToolDef<F>>,
}

impl<F: ContextFlavor> StartupCatalogue<F> {
    /// The starter kit plus every tool or toolset in `names`. A name that
    /// matches neither is an error, so a typo does not silently leave a tool
    /// out. `None` is the default, every tool; only this function decides it.
    pub(super) fn build(
        catalogue: &dyn ToolCatalogue<F>,
        names: Option<&[String]>,
    ) -> anyhow::Result<Self> {
        let every_tool = names.is_none();
        let names = names.unwrap_or_default();
        let named = |name: &str| names.iter().any(|wanted| wanted == name);
        let mut known = Vec::new();
        let mut tools = Vec::new();
        for toolset in catalogue.all_toolsets() {
            known.push(toolset.name);
            let whole = every_tool
                || named(toolset.name)
                || catalogue.starter_kit().contains(&toolset.name);
            for def in catalogue.tools_for(toolset.name).unwrap_or_default() {
                known.push(def.name);
                if whole || named(def.name) {
                    tools.push(def);
                }
            }
        }
        if let Some(unknown) = names.iter().find(|name| !known.contains(&name.as_str())) {
            anyhow::bail!("startup_tools: '{unknown}' is not a tool or toolset of this build");
        }
        Ok(Self { tools })
    }

    pub fn tools(&self) -> &[ToolDef<F>] {
        &self.tools
    }

    pub fn get(&self, name: &str) -> Option<&ToolDef<F>> {
        self.tools.iter().find(|def| def.name == name)
    }
}

/// How a `2026-07-28` request can reach each tool. Search and dispatch both
/// ask this, so they cannot disagree.
pub struct ToolAccess<F: ContextFlavor = Standalone> {
    pub(crate) startup: Arc<StartupCatalogue<F>>,
    pub(crate) allow_writes: bool,
}

impl<F: ContextFlavor> ToolAccess<F> {
    /// Whether the tool is in `tools/list`, and so callable by its own name.
    pub fn listed(&self, tool: &str) -> bool {
        self.startup.get(tool).is_some()
    }

    /// Why `call_tool` does not run the tool, or `None` when it does.
    pub fn call_tool_refusal(&self, tool: &str) -> Option<Refusal> {
        call_tool_policy::modern_refusal(tool, self.allow_writes)
    }
}

impl<F: ContextFlavor> ToolRouter<F> {
    pub fn startup_catalogue(
        &self,
        names: Option<&[String]>,
    ) -> anyhow::Result<StartupCatalogue<F>> {
        StartupCatalogue::build(self.catalogue.as_ref(), names)
    }
}
