//! Shared tool API: `ToolDef`, `ToolContext`, `BoardAccess`, `ServerConfig`,
//! `QueryCache`, the `tool!` macro, and shared IPC, argument, file-write,
//! KiCad-directory, and schematic-hierarchy helpers.

pub mod board_session;
pub mod board_source;
pub mod cli;
pub mod cli_refusal;
pub mod dblib;
pub mod dru_rules;
pub mod geometry;
pub mod ipc_recovery;
pub mod lcsc_catalog;
pub mod live_board;
pub mod netclass_pattern;
pub mod open_schematics;
pub mod saved_hierarchy;
pub mod subsheet;
pub mod title_block_args;

pub use title_block_args::{PAPER_SIZES, paper_dimensions};

/// Maximum hierarchical sheet nesting depth traversed when resolving
/// schematic project ownership and sheet instance paths.
pub const MAX_HIERARCHY_DEPTH: usize = 20;

use crate::mcp::protocol::{CallToolResult, McpToolDescription};
use crate::router::ToolRouter;
use serde_json::Value;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

// ─── Tool Handler Type ────────────────────────────────────────────────────────

pub type ToolHandlerFn = Arc<
    dyn Fn(
            &Value,
            Arc<ToolContext>,
        ) -> Pin<Box<dyn Future<Output = anyhow::Result<CallToolResult>> + Send>>
        + Send
        + Sync,
>;

// ─── ToolDef ─────────────────────────────────────────────────────────────────

/// A single tool definition: schema + async handler.
#[derive(Clone)]
pub struct ToolDef {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    /// Compiled once with the tool definition and reused for every dispatch.
    /// The schema shown to clients is therefore the schema the server enforces.
    pub input_validator: Arc<jsonschema::Validator>,
    pub handler: ToolHandlerFn,
    /// How the tool interacts with a board held by KiCad. Client guidance can
    /// derive warnings from this runtime contract instead of maintaining a
    /// second list of tool names.
    pub board_access: BoardAccess,
}

/// The board-state source and access contract of a registered tool.
///
/// Every registered tool whose input schema accepts a `board` parameter must
/// declare a non-[`BoardAccess::None`] variant, and tools without a `board`
/// parameter must keep [`BoardAccess::None`]. Client hooks
/// (`crates/copperpour/src/manifest.rs`) and contract tests derive from this
/// single executable inventory rather than maintaining separate lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardAccess {
    /// The tool does not accept a `board` parameter.
    #[default]
    None,
    /// The requested board must be open in a reachable KiCad instance (IPC only).
    LiveOnly,
    /// Live IPC is preferred for the exact open board, with a guarded saved-file
    /// fallback when KiCad is unreachable or does not hold this board.
    LivePreferredWithFallback,
    /// Reads the saved `.kicad_pcb` (or sibling `.kicad_pro` / `.kicad_dru`)
    /// file directly without querying KiCad IPC; unsaved editor changes are
    /// excluded.
    SavedSnapshot,
    /// Invokes `kicad-cli` against the saved `.kicad_pcb` file (with optional
    /// explicit live-board synchronization where supported, such as
    /// `sync_live_board` on DRC).
    CliSaved,
    /// Combines multiple authoritative sources — for example live-or-saved
    /// board state alongside `.kicad_pro` settings, file-only board fields,
    /// schematic files, or live IPC snapshot capture staged for `kicad-cli`.
    MixedSource,
    /// Writes the `.kicad_pcb` or sibling `.kicad_pro` / `.kicad_dru` file
    /// directly without IPC, so KiCad must not hold the board open.
    ClosedBoardOnly,
    /// Planning is non-mutating, while applying has a stricter board-state
    /// requirement described by the tool itself.
    ApplyModeDependent,
    /// Opens or activates a board file in KiCad's PCB Editor rather than
    /// reading or mutating board content.
    EditorLifecycle,
    /// Accepts a `board` parameter for compatibility, but always refuses with
    /// `unsupported_capability` and never reads or modifies board state.
    Unsupported,
}

impl BoardAccess {
    /// Canonical `snake_case` identifier for this board-access class.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::LiveOnly => "live_only",
            Self::LivePreferredWithFallback => "live_preferred_with_fallback",
            Self::SavedSnapshot => "saved_snapshot",
            Self::CliSaved => "cli_saved",
            Self::MixedSource => "mixed_source",
            Self::ClosedBoardOnly => "closed_board_only",
            Self::ApplyModeDependent => "apply_mode_dependent",
            Self::EditorLifecycle => "editor_lifecycle",
            Self::Unsupported => "unsupported",
        }
    }

    /// Whether a read-only tool in this class may advertise the additive
    /// `board_source` (`auto` / `live` / `saved`) selector.
    pub const fn supports_board_source_selector(self) -> bool {
        matches!(self, Self::LivePreferredWithFallback | Self::MixedSource)
    }
}

impl ToolDef {
    pub fn new(
        name: &'static str,
        description: &'static str,
        mut input_schema: Value,
        handler: ToolHandlerFn,
    ) -> Self {
        close_input_schema(&mut input_schema);
        let input_validator = compile_input_validator(name, &input_schema);
        Self {
            name,
            description,
            input_schema,
            input_validator,
            handler,
            board_access: BoardAccess::None,
        }
    }

    pub fn with_board_access(mut self, board_access: BoardAccess) -> Self {
        self.board_access = board_access;
        self
    }

    /// Whether this tool's advertised input schema accepts a `board` argument.
    pub fn accepts_board_arg(&self) -> bool {
        self.input_schema.pointer("/properties/board").is_some()
    }

    /// Whether this tool's advertised input schema exposes `board_source`.
    pub fn advertises_board_source(&self) -> bool {
        self.input_schema
            .pointer("/properties/board_source")
            .is_some()
    }

    /// Whether this tool's advertised input schema exposes `sync_live_board`.
    pub fn advertises_sync_live_board(&self) -> bool {
        self.input_schema
            .pointer("/properties/sync_live_board")
            .is_some()
    }

    pub fn to_mcp_description(&self) -> McpToolDescription {
        McpToolDescription {
            name: self.name.to_string(),
            description: self.description.to_string(),
            input_schema: self.input_schema.clone(),
        }
    }
}

/// Fixed tool argument records are closed by default. Caller-keyed maps opt in
/// with explicit `additionalProperties: true` or a value schema. Visit schema
/// keywords only: examples, defaults and arbitrary caller data are not schemas.
/// Run before advertising AND compiling so clients see the enforced contract.
pub fn close_input_schema(schema: &mut Value) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    if object.get("type").is_some_and(|value| {
        value == "object"
            || value
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == "object"))
    }) || object.contains_key("properties")
        || object.contains_key("patternProperties")
    {
        object
            .entry("additionalProperties")
            .or_insert(Value::Bool(false));
    }
    for keyword in [
        "properties",
        "patternProperties",
        "$defs",
        "definitions",
        "dependentSchemas",
    ] {
        if let Some(children) = object.get_mut(keyword).and_then(Value::as_object_mut) {
            for child in children.values_mut() {
                close_input_schema(child);
            }
        }
    }
    for keyword in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(children) = object.get_mut(keyword).and_then(Value::as_array_mut) {
            for child in children {
                close_input_schema(child);
            }
        }
    }
    for keyword in [
        "items",
        "additionalProperties",
        "contains",
        "propertyNames",
        "not",
        "if",
        "then",
        "else",
        "unevaluatedProperties",
        "unevaluatedItems",
    ] {
        if let Some(child) = object.get_mut(keyword) {
            close_input_schema(child);
        }
    }
}

// Implement Debug manually because handler is not Debug
#[cfg(test)]
mod input_record_policy_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn schema_policy_preserves_defaults_examples_and_explicit_maps() {
        let data = json!({"type": "object", "properties": {"user": "data"}});
        let mut schema = json!({
            "type": "object", "default": data, "examples": [data],
            "properties": {
                "value": {},
                "map": {"type": "object", "additionalProperties": true},
                "typed_map": {"type": "object", "additionalProperties": {
                    "type": "object", "properties": {"x": {"type": "number"}}
                }},
                "records": {"type": "array", "items": {"oneOf": [{
                    "type": "object", "properties": {"x": {"type": "number"}}
                }]}}
            }
        });
        close_input_schema(&mut schema);
        assert_eq!(schema["default"], data);
        assert_eq!(schema["examples"], json!([data]));
        assert_eq!(schema["properties"]["value"], json!({}));
        assert_eq!(schema["properties"]["map"]["additionalProperties"], true);
        assert_eq!(
            schema["properties"]["typed_map"]["additionalProperties"]["additionalProperties"],
            false
        );
        assert_eq!(
            schema["properties"]["records"]["items"]["oneOf"][0]["additionalProperties"],
            false
        );
        let sealed = schema.clone();
        close_input_schema(&mut schema);
        assert_eq!(schema, sealed, "catalogue reconstruction is idempotent");
    }
}

impl std::fmt::Debug for ToolDef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolDef")
            .field("name", &self.name)
            .field("description", &self.description)
            .finish()
    }
}

// ─── ToolContext ──────────────────────────────────────────────────────────────

/// Resolves the parts catalog of one placement call from its arguments.
pub type PlacementCatalogFn =
    for<'a> fn(&'a Value, &'a ToolContext) -> Box<dyn lcsc_catalog::LcscCatalogProvider + 'a>;

/// Builds the sink for a new context's reportable tool failures.
pub type ReportingHookFn = fn(&ToolContext) -> Arc<dyn crate::hooks::IssueReportingHook>;

/// What a host adds to every context on its catalogue. Trait objects and function
/// pointers keep the tool handlers non-generic, so each tool crate compiles its
/// own handlers once (#2142).
#[derive(Clone, Copy)]
pub struct HostServices {
    /// What reads the databases of KiCad's database libraries (#139).
    pub databases: &'static dyn dblib::DbLibProvider,
    pub placement_catalog: PlacementCatalogFn,
    pub reporting_hook: Option<ReportingHookFn>,
}

impl Default for HostServices {
    fn default() -> Self {
        Self {
            databases: &dblib::NoopDbLibProvider,
            placement_catalog: |_, _| Box::new(lcsc_catalog::NoopLcscCatalogProvider),
            reporting_hook: None,
        }
    }
}

/// A router a [`ToolContext`] can be built from.
pub trait HostRouter {
    fn shared_router(self: Arc<Self>) -> Arc<ToolRouter>;
}

impl HostRouter for ToolRouter {
    fn shared_router(self: Arc<Self>) -> Arc<ToolRouter> {
        self
    }
}

/// Shared context passed to every tool handler.
///
/// Contains universal server configuration, the tool router, observability,
/// KiCad IPC endpoint state, and a typed extension map for area- and
/// core-specific state (such as `ViewerRegistry`, `PrerequisiteHealth`, or
/// `IssueReporter`) so `copperpour-tool-api` stays free of area dependencies.
pub struct ToolContext {
    pub config: ServerConfig,
    pub router: Arc<ToolRouter>,
    pub observer: crate::observability::CallObserver,
    /// In-memory TTL cache for repeated query results.
    pub jlcpcb_cache: QueryCache,
    /// Boards positively observed open through IPC during this server process.
    /// Sticky state prevents an unsafe file fallback after KiCad disappears.
    pub board_session: board_session::BoardSessionMemory,
    /// Which configuration file configured this process, captured at startup
    /// and reported read-only by `get_installation_info` (#419).
    pub config_resolution: crate::config_resolution::ConfigResolution,
    /// Reads installed guidance for drift. Set once by the standalone binary,
    /// which owns the bundle; absent in embedded and test contexts (#728).
    pub guidance: std::sync::OnceLock<std::sync::Arc<dyn crate::hooks::GuidanceProbe>>,
    /// Look for KiCad's socket again on each IPC call instead of keeping the
    /// startup address (#32).
    ipc_rediscovery: std::sync::atomic::AtomicBool,
    /// Serializes rediscovery probes and backs off re-pinging dead sockets (#32).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub ipc_probe_backoff: std::sync::Mutex<IpcProbeBackoff>,
    #[cfg(not(any(test, feature = "test-support")))]
    ipc_probe_backoff: std::sync::Mutex<IpcProbeBackoff>,
    /// The endpoint `open_board` last found holding its board (#23).
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub selected_ipc_endpoint: std::sync::Mutex<Option<String>>,
    #[cfg(not(any(test, feature = "test-support")))]
    selected_ipc_endpoint: std::sync::Mutex<Option<String>>,
    /// Held for the whole of an `open_board` call.
    pub opening_board: tokio::sync::Mutex<()>,
    /// Test-only override for the `kicad` socket directory consulted during
    /// rediscovery, so served tests never touch the host's `/tmp/kicad`.
    #[cfg(all(any(test, feature = "test-support"), unix))]
    ipc_kicad_dir_override: std::sync::Mutex<Option<std::path::PathBuf>>,
    /// Optional sink invoked by `McpHandler` on reportable tool failures.
    pub(crate) failure_capture: std::sync::OnceLock<Arc<dyn crate::hooks::IssueReportingHook>>,
    /// Typed extension slots for area-specific and core-specific state.
    extensions: std::sync::RwLock<
        std::collections::HashMap<std::any::TypeId, Arc<dyn std::any::Any + Send + Sync>>,
    >,
}

impl ToolContext {
    pub fn placement_catalog<'a>(
        &'a self,
        args: &'a Value,
    ) -> Box<dyn lcsc_catalog::LcscCatalogProvider + 'a> {
        (self.router.services().placement_catalog)(args, self)
    }

    /// Construct a context with an in-memory-only observer (no JSONL).
    pub fn new(config: ServerConfig, router: Arc<impl HostRouter>) -> Self {
        Self::new_with_observer(
            config,
            router,
            crate::observability::CallObserver::new(None),
        )
    }

    /// Construct a context with a specific observer — wired in by `McpHandler`
    /// so the JSONL log and in-memory ring are shared across all tool calls.
    pub fn new_with_observer(
        config: ServerConfig,
        router: Arc<impl HostRouter>,
        observer: crate::observability::CallObserver,
    ) -> Self {
        Self::build(config, router.shared_router(), observer)
    }

    fn build(
        config: ServerConfig,
        router: Arc<ToolRouter>,
        observer: crate::observability::CallObserver,
    ) -> Self {
        install_schematic_editor_owners();
        let config = config.normalized();
        let ctx = ToolContext {
            config,
            router,
            observer,
            jlcpcb_cache: QueryCache::default(),
            board_session: board_session::BoardSessionMemory::default(),
            config_resolution: crate::config_resolution::ConfigResolution::unavailable(),
            guidance: std::sync::OnceLock::new(),
            ipc_rediscovery: std::sync::atomic::AtomicBool::new(false),
            ipc_probe_backoff: std::sync::Mutex::new(IpcProbeBackoff::default()),
            selected_ipc_endpoint: std::sync::Mutex::new(None),
            opening_board: tokio::sync::Mutex::new(()),
            #[cfg(all(any(test, feature = "test-support"), unix))]
            ipc_kicad_dir_override: std::sync::Mutex::new(None),
            failure_capture: std::sync::OnceLock::new(),
            extensions: std::sync::RwLock::new(std::collections::HashMap::new()),
        };
        if let Some(hook) = ctx.router.services().reporting_hook {
            let _ = ctx.failure_capture.set(hook(&ctx));
        }
        ctx
    }

    pub(crate) fn issue_reporting_hook(&self) -> Option<Arc<dyn crate::hooks::IssueReportingHook>> {
        self.failure_capture.get().cloned()
    }

    /// Re-detect KiCad's socket on each IPC call (see `ipc_rediscovery`).
    pub fn enable_ipc_rediscovery(&self) {
        self.ipc_rediscovery
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn ipc_endpoint(&self) -> IpcEndpoint {
        self.ipc_endpoint_with_origin().0
    }

    pub fn ipc_endpoint_with_origin(&self) -> (IpcEndpoint, IpcEndpointOrigin) {
        self.resolve_ipc_endpoint().decided
    }

    fn resolve_ipc_endpoint(&self) -> IpcResolution {
        let mut candidates = Vec::new();
        let decided =
            endpoint_and_origin_for(self.rediscovers_ipc(), &self.config.ipc_address, || {
                let mut backoff = self
                    .ipc_probe_backoff
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                candidates = self.ipc_candidates();
                backoff.resolve(std::time::Instant::now, &candidates, || {
                    copperpour_ipc::socket::detect_candidate_endpoints(&candidates)
                })
            });
        let mut selected = self
            .selected_ipc_endpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        with_selection(&mut selected, decided, || candidates)
    }

    /// Attach the startup configuration decision.
    pub fn with_config_resolution(
        mut self,
        resolution: crate::config_resolution::ConfigResolution,
    ) -> Self {
        self.config_resolution = resolution;
        self
    }
}

/// Shared implementation methods for host and tool modules. Keep these out of
/// the inherent method set of core's public `ToolContext`.
pub trait ContextInternals {
    /// Look up a typed extension previously stored on this context.
    fn extension<T: Send + Sync + 'static>(&self) -> Option<Arc<T>>;
    /// Store or replace a typed extension, dropping the old value after unlocking.
    fn set_extension<T: Send + Sync + 'static>(&self, value: Arc<T>);
    fn get_or_init_extension<T: Default + Send + Sync + 'static>(&self) -> Arc<T> {
        self.get_or_init_extension_with(T::default)
    }
    /// Compute the candidate outside the map lock. The first stored value wins.
    fn get_or_init_extension_with<T: Send + Sync + 'static>(
        &self,
        init: impl FnOnce() -> T,
    ) -> Arc<T>;
    #[cfg(all(any(test, feature = "test-support"), unix))]
    fn set_ipc_kicad_dir_for_test(&self, dir: std::path::PathBuf);
    fn diagnostic_ipc_endpoint(&self) -> (IpcEndpoint, IpcEndpointOrigin);
    fn ipc_candidates(&self) -> Vec<String>;
    /// Clear any active ping backoff, e.g. after launching KiCad (#32).
    fn reset_ipc_probe_backoff(&self);
    /// Whether the endpoint is looked for on each call, rather than configured.
    fn rediscovers_ipc(&self) -> bool;
    /// Let `address` decide between several qualifying sockets for later calls.
    fn select_ipc_endpoint(&self, address: String);
    fn forget_ipc_selection(&self, address: &str);
}

impl ContextInternals for ToolContext {
    fn extension<T: Send + Sync + 'static>(&self) -> Option<Arc<T>> {
        let map = self
            .extensions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.get(&std::any::TypeId::of::<T>())
            .and_then(|value| Arc::clone(value).downcast::<T>().ok())
    }

    fn set_extension<T: Send + Sync + 'static>(&self, value: Arc<T>) {
        let previous = {
            let mut map = self
                .extensions
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.insert(std::any::TypeId::of::<T>(), value)
        };
        drop(previous);
    }

    fn get_or_init_extension_with<T: Send + Sync + 'static>(
        &self,
        init: impl FnOnce() -> T,
    ) -> Arc<T> {
        if let Some(existing) = self.extension::<T>() {
            return existing;
        }
        let candidate: Arc<dyn std::any::Any + Send + Sync> = Arc::new(init());
        let (stored, discarded) = {
            let mut map = self
                .extensions
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match map.entry(std::any::TypeId::of::<T>()) {
                std::collections::hash_map::Entry::Occupied(entry) => {
                    (Arc::clone(entry.get()), Some(candidate))
                }
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let stored = Arc::clone(&candidate);
                    entry.insert(candidate);
                    (stored, None)
                }
            }
        };
        drop(discarded);
        stored
            .downcast::<T>()
            .expect("TypeId key matches stored concrete type")
    }

    #[cfg(all(any(test, feature = "test-support"), unix))]
    fn set_ipc_kicad_dir_for_test(&self, dir: std::path::PathBuf) {
        *self
            .ipc_kicad_dir_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir);
    }

    fn diagnostic_ipc_endpoint(&self) -> (IpcEndpoint, IpcEndpointOrigin) {
        let mut candidates = Vec::new();
        let decided =
            endpoint_and_origin_for(self.rediscovers_ipc(), &self.config.ipc_address, || {
                candidates = self.ipc_candidates();
                self.ipc_probe_backoff
                    .try_lock()
                    .ok()
                    .and_then(|state| state.recent_outcome(&candidates))
                    .unwrap_or_else(|| {
                        copperpour_ipc::socket::unprobed_candidate_endpoint(&candidates)
                    })
            });
        let mut selected = self
            .selected_ipc_endpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        with_selection(&mut selected, decided, || candidates).decided
    }

    fn ipc_candidates(&self) -> Vec<String> {
        #[cfg(all(any(test, feature = "test-support"), unix))]
        if let Some(dir) = self
            .ipc_kicad_dir_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return copperpour_ipc::socket::candidate_endpoints_in(&dir);
        }
        copperpour_ipc::candidate_endpoints()
    }

    fn reset_ipc_probe_backoff(&self) {
        self.ipc_probe_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();
    }

    fn rediscovers_ipc(&self) -> bool {
        self.ipc_rediscovery
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn select_ipc_endpoint(&self, address: String) {
        if self.rediscovers_ipc() {
            {
                *self
                    .selected_ipc_endpoint
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(address);
            }
            self.reset_ipc_probe_backoff();
        }
    }

    fn forget_ipc_selection(&self, address: &str) {
        let mut selected = self
            .selected_ipc_endpoint
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if selected.as_deref() == Some(address) {
            *selected = None;
        }
    }
}

// ─── QueryCache ───────────────────────────────────────────────────────────────

/// A small in-memory, TTL-based cache for repeated read-only query results
/// (JSON values keyed by a caller-constructed string). One instance lives on
/// `ToolContext` for the life of the server, shared across all tool calls.
pub struct QueryCache {
    ttl: std::time::Duration,
    entries: std::sync::Mutex<std::collections::HashMap<String, (Value, std::time::Instant)>>,
}

impl QueryCache {
    pub fn new(ttl: std::time::Duration) -> Self {
        QueryCache {
            ttl,
            entries: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Returns a cached value for `key` if present and not yet expired.
    pub fn get(&self, key: &str) -> Option<Value> {
        let entries = self.entries.lock().unwrap();
        entries.get(key).and_then(|(value, inserted_at)| {
            if inserted_at.elapsed() < self.ttl {
                Some(value.clone())
            } else {
                None
            }
        })
    }

    /// Stores `value` under `key`, overwriting any existing (possibly expired) entry.
    pub fn put(&self, key: String, value: Value) {
        let mut entries = self.entries.lock().unwrap();
        entries.insert(key, (value, std::time::Instant::now()));
    }
}

impl Default for QueryCache {
    /// 5-minute TTL — long enough to skip redundant re-queries within a single
    /// design session, short enough that a `download_jlcpcb_database` refresh
    /// is reflected without needing an explicit cache-invalidation hook.
    fn default() -> Self {
        QueryCache::new(std::time::Duration::from_secs(300))
    }
}

// ─── ServerConfig ─────────────────────────────────────────────────────────────

/// Subset of the server configuration relevant to tool execution.
/// This is the config that flows from `copperpour::Config` into the core crate.
#[derive(Debug, Clone, Default)]
pub struct ServerConfig {
    pub kicad_cli: String,
    pub kicad_binary: String,
    pub ipc_address: String,
    pub project_dir: Option<std::path::PathBuf>,
    pub jlcpcb_db_path: Option<std::path::PathBuf>,
    /// Auto-load a tool's toolset on call instead of returning
    /// `toolset_not_loaded`. Off by default (see `copperpour::Config::auto_load_toolsets`).
    pub auto_load_toolsets: bool,
    /// Pre-load every toolset at startup so the first `tools/list` is
    /// complete. Off by default (see `copperpour::Config::eager_toolsets`).
    pub eager_toolsets: bool,
}

impl ServerConfig {
    /// A blank database setting means "use the platform default", including
    /// settings saved by the plugin. Preserve nonblank paths byte-for-byte.
    fn normalized(mut self) -> Self {
        if self
            .jlcpcb_db_path
            .as_ref()
            .is_some_and(|path| path.to_str().is_some_and(|value| value.trim().is_empty()))
        {
            self.jlcpcb_db_path = None;
        }
        self
    }
}

/// Serialises tests that set `KICAD*_DIR`. Those are process-wide and read at
/// call time by `find_kicad_library_dirs`, so two such tests running
/// concurrently see each other's directories.
#[cfg(any(test, feature = "test-support"))]
pub static KICAD_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// `(lib_id, reference, instance references)` of every symbol, sorted.
#[cfg(any(test, feature = "test-support"))]
pub fn placed_references(path: &std::path::Path) -> Vec<(String, String, Vec<String>)> {
    let sch = copperpour_schematic_editor::Schematic::load(path).unwrap();
    let mut refs: Vec<_> = sch
        .symbols
        .iter()
        .map(|symbol| {
            (
                symbol.lib_id.clone(),
                symbol.reference().unwrap_or_default().to_string(),
                symbol
                    .instances()
                    .into_iter()
                    .filter_map(|instance| instance.reference)
                    .collect(),
            )
        })
        .collect();
    refs.sort();
    refs
}

#[cfg(test)]
mod query_cache_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn miss_on_unknown_key() {
        let cache = QueryCache::new(std::time::Duration::from_secs(60));
        assert!(cache.get("nope").is_none());
    }

    #[test]
    fn put_then_get_roundtrips() {
        let cache = QueryCache::new(std::time::Duration::from_secs(60));
        cache.put("key".to_string(), json!({ "count": 3 }));
        assert_eq!(cache.get("key"), Some(json!({ "count": 3 })));
    }

    #[test]
    fn entry_expires_after_ttl() {
        let cache = QueryCache::new(std::time::Duration::from_millis(10));
        cache.put("key".to_string(), json!("value"));
        assert_eq!(cache.get("key"), Some(json!("value")));
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(cache.get("key").is_none());
    }

    #[test]
    fn put_overwrites_existing_entry() {
        let cache = QueryCache::new(std::time::Duration::from_secs(60));
        cache.put("key".to_string(), json!("first"));
        cache.put("key".to_string(), json!("second"));
        assert_eq!(cache.get("key"), Some(json!("second")));
    }
}

// ─── Helper macro for defining tools ─────────────────────────────────────────

/// Shorthand for building a ToolDef with a typed async handler function.
///
/// Usage:
/// ```rust,ignore
/// tool!(
///     "tool_name",
///     "Description of what it does.",
///     json_schema,        // serde_json::Value
///     |args, ctx| async move {
///         // handler body
///         Ok(CallToolResult::text("done"))
///     }
/// )
/// ```
#[macro_export]
macro_rules! tool {
    ($name:expr, $desc:expr, $schema:expr, $handler:expr) => {{
        let h: $crate::tools::ToolHandlerFn = std::sync::Arc::new(move |args, ctx| {
            let args = args.clone();
            let ctx = ctx.clone();
            Box::pin(async move { ($handler)(&args, &*ctx).await })
        });
        $crate::tools::ToolDef::new($name, $desc, $schema, h)
    }};
}

pub fn compile_input_validator(name: &str, input_schema: &Value) -> Arc<jsonschema::Validator> {
    Arc::new(
        jsonschema::draft202012::new(input_schema)
            .unwrap_or_else(|error| panic!("invalid input schema for tool '{name}': {error}")),
    )
}

// ─── IPC helpers ──────────────────────────────────────────────────────────────

/// Initial and maximum delay before re-pinging several candidates (#32).
const INITIAL_IPC_REPROBE_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);
pub const MAX_IPC_REPROBE_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);

