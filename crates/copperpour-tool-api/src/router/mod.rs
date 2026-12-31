pub mod call_tool_policy;
pub mod reload;
pub mod startup;

pub use reload::{ReloadControl, ReloadPlan};

use crate::tools::{HostServices, ToolDef};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::RwLock;

/// Static metadata for a toolset (not the tools themselves).
#[derive(Clone, Copy, Debug)]
pub struct ToolsetMeta {
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
}

/// Source of toolsets and tool definitions backing a [`ToolRouter`].
pub trait ToolCatalogue: Send + Sync {
    fn all_toolsets(&self) -> &[ToolsetMeta];
    fn starter_kit(&self) -> &[&'static str];
    fn tools_for(&self, name: &str) -> Option<Vec<ToolDef>>;
    /// What contexts on this catalogue get; tool crates' tests have no host.
    fn services(&self) -> HostServices {
        HostServices::default()
    }
}

/// In-memory catalogue built from explicit tool definitions (used by tool
/// crates' served tests without depending on `copperpour-core`).
pub struct DynamicCatalogue {
    toolsets: Vec<ToolsetMeta>,
    starter_kit: Vec<&'static str>,
    tools: HashMap<&'static str, Vec<ToolDef>>,
}

impl DynamicCatalogue {
    pub fn from_toolsets(
        entries: Vec<(ToolsetMeta, Vec<ToolDef>)>,
        starter_kit: Vec<&'static str>,
    ) -> anyhow::Result<Self> {
        let mut toolsets = Vec::with_capacity(entries.len());
        let mut tools = HashMap::with_capacity(entries.len());
        let mut names = HashSet::new();
        for (meta, defs) in entries {
            anyhow::ensure!(
                !tools.contains_key(meta.name),
                "duplicate toolset: {}",
                meta.name
            );
            for def in &defs {
                anyhow::ensure!(
                    def.name != "call_tool",
                    "reserved meta-tool name: call_tool"
                );
                anyhow::ensure!(names.insert(def.name), "duplicate tool: {}", def.name);
            }
            toolsets.push(meta);
            tools.insert(meta.name, defs);
        }
        Ok(Self {
            toolsets,
            starter_kit,
            tools,
        })
    }

    pub fn from_named_tools(entries: Vec<(&'static str, Vec<ToolDef>)>) -> anyhow::Result<Self> {
        let starter_kit = entries.iter().map(|(name, _)| *name).collect();
        let mapped = entries
            .into_iter()
            .map(|(name, defs)| {
                (
                    ToolsetMeta {
                        name,
                        description: name,
                        category: "test",
                    },
                    defs,
                )
            })
            .collect();
        Self::from_toolsets(mapped, starter_kit)
    }

    pub fn empty() -> Self {
        Self {
            toolsets: Vec::new(),
            starter_kit: Vec::new(),
            tools: HashMap::new(),
        }
    }
}

impl ToolCatalogue for DynamicCatalogue {
    fn all_toolsets(&self) -> &[ToolsetMeta] {
        &self.toolsets
    }

    fn starter_kit(&self) -> &[&'static str] {
        &self.starter_kit
    }

    fn tools_for(&self, name: &str) -> Option<Vec<ToolDef>> {
        self.tools.get(name).cloned()
    }
}

/// Tracks which toolsets are currently loaded in the session.
pub struct ToolRouter {
    catalogue: Arc<dyn ToolCatalogue>,
    /// Names of currently active toolsets
    active: RwLock<HashSet<String>>,
    /// Flat map of tool_name → ToolDef for fast dispatch
    loaded_tools: RwLock<HashMap<String, ToolDef>>,
}

impl ToolRouter {
    /// Router with no registered toolsets (useful for direct handler unit
    /// tests that construct a `ToolContext` without dispatching through MCP).
    pub fn empty() -> Self {
        Self::from_catalogue(Arc::new(DynamicCatalogue::empty()))
    }