/// Bounded exponential backoff for the pings of IPC rediscovery on
/// [`ToolContext`].
///
/// Only sets of several candidates require Ping. Reuse their routing result
/// for 250 ms, increasing the delay up to 2 s on repeated ambiguity. A changed
/// set probes at once. This does not cache open-document evidence.
#[derive(Debug, Default)]
pub struct IpcProbeBackoff {
    pub consecutive_misses: u32,
    /// The candidate set, its last routing outcome and its next probe time.
    pub last_probe: Option<(
        Vec<String>,
        copperpour_ipc::IpcDetection,
        std::time::Instant,
    )>,
}

impl IpcProbeBackoff {
    pub fn resolve(
        &mut self,
        now: impl Fn() -> std::time::Instant,
        candidates: &[String],
        detect: impl FnOnce() -> copperpour_ipc::IpcDetection,
    ) -> copperpour_ipc::IpcDetection {
        let same_set = match &self.last_probe {
            Some((set, outcome, until)) if set.as_slice() == candidates => {
                if now() < *until {
                    return outcome.clone();
                }
                true
            }
            _ => false,
        };
        if candidates.len() < 2 {
            self.reset();
            return detect();
        }
        if !same_set {
            self.consecutive_misses = 0;
        }
        let outcome = detect();
        let delay = if matches!(outcome, copperpour_ipc::IpcDetection::Ambiguous(_)) {
            let shift = self.consecutive_misses.min(4);
            let delay = INITIAL_IPC_REPROBE_BACKOFF
                .saturating_mul(1u32 << shift)
                .min(MAX_IPC_REPROBE_BACKOFF);
            self.consecutive_misses = self.consecutive_misses.saturating_add(1);
            delay
        } else if matches!(outcome, copperpour_ipc::IpcDetection::Found(_)) {
            self.consecutive_misses = 0;
            INITIAL_IPC_REPROBE_BACKOFF
        } else {
            self.reset();
            return outcome;
        };
        self.last_probe = Some((candidates.to_vec(), outcome.clone(), now() + delay));
        outcome
    }

    fn recent_outcome(&self, candidates: &[String]) -> Option<copperpour_ipc::IpcDetection> {
        let (previous, outcome, until) = self.last_probe.as_ref()?;
        (previous == candidates && std::time::Instant::now() < *until).then(|| outcome.clone())
    }

    pub fn reset(&mut self) {
        self.consecutive_misses = 0;
        self.last_probe = None;
    }
}

/// The KiCad IPC endpoint one tool call uses, from [`ToolContext::ipc_endpoint`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcEndpoint {
    /// Dial this address. Empty means none is configured or detected; the
    /// client then reports `not_configured`.
    Address(String),
    /// Several sockets qualify and not exactly one answered a Ping (#374).
    /// No address: every request is refused as not configured, naming these.
    Ambiguous(Vec<String>),
}

impl IpcEndpoint {
    /// The client for this endpoint. An ambiguous one dials nothing.
    pub fn client(&self) -> copperpour_ipc::KiCadIpcClient {
        match self {
            IpcEndpoint::Address(address) => copperpour_ipc::KiCadIpcClient::new(address.clone()),
            IpcEndpoint::Ambiguous(candidates) => {
                copperpour_ipc::KiCadIpcClient::ambiguous(candidates.clone())
            }
        }
    }

    /// The address to report: empty when there is none to dial.
    pub fn address(&self) -> &str {
        match self {
            IpcEndpoint::Address(address) => address,
            IpcEndpoint::Ambiguous(_) => "",
        }
    }

    /// Why no request can be sent, when that is known without sending one.
    pub fn unavailable_reason(&self) -> Option<String> {
        match self {
            IpcEndpoint::Address(address) if address.is_empty() => {
                Some("no KiCad IPC endpoint is configured".to_string())
            }
            IpcEndpoint::Address(_) => None,
            IpcEndpoint::Ambiguous(candidates) => Some(
                copperpour_ipc::client::ambiguous_endpoint_message(candidates),
            ),
        }
    }
}

/// Where the endpoint of [`ToolContext::ipc_endpoint_with_origin`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcEndpointOrigin {
    /// The address resolved at startup: configured, `KICAD_API_SOCKET`, or
    /// detected then and not replaced since.
    Startup,
    /// Detection on this call: one socket found, or several that could not
    /// be told apart.
    DetectedNow,
    /// Several sockets qualify, and `open_board` found its board on this one.
    Selected,
}

pub struct IpcResolution {
    pub decided: (IpcEndpoint, IpcEndpointOrigin),
    pub alternatives: Vec<String>,
    pub selected: Option<String>,
}

/// Detection's `decided` endpoint, with the one `open_board` selected
/// deciding between several that qualify when it is among them. Detection
/// that settles on one socket is kept for this call, as it would be without a
/// selection. The selection is forgotten once it is no longer a `candidates`
/// socket, as an exited editor's `api-<pid>.sock` stops being one; a busy
/// editor that missed one Ping keeps it.
pub fn with_selection(
    selected: &mut Option<String>,
    decided: (IpcEndpoint, IpcEndpointOrigin),
    candidates: impl FnOnce() -> Vec<String>,
) -> IpcResolution {
    let listed = match &decided {
        (IpcEndpoint::Ambiguous(candidates), _) => candidates.clone(),
        (IpcEndpoint::Address(_), IpcEndpointOrigin::DetectedNow) => candidates(),
        _ if selected.is_some() => candidates(),
        _ => Vec::new(),
    };
    if selected
        .as_ref()
        .is_some_and(|address| !listed.contains(address))
    {
        *selected = None;
    }
    let decided = match (&decided.0, selected.as_ref()) {
        (IpcEndpoint::Ambiguous(_), Some(address)) => (
            IpcEndpoint::Address(address.clone()),
            IpcEndpointOrigin::Selected,
        ),
        _ => decided,
    };
    let alternatives = match &decided {
        (
            IpcEndpoint::Address(chosen),
            IpcEndpointOrigin::Selected | IpcEndpointOrigin::DetectedNow,
        ) => listed
            .into_iter()
            .filter(|address| address != chosen)
            .collect(),
        _ => Vec::new(),
    };
    IpcResolution {
        selected: selected.clone(),
        decided,
        alternatives,
    }
}

/// [`ToolContext::ipc_endpoint`]'s decision and where it came from, with
/// detection supplied so a test can state its outcome. Detection runs only
/// with rediscovery on. A report of the endpoint uses this too, so it is the
/// same decision the calls make.
pub fn endpoint_and_origin_for(
    rediscovery: bool,
    startup: &str,
    detect: impl FnOnce() -> copperpour_ipc::IpcDetection,
) -> (IpcEndpoint, IpcEndpointOrigin) {
    let startup_address = || {
        (
            IpcEndpoint::Address(startup.to_string()),
            IpcEndpointOrigin::Startup,
        )
    };
    if !rediscovery {
        return startup_address();
    }
    match detect() {
        copperpour_ipc::IpcDetection::Found(address) => (
            IpcEndpoint::Address(address),
            IpcEndpointOrigin::DetectedNow,
        ),
        copperpour_ipc::IpcDetection::Ambiguous(candidates) => (
            IpcEndpoint::Ambiguous(candidates),
            IpcEndpointOrigin::DetectedNow,
        ),
        copperpour_ipc::IpcDetection::NotFound => startup_address(),
    }
}

/// Run `f` against KiCad's IPC API, classifying a failure as
/// transport-unreachable vs KiCad-rejected via [`copperpour_ipc::IpcFailure`].
///
/// This is the typed gate for the file-editing fallback — never a text match
/// on the error message — and it is shared rather than copied per toolset:
/// this is the one decision (is it safe to edit a board file behind a live
/// KiCad?) whose copies must not drift, as the per-toolset `with_ipc` helpers
/// this and `with_ipc` replaced had.
pub async fn with_ipc_classified<T, F>(
    endpoint: IpcEndpoint,
    f: F,
) -> anyhow::Result<Result<T, copperpour_ipc::IpcFailure>>
where
    T: Send + 'static,
    F: FnOnce(&copperpour_ipc::client::KiCadIpcClient) -> anyhow::Result<T> + Send + 'static,
{
    let (result, reset) = tokio::task::spawn_blocking(move || {
        let client = endpoint.client();
        let result =
            f(&client).inspect_err(|error| warn_if_ipc_unreachable(endpoint.address(), error));
        (result, client.take_settings_reset())
    })
    .await
    .map_err(|e| anyhow::anyhow!("Thread error: {e}"))?;
    crate::mcp::handler::note_settings_reset(reset);
    Ok(result.map_err(classify_ipc_error))
}

/// Keep unexpected replies and unconfirmed commits reportable without claiming a safe refusal.
/// Apply the capture policy on the serving task, not its blocking worker.
pub fn classify_ipc_error(error: anyhow::Error) -> copperpour_ipc::IpcFailure {
    if error.is::<copperpour_ipc::client::UnexpectedCommitReply>()
        || error.is::<copperpour_ipc::client::UnconfirmedCommit>()
    {
        crate::mcp::handler::ToolFailureCapture::ReportUncertain.apply_to_current_call();
    }
    copperpour_ipc::IpcFailure::from_error(error)
}

/// Unknown is not a rejection or evidence of no mutation. Never advise a blind retry.
pub fn ipc_recovered_result(message: &str) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::IpcBatchRecovered {
            board_state: "unchanged".into(),
            drop_confirmed: true,
            retry_safe: false,
            reason: message.into(),
        },
        format!(
            "{message}. The apply was aborted, not published. Run a fresh dry run before deciding whether to apply again; no automatic retry or file fallback was attempted."
        ),
        ipc_recovery::for_ipc_batch_recovered(message),
    )
}

/// The statuses KiCad answers before it handles a command at all: `AS_BUSY`
/// while a modal dialog, an interactive tool or a zone refill holds the
/// editor, `AS_NOT_READY` while KiCad starts.
pub const UNREADY_STATUSES: [&str; 2] = ["AS_BUSY", "AS_NOT_READY"];

/// Why KiCad cannot take requests, and what the caller does about it, for one
/// of [`UNREADY_STATUSES`].
pub fn unready(status: &str) -> (&'static str, &'static str) {
    if status == "AS_BUSY" {
        (
            "KiCad is busy",
            "Finish the dialog, tool or zone fill that holds it, then retry.",
        )
    } else {
        (
            "KiCad is not ready",
            "Wait until it has started, closing any startup dialog, then retry.",
        )
    }
}

/// The refusal's reason when KiCad answered `status`, one of
/// [`UNREADY_STATUSES`], with `message` before the call had any change
/// accepted. [`copperpour_ipc::IpcFailure::from_error`] reports one after an
/// accepted change as uncertain instead, so a rejection with such a status
/// applied nothing (#1282).
pub fn unready_reason(status: &str, message: &str) -> String {
    let (cause, advice) = unready(status);
    format!("{cause} ({status}), so nothing was applied: {message}. {advice}")
}

/// KiCad's status and message when `failure` is KiCad answering one of
/// [`UNREADY_STATUSES`] before the call had any change accepted, directly or
/// under a check Copperpour could not complete.
pub fn unready_status(failure: &copperpour_ipc::IpcFailure) -> Option<(&str, &str)> {
    let (status, message) = match failure {
        copperpour_ipc::IpcFailure::Rejected {
            message,
            status: Some(status),
        } => (status, message),
        copperpour_ipc::IpcFailure::Preflight(refusal) => {
            (refusal.kicad_status.as_ref()?, &refusal.reason)
        }
        _ => return None,
    };
    UNREADY_STATUSES
        .contains(&status.as_str())
        .then_some((status.as_str(), message.as_str()))
}

/// `plan_blocked` for `operation` with [`unready_reason`]'s reason.
pub fn ipc_unready_result(operation: &str, status: &str, message: &str) -> CallToolResult {
    let reason = unready_reason(status, message);
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons: vec![reason.clone()],
        },
        reason,
        ipc_recovery::for_unready(status, message),
    )
}

/// The result for an IPC failure, classified from the typed [`IpcFailure`]
/// without matching message text: unreachable transports report the actual
/// [`UnreachableReason`](copperpour_ipc::UnreachableReason) and recovery steps.
pub fn ipc_failure_result(failure: copperpour_ipc::IpcFailure) -> CallToolResult {
    if let Some((status, message)) = unready_status(&failure) {
        // The caller's tool is not known here.
        return ipc_unready_result("live_board_request", status, message);
    }
    match failure {
        copperpour_ipc::IpcFailure::Unreachable {
            reason,
            message,
            candidates,
        } => {
            let recovery = ipc_recovery::for_unreachable(reason, None, &candidates, &message);
            let summary = ipc_recovery::unreachable_summary(reason, &candidates, &message);
            CallToolResult::error_kind_with_recovery(
                crate::mcp::error::ToolErrorKind::EditorUnavailable {
                    editor: "pcb".to_string(),
                    reason: message,
                },
                summary,
                recovery,
            )
        }
        copperpour_ipc::IpcFailure::Target { error, .. } => ipc_target_error_result(&error),
        failure @ copperpour_ipc::IpcFailure::ItemRejected {
            rollback: copperpour_ipc::client::ItemRejectionRollback::Unconfirmed,
            ..
        } => ipc_uncertain_result_with_recovery(
            failure.message(),
            ipc_recovery::for_ipc_failure(&failure),
        ),
        failure @ (copperpour_ipc::IpcFailure::ItemRejected { .. }
        | copperpour_ipc::IpcFailure::Rejected { .. }
        | copperpour_ipc::IpcFailure::Preflight(_)) => {
            let message = failure.message().to_owned();
            let recovery = ipc_recovery::for_ipc_failure(&failure);
            CallToolResult::error_kind_with_recovery(
                crate::mcp::error::ToolErrorKind::HandlerError {
                    reason: message.clone(),
                },
                message,
                recovery,
            )
        }
        copperpour_ipc::IpcFailure::Recovered(message) => ipc_recovered_result(&message),
        copperpour_ipc::IpcFailure::Uncertain(message) => ipc_uncertain_result(&message),
    }
}

/// `editor_unavailable` with recovery, for a caller that reported every
/// non-target failure under that kind before recovery guidance existed: #525
/// keeps existing kinds.
pub fn editor_unavailable_with_recovery(
    failure: &copperpour_ipc::IpcFailure,
    message: String,
) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::EditorUnavailable {
            editor: "pcb".to_string(),
            reason: failure.message().to_string(),
        },
        message,
        ipc_recovery::for_ipc_failure(failure),
    )
}

pub fn ipc_unserved_result(absence: BoardEditorAbsence, message: &str) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::EditorUnavailable {
            editor: "pcb".to_string(),
            reason: message.to_string(),
        },
        format!(
            "KiCad is running but {} ({message}). The board file was not modified.",
            absence.observed()
        ),
        ipc_recovery::for_board_editor_absence(absence, message),
    )
}

pub fn ipc_uncertain_result(message: &str) -> CallToolResult {
    ipc_uncertain_result_with_recovery(message, ipc_recovery::for_ipc_outcome_unknown(message))
}

pub fn ipc_uncertain_result_with_recovery(
    message: &str,
    recovery: crate::mcp::error::RecoveryGuidance,
) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::IpcOutcomeUnknown {
            board_state: "unknown".to_string(),
            retry_safe: false,
            reason: message.to_string(),
        },
        format!(
            "{message}. Do not repeat the mutation or edit the saved file. Inspect the requested live board and reconcile any applied work before retrying. Automatic recovery has not been established."
        ),
        recovery,
    )
}

/// Whether a board-targeted call reached the board at all.
pub enum BoardBinding<T> {
    /// KiCad named one document for the requested board, and `f` ran.
    Bound(T),
    /// KiCad answered without ever naming a board document, so nothing was
    /// identified and `f` never ran. `absence` says which of the two answers
    /// that was, because they support different statements about KiCad.
    Unserved {
        absence: BoardEditorAbsence,
        message: String,
    },
}

/// Why KiCad answered a board-targeted call without naming a board.
///
/// Both leave Copperpour with no live board, and both are answers rather than
/// transport failures — but only one of them says anything about KiCad's
/// editors, and the disclosure a caller reads must not claim more than the
/// status code carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardEditorAbsence {
    /// `AS_UNHANDLED`: no handler for board documents is registered at this
    /// endpoint. This is what the project manager looks like with no PCB
    /// editor open — a state with no editor whose unsaved work could be at
    /// stake.
    NoPcbEditor,
    /// `AS_UNIMPLEMENTED`: this build does not implement the command that
    /// names open documents. Whether a PCB editor is behind the endpoint was
    /// never established, so nothing may be claimed about one.
    OpenDocumentsUnimplemented,
}

impl BoardEditorAbsence {
    /// The machine-readable reason code a saved-file answer discloses. Part of
    /// the closed `source_evidence.reason` vocabulary a client matches on.
    pub fn reason_code(self) -> &'static str {
        match self {
            Self::NoPcbEditor => "no_pcb_editor_at_endpoint",
            Self::OpenDocumentsUnimplemented => "open_documents_unimplemented_at_endpoint",
        }
    }

    /// What KiCad actually said, in prose, as the clause following "KiCad is
    /// running but …". It states only what the status code carries: an
    /// unimplemented command is not evidence that no editor is open.
    pub fn observed(self) -> &'static str {
        match self {
            Self::NoPcbEditor => "reports no PCB editor at this endpoint",
            Self::OpenDocumentsUnimplemented => {
                "does not implement the command that names its open documents, so whether a PCB \
                 editor holds this board was never established"
            }
        }
    }

    /// Classify the status KiCad answered with, or `None` when the refusal
    /// says nothing about whether documents can be named here.
    fn from_error(error: &anyhow::Error) -> Option<Self> {
        let status = copperpour_ipc::ApiStatusError::from_error(error)?;
        let code =
            |code: copperpour_ipc::proto::kiapi::common::ApiStatusCode| status.code == code as i32;
        if code(copperpour_ipc::proto::kiapi::common::ApiStatusCode::AsUnhandled) {
            Some(Self::NoPcbEditor)
        } else if code(copperpour_ipc::proto::kiapi::common::ApiStatusCode::AsUnimplemented) {
            Some(Self::OpenDocumentsUnimplemented)
        } else {
            None
        }
    }
}

pub struct BoundCandidate {
    pub address: String,
    client: copperpour_ipc::client::KiCadIpcClient,
    document: copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
}

pub enum AmbiguousBoardResolution {
    Unique(Box<BoundCandidate>),
    MultipleHolders(Vec<String>),
    NoHolder(Option<anyhow::Error>),
    Duplicate(anyhow::Error),
    Malformed(String, anyhow::Error),
    Unresolved,
}

enum CandidateBoardProbe {
    Holds(Box<BoundCandidate>),
    DoesNotHold(anyhow::Error),
    Duplicate(anyhow::Error),
    Malformed(anyhow::Error),
    Undecided,
}

/// When endpoint discovery left several candidates (`Ambiguous`), probe each in
/// parallel for `requested`: if exactly one holds it and every other candidate
/// explicitly proves it does not (wrong board, no open boards, `AS_UNHANDLED`,
/// or no listener), bind that holder. Two holders refuse as `AmbiguousDocument`;
/// any undecided candidate keeps the ambiguous refusal rather than guessing,
/// and a malformed reply is reported as a failure instead.
pub async fn resolve_ambiguous_board_endpoint(
    candidates: &[String],
    requested: &std::path::Path,
    preferred: Option<&str>,
    memory: &board_session::BoardSessionMemory,
) -> anyhow::Result<AmbiguousBoardResolution> {
    let mut probes = tokio::task::JoinSet::new();
    for (index, address) in candidates.iter().cloned().enumerate() {
        let board = requested.to_path_buf();
        let memory = memory.clone();
        probes.spawn_blocking(move || {
            let client = copperpour_ipc::client::KiCadIpcClient::new(address.clone());
            let outcome = match client.find_open_board(&board) {
                Ok(document) => {
                    memory.observe_live(&board);
                    CandidateBoardProbe::Holds(Box::new(BoundCandidate {
                        address,
                        client,
                        document,
                    }))
                }
                Err(error) if is_duplicate_board(&error) => {
                    memory.observe_live(&board);
                    CandidateBoardProbe::Duplicate(error)
                }
                Err(error) if candidate_does_not_hold_board(&error) => {
                    CandidateBoardProbe::DoesNotHold(error)
                }
                Err(error) if error.is::<copperpour_ipc::MalformedReply>() => {
                    CandidateBoardProbe::Malformed(error)
                }
                Err(_) => CandidateBoardProbe::Undecided,
            };
            (index, outcome)
        });
    }

    let mut ordered: Vec<Option<CandidateBoardProbe>> =
        (0..candidates.len()).map(|_| None).collect();
    while let Some(joined) = probes.join_next().await {
        match joined {
            Ok((index, outcome)) => ordered[index] = Some(outcome),
            Err(_) => return Ok(AmbiguousBoardResolution::Unresolved),
        }
    }

    let mut holders = Vec::new();
    let mut undecided = false;
    let mut malformed = None;
    let mut evidence = None;
    for (address, slot) in candidates.iter().zip(ordered) {
        match slot {
            Some(CandidateBoardProbe::Holds(bound)) => holders.push(bound),
            Some(CandidateBoardProbe::Malformed(error)) => {
                malformed.get_or_insert((address.clone(), error));
            }
            Some(CandidateBoardProbe::DoesNotHold(error)) => {
                let is_preferred = preferred == Some(address.as_str());
                let rank = (board_absence_rank(&error), is_preferred);
                if (rank.0 != 0 || is_preferred)
                    && evidence.as_ref().is_none_or(|(best, _)| rank > *best)
                {
                    evidence = Some((rank, error));
                }
            }
            Some(CandidateBoardProbe::Duplicate(error)) => {
                return Ok(AmbiguousBoardResolution::Duplicate(error));
            }
            Some(CandidateBoardProbe::Undecided) | None => undecided = true,
        }
    }

    if holders.len() > 1 {
        let addresses = holders.into_iter().map(|bound| bound.address).collect();
        Ok(AmbiguousBoardResolution::MultipleHolders(addresses))
    } else if let Some((address, error)) = malformed {
        Ok(AmbiguousBoardResolution::Malformed(address, error))
    } else if !undecided && holders.len() == 1 {
        Ok(AmbiguousBoardResolution::Unique(holders.pop().unwrap()))
    } else if undecided {
        Ok(AmbiguousBoardResolution::Unresolved)
    } else {
        Ok(AmbiguousBoardResolution::NoHolder(
            evidence.map(|(_, error)| error),
        ))
    }
}

/// A PCB document answer is stronger than a manager's reply or a dead route.
fn board_absence_rank(error: &anyhow::Error) -> u8 {
    if error.is::<copperpour_ipc::BoardTargetError>() {
        2
    } else if BoardEditorAbsence::from_error(error) == Some(BoardEditorAbsence::NoPcbEditor) {
        1
    } else {
        0
    }
}

fn is_duplicate_board(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<copperpour_ipc::BoardTargetError>(),
        Some(copperpour_ipc::BoardTargetError::AmbiguousDocument { .. })
    )
}

fn candidate_does_not_hold_board(error: &anyhow::Error) -> bool {
    BoardEditorAbsence::from_error(error) == Some(BoardEditorAbsence::NoPcbEditor)
        || error
            .downcast_ref::<copperpour_ipc::BoardTargetError>()
            .is_some_and(copperpour_ipc::BoardTargetError::proves_not_open)
        || copperpour_ipc::unreachable_reason(error)
            == Some(copperpour_ipc::UnreachableReason::NoListener)
}

/// A candidate endpoint whose reply was malformed is neither evidence about
/// the board nor an expected refusal, so it propagates as an error, which
/// dispatch serves as a reportable `handler_error`. The chain keeps the typed
/// [`copperpour_ipc::MalformedReply`] but not the unknown outcome above it:
/// the query was a read, so there is no mutation to reconcile.
fn malformed_candidate_reply(
    requested: &std::path::Path,
    address: &str,
    error: &anyhow::Error,
) -> anyhow::Error {
    let detail = error
        .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
        .map_or_else(|| error.to_string(), |unknown| unknown.read_failure());
    anyhow::Error::new(copperpour_ipc::MalformedReply).context(format!(
        "No edits were sent and the board file was not modified: KiCad IPC endpoint {} sent \
         a malformed reply while Copperpour looked for the editor holding '{}' ({detail})",
        copperpour_ipc::redact_endpoint(address),
        copperpour_sexp::paths::display_path(requested),
    ))
}

/// The `handler_error` dispatch serves for [`malformed_candidate_reply`]'s
/// error, for a tool that wraps its own failures in an `outcome`.
pub fn malformed_reply_result(message: &str) -> CallToolResult {
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::HandlerError {
            reason: message.to_string(),
        },
        format!("Tool error: {message}"),
    )
}

fn unresolved_board_candidates(
    requested: &std::path::Path,
    candidates: &[String],
    detail: Option<&anyhow::Error>,
) -> copperpour_ipc::IpcFailure {
    if let Some((detail, reason)) =
        detail.and_then(|error| copperpour_ipc::unreachable_reason(error).map(|r| (error, r)))
    {
        let message = format!("{detail:#}");
        return copperpour_ipc::IpcFailure::Target {
            error: copperpour_ipc::BoardTargetError::UnresolvedTransport {
                reason,
                message: message.clone(),
            },
            message,
        };
    }
    let endpoints = candidates
        .iter()
        .map(|address| copperpour_ipc::redact_endpoint(address))
        .collect::<Vec<_>>()
        .join(", ");
    let mut reasons = vec![format!(
        "Could not determine which KiCad editor holds this board. Check these endpoints: \
         {endpoints}."
    )];
    if let Some(error) = detail {
        reasons.push(format!("{error:#}"));
    }
    let error = copperpour_ipc::BoardTargetError::UnresolvedDocumentIdentities {
        requested: copperpour_sexp::paths::display_path(requested),
        reasons,
    };
    let message = error.to_string();
    copperpour_ipc::IpcFailure::Target { error, message }
}

/// Run a board-targeted IPC call and remember the requested board as soon as
/// KiCad positively identifies it. Observation happens before `f`, so a later
/// command rejection, timeout, or editor crash cannot make the next file
/// fallback treat this board as never having been live.
///
/// `f` receives the document KiCad resolved rather than leaving it to ask
/// again. Targeting is the whole point of this helper, and a closure that
/// re-derives its own document pays a second `GetOpenDocuments` for the
/// privilege. So does a `KiCadIpcClient` method with no document argument:
/// it asks again, then reselects the bound board or fails with
/// `StaleDocument` if that board has since closed.
pub async fn with_bound_board_ipc_classified<T, F>(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    f: F,
) -> anyhow::Result<Result<BoardBinding<T>, copperpour_ipc::IpcFailure>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
{
    let call: BoxedBoardCall = Box::new(move |client, document| {
        f(client, document).map(|value| Box::new(value) as BoxedBoardValue)
    });
    let binding = match bound_board_ipc_boxed(ctx, board_path, call).await? {
        Ok(binding) => binding,
        Err(failure) => return Ok(Err(failure)),
    };
    Ok(Ok(match binding {
        BoardBinding::Bound(value) => BoardBinding::Bound(
            *value
                .downcast::<T>()
                .expect("the boxed call returns the closure's own type"),
        ),
        BoardBinding::Unserved { absence, message } => BoardBinding::Unserved { absence, message },
    }))
}

type BoxedBoardValue = Box<dyn std::any::Any + Send>;

type BoxedBoardCall = Box<
    dyn FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<BoxedBoardValue>
        + Send,
>;

/// The body of [`with_bound_board_ipc_classified`]. It is not generic, so it
/// is compiled once in this crate instead of at every call site.
async fn bound_board_ipc_boxed(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    f: BoxedBoardCall,
) -> anyhow::Result<Result<BoardBinding<BoxedBoardValue>, copperpour_ipc::IpcFailure>> {
    let requested = board_path.to_path_buf();
    let memory = ctx.board_session.clone();
    use std::ops::ControlFlow::{Break, Continue};

    let IpcResolution {
        decided: (mut endpoint, origin),
        mut alternatives,
        selected,
    } = ctx.resolve_ipc_endpoint();
    let mut preferred = None;
    // Ping is only discovery evidence. Give an explicit editor selection the
    // first exact-board check even if the cached Ping preferred a sibling.
    if origin != IpcEndpointOrigin::Startup
        && let Some(address) = &selected
        && let Some(index) = alternatives
            .iter()
            .position(|candidate| candidate == address)
    {
        alternatives[index] = endpoint.address().to_owned();
        endpoint = IpcEndpoint::Address(address.clone());
    }
    // A discovered route is not exact-board evidence for its siblings.
    if origin == IpcEndpointOrigin::DetectedNow && selected.is_none() && !alternatives.is_empty() {
        let chosen = endpoint.address().to_owned();
        preferred = Some(chosen.clone());
        alternatives.insert(0, chosen);
        endpoint = IpcEndpoint::Ambiguous(std::mem::take(&mut alternatives));
    }
    let (candidates, f, primary_failure) = match endpoint {
        IpcEndpoint::Ambiguous(candidates) => (candidates, f, None),
        endpoint @ IpcEndpoint::Address(_) => {
            let chosen = endpoint.address().to_owned();
            let requested = requested.clone();
            let memory = memory.clone();
            match with_ipc_classified(endpoint, move |client| {
                let document = match client.find_open_board(&requested) {
                    Ok(document) => document,
                    // Classified by the typed status in the chain, never by message
                    // text. It has to happen here: `IpcFailure` keeps only the
                    // rendered message, so by the time the caller sees one the status
                    // is gone — and the two unsupported statuses part company here,
                    // because only one of them is evidence about KiCad's editors.
                    Err(error) => {
                        if is_duplicate_board(&error) {
                            memory.observe_live(&requested);
                            return Err(error);
                        }
                        // Discovery chose where to ask first, not which other
                        // editors can be ruled out for this board.
                        if !alternatives.is_empty() {
                            return Ok(Continue((alternatives, error, f)));
                        }
                        if let Some(absence) = BoardEditorAbsence::from_error(&error) {
                            return Ok(Break(BoardBinding::Unserved {
                                absence,
                                message: format!("{error:#}"),
                            }));
                        }
                        return Err(error);
                    }
                };
                memory.observe_live(&requested);
                f(client, document).map(|value| Break(BoardBinding::Bound(value)))
            })
            .await?
            {
                Ok(Continue((mut candidates, error, f))) => {
                    if error.is::<copperpour_ipc::MalformedReply>() {
                        return Err(malformed_candidate_reply(board_path, &chosen, &error));
                    }
                    if !candidate_does_not_hold_board(&error) {
                        candidates.insert(0, chosen);
                        return Ok(Err(unresolved_board_candidates(
                            board_path,
                            &candidates,
                            Some(&error),
                        )));
                    }
                    if copperpour_ipc::unreachable_reason(&error)
                        == Some(copperpour_ipc::UnreachableReason::NoListener)
                    {
                        // Don't select the dead listener again in the backoff window.
                        ctx.forget_ipc_selection(&chosen);
                    }
                    (candidates, f, Some((chosen, error)))
                }
                Ok(Break(binding)) => return Ok(Ok(binding)),
                Err(error) => return Ok(Err(error)),
            }
        }
    };
    match resolve_ambiguous_board_endpoint(&candidates, &requested, preferred.as_deref(), &memory)
        .await?
    {
        AmbiguousBoardResolution::Unique(bound) => tokio::task::spawn_blocking(move || {
            let result = f(&bound.client, bound.document)
                .map(BoardBinding::Bound)
                .inspect_err(|error| warn_if_ipc_unreachable(&bound.address, error));
            (result, bound.client.take_settings_reset())
        })
        .await
        .map(|(result, reset)| {
            crate::mcp::handler::note_settings_reset(reset);
            result.map_err(classify_ipc_error)
        })
        .map_err(|e| anyhow::anyhow!("Thread error: {e}")),
        AmbiguousBoardResolution::MultipleHolders(holders) => {
            let error = copperpour_ipc::BoardTargetError::AmbiguousDocument {
                requested: copperpour_sexp::paths::display_path(&requested),
                candidates: holders
                    .iter()
                    .map(|addr| copperpour_ipc::redact_endpoint(addr))
                    .collect(),
            };
            let message = error.to_string();
            Ok(Err(copperpour_ipc::IpcFailure::Target { error, message }))
        }
        AmbiguousBoardResolution::Unresolved => {
            let mut candidates = candidates;
            if let Some((chosen, _)) = primary_failure {
                candidates.insert(0, chosen);
            }
            Ok(Err(unresolved_board_candidates(
                &requested,
                &candidates,
                None,
            )))
        }
        AmbiguousBoardResolution::Duplicate(error) => {
            Ok(Err(copperpour_ipc::IpcFailure::from_error(error)))
        }
        AmbiguousBoardResolution::Malformed(address, error) => {
            Err(malformed_candidate_reply(&requested, &address, &error))
        }
        // Discovery never picked a route. Preserve the existing ambiguity
        // result rather than letting one candidate's absence speak for all.
        AmbiguousBoardResolution::NoHolder(_)
            if primary_failure.is_none() && preferred.is_none() =>
        {
            with_ipc_classified(IpcEndpoint::Ambiguous(candidates), move |client| {
                let _ = client.find_open_board(&requested)?;
                unreachable!("ambiguous endpoint client fails before sending")
            })
            .await
        }
        AmbiguousBoardResolution::NoHolder(sibling_failure) => {
            let primary_error = primary_failure.as_ref().map(|(_, error)| error);
            let primary_died = primary_error.is_some_and(copperpour_ipc::is_transport_unreachable);
            let use_sibling = sibling_failure.as_ref().is_some_and(|sibling| {
                primary_error
                    .is_none_or(|primary| board_absence_rank(sibling) > board_absence_rank(primary))
            });
            let evidence = if use_sibling {
                sibling_failure.as_ref()
            } else {
                primary_error
            };
            if let Some(error) = evidence {
                let rank = board_absence_rank(error);
                // A replacement answer must not release a write veto that
                // the lost editor's transport failure would have kept.
                if rank != 0
                    && (!matches!(
                        live_board::editor_lock(&requested),
                        live_board::EditorLock::Absent
                    ) || (rank == 1
                        && !memory.permits_file_fallback_without_release(&requested)))
                {
                    let fallback = if primary_died { primary_failure } else { None };
                    if let Some((chosen, error)) = fallback {
                        warn_if_ipc_unreachable(&chosen, &error);
                        return Ok(Err(copperpour_ipc::IpcFailure::from_error(error)));
                    }
                    // Leave the existing transport-loss gates to report the veto.
                } else if let Some(absence) = BoardEditorAbsence::from_error(error) {
                    return Ok(Ok(BoardBinding::Unserved {
                        absence,
                        message: format!("{error:#}"),
                    }));
                } else {
                    let failure = if use_sibling {
                        sibling_failure.map(|error| (preferred.unwrap_or_default(), error))
                    } else {
                        primary_failure
                    };
                    if let Some((chosen, error)) = failure {
                        warn_if_ipc_unreachable(&chosen, &error);
                        return Ok(Err(copperpour_ipc::IpcFailure::from_error(error)));
                    }
                }
            }
            with_ipc_classified(IpcEndpoint::Ambiguous(candidates), move |client| {
                let _ = client.find_open_board(&requested)?;
                unreachable!("ambiguous endpoint client fails before sending")
            })
            .await
        }
    }
}

/// Run `f` against KiCad's IPC API, reporting a failure as its message.
///
/// Callers that edit board files when this fails want
/// [`with_ipc_classified`] instead: only the classification says whether a
/// live KiCad could be holding the board.
pub async fn with_ipc<T, F>(endpoint: IpcEndpoint, f: F) -> anyhow::Result<Result<T, String>>
where
    T: Send + 'static,
    F: FnOnce(&copperpour_ipc::client::KiCadIpcClient) -> anyhow::Result<T> + Send + 'static,
{
    match tokio::task::spawn_blocking(move || {
        f(&endpoint.client()).map_err(|error| {
            warn_if_ipc_unreachable(endpoint.address(), &error);
            format!("{error:#}")
        })
    })
    .await
    {
        Ok(result) => Ok(result),
        Err(e) => Err(anyhow::anyhow!("Thread error: {}", e)),
    }
}

/// Warn that an IPC call never reached KiCad, naming the address it tried.
///
/// Nothing else records this: a tool that then reads the project files reports
/// a plain success, and one that fails closed reports an error the user may
/// read as "KiCad said no" rather than "Copperpour never got through". KiCad
/// *rejected* the call is a different thing, and is not warned about here.
fn warn_if_ipc_unreachable(address: &str, error: &anyhow::Error) {
    if !copperpour_ipc::is_transport_unreachable(error) {
        return;
    }
    let diagnostic_address = if address.is_empty() {
        "<unset>".to_string()
    } else {
        copperpour_ipc::redact_endpoint(address)
    };
    tracing::warn!(
        target: "copperpour_core::tools",
        ipc_address = %diagnostic_address,
        error = %error.root_cause(),
        "KiCad IPC unreachable, so the live board was not consulted"
    );
}

/// Convert an IPC board-target refusal into the stable MCP error taxonomy.
pub fn ipc_target_error_result(error: &copperpour_ipc::BoardTargetError) -> CallToolResult {
    use copperpour_ipc::BoardTargetError;

    let message = format!(
        "{}. Copperpour did not read or modify another board.",
        error
    );
    let recovery = ipc_recovery::for_board_target_error(error);
    match error {
        BoardTargetError::NoOpenDocuments { requested } => {
            CallToolResult::error_kind_with_recovery(
                crate::mcp::error::ToolErrorKind::WrongDocument {
                    requested: requested.clone(),
                    open_documents: Vec::new(),
                },
                message,
                recovery,
            )
        }
        BoardTargetError::WrongDocument {
            requested,
            open_documents,
        } => CallToolResult::error_kind_with_recovery(
            crate::mcp::error::ToolErrorKind::WrongDocument {
                requested: requested.clone(),
                open_documents: open_documents.clone(),
            },
            message,
            recovery,
        ),
        BoardTargetError::AmbiguousDocument {
            requested,
            candidates,
        } => CallToolResult::error_kind_with_recovery(
            crate::mcp::error::ToolErrorKind::AmbiguousTarget {
                target: requested.clone(),
                candidates: candidates.clone(),
            },
            message,
            recovery,
        ),
        BoardTargetError::UnresolvedDocumentIdentities { requested, .. } => {
            CallToolResult::error_kind_with_recovery(
                crate::mcp::error::ToolErrorKind::AmbiguousOpenBoard {
                    path: requested.clone(),
                },
                message,
                recovery,
            )
        }
        BoardTargetError::UnresolvedTransport {
            message: reason, ..
        } => CallToolResult::error_kind_with_recovery(
            crate::mcp::error::ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: reason.clone(),
            },
            message,
            recovery,
        ),
        BoardTargetError::StaleDocument {
            requested,
            previously_bound,
            open_documents,
        } => CallToolResult::error_kind_with_recovery(
            crate::mcp::error::ToolErrorKind::StaleTarget {
                target: requested.clone(),
                reason: format!(
                    "previously bound document '{}' is no longer uniquely open; observed [{}]",
                    previously_bound,
                    open_documents.join(", ")
                ),
            },
            message,
            recovery,
        ),
    }
}

#[cfg(test)]
mod ipc_target_error_tests {
    use super::*;

    #[test]
    fn ipc_document_target_failures_keep_distinct_structured_kinds() {
        let cases = [
            (
                copperpour_ipc::BoardTargetError::NoOpenDocuments {
                    requested: "target.kicad_pcb".to_string(),
                },
                "wrong_document",
            ),
            (
                copperpour_ipc::BoardTargetError::WrongDocument {
                    requested: "target.kicad_pcb".to_string(),
                    open_documents: vec!["other.kicad_pcb".to_string()],
                },
                "wrong_document",
            ),
            (
                copperpour_ipc::BoardTargetError::AmbiguousDocument {
                    requested: "target.kicad_pcb".to_string(),
                    candidates: vec!["target.kicad_pcb".to_string(); 2],
                },
                "ambiguous_target",
            ),
            (
                copperpour_ipc::BoardTargetError::StaleDocument {
                    requested: "target.kicad_pcb".to_string(),
                    previously_bound: "target.kicad_pcb".to_string(),
                    open_documents: vec!["other.kicad_pcb".to_string()],
                },
                "stale_target",
            ),
            (
                copperpour_ipc::BoardTargetError::UnresolvedDocumentIdentities {
                    requested: "target.kicad_pcb".to_string(),
                    reasons: vec!["unidentified document".to_string()],
                },
                "ambiguous_open_board",
            ),
            (
                copperpour_ipc::BoardTargetError::UnresolvedTransport {
                    reason: copperpour_ipc::UnreachableReason::AccessDenied,
                    message: "Permission denied".into(),
                },
                "editor_unavailable",
            ),
        ];

        for (error, expected_kind) in cases {
            let result = ipc_target_error_result(&error);
            assert!(result.is_error);
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some(expected_kind)
            );
        }
    }
}

// ─── Argument helpers ─────────────────────────────────────────────────────────

/// Build a structured `InvalidArgument` CallToolResult. Used by the
/// `require_*` helpers so every handler that uses them emits structured
/// errors the client / observer can match on — no per-handler change needed.
pub fn invalid_arg(field: &str, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    let message = format!("Argument '{field}' is invalid: {reason}");
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason,
        },
        message,
    )
}

pub fn is_symbol_quarter_turn(rotation: f64) -> bool {
    rotation % 90.0 == 0.0
}

pub fn normalize_symbol_rotation(rotation: f64, field: &str) -> Result<f64, CallToolResult> {
    if !is_symbol_quarter_turn(rotation) {
        return Err(invalid_arg(field, "must be a multiple of 90 degrees"));
    }
    Ok(rotation.rem_euclid(360.0))
}

pub fn symbol_rotation_arg(value: &Value, field: &str) -> Result<f64, CallToolResult> {
    let rotation = value
        .as_f64()
        .ok_or_else(|| invalid_arg(field, "missing or not a number"))?;
    normalize_symbol_rotation(rotation, field)
}

/// A persistence step whose result cannot say what is on disk.
pub fn file_outcome_uncertain(
    path: &std::path::Path,
    operation: &str,
    reason: String,
) -> CallToolResult {
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
            operation: operation.to_string(),
            path: path.display().to_string(),
            reason: reason.clone(),
        },
        format!(
            "{operation} could not prove what is now on disk at '{}': {reason}. The file may or \
             may not have been replaced; read it before retrying.",
            path.display()
        ),
    )
}

/// A `handler_error` whose reason is its message.
pub fn handler_error_result(message: impl Into<String>) -> CallToolResult {
    let message = message.into();
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::HandlerError {
            reason: message.clone(),
        },
        message,
    )
}

/// The `stale_target` refusal of an apply whose `expected_plan_revision` no
/// longer matches the plan; `message` says what may have changed.
pub fn stale_plan_result(target: &std::path::Path, message: &str) -> CallToolResult {
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::StaleTarget {
            target: target.display().to_string(),
            reason: "expected_plan_revision does not match the current plan".to_string(),
        },
        message,
    )
}

/// Report that a write completed but its immediate readback could not prove
/// the requested state. Callers must not turn this into a stale-target refusal:
/// the file may already contain the mutation or an external follow-up edit.
pub fn mutation_outcome_uncertain(
    path: &std::path::Path,
    operation: &str,
    reason: impl Into<String>,
) -> CallToolResult {
    let path = path.display().to_string();
    let reason = reason.into();
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
            operation: operation.to_owned(),
            path: path.clone(),
            reason: reason.clone(),
        },
        format!(
            "{operation} committed a mutation, but immediate readback did not prove the requested result. The file at '{path}' may have changed; reload and inspect it before retrying. {reason}"
        ),
    )
}

/// The file a write replaced but could not read back as written, when that is
/// what `error` reports. The file changed, so the caller must hear an
/// uncertain outcome, not a refusal (#418).
pub fn readback_mismatch_path(error: &anyhow::Error) -> Option<&std::path::Path> {
    for cause in error.chain() {
        if let Some(copperpour_sexp::SexpError::ReadbackMismatch { path }) = cause.downcast_ref() {
            return Some(path);
        }
        if let Some(copperpour_schematic_editor::Error::ReadbackMismatch(path)) =
            cause.downcast_ref()
        {
            return Some(path);
        }
    }
    None
}

/// The file a write refused because it changed after the caller read it, when
/// that is what `error` reports. The writer refuses before the rename, so
/// nothing was written to it: a `conflict` refusal, not an uncertain outcome.
pub fn revision_conflict_path(error: &anyhow::Error) -> Option<&std::path::Path> {
    for cause in error.chain() {
        if let Some(copperpour_sexp::SexpError::Conflict { path }) = cause.downcast_ref() {
            return Some(path);
        }
        if let Some(copperpour_schematic_editor::Error::Conflict(path)) = cause.downcast_ref() {
            return Some(path);
        }
    }
    None
}

/// The `conflict` refusal for a write `operation` that the writer refused
/// because `path` changed after it was read.
pub fn revision_conflict_result(path: &std::path::Path, operation: &str) -> CallToolResult {
    let extension = path.extension().and_then(|e| e.to_str());
    let what = match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("kicad_sch") => "schematic",
        Some("kicad_pcb") => "board",
        Some("kicad_sym") => "symbol library",
        Some("kicad_mod") => "footprint",
        _ => "file",
    };
    changed_after_read(path, what, operation)
}

pub fn non_regular_write_refusal(
    error: &(dyn std::error::Error + 'static),
    operation: &str,
) -> Option<CallToolResult> {
    let path = match (error.downcast_ref(), error.downcast_ref()) {
        (Some(copperpour_sexp::SexpError::NonRegularWriteTarget { path }), _)
        | (_, Some(copperpour_schematic_editor::Error::NonRegularWriteTarget(path))) => path,
        _ => return None,
    };
    let path = copperpour_sexp::paths::display_path(path);
    let reason = "use the actual file path, not a symbolic link or another non-regular entry";
    Some(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::InvalidWriteTarget {
            path: path.clone(),
            reason: reason.to_owned(),
        },
        format!("{operation} wrote nothing to '{path}': {reason}."),
    ))
}

/// The lock directory a `LockDirectoryUnavailable` anywhere in `error`'s
/// chain names, with its reason. The lock state is the failed subject, not
/// the caller's document (#1395).
pub fn lock_directory_unavailable_in(error: &anyhow::Error) -> Option<(&std::path::Path, &str)> {
    for cause in error.chain() {
        if let Some(copperpour_sexp::SexpError::LockDirectoryUnavailable {
            lock_directory,
            reason,
        }) = cause.downcast_ref()
        {
            return Some((lock_directory, reason));
        }
    }
    None
}

/// The `conflict` refusal for a tool whose saved-file step could not take
/// Copperpour's document lock because the lock directory is unavailable.
pub fn lock_directory_refusal(
    lock_directory: &std::path::Path,
    reason: &str,
    operation: &str,
) -> CallToolResult {
    let shown = copperpour_sexp::paths::display_path(lock_directory);
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::Conflict {
            paths: vec![shown.clone()],
        },
        format!(
            "{operation} failed before its saved-file step: Copperpour's document lock \
             directory '{shown}' is unavailable ({reason}). Fix the lock directory — remove \
             the file occupying it, or point COPPERPOUR_STATE_DIR at a writable directory — \
             then retry."
        ),
    )
}

/// The `mutation_outcome_uncertain` result for a write `operation` that
/// replaced `path` but could not read it back as written.
pub fn readback_mismatch_result(path: &std::path::Path, operation: &str) -> CallToolResult {
    mutation_outcome_uncertain(
        path,
        operation,
        "the file was replaced, but directory sync or readback could not verify it. \
         Another program may have saved it in between",
    )
}

pub fn malformed_file_refusal(
    path: &std::path::Path,
    malformed_action: &str,
    reason: String,
) -> CallToolResult {
    let message = format!("{malformed_action} '{}': {reason}", path.display());
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::MalformedFile {
            path: path.display().to_string(),
            reason,
        },
        message,
    )
}

/// An access refusal is not evidence that an optional file can be created.
fn file_access_refusal(path: &std::path::Path, error: &std::io::Error) -> Option<CallToolResult> {
    let remedy = match error.kind() {
        #[cfg(windows)]
        _ if error.raw_os_error() == Some(32) => "Close the program holding the file and retry.",
        std::io::ErrorKind::PermissionDenied => "Check read permissions and retry.",
        _ => return None,
    };
    // Resolving an inaccessible parent can fail before we know the file exists.
    let state = match path.metadata() {
        Ok(metadata) if metadata.is_dir() => return None,
        Ok(_) => "exists but could not be read",
        Err(_) => "could not be read; do not assume it is missing",
    };
    Some(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::file_not_found(path),
        format!("File '{}' {state}: {error}. {remedy}", path.display()),
    ))
}

/// Read a KiCad text file via
/// [`copperpour_sexp::writer::read_consistent_with_stage`], returning
/// `Ok(Ok(None))` when the file does not exist, `file_not_found` on
/// permission denial or a Windows sharing violation, and
/// `Ok(Err(malformed_file))` when it holds non-UTF-8 bytes
/// (`ErrorKind::InvalidData`).
///
/// Only `Document`-stage failures are classified: a `Lock`-stage failure
/// (the lock directory or lock file could not be prepared) propagates as
/// `Err` instead of being mistaken for a missing document (#1395).
/// Dispatch types `LockDirectoryUnavailable` as `conflict`; other lock
/// errors reach dispatch as `handler_error`.
///
/// Do **not** use this helper for post-write readback: a failure after
/// replacement must return `mutation_outcome_uncertain`, not `file_not_found`
/// or `malformed_file`.
pub fn read_optional_file_or_refusal(
    path: &std::path::Path,
    malformed_action: &str,
) -> anyhow::Result<Result<Option<String>, CallToolResult>> {
    classify_staged_optional_file_read(
        copperpour_sexp::writer::read_consistent_with_stage(path),
        path,
        malformed_action,
    )
}

/// What the check of a custom rules file needs from `board`: the names it
/// gives its layers, which a layer clause may use, and its format. The default,
/// which knows neither, when the board is absent.
pub fn rules_board(
    board: &std::path::Path,
) -> anyhow::Result<Result<dru_rules::RulesBoard, CallToolResult>> {
    if board.is_dir() {
        return Ok(Err(invalid_arg(
            "board",
            format!(
                "expected a .kicad_pcb file, got a directory: '{}'",
                board.display()
            ),
        )));
    }
    let text = match read_optional_file_or_refusal(board, "Cannot read board file")? {
        Ok(Some(text)) => text,
        Ok(None) => return Ok(Ok(dru_rules::RulesBoard::default())),
        Err(refusal) => return Ok(Err(refusal)),
    };
    let tree = match copperpour_sexp::parse_sexp(&text) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(Err(malformed_file_refusal(
                board,
                "Cannot read board layers",
                error.to_string(),
            )));
        }
    };
    Ok(Ok(dru_rules::RulesBoard::of(&tree)))
}