    pub fn from_catalogue(catalogue: Arc<dyn ToolCatalogue>) -> Self {
        ToolRouter {
            catalogue,
            active: RwLock::new(HashSet::new()),
            loaded_tools: RwLock::new(HashMap::new()),
        }
    }

    pub(crate) fn services(&self) -> HostServices {
        self.catalogue.services()
    }

    pub fn all_toolsets(&self) -> &[ToolsetMeta] {
        self.catalogue.all_toolsets()
    }

    pub async fn load(&self, name: &str) -> Option<Vec<ToolDef>> {
        let defs = self.catalogue.tools_for(name)?;
        let mut active = self.active.write().await;
        let mut loaded = self.loaded_tools.write().await;
        active.insert(name.to_string());
        for def in &defs {
            loaded.insert(def.name.to_string(), def.clone());
        }
        Some(defs)
    }

    /// Load the starter kit — a minimal set of toolsets that every session needs.
    ///
    /// This is what runs at server startup. Additional toolsets are loaded on demand
    /// by the LLM calling `load_toolset(name)`. Keeping the baseline small means
    /// `tools/list` costs ~5K tokens instead of ~127K.
    pub async fn load_starter_kit(&self) {
        for name in self.catalogue.starter_kit() {
            let _ = self.load(name).await;
        }
    }

    /// Load **every** toolset, so the very first `tools/list` is complete.
    ///
    /// This exists for MCP clients that cache the initial tool list and never
    /// re-fetch it on `notifications/tools/list_changed`. For those, a tool
    /// that is not in the first listing can never be called: `load_toolset`
    /// reports the names it loaded but returns no schemas, so the client has
    /// nothing to invoke and `auto_load_toolsets` never gets a chance to fire
    /// — it only helps a caller that already knows the tool name (#134, #169).
    ///
    /// The cost is the whole point of the router: a complete listing is ~127K
    /// tokens per `tools/list` instead of ~5K. Off by default; opt in only if
    /// your client needs it.
    pub async fn load_all(&self) {
        for ts in self.catalogue.all_toolsets() {
            let _ = self.load(ts.name).await;
        }
    }

    /// Find which toolset a tool name belongs to, whether or not that toolset
    /// is currently loaded. Used to give the LLM an actionable error when it
    /// calls a tool whose toolset hasn't been loaded yet.
    pub fn find_toolset_for_tool(&self, tool_name: &str) -> Option<&'static str> {
        for ts in self.catalogue.all_toolsets() {
            if let Some(defs) = self.catalogue.tools_for(ts.name)
                && defs.iter().any(|d| d.name == tool_name)
            {
                return Some(ts.name);
            }
        }
        None
    }

    /// The definition of a domain tool, whether or not its toolset is loaded.
    /// `call_tool` runs tools through this without changing `tools/list`.
    pub fn tool_definition(&self, tool_name: &str) -> Option<ToolDef> {
        let toolset = self.find_toolset_for_tool(tool_name)?;
        self.catalogue
            .tools_for(toolset)?
            .into_iter()
            .find(|def| def.name == tool_name)
    }

    pub async fn unload(&self, name: &str) -> bool {
        let defs = match self.catalogue.tools_for(name) {
            Some(d) => d,
            None => return false,
        };
        let mut active = self.active.write().await;
        let mut loaded = self.loaded_tools.write().await;
        active.remove(name);
        for def in &defs {
            loaded.remove(def.name);
        }
        true
    }

    /// Whether the toolset is currently loaded.
    pub async fn is_active(&self, name: &str) -> bool {
        self.active.read().await.contains(name)
    }

    pub async fn active_names(&self) -> Vec<String> {
        self.active.read().await.iter().cloned().collect()
    }

    pub async fn get_tool(&self, name: &str) -> Option<ToolDef> {
        self.loaded_tools.read().await.get(name).cloned()
    }

    /// Return all currently active ToolDefs for use in MCP tool listings.
    pub async fn active_tools(&self) -> Vec<ToolDef> {
        self.loaded_tools.read().await.values().cloned().collect()
    }
}