pub fn classify_staged_optional_file_read(
    read: Result<String, copperpour_sexp::DocumentReadError>,
    path: &std::path::Path,
    malformed_action: &str,
) -> anyhow::Result<Result<Option<String>, CallToolResult>> {
    use copperpour_sexp::DocumentReadError;
    match read {
        Ok(text) => classify_optional_file_read(Ok(text), path, malformed_action),
        Err(DocumentReadError::Lock(error)) => Err(error.into()),
        Err(DocumentReadError::Document(error)) => {
            classify_optional_file_read(Err(error), path, malformed_action)
        }
    }
}

fn classify_optional_file_read(
    read: Result<String, copperpour_sexp::SexpError>,
    path: &std::path::Path,
    malformed_action: &str,
) -> anyhow::Result<Result<Option<String>, CallToolResult>> {
    match read {
        Ok(text) => Ok(Ok(Some(text))),
        Err(copperpour_sexp::SexpError::Io(error))
            if error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(Ok(None))
        }
        Err(copperpour_sexp::SexpError::Io(error))
            if error.kind() == std::io::ErrorKind::InvalidData =>
        {
            Ok(Err(malformed_file_refusal(
                path,
                malformed_action,
                error.to_string(),
            )))
        }
        Err(copperpour_sexp::SexpError::Io(error)) => match file_access_refusal(path, &error) {
            Some(refusal) => Ok(Err(refusal)),
            None => Err(copperpour_sexp::SexpError::Io(error).into()),
        },
        Err(error) => Err(error.into()),
    }
}

/// Read a required KiCad text file via
/// [`copperpour_sexp::writer::read_consistent_with_stage`], classifying
/// missing or access-denied files (including Windows sharing violations)
/// as `file_not_found` and non-UTF-8 files
/// (`ErrorKind::InvalidData`) as `malformed_file`.
///
/// Only `Document`-stage failures are classified: a `Lock`-stage failure
/// propagates as `Err` instead of being mistaken for a missing document
/// (#1395), as in [`read_optional_file_or_refusal`].
///
/// Do **not** use this helper for post-write readback: a failure after
/// replacement must return `mutation_outcome_uncertain`, not `file_not_found`
/// or `malformed_file`.
pub fn read_file_or_refusal(
    path: &std::path::Path,
    label: &str,
    malformed_action: &str,
) -> anyhow::Result<Result<String, CallToolResult>> {
    classify_staged_required_file_read(
        copperpour_sexp::writer::read_consistent_with_stage(path),
        path,
        label,
        malformed_action,
    )
}

pub fn classify_staged_required_file_read(
    read: Result<String, copperpour_sexp::DocumentReadError>,
    path: &std::path::Path,
    label: &str,
    malformed_action: &str,
) -> anyhow::Result<Result<String, CallToolResult>> {
    use copperpour_sexp::DocumentReadError;
    match read {
        Ok(text) => classify_required_file_read(Ok(text), path, label, malformed_action),
        Err(DocumentReadError::Lock(error)) => Err(error.into()),
        Err(DocumentReadError::Document(error)) => {
            classify_required_file_read(Err(error), path, label, malformed_action)
        }
    }
}

pub fn classify_required_file_read(
    read: Result<String, copperpour_sexp::SexpError>,
    path: &std::path::Path,
    label: &str,
    malformed_action: &str,
) -> anyhow::Result<Result<String, CallToolResult>> {
    match classify_optional_file_read(read, path, malformed_action)? {
        Ok(Some(text)) => Ok(Ok(text)),
        Ok(None) => Ok(Err(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::file_not_found(path),
            format!("{label} not found: '{}'", path.display()),
        ))),
        Err(refusal) => Ok(Err(refusal)),
    }
}

/// Classify a [`copperpour_sexp::SexpError::Io`] anywhere in `error`'s cause
/// chain as `file_not_found` (missing, permission denied or Windows sharing
/// violation) or `malformed_file` (`InvalidData`). Pass only document reads,
/// never errors from preparing a lock or writing the document.
///
/// Returns `None` for any other error so the caller can keep handling
/// conflicts, readback mismatches, parse errors, or generic `handler_error`.
///
/// Do **not** use this helper for post-write readback: a failure after
/// replacement must return `mutation_outcome_uncertain`.
pub fn sexp_read_refusal_in_chain(
    error: &anyhow::Error,
    path: &std::path::Path,
    label: &str,
    malformed_action: &str,
) -> Option<CallToolResult> {
    for cause in error.chain() {
        if let Some(copperpour_sexp::SexpError::Io(io_err)) =
            cause.downcast_ref::<copperpour_sexp::SexpError>()
        {
            match io_err.kind() {
                std::io::ErrorKind::NotFound => {
                    return Some(CallToolResult::error_kind(
                        crate::mcp::error::ToolErrorKind::file_not_found(path),
                        format!(
                            "{label} not found: '{}'. Nothing was modified; check the path \
                             and retry.",
                            path.display()
                        ),
                    ));
                }
                std::io::ErrorKind::InvalidData => {
                    return Some(malformed_file_refusal(
                        path,
                        malformed_action,
                        io_err.to_string(),
                    ));
                }
                _ => return file_access_refusal(path, io_err),
            }
        }
    }
    None
}

/// A durable multi-file transaction conflict carried in `error`, with its
/// target path, journal path, and phase.
pub fn transaction_conflict(
    error: &anyhow::Error,
) -> Option<(
    &std::path::Path,
    &std::path::Path,
    copperpour_sexp::TransactionConflictKind,
)> {
    for cause in error.chain() {
        if let Some(copperpour_sexp::SexpError::TransactionConflict {
            path,
            journal,
            kind,
            ..
        }) = cause.downcast_ref()
        {
            return Some((path.as_path(), journal.as_path(), *kind));
        }
    }
    None
}

/// The journal, the target and the journal's directory as the transaction
/// refusals show them.
fn journal_display_paths(
    journal: &std::path::Path,
    path: &std::path::Path,
) -> (String, String, String) {
    let dir = journal
        .parent()
        .map(copperpour_sexp::paths::display_path)
        .unwrap_or_else(|| ".".to_string());
    (
        copperpour_sexp::paths::display_path(journal),
        copperpour_sexp::paths::display_path(path),
        dir,
    )
}

/// The `conflict` refusal when an older unfinished transaction journal in the
/// directory blocks `operation` (either because one of its targets diverged or
/// because a guarded transaction requires the pending journal to be resolved
/// first). Nothing of `operation` was written; the caller is directed to
/// inspect and recover or abandon the journal.
pub fn stuck_transaction_journal_result(
    journal: &std::path::Path,
    path: &std::path::Path,
    operation: &str,
) -> CallToolResult {
    let (shown_journal, shown_path, dir) = journal_display_paths(journal, path);
    let detail = if journal.parent().is_some_and(|parent| parent == path) {
        format!("is still pending in '{shown_path}'")
    } else {
        format!("could not be recovered because '{shown_path}' diverged")
    };
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::Conflict {
            paths: vec![shown_journal.clone()],
        },
        format!(
            "An earlier unfinished transaction journal '{shown_journal}' {detail}, \
             so {operation} wrote nothing. Inspect it with \
             `copperpour transaction status {dir}`, then run \
             `copperpour transaction recover {dir}` or `copperpour transaction abandon`."
        ),
    )
}

/// Report a journaled transaction that may have written targets before it stopped.
pub fn transaction_after_image_result(
    journal: &std::path::Path,
    path: &std::path::Path,
    operation: &str,
) -> CallToolResult {
    let (shown_journal, shown_path, dir) = journal_display_paths(journal, path);
    let reason = format!(
        "The transaction stopped at '{shown_path}'; files may already have been written. \
         Inspect the affected files and check whether journal '{shown_journal}' remains with \
         `copperpour transaction status {dir}` before retrying."
    );
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
            operation: operation.to_owned(),
            path: shown_path,
            reason: reason.clone(),
        },
        reason,
    )
}

/// A KiCad editor lock that refused a write: the document, its lock file, and
/// why the lock file could not be inspected, when that is what happened.
pub struct LockedDocument<'e> {
    pub path: &'e std::path::Path,
    /// `None` when KiCad's API server is the evidence, not a lock file.
    pub lock_path: Option<&'e std::path::Path>,
    pub inspection_error: Option<&'e str>,
}

/// The KiCad editor lock that `error` reports.
pub fn kicad_editor_lock<'e>(
    error: &'e (dyn std::error::Error + 'static),
) -> Option<LockedDocument<'e>> {
    let (path, lock_path, inspection_error) = match (error.downcast_ref(), error.downcast_ref()) {
        (
            Some(copperpour_sexp::SexpError::KiCadEditorLocked {
                path,
                lock_path,
                inspection_error,
            }),
            _,
        )
        | (
            _,
            Some(copperpour_schematic_editor::Error::KiCadEditorLocked {
                path,
                lock_path,
                inspection_error,
            }),
        ) => (path, lock_path, inspection_error),
        _ => return None,
    };
    Some(LockedDocument {
        path,
        lock_path: lock_path.as_deref(),
        inspection_error: inspection_error.as_deref(),
    })
}

/// The editor schematics whose KiCad lock also guards a write to `path`
/// (#428): each project proven to place the sheet, or every candidate when
/// ownership is not proven.
fn schematic_editor_owners(path: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    if path
        .extension()
        .is_none_or(|extension| extension != "kicad_sch")
    {
        return Ok(Vec::new());
    }
    match resolve_schematic_owners(path) {
        Ok(owners) => Ok(owners
            .iter()
            .map(SchematicOwnership::editor_schematic)
            .collect()),
        Err(SchematicTargetError::ProjectConflict { .. }) => Ok(candidate_project_files(path)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|project| project.with_extension("kicad_sch"))
            .collect()),
        Err(error) => Err(format!("the owning project's editor lock: {error}")),
    }
}

/// Makes every schematic write in this process check its owning root's lock, and
/// what a reachable KiCad 11 holds.
pub fn install_schematic_editor_owners() {
    copperpour_sexp::writer::set_editor_owners(schematic_editor_owners);
    copperpour_sexp::writer::set_open_in_kicad(open_schematics::open_in_kicad);
}

/// The `conflict` refusal for a schematic write blocked by KiCad's editor lock
/// or by what its API server holds.
/// `paths` names the schematic without a Windows verbatim prefix, and the message
/// names the failed `operation` and the lock file, if that is what blocked it.
pub fn schematic_editor_lock_refusal(
    operation: &str,
    locked: &LockedDocument<'_>,
) -> CallToolResult {
    let shown = copperpour_sexp::paths::display_path(locked.path);
    let lock = locked.lock_path.map(copperpour_sexp::paths::display_path);
    let message = match (lock, locked.inspection_error) {
        (None, None) => format!(
            "KiCad's API server has '{shown}' open, so {operation} wrote nothing: KiCad's \
             next save would overwrite the edit. Save and close the schematic in KiCad, or \
             stop its API server, then retry."
        ),
        (None, Some(reason)) => format!(
            "KiCad did not answer whether it has '{shown}' open ({reason}), so {operation} \
             wrote nothing: KiCad 11 can hold a schematic without a lock file, and its next \
             save would overwrite the edit. If KiCad is busy, wait until it is done. \
             Otherwise close or restart it. Then retry."
        ),
        (Some(lock), None) => format!(
            "KiCad's editor lock '{lock}' is present, so {operation} wrote nothing to \
             '{shown}'. Save and close the schematic in Eeschema, then retry. Remove a \
             stale lock only after confirming that no editor owns the file."
        ),
        (Some(lock), Some(reason)) => format!(
            "KiCad's editor lock '{lock}' could not be checked ({reason}), so {operation} \
             wrote nothing to '{shown}'. Make the lock path readable, then retry."
        ),
    };
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::Conflict { paths: vec![shown] },
        message,
    )
}

/// The refusal for a schematic write that `error` shows never happened:
/// KiCad's editor lock blocked it, the path was not a regular file, or the
/// file changed after it was read. The checks precede rename, so the file is as
/// it was (#427); a transaction only before its journal. `None` for any other
/// error, which may come after the rename.
pub fn unwritten_schematic_refusal(
    operation: &str,
    error: &(dyn std::error::Error + 'static),
) -> Option<CallToolResult> {
    use copperpour_schematic_editor::Error as EditorError;
    use copperpour_sexp::SexpError;
    if let Some(refusal) = non_regular_write_refusal(error, operation) {
        return Some(refusal);
    }
    if let Some(locked) = kicad_editor_lock(error) {
        return Some(schematic_editor_lock_refusal(operation, &locked));
    }
    let changed = match (error.downcast_ref(), error.downcast_ref()) {
        (
            Some(
                SexpError::Conflict { path }
                | SexpError::TransactionConflict {
                    path,
                    kind: copperpour_sexp::TransactionConflictKind::BeforeImage,
                    ..
                },
            ),
            _,
        )
        | (_, Some(EditorError::Conflict(path))) => path,
        _ => return None,
    };
    Some(changed_after_read(changed, "schematic", operation))
}

/// The `conflict` refusal for a `what` file that changed after Copperpour
/// read it, so `operation` wrote nothing.
fn changed_after_read(path: &std::path::Path, what: &str, operation: &str) -> CallToolResult {
    let shown = copperpour_sexp::paths::display_path(path);
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::Conflict {
            paths: vec![shown.clone()],
        },
        format!(
            "The {what} '{shown}' changed after Copperpour read it, so {operation} wrote \
             nothing. Reload it and retry."
        ),
    )
}

/// Replace `path` with `next` only while it still holds `read`, the text the
/// change was built from. A save by another program that is visible at the
/// writer's final revision check is refused as `conflict` and left as that
/// program left it; a writer that ignores the document lock can still save
/// between that check and the rename (DEV.md). With something to write, a
/// symbolic link or another non-regular entry at `path` is refused as
/// `invalid_write_target`, since the rename would replace the link, not the
/// file it names (#1238, #1319). A failure after the rename, a directory sync
/// or the readback, is an uncertain outcome. `what` names the file in
/// messages, such as "board". `None` once the change is written and read back.
pub fn replace_if_unchanged(
    path: &std::path::Path,
    what: &str,
    operation: &str,
    read: &str,
    next: String,
) -> anyhow::Result<Option<CallToolResult>> {
    use copperpour_sexp::SexpError;
    #[cfg(any(test, feature = "test-support"))]
    write_hook::run(path);
    let written = if next == read {
        // Nothing to write: only say whether the file still holds `read`.
        match copperpour_sexp::read_consistent(path) {
            Ok(current) => Ok(current == read),
            // Removed or renamed since the read: changed.
            Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    } else {
        // The writer compares under its lock, and again after staging, right
        // before the rename, so a save in between wins as `Conflict`; a
        // missing file is one too. A failure after the rename is
        // `ReadbackMismatch`, so a missing file or folder reported otherwise
        // (the lock or the scratch file in a folder removed since the read)
        // came before anything was written: changed as well.
        match copperpour_sexp::write_atomic_if_unchanged(path, read, &next) {
            Ok(()) => Ok(true),
            Err(SexpError::Conflict { .. }) => Ok(false),
            Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error @ SexpError::NonRegularWriteTarget { .. }) => {
                return Ok(non_regular_write_refusal(&error, operation));
            }
            Err(error) => Err(error),
        }
    };
    replace_outcome(path, what, operation, written)
}

/// Write `next` to `path` only while it still holds `read`, the text the change
/// was built from, or, when `read` is `None`, while it is still absent. A file
/// another program saved or created in between is refused as `conflict` and
/// left as that program left it. `None` once the change is written and read
/// back.
pub fn write_if_unchanged(
    path: &std::path::Path,
    what: &str,
    operation: &str,
    read: Option<&str>,
    next: String,
) -> anyhow::Result<Option<CallToolResult>> {
    let Some(read) = read else {
        return create_if_absent(path, what, operation, &next);
    };
    replace_if_unchanged(path, what, operation, read, next)
}

fn create_if_absent(
    path: &std::path::Path,
    what: &str,
    operation: &str,
    next: &str,
) -> anyhow::Result<Option<CallToolResult>> {
    #[cfg(any(test, feature = "test-support"))]
    write_hook::run(path);
    let written = match copperpour_sexp::write_new_atomic_verified(path, next) {
        Ok(()) => Ok(true),
        Err(copperpour_sexp::SexpError::Io(error))
            if error.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            let shown = path.display().to_string();
            return Ok(Some(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::Conflict {
                    paths: vec![shown.clone()],
                },
                format!(
                    "The {what} '{shown}' appeared after Copperpour found none, so {operation} \
                     wrote nothing. Reload it and retry."
                ),
            )));
        }
        Err(error) => Err(error),
    };
    replace_outcome(path, what, operation, written)
}

/// What [`replace_if_unchanged`] tells the caller about `written`, the
/// writer's answer: `Ok(false)` when the file had changed before the write.
pub fn replace_outcome(
    path: &std::path::Path,
    what: &str,
    operation: &str,
    written: Result<bool, copperpour_sexp::SexpError>,
) -> anyhow::Result<Option<CallToolResult>> {
    match written {
        Ok(true) => Ok(None),
        Ok(false) => Ok(Some(changed_after_read(path, what, operation))),
        Err(copperpour_sexp::SexpError::ReadbackMismatch { .. }) => {
            Ok(Some(readback_mismatch_result(path, operation)))
        }
        Err(error) => Err(error.into()),
    }
}

/// A test-only seam between a writer's read and [`replace_if_unchanged`]:
/// the next write on this thread first writes the bytes set here, as an
/// intervening save would. `set_board_page` runs it between its write and
/// its read-back instead.
#[cfg(any(test, feature = "test-support"))]
pub mod write_hook {
    use std::cell::RefCell;
    use std::path::Path;

    thread_local! {
        static SAVE: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn set(content: String) {
        SAVE.with(|slot| *slot.borrow_mut() = Some(content));
    }

    /// Whether a save is still waiting for a write.
    pub fn armed() -> bool {
        SAVE.with(|slot| slot.borrow().is_some())
    }

    pub fn run(path: &Path) {
        if let Some(content) = SAVE.with(|slot| slot.borrow_mut().take()) {
            std::fs::write(path, content).unwrap();
        }
    }
}

/// The byte range of the `(footprint …)` in a `.kicad_mod`: the file's root up
/// to KiCad 10, and the child of a `(kicad_footprint_lib …)` root from KiCad 11
/// (`PCB_IO_KICAD_SEXPR::FormatFootprintLibFile`), which KiCad 10 cannot load.
/// For any other root, that root's own range.
pub fn footprint_span(source: &str) -> Option<(usize, usize)> {
    use copperpour_sexp::writer::{find_balanced_block, find_direct_child_blocks};
    let root = find_balanced_block(source, 0)?;
    let nested = |&(start, end): &(usize, usize)| {
        copperpour_sexp::parse_sexp(&source[start..end])
            .is_ok_and(|child| child.head() == Some("footprint"))
    };
    find_direct_child_blocks(&source[root.0..root.1], "kicad_footprint_lib")
        .into_iter()
        .map(|(start, end)| (root.0 + start, root.0 + end))
        .find(nested)
        .or(Some(root))
}

/// A `.kicad_mod`'s text with `(footprint …)` as its root, for reading. A
/// KiCad 11 file has its format version on the root around the footprint, and
/// KiCad reads the footprint by it, so it is moved in, where older files have
/// it. Any other text is returned as it is.
pub fn footprint_text(source: &str) -> std::borrow::Cow<'_, str> {
    let versioned = || {
        let root = copperpour_sexp::parse_sexp(source).ok()?;
        if root.head() != Some("kicad_footprint_lib") {
            return None;
        }
        let version = root.find("version")?.get(1)?.as_str()?;
        let (start, end) = footprint_span(source)?;
        let footprint = &source[start..end];
        let (child, _) =
            *copperpour_sexp::writer::find_direct_child_blocks(footprint, "footprint").first()?;
        Some(format!(
            "{}(version {version}) {}",
            &footprint[..child],
            &footprint[child..]
        ))
    };
    versioned().map_or(source.into(), Into::into)
}

/// Parse a `.kicad_mod` into its `(footprint …)`, whichever root it has
/// ([`footprint_text`]).
pub fn parse_footprint(
    source: &str,
) -> Result<copperpour_sexp::SexpNode, copperpour_sexp::SexpError> {
    copperpour_sexp::parse_sexp(&footprint_text(source))
}

/// The reason string for a footprint file whose root is not `(footprint ...)`.
///
/// A pre-6.0 library file has a `(module ...)` root instead, and those are
/// still everywhere — vendor downloads and older personal libraries. The
/// generic "file root must be a footprint" reads like a dead end there, when
/// one shipped command migrates the file (#304). Name the situation and the
/// way out; keep the generic message for everything else.
pub fn footprint_root_reason(head: Option<&str>) -> String {
    match head {
        Some("module") => "file root is a pre-6.0 `(module ...)` footprint — \
             convert it with `kicad-cli fp upgrade <dir-or-file>`, then retry"
            .to_string(),
        _ => "file root must be a footprint".to_string(),
    }
}

/// Extract a required string argument, returning a structured
/// `InvalidArgument` error result if missing or not a string.
pub fn require_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CallToolResult> {
    args[key]
        .as_str()
        .ok_or_else(|| invalid_arg(key, "missing or not a string"))
}

/// Extract an optional string argument.
pub fn opt_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args[key].as_str()
}

/// Extract an optional array-of-strings argument: `None` when absent, a
/// structured `InvalidArgument` error when present but not an array of
/// strings. Prefer this over `as_array().unwrap_or_default()`, which reports a
/// malformed argument as an empty list.
pub fn opt_str_list(args: &Value, key: &str) -> Result<Option<Vec<String>>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::Array(values) => values
            .iter()
            .map(|value| value.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .map(Some)
            .ok_or_else(|| invalid_arg(key, "every entry must be a string")),
        _ => Err(invalid_arg(key, "expected an array of strings")),
    }
}

/// Extract a required array-of-strings argument: a structured
/// `InvalidArgument` error when missing, not an array, or holding a
/// non-string entry.
pub fn require_str_list(args: &Value, key: &str) -> Result<Vec<String>, CallToolResult> {
    require_array(args, key)?
        .iter()
        .map(|value| value.as_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| invalid_arg(key, "every entry must be a string"))
}

/// Extract a required f64 argument. Returns a structured `InvalidArgument`
/// error result if missing or not a number.
pub fn require_f64(args: &Value, key: &str) -> Result<f64, CallToolResult> {
    args[key]
        .as_f64()
        .ok_or_else(|| invalid_arg(key, "missing or not a number"))
}

/// Extract an optional f64.
pub fn opt_f64(args: &Value, key: &str) -> Option<f64> {
    args[key].as_f64()
}

/// Extract an optional positive f64. Unlike [`opt_f64`], a malformed present
/// value is not treated as omission, and zero/negative values are refused.
pub fn opt_positive_f64(args: &Value, key: &str) -> Result<Option<f64>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        value => match value.as_f64() {
            Some(number) if number > 0.0 => Ok(Some(number)),
            Some(_) => Err(invalid_arg(key, "must be greater than zero")),
            None => Err(invalid_arg(key, "must be a number greater than zero")),
        },
    }
}

/// Extract an optional boolean. Unlike `opt_bool`, omission is kept apart from
/// `false`, and a present value that is not a boolean is refused rather than
/// treated as omission.
pub fn opt_bool_flag(args: &Value, key: &str) -> Result<Option<bool>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::Bool(value) => Ok(Some(*value)),
        _ => Err(invalid_arg(key, "must be a boolean")),
    }
}

/// Extract an optional boolean that defaults to `false` when omitted or null.
pub fn opt_bool(args: &Value, key: &str) -> Result<bool, CallToolResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: key.to_string(),
                reason: "must be a boolean".to_string(),
            },
            format!("Argument '{key}' must be a boolean"),
        )),
    }
}

/// Extract an optional string, returning `Ok(None)` when omitted or null and
/// refusing non-string JSON values.
pub fn opt_string(args: &Value, key: &str) -> Result<Option<String>, CallToolResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: key.to_string(),
                reason: "must be a string".to_string(),
            },
            format!("Argument '{key}' must be a string"),
        )),
    }
}

/// Format an integer nanometre coordinate as KiCad's minimal millimetre text
/// (no trailing fractional zeros or redundant decimal point).
pub fn mm_text(nm: i64) -> String {
    let sign = if nm < 0 { "-" } else { "" };
    let (whole, fraction) = (nm.unsigned_abs() / 1_000_000, nm.unsigned_abs() % 1_000_000);
    let fraction = format!("{fraction:06}");
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }
}

/// Extract an optional u32 while accepting either JSON spelling of an integer
/// (`2` and `2.0`). Fractions, negative values, and overflow are refused
/// instead of being silently narrowed by `as u32`. Domain-specific lower
/// bounds remain with the caller so it can preserve a more useful diagnostic.
pub fn opt_u32(args: &Value, key: &str) -> Result<Option<u32>, CallToolResult> {
    let value = match &args[key] {
        Value::Null => return Ok(None),
        value => value,
    };
    let Some(number) = value.as_f64() else {
        return Err(invalid_arg(key, "must be a non-negative integer"));
    };
    if number < 0.0 || number.fract() != 0.0 {
        return Err(invalid_arg(key, "must be a non-negative integer"));
    }
    if number > f64::from(u32::MAX) {
        return Err(invalid_arg(key, "is out of range for a 32-bit unit number"));
    }
    Ok(Some(number as u32))
}

/// Extract a required array argument. Returns a structured `InvalidArgument`
/// error result if missing or not an array.
///
/// An *empty* array is accepted: `[]` is a caller saying "operate on nothing",
/// which is a coherent request. Omitting the argument is not — that is the
/// caller forgetting to say what to operate on, and the two must not look the
/// same to a tool that then reports success (#218).
pub fn require_array<'a>(args: &'a Value, key: &str) -> Result<&'a Vec<Value>, CallToolResult> {
    args[key]
        .as_array()
        .ok_or_else(|| invalid_arg(key, "missing or not an array"))
}

/// Extract a required non-negative integer argument. Returns a structured
/// `InvalidArgument` error result if missing or not one.
pub fn require_u64(args: &Value, key: &str) -> Result<u64, CallToolResult> {
    args[key]
        .as_u64()
        .ok_or_else(|| invalid_arg(key, "missing or not a non-negative integer"))
}

/// KiCad answers `AS_NOT_READY` while it starts, and for as long as a modal
/// dialog holds it, such as the first-run wizard (#225).
pub const NOT_READY_NOTE: &str = "KiCad answered AS_NOT_READY. It is either still \
     starting or held by a modal dialog (the first-run wizard, a message box); if it keeps \
     answering this, look at the screen and close the dialog.";

/// `ipc_failure` evidence for a response that pinged KiCad: `null` when the
/// Ping succeeded with `AS_OK`, otherwise `{kind, message}` naming why it did
/// not (#532), plus a `note` when KiCad answered `AS_NOT_READY`. A request that did not complete is a `request_failed` failure,
/// not a success, whether or not it reached KiCad.
///
/// `kind` comes from the typed [`copperpour_ipc::PingOutcome`] — never from the
/// message — so a caller can branch on it: `not_configured`, `no_listener`,
/// `access_denied`, `handshake_failed`, `transport_error`, or
/// `request_failed` for a request that did not complete and may have reached
/// the endpoint (an explicit KiCad status in `message` proves receipt).
pub fn ipc_failure_evidence(outcome: &copperpour_ipc::PingOutcome) -> Value {
    ipc_failure_evidence_with_endpoint(None, outcome)
}

/// Same as [`ipc_failure_evidence`], also carrying endpoint provenance (redacted
/// address or ambiguous candidates) into `recovery`.
pub fn ipc_failure_evidence_for_endpoint(
    endpoint: &IpcEndpoint,
    outcome: &copperpour_ipc::PingOutcome,
) -> Value {
    ipc_failure_evidence_with_endpoint(Some(endpoint), outcome)
}

fn ipc_failure_evidence_with_endpoint(
    endpoint: Option<&IpcEndpoint>,
    outcome: &copperpour_ipc::PingOutcome,
) -> Value {
    match (outcome.failure_kind(), outcome.failure_message()) {
        (Some(kind), Some(message)) => {
            let recovery = ipc_recovery::for_ping_outcome(endpoint, outcome);
            let mut body = serde_json::json!({
                "kind": kind,
                "message": message,
            });
            if outcome.kicad_not_ready() {
                body["note"] = Value::String(NOT_READY_NOTE.to_string());
            }
            if let Some(recovery) = recovery {
                body["recovery"] = serde_json::to_value(recovery).unwrap_or(Value::Null);
            }
            body
        }
        _ => Value::Null,
    }
}

/// A required argument was absent or the wrong type.
///
/// Carried inside the `anyhow::Error` that [`get_path`] returns so the MCP
/// dispatch layer can report `invalid_argument` naming the field, the same as
/// [`require_str`], without `get_path`'s 171 call sites changing shape.
///
/// Classify by downcasting, never by matching the message — the same rule
/// `copperpour_ipc::TransportUnreachable` follows (#194).
#[derive(Debug)]
pub struct MissingArgument {
    pub field: String,
}

impl std::fmt::Display for MissingArgument {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Missing required argument: '{}'", self.field)
    }
}

impl std::error::Error for MissingArgument {}

impl MissingArgument {
    /// The field named by the first [`MissingArgument`] in `error`'s chain.
    pub fn field_in(error: &anyhow::Error) -> Option<&str> {
        error
            .chain()
            .find_map(|cause| cause.downcast_ref::<Self>())
            .map(|missing| missing.field.as_str())
    }
}

/// Extract a required path string and return it as a PathBuf, using
/// `anyhow::Error`. Use this variant with `?` inside handlers that return
/// `anyhow::Result`.
///
/// A missing or non-string argument carries [`MissingArgument`], which the
/// dispatch layer reports as `invalid_argument` naming the field. A path that
/// is present but unusable — absent on disk, wrong extension — is not this
/// error: that is the handler trying and failing, and stays a handler error or
/// a `FileNotFound` (#194).
pub fn get_path(args: &Value, key: &str) -> anyhow::Result<std::path::PathBuf> {
    let s = args[key].as_str().ok_or_else(|| {
        anyhow::Error::new(MissingArgument {
            field: key.to_string(),
        })
    })?;
    Ok(std::path::PathBuf::from(s))
}

/// Project name used in symbol/sheet `(instances (project "..." ...))` entries:
/// the schematic's file stem, matching what eeschema writes when it saves a
/// standalone root sheet.
pub fn project_name_for(sch_path: &std::path::Path) -> String {
    sch_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

/// Minimal valid blank schematic, with a freshly generated root `(uuid ...)`.
/// The root UUID is mandatory: KiCAD's netlister resolves symbol instance
/// paths against it and silently forms no wire-only nets when it's missing.
pub fn blank_schematic_template() -> String {
    copperpour_sexp::schematic::format_blank_schematic()
}

/// Same, on a caller-chosen paper size — validate the name first.
pub fn blank_schematic_template_with_paper(size: &str, portrait: bool) -> String {
    copperpour_sexp::schematic::format_blank_schematic_with_paper(size, portrait)
}

/// Root UUID of a loaded schematic, assigning a fresh one when the file
/// predates root UUIDs being written — the file is repaired on its next
/// overwrite. Instance paths are built as "/<root-uuid>[/<sheet-uuid>…]".
pub fn ensure_root_uuid(sch: &mut copperpour_schematic_editor::Schematic) -> String {
    match &sch.uuid {
        Some(u) => u.clone(),
        None => {
            let u = copperpour_sexp::writer::new_uuid();
            sch.uuid = Some(u.clone());
            u
        }
    }
}

/// Every pin placed on the sheet, paired with the transform that put it there.
///
/// Unit-aware: a multi-unit library symbol superimposes every unit's pins on
/// one placement, so an instance of unit 1 must not report unit 2's pins (#35).
/// The same goes for the pins of a body style the instance does not draw.
pub fn placed_pins(
    tree: &copperpour_sexp::SexpNode,
) -> Vec<(
    copperpour_sexp::schematic::LibPin,
    copperpour_sexp::geometry::PinTransform,
)> {
    placed_pins_by_reference(tree)
        .into_iter()
        .flat_map(|(_, pins)| pins)
        .collect()
}

/// Whether a reference belongs to a symbol that names a net rather than
/// consuming one — a power symbol, a `PWR_FLAG`. KiCAD prefixes those with `#`
/// and keeps them out of the netlist as components.
///
/// Deliberately not `LabelKind::PowerSymbol`, which `extract_power_symbol_labels`
/// derives from the `(power)` marker plus a `power_in` pin: `PWR_FLAG`'s pin is
/// `power_out`, so that test lets it through, and a caller counting what a net
/// actually reaches wants it out too.
pub fn is_power_symbol_reference(reference: &str) -> bool {
    reference.starts_with('#')
}

/// Each placed symbol instance with the pins it put on the sheet, as
/// [`placed_pins_by_reference`] reports them.
pub type PlacedPinsByReference = Vec<(copperpour_sexp::schematic::SymbolInstance, UnitPins)>;

/// The pins one placed unit puts on the sheet, each with its placement.
pub type UnitPins = Vec<(
    copperpour_sexp::schematic::LibPin,
    copperpour_sexp::geometry::PinTransform,
)>;

/// [`placed_pins`], grouped under the instance that placed each unit, for
/// callers that report pins by name rather than position. The whole instance
/// is returned because a caller reporting a pin usually wants its reference
/// *and* something else about the component — value, uuid, unit — and a
/// reference alone collapses on a pre-annotation sheet where every part is
/// `R?`.
pub fn placed_pins_by_reference(tree: &copperpour_sexp::SexpNode) -> PlacedPinsByReference {
    placed_symbols_with_pins(tree, false)
        .into_iter()
        .filter_map(|(inst, pins)| Some((inst, pins?)))
        .collect()
}

/// The legacy placement geometry, with the selected pin function for power drivers.
pub fn placed_pins_for_power_drivers(tree: &copperpour_sexp::SexpNode) -> PlacedPinsByReference {
    placed_symbols_with_pins(tree, true)
        .into_iter()
        .filter_map(|(inst, pins)| Some((inst, pins?)))
        .collect()
}

/// Every placed symbol instance with its pins, or `None` where its library
/// definition is not embedded.
fn placed_symbols_with_pins(
    tree: &copperpour_sexp::SexpNode,
    resolve_alternates: bool,
) -> Vec<(copperpour_sexp::schematic::SymbolInstance, Option<UnitPins>)> {
    use copperpour_sexp::schematic::{
        extract_lib_pins_for_unit_and_body_style, extract_placed_pins, find_lib_symbol,
        symbol_instance,
    };
    let lib_syms = tree
        .find("lib_symbols")
        .map(|n| n.find_all("symbol"))
        .unwrap_or_default();
    tree.find_all("symbol")
        .into_iter()
        .filter_map(|node| {
            let inst = symbol_instance(node)?;
            // find_lib_symbol, not a lib_id match: an instance carrying a
            // (lib_name …) is a sheet-local derived symbol whose pins can sit
            // elsewhere than the base definition's (#143).
            let pins = find_lib_symbol(&lib_syms, &inst).map(|sym| {
                let t = inst.pin_transform();
                let pins = if resolve_alternates {
                    extract_placed_pins(node, sym, inst.unit)
                } else {
                    extract_lib_pins_for_unit_and_body_style(sym, inst.unit, inst.body_style)
                };
                pins.into_iter().map(|p| (p, t)).collect()
            });
            Some((inst, pins))
        })
        .collect()
}

pub use copperpour_sexp::schematic::symbol_body_style;

/// Resolve the pins actually drawn by the selected unit and body style.
pub fn drawn_symbol_pins(tree: &copperpour_sexp::SexpNode) -> Option<PlacedPinsByReference> {
    drawn_symbol_pin_inventory(tree).into_iter().collect()
}

/// An entry for each placed symbol, including unresolved ones.
pub fn drawn_symbol_pin_inventory(
    tree: &copperpour_sexp::SexpNode,
) -> Vec<Option<(copperpour_sexp::schematic::SymbolInstance, UnitPins)>> {
    drawn_pin_inventory(tree, false)
}

/// Saved geometry with the selected pin function for power drivers.
pub fn drawn_pins_for_power_drivers(
    tree: &copperpour_sexp::SexpNode,
) -> Vec<Option<(copperpour_sexp::schematic::SymbolInstance, UnitPins)>> {
    drawn_pin_inventory(tree, true)
}

pub fn drawn_pin_inventory(
    tree: &copperpour_sexp::SexpNode,
    resolve_alternates: bool,
) -> Vec<Option<(copperpour_sexp::schematic::SymbolInstance, UnitPins)>> {
    use copperpour_sexp::schematic::{
        find_lib_symbol, resolve_lib_pins_for_unit_and_body_style,
        resolve_placed_pins_for_unit_and_body_style, symbol_instance,
    };
    let lib_syms = tree
        .find("lib_symbols")
        .map(|n| n.find_all("symbol"))
        .unwrap_or_default();
    tree.find_all("symbol")
        .into_iter()
        .map(|node| {
            let inst = symbol_instance(node)?;
            if ![inst.x, inst.y, inst.rotation]
                .into_iter()
                .all(f64::is_finite)
            {
                return None;
            }
            let lib = find_lib_symbol(&lib_syms, &inst)?;
            let transform = inst.pin_transform();
            let style = symbol_body_style(node);
            let pins = if resolve_alternates {
                resolve_placed_pins_for_unit_and_body_style(node, lib, inst.unit, style)?
            } else {
                resolve_lib_pins_for_unit_and_body_style(lib, inst.unit, style)?
            };
            Some((inst, pins.into_iter().map(|pin| (pin, transform)).collect()))
        })
        .collect()
}

/// One placed pin a reference + pin number names, as [`PlacedPins::resolve`]
/// found it.
pub struct NamedPin {
    pub pin: copperpour_sexp::schematic::LibPin,
    pub t: copperpour_sexp::geometry::PinTransform,
    pub instance_uuid: Option<String>,
}

impl NamedPin {
    pub fn endpoint(&self) -> (f64, f64) {
        copperpour_sexp::schematic::pin_endpoint(&self.pin, self.t)
    }

    pub fn outward(&self) -> f64 {
        copperpour_sexp::schematic::pin_outward_direction(&self.pin, self.t)
    }
}

/// Why a reference + pin number names no single placed pin.
pub enum PinRefusal {
    /// No such component or pin, or a copy whose pins cannot be read.
    Stale { target: String, reason: String },
    /// More than one placed pin: a duplicated reference, or a pin drawn on
    /// two placed units.
    Ambiguous {
        target: String,
        candidates: Vec<String>,
    },
}

impl PinRefusal {
    /// One line for a batch tool's `errors` list.
    pub fn describe(&self) -> String {
        match self {
            Self::Stale { target, reason } => format!("{target}: {reason}"),
            Self::Ambiguous { target, candidates } => format!(
                "{target} names more than one placed pin: {}",
                candidates.join(", ")
            ),
        }
    }

    /// The structured refusal: `cannot <action> <target>`, and for an
    /// ambiguous pin, `recovery` is the sentence saying how to pick one.
    pub fn result(self, action: &str, recovery: &str) -> CallToolResult {
        match self {
            Self::Stale { target, reason } => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::StaleTarget {
                    target: target.clone(),
                    reason: reason.clone(),
                },
                format!("cannot {action} {target}: {reason}. Nothing was written."),
            ),
            Self::Ambiguous { target, candidates } => {
                let message = format!(
                    "{target} names more than one placed pin: {}. {recovery} Nothing was \
                     written.",
                    candidates.join(", ")
                );
                CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::AmbiguousTarget { target, candidates },
                    message,
                )
            }
        }
    }
}

/// Every placed symbol of a sheet with its pins, for resolving pins by
/// reference and number.
pub struct PlacedPins {
    symbols: Vec<(copperpour_sexp::schematic::SymbolInstance, Option<UnitPins>)>,
}

impl PlacedPins {
    pub fn new(tree: &copperpour_sexp::SexpNode) -> Self {
        Self {
            symbols: placed_symbols_with_pins(tree, false),
        }
    }

    pub fn from_drawn(pins: PlacedPinsByReference) -> Self {
        Self {
            symbols: pins
                .into_iter()
                .map(|(inst, pins)| (inst, Some(pins)))
                .collect(),
        }
    }

    /// The one pin `reference` + `pin_number` names. A duplicated reference,
    /// or a pin drawn on two placed units, is refused rather than resolved to
    /// whichever comes first in the file, so nothing lands on a pin the
    /// caller did not choose.
    pub fn resolve(&self, reference: &str, pin_number: &str) -> Result<NamedPin, PinRefusal> {
        let target = format!("{reference} pin {pin_number}");
        let stale = |reason: String| PinRefusal::Stale {
            target: target.clone(),
            reason,
        };
        let copies: Vec<_> = self
            .symbols
            .iter()
            .filter(|(inst, _)| inst.reference == reference)
            .collect();
        if copies.is_empty() {
            return Err(stale(format!("component {reference} is not present")));
        }
        // An instance whose definition is missing may be the one carrying the pin.
        if copies.iter().any(|(_, pins)| pins.is_none()) {
            return Err(stale(format!(
                "a placed unit of {reference} has no embedded library definition"
            )));
        }

        let mut found: Vec<(&copperpour_sexp::schematic::SymbolInstance, NamedPin)> = Vec::new();
        for (inst, pins) in &copies {
            for (pin, t) in pins
                .iter()
                .flatten()
                .filter(|(p, _)| p.number == pin_number)
            {
                let named = NamedPin {
                    pin: pin.clone(),
                    t: *t,
                    instance_uuid: inst.uuid.clone(),
                };
                let (x, y) = named.endpoint();
                // Stacked pins sharing a number within one placed unit are one
                // connection point, not a choice.
                let stacked = found.iter().any(|(other, seen)| {
                    let (ox, oy) = seen.endpoint();
                    other.uuid == inst.uuid
                        && other.unit == inst.unit
                        && copperpour_sexp::geometry::points_coincident(ox, oy, x, y, 0.01)
                });
                if !stacked {
                    found.push((inst, named));
                }
            }
        }
        if found.len() > 1 {
            let candidates = found
                .iter()
                .map(|(inst, pin)| {
                    let (x, y) = pin.endpoint();
                    format!(
                        "unit {} {} at ({}, {})",
                        inst.unit,
                        inst.uuid.as_deref().unwrap_or("without uuid"),
                        copperpour_schematic_editor::types::fmt_f64(x),
                        copperpour_schematic_editor::types::fmt_f64(y)
                    )
                })
                .collect();
            return Err(PinRefusal::Ambiguous { target, candidates });
        }
        found.pop().map(|(_, pin)| pin).ok_or_else(|| {
            // Every placed unit was searched, not only the first (mixelpixx/Konnect#35).
            let mut units: Vec<u32> = copies.iter().map(|(inst, _)| inst.unit).collect();
            units.sort_unstable();
            units.dedup();
            stale(format!(
                "{reference} has no pin {pin_number} on placed {} {}",
                if units.len() == 1 { "unit" } else { "units" },
                units
                    .iter()
                    .map(|u| u.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })
    }
}

/// [`placed_pins_by_reference`], but only when *every* placed symbol resolved.
///
/// A `lib_symbols` lookup that failed is stale state, not evidence that the
/// symbol has no pins, so a caller deciding what is attached to a coordinate
/// must be able to tell the two apart. `None` says the sheet cannot answer;
/// it never means "no pins here".
pub fn resolved_placed_pins_by_reference(
    tree: &copperpour_sexp::SexpNode,
) -> Option<PlacedPinsByReference> {
    let grouped = placed_pins_by_reference(tree);
    let placed = copperpour_sexp::schematic::extract_symbol_instances(tree).len();
    (grouped.len() == placed).then_some(grouped)
}

/// The reason a sheet cannot answer for its own pins, shared by every caller
/// that refuses on [`resolved_placed_pins_by_reference`] returning `None`.
pub const UNRESOLVED_PIN_GEOMETRY: &str =
    "one or more placed symbols have unresolved library pin geometry";

/// [`placed_pins_by_reference`] when every placed symbol resolved, else each
/// placed symbol that did not, as `R1 (lib_id 'Device:R')`, once per symbol
/// and in sheet order (#1147).
///
/// The same rule as [`resolved_placed_pins_by_reference`], for callers whose
/// refusal names what is missing: a symbol whose library definition is not
/// embedded contributes no pins, so its pins, and the net a power symbol
/// names, would be missing from the answer with nothing to say so.
pub fn placed_pins_or_unresolved(
    tree: &copperpour_sexp::SexpNode,
) -> Result<PlacedPinsByReference, Vec<String>> {
    let mut placed = Vec::new();
    let mut unresolved: Vec<String> = Vec::new();
    for (instance, pins) in placed_symbols_with_pins(tree, false) {
        match pins {
            Some(pins) => placed.push((instance, pins)),
            None => {
                let named = match &instance.lib_name {
                    Some(lib_name) => format!(
                        "{} (lib_id '{}', lib_name '{lib_name}')",
                        instance.reference, instance.lib_id
                    ),
                    None => format!("{} (lib_id '{}')", instance.reference, instance.lib_id),
                };
                if !unresolved.contains(&named) {
                    unresolved.push(named);
                }
            }
        }
    }
    if unresolved.is_empty() {
        Ok(placed)
    } else {
        Err(unresolved)
    }
}

/// The reason a sheet cannot answer `what`, naming each placed symbol whose
/// library definition `lib_symbols` lacks ([`placed_pins_or_unresolved`]).
pub fn unresolved_symbols_reason(what: &str, unresolved: &[String]) -> String {
    format!(
        "Cannot {what}: {UNRESOLVED_PIN_GEOMETRY}; lib_symbols has no definition for {}",
        unresolved.join(", ")
    )
}

/// All symbol pin connection points in a parsed schematic tree. These drive
/// junction insertion, and a dot dropped on a phantom pin where two wires
/// cross would short them — hence [`placed_pins`]' unit-awareness.
pub fn all_pin_endpoints(tree: &copperpour_sexp::SexpNode) -> Vec<(f64, f64)> {
    placed_pins(tree)
        .into_iter()
        .map(|(p, t)| copperpour_sexp::schematic::pin_endpoint(&p, t))
        .collect()
}

/// Collect junction exits from already resolved symbol pins, sheet pins, and
/// bus-entry wire ends. This lets connectivity checks reuse the same pin positions.
pub fn junction_exits(
    by_reference: &PlacedPinsByReference,
    sheet_pins: impl IntoIterator<Item = (f64, f64)>,
    bus_entry_wire_ends: impl IntoIterator<Item = (f64, f64)>,
) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    for (_, pins) in by_reference {
        points
            .extend(dedup_points(pins.iter().map(|(pin, t)| {
                copperpour_sexp::schematic::pin_endpoint(pin, *t)
            })));
    }
    points.extend(sheet_pins);
    points.extend(bus_entry_wire_ends);
    points
}

/// `points` with each run of coincident points kept once, first one first.
pub fn dedup_points(points: impl IntoIterator<Item = (f64, f64)>) -> Vec<(f64, f64)> {
    let mut unique = Vec::new();
    for point in points {
        if !unique.iter().any(|&(x, y)| {
            copperpour_sexp::geometry::points_coincident(x, y, point.0, point.1, 0.01)
        }) {
            unique.push(point);
        }
    }
    unique
}

/// The direction leading away from the symbol body at `(x, y)`. `None` when
/// no pin sits there, or when stacked pins disagree about which way is out.
pub fn pin_outward_at(tree: &copperpour_sexp::SexpNode, x: f64, y: f64) -> Option<f64> {
    use copperpour_sexp::geometry::points_coincident;
    use copperpour_sexp::schematic::{pin_endpoint, pin_outward_direction};
    let mut found: Option<f64> = None;
    for (pin, t) in placed_pins(tree) {
        let (px, py) = pin_endpoint(&pin, t);
        if !points_coincident(px, py, x, y, 0.01) {
            continue;
        }
        let outward = pin_outward_direction(&pin, t);
        match found {
            Some(d) if d != outward => return None,
            _ => found = Some(outward),
        }
    }
    found
}

/// The stub directions, as name, unit offset, and the angle that offset points
/// along. Schematic Y grows downward, so "up" is negative. `"right"` leads:
/// it is the fallback for an unknown name and for an unresolvable `"auto"`.
const STUB_DIRECTIONS: [(&str, f64, f64, f64); 4] = [
    ("right", 1.0, 0.0, 0.0),
    ("up", 0.0, -1.0, 90.0),
    ("left", -1.0, 0.0, 180.0),
    ("down", 0.0, 1.0, 270.0),
];

/// A resolved stub direction: which way the wire leaves the anchor, and how to
/// orient the label at its far end.
#[derive(Clone, Copy)]
pub struct StubDirection {
    pub name: &'static str,
    /// Unit offset in schematic space (Y grows downward).
    pub dx: f64,
    pub dy: f64,
    pub label_rotation: f64,
}

impl StubDirection {
    /// Where a stub of `length` mm from `anchor` ends, and its label sits.
    pub fn end(&self, (x, y): (f64, f64), length: f64) -> (f64, f64) {
        use copperpour_sexp::geometry::round6;
        (round6(x + self.dx * length), round6(y + self.dy * length))
    }
}

/// Numbers in `text` with more than the six decimals KiCad writes, such as
/// `54.60999999999999` (#747).
#[cfg(any(test, feature = "test-support"))]
pub fn long_decimals(text: &str) -> Vec<&str> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .filter(|token| token.parse::<f64>().is_ok())
        .filter(|token| {
            token
                .split_once('.')
                .is_some_and(|(_, frac)| frac.len() > 6)
        })
        .collect()
}

/// Numbers in a JSON response that KiCad would not write: more than six
/// decimals, or an exponent such as `5e-17` (#747).
#[cfg(any(test, feature = "test-support"))]
pub fn noisy_numbers(value: &Value) -> Vec<String> {
    match value {
        Value::Number(number) => {
            let text = number.to_string();
            let noisy = text.contains(['e', 'E']) || !long_decimals(&text).is_empty();
            noisy.then_some(text).into_iter().collect()
        }
        Value::Array(items) => items.iter().flat_map(noisy_numbers).collect(),
        Value::Object(fields) => fields.values().flat_map(noisy_numbers).collect(),
        _ => Vec::new(),
    }
}

/// Resolve a `direction` argument against an already-known outward direction.
/// `"auto"` follows `outward`, falling back to `"right"` — the default before
/// `"auto"` existed — when the caller could not determine one.
pub fn stub_direction(direction: &str, outward: Option<f64>) -> StubDirection {
    use copperpour_sexp::schematic::horizontal_label_rotation;
    let row = match direction {
        // Outward angles are snapped to quadrants, so this compares exactly.
        "auto" => outward.and_then(|d| STUB_DIRECTIONS.iter().find(|r| r.3 == d)),
        name => STUB_DIRECTIONS.iter().find(|r| r.0 == name),
    }
    .unwrap_or(&STUB_DIRECTIONS[0]);
    StubDirection {
        name: row.0,
        dx: row.1,
        dy: row.2,
        label_rotation: horizontal_label_rotation(row.3),
    }
}

/// The directions a stub may take, best first (#117): the one named, or with
/// `auto` the outward one and then the two across it, never back over the
/// symbol. With no outward direction known, all four are tried. A stub turned
/// up or down keeps the outward label rotation, so its text still runs away
/// from the symbol.
pub fn stub_directions(direction: &str, outward: Option<f64>) -> Vec<StubDirection> {
    let first = stub_direction(direction, outward);
    if direction != "auto" {
        return vec![first];
    }
    let back = outward.map(|d| (d + 180.0) % 360.0);
    let rest = STUB_DIRECTIONS
        .iter()
        .filter(|r| r.0 != first.name && Some(r.3) != back)
        .map(|r| {
            let mut dir = stub_direction(r.0, outward);
            if let (Some(d), true) = (outward, r.1 == 0.0) {
                dir.label_rotation = copperpour_sexp::schematic::horizontal_label_rotation(d);
            }
            dir
        });
    std::iter::once(first).chain(rest).collect()
}

/// Add junction dots for pins of `reference` that land mid-segment on a wire.
/// KiCad connects a pin mid-wire only through a junction dot (verified with
/// kicad-cli 10: a junction alone connects; splitting the wire is unnecessary).
/// Returns the junction positions added.
pub fn add_pin_midwire_junctions(
    sch_path: &std::path::Path,
    reference: &str,
) -> anyhow::Result<Vec<(f64, f64)>> {
    use copperpour_sexp::geometry::{point_on_segment, points_coincident};
    use copperpour_sexp::schematic::{
        extract_junctions, extract_lib_pins_for_unit_and_body_style, extract_symbol_instances,
        extract_wires, find_lib_symbol, pin_endpoint, read_schematic,
    };
    let tol = 0.01;
    let (_, tree) = read_schematic(sch_path)?;
    let wires = extract_wires(&tree);
    if wires.is_empty() {
        return Ok(Vec::new());
    }
    let junctions = extract_junctions(&tree);
    let lib_syms = tree
        .find("lib_symbols")
        .map(|n| n.find_all("symbol"))
        .unwrap_or_default();
    let mut to_add: Vec<(f64, f64)> = Vec::new();
    for inst in extract_symbol_instances(&tree)
        .iter()
        .filter(|i| i.reference == reference)
    {
        let Some(sym) = find_lib_symbol(&lib_syms, inst) else {
            continue;
        };
        let t = inst.pin_transform();
        // Only drawn pins, for the same reason as all_pin_endpoints: this one
        // writes to the user's file, so a phantom-pin junction is a real defect.
        for pin in extract_lib_pins_for_unit_and_body_style(sym, inst.unit, inst.body_style) {
            let (px, py) = pin_endpoint(&pin, t);
            let mid_wire = wires.iter().any(|w| {
                point_on_segment(px, py, w.x1, w.y1, w.x2, w.y2, tol)
                    && !points_coincident(px, py, w.x1, w.y1, tol)
                    && !points_coincident(px, py, w.x2, w.y2, tol)
            });
            let already = junctions
                .iter()
                .chain(to_add.iter())
                .any(|(jx, jy)| points_coincident(px, py, *jx, *jy, tol));
            if mid_wire && !already {
                to_add.push((px, py));
            }
        }
    }
    if !to_add.is_empty() {
        let mut sch = copperpour_schematic_editor::Schematic::load(sch_path)?;
        for &(x, y) in &to_add {
            sch.add_junction(x, y);
        }
        sch.overwrite()?;
    }
    Ok(to_add)
}

/// A symbol-instance property positioned in absolute sheet coordinates, with
/// eeschema's default 1.27mm font. The `(at)` node is mandatory: a property
/// written without one is defaulted to the sheet origin by KiCAD, which is how
/// every `#PWR` reference used to pile up in the top-left corner (PR #95).
///
/// Hidden properties get KiCAD 10's property-level `(hide yes)` — a sibling
/// before `(effects)`, exactly as eeschema writes instances (PR #96); the
/// legacy hide-inside-effects form renders the same but round-trips dirty.
///
/// `justify` comes from the library field and is written through unchanged,
/// like the angle in [`field_at`]: it is expressed in the text's own frame, so
/// it stays true however the instance is rotated. Centred fields write no
/// `(justify …)`, which is how KiCad spells centred.
pub fn positioned_property(
    name: &str,
    value: &str,
    x: f64,
    y: f64,
    rotation: f64,
    hide: bool,
    justify: copperpour_schematic_editor::library::FieldJustify,
) -> copperpour_schematic_editor::Property {
    use copperpour_schematic_editor::sexp::{SexpNode, atom};
    use copperpour_schematic_editor::types::fmt_f64;

    let mut prop = copperpour_schematic_editor::Property::new(name, value);
    prop.sub_nodes.push(SexpNode::List(vec![
        atom("at"),
        atom(fmt_f64(x)),
        atom(fmt_f64(y)),
        atom(fmt_f64(rotation)),
    ]));
    if hide {
        prop.sub_nodes
            .push(SexpNode::List(vec![atom("hide"), atom("yes")]));
    }
    let mut effects = vec![
        atom("effects"),
        SexpNode::List(vec![
            atom("font"),
            SexpNode::List(vec![atom("size"), atom("1.27"), atom("1.27")]),
        ]),
    ];
    let tokens = justify.tokens();
    if !tokens.is_empty() {
        let mut node = vec![atom("justify")];
        node.extend(tokens.into_iter().map(atom));
        effects.push(SexpNode::List(node));
    }
    prop.sub_nodes.push(SexpNode::List(effects));
    prop
}

/// Sheet-space `(x, y, rotation)` for one instance field, from its library
/// anchor (#101).
///
/// The two halves are stored differently, which is easy to get backwards:
///
/// - **Position is absolute.** The anchor is library space (Y-up), the file
///   wants sheet space (Y-down), so it goes through the same
///   flip-rotate-mirror-translate as a pin —
///   [`transform_pin`](copperpour_sexp::geometry::transform_pin) is that math.
///   This is what carries a label around with a rotated body instead of
///   leaving it beside the wrong edge.
/// - **Angle is relative.** KiCad adds the symbol's own rotation to a field's
///   stored angle when it draws, so the library value is written through
///   unchanged. Rotating it here too would double-count: verified by
///   rendering a 90°-rotated `Device:R` with `kicad-cli sch export svg` —
///   stored 0° draws the reference *vertically* over the horizontal body,
///   stored 90° (the library's own value) draws it horizontally above it.
///
/// `fallback` is a library-space anchor too, used when the library defines
/// none, so both halves behave identically either way.
///
/// The angle folds into 0°..180°: a field is horizontal or vertical, never
/// upside down.
pub fn field_at(
    anchor: Option<(f64, f64, f64)>,
    fallback: (f64, f64, f64),
    t: copperpour_sexp::geometry::PinTransform,
) -> (f64, f64, f64) {
    let (ax, ay, arot) = anchor.unwrap_or(fallback);
    let (x, y) = copperpour_sexp::geometry::transform_pin(ax, ay, t);
    (x, y, arot.rem_euclid(180.0))
}

/// Library-space fallback anchors matching the pre-#101 hardcoded placement:
/// Reference 3.81mm above the origin, Value 3.81mm below. Y is negated on the
/// way to sheet coords, hence the sign flip against the old literals.
pub const FALLBACK_REFERENCE_AT: (f64, f64, f64) = (0.0, 3.81, 0.0);
pub const FALLBACK_VALUE_AT: (f64, f64, f64) = (0.0, -3.81, 0.0);

// ─── Response helpers ────────────────────────────────────────────────────────

/// Read a presentation limit without narrowing through `u64` or silently
/// defaulting malformed direct calls. JSON Schema also accepts integral floats.
pub fn response_limit(args: &serde_json::Value, default: usize) -> Result<usize, CallToolResult> {
    match args.get("limit") {
        None => Ok(default),
        Some(value) => match value.as_f64() {
            Some(limit) if limit >= 0.0 && limit.fract() == 0.0 => Ok(limit as usize),
            _ => Err(invalid_arg("limit", "expected a non-negative integer")),
        },
    }
}

/// The first `limit` entries of a list a response renders, with how many it
/// holds (#69), for the `shown` and `truncated` that `run_drc` reports
/// beside its list.
///
/// Bound only what is rendered: a list that is hashed or applied stays whole
/// beside its response.
#[derive(Debug, PartialEq)]
pub struct BoundedList<'a, T> {
    pub count: usize,
    pub shown: usize,
    pub truncated: bool,
    pub items: &'a [T],
}

impl<'a, T> BoundedList<'a, T> {
    pub fn new(items: &'a [T], limit: usize) -> Self {
        let shown = items.len().min(limit);
        Self {
            count: items.len(),
            shown,
            truncated: shown < items.len(),
            items: &items[..shown],
        }
    }
}

#[cfg(test)]
mod bounded_list_tests {
    use super::BoundedList;

    #[test]
    fn bounded_response_limit_accepts_integral_numbers_and_refuses_bad_direct_calls() {
        for (args, expected) in [
            (serde_json::json!({}), 50),
            (serde_json::json!({"limit":0}), 0),
            (serde_json::json!({"limit":1.0}), 1),
            (serde_json::json!({"limit": u64::MAX}), usize::MAX),
        ] {
            assert_eq!(super::response_limit(&args, 50).unwrap(), expected);
        }
        for limit in [
            serde_json::json!(-1),
            serde_json::json!(1.5),
            serde_json::json!(null),
            serde_json::json!("1"),
            serde_json::json!(true),
        ] {
            assert!(super::response_limit(&serde_json::json!({"limit": limit}), 50).is_err());
        }
    }

    #[test]
    fn a_list_over_its_limit_shows_the_first_entries_and_counts_them_all() {
        assert_eq!(
            BoundedList::new(&[1, 2, 3], 2),
            BoundedList {
                count: 3,
                shown: 2,
                truncated: true,
                items: &[1, 2],
            }
        );
    }

    #[test]
    fn a_list_within_its_limit_is_shown_whole() {
        for limit in [3, 4, usize::MAX] {
            assert_eq!(
                BoundedList::new(&[1, 2, 3], limit),
                BoundedList {
                    count: 3,
                    shown: 3,
                    truncated: false,
                    items: &[1, 2, 3],
                },
                "limit {limit}"
            );
        }
    }

    #[test]
    fn a_limit_of_zero_shows_only_the_count() {
        assert_eq!(
            BoundedList::new(&[1, 2, 3], 0),
            BoundedList {
                count: 3,
                shown: 0,
                truncated: true,
                items: &[],
            }
        );
        assert!(!BoundedList::<i32>::new(&[], 0).truncated);
    }
}

// ─── Schematic text helpers ──────────────────────────────────────────────────

/// Byte range of the placed `(symbol …)` block whose Reference property is
/// `reference`, for the text-editing tool paths.
///
/// Works regardless of indentation — eeschema saves with tabs, this crate's
/// writer uses two spaces — and skips library definitions inside `lib_symbols`,
/// which carry a Reference property of their own (`"R"`, `"#PWR"`, or whatever
/// a hand-authored library sets) but never a `lib_id`. Only placed instances
/// have one, so that's the discriminator.
pub fn find_symbol_instance_block(content: &str, reference: &str) -> Option<(usize, usize)> {
    find_all_symbol_instance_blocks(content, reference)
        .into_iter()
        .next()
}

/// Byte ranges of *every* placed `(symbol …)` block whose Reference property is
/// `reference`, in file order.
///
/// A multi-unit part is placed as one instance **per unit**, and every instance
/// repeats the same reference — a 74HC14 is seven `U6` blocks. Anything the
/// units share rather than own (a field value, the part's very existence) has to
/// be applied to all of them: eeschema writes a field edit into every unit, and
/// deleting one unit's block leaves the rest behind as orphans. Use this rather
/// than [`find_symbol_instance_block`] wherever the operation is about the
/// *component*; the singular form is for operations about one placement.
pub fn find_all_symbol_instance_blocks(content: &str, reference: &str) -> Vec<(usize, usize)> {
    let ref_search = format!(r#"(property "Reference" "{reference}""#);
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    let mut from = 0usize;

    while let Some(rel) = content[from..].find(&ref_search) {
        let ref_pos = from + rel;
        if let Some((start, end)) =
            copperpour_sexp::writer::find_enclosing_block(content, "symbol", ref_pos)
        {
            // Skip lib_symbols definitions: they carry a Reference property of
            // their own but never a lib_id.
            if content[start..end].contains("(lib_id ") && !blocks.iter().any(|&(s, _)| s == start)
            {
                blocks.push((start, end));
            }
        }
        from = ref_pos + ref_search.len();
    }
    blocks
}

#[cfg(test)]
mod symbol_block_tests {
    use super::*;

    /// Instance blocks as eeschema writes them: tab-indented, and preceded by a
    /// lib_symbols definition carrying its own Reference property.
    const EESCHEMA_STYLE: &str = "(kicad_sch\n\t(lib_symbols\n\t\t(symbol \"Device:R\"\n\t\t\t(property \"Reference\" \"R\"\n\t\t\t\t(at 2.032 0 90)\n\t\t\t)\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(at 100 80 0)\n\t\t(property \"Reference\" \"R1\"\n\t\t\t(at 102 78 0)\n\t\t)\n\t\t(property \"Value\" \"10k\"\n\t\t\t(at 102 82 0)\n\t\t)\n\t)\n)\n";

    /// Same shape, two-space indented, as this crate's writer emits.
    const COPPERPOUR_STYLE: &str = "(kicad_sch\n  (lib_symbols\n    (symbol \"Device:R\"\n      (property \"Reference\" \"R\"\n        (at 2.032 0 90)\n      )\n    )\n  )\n  (symbol\n    (lib_id \"Device:R\")\n    (at 100 80 0)\n    (property \"Reference\" \"R1\"\n      (at 102 78 0)\n    )\n  )\n)\n";

    #[test]
    fn finds_instance_in_tab_indented_file() {
        let (start, end) = find_symbol_instance_block(EESCHEMA_STYLE, "R1").expect("R1 block");
        let block = &EESCHEMA_STYLE[start..end];
        assert!(block.starts_with("(symbol"));
        assert!(block.contains("(lib_id \"Device:R\")"));
        assert!(block.contains("\"R1\""));
        assert!(
            block.contains("\"10k\""),
            "block must span the whole symbol"
        );
    }

    #[test]
    fn finds_instance_in_space_indented_file() {
        let (start, end) = find_symbol_instance_block(COPPERPOUR_STYLE, "R1").expect("R1 block");
        assert!(COPPERPOUR_STYLE[start..end].contains("(lib_id \"Device:R\")"));
    }

    #[test]
    fn library_definition_is_not_mistaken_for_an_instance() {
        // A hand-authored library whose default Reference matches a placed
        // instance's designator must not shadow the instance.
        let sch = "(kicad_sch\n\t(lib_symbols\n\t\t(symbol \"Custom:Thing\"\n\t\t\t(property \"Reference\" \"U1\"\n\t\t\t\t(at 0 0 0)\n\t\t\t)\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Custom:Thing\")\n\t\t(property \"Reference\" \"U1\"\n\t\t\t(at 5 5 0)\n\t\t)\n\t)\n)\n";
        let (start, end) = find_symbol_instance_block(sch, "U1").expect("instance");
        assert!(
            sch[start..end].contains("(lib_id "),
            "must skip the lib_symbols definition and return the placed instance"
        );
    }

    #[test]
    fn unknown_reference_is_none() {
        assert!(find_symbol_instance_block(EESCHEMA_STYLE, "R99").is_none());
    }

    #[test]
    fn reference_prefix_does_not_match_longer_designator() {
        // "R1" must not match the R12 instance.
        let sch = "(kicad_sch\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(property \"Reference\" \"R12\"\n\t\t\t(at 1 1 0)\n\t\t)\n\t)\n)\n";
        assert!(find_symbol_instance_block(sch, "R1").is_none());
    }

    #[test]
    fn lib_symbol_name_unescapes_quotes_and_backslashes() {
        assert_eq!(
            lib_symbol_name("(symbol \"Lib:A\\\"B\" (in_bom yes))").as_deref(),
            Some("Lib:A\"B")
        );
        assert_eq!(
            lib_symbol_name("(symbol\n\t\"Lib:A\\\\nB\" (in_bom yes))").as_deref(),
            Some("Lib:A\\nB")
        );
    }
}

#[cfg(test)]
mod arg_helper_tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;
    use serde_json::json;

    #[test]
    fn require_str_missing_produces_structured_invalid_argument() {
        let args = json!({});
        let err = require_str(&args, "path").expect_err("should fail");
        assert!(err.is_error);
        assert_eq!(
            extract_error_kind(&err).as_deref(),
            Some("invalid_argument")
        );
        // The body carries the field name so clients can branch.
        let body = match &err.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!(),
        };
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["error"]["field"], "path");
    }

    #[test]
    fn require_f64_non_number_produces_structured_invalid_argument() {
        let args = json!({ "x": "not a number" });
        let err = require_f64(&args, "x").expect_err("should fail");
        assert_eq!(
            extract_error_kind(&err).as_deref(),
            Some("invalid_argument")
        );
    }

    #[test]
    fn require_str_present_returns_value() {
        let args = json!({ "name": "ok" });
        let v = require_str(&args, "name").expect("should parse");
        assert_eq!(v, "ok");
    }
}

// ─── KiCAD config directory detection ────────────────────────────────────────

/// `path`, or the refusal naming `what` when the user's home directory is
/// unknown and there is no per-user path (#171).
pub fn require_user_path(
    path: Option<std::path::PathBuf>,
    what: &str,
    operation: &str,
) -> Result<std::path::PathBuf, CallToolResult> {
    path.ok_or_else(|| {
        let message = format!("Cannot locate {what}: {}.", crate::app_dirs::NO_USER_DIR);
        CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::PlanBlocked {
                operation: operation.to_owned(),
                reasons: vec![message.clone()],
            },
            message,
        )
    })
}

/// KiCad's user config dir: the one of the KiCad version the server runs against
/// (#1679), or the newest `MAJOR.MINOR` under the base when that version is
/// unknown (#138); `None` when no base is known.
pub fn kicad_config_dir() -> Option<std::path::PathBuf> {
    let config_home = std::env::var_os("KICAD_CONFIG_HOME");
    let base = choose_kicad_config_base(config_home.as_deref(), kicad_config_base())?;
    Some(select_kicad_config_dir(
        &base,
        crate::kicad_install::running_version(),
    ))
}

/// Whether "Enable KiCad API" is on in the preferences of the KiCad with this
/// `MAJOR.MINOR`, open or not: KiCad saves them as soon as the dialog closes.
/// `None` when they cannot be found or read, as for a KiCad never opened.
pub fn kicad_api_enabled(version: &str) -> Option<bool> {
    let config_home = std::env::var_os("KICAD_CONFIG_HOME");
    // KiCad follows this variable on Linux. Without it, a file left behind in
    // `~/.config` would be taken for the current one.
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let platform_base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("kicad"))
        .or_else(kicad_config_base);
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let platform_base = kicad_config_base();
    let base = choose_kicad_config_base(config_home.as_deref(), platform_base)?;
    let settings = std::fs::read(base.join(version).join("kicad_common.json")).ok()?;
    let settings: serde_json::Value = serde_json::from_slice(&settings).ok()?;
    settings["api"]["enable_server"].as_bool()
}

/// An absolute `KICAD_CONFIG_HOME` (KiCad appends its version dir to it too), else `platform_base`.
fn choose_kicad_config_base(
    config_home: Option<&std::ffi::OsStr>,
    platform_base: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    match config_home.map(std::path::PathBuf::from) {
        Some(home) if home.is_absolute() => Some(home),
        _ => platform_base,
    }
}

/// The `running` version's subdir of `base`, also when it does not exist yet:
/// KiCad creates its own and never reads another version's. With no known
/// version, the highest `MAJOR.MINOR` subdir (10.99 beats 10.0, 11.0 beats
/// 10.99), else `base/10.0`.
fn select_kicad_config_dir(
    base: &std::path::Path,
    running: Option<(u32, u32)>,
) -> std::path::PathBuf {
    if let Some((major, minor)) = running {
        return base.join(format!("{major}.{minor}"));
    }
    crate::kicad_install::version_subdirs_newest_first(base)
        .into_iter()
        .next()
        .map(|(_, dir)| dir)
        .unwrap_or_else(|| base.join("10.0"))
}

/// Platform-specific base directory for KiCAD configs.
fn kicad_config_base() -> Option<std::path::PathBuf> {
    #[cfg(target_os = "windows")]
    return crate::app_dirs::app_data_dir().map(|dir| dir.join("kicad"));
    #[cfg(target_os = "macos")]
    return crate::app_dirs::home_dir().map(|home| home.join("Library/Preferences/kicad"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    return crate::app_dirs::home_dir().map(|home| home.join(".config").join("kicad"));
}

#[cfg(test)]
mod kicad_config_dir_tests {
    use super::{choose_kicad_config_base, select_kicad_config_dir};
    use std::ffi::OsStr;
    use std::path::PathBuf;

    #[test]
    fn an_absolute_kicad_config_home_wins() {
        let home = tempfile::tempdir().unwrap();
        let platform = PathBuf::from("/platform/kicad");
        assert_eq!(
            choose_kicad_config_base(Some(home.path().as_os_str()), Some(platform)),
            Some(home.path().to_path_buf())
        );
        assert_eq!(
            choose_kicad_config_base(Some(home.path().as_os_str()), None),
            Some(home.path().to_path_buf())
        );
    }

    #[test]
    fn a_relative_or_unset_kicad_config_home_is_ignored() {
        let platform = tempfile::tempdir().unwrap().path().join("kicad");
        for config_home in [
            Some(OsStr::new("relative/kicad")),
            Some(OsStr::new("")),
            None,
        ] {
            assert_eq!(
                choose_kicad_config_base(config_home, Some(platform.clone())),
                Some(platform.clone())
            );
        }
        assert_eq!(
            choose_kicad_config_base(Some(OsStr::new("relative/kicad")), None),
            None
        );
    }

    fn base_with(dirs: &[&str]) -> tempfile::TempDir {
        let base = tempfile::tempdir().unwrap();
        for dir in dirs {
            std::fs::create_dir_all(base.path().join(dir)).unwrap();
        }
        base
    }

    #[test]
    fn a_stable_dir_alone_is_selected() {
        let base = base_with(&["9.0", "10.0"]);
        assert_eq!(
            select_kicad_config_dir(base.path(), None),
            base.path().join("10.0")
        );
    }

    #[test]
    fn a_nightly_dir_beats_an_older_stable_dir() {
        let base = base_with(&["10.0", "10.99", "9.0"]);
        assert_eq!(
            select_kicad_config_dir(base.path(), None),
            base.path().join("10.99")
        );
    }

    #[test]
    fn the_running_version_is_used_with_or_without_its_dir() {
        let base = base_with(&["10.0", "10.99"]);
        for (running, dir) in [((10, 0), "10.0"), ((10, 99), "10.99"), ((9, 0), "9.0")] {
            assert_eq!(
                select_kicad_config_dir(base.path(), Some(running)),
                base.path().join(dir)
            );
        }
    }

    #[test]
    fn the_next_major_beats_the_nightly() {
        let base = base_with(&["10.99", "11.0"]);
        assert_eq!(
            select_kicad_config_dir(base.path(), None),
            base.path().join("11.0")
        );
    }

    #[test]
    fn non_version_names_and_files_are_ignored() {
        let base = base_with(&["9.0", "99", "10.0.bak", "colors", "11.x", "v12.0"]);
        std::fs::write(base.path().join("12.0"), "not a dir").unwrap();
        assert_eq!(
            select_kicad_config_dir(base.path(), None),
            base.path().join("9.0")
        );
    }

    #[test]
    fn an_empty_or_missing_base_falls_back_to_10_0() {
        let base = base_with(&[]);
        assert_eq!(
            select_kicad_config_dir(base.path(), None),
            base.path().join("10.0")
        );
        let missing = base.path().join("missing");
        assert_eq!(
            select_kicad_config_dir(&missing, None),
            missing.join("10.0")
        );
    }
}

// ─── lib_symbols embedding ──────────────────────────────────────────────────

/// The refusal of a library that cannot build a symbol.
pub fn symbol_refusal_result(
    refusal: copperpour_schematic_editor::library::SymbolRefusal,
    operation: &str,
) -> CallToolResult {
    use crate::mcp::error::ToolErrorKind;
    use copperpour_schematic_editor::library::RefusalCause;
    let kind = match refusal.cause {
        RefusalCause::NoFile(path) => ToolErrorKind::file_not_found(path),
        RefusalCause::Malformed { path, reason } => ToolErrorKind::MalformedFile {
            path: path.display().to_string(),
            reason,
        },
        RefusalCause::Blocked => ToolErrorKind::PlanBlocked {
            operation: operation.to_owned(),
            reasons: vec![refusal.message.clone()],
        },
    };
    CallToolResult::error_kind(kind, refusal.message)
}

/// Refuse the requested edit when the symbol could not be resolved or embedded.
/// The preparation helpers do not establish which prerequisite failed, except
/// for a library that builds its symbols, which says why.
pub fn lib_symbol_not_found_error(
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
    operation: &str,
) -> CallToolResult {
    if let Some(Err(refusal)) = src.built_symbol(lib_id) {
        return symbol_refusal_result(refusal, operation);
    }
    let library = lib_id.split(':').next().unwrap_or(lib_id);
    let mut message =
        format!("Could not resolve or prepare library symbol '{lib_id}' from library '{library}'.");
    let exists = copperpour_schematic_editor::library::library_exists(library, src);
    if let Some(reason) = src.unavailable(library).filter(|_| !exists) {
        // KiCad would not use it either: placing it anyway leaves a symbol
        // that ERC reports as lib_symbol_issues (#918).
        message.push_str(&format!(" Library '{library}' is {reason}."));
    } else if !exists {
        message.push_str(&format!(
            " Check the project or global sym-lib-table and the installed \
             '{library}.kicad_symdir'/'{library}.kicad_sym'. Register the library with \
             register_symbol_library, or set KICAD10_SYMBOL_DIR for a non-standard install."
        ));
    }
    append_symbol_suggestions(&mut message, lib_id, src);
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: operation.to_owned(),
            reasons: vec![message.clone()],
        },
        message,
    )
}

/// Legacy text for library refresh to report a definition it could not resolve.
pub fn lib_symbol_not_found_message(
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
) -> String {
    if let Some(Err(refusal)) = src.built_symbol(lib_id) {
        return refusal.message;
    }
    let library = lib_id.split(':').next().unwrap_or(lib_id);
    let exists = copperpour_schematic_editor::library::library_exists(library, src);
    let mut msg = if let Some(reason) = src.unavailable(library).filter(|_| !exists) {
        // KiCad would not use it either: placing it anyway leaves a symbol
        // that ERC reports as lib_symbol_issues (#918).
        format!("Library '{library}' (lib_id '{lib_id}') is {reason}.")
    } else if !exists {
        // Naming only KICAD10_SYMBOL_DIR misleads when the library *is*
        // registered — the tables are the primary source.
        format!(
            "Library '{}' not found in the project or global sym-lib-table, nor as \
             '{}.kicad_symdir'/'{}.kicad_sym' in the installed KiCad symbol \
             libraries (lib_id '{}'). Register it with register_symbol_library, \
             or set KICAD10_SYMBOL_DIR for a non-standard install.",
            library, library, library, lib_id
        )
    } else {
        format!(
            "Library symbol '{}' not found in library '{}'.",
            lib_id, library
        )
    };
    append_symbol_suggestions(&mut msg, lib_id, src);
    msg
}

fn append_symbol_suggestions(
    message: &mut String,
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
) {
    let suggestions = copperpour_schematic_editor::library::suggest_symbols(lib_id, 3, src);
    if !suggestions.is_empty() {
        message.push_str(&format!(
            " Did you mean: {}? (KiCAD 10 renamed several older symbol names)",
            suggestions.join(", ")
        ));
    }
}

/// Insert a symbol definition into the schematic's lib_symbols section.
/// Creates the lib_symbols section if it doesn't exist. Skips if already present.
///
/// Returns `false`, leaving `content` unchanged, when `lib_id` cannot be
/// resolved or the definition could not be placed in `lib_symbols` — callers
/// must surface that as an error rather than writing a definition-less
/// instance (#34).
#[must_use]
pub fn ensure_lib_symbol_in_schematic(
    content: &mut String,
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
) -> bool {
    // Already present: a direct child of lib_symbols with this name, on
    // whichever line the name sits (see `lib_symbol_name`).
    if copperpour_sexp::writer::find_direct_child_blocks(content, "lib_symbols")
        .iter()
        .any(|&(start, end)| lib_symbol_name(&content[start..end]).as_deref() == Some(lib_id))
    {
        return true;
    }

    // Flattened: a derived symbol must be embedded with its parent's units
    // copied in, not as a stub kicad-cli can't netlist (#35).
    let indent = copperpour_schematic_editor::sexp::writer::detect_indent(content);
    let version = copperpour_schematic_editor::library::format_version(content);
    let Some(sym_def) = format_embedded_lib_symbol(lib_id, src, version, &indent) else {
        return false;
    };

    // Edit a copy, so a definition that does not land leaves `content` as it
    // was for the caller to save or discard.
    let mut staged = content.clone();
    // The definition is written from the library's parsed symbol, in LF; it
    // goes into the sheet in the sheet's line ending (#1513).
    let in_sheet = |text: String| copperpour_sexp::writer::as_written_into(&text, content);
    // String-aware: a title or property may contain the text "(lib_symbols".
    let section = |text: &str| {
        copperpour_sexp::writer::find_block_starts(text, "lib_symbols")
            .into_iter()
            .next()
    };
    if section(&staged).is_none() {
        // KiCad writes lib_symbols right after the sheet's header items.
        let header = [
            "version",
            "generator",
            "generator_version",
            "uuid",
            "paper",
            "title_block",
        ];
        let Some(after) = copperpour_sexp::writer::find_direct_child_blocks(&staged, "kicad_sch")
            .into_iter()
            .take_while(|&(start, end)| {
                copperpour_sexp::parse_sexp(&staged[start..end])
                    .ok()
                    .and_then(|node| node.head().map(|head| header.contains(&head)))
                    .unwrap_or(false)
            })
            .last()
            .map(|(_, end)| end)
        else {
            return false;
        };
        staged.insert_str(
            after,
            &in_sheet(format!("\n{indent}(lib_symbols\n{indent})")),
        );
    }
    if let Some((_, block_end)) = section(&staged)
        .and_then(|start| copperpour_sexp::writer::find_balanced_block(&staged, start))
    {
        let close = block_end - 1;
        let after_last_child = staged[..close].trim_end().len();
        staged.replace_range(
            after_last_child..close,
            &in_sheet(format!("\n{sym_def}\n{indent}")),
        );
    }
    // Report what the content now holds, not that an insert was attempted.
    let embedded = copperpour_sexp::writer::find_direct_child_blocks(&staged, "lib_symbols")
        .iter()
        .any(|&(start, end)| lib_symbol_name(&staged[start..end]).as_deref() == Some(lib_id));
    if embedded {
        *content = staged;
    }
    embedded
}

/// Serialize a flattened library definition as a child of `lib_symbols` in a
/// sheet of format `sheet_version`, using the same writer and depth as the
/// schematic model.
fn format_embedded_lib_symbol(
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
    sheet_version: Option<u32>,
    indent: &str,
) -> Option<String> {
    use copperpour_schematic_editor::library::resolve_lib_symbol_for_sheet;
    use copperpour_schematic_editor::sexp::writer::write_at_depth;

    let definition = resolve_lib_symbol_for_sheet(lib_id, src, sheet_version)?;
    Some(write_at_depth(&definition, indent, 2))
}

/// Outcome of re-embedding one symbol definition.
pub enum ReembedOutcome {
    Updated,
    /// The embedded copy already matches the library.
    Unchanged,
    /// The library no longer resolves this lib_id.
    Unresolved,
    /// The schematic has no embedded copy to replace.
    NotEmbedded,
    /// The library moved or removed pin anchors, so the update was refused:
    /// wires and labels attach at pin coordinates, and refreshing the
    /// definition under them would silently orphan them (#177). Carries a
    /// human-readable description per affected pin.
    PinsMoved(Vec<String>),
}

/// Replace each embedded definition in `lib_ids` with the library's current
/// one, returning an outcome per entry in the same order.
///
/// [`ensure_lib_symbol_in_schematic`] deliberately leaves an existing copy
/// alone, so a symbol edited in its library keeps rendering from the stale
/// copy — what KiCad reports as "doesn't match copy in library". This is the
/// explicit refresh, mirroring eeschema's "Update Symbols from Library".
///
/// Takes the whole batch so `lib_symbols` is located once rather than per
/// symbol, and so the edits can be applied back to front against offsets that
/// stay valid.
pub fn reembed_lib_symbols(
    content: &mut String,
    lib_ids: &[String],
    allow_pin_moves: bool,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
) -> Vec<ReembedOutcome> {
    let blocks = copperpour_sexp::writer::find_direct_child_blocks(content, "lib_symbols");
    let indent = copperpour_schematic_editor::sexp::writer::detect_indent(content);
    // Written from the library's parsed symbol in LF, as in
    // `ensure_lib_symbol_in_schematic`; read the sheet's line ending once.
    let eol = copperpour_sexp::writer::line_ending(content);
    let version = copperpour_schematic_editor::library::format_version(content);
    let mut outcomes = Vec::with_capacity(lib_ids.len());
    let mut edits: Vec<(usize, usize, String)> = Vec::new();

    for lib_id in lib_ids {
        let Some(&(start, end)) = blocks
            .iter()
            .find(|&&(s, e)| lib_symbol_name(&content[s..e]).as_deref() == Some(lib_id.as_str()))
        else {
            outcomes.push(ReembedOutcome::NotEmbedded);
            continue;
        };
        // Flattened, same as the embed path: a derived symbol's copy must
        // carry its parent's units, not an (extends …) stub (#35).
        let Some(sym_def) = format_embedded_lib_symbol(lib_id, src, version, &indent) else {
            outcomes.push(ReembedOutcome::Unresolved);
            continue;
        };
        // The leading indentation is already in place before `start`.
        let fresh = sym_def.trim_start();
        // Layout alone is not a library update, including for files already
        // written by older Copperpour versions. A block that won't parse
        // counts as changed and forfeits the pin anchor comparison.
        if let (Ok(embedded), Ok(library)) = (
            copperpour_sexp::parse_sexp(&content[start..end]),
            copperpour_sexp::parse_sexp(fresh),
        ) {
            if embedded == library {
                outcomes.push(ReembedOutcome::Unchanged);
                continue;
            }
            if !allow_pin_moves {
                let moved = moved_pin_anchors(&embedded, &library);
                if !moved.is_empty() {
                    outcomes.push(ReembedOutcome::PinsMoved(moved));
                    continue;
                }
            }
        }
        let fresh = match eol {
            Some(eol) => copperpour_sexp::writer::with_line_ending(fresh, eol),
            None => fresh.to_string(),
        };
        edits.push((start, end, fresh));
        outcomes.push(ReembedOutcome::Updated);
    }

    edits.sort_by_key(|&(start, ..)| std::cmp::Reverse(start));
    for (start, end, fresh) in edits {
        content.replace_range(start..end, &fresh);
    }
    outcomes
}

/// Return the byte range `(start, end)` of the next s-expression atom or
/// quoted string token at or after `index`.
pub fn skip_sexp_token(source: &str, mut index: usize) -> Option<(usize, usize)> {
    let bytes = source.as_bytes();
    while bytes.get(index).is_some_and(u8::is_ascii_whitespace) {
        index += 1;
    }
    let start = index;
    if bytes.get(index) == Some(&b'"') {
        index += 1;
        while index < bytes.len() {
            if bytes[index] == b'\\' {
                index += 2;
            } else if bytes[index] == b'"' {
                return Some((start, index + 1));
            } else {
                index += 1;
            }
        }
        return None;
    }
    while bytes
        .get(index)
        .is_some_and(|byte| !byte.is_ascii_whitespace() && *byte != b')')
    {
        index += 1;
    }
    (index > start).then_some((start, index))
}

/// First two tokens (head atom and name token) of the s-expression starting at `start`.
pub fn sexp_header(source: &str, start: usize) -> Option<(&str, &str)> {
    let (head_start, head_end) = skip_sexp_token(source, start + 1)?;
    let (name_start, name_end) = skip_sexp_token(source, head_end)?;
    Some((&source[head_start..head_end], &source[name_start..name_end]))
}

/// The unescaped quoted name in a `(symbol "Lib:Name" …)` definition.
///
/// Older Copperpour releases could put the name on a separate line, so parse
/// the header token independently of layout.
pub fn lib_symbol_name(block: &str) -> Option<String> {
    let block = block.trim_start();
    if !block.starts_with('(') {
        return None;
    }
    let (head, name) = sexp_header(block, 0)?;
    (head == "symbol")
        .then(|| {
            copperpour_sexp::parse_sexp(name)
                .ok()?
                .as_str()
                .map(str::to_owned)
        })
        .flatten()
}

/// Every pin anchor in a symbol definition: `(number, x, y)` from each
/// `(pin … (at x y angle) … (number "N"))`, at any nesting depth so both
/// single- and multi-unit bodies are covered. Duplicates are kept — stacked
/// power pins share a number, and losing one of them is still a move.
fn pin_anchors(def: &copperpour_sexp::SexpNode) -> Vec<(String, f64, f64)> {
    let mut anchors = Vec::new();
    let mut stack = vec![def];
    while let Some(node) = stack.pop() {
        for pin in node.find_all("pin") {
            let Some(at) = pin.find("at") else { continue };
            let (Some(x), Some(y)) = (at.get_f64(1), at.get_f64(2)) else {
                continue;
            };
            let number = pin
                .find("number")
                .and_then(|n| n.get(1))
                .and_then(|n| n.as_str())
                .unwrap_or("?")
                .to_string();
            anchors.push((number, x, y));
        }
        stack.extend(node.find_all("symbol"));
    }
    anchors
}

/// Anchors present in `old_def` that `new_def` no longer has, as
/// human-readable descriptions. Empty means every existing pin kept its
/// position — the safe case for an in-place refresh, since wires and labels
/// attach at pin coordinates. New pins are not moves: nothing attaches to a
/// pin that didn't exist.
fn moved_pin_anchors(
    old_def: &copperpour_sexp::SexpNode,
    new_def: &copperpour_sexp::SexpNode,
) -> Vec<String> {
    let mut remaining = pin_anchors(new_def);
    let mut moves = Vec::new();
    for (number, x, y) in pin_anchors(old_def) {
        if let Some(i) = remaining
            .iter()
            .position(|(n, nx, ny)| *n == number && (nx - x).abs() < 1e-6 && (ny - y).abs() < 1e-6)
        {
            remaining.swap_remove(i);
            continue;
        }
        match remaining.iter().find(|(n, ..)| *n == number) {
            Some((_, nx, ny)) => moves.push(format!(
                "pin {number} moved from ({x}, {y}) to ({nx}, {ny})"
            )),
            None => moves.push(format!("pin {number} at ({x}, {y}) was removed")),
        }
    }
    moves
}

/// Roots under which KiCAD ships its bundled libraries — the directory that
/// directly contains `symbols/`, `footprints/` and `3dmodels/`.
fn kicad_share_roots() -> Vec<std::path::PathBuf> {
    crate::kicad_install::share_roots()
}

/// KiCad majors whose exported library variables are read, newest first. A KiCad
/// names them after its own major version only.
pub const KICAD_VARIABLE_MAJORS: [&str; 4] = ["11", "10", "9", "8"];

/// Find directories holding a bundled KiCAD library kind — `"symbols"`,
/// `"footprints"`, `"3dmodels"` or `"template"`.
///
/// The matching environment variable wins when KiCad has exported it (it does
/// so for plugins); otherwise the installs are searched in the order of
/// [`crate::kicad_install::share_roots`]. The names are not a plain uppercasing of `kind` — they
/// are singular, and the 3D one is not a word:
///
/// | `kind`        | variable                |
/// |---------------|-------------------------|
/// | `symbols`     | `KICAD<major>_SYMBOL_DIR`    |
/// | `footprints`  | `KICAD<major>_FOOTPRINT_DIR` |
/// | `3dmodels`    | `KICAD<major>_3DMODEL_DIR`   |
/// | `template`    | `KICAD<major>_TEMPLATE_DIR`  |
pub fn find_kicad_library_dirs(kind: &str) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        if p.is_dir() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };

    if let Some(suffix) = kicad_env_suffix(kind) {
        for major in KICAD_VARIABLE_MAJORS {
            // var_os, not var: a directory whose name is not valid Unicode is
            // still a directory KiCad may have pointed us at, and `var` reports
            // those as absent — silently falling back to the install roots, or
            // to nothing, on exactly the machines where the variable was the
            // only correct answer.
            if let Some(dir) = std::env::var_os(format!("KICAD{major}_{suffix}")) {
                push(std::path::PathBuf::from(dir));
            }
        }
    }
    for root in kicad_share_roots() {
        push(root.join(kind));
    }
    dirs
}

/// The `KICAD<major>_…` environment-variable suffix naming a library kind.
fn kicad_env_suffix(kind: &str) -> Option<&'static str> {
    match kind {
        "symbols" => Some("SYMBOL_DIR"),
        "footprints" => Some("FOOTPRINT_DIR"),
        "3dmodels" => Some("3DMODEL_DIR"),
        "template" => Some("TEMPLATE_DIR"),
        _ => None,
    }
}

/// Where a sheet sits in its project's hierarchy: the project name and the
/// instance path eeschema would key its symbols to.
///
/// A symbol's `(instances (project "NAME" (path "/…")))` entry is what KiCad
/// reads the designator from, and both halves are properties of the **root**
/// sheet, not of the file the symbol happens to live in. Deriving them from
/// the child file — its own stem as the project name, its own uuid as the
/// whole path — produces an entry KiCad matches against nothing, so the
/// symbol reads as unannotated on that sheet (#204).
pub struct SheetInstanceContext {
    /// Project name: the `.kicad_pro` stem, falling back to the root sheet's.
    pub project_name: String,
    /// `/root-uuid[/sheet-uuid…]`, the path from the root down to this sheet.
    pub instance_path: String,
    /// Every structurally observed path to this document. A reused child sheet
    /// has one entry per hierarchy instance; document-wide edits affect all of
    /// them and must never silently choose the first.
    pub instance_paths: Vec<String>,
    /// Whether this sheet was reached from a root other than itself.
    pub is_child_sheet: bool,
    /// Every project that places this file, none for a loose sheet and several
    /// when projects of one folder share it (#2021). The fields above describe
    /// the first. Each reads its own records from the file, so a new symbol
    /// needs one for every project.
    pub owners: Vec<SchematicOwnership>,
}

/// A project and every path at which it places a sheet file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ProjectInstances {
    #[serde(rename = "project")]
    pub project_name: String,
    pub instance_paths: Vec<String>,
}

impl ProjectInstances {
    /// Write `projects` to a tool's `reply`: the first as `project` and
    /// `instance_paths`, and any others as `shared_with`.
    pub fn report(projects: &[Self], reply: &mut serde_json::Value) {
        let Some((first, others)) = projects.split_first() else {
            return;
        };
        reply["project"] = serde_json::json!(first.project_name);
        reply["instance_paths"] = serde_json::json!(first.instance_paths);
        if !others.is_empty() {
            reply["shared_with"] = serde_json::json!(others);
        }
    }
}

impl SheetInstanceContext {
    /// Each project that places the sheet, with its paths; for a loose sheet,
    /// the one it stands in for.
    pub fn projects(&self) -> Vec<ProjectInstances> {
        if self.owners.len() > 1 {
            return self
                .owners
                .iter()
                .map(SchematicOwnership::instances)
                .collect();
        }
        vec![ProjectInstances {
            project_name: self.project_name.clone(),
            instance_paths: self.instance_paths.clone(),
        }]
    }

    /// The `(project, path)` records every symbol of the sheet must hold,
    /// sorted.
    pub fn instances(&self) -> Vec<(String, String)> {
        let mut instances: Vec<_> = self
            .projects()
            .into_iter()
            .flat_map(|project| {
                let name = project.project_name;
                project
                    .instance_paths
                    .into_iter()
                    .map(move |path| (name.clone(), path))
            })
            .collect();
        instances.sort();
        instances
    }
}

/// One structurally proven project owner of a schematic file.
///
/// Ownership is not inferred from directory ancestry alone. A child sheet is
/// owned only when one of a candidate project's top-level sheets reaches it
/// through parsed `(sheet (property "Sheetfile" ...))` nodes. This is the authority
/// bound for the ancestor walk: it may inspect every ancestor so deeply nested
/// sheets continue to work, but an unrelated project can never win merely by
/// being higher in the filesystem (#189).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchematicOwnership {
    pub project_file: std::path::PathBuf,
    /// The top-level sheet whose hierarchy reaches the target: the target
    /// itself when it is one, else the first listed that places it.
    pub root_schematic: std::path::PathBuf,
    /// The uuid `root_schematic`'s hierarchy paths start at.
    pub root_uuid: String,
    /// Every path at which any top-level sheet places the target, sorted.
    pub instance_paths: Vec<String>,
    /// Every top-level sheet of the project, in the order it lists them.
    pub top_level_sheets: Vec<TopLevelSheet>,
}

impl SchematicOwnership {
    /// The name the project's records in a sheet carry.
    pub fn project_name(&self) -> String {
        project_name_for(&self.project_file)
    }

    /// The project with the paths at which it places the target.
    pub fn instances(&self) -> ProjectInstances {
        ProjectInstances {
            project_name: self.project_name(),
            instance_paths: self.instance_paths.clone(),
        }
    }

    /// The schematic eeschema opens for this project, and so the one it
    /// locks: it takes the project from that file's name (`OpenProjectFiles`).
    pub fn editor_schematic(&self) -> std::path::PathBuf {
        self.project_file.with_extension("kicad_sch")
    }

    /// For a tool that reads one top-level sheet's hierarchy as the whole
    /// design: eeschema connects and numbers every top-level sheet as one
    /// (`SCHEMATIC::BuildSheetListSortedByPageNumbers`), so another is refused.
    pub fn single_top_level_sheet(&self) -> Result<(), String> {
        let [_] = self.top_level_sheets.as_slice() else {
            return Err(format!(
                "{} lists the top-level sheets {}; eeschema reads them as one design and \
                 this reads only {}, so nothing was written",
                self.project_file.display(),
                self.top_level_sheets
                    .iter()
                    .map(|sheet| sheet.schematic.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                self.root_schematic.display()
            ));
        };
        Ok(())
    }
}

/// A top-level sheet of a project and the uuid its hierarchy paths start at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopLevelSheet {
    pub schematic: std::path::PathBuf,
    pub uuid: String,
}

/// The files `project_file` lists as top-level sheets, each with the uuid its
/// entry gives it unless that is nil, read from `schematic.top_level_sheets`
/// as eeschema 10 reads it. A project file that cannot be read or parsed, or
/// lists none, has `<project>.kicad_sch` alone; so does one whose list has a
/// field that is not a string, which drops the whole list (`from_json` throws,
/// `JSON_SETTINGS::Load` skips the parameter). A listed file that does not
/// exist is `<project>.kicad_sch` when that exists (`PROJECT_FILE::LoadFromFile`),
/// and is otherwise left out, as the loader leaves it out; a file listed twice
/// is two top-level sheets, as the loader loads it twice. One choice is
/// Copperpour's: an entry without a uuid is read as nil, where eeschema makes
/// a fresh one that no saved path starts at.
pub fn listed_top_level_sheets(
    project_file: &std::path::Path,
) -> Vec<(std::path::PathBuf, Option<String>)> {
    const NIL: &str = "00000000-0000-0000-0000-000000000000";
    let own = project_file.with_extension("kicad_sch");
    let directory = project_file
        .parent()
        .unwrap_or_else(|| std::path::Path::new(""));
    let settings: Option<Value> = std::fs::read_to_string(project_file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok());
    let entries = match settings
        .as_ref()
        .and_then(|settings| settings.pointer("/schematic/top_level_sheets"))
    {
        Some(Value::Array(entries))
            if !entries.is_empty()
                && !entries.iter().any(|entry| {
                    ["uuid", "name", "filename"]
                        .iter()
                        .any(|key| entry.get(key).is_some_and(|value| !value.is_string()))
                }) =>
        {
            entries
        }
        _ => return vec![(own, None)],
    };
    let mut listed: Vec<(std::path::PathBuf, Option<String>)> = Vec::new();
    for entry in entries {
        let Some(file) = entry["filename"]
            .as_str()
            .map(|file| directory.join(file))
            .filter(|file| file.is_file())
            .or_else(|| own.is_file().then(|| own.clone()))
        else {
            continue;
        };
        let uuid = entry["uuid"]
            .as_str()
            .filter(|uuid| *uuid != NIL)
            .map(str::to_owned);
        listed.push((file, uuid));
    }
    if listed.is_empty() {
        listed.push((own, None));
    }
    listed
}

/// Key each listed sheet by its entry's uuid, or else its own `(uuid ...)`;
/// `known` gives one sheet's uuid as a write is about to save it. `None` when
/// a sheet without a listed uuid cannot be read or has none.
pub fn key_top_level_sheets(
    listed: Vec<(std::path::PathBuf, Option<String>)>,
    known: Option<(&std::path::Path, &str)>,
) -> Option<Vec<TopLevelSheet>> {
    key_top_level_sheets_with(listed, known, &|path| {
        copperpour_schematic_editor::Schematic::load(path).ok()
    })
}

type LoadHierarchySheet<'a> =
    &'a dyn Fn(&std::path::Path) -> Option<copperpour_schematic_editor::Schematic>;

fn same_placement_uuid(left: &str, right: &str) -> bool {
    match (uuid::Uuid::parse_str(left), uuid::Uuid::parse_str(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn key_top_level_sheets_with(
    listed: Vec<(std::path::PathBuf, Option<String>)>,
    known: Option<(&std::path::Path, &str)>,
    load: LoadHierarchySheet<'_>,
) -> Option<Vec<TopLevelSheet>> {
    listed
        .into_iter()
        .map(|(schematic, uuid)| {
            let uuid = match (uuid, known) {
                (Some(uuid), _) => uuid,
                (None, Some((file, uuid))) if same_schematic_document(file, &schematic) => {
                    uuid.to_owned()
                }
                (None, _) => load(&schematic)?.uuid?,
            };
            Some(TopLevelSheet { schematic, uuid })
        })
        .collect()
}

/// The paths at which each of `sheets` places `target`: the sheet's own
/// path when it is `target`, `None` where a sheet on the way cannot be read.
fn paths_under_each(
    sheets: &[TopLevelSheet],
    target: &std::path::Path,
    override_schematic: Option<(&std::path::Path, &copperpour_schematic_editor::Schematic)>,
    load: LoadHierarchySheet<'_>,
    preserve_placements: bool,
) -> Vec<Option<Vec<String>>> {
    sheets
        .iter()
        .map(|sheet| {
            let mut paths = if same_schematic_document(&sheet.schematic, target) {
                Some(vec![format!("/{}", sheet.uuid)])
            } else {
                sheet_file_instance_paths(
                    &sheet.schematic,
                    &sheet.uuid,
                    target,
                    override_schematic,
                    load,
                    preserve_placements,
                )
            }?;
            if preserve_placements
                && sheets.iter().any(|other| {
                    same_placement_uuid(&other.uuid, &sheet.uuid)
                        && other.schematic != sheet.schematic
                })
            {
                // The target's root path also names a different top-level file.
                paths.extend(paths.first().cloned());
            }
            Some(paths)
        })
        .collect()
}

/// Every path at which the top-level `sheets` place `target`, sorted; `None`
/// when a sheet on the way cannot be read. Reads `override_schematic` in
/// memory when the walk visits that path instead of reloading it from disk.
pub fn top_level_instance_paths(
    sheets: &[TopLevelSheet],
    target: &std::path::Path,
    override_schematic: Option<(&std::path::Path, &copperpour_schematic_editor::Schematic)>,
) -> Option<Vec<String>> {
    let mut paths = Vec::new();
    for found in paths_under_each(
        sheets,
        target,
        override_schematic,
        &|path| copperpour_schematic_editor::Schematic::load(path).ok(),
        false,
    ) {
        paths.extend(found?);
    }
    paths.sort();
    paths.dedup();
    Some(paths)
}

/// Why [`resolve_schematic_ownership`] could not establish a single owning
/// project when candidate projects exist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectConflictReason {
    /// Every candidate project hierarchy parsed cleanly, and none of them owns
    /// the target schematic (neither as a top-level sheet nor as a linked child).
    Unlinked,
    /// More than one candidate project owns the target schematic.
    MultipleOwners,
    /// At least one candidate root or child sheet could not be read or parsed,
    /// so ownership could not be established. `projects` are the project files
    /// of those hierarchies.
    IncompleteHierarchy { projects: Vec<std::path::PathBuf> },
}

/// Candidate projects exist, but unique schematic ownership is not proven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchematicTargetError {
    DiscoveryFailed {
        directory: std::path::PathBuf,
        reason: String,
    },
    ProjectConflict {
        target: std::path::PathBuf,
        roots: Vec<std::path::PathBuf>,
        reason: ProjectConflictReason,
    },
    StaleTarget {
        target: std::path::PathBuf,
        reason: String,
    },
}

impl std::fmt::Display for SchematicTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DiscoveryFailed { directory, reason } => write!(
                formatter,
                "Cannot inspect project candidates in directory '{}': {reason}. \
                 Ownership was not established; restore directory access before retrying.",
                directory.display()
            ),
            Self::ProjectConflict {
                target,
                roots,
                reason: ProjectConflictReason::Unlinked,
            } => write!(
                formatter,
                "Cannot establish unique project ownership for schematic '{}' in '{}': \
                 it is not linked from any candidate root schematic ({}). \
                 Link it from the owning root schematic with add_hierarchical_sheet before \
                 retrying, or move it outside unrelated projects if it is standalone.",
                target.display(),
                copperpour_sexp::writer::parent_directory(target).display(),
                roots
                    .iter()
                    .map(|root| root.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::ProjectConflict {
                target,
                roots,
                reason,
            } => write!(
                formatter,
                "Cannot establish unique project ownership for schematic '{}' in '{}'. \
                 Candidate root schematics: {}. {}",
                target.display(),
                copperpour_sexp::writer::parent_directory(target).display(),
                roots
                    .iter()
                    .map(|root| root.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                match reason {
                    ProjectConflictReason::IncompleteHierarchy { projects } => format!(
                        "The sheet hierarchy of {} could not be read completely. Restore the \
                         saved sheet hierarchy or separate the independent document from \
                         unrelated projects before retrying.",
                        projects
                            .iter()
                            .map(|project| format!("'{}'", project.display()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    _ => "More than one project places it, and this operation needs a single one. \
                          Where the operation covers a whole project, call it on that project's \
                          root schematic; otherwise give one project its own copy of the sheet in \
                          a separate folder before retrying."
                        .to_string(),
                }
            ),
            Self::StaleTarget { target, reason } => {
                write!(
                    formatter,
                    "schematic '{}' is stale: {reason}",
                    target.display()
                )
            }
        }
    }
}

impl std::error::Error for SchematicTargetError {}

/// Compute the `sheet_file` argument for `add_hierarchical_sheet` on `root`
/// pointing to `target`, using forward slashes relative to `root`'s directory.
///
/// Returns `None` when `target` does not lie under `root`'s directory (since
/// `add_hierarchical_sheet` rejects `..` parent traversal), so callers never
/// suggest a `sheet_file` that would create a different file.
pub fn suggested_sheet_file(root: &std::path::Path, target: &std::path::Path) -> Option<String> {
    let root_dir = copperpour_sexp::writer::parent_directory(root);
    let clean_relative = |rel: &std::path::Path| -> Option<String> {
        let mut parts = Vec::new();
        for component in rel.components() {
            match component {
                std::path::Component::Normal(os) => parts.push(os.to_string_lossy().into_owned()),
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_) => return None,
            }
        }
        (!parts.is_empty()).then(|| parts.join("/"))
    };

    target
        .strip_prefix(root_dir)
        .ok()
        .and_then(clean_relative)
        .or_else(|| {
            if !target.is_relative() {
                return None;
            }
            let joined = std::env::current_dir().ok()?.join(target);
            joined.strip_prefix(root_dir).ok().and_then(clean_relative)
        })
        .or_else(|| {
            let canon_root = std::fs::canonicalize(root_dir).ok()?;
            let canon_target = std::fs::canonicalize(target).ok()?;
            canon_target
                .strip_prefix(&canon_root)
                .ok()
                .and_then(clean_relative)
        })
}

/// Build the concrete `add_hierarchical_sheet` next-call entries for linking
/// an unlinked schematic from each candidate root that can reference it.
pub fn unlinked_schematic_next_calls(
    target: &std::path::Path,
    roots: &[std::path::PathBuf],
) -> Vec<serde_json::Value> {
    roots
        .iter()
        .filter_map(|root| {
            let sheet_file = suggested_sheet_file(root, target)?;
            Some(serde_json::json!({
                "tool": "add_hierarchical_sheet",
                "arguments": {
                    "schematic": root.display().to_string(),
                    "sheet_file": sheet_file,
                }
            }))
        })
        .collect()
}

fn unlinked_schematic_recovery(
    target: &std::path::Path,
    roots: &[std::path::PathBuf],
) -> crate::mcp::error::RecoveryGuidance {
    let candidate_roots: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
    let next_calls = unlinked_schematic_next_calls(target, roots);
    let mut next_steps: Vec<crate::mcp::error::RecoveryStep> = roots
        .iter()
        .filter_map(|root| {
            let sheet_file = suggested_sheet_file(root, target)?;
            Some(crate::mcp::error::RecoveryStep {
                actor: "agent".to_string(),
                action: format!(
                    "Call add_hierarchical_sheet on '{}' with sheet_file '{}' to link this sheet into the project hierarchy, then retry the operation.",
                    root.display(),
                    sheet_file
                ),
                tool: Some("add_hierarchical_sheet".to_string()),
            })
        })
        .collect();
    next_steps.push(crate::mcp::error::RecoveryStep {
        actor: "agent".to_string(),
        action: "Or, if this file is meant to be a standalone schematic, move it outside any directory tree containing a .kicad_pro file.".to_string(),
        tool: None,
    });
    crate::mcp::error::RecoveryGuidance {
        cause: "unlinked_schematic".to_string(),
        observed: format!(
            "Schematic '{}' is not linked from any candidate project root ({}).",
            target.display(),
            candidate_roots.join(", ")
        ),
        evidence: serde_json::json!({
            "target": target.display().to_string(),
            "candidate_roots": candidate_roots,
            "next_calls": next_calls,
        }),
        mutation_outcome: "none".to_string(),
        retry_safe: false,
        retry_prerequisites: vec![
            "Link the schematic from its owning root schematic with add_hierarchical_sheet, or move it outside unrelated projects if it is standalone.".to_string(),
        ],
        next_steps,
        troubleshooting_url: None,
    }
}

impl SchematicTargetError {
    pub fn into_tool_result(self) -> CallToolResult {
        let message = self.to_string();
        match self {
            Self::DiscoveryFailed { directory, .. } => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::file_not_found(&directory),
                message,
            ),
            Self::ProjectConflict {
                target,
                roots,
                reason,
            } => {
                let directory = copperpour_sexp::writer::parent_directory(&target);
                let mut paths = vec![directory.display().to_string()];
                paths.extend(roots.iter().map(|root| root.display().to_string()));
                let kind = crate::mcp::error::ToolErrorKind::Conflict { paths };
                if reason == ProjectConflictReason::Unlinked {
                    CallToolResult::error_kind_with_recovery(
                        kind,
                        message,
                        unlinked_schematic_recovery(&target, &roots),
                    )
                } else {
                    CallToolResult::error_kind(kind, message)
                }
            }
            Self::StaleTarget { target, reason } => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::StaleTarget {
                    target: target.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "Schematic '{}' does not match its structurally observed target state: {}.",
                    target.display(),
                    reason
                ),
            ),
        }
    }
}

/// Resolve the unique project whose parsed sheet hierarchy owns `target`.
///
/// Every ancestor `.kicad_pro` is a candidate, independently of whether its
/// roots can be read; its roots are the top-level sheets it lists, read by
/// [`listed_top_level_sheets`]. Exactly one proven owner resolves normally; no candidates
/// means a loose schematic. Otherwise missing/incomplete hierarchy evidence,
/// no owner, or multiple owners produce `conflict` with every candidate root.
/// The walk has no arbitrary filesystem-depth bound: membership is the bound,
/// with cycle detection and MAX_HIERARCHY_DEPTH limiting sheet traversal.
pub fn resolve_schematic_ownership(
    target: &std::path::Path,
) -> Result<Option<SchematicOwnership>, SchematicTargetError> {
    resolve_schematic_ownership_from(target, std::env::current_dir)
}

/// [`resolve_schematic_ownership`], with a relative `target` scanned from
/// `current_dir()` instead of the process's, so tests need not depend on
/// what sits above the checkout (#558).
pub fn resolve_schematic_ownership_from(
    target: &std::path::Path,
    current_dir: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
) -> Result<Option<SchematicOwnership>, SchematicTargetError> {
    resolve_schematic_ownership_with(
        target,
        current_dir,
        &|path| copperpour_schematic_editor::Schematic::load(path).ok(),
        false,
    )
}

pub fn resolve_schematic_ownership_with(
    target: &std::path::Path,
    current_dir: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
    load: LoadHierarchySheet<'_>,
    preserve_placements: bool,
) -> Result<Option<SchematicOwnership>, SchematicTargetError> {
    Ok(proven_owners(
        target,
        current_dir,
        load,
        preserve_placements,
        OwnersIn::One,
    )?
    .pop())
}

/// Every project that owns `target`, ordered by root schematic: none for a
/// loose schematic, one as [`resolve_schematic_ownership`] resolves it, and
/// several when projects in one folder place the same sheet file, which KiCad
/// supports through a record per project (#2021). For an edit that holds in
/// each of them. Everything else that function refuses is refused here too,
/// owners in different folders included: those need not share library tables.
pub fn resolve_schematic_owners(
    target: &std::path::Path,
) -> Result<Vec<SchematicOwnership>, SchematicTargetError> {
    resolve_schematic_owners_from(target, std::env::current_dir)
}

/// [`resolve_schematic_owners`], with a relative `target` scanned from
/// `current_dir()`.
pub fn resolve_schematic_owners_from(
    target: &std::path::Path,
    current_dir: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
) -> Result<Vec<SchematicOwnership>, SchematicTargetError> {
    let load = |path: &std::path::Path| copperpour_schematic_editor::Schematic::load(path).ok();
    proven_owners(target, current_dir, &load, false, OwnersIn::OneFolder)
}

/// [`resolve_schematic_owners`], with owners in different folders too. For a
/// check that reads each project's hierarchy and nothing else of it.
pub fn resolve_schematic_owners_in_any_folder(
    target: &std::path::Path,
) -> Result<Vec<SchematicOwnership>, SchematicTargetError> {
    let load = |path: &std::path::Path| copperpour_schematic_editor::Schematic::load(path).ok();
    proven_owners(
        target,
        std::env::current_dir,
        &load,
        false,
        OwnersIn::AnyFolder,
    )
}

/// How many owners [`proven_owners`] accepts.
enum OwnersIn {
    One,
    OneFolder,
    AnyFolder,
}

/// The proven owners of `target`, refused when there are more than `accepted`.
fn proven_owners(
    target: &std::path::Path,
    current_dir: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
    load: LoadHierarchySheet<'_>,
    preserve_placements: bool,
    accepted: OwnersIn,
) -> Result<Vec<SchematicOwnership>, SchematicTargetError> {
    let project_files = candidate_project_files_from(target, current_dir)?;

    let mut roots = Vec::new();
    let mut owners = Vec::new();
    let mut unread = Vec::new();
    for project_file in project_files {
        let listed = listed_top_level_sheets(&project_file);
        roots.extend(listed.iter().map(|(schematic, _)| schematic.clone()));
        let Some(top_level_sheets) = key_top_level_sheets_with(listed, None, load) else {
            unread.push(project_file);
            continue;
        };

        let found = paths_under_each(&top_level_sheets, target, None, load, preserve_placements);
        if found.iter().any(Option::is_none) {
            unread.push(project_file.clone());
        }
        let places = |index: &usize| {
            found[*index]
                .as_ref()
                .is_some_and(|paths| !paths.is_empty())
        };
        let Some(index) = top_level_sheets
            .iter()
            .position(|sheet| same_schematic_document(&sheet.schematic, target))
            .or_else(|| (0..top_level_sheets.len()).find(places))
        else {
            continue;
        };
        let root = top_level_sheets[index].clone();
        let mut instance_paths: Vec<String> = found.into_iter().flatten().flatten().collect();
        instance_paths.sort();
        if !preserve_placements {
            instance_paths.dedup();
        }
        owners.push(SchematicOwnership {
            project_file,
            root_schematic: root.schematic,
            root_uuid: root.uuid,
            instance_paths,
            top_level_sheets,
        });
    }

    owners.sort_by(|left, right| left.root_schematic.cmp(&right.root_schematic));
    let one_folder = owners
        .windows(2)
        .all(|pair| pair[0].project_file.parent() == pair[1].project_file.parent());
    let too_many = match accepted {
        OwnersIn::One => owners.len() > 1,
        OwnersIn::OneFolder => !one_folder,
        OwnersIn::AnyFolder => false,
    };
    if !roots.is_empty() && (owners.is_empty() || too_many || !unread.is_empty()) {
        let reason = if too_many {
            ProjectConflictReason::MultipleOwners
        } else if !unread.is_empty() {
            ProjectConflictReason::IncompleteHierarchy { projects: unread }
        } else {
            ProjectConflictReason::Unlinked
        };
        return Err(SchematicTargetError::ProjectConflict {
            target: target.to_path_buf(),
            roots,
            reason,
        });
    }
    Ok(owners)
}

/// Every `.kicad_pro` in `target`'s directory and each directory above it:
/// the candidate projects `resolve_schematic_ownership` judges ownership
/// among; empty for a path with no directory.
pub fn candidate_project_files(
    target: &std::path::Path,
) -> Result<std::collections::BTreeSet<std::path::PathBuf>, SchematicTargetError> {
    candidate_project_files_from(target, std::env::current_dir)
}

fn candidate_project_files_from(
    target: &std::path::Path,
    current_dir: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
) -> Result<std::collections::BTreeSet<std::path::PathBuf>, SchematicTargetError> {
    let mut project_files = std::collections::BTreeSet::new();
    let Some(start) = target.parent() else {
        return Ok(project_files);
    };
    // A relative path still belongs to the same filesystem hierarchy. Starting
    // at its lexical parent alone would stop at cwd and miss higher projects.
    let scan_start = if start.is_absolute() {
        start.to_path_buf()
    } else {
        current_dir()
            .map_err(|error| SchematicTargetError::DiscoveryFailed {
                directory: start.to_path_buf(),
                reason: error.to_string(),
            })?
            .join(start)
    };
    for directory in scan_start.ancestors() {
        let discovery_error = |error: std::io::Error| SchematicTargetError::DiscoveryFailed {
            directory: directory.to_path_buf(),
            reason: error.to_string(),
        };
        let entries = std::fs::read_dir(directory).map_err(discovery_error)?;
        for entry in entries {
            let entry = entry.map_err(discovery_error)?;
            let path = entry.path();
            if path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("kicad_pro"))
            {
                project_files.insert(path);
            }
        }
    }
    Ok(project_files)
}

struct PathCollect<'a> {
    target: &'a std::path::Path,
    root_uuid: &'a str,
    override_schematic: Option<(
        &'a std::path::Path,
        &'a copperpour_schematic_editor::Schematic,
    )>,
    load: LoadHierarchySheet<'a>,
    preserve_placements: bool,
    suffix: Vec<String>,
    stack: std::collections::HashSet<std::path::PathBuf>,
    found: Vec<String>,
}

fn collect_sheet_instance_paths(
    collect: &mut PathCollect<'_>,
    current: &std::path::Path,
    depth: usize,
) -> bool {
    if depth > MAX_HIERARCHY_DEPTH {
        return false;
    }
    let canonical = canonical_or_raw(current);
    if !collect.stack.insert(canonical.clone()) {
        return true;
    }

    let mut complete = true;
    let loaded;
    let schematic = match collect.override_schematic {
        Some((path, sch)) if same_schematic_document(current, path) => Some(sch),
        _ => {
            loaded = (collect.load)(current);
            loaded.as_ref()
        }
    };
    if let Some(schematic) = schematic {
        let directory = current
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        for sheet in &schematic.sheets {
            let child = directory.join(sheet.file());
            let first = collect.found.len();
            collect.suffix.push(sheet.uuid.clone());
            if same_schematic_document(&child, collect.target) {
                let mut path = format!("/{}", collect.root_uuid);
                for uuid in collect.suffix.iter() {
                    path.push('/');
                    path.push_str(uuid);
                }
                collect.found.push(path);
            } else {
                complete &= collect_sheet_instance_paths(collect, &child, depth + 1);
            }
            collect.suffix.pop();
            if collect.preserve_placements
                && schematic.sheets.iter().any(|other| {
                    same_placement_uuid(&other.uuid, &sheet.uuid) && other.file() != sheet.file()
                })
            {
                // A different sibling file shares this path prefix. Preserve
                // the ambiguity even if only one sibling contains the target.
                collect.found.extend(collect.found.get(first).cloned());
            }
        }
    } else {
        complete = false;
    }

    collect.stack.remove(&canonical);
    complete
}

/// Every hierarchy path at which the root `root_schematic` instantiates
/// `target`, sorted. `None` when a sheet on the way cannot be read, so the
/// set is not known to be complete.
fn sheet_file_instance_paths(
    root_schematic: &std::path::Path,
    root_uuid: &str,
    target: &std::path::Path,
    override_schematic: Option<(&std::path::Path, &copperpour_schematic_editor::Schematic)>,
    load: LoadHierarchySheet<'_>,
    preserve_placements: bool,
) -> Option<Vec<String>> {
    let mut collect = PathCollect {
        target,
        root_uuid,
        override_schematic,
        load,
        preserve_placements,
        suffix: Vec::new(),
        stack: std::collections::HashSet::new(),
        found: Vec::new(),
    };
    let complete = collect_sheet_instance_paths(&mut collect, root_schematic, 0);
    collect.found.sort();
    if !preserve_placements {
        collect.found.dedup();
    }
    complete.then_some(collect.found)
}

pub fn same_schematic_document(left: &std::path::Path, right: &std::path::Path) -> bool {
    canonical_or_raw(left) == canonical_or_raw(right)
}

/// A KiCad DRC or ERC severity as a rank: error 2, warning 1, anything else 0.
pub fn severity_rank(severity: &str) -> u8 {
    match severity {
        "error" => 2,
        "warning" => 1,
        _ => 0,
    }
}

/// `path` canonicalized, or `path` itself when it cannot be.
pub fn canonical_or_raw(path: &std::path::Path) -> std::path::PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Whether `path`'s extension is `expected`, ignoring ASCII case.
pub fn extension_is(path: &std::path::Path, expected: &str) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

/// Resolve `sch_path`'s place in its project.
///
/// Falls back to treating the file as its own root only when no candidate
/// project exists. A sheet several projects of one folder place belongs to all
/// of them; other unproven or ambiguous ownership is a structured conflict.
pub fn sheet_instance_context(
    sch_path: &std::path::Path,
    sch: &mut copperpour_schematic_editor::Schematic,
) -> Result<SheetInstanceContext, SchematicTargetError> {
    let own_root = ensure_root_uuid(sch);
    let owners = resolve_schematic_owners(sch_path)?;
    Ok(instance_context_from_owners(sch_path, &own_root, owners))
}

/// The one project's ownership rules, without creating cooperative
/// lockfiles. The requested document is the same snapshot the caller analyses.
pub fn saved_sheet_instance_context(
    path: &std::path::Path,
    source: &str,
    own_root: &str,
) -> Result<SheetInstanceContext, SchematicTargetError> {
    let ownership = resolve_schematic_ownership_with(
        path,
        std::env::current_dir,
        &|other| {
            if same_schematic_document(path, other) {
                return copperpour_schematic_editor::Schematic::from_source(other, source).ok();
            }
            let source = std::fs::read_to_string(other).ok()?;
            copperpour_schematic_editor::Schematic::from_source(other, source).ok()
        },
        true,
    )?;
    let owners = ownership.into_iter().collect();
    Ok(instance_context_from_owners(path, own_root, owners))
}

fn instance_context_from_owners(
    sch_path: &std::path::Path,
    own_root: &str,
    owners: Vec<SchematicOwnership>,
) -> SheetInstanceContext {
    let own_path = format!("/{own_root}");
    let Some(first) = owners.first() else {
        return SheetInstanceContext {
            project_name: project_name_for(sch_path),
            instance_path: own_path.clone(),
            instance_paths: vec![own_path],
            is_child_sheet: false,
            owners,
        };
    };
    SheetInstanceContext {
        project_name: first.project_name(),
        instance_path: first.instance_paths.first().cloned().unwrap_or(own_path),
        instance_paths: first.instance_paths.clone(),
        is_child_sheet: !same_schematic_document(&first.root_schematic, sch_path),
        owners,
    }
}

/// Symbols named per distinct diagnosis before the rest become a count.
const STALE_IDENTITY_SAMPLE: usize = 3;
/// Distinct diagnoses spelled out before the rest become a count.
const STALE_DIAGNOSIS_SAMPLE: usize = 5;

/// Render at most `limit` of `items` with `render` and count the remainder, so
/// a diagnostic cannot grow with the size of the sheet it describes. Only the
/// named items are rendered.
pub fn join_bounded<T>(items: &[T], limit: usize, render: impl Fn(&T) -> String) -> String {
    let named = items.len().min(limit);
    let mut joined = items[..named]
        .iter()
        .map(&render)
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > named {
        joined.push_str(&format!(" and {} more", items.len() - named));
    }
    joined
}

/// Whether a symbol's `Reference` property agrees with its instance records:
/// one of them names it, and every one keeps its prefix. eeschema writes the
/// property from one record only: the ordinal instance since 9.0
/// (`eeschema/sch_io/kicad_sexpr/sch_io_kicad_sexpr.cpp:735-760,793-799` at
/// 10.0.6), the first instance at 8.0.0 (`:727-730` there). So on a sheet
/// placed more than once the other records name references of their own.
/// With one record that is equality.
pub fn instance_references_agree(reference: &str, records: &[impl AsRef<str>]) -> bool {
    fn prefix(reference: &str) -> &str {
        reference.trim_end_matches(|character: char| character.is_ascii_digit() || character == '?')
    }
    records.iter().any(|record| record.as_ref() == reference)
        && records
            .iter()
            .all(|record| prefix(record.as_ref()) == prefix(reference))
}

/// Prove that every existing placed symbol is keyed to exactly the hierarchy
/// identities observed from the parsed project root.
///
/// A missing, foreign, duplicate, or obsolete path means the file's saved
/// instance metadata is stale. Adding another symbol in that state would
/// produce a document where KiCad resolves different components against
/// different hierarchy instances, so mutation fails closed before the in-memory
/// schematic is changed.
pub fn validate_sheet_instance_state(
    sch_path: &std::path::Path,
    schematic: &copperpour_schematic_editor::Schematic,
    context: &SheetInstanceContext,
) -> Result<(), SchematicTargetError> {
    let expected = context.instances();

    // Never sampled. An instance list has one entry per placement of the sheet
    // in the hierarchy, not one per symbol, so it is not what grew with the
    // sheet — and it is the list the caller has to write back to clear the
    // refusal, so an elided entry makes the answer unactionable. It is also the
    // grouping key below: sampling it would merge symbols that are stale in
    // genuinely different ways.
    fn format_paths(paths: &[(String, String)]) -> String {
        paths
            .iter()
            .map(|(project, path)| format!("{project}:{path}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    // One entry per distinct diagnosis, in first-seen order, each naming the
    // symbols that share it. The overwhelmingly common stale sheet has every
    // symbol disagreeing the same way, so it collapses to a single entry.
    let mut stale_symbols: Vec<(String, Vec<String>)> = Vec::new();
    let mut grouped: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for symbol in &schematic.symbols {
        let instances = symbol.instances();
        let mut observed = instances
            .iter()
            .filter_map(|instance| Some((instance.project.clone()?, instance.path.clone()?)))
            .collect::<Vec<_>>();
        observed.sort();
        let symbol_reference = symbol.reference().filter(|reference| !reference.is_empty());
        let malformed = instances.iter().any(|instance| {
            instance.project.as_deref().is_none_or(str::is_empty)
                || instance.path.as_deref().is_none_or(str::is_empty)
                || instance.reference.as_deref().is_none_or(str::is_empty)
                || instance.unit.is_none()
        });
        let wrong_unit = instances
            .iter()
            .any(|instance| instance.unit != Some(symbol.unit));
        let references = instances
            .iter()
            .map(|instance| instance.reference.as_deref())
            .collect::<Option<Vec<_>>>();
        let wrong_reference = match (symbol_reference, references) {
            (Some(reference), Some(references)) => {
                !instance_references_agree(reference, &references)
            }
            _ => true,
        };
        if malformed || observed != expected || wrong_unit || wrong_reference {
            let identity = symbol_reference.unwrap_or(symbol.uuid.as_str());
            let mut reasons = Vec::new();
            if malformed {
                reasons
                    .push("missing or malformed project/path/reference/unit metadata".to_string());
            }
            if observed != expected {
                reasons.push(format!("observed [{}]", format_paths(&observed)));
            }
            if wrong_unit {
                reasons.push(format!(
                    "instance unit disagrees with symbol unit {}",
                    symbol.unit
                ));
            }
            if wrong_reference {
                reasons.push("instance reference identity disagrees with the symbol".to_string());
            }
            let diagnosis = reasons.join(", ");
            match grouped.get(&diagnosis) {
                Some(&index) => stale_symbols[index].1.push(identity.to_string()),
                None => {
                    grouped.insert(diagnosis.clone(), stale_symbols.len());
                    stale_symbols.push((diagnosis, vec![identity.to_string()]));
                }
            }
        }
    }

    if stale_symbols.is_empty() {
        return Ok(());
    }

    let stale_count = stale_symbols
        .iter()
        .map(|(_, identities)| identities.len())
        .sum::<usize>();
    let mut diagnoses = stale_symbols
        .iter()
        .take(STALE_DIAGNOSIS_SAMPLE)
        .map(|(diagnosis, identities)| match identities.as_slice() {
            [identity] => format!("{identity}: {diagnosis}"),
            _ => format!(
                "{} ({} symbols): {diagnosis}",
                join_bounded(identities, STALE_IDENTITY_SAMPLE, String::clone),
                identities.len()
            ),
        })
        .collect::<Vec<_>>()
        .join("; ");
    let undisclosed = stale_symbols.len().saturating_sub(STALE_DIAGNOSIS_SAMPLE);
    if undisclosed > 0 {
        diagnoses.push_str(&format!("; and {undisclosed} further distinct diagnoses"));
    }
    Err(SchematicTargetError::StaleTarget {
        target: sch_path.to_path_buf(),
        reason: format!(
            "placed-symbol instance metadata disagrees with project {}: \
             {stale_count} of {} placed symbols are stale; every symbol must record \
             exactly [{}]; {diagnoses}",
            context
                .projects()
                .iter()
                .map(|project| format!("'{}'", project.project_name))
                .collect::<Vec<_>>()
                .join(" and "),
            schematic.symbols.len(),
            format_paths(&expected)
        ),
    })
}
