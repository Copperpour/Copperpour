//! Tool trait definitions, ToolContext, and all toolset modules.

#[cfg(test)]
mod authoring_clearance_tests;
#[cfg(test)]
mod board_extents_tests;
#[cfg(test)]
mod board_layer_refusal_tests;
mod board_mask_settings;
#[cfg(test)]
mod board_page_tests;
mod board_session;
mod board_source;
#[cfg(test)]
mod board_source_contract_tests;
mod board_stackup;
mod board_stackup_set;
#[cfg(test)]
mod board_title_block_tests;
#[cfg(test)]
mod bus_and_rules_writer_tests;
pub mod cli;
pub mod config;
#[cfg(test)]
mod copy_routing_pattern_tests;
pub(crate) mod cross_probe;
mod custom_rules;
pub mod design_review;
#[cfg(test)]
mod design_rules_tests;
pub(crate) mod drc;
mod drc_severity;
#[cfg(feature = "jlcpcb")]
pub mod easyeda;
pub mod editor_navigation;
mod erc_severity;
mod footprint_field_placements;
mod footprint_fields;
mod footprint_graphics;
mod footprint_kicad10;
mod footprint_metadata;
mod footprint_models;
pub(crate) mod footprint_rename;
#[cfg(any(feature = "jlcpcb", feature = "freerouting"))]
pub mod integration;
pub(crate) mod ipc_recovery;
#[cfg(test)]
mod kicad10_schematic_identity_tests;
#[cfg(feature = "jlcpcb")]
pub(crate) mod lcsc_packages;
pub mod library;
mod library_footprint;
pub(crate) mod library_upgrade;
pub(crate) mod live_board;
pub mod manufacturing;
pub mod model_3d;
#[cfg(test)]
mod modify_trace_tests;
pub(crate) mod navigation_target;
mod net_lengths;
#[cfg(test)]
mod own_at_children_tests;
mod pad_nets;
mod pad_primitives;
pub mod pcb_board;
mod pcb_board_outline;
pub mod pcb_board_rule_area;
mod pcb_board_zones;
pub mod pcb_components;
pub mod pcb_copper;
mod pcb_copper_apply;
pub(crate) mod pcb_copper_check;
pub mod pcb_export;
mod pcb_fastener_keepouts;
pub(crate) mod pcb_footprint_update;
mod pcb_item_query;
mod pcb_item_transform;
pub mod pcb_routing;
mod pcb_routing_delete;
mod pcb_routing_items;
mod pcb_routing_lock;
pub(crate) mod pcb_sync;
mod pcb_teardrops;
pub(crate) mod pcb_text;
mod pcb_via_positions;
mod pcb_zone_stitching;
mod placed_footprint_models;
pub mod placement;
pub mod project;
#[cfg(test)]
mod project_file_writer_tests;
#[cfg(test)]
mod read_file_or_refusal_tests;
#[cfg(test)]
mod readback_mismatch_tests;
mod reference_hint;
#[cfg(test)]
mod revision_conflict_tests;
#[cfg(test)]
mod route_differential_pair_tests;
#[cfg(test)]
mod route_elbow_tests;
#[cfg(test)]
mod route_obstacle_tests;
pub mod sch_analysis;
pub(crate) mod sch_annotate;
pub mod sch_batch;
mod sch_block_move;
mod sch_block_placement;
pub mod sch_bus;
mod sch_cleanup;
pub mod sch_components;
pub(crate) mod sch_connectivity;
pub mod sch_export;
mod sch_field_autoplace;
pub mod sch_hierarchy;
mod sch_instance_repair;
mod sch_label_rename;
mod sch_layout_score;
mod sch_page_fit;
mod sch_pin_contacts;
mod sch_placement_check;
pub mod sch_readability;
mod sch_shapes;
mod sch_split_plan;
#[cfg(test)]
mod sch_split_plan_tests;
mod sch_texts;
mod sch_transfer;
pub(crate) mod sch_wire_runs;
pub mod sch_wiring;
pub mod schematic_builder;
#[cfg(test)]
mod schematic_placement_tests;
#[cfg(test)]
mod schematic_title_block_tests;
#[cfg(test)]
mod schematic_worked_example_tests;
mod solder_margins;
#[cfg(test)]
mod stub_obstacle_tests;
pub mod svg_import;
#[cfg(test)]
mod svg_import_served_tests;
pub(crate) mod symbol_copy;
pub(crate) mod symbol_derive;
mod symbol_fields;
pub(crate) mod symbol_graphics;
pub(crate) mod symbol_pins;
pub(crate) mod symbol_rename;
pub mod templates;
pub(crate) mod title_block_args;
#[cfg(test)]
mod top_level_sheet_tests;
pub mod verification;
mod viewer;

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
pub(crate) fn close_input_schema(schema: &mut Value) {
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

/// Shared context passed to every tool handler.
/// Contains config, the tool router, lazily-initialized KiCAD clients, and the
/// per-call observer (used by `get_recent_calls` / `server_stats` meta-tools).
pub struct ToolContext {
    pub config: ServerConfig,
    pub router: Arc<ToolRouter>,
    pub observer: crate::observability::CallObserver,
    /// In-memory TTL cache for repeated JLCPCB parts-database queries.
    pub jlcpcb_cache: QueryCache,
    /// Context-owned browser viewers, keyed by canonical root schematic.
    viewers: viewer::ViewerRegistry,
    /// Boards positively observed open through IPC during this server process.
    /// Sticky state prevents an unsafe file fallback after KiCad disappears.
    pub(crate) board_session: board_session::BoardSessionMemory,
    /// Which configuration file configured this process, captured at startup
    /// and reported read-only by `get_installation_info` (#419). Defaults to
    /// `unavailable` so a caller that does not track the load reports absence
    /// rather than a fabricated `defaults`.
    pub config_resolution: crate::config_resolution::ConfigResolution,
    /// Reads installed guidance for drift. Set once by the standalone binary,
    /// which owns the bundle; absent in embedded and test contexts (#728).
    pub(crate) guidance: std::sync::OnceLock<std::sync::Arc<dyn crate::guidance::GuidanceProbe>>,
    pub(crate) prerequisite_health: crate::runtime_info::prerequisites::PrerequisiteHealth,
    /// Look for KiCad's socket again on every IPC call instead of keeping the
    /// startup address (#32). Set only by the server entry points, and only
    /// when the address was detected or not found: a configured or
    /// `KICAD_API_SOCKET` address stays authoritative, and test contexts keep
    /// the address they set.
    ipc_rediscovery: std::sync::atomic::AtomicBool,
    /// Serializes rediscovery probes and backs off re-pinging a candidate set
    /// none of whose sockets answered, so rapid or concurrent calls do not
    /// spin on dead sockets (#32).
    ipc_probe_backoff: std::sync::Mutex<IpcProbeBackoff>,
    /// The endpoint `open_board` last found holding its board (#23). With
    /// rediscovery on, it decides between several sockets that qualify.
    selected_ipc_endpoint: std::sync::Mutex<Option<String>>,
    /// Held for the whole of an `open_board` call: two at once would each see
    /// no editor holding the board and each start one.
    pub(crate) opening_board: tokio::sync::Mutex<()>,
    /// Test-only override for the `kicad` socket directory consulted during
    /// rediscovery, so served tests never touch the host's `/tmp/kicad`.
    #[cfg(all(test, unix))]
    ipc_kicad_dir_override: std::sync::Mutex<Option<std::path::PathBuf>>,
    /// Sentry issue reporter & local pending-report store (#824).
    #[cfg(feature = "issue-reporting")]
    issue_reporter: std::sync::RwLock<Arc<crate::issue_reporting::IssueReporter>>,
}

impl ToolContext {
    /// Construct a context with an in-memory-only observer (no JSONL). Used by
    /// tests and by callers that don't need persistent call logs.
    pub fn new(config: ServerConfig, router: Arc<ToolRouter>) -> Self {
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
        router: Arc<ToolRouter>,
        observer: crate::observability::CallObserver,
    ) -> Self {
        install_schematic_editor_owners();
        let config = config.normalized();
        #[cfg(feature = "issue-reporting")]
        let issue_reporter =
            std::sync::RwLock::new(Arc::new(crate::issue_reporting::IssueReporter::in_memory(
                crate::issue_reporting::IssueReportingConfig::default(),
                "unknown".to_string(),
                config.project_dir.clone(),
            )));
        ToolContext {
            config,
            router,
            observer,
            jlcpcb_cache: QueryCache::default(),
            viewers: viewer::ViewerRegistry::default(),
            board_session: board_session::BoardSessionMemory::default(),
            config_resolution: crate::config_resolution::ConfigResolution::unavailable(),
            guidance: std::sync::OnceLock::new(),
            prerequisite_health: Default::default(),
            ipc_rediscovery: std::sync::atomic::AtomicBool::new(false),
            ipc_probe_backoff: std::sync::Mutex::new(IpcProbeBackoff::default()),
            selected_ipc_endpoint: std::sync::Mutex::new(None),
            opening_board: tokio::sync::Mutex::new(()),
            #[cfg(all(test, unix))]
            ipc_kicad_dir_override: std::sync::Mutex::new(None),
            #[cfg(feature = "issue-reporting")]
            issue_reporter,
        }
    }

    #[cfg(feature = "issue-reporting")]
    pub fn issue_reporter(&self) -> Arc<crate::issue_reporting::IssueReporter> {
        self.issue_reporter
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[cfg(feature = "issue-reporting")]
    pub fn set_issue_reporter(&self, reporter: Arc<crate::issue_reporting::IssueReporter>) {
        *self
            .issue_reporter
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = reporter;
    }

    #[cfg(all(test, unix))]
    pub(crate) fn set_ipc_kicad_dir_for_test(&self, dir: std::path::PathBuf) {
        *self
            .ipc_kicad_dir_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dir);
    }

    /// Re-detect KiCad's socket on each IPC call (see `ipc_rediscovery`).
    pub fn enable_ipc_rediscovery(&self) {
        self.ipc_rediscovery
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// The IPC endpoint for this call. Read it once per call and use the same
    /// value for the request and for anything the call reports about it.
    ///
    /// With rediscovery on, this is the socket KiCad has now: started after
    /// Copperpour, restarted, or moved to `api-<pid>.sock` (#374). With one
    /// candidate, detection reads file metadata only and never connects. With
    /// several, it sends each one, in turn, the NNG `Ping` of
    /// [`copperpour_ipc::KiCadIpcClient`] before the call's own request, and
    /// when several answer the Ping it probes each answering endpoint with
    /// `GetOpenDocuments(DOCTYPE_PCB)` so a unique PCB editor is selected
    /// beside a Project Manager (`AS_UNHANDLED`, #87). Each RPC is bounded by
    /// the client's reply timeout (30 s). A candidate whose Ping times out,
    /// such as a busy KiCad, counts as not answering, so the result is
    /// [`IpcEndpoint::Ambiguous`] unless exactly one other candidate
    /// answered, and the call is refused as not configured (or resolved by
    /// requested board in [`with_bound_board_ipc_classified`]).
    ///
    /// The startup address is kept only when detection finds nothing, so the
    /// caller's own `Ping` reports the failure as before. It is never used
    /// when several sockets qualify: that would be the guess #374 rules out.
    ///
    /// When several sockets qualify and the endpoint `open_board` last found
    /// holding its board is one of them, that one is used: it is the evidence
    /// the Pings lack, such as a Project Manager beside a PCB editor (#23).
    pub fn ipc_endpoint(&self) -> IpcEndpoint {
        self.ipc_endpoint_with_origin().0
    }

    /// [`Self::ipc_endpoint`] and where it came from, using the same live
    /// lookup and ping backoff as IPC operations.
    pub fn ipc_endpoint_with_origin(&self) -> (IpcEndpoint, IpcEndpointOrigin) {
        self.resolve_ipc_endpoint().decided
    }

    /// Observe the current candidates without initiating a routing probe.
    /// Ordinary diagnostics can report recent routing evidence for the same
    /// set or a still-present selection made by open_board.
    pub(crate) fn diagnostic_ipc_endpoint(&self) -> (IpcEndpoint, IpcEndpointOrigin) {
        let mut candidates = Vec::new();
        let decided =
            endpoint_and_origin_for(self.rediscovers_ipc(), &self.config.ipc_address, || {
                candidates = self.ipc_candidates();
                self.ipc_probe_backoff
                    // A live operation may hold this lock during native I/O.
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

    fn ipc_candidates(&self) -> Vec<String> {
        #[cfg(all(test, unix))]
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

    /// Clear any active ping backoff, e.g. after launching KiCad
    /// so the `wait_ready` loop probes without inheriting a stale delay (#32).
    pub(crate) fn reset_ipc_probe_backoff(&self) {
        self.ipc_probe_backoff
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .reset();
    }

    /// Whether the endpoint is looked for on each call, rather than configured.
    pub(crate) fn rediscovers_ipc(&self) -> bool {
        self.ipc_rediscovery
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Let `address` decide between several qualifying sockets for the calls
    /// that follow (see [`Self::ipc_endpoint`]). Only with rediscovery on: a
    /// configured address stays the one the calls use.
    pub(crate) fn select_ipc_endpoint(&self, address: String) {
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

    /// Attach the startup configuration decision. Separate from the constructors
    /// so the 60-plus existing `ServerConfig` call sites keep their signatures;
    /// only the real server entry point records provenance.
    pub fn with_config_resolution(
        mut self,
        resolution: crate::config_resolution::ConfigResolution,
    ) -> Self {
        self.config_resolution = resolution;
        self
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
#[cfg(test)]
pub(crate) static KICAD_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A project directory whose `sym-lib-table` resolves `Device:R` and
/// `power:PWR_FLAG` to their stock KiCad 10 definitions. Put the test's
/// schematic in the returned directory.
#[cfg(test)]
pub(crate) fn stock_reference_prefix_libraries(
) -> (tempfile::TempDir, std::sync::MutexGuard<'static, ()>) {
    let guard = KICAD_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let fixtures = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/reference_prefix_kicad10");
    let dir = tempfile::tempdir().unwrap();
    // Escaped, as KiCad writes it: raw, the Windows `…\tests\…` reads `\t` as a TAB.
    let lib = |name: &str| {
        let uri = fixtures.join(format!("{name}.kicad_sym"));
        format!(
            "  (lib (name \"{name}\") (type \"KiCad\") (uri {}) (options \"\") (descr \"\"))\n",
            library::quote_lib_table_string(&uri.display().to_string())
        )
    };
    std::fs::write(
        dir.path().join("sym-lib-table"),
        format!(
            "(sym_lib_table\n  (version 7)\n{}{})\n",
            lib("Device"),
            lib("power")
        ),
    )
    .unwrap();
    std::env::set_var("KICAD10_SYMBOL_DIR", dir.path());
    (dir, guard)
}

/// `(lib_id, reference, instance references)` of every symbol, sorted.
#[cfg(test)]
pub(crate) fn placed_references(path: &std::path::Path) -> Vec<(String, String, Vec<String>)> {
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

/// A placement tool's schema as this build offers it. Without the JLCPCB
/// catalog (#210) nothing fills a symbol's fields from an LCSC number, so
/// `lcsc_id` isn't offered; the `LCSC` field can still be set with `fields`.
pub(crate) fn placement_schema(schema: Value) -> Value {
    #[cfg(not(feature = "jlcpcb"))]
    let schema = {
        fn drop_lcsc_id(node: &mut Value) {
            if let Some(properties) = node.get_mut("properties").and_then(Value::as_object_mut) {
                properties.remove("lcsc_id");
            }
            match node {
                Value::Object(map) => map.values_mut().for_each(drop_lcsc_id),
                Value::Array(items) => items.iter_mut().for_each(drop_lcsc_id),
                _ => {}
            }
        }
        let mut schema = schema;
        drop_lcsc_id(&mut schema);
        schema
    };
    schema
}

pub(crate) fn compile_input_validator(
    name: &str,
    input_schema: &Value,
) -> Arc<jsonschema::Validator> {
    Arc::new(
        jsonschema::draft202012::new(input_schema)
            .unwrap_or_else(|error| panic!("invalid input schema for tool '{name}': {error}")),
    )
}

// ─── IPC helpers ──────────────────────────────────────────────────────────────

/// Initial and maximum delay before re-pinging several candidates (#32).
const INITIAL_IPC_REPROBE_BACKOFF: std::time::Duration = std::time::Duration::from_millis(250);
const MAX_IPC_REPROBE_BACKOFF: std::time::Duration = std::time::Duration::from_secs(2);

/// Bounded exponential backoff for the pings of IPC rediscovery on
/// [`ToolContext`].
///
/// Only sets of several candidates require Ping. Reuse their routing result
/// for 250 ms, increasing the delay up to 2 s on repeated ambiguity. A changed
/// set probes at once. This does not cache open-document evidence.
#[derive(Debug, Default)]
struct IpcProbeBackoff {
    consecutive_misses: u32,
    /// The candidate set, its last routing outcome and its next probe time.
    last_probe: Option<(
        Vec<String>,
        copperpour_ipc::IpcDetection,
        std::time::Instant,
    )>,
}

impl IpcProbeBackoff {
    fn resolve(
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

    fn reset(&mut self) {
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

struct IpcResolution {
    decided: (IpcEndpoint, IpcEndpointOrigin),
    alternatives: Vec<String>,
    selected: Option<String>,
}

/// Detection's `decided` endpoint, with the one `open_board` selected
/// deciding between several that qualify when it is among them. Detection
/// that settles on one socket is kept for this call, as it would be without a
/// selection. The selection is forgotten once it is no longer a `candidates`
/// socket, as an exited editor's `api-<pid>.sock` stops being one; a busy
/// editor that missed one Ping keeps it.
fn with_selection(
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
fn endpoint_and_origin_for(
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
    match tokio::task::spawn_blocking(move || {
        f(&endpoint.client()).map_err(|error| {
            warn_if_ipc_unreachable(endpoint.address(), &error);
            copperpour_ipc::IpcFailure::from_error(error)
        })
    })
    .await
    {
        Ok(result) => Ok(result),
        Err(e) => Err(anyhow::anyhow!("Thread error: {}", e)),
    }
}

/// Unknown is not a rejection or evidence of no mutation. Never advise a blind retry.
pub(crate) fn ipc_recovered_result(message: &str) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::IpcBatchRecovered {
            board_state: "unchanged".into(), drop_confirmed: true,
            retry_safe: false, reason: message.into(),
        },
        format!("{message}. The apply was aborted, not published. Run a fresh dry run before deciding whether to apply again; no automatic retry or file fallback was attempted."),
        ipc_recovery::for_ipc_batch_recovered(message),
    )
}

/// The result for an IPC failure, classified from the typed [`IpcFailure`]
/// without matching message text: unreachable transports report the actual
/// [`UnreachableReason`](copperpour_ipc::UnreachableReason) and recovery steps.
pub(crate) fn ipc_failure_result(failure: copperpour_ipc::IpcFailure) -> CallToolResult {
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
pub(crate) fn editor_unavailable_with_recovery(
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

pub(crate) fn ipc_unserved_result(absence: BoardEditorAbsence, message: &str) -> CallToolResult {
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

pub(crate) fn ipc_unserved_handler_error(
    absence: BoardEditorAbsence,
    message: String,
) -> CallToolResult {
    let recovery = ipc_recovery::for_board_editor_absence(absence, &message);
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::HandlerError {
            reason: message.clone(),
        },
        message,
        recovery,
    )
}

pub(crate) fn ipc_uncertain_result(message: &str) -> CallToolResult {
    ipc_uncertain_result_with_recovery(message, ipc_recovery::for_ipc_outcome_unknown(message))
}

fn ipc_uncertain_result_with_recovery(
    message: &str,
    recovery: crate::mcp::error::RecoveryGuidance,
) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::IpcOutcomeUnknown {
            board_state: "unknown".to_string(),
            retry_safe: false,
            reason: message.to_string(),
        },
        format!("{message}. Do not repeat the mutation or edit the saved file. Inspect the requested live board and reconcile any applied work before retrying. Automatic recovery has not been established."),
        recovery,
    )
}

/// Run a board-targeted IPC call and remember the requested board as soon as
/// KiCad positively identifies it. Observation happens before `f`, so a later
/// command rejection, timeout, or editor crash cannot make the next file
/// fallback treat this board as never having been live.
///
/// `f` receives the document KiCad resolved, exactly as
/// [`with_bound_board_ipc_classified`] hands it over — asking for it again
/// costs a second `GetOpenDocuments` (#676). The difference between the two
/// helpers is only what an endpoint that served no board becomes: here it is
/// flattened into a rejection, for the callers that had no name for it.
pub(crate) async fn with_board_ipc_classified<T, F>(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    f: F,
) -> anyhow::Result<Result<T, copperpour_ipc::IpcFailure>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
{
    Ok(
        match with_bound_board_ipc_classified(ctx, board_path, f).await? {
            Ok(BoardBinding::Bound(value)) => Ok(value),
            // Preserved, not decided. Every caller of this helper saw an
            // endpoint that served no board as a plain rejection before those
            // cases were given names, and this does not change what any of
            // them do with it.
            Ok(BoardBinding::Unserved { message, .. }) => {
                Err(copperpour_ipc::IpcFailure::Rejected {
                    message,
                    status: None,
                })
            }
            Err(failure) => Err(failure),
        },
    )
}

/// Whether a board-targeted call reached the board at all.
pub(crate) enum BoardBinding<T> {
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
pub(crate) enum BoardEditorAbsence {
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
    pub(crate) fn reason_code(self) -> &'static str {
        match self {
            Self::NoPcbEditor => "no_pcb_editor_at_endpoint",
            Self::OpenDocumentsUnimplemented => "open_documents_unimplemented_at_endpoint",
        }
    }

    /// What KiCad actually said, in prose, as the clause following "KiCad is
    /// running but …". It states only what the status code carries: an
    /// unimplemented command is not evidence that no editor is open.
    pub(crate) fn observed(self) -> &'static str {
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
            |code: copperpour_ipc::gen::kiapi::common::ApiStatusCode| status.code == code as i32;
        if code(copperpour_ipc::gen::kiapi::common::ApiStatusCode::AsUnhandled) {
            Some(Self::NoPcbEditor)
        } else if code(copperpour_ipc::gen::kiapi::common::ApiStatusCode::AsUnimplemented) {
            Some(Self::OpenDocumentsUnimplemented)
        } else {
            None
        }
    }
}

struct BoundCandidate {
    address: String,
    client: copperpour_ipc::client::KiCadIpcClient,
    document: copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
}

enum AmbiguousBoardResolution {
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
async fn resolve_ambiguous_board_endpoint(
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
pub(crate) fn malformed_reply_result(message: &str) -> CallToolResult {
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

/// As [`with_board_ipc_classified`], handing `f` the document KiCad resolved
/// rather than leaving it to ask again.
///
/// Targeting is the whole point of this helper, and a closure that re-derives
/// its own document pays a second `GetOpenDocuments` for the privilege. So
/// does a `KiCadIpcClient` method with no document argument: it asks again,
/// then reselects the bound board or fails with `StaleDocument` if that board
/// has since closed.
pub(crate) async fn with_bound_board_ipc_classified<T, F>(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    f: F,
) -> anyhow::Result<Result<BoardBinding<T>, copperpour_ipc::IpcFailure>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
{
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
    if origin != IpcEndpointOrigin::Startup {
        if let Some(address) = &selected {
            if let Some(index) = alternatives
                .iter()
                .position(|candidate| candidate == address)
            {
                alternatives[index] = endpoint.address().to_owned();
                endpoint = IpcEndpoint::Address(address.clone());
            }
        }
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
            f(&bound.client, bound.document)
                .map(BoardBinding::Bound)
                .map_err(|error| {
                    warn_if_ipc_unreachable(&bound.address, &error);
                    copperpour_ipc::IpcFailure::from_error(error)
                })
        })
        .await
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
pub(crate) async fn with_ipc<T, F>(endpoint: IpcEndpoint, f: F) -> anyhow::Result<Result<T, String>>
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
        ipc_address = %diagnostic_address,
        error = %error.root_cause(),
        "KiCad IPC unreachable, so the live board was not consulted"
    );
}

/// Convert an IPC board-target refusal into the stable MCP error taxonomy.
pub(crate) fn ipc_target_error_result(error: &copperpour_ipc::BoardTargetError) -> CallToolResult {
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
pub(crate) fn invalid_arg(field: &str, reason: &str) -> CallToolResult {
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: reason.to_string(),
        },
        format!("Argument '{}' is invalid: {}", field, reason),
    )
}

pub(super) fn is_symbol_quarter_turn(rotation: f64) -> bool {
    rotation % 90.0 == 0.0
}

pub(super) fn normalize_symbol_rotation(rotation: f64, field: &str) -> Result<f64, CallToolResult> {
    if !is_symbol_quarter_turn(rotation) {
        return Err(invalid_arg(field, "must be a multiple of 90 degrees"));
    }
    Ok(rotation.rem_euclid(360.0))
}

pub(super) fn symbol_rotation_arg(value: &Value, field: &str) -> Result<f64, CallToolResult> {
    let rotation = value
        .as_f64()
        .ok_or_else(|| invalid_arg(field, "missing or not a number"))?;
    normalize_symbol_rotation(rotation, field)
}

/// A persistence step whose result cannot say what is on disk.
pub(crate) fn file_outcome_uncertain(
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

/// Report that a write completed but its immediate readback could not prove
/// the requested state. Callers must not turn this into a stale-target refusal:
/// the file may already contain the mutation or an external follow-up edit.
pub(crate) fn mutation_outcome_uncertain(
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
pub(crate) fn readback_mismatch_path(error: &anyhow::Error) -> Option<&std::path::Path> {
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
pub(crate) fn revision_conflict_path(error: &anyhow::Error) -> Option<&std::path::Path> {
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
pub(crate) fn revision_conflict_result(path: &std::path::Path, operation: &str) -> CallToolResult {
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

pub(crate) fn non_regular_write_refusal(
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
pub(crate) fn lock_directory_unavailable_in(
    error: &anyhow::Error,
) -> Option<(&std::path::Path, &str)> {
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
pub(crate) fn lock_directory_refusal(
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
pub(crate) fn readback_mismatch_result(path: &std::path::Path, operation: &str) -> CallToolResult {
    mutation_outcome_uncertain(
        path,
        operation,
        "the file was replaced, but directory sync or readback could not verify it. \
         Another program may have saved it in between",
    )
}

fn malformed_file_refusal(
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

/// Read a KiCad text file via
/// [`copperpour_sexp::writer::read_consistent_with_stage`], returning
/// `Ok(Ok(None))` when the file does not exist and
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
pub(crate) fn read_optional_file_or_refusal(
    path: &std::path::Path,
    malformed_action: &str,
) -> anyhow::Result<Result<Option<String>, CallToolResult>> {
    classify_staged_optional_file_read(
        copperpour_sexp::writer::read_consistent_with_stage(path),
        path,
        malformed_action,
    )
}

fn classify_staged_optional_file_read(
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
        Err(error) => Err(error.into()),
    }
}

/// Read a required KiCad text file via
/// [`copperpour_sexp::writer::read_consistent_with_stage`], classifying
/// missing files as `file_not_found` and non-UTF-8 files
/// (`ErrorKind::InvalidData`) as `malformed_file`.
///
/// Only `Document`-stage failures are classified: a `Lock`-stage failure
/// propagates as `Err` instead of being mistaken for a missing document
/// (#1395), as in [`read_optional_file_or_refusal`].
///
/// Do **not** use this helper for post-write readback: a failure after
/// replacement must return `mutation_outcome_uncertain`, not `file_not_found`
/// or `malformed_file`.
pub(crate) fn read_file_or_refusal(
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

fn classify_staged_required_file_read(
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

fn classify_required_file_read(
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

/// Bound a parse diagnostic to 200 characters, matching the schematic
/// analysis readers, so a deeply nested or truncated sheet cannot push an
/// unbounded error string into a refusal.
pub(crate) fn bound_parse_reason(reason: &str) -> String {
    const MAX_PARSE_REASON_CHARS: usize = 200;
    if reason.chars().count() <= MAX_PARSE_REASON_CHARS {
        return reason.to_owned();
    }
    let truncated: String = reason.chars().take(MAX_PARSE_REASON_CHARS).collect();
    format!("{truncated}...")
}

pub(crate) fn is_directory_read_error(
    path: &std::path::Path,
    error: &copperpour_sexp::SexpError,
) -> bool {
    match error {
        copperpour_sexp::SexpError::Io(error) => match error.kind() {
            std::io::ErrorKind::IsADirectory => true,
            // An unreadable directory, or one opened as a file on Windows, can give access denied.
            std::io::ErrorKind::PermissionDenied => path.is_dir(),
            _ => false,
        },
        // Paths such as `.` and filesystem roots have no document filename.
        copperpour_sexp::SexpError::InvalidValue(_) if path.file_name().is_none() => path.is_dir(),
        _ => false,
    }
}

/// Read and parse a saved schematic sheet, returning its source and tree
/// together so both come from the exact revision the caller acts on. A
/// missing sheet is `file_not_found`, a directory is `invalid_argument` on
/// `schematic`, and a non-UTF-8, unparseable, or non-`kicad_sch` sheet is
/// `malformed_file` (#1416). This is the one staged read behind both the
/// schematic analysis readers and [`load_schematic_or_refusal`], so they
/// cannot classify the same damaged sheet differently.
///
/// A lock-stage failure propagates as `Err` (`handler_error`, captured),
/// even when it is `NotFound`: an unusable lock state root (for example
/// `COPPERPOUR_STATE_DIR` under `/proc`) fails `create_dir_all` with ENOENT
/// for a sheet that exists, so classifying it would report a missing sheet
/// that is present and keep the failure out of issue capture. Other I/O
/// errors propagate the same way, as in [`read_file_or_refusal`].
///
/// Do **not** use this helper for post-write readback: a failure after
/// replacement must return `mutation_outcome_uncertain`, not a refusal.
pub(crate) fn load_schematic_tree_or_refusal(
    path: &std::path::Path,
) -> anyhow::Result<Result<(String, copperpour_sexp::SexpNode), CallToolResult>> {
    let read = match copperpour_sexp::read_consistent_with_stage(path) {
        Err(copperpour_sexp::DocumentReadError::Lock(error)) => return Err(error.into()),
        Err(copperpour_sexp::DocumentReadError::Document(error))
            if is_directory_read_error(path, &error) =>
        {
            return Ok(Err(invalid_arg(
                "schematic",
                &format!(
                    "expected a schematic file, got a directory: '{}'",
                    path.display()
                ),
            )));
        }
        read => read.map_err(copperpour_sexp::SexpError::from),
    };
    let content =
        match classify_required_file_read(read, path, "Schematic", "Cannot read schematic")? {
            Ok(content) => content,
            Err(refusal) => return Ok(Err(refusal)),
        };
    let tree = match copperpour_sexp::parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(Err(sch_components::malformed_schematic_error(
                path,
                format!(
                    "Cannot parse schematic '{}': {}",
                    path.display(),
                    bound_parse_reason(&error.to_string())
                ),
            )));
        }
    };
    if tree.head() != Some("kicad_sch") {
        return Ok(Err(sch_components::malformed_schematic_error(
            path,
            format!(
                "Cannot read schematic '{}': expected a (kicad_sch ...) document",
                path.display()
            ),
        )));
    }
    Ok(Ok((content, tree)))
}

/// Read and parse a saved schematic sheet for a mutation handler, returning
/// its source, tree, and model together so the model is proven against the
/// exact revision the caller writes back. Sheet classifications and lock
/// propagation are [`load_schematic_tree_or_refusal`]'s; this adds the
/// `Schematic` model, whose failure on an already-parsed `kicad_sch` tree
/// is also `malformed_file`.
///
/// Do **not** use this helper for post-write readback: a failure after
/// replacement must return `mutation_outcome_uncertain`, not a refusal.
pub(crate) fn load_schematic_or_refusal(
    path: &std::path::Path,
) -> anyhow::Result<
    Result<
        (
            String,
            copperpour_sexp::SexpNode,
            copperpour_schematic_editor::Schematic,
        ),
        CallToolResult,
    >,
> {
    let (content, tree) = match load_schematic_tree_or_refusal(path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(Err(refusal)),
    };
    match copperpour_schematic_editor::Schematic::from_source(path, content.clone()) {
        Ok(sch) => Ok(Ok((content, tree, sch))),
        Err(error) => Ok(Err(sch_components::malformed_schematic_error(
            path,
            format!(
                "Cannot parse schematic '{}': {}",
                path.display(),
                bound_parse_reason(&error.to_string())
            ),
        ))),
    }
}

/// Classify a [`copperpour_sexp::SexpError::Io`] anywhere in `error`'s cause
/// chain as `file_not_found` (`NotFound`) or `malformed_file` (`InvalidData`).
///
/// Returns `None` for any other error so the caller can keep handling
/// conflicts, readback mismatches, parse errors, or generic `handler_error`.
///
/// Do **not** use this helper for post-write readback: a failure after
/// replacement must return `mutation_outcome_uncertain`.
pub(crate) fn sexp_read_refusal_in_chain(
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
                _ => {}
            }
        }
    }
    None
}

/// A durable multi-file transaction conflict carried in `error`, with its
/// target path, journal path, and phase.
pub(crate) fn transaction_conflict(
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

/// The `conflict` refusal when an older unfinished transaction journal in the
/// directory blocks `operation` (either because one of its targets diverged or
/// because a guarded transaction requires the pending journal to be resolved
/// first). Nothing of `operation` was written; the caller is directed to
/// inspect and recover or abandon the journal.
pub(crate) fn stuck_transaction_journal_result(
    journal: &std::path::Path,
    path: &std::path::Path,
    operation: &str,
) -> CallToolResult {
    let shown_journal = copperpour_sexp::paths::display_path(journal);
    let shown_path = copperpour_sexp::paths::display_path(path);
    let dir = journal
        .parent()
        .map(copperpour_sexp::paths::display_path)
        .unwrap_or_else(|| ".".to_string());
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
pub(crate) fn transaction_after_image_result(
    journal: &std::path::Path,
    path: &std::path::Path,
    operation: &str,
) -> CallToolResult {
    let shown_journal = copperpour_sexp::paths::display_path(journal);
    let shown_path = copperpour_sexp::paths::display_path(path);
    let dir = journal
        .parent()
        .map(copperpour_sexp::paths::display_path)
        .unwrap_or_else(|| ".".to_string());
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
pub(crate) struct LockedDocument<'e> {
    pub path: &'e std::path::Path,
    pub lock_path: &'e std::path::Path,
    pub inspection_error: Option<&'e str>,
}

/// The KiCad editor lock that `error` reports.
pub(crate) fn kicad_editor_lock<'e>(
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
        lock_path,
        inspection_error: inspection_error.as_deref(),
    })
}

/// The editor schematics whose KiCad lock also guards a write to `path`
/// (#428). With several candidate projects, any of them may hold the sheet.
fn schematic_editor_owners(path: &std::path::Path) -> Result<Vec<std::path::PathBuf>, String> {
    if path
        .extension()
        .is_none_or(|extension| extension != "kicad_sch")
    {
        return Ok(Vec::new());
    }
    match resolve_schematic_ownership(path) {
        Ok(ownership) => Ok(ownership
            .map(|o| o.editor_schematic())
            .into_iter()
            .collect()),
        Err(SchematicTargetError::ProjectConflict { .. }) => Ok(candidate_project_files(path)
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|project| project.with_extension("kicad_sch"))
            .collect()),
        Err(error) => Err(format!("the owning project's editor lock: {error}")),
    }
}

/// Makes every schematic write in this process check its owning root's lock.
pub(crate) fn install_schematic_editor_owners() {
    copperpour_sexp::writer::set_editor_owners(schematic_editor_owners);
}

/// The `conflict` refusal for a schematic write blocked by KiCad's editor lock.
/// `paths` names the schematic without a Windows verbatim prefix, and the message
/// names both the lock file and the failed `operation`.
pub(crate) fn schematic_editor_lock_refusal(
    operation: &str,
    locked: &LockedDocument<'_>,
) -> CallToolResult {
    let shown = copperpour_sexp::paths::display_path(locked.path);
    let lock = copperpour_sexp::paths::display_path(locked.lock_path);
    let message = match locked.inspection_error {
        None => format!(
            "KiCad's editor lock '{lock}' is present, so {operation} wrote nothing to \
             '{shown}'. Save and close the schematic in Eeschema, then retry. Remove a \
             stale lock only after confirming that no editor owns the file."
        ),
        Some(reason) => format!(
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
pub(crate) fn unwritten_schematic_refusal(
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
pub(crate) fn replace_if_unchanged(
    path: &std::path::Path,
    what: &str,
    operation: &str,
    read: &str,
    next: String,
) -> anyhow::Result<Option<CallToolResult>> {
    use copperpour_sexp::SexpError;
    #[cfg(test)]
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
pub(crate) fn write_if_unchanged(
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
    #[cfg(test)]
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
pub(crate) fn replace_outcome(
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
#[cfg(test)]
pub(crate) mod write_hook {
    use std::cell::RefCell;
    use std::path::Path;

    thread_local! {
        static SAVE: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub(crate) fn set(content: String) {
        SAVE.with(|slot| *slot.borrow_mut() = Some(content));
    }

    /// Whether a save is still waiting for a write.
    pub(crate) fn armed() -> bool {
        SAVE.with(|slot| slot.borrow().is_some())
    }

    pub(super) fn run(path: &Path) {
        if let Some(content) = SAVE.with(|slot| slot.borrow_mut().take()) {
            std::fs::write(path, content).unwrap();
        }
    }
}

/// The reason string for a footprint file whose root is not `(footprint ...)`.
///
/// A pre-6.0 library file has a `(module ...)` root instead, and those are
/// still everywhere — vendor downloads and older personal libraries. The
/// generic "file root must be a footprint" reads like a dead end there, when
/// one shipped command migrates the file (#304). Name the situation and the
/// way out; keep the generic message for everything else.
pub(crate) fn footprint_root_reason(head: Option<&str>) -> String {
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

/// Extract an optional boolean. Unlike `sch_annotate`'s `opt_bool`, omission
/// is kept apart from `false`, and a present value that is not a boolean is
/// refused rather than treated as omission.
pub fn opt_bool_flag(args: &Value, key: &str) -> Result<Option<bool>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::Bool(value) => Ok(Some(*value)),
        _ => Err(invalid_arg(key, "must be a boolean")),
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
pub(crate) const NOT_READY_NOTE: &str = "KiCad answered AS_NOT_READY. It is either still \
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
/// predates Konnect writing root UUIDs — the file is repaired on its next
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
pub(crate) fn placed_pins(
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
pub(crate) fn is_power_symbol_reference(reference: &str) -> bool {
    reference.starts_with('#')
}

/// Each placed symbol instance with the pins it put on the sheet, as
/// [`placed_pins_by_reference`] reports them.
pub(crate) type PlacedPinsByReference = Vec<(copperpour_sexp::schematic::SymbolInstance, UnitPins)>;

/// The pins one placed unit puts on the sheet, each with its placement.
pub(crate) type UnitPins = Vec<(
    copperpour_sexp::schematic::LibPin,
    copperpour_sexp::geometry::PinTransform,
)>;

/// [`placed_pins`], grouped under the instance that placed each unit, for
/// callers that report pins by name rather than position. The whole instance
/// is returned because a caller reporting a pin usually wants its reference
/// *and* something else about the component — value, uuid, unit — and a
/// reference alone collapses on a pre-annotation sheet where every part is
/// `R?`.
pub(crate) fn placed_pins_by_reference(tree: &copperpour_sexp::SexpNode) -> PlacedPinsByReference {
    placed_symbols_with_pins(tree, false)
        .into_iter()
        .filter_map(|(inst, pins)| Some((inst, pins?)))
        .collect()
}

/// The legacy placement geometry, with the selected pin function for power drivers.
fn placed_pins_for_power_drivers(tree: &copperpour_sexp::SexpNode) -> PlacedPinsByReference {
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
        extract_lib_pins_for_unit, extract_placed_pins, find_lib_symbol, symbol_instance,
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
                    extract_lib_pins_for_unit(sym, inst.unit)
                };
                pins.into_iter().map(|p| (p, t)).collect()
            });
            Some((inst, pins))
        })
        .collect()
}

pub(crate) use copperpour_sexp::schematic::symbol_body_style;

/// Resolve the pins actually drawn by the selected unit and body style.
fn drawn_symbol_pins(tree: &copperpour_sexp::SexpNode) -> Option<PlacedPinsByReference> {
    drawn_symbol_pin_inventory(tree).into_iter().collect()
}

/// An entry for each placed symbol, including unresolved ones.
fn drawn_symbol_pin_inventory(
    tree: &copperpour_sexp::SexpNode,
) -> Vec<Option<(copperpour_sexp::schematic::SymbolInstance, UnitPins)>> {
    drawn_pin_inventory(tree, false)
}

/// Saved geometry with the selected pin function for power drivers.
fn drawn_pins_for_power_drivers(
    tree: &copperpour_sexp::SexpNode,
) -> Vec<Option<(copperpour_sexp::schematic::SymbolInstance, UnitPins)>> {
    drawn_pin_inventory(tree, true)
}

fn drawn_pin_inventory(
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
pub(crate) struct NamedPin {
    pub pin: copperpour_sexp::schematic::LibPin,
    pub t: copperpour_sexp::geometry::PinTransform,
    pub instance_uuid: Option<String>,
}

impl NamedPin {
    pub(crate) fn endpoint(&self) -> (f64, f64) {
        copperpour_sexp::schematic::pin_endpoint(&self.pin, self.t)
    }

    pub(crate) fn outward(&self) -> f64 {
        copperpour_sexp::schematic::pin_outward_direction(&self.pin, self.t)
    }
}

/// Why a reference + pin number names no single placed pin.
pub(crate) enum PinRefusal {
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
    pub(crate) fn describe(&self) -> String {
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
    pub(crate) fn result(self, action: &str, recovery: &str) -> CallToolResult {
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
pub(crate) struct PlacedPins {
    symbols: Vec<(copperpour_sexp::schematic::SymbolInstance, Option<UnitPins>)>,
}

impl PlacedPins {
    pub(crate) fn new(tree: &copperpour_sexp::SexpNode) -> Self {
        Self {
            symbols: placed_symbols_with_pins(tree, false),
        }
    }

    fn from_drawn(pins: PlacedPinsByReference) -> Self {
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
    pub(crate) fn resolve(
        &self,
        reference: &str,
        pin_number: &str,
    ) -> Result<NamedPin, PinRefusal> {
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
pub(crate) fn resolved_placed_pins_by_reference(
    tree: &copperpour_sexp::SexpNode,
) -> Option<PlacedPinsByReference> {
    let grouped = placed_pins_by_reference(tree);
    let placed = copperpour_sexp::schematic::extract_symbol_instances(tree).len();
    (grouped.len() == placed).then_some(grouped)
}

/// The reason a sheet cannot answer for its own pins, shared by every caller
/// that refuses on [`resolved_placed_pins_by_reference`] returning `None`.
pub(crate) const UNRESOLVED_PIN_GEOMETRY: &str =
    "one or more placed symbols have unresolved library pin geometry";

/// [`placed_pins_by_reference`] when every placed symbol resolved, else each
/// placed symbol that did not, as `R1 (lib_id 'Device:R')`, once per symbol
/// and in sheet order (#1147).
///
/// The same rule as [`resolved_placed_pins_by_reference`], for callers whose
/// refusal names what is missing: a symbol whose library definition is not
/// embedded contributes no pins, so its pins, and the net a power symbol
/// names, would be missing from the answer with nothing to say so.
pub(crate) fn placed_pins_or_unresolved(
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
pub(crate) fn unresolved_symbols_reason(what: &str, unresolved: &[String]) -> String {
    format!(
        "Cannot {what}: {UNRESOLVED_PIN_GEOMETRY}; lib_symbols has no definition for {}",
        unresolved.join(", ")
    )
}

/// All symbol pin connection points in a parsed schematic tree. These drive
/// junction insertion, and a dot dropped on a phantom pin where two wires
/// cross would short them — hence [`placed_pins`]' unit-awareness.
pub(crate) fn all_pin_endpoints(tree: &copperpour_sexp::SexpNode) -> Vec<(f64, f64)> {
    placed_pins(tree)
        .into_iter()
        .map(|(p, t)| copperpour_sexp::schematic::pin_endpoint(&p, t))
        .collect()
}

/// What a junction count takes as an exit besides wires, as eeschema's
/// `JUNCTION_HELPERS::AnalyzePoint` counts them: each symbol's pin tips, with
/// pins one symbol stacks on a tip counted once, each sheet pin, and each bus
/// entry's wire end.
pub(crate) fn junction_exit_points(tree: &copperpour_sexp::SexpNode) -> Vec<(f64, f64)> {
    junction_exits(
        &placed_pins_by_reference(tree),
        copperpour_sexp::schematic::extract_sheet_pins(tree),
        sch_connectivity::bus_entry_wire_ends(
            tree,
            &copperpour_sexp::schematic::extract_buses(tree),
            sch_connectivity::COINCIDENT_TOLERANCE,
        ),
    )
}

/// [`junction_exit_points`] from pieces a caller already holds, so the
/// [`sch_connectivity::ConnectivityIndex`] counts what the wire tools count
/// without resolving the pins twice.
pub(crate) fn junction_exits(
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
pub(crate) fn dedup_points(points: impl IntoIterator<Item = (f64, f64)>) -> Vec<(f64, f64)> {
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
pub(crate) fn pin_outward_at(tree: &copperpour_sexp::SexpNode, x: f64, y: f64) -> Option<f64> {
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
pub(crate) struct StubDirection {
    pub name: &'static str,
    /// Unit offset in schematic space (Y grows downward).
    pub dx: f64,
    pub dy: f64,
    pub label_rotation: f64,
}

impl StubDirection {
    /// Where a stub of `length` mm from `anchor` ends, and its label sits.
    pub(crate) fn end(&self, (x, y): (f64, f64), length: f64) -> (f64, f64) {
        use copperpour_sexp::geometry::round6;
        (round6(x + self.dx * length), round6(y + self.dy * length))
    }
}

/// Numbers in `text` with more than the six decimals KiCad writes, such as
/// `54.60999999999999` (#747).
#[cfg(test)]
pub(crate) fn long_decimals(text: &str) -> Vec<&str> {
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
#[cfg(test)]
pub(crate) fn noisy_numbers(value: &Value) -> Vec<String> {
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
pub(crate) fn stub_direction(direction: &str, outward: Option<f64>) -> StubDirection {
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
pub(crate) fn stub_directions(direction: &str, outward: Option<f64>) -> Vec<StubDirection> {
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
pub(crate) fn add_pin_midwire_junctions(
    sch_path: &std::path::Path,
    reference: &str,
) -> anyhow::Result<Vec<(f64, f64)>> {
    use copperpour_sexp::geometry::{point_on_segment, points_coincident};
    use copperpour_sexp::schematic::{
        extract_junctions, extract_lib_pins_for_unit, extract_symbol_instances, extract_wires,
        find_lib_symbol, pin_endpoint, read_schematic,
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
        // Unit-aware for the same reason as all_pin_endpoints: this one writes
        // to the user's file, so a phantom-pin junction is a real defect.
        for pin in extract_lib_pins_for_unit(sym, inst.unit) {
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
pub(crate) fn positioned_property(
    name: &str,
    value: &str,
    x: f64,
    y: f64,
    rotation: f64,
    hide: bool,
    justify: copperpour_schematic_editor::library::FieldJustify,
) -> copperpour_schematic_editor::Property {
    use copperpour_schematic_editor::sexp::{atom, SexpNode};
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
pub(crate) fn field_at(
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
pub(crate) const FALLBACK_REFERENCE_AT: (f64, f64, f64) = (0.0, 3.81, 0.0);
pub(crate) const FALLBACK_VALUE_AT: (f64, f64, f64) = (0.0, -3.81, 0.0);

// ─── Response helpers ────────────────────────────────────────────────────────

/// Read a presentation limit without narrowing through `u64` or silently
/// defaulting malformed direct calls. JSON Schema also accepts integral floats.
pub(crate) fn response_limit(
    args: &serde_json::Value,
    default: usize,
) -> Result<usize, CallToolResult> {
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
pub(crate) struct BoundedList<'a, T> {
    pub(crate) count: usize,
    pub(crate) shown: usize,
    pub(crate) truncated: bool,
    pub(crate) items: &'a [T],
}

impl<'a, T> BoundedList<'a, T> {
    pub(crate) fn new(items: &'a [T], limit: usize) -> Self {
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
pub(crate) fn require_user_path(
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

/// KiCad's user config dir: the newest `MAJOR.MINOR` under the base (#138); `None` when no base is known.
pub fn kicad_config_dir() -> Option<std::path::PathBuf> {
    let config_home = std::env::var_os("KICAD_CONFIG_HOME");
    let base = choose_kicad_config_base(config_home.as_deref(), kicad_config_base())?;
    Some(select_kicad_config_dir(&base))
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

/// The highest `MAJOR.MINOR` subdir of `base` (10.99 beats 10.0, 11.0 beats 10.99), else `base/10.0`.
fn select_kicad_config_dir(base: &std::path::Path) -> std::path::PathBuf {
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
            select_kicad_config_dir(base.path()),
            base.path().join("10.0")
        );
    }

    #[test]
    fn a_nightly_dir_beats_an_older_stable_dir() {
        let base = base_with(&["10.0", "10.99", "9.0"]);
        assert_eq!(
            select_kicad_config_dir(base.path()),
            base.path().join("10.99")
        );
    }

    #[test]
    fn the_next_major_beats_the_nightly() {
        let base = base_with(&["10.99", "11.0"]);
        assert_eq!(
            select_kicad_config_dir(base.path()),
            base.path().join("11.0")
        );
    }

    #[test]
    fn non_version_names_and_files_are_ignored() {
        let base = base_with(&["9.0", "99", "10.0.bak", "colors", "11.x", "v12.0"]);
        std::fs::write(base.path().join("12.0"), "not a dir").unwrap();
        assert_eq!(
            select_kicad_config_dir(base.path()),
            base.path().join("9.0")
        );
    }

    #[test]
    fn an_empty_or_missing_base_falls_back_to_10_0() {
        let base = base_with(&[]);
        assert_eq!(
            select_kicad_config_dir(base.path()),
            base.path().join("10.0")
        );
        let missing = base.path().join("missing");
        assert_eq!(select_kicad_config_dir(&missing), missing.join("10.0"));
    }
}

// ─── lib_symbols embedding ──────────────────────────────────────────────────

/// Refuse the requested edit when the symbol could not be resolved or embedded.
/// The preparation helpers do not establish which prerequisite failed.
pub fn lib_symbol_not_found_error(
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
    operation: &str,
) -> CallToolResult {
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
pub(crate) fn lib_symbol_not_found_message(
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
) -> String {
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
    let Some(sym_def) = format_embedded_lib_symbol(lib_id, src, &indent) else {
        return false;
    };

    // Edit a copy, so a definition that does not land leaves `content` as it
    // was for the caller to save or discard.
    let mut staged = content.clone();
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
        staged.insert_str(after, &format!("\n{indent}(lib_symbols\n{indent})"));
    }
    if let Some((_, block_end)) = section(&staged)
        .and_then(|start| copperpour_sexp::writer::find_balanced_block(&staged, start))
    {
        let close = block_end - 1;
        let after_last_child = staged[..close].trim_end().len();
        staged.replace_range(after_last_child..close, &format!("\n{sym_def}\n{indent}"));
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

/// Serialize a flattened library definition as a child of `lib_symbols`,
/// using the same writer and depth as the schematic model.
fn format_embedded_lib_symbol(
    lib_id: &str,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
    indent: &str,
) -> Option<String> {
    use copperpour_schematic_editor::sexp::writer::write_at_depth;

    let definition =
        copperpour_schematic_editor::library::resolve_lib_symbol_flattened_node(lib_id, src)?;
    Some(write_at_depth(&definition, indent, 2))
}

/// Outcome of re-embedding one symbol definition.
pub(crate) enum ReembedOutcome {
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
pub(crate) fn reembed_lib_symbols(
    content: &mut String,
    lib_ids: &[String],
    allow_pin_moves: bool,
    src: &dyn copperpour_schematic_editor::library::SymbolLibrarySource,
) -> Vec<ReembedOutcome> {
    let blocks = copperpour_sexp::writer::find_direct_child_blocks(content, "lib_symbols");
    let indent = copperpour_schematic_editor::sexp::writer::detect_indent(content);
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
        let Some(sym_def) = format_embedded_lib_symbol(lib_id, src, &indent) else {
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
        edits.push((start, end, fresh.to_string()));
        outcomes.push(ReembedOutcome::Updated);
    }

    edits.sort_by_key(|&(start, ..)| std::cmp::Reverse(start));
    for (start, end, fresh) in edits {
        content.replace_range(start..end, &fresh);
    }
    outcomes
}

/// The unescaped quoted name in a `(symbol "Lib:Name" …)` definition.
///
/// Older Copperpour releases could put the name on a separate line, so parse
/// the header token independently of layout.
fn lib_symbol_name(block: &str) -> Option<String> {
    let block = block.trim_start();
    if !block.starts_with('(') {
        return None;
    }
    let (head, name) = symbol_fields::header(block, 0)?;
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

/// Find directories holding a bundled KiCAD library kind — `"symbols"`,
/// `"footprints"`, `"3dmodels"` or `"template"`.
///
/// The matching environment variable wins when KiCad has exported it (it does
/// so for plugins); otherwise the well-known install locations are searched,
/// newest KiCad first. The names are not a plain uppercasing of `kind` — they
/// are singular, and the 3D one is not a word:
///
/// | `kind`        | variable                |
/// |---------------|-------------------------|
/// | `symbols`     | `KICAD<major>_SYMBOL_DIR`    |
/// | `footprints`  | `KICAD<major>_FOOTPRINT_DIR` |
/// | `3dmodels`    | `KICAD<major>_3DMODEL_DIR`   |
/// | `template`    | `KICAD<major>_TEMPLATE_DIR`  |
pub(crate) fn find_kicad_library_dirs(kind: &str) -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        if p.is_dir() && !dirs.contains(&p) {
            dirs.push(p);
        }
    };

    if let Some(suffix) = kicad_env_suffix(kind) {
        for major in ["10", "9", "8"] {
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
pub(crate) struct SchematicOwnership {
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
    /// The schematic eeschema opens for this project, and so the one it
    /// locks: it takes the project from that file's name (`OpenProjectFiles`).
    pub(crate) fn editor_schematic(&self) -> std::path::PathBuf {
        self.project_file.with_extension("kicad_sch")
    }

    /// For a tool that reads one top-level sheet's hierarchy as the whole
    /// design: eeschema connects and numbers every top-level sheet as one
    /// (`SCHEMATIC::BuildSheetListSortedByPageNumbers`), so another is refused.
    pub(crate) fn single_top_level_sheet(&self) -> Result<(), String> {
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
pub(crate) struct TopLevelSheet {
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
pub(crate) fn listed_top_level_sheets(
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
pub(crate) fn key_top_level_sheets(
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
pub(crate) fn top_level_instance_paths(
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProjectConflictReason {
    /// Every candidate project hierarchy parsed cleanly, and none of them owns
    /// the target schematic (neither as a top-level sheet nor as a linked child).
    Unlinked,
    /// More than one candidate project owns the target schematic.
    MultipleOwners,
    /// At least one candidate root or child sheet could not be read or parsed,
    /// so ownership could not be established.
    IncompleteHierarchy,
}

/// Candidate projects exist, but unique schematic ownership is not proven.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SchematicTargetError {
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
            Self::ProjectConflict { target, roots, .. } => write!(
                formatter,
                "Cannot establish unique project ownership for schematic '{}' in '{}'. \
                 Candidate root schematics: {}. Restore the saved sheet hierarchy or \
                 separate the independent document from unrelated projects before retrying.",
                target.display(),
                copperpour_sexp::writer::parent_directory(target).display(),
                roots
                    .iter()
                    .map(|root| root.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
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
pub(crate) fn suggested_sheet_file(
    root: &std::path::Path,
    target: &std::path::Path,
) -> Option<String> {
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
pub(crate) fn unlinked_schematic_next_calls(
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
    pub(crate) fn into_tool_result(self) -> CallToolResult {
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
pub(crate) fn resolve_schematic_ownership(
    target: &std::path::Path,
) -> Result<Option<SchematicOwnership>, SchematicTargetError> {
    resolve_schematic_ownership_from(target, std::env::current_dir)
}

/// [`resolve_schematic_ownership`], with a relative `target` scanned from
/// `current_dir()` instead of the process's, so tests need not depend on
/// what sits above the checkout (#558).
pub(crate) fn resolve_schematic_ownership_from(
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

fn resolve_schematic_ownership_with(
    target: &std::path::Path,
    current_dir: impl FnOnce() -> std::io::Result<std::path::PathBuf>,
    load: LoadHierarchySheet<'_>,
    preserve_placements: bool,
) -> Result<Option<SchematicOwnership>, SchematicTargetError> {
    let project_files = candidate_project_files_from(target, current_dir)?;

    let mut roots = Vec::new();
    let mut owners = Vec::new();
    let mut complete = true;
    for project_file in project_files {
        let listed = listed_top_level_sheets(&project_file);
        roots.extend(listed.iter().map(|(schematic, _)| schematic.clone()));
        let Some(top_level_sheets) = key_top_level_sheets_with(listed, None, load) else {
            complete = false;
            continue;
        };

        let found = paths_under_each(&top_level_sheets, target, None, load, preserve_placements);
        complete &= found.iter().all(Option::is_some);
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
    if !roots.is_empty() && (owners.len() != 1 || !complete) {
        let reason = if owners.len() > 1 {
            ProjectConflictReason::MultipleOwners
        } else if !complete {
            ProjectConflictReason::IncompleteHierarchy
        } else {
            ProjectConflictReason::Unlinked
        };
        return Err(SchematicTargetError::ProjectConflict {
            target: target.to_path_buf(),
            roots,
            reason,
        });
    }
    Ok(owners.pop())
}

/// Every `.kicad_pro` in `target`'s directory and each directory above it:
/// the candidate projects `resolve_schematic_ownership` judges ownership
/// among; empty for a path with no directory.
pub(crate) fn candidate_project_files(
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
    if depth > crate::tools::sch_hierarchy::MAX_HIERARCHY_DEPTH {
        return false;
    }
    let canonical = canonical_schematic_path(current);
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

pub(crate) fn same_schematic_document(left: &std::path::Path, right: &std::path::Path) -> bool {
    canonical_schematic_path(left) == canonical_schematic_path(right)
}

fn canonical_schematic_path(path: &std::path::Path) -> std::path::PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Resolve `sch_path`'s place in its project.
///
/// Falls back to treating the file as its own root only when no candidate
/// project exists. Unproven or ambiguous ownership is a structured conflict.
pub(crate) fn sheet_instance_context(
    sch_path: &std::path::Path,
    sch: &mut copperpour_schematic_editor::Schematic,
) -> Result<SheetInstanceContext, SchematicTargetError> {
    let own_root = ensure_root_uuid(sch);
    let ownership = resolve_schematic_ownership(sch_path)?;
    Ok(instance_context_from_ownership(
        sch_path, &own_root, ownership,
    ))
}

/// Same ownership rules as the edit path, without creating cooperative
/// lockfiles. The requested document is the same snapshot the caller analyses.
pub(super) fn saved_sheet_instance_context(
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
    Ok(instance_context_from_ownership(path, own_root, ownership))
}

fn instance_context_from_ownership(
    sch_path: &std::path::Path,
    own_root: &str,
    ownership: Option<SchematicOwnership>,
) -> SheetInstanceContext {
    let standalone = SheetInstanceContext {
        project_name: project_name_for(sch_path),
        instance_path: format!("/{own_root}"),
        instance_paths: vec![format!("/{own_root}")],
        is_child_sheet: false,
    };
    let Some(ownership) = ownership else {
        return standalone;
    };
    let instance_path = ownership
        .instance_paths
        .first()
        .cloned()
        .unwrap_or_else(|| standalone.instance_path.clone());
    SheetInstanceContext {
        project_name: ownership
            .project_file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string(),
        instance_path,
        instance_paths: ownership.instance_paths,
        is_child_sheet: !same_schematic_document(&ownership.root_schematic, sch_path),
    }
}

/// Symbols named per distinct diagnosis before the rest become a count.
const STALE_IDENTITY_SAMPLE: usize = 3;
/// Distinct diagnoses spelled out before the rest become a count.
const STALE_DIAGNOSIS_SAMPLE: usize = 5;

/// Render at most `limit` of `items` with `render` and count the remainder, so
/// a diagnostic cannot grow with the size of the sheet it describes. Only the
/// named items are rendered.
fn join_bounded<T>(items: &[T], limit: usize, render: impl Fn(&T) -> String) -> String {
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
pub(crate) fn instance_references_agree(reference: &str, records: &[impl AsRef<str>]) -> bool {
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
pub(crate) fn validate_sheet_instance_state(
    sch_path: &std::path::Path,
    schematic: &copperpour_schematic_editor::Schematic,
    context: &SheetInstanceContext,
) -> Result<(), SchematicTargetError> {
    let mut expected = context
        .instance_paths
        .iter()
        .map(|path| (context.project_name.clone(), path.clone()))
        .collect::<Vec<_>>();
    expected.sort();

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
            "placed-symbol instance metadata disagrees with project '{}': \
             {stale_count} of {} placed symbols are stale; every symbol must record \
             exactly [{}]; {diagnoses}",
            context.project_name,
            schematic.symbols.len(),
            format_paths(&expected)
        ),
    })
}

#[cfg(test)]
pub(crate) mod schematic_target_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    pub(crate) fn native_project(directory: &Path) -> (PathBuf, PathBuf) {
        std::fs::create_dir_all(directory).unwrap();
        for (name, bytes) in [
            (
                "complex_hierarchy.kicad_pro",
                include_bytes!(
                    "../../tests/fixtures/project_ownership/complex_hierarchy.kicad_pro"
                )
                .as_slice(),
            ),
            (
                "complex_hierarchy.kicad_sch",
                include_bytes!(
                    "../../tests/fixtures/project_ownership/complex_hierarchy.kicad_sch"
                )
                .as_slice(),
            ),
            (
                "ampli_ht.kicad_sch",
                include_bytes!("../../tests/fixtures/project_ownership/ampli_ht.kicad_sch")
                    .as_slice(),
            ),
        ] {
            std::fs::write(directory.join(name), bytes).unwrap();
        }
        (
            directory.join("complex_hierarchy.kicad_sch"),
            directory.join("ampli_ht.kicad_sch"),
        )
    }

    pub(crate) fn native_deep_project(directory: &Path) -> (PathBuf, PathBuf) {
        let (root, child) = native_project(directory);
        let nested = directory.join("sheets/deep/ampli_ht.kicad_sch");
        std::fs::create_dir_all(nested.parent().unwrap()).unwrap();
        std::fs::rename(child, &nested).unwrap();
        let content = std::fs::read_to_string(&root).unwrap();
        assert_eq!(content.matches("\"ampli_ht.kicad_sch\"").count(), 2);
        std::fs::write(
            &root,
            content.replace(
                "\"ampli_ht.kicad_sch\"",
                "\"sheets/deep/ampli_ht.kicad_sch\"",
            ),
        )
        .unwrap();
        (root, nested)
    }

    fn assert_conflict(result: &CallToolResult, directory: &Path, roots: &[PathBuf]) {
        assert!(result.is_error, "{result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected structured text error")
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "conflict");
        let mut expected = vec![directory.display().to_string()];
        let mut roots = roots.to_vec();
        roots.sort();
        roots.dedup();
        expected.extend(roots.iter().map(|root| root.display().to_string()));
        assert_eq!(body["error"]["paths"], serde_json::json!(expected));
        for path in expected {
            assert!(body["message"].as_str().unwrap().contains(&path));
        }
    }

    #[test]
    fn native_hierarchy_preserves_both_child_instance_paths() {
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_deep_project(directory.path());
        let owner = resolve_schematic_ownership(&child).unwrap().unwrap();
        assert_eq!(owner.root_schematic, root);
        assert_eq!(owner.project_file, root.with_extension("kicad_pro"));
        assert_eq!(
            owner.instance_paths,
            [
                "/5b9623a5-6d01-41fc-9865-e1bc779418c8/00000000-0000-0000-0000-00004b3a1333",
                "/5b9623a5-6d01-41fc-9865-e1bc779418c8/00000000-0000-0000-0000-00004b3a13a4",
            ]
        );
    }

    #[test]
    fn no_candidate_project_allows_a_loose_schematic() {
        let directory = tempfile::tempdir().unwrap();
        let loose = blank(&directory.path().join("loose.kicad_sch"));
        assert_eq!(resolve_schematic_ownership(&loose).unwrap(), None);
        assert_eq!(
            library::project_root_for(&loose).unwrap(),
            Some(directory.path().to_path_buf())
        );
    }

    #[test]
    fn relative_target_uses_project_ancestors_above_working_directory() {
        const CHILD_ROOT: &str = "COPPERPOUR_TEST_OWNERSHIP_CHILD_ROOT";
        if let Some(root) = std::env::var_os(CHILD_ROOT) {
            let root = PathBuf::from(root);
            let target = Path::new("ampli_ht.kicad_sch");
            let owner = resolve_schematic_ownership(target).unwrap().unwrap();
            // On macOS, cwd can resolve /var through /private/var. Compare the
            // actual files instead of requiring the same symlink spelling.
            assert_eq!(
                owner.root_schematic.canonicalize().unwrap(),
                root.canonicalize().unwrap()
            );
            assert_eq!(
                library::project_root_for(target)
                    .unwrap()
                    .unwrap()
                    .canonicalize()
                    .unwrap(),
                root.parent().unwrap().canonicalize().unwrap()
            );
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_deep_project(directory.path());
        // A subprocess changes cwd without racing other tests in this process.
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tools::schematic_target_tests::relative_target_uses_project_ancestors_above_working_directory", "--nocapture"])
            .current_dir(child.parent().unwrap())
            .env(CHILD_ROOT, root)
            .output().unwrap();
        assert!(
            output.status.success(),
            "relative-path probe failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn incomplete_directory_discovery_is_a_refusal_not_a_loose_schematic() {
        let directory = tempfile::tempdir().unwrap();
        let unreadable = directory.path().join("not-a-directory");
        write(&unreadable, "regular file");
        let target = unreadable.join("loose.kicad_sch");
        let result = resolve_schematic_ownership(&target)
            .unwrap_err()
            .into_tool_result();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("file_not_found")
        );
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected structured refusal")
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["path"], unreadable.display().to_string());
    }

    #[test]
    fn depth_limited_native_hierarchy_is_a_conflict() {
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_project(directory.path());
        let source = std::fs::read_to_string(&root).unwrap();
        for depth in 0..=sch_hierarchy::MAX_HIERARCHY_DEPTH + 1 {
            let current = if depth == 0 {
                root.clone()
            } else {
                directory.path().join(format!("level-{depth}.kicad_sch"))
            };
            let next = if depth == sch_hierarchy::MAX_HIERARCHY_DEPTH + 1 {
                "ampli_ht.kicad_sch".to_string()
            } else {
                format!("level-{}.kicad_sch", depth + 1)
            };
            // Keep one reference per level to avoid exponential repeated-sheet
            // expansion. The second sheet becomes a cycle back to the root.
            let content = source
                .replacen("\"ampli_ht.kicad_sch\"", &format!("\"{next}\""), 1)
                .replacen(
                    "\"ampli_ht.kicad_sch\"",
                    "\"complex_hierarchy.kicad_sch\"",
                    1,
                );
            std::fs::write(current, content).unwrap();
        }
        let result = resolve_schematic_ownership(&child)
            .unwrap_err()
            .into_tool_result();
        assert_conflict(&result, directory.path(), &[root]);
    }

    #[test]
    fn native_owner_is_selected_among_readable_unrelated_candidates() {
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_project(directory.path());
        write(&directory.path().join("unrelated.kicad_pro"), "{}");
        std::fs::copy(&child, directory.path().join("unrelated.kicad_sch")).unwrap();
        assert_eq!(
            resolve_schematic_ownership(&child)
                .unwrap()
                .unwrap()
                .root_schematic,
            root
        );
    }

    #[test]
    fn unreadable_competitor_cannot_prove_a_native_owner_is_unique() {
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_project(directory.path());
        write(&directory.path().join("unknown.kicad_pro"), "{}");
        // A directory at the root path deterministically fails read_to_string on
        // every platform, including privileged CI where chmod cannot deny reads.
        let unreadable = directory.path().join("unknown.kicad_sch");
        std::fs::create_dir(&unreadable).unwrap();
        let result = resolve_schematic_ownership(&child)
            .unwrap_err()
            .into_tool_result();
        assert_conflict(&result, directory.path(), &[root, unreadable]);
    }

    #[test]
    fn incomplete_native_hierarchy_does_not_prove_unique_membership() {
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_project(directory.path());
        let content = std::fs::read_to_string(&root).unwrap();
        std::fs::write(
            &root,
            content.replacen("\"ampli_ht.kicad_sch\"", "\"missing.kicad_sch\"", 1),
        )
        .unwrap();
        let result = resolve_schematic_ownership(&child)
            .unwrap_err()
            .into_tool_result();
        assert_conflict(&result, directory.path(), &[root]);
    }

    #[test]
    fn conflict_reports_all_candidates_including_unproven_roots() {
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_project(directory.path());
        let second = directory.path().join("second.kicad_sch");
        std::fs::copy(&root, &second).unwrap();
        write(&second.with_extension("kicad_pro"), "{}");
        let missing = directory.path().join("missing.kicad_sch");
        write(&missing.with_extension("kicad_pro"), "{}");
        let result = resolve_schematic_ownership(&child)
            .unwrap_err()
            .into_tool_result();
        assert_conflict(&result, directory.path(), &[root, second, missing]);
    }

    #[test]
    fn adjacent_library_tables_override_unproven_ancestor_for_library_lookup() {
        for table in ["sym-lib-table", "fp-lib-table"] {
            let directory = tempfile::tempdir().unwrap();
            write(&directory.path().join("missing.kicad_pro"), "{}");
            let loose = blank(&directory.path().join("nested/loose.kicad_sch"));
            let parent = loose.parent().unwrap();
            write(&parent.join(table), "");
            assert_eq!(
                library::project_root_for(&loose).unwrap(),
                Some(parent.to_path_buf())
            );
        }
    }

    #[test]
    fn sibling_project_does_not_bypass_conflicting_native_owner() {
        let directory = tempfile::tempdir().unwrap();
        let (outer, _) = native_project(directory.path());
        let nested = directory.path().join("nested");
        let (inner, _) = native_project(&nested);
        let content = std::fs::read_to_string(&outer).unwrap();
        std::fs::write(
            &outer,
            content.replace(
                "\"ampli_ht.kicad_sch\"",
                "\"nested/complex_hierarchy.kicad_sch\"",
            ),
        )
        .unwrap();
        let result = library::project_root_for(&inner)
            .unwrap_err()
            .into_tool_result();
        assert_conflict(&result, &nested, &[outer, inner]);
    }

    #[tokio::test]
    async fn symbol_loading_and_erc_preflight_ownership_without_writing() {
        let directory = tempfile::tempdir().unwrap();
        let (root, child) = native_project(directory.path());
        let loose = directory.path().join("nested/loose.kicad_sch");
        std::fs::create_dir_all(loose.parent().unwrap()).unwrap();
        std::fs::copy(child, &loose).unwrap();
        let before = std::fs::read(&loose).unwrap();
        let context = Arc::new(ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        ));
        let mut tools = sch_components::tools();
        tools.extend(sch_batch::tools());
        tools.extend(sch_wiring::tools());
        tools.extend(sch_export::tools());
        for (name, mut args) in [
            (
                "add_schematic_component",
                serde_json::json!({"lib_id":"complex_hierarchy:R","reference":"R999","x":100.0,"y":100.0}),
            ),
            (
                "batch_place_components",
                serde_json::json!({"components":[
                    {"lib_id":"complex_hierarchy:R","reference":"R999","x":100.0,"y":100.0},
                    {"lib_id":"complex_hierarchy:R","reference":"R998","x":110.0,"y":100.0}
                ]}),
            ),
            ("update_symbols_from_library", serde_json::json!({})),
            (
                "replace_component",
                serde_json::json!({"reference":"C201","new_lib_id":"complex_hierarchy:R"}),
            ),
            (
                "add_power_symbol",
                serde_json::json!({"power_net":"GND","x":100.0,"y":100.0}),
            ),
            // No such pin: ownership is still the refusal, not the pin.
            (
                "batch_add_power_symbol",
                serde_json::json!({"power_net":"GND","pins":[{"reference":"C201","pin_number":"99"}]}),
            ),
            ("run_erc", serde_json::json!({})),
        ] {
            args["schematic"] = serde_json::json!(loose.display().to_string());
            let tool = tools.iter().find(|tool| tool.name == name).unwrap();
            let result = (tool.handler)(&args, context.clone()).await.unwrap();
            assert!(
                std::fs::read(&loose).unwrap() == before,
                "{name} changed the schematic before resolving ownership"
            );
            assert_conflict(
                &result,
                loose.parent().unwrap(),
                std::slice::from_ref(&root),
            );
        }
    }

    fn write(path: &Path, content: &str) -> PathBuf {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
        path.to_path_buf()
    }

    fn blank(path: &Path) -> PathBuf {
        write(path, &blank_schematic_template())
    }

    fn root_with_child(path: &Path, root_uuid: &str, child: &str, sheet_uuid: &str) -> PathBuf {
        write(
            path,
            &format!(
                r#"(kicad_sch
	(version 20250610)
	(generator "eeschema")
	(uuid "{root_uuid}")
	(paper "A4")
	(lib_symbols)
	(sheet
		(at 20 20)
		(size 40 20)
		(uuid "{sheet_uuid}")
		(property "Sheetname" "Child" (at 20 19.365 0))
		(property "Sheetfile" "{child}"(at 20 40.635 0))
	)
	(sheet_instances (path "/" (page "1")))
)
"#,
            ),
        )
    }

    #[test]
    fn exact_project_root_is_resolved() {
        let directory = tempfile::tempdir().unwrap();
        write(&directory.path().join("control.kicad_pro"), "{}");
        let root = blank(&directory.path().join("control.kicad_sch"));

        let owner = resolve_schematic_ownership(&root).unwrap().unwrap();

        assert_eq!(
            owner.project_file,
            directory.path().join("control.kicad_pro")
        );
        assert_eq!(owner.root_schematic, root);
        assert_eq!(owner.instance_paths.len(), 1);
    }

    #[test]
    fn deep_child_is_proven_through_the_parsed_hierarchy() {
        let directory = tempfile::tempdir().unwrap();
        write(&directory.path().join("control.kicad_pro"), "{}");
        root_with_child(
            &directory.path().join("control.kicad_sch"),
            "root-uuid",
            "sheets/mid.kicad_sch",
            "mid-sheet-uuid",
        );
        root_with_child(
            &directory.path().join("sheets/mid.kicad_sch"),
            "mid-file-uuid",
            "deep/child.kicad_sch",
            "child-sheet-uuid",
        );
        let child = blank(&directory.path().join("sheets/deep/child.kicad_sch"));

        let owner = resolve_schematic_ownership(&child).unwrap().unwrap();

        assert_eq!(
            owner.project_file,
            directory.path().join("control.kicad_pro")
        );
        assert_eq!(
            owner.instance_paths,
            ["/root-uuid/mid-sheet-uuid/child-sheet-uuid"]
        );
    }

    #[test]
    fn loose_sheet_under_an_unrelated_project_returns_conflict() {
        let directory = tempfile::tempdir().unwrap();
        write(&directory.path().join("unrelated.kicad_pro"), "{}");
        blank(&directory.path().join("unrelated.kicad_sch"));
        let loose = blank(&directory.path().join("work/loose.kicad_sch"));

        let result = resolve_schematic_ownership(&loose)
            .unwrap_err()
            .into_tool_result();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("conflict")
        );
    }

    #[test]
    fn two_structural_owners_return_existing_conflict() {
        let outer = tempfile::tempdir().unwrap();
        write(&outer.path().join("outer.kicad_pro"), "{}");
        root_with_child(
            &outer.path().join("outer.kicad_sch"),
            "outer-root",
            "nested/child.kicad_sch",
            "outer-path",
        );

        let nested = outer.path().join("nested");
        write(&nested.join("inner.kicad_pro"), "{}");
        root_with_child(
            &nested.join("inner.kicad_sch"),
            "inner-root",
            "child.kicad_sch",
            "inner-path",
        );
        let child = blank(&nested.join("child.kicad_sch"));

        let error = resolve_schematic_ownership(&child).unwrap_err();
        let SchematicTargetError::ProjectConflict {
            target,
            roots,
            reason,
        } = error
        else {
            panic!("expected ownership conflict")
        };
        assert_eq!(target, child);
        assert_eq!(roots.len(), 2);
        assert_eq!(reason, ProjectConflictReason::MultipleOwners);
        let result = SchematicTargetError::ProjectConflict {
            target,
            roots,
            reason,
        }
        .into_tool_result();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("conflict")
        );
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(
            body.get("recovery").is_none(),
            "multiple owners must not suggest add_hierarchical_sheet: {body}"
        );
        assert!(
            !body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("add_hierarchical_sheet"),
            "multiple owners message must not suggest linking: {body}"
        );
    }

    #[test]
    fn missing_or_unreadable_candidate_root_returns_conflict() {
        let directory = tempfile::tempdir().unwrap();
        write(&directory.path().join("missing.kicad_pro"), "{}");
        write(&directory.path().join("broken.kicad_pro"), "{}");
        write(
            &directory.path().join("broken.kicad_sch"),
            "not a schematic",
        );
        let target = blank(&directory.path().join("nested/loose.kicad_sch"));

        let error = resolve_schematic_ownership(&target).unwrap_err();
        assert!(
            matches!(
                error,
                SchematicTargetError::ProjectConflict {
                    reason: ProjectConflictReason::IncompleteHierarchy,
                    ..
                }
            ),
            "expected IncompleteHierarchy, got {error:?}"
        );
        let result = error.into_tool_result();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("conflict")
        );
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert!(
            body.get("recovery").is_none(),
            "incomplete hierarchy must not suggest add_hierarchical_sheet: {body}"
        );
    }

    #[test]
    fn unlinked_conflict_carries_add_hierarchical_sheet_recovery() {
        let directory = tempfile::tempdir().unwrap();
        write(&directory.path().join("proj.kicad_pro"), "{}");
        let root = blank(&directory.path().join("proj.kicad_sch"));
        let loose = blank(&directory.path().join("work/loose.kicad_sch"));

        let error = resolve_schematic_ownership(&loose).unwrap_err();
        assert!(
            matches!(
                error,
                SchematicTargetError::ProjectConflict {
                    reason: ProjectConflictReason::Unlinked,
                    ..
                }
            ),
            "expected Unlinked, got {error:?}"
        );
        let result = error.into_tool_result();
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(
            body["error"]["paths"],
            serde_json::json!([
                loose.parent().unwrap().display().to_string(),
                root.display().to_string(),
            ]),
            "{body}"
        );
        assert_eq!(body["recovery"]["cause"], "unlinked_schematic", "{body}");
        assert_eq!(
            body["recovery"]["evidence"]["next_calls"],
            serde_json::json!([{
                "tool": "add_hierarchical_sheet",
                "arguments": {
                    "schematic": root.display().to_string(),
                    "sheet_file": "work/loose.kicad_sch",
                }
            }]),
            "{body}"
        );
    }

    #[test]
    fn suggested_sheet_file_normalizes_parent_dir_and_rejects_outside_root() {
        let directory = tempfile::tempdir().unwrap();
        let root = blank(&directory.path().join("proj.kicad_sch"));
        let node = blank(&directory.path().join("node.kicad_sch"));
        std::fs::create_dir_all(directory.path().join("sub")).unwrap();

        // A path containing `..` resolves to the real relative file rather than
        // dropping `..` lexically into `"sub/node.kicad_sch"`.
        let with_dotdot = directory.path().join("sub/../node.kicad_sch");
        assert_eq!(
            super::suggested_sheet_file(&root, &with_dotdot).as_deref(),
            Some("node.kicad_sch")
        );

        // When the root sits in a subdirectory and target is outside it,
        // `add_hierarchical_sheet` cannot link target directly, so no bogus
        // `sheet_file` is suggested.
        let nested_root = blank(&directory.path().join("roots/top.kicad_sch"));
        assert_eq!(super::suggested_sheet_file(&nested_root, &node), None);
        assert!(
            super::unlinked_schematic_next_calls(&node, &[nested_root]).is_empty(),
            "outside-root target must not emit a bogus add_hierarchical_sheet call"
        );
    }
}

#[cfg(test)]
mod ipc_failure_evidence_tests {
    use super::ipc_failure_evidence;
    use copperpour_ipc::{PingOutcome, UnreachableReason};

    #[test]
    fn a_responsive_endpoint_has_no_failure() {
        assert!(ipc_failure_evidence(&PingOutcome::Responsive).is_null());
    }

    #[test]
    fn the_kind_is_the_typed_reason_and_the_message_is_kept() {
        let evidence = ipc_failure_evidence(&PingOutcome::Unreachable {
            reason: UnreachableReason::AccessDenied,
            message: "refused".to_string(),
        });
        assert_eq!(evidence["kind"], "access_denied");
        assert_eq!(evidence["message"], "refused");

        let evidence = ipc_failure_evidence(&PingOutcome::RequestFailed {
            message: "AS_NOT_READY".to_string(),
            status: None,
        });
        assert_eq!(evidence["kind"], "request_failed");
        assert_eq!(evidence["message"], "AS_NOT_READY");
        assert!(evidence.get("note").is_none(), "{evidence}");
    }

    /// The note follows KiCad's status code, not the message text (#225).
    #[test]
    fn only_a_not_ready_status_names_a_dialog() {
        use copperpour_ipc::gen::kiapi::common::ApiStatusCode;
        let failed = |status| {
            ipc_failure_evidence(&PingOutcome::RequestFailed {
                message: String::new(),
                status: Some(status),
            })
        };
        assert!(failed(ApiStatusCode::AsNotReady)["note"]
            .as_str()
            .is_some_and(|note| note.contains("modal dialog")));
        assert!(failed(ApiStatusCode::AsBusy).get("note").is_none());
    }
}

#[cfg(test)]
mod unwritten_schematic_refusal_tests {
    use super::unwritten_schematic_refusal;
    use crate::mcp::error::extract_error_kind;
    use copperpour_schematic_editor::Error as EditorError;
    use copperpour_sexp::SexpError;
    fn kind(error: &(dyn std::error::Error + 'static)) -> Option<String> {
        unwritten_schematic_refusal("op", error).map(|result| extract_error_kind(&result).unwrap())
    }

    /// Only errors the writer raises before the rename are refusals; the rest,
    /// a readback mismatch above all, may follow a replacement (#427).
    #[test]
    fn only_errors_before_the_rename_are_refusals() {
        let conflict = Some("conflict".to_string());
        assert_eq!(
            kind(&SexpError::KiCadEditorLocked {
                path: "a.kicad_sch".into(),
                lock_path: "~a.kicad_sch.lck".into(),
                inspection_error: Some("denied".into()),
            }),
            conflict
        );
        assert_eq!(
            kind(&EditorError::KiCadEditorLocked {
                path: "a.kicad_sch".into(),
                lock_path: "~a.kicad_sch.lck".into(),
                inspection_error: None,
            }),
            conflict
        );
        assert_eq!(
            kind(&SexpError::TransactionConflict {
                path: "a.kicad_sch".into(),
                journal: "j.json".into(),
                kind: copperpour_sexp::TransactionConflictKind::BeforeImage,
                reason: "changed".into(),
            }),
            conflict
        );
        assert_eq!(
            kind(&SexpError::TransactionConflict {
                path: "a.kicad_sch".into(),
                journal: "j.json".into(),
                kind: copperpour_sexp::TransactionConflictKind::Recovery,
                reason: "diverged".into(),
            }),
            None
        );
        assert_eq!(
            kind(&SexpError::TransactionConflict {
                path: "a.kicad_sch".into(),
                journal: "j.json".into(),
                kind: copperpour_sexp::TransactionConflictKind::AfterImage,
                reason: "not durable".into(),
            }),
            None
        );
        assert_eq!(
            kind(&SexpError::Conflict {
                path: "a.kicad_sch".into()
            }),
            conflict
        );
        assert_eq!(kind(&EditorError::Conflict("a.kicad_sch".into())), conflict);
        assert_eq!(
            kind(&SexpError::ReadbackMismatch {
                path: "a.kicad_sch".into()
            }),
            None
        );
        assert_eq!(
            kind(&EditorError::ReadbackMismatch("a.kicad_sch".into())),
            None
        );
        assert_eq!(kind(&SexpError::Io(std::io::Error::other("disk"))), None);
        assert_eq!(kind(&EditorError::Io(std::io::Error::other("disk"))), None);
    }

    /// The writer reports the paths it resolved, which on Windows carry the
    /// `\\?\` verbatim prefix; the refusal shows them as a user types them.
    #[test]
    fn a_refusal_shows_paths_without_the_verbatim_prefix() {
        let locked = SexpError::KiCadEditorLocked {
            path: r"\\?\C:\p\a.kicad_sch".into(),
            lock_path: r"\\?\C:\p\~a.kicad_sch.lck".into(),
            inspection_error: None,
        };
        let changed = SexpError::TransactionConflict {
            path: r"\\?\C:\p\a.kicad_sch".into(),
            journal: r"\\?\C:\p\j.json".into(),
            kind: copperpour_sexp::TransactionConflictKind::BeforeImage,
            reason: "changed".into(),
        };
        for error in [locked, changed] {
            let result = unwritten_schematic_refusal("op", &error).unwrap();
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("{result:?}");
            };
            assert!(!text.contains(r"\\?\"), "{text}");
            assert!(text.contains(r"C:\\p\\a.kicad_sch"), "{text}");
        }
    }

    /// A lock path that could not be inspected is not reported as a lock that
    /// is present.
    #[test]
    fn an_unreadable_lock_is_not_called_present() {
        let message = |inspection_error: Option<&str>| {
            let error = SexpError::KiCadEditorLocked {
                path: "a.kicad_sch".into(),
                lock_path: "~a.kicad_sch.lck".into(),
                inspection_error: inspection_error.map(str::to_owned),
            };
            let result = unwritten_schematic_refusal("op", &error).unwrap();
            match &result.content[0] {
                crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
                other => panic!("{other:?}"),
            }
        };
        assert!(message(None).contains("is present"));
        let unreadable = message(Some("permission denied"));
        assert!(!unreadable.contains("is present"), "{unreadable}");
        assert!(unreadable.contains("permission denied"), "{unreadable}");
    }

    #[test]
    fn transaction_conflict_helpers_classify_and_strip_verbatim_prefix() {
        let journal = std::path::Path::new(r"\\?\C:\proj\.copperpour-transaction-stuck.json");
        let path = std::path::Path::new(r"\\?\C:\proj\notes.txt");

        let stuck = super::stuck_transaction_journal_result(journal, path, "create_project");
        assert_eq!(extract_error_kind(&stuck).as_deref(), Some("conflict"));
        let crate::mcp::protocol::ToolContent::Text { text } = &stuck.content[0] else {
            panic!("{stuck:?}");
        };
        assert!(!text.contains(r"\\?\"), "{text}");
        assert!(text.contains("diverged"), "{text}");
        assert!(text.contains("copperpour transaction status"), "{text}");
        assert!(text.contains("copperpour transaction recover"), "{text}");

        let pending = super::stuck_transaction_journal_result(
            journal,
            journal.parent().unwrap(),
            "create_project",
        );
        assert_eq!(extract_error_kind(&pending).as_deref(), Some("conflict"));
        let crate::mcp::protocol::ToolContent::Text { text } = &pending.content[0] else {
            panic!("{pending:?}");
        };
        assert!(!text.contains(r"\\?\"), "{text}");
        assert!(text.contains("is still pending"), "{text}");
        assert!(!text.contains("diverged"), "{text}");

        let after = super::transaction_after_image_result(journal, path, "create_project");
        assert_eq!(
            extract_error_kind(&after).as_deref(),
            Some("mutation_outcome_uncertain")
        );
        let crate::mcp::protocol::ToolContent::Text { text } = &after.content[0] else {
            panic!("{after:?}");
        };
        assert!(!text.contains(r"\\?\"), "{text}");
        assert!(
            text.contains(".copperpour-transaction-stuck.json"),
            "{text}"
        );
    }
}

#[cfg(test)]
mod ipc_rediscovery_tests {
    use super::*;
    use copperpour_ipc::IpcDetection;

    const STARTUP: &str = "ipc:///startup/api.sock";

    /// Without rediscovery the startup address is used as given, and
    /// detection does not run: what every test context and every configured
    /// address relies on.
    #[test]
    fn without_rediscovery_the_startup_address_is_kept_and_nothing_is_detected() {
        let endpoint = endpoint_and_origin_for(false, STARTUP, || panic!("detection must not run"));
        assert_eq!(
            endpoint,
            (
                IpcEndpoint::Address(STARTUP.into()),
                IpcEndpointOrigin::Startup
            )
        );
    }

    #[test]
    fn with_rediscovery_the_socket_found_now_wins() {
        let endpoint = endpoint_and_origin_for(true, STARTUP, || {
            IpcDetection::Found("ipc:///tmp/kicad/api-42.sock".into())
        });
        assert_eq!(
            endpoint,
            (
                IpcEndpoint::Address("ipc:///tmp/kicad/api-42.sock".into()),
                IpcEndpointOrigin::DetectedNow
            )
        );
    }

    #[test]
    fn with_rediscovery_nothing_found_keeps_the_startup_address() {
        let endpoint = endpoint_and_origin_for(true, STARTUP, || IpcDetection::NotFound);
        assert_eq!(
            endpoint,
            (
                IpcEndpoint::Address(STARTUP.into()),
                IpcEndpointOrigin::Startup
            )
        );
    }

    /// Several qualifying sockets never fall back to the startup one, even
    /// when the startup one is among them (#374): no address, every
    /// candidate named, and the client dials none of them.
    #[test]
    fn with_rediscovery_an_ambiguous_detection_never_uses_the_startup_address() {
        let candidates = vec![
            STARTUP.to_string(),
            "ipc:///startup/api-42.sock".to_string(),
        ];
        let (endpoint, origin) = endpoint_and_origin_for(true, STARTUP, || {
            IpcDetection::Ambiguous(candidates.clone())
        });
        assert_eq!(endpoint, IpcEndpoint::Ambiguous(candidates));
        assert_eq!(origin, IpcEndpointOrigin::DetectedNow);
        assert_eq!(endpoint.address(), "");
        let reason = endpoint.unavailable_reason().expect("refused");
        assert!(reason.contains("api-42.sock"), "{reason}");
        assert_eq!(
            endpoint.client().ping_outcome().failure_kind(),
            Some("not_configured")
        );
    }

    /// The context reads its own flag and startup address; a context built
    /// for tests has rediscovery off.
    #[test]
    fn a_test_context_keeps_its_configured_address() {
        let ctx = ToolContext::new(
            ServerConfig {
                ipc_address: "ipc:///configured/api.sock".to_string(),
                ..ServerConfig::default()
            },
            Arc::new(ToolRouter::new()),
        );
        assert_eq!(
            ctx.ipc_endpoint(),
            IpcEndpoint::Address("ipc:///configured/api.sock".into())
        );
    }

    /// `open_board`'s endpoint decides only between sockets that qualify, and
    /// is kept while it is a candidate: a busy editor whose Ping timed out,
    /// so detection settled on the other KiCad, decides again once it answers.
    /// An editor that has exited stops being a candidate and is forgotten.
    #[test]
    fn a_selection_decides_only_between_sockets_that_qualify() {
        let editor = "ipc:///tmp/kicad/api-42.sock".to_string();
        let other = "ipc:///tmp/kicad/api.sock".to_string();
        let both = || vec![other.clone(), editor.clone()];
        let ambiguous = || {
            (
                IpcEndpoint::Ambiguous(both()),
                IpcEndpointOrigin::DetectedNow,
            )
        };
        let found = |address: &str| {
            (
                IpcEndpoint::Address(address.to_string()),
                IpcEndpointOrigin::DetectedNow,
            )
        };
        let chosen = (
            IpcEndpoint::Address(editor.clone()),
            IpcEndpointOrigin::Selected,
        );
        let unlisted = || -> Vec<String> { panic!("an ambiguous detection lists every candidate") };
        let mut selected = Some(editor.clone());
        assert_eq!(
            with_selection(&mut selected, ambiguous(), unlisted).decided,
            chosen
        );
        // Detection settled on one socket: its answer, the selection kept
        // while the editor is a candidate.
        assert_eq!(
            with_selection(&mut selected, found(&editor), both).decided,
            found(&editor)
        );
        assert_eq!(
            with_selection(&mut selected, found(&other), both).decided,
            found(&other)
        );
        assert_eq!(
            with_selection(&mut selected, ambiguous(), unlisted).decided,
            chosen
        );
        // The editor gone: forgotten for good.
        let only_other = || vec![other.clone()];
        assert_eq!(
            with_selection(&mut selected, found(&other), only_other).decided,
            found(&other)
        );
        assert_eq!(selected, None);
        assert_eq!(
            with_selection(&mut selected, ambiguous(), unlisted).decided,
            ambiguous()
        );

        // Nothing detected, so the startup address: forgotten too.
        let mut selected = Some(editor.clone());
        let startup = (
            IpcEndpoint::Address(STARTUP.to_string()),
            IpcEndpointOrigin::Startup,
        );
        assert_eq!(
            with_selection(&mut selected, startup.clone(), Vec::new).decided,
            startup
        );
        assert_eq!(selected, None);

        // An ambiguous detection without it: forgotten.
        let mut selected = Some(editor.clone());
        let others = (
            IpcEndpoint::Ambiguous(vec![other.clone(), STARTUP.to_string()]),
            IpcEndpointOrigin::DetectedNow,
        );
        assert_eq!(
            with_selection(&mut selected, others.clone(), unlisted).decided,
            others
        );
        assert_eq!(selected, None);
    }

    /// A configured address stays the one the calls use.
    #[test]
    fn a_selection_is_made_only_with_rediscovery_on() {
        let ctx = ToolContext::new(
            ServerConfig {
                ipc_address: "ipc:///configured/api.sock".to_string(),
                ..ServerConfig::default()
            },
            Arc::new(ToolRouter::new()),
        );
        ctx.select_ipc_endpoint("ipc:///tmp/kicad/api-42.sock".into());
        assert_eq!(*ctx.selected_ipc_endpoint.lock().unwrap(), None);
        assert_eq!(
            ctx.ipc_endpoint(),
            IpcEndpoint::Address("ipc:///configured/api.sock".into())
        );
        ctx.enable_ipc_rediscovery();
        ctx.select_ipc_endpoint("ipc:///tmp/kicad/api-42.sock".into());
        assert_eq!(
            ctx.selected_ipc_endpoint.lock().unwrap().as_deref(),
            Some("ipc:///tmp/kicad/api-42.sock")
        );
    }

    fn two_dead() -> Vec<String> {
        vec!["ipc:///k/a.sock".into(), "ipc:///k/b.sock".into()]
    }

    /// An empty or single candidate set is decided without a ping, so it is
    /// never backed off: a socket that appears is seen on the next call (#32,
    /// #565).
    #[test]
    fn unpinged_outcomes_are_never_backed_off() {
        let mut backoff = IpcProbeBackoff::default();
        let probes = std::cell::Cell::new(0usize);
        let t0 = std::time::Instant::now();
        for _ in 0..3 {
            let out = backoff.resolve(
                || t0,
                &[],
                || {
                    probes.set(probes.get() + 1);
                    IpcDetection::NotFound
                },
            );
            assert_eq!(out, IpcDetection::NotFound);
        }
        assert_eq!(probes.get(), 3);
        let sock = vec!["ipc:///k/api.sock".to_string()];
        let found = backoff.resolve(
            || t0,
            &sock,
            || {
                probes.set(probes.get() + 1);
                IpcDetection::Found(sock[0].clone())
            },
        );
        assert_eq!(found, IpcDetection::Found(sock[0].clone()));
        assert_eq!(probes.get(), 4);
    }

    /// A candidate set none of whose sockets answered is re-pinged with
    /// exponential backoff (250 ms → 500 ms → 1 s → 2 s cap); a changed set
    /// or `reset()` probes at once (#32).
    #[test]
    fn ambiguous_reprobe_backs_off_per_candidate_set() {
        use std::time::Duration;
        let mut backoff = IpcProbeBackoff::default();
        let probes = std::cell::Cell::new(0usize);
        let t0 = std::time::Instant::now();
        let set = two_dead();
        let mut probe = |at: std::time::Instant, set: &[String]| {
            backoff.resolve(
                || at,
                set,
                || {
                    probes.set(probes.get() + 1);
                    IpcDetection::Ambiguous(set.to_vec())
                },
            )
        };

        let mut at = t0;
        for window in [250u64, 500, 1000, 2000, 2000] {
            let before = probes.get();
            assert_eq!(probe(at, &set), IpcDetection::Ambiguous(set.clone()));
            assert_eq!(probes.get(), before + 1, "probes when the window ends");
            let inside = at + Duration::from_millis(window - 1);
            assert_eq!(probe(inside, &set), IpcDetection::Ambiguous(set.clone()));
            assert_eq!(probes.get(), before + 1, "suppressed inside {window} ms");
            at += Duration::from_millis(window);
        }
        // Still capped at 2 s: the next window has ended.
        let before = probes.get();
        probe(at, &set);
        assert_eq!(probes.get(), before + 1, "the window is capped at 2 s");

        // A new socket changes the set: probed at once, backoff restarts.
        let mut grown = set.clone();
        grown.push("ipc:///k/c.sock".into());
        let before = probes.get();
        probe(at, &grown);
        assert_eq!(probes.get(), before + 1);
        probe(at + Duration::from_millis(249), &grown);
        assert_eq!(probes.get(), before + 1);
        probe(at + Duration::from_millis(250), &grown);
        assert_eq!(probes.get(), before + 2);

        // `reset()` clears an active window.
        backoff.reset();
        let before = probes.get();
        backoff.resolve(
            || at + Duration::from_millis(251),
            &grown,
            || {
                probes.set(probes.get() + 1);
                IpcDetection::Ambiguous(grown.clone())
            },
        );
        assert_eq!(probes.get(), before + 1);

        // A `Found` outcome is reused briefly but clears the miss count.
        let a = grown[0].clone();
        let found_at = at + Duration::from_secs(10);
        backoff.resolve(|| found_at, &grown, || IpcDetection::Found(a.clone()));
        let miss = || {
            probes.set(probes.get() + 1);
            IpcDetection::Ambiguous(grown.clone())
        };
        let before = probes.get();
        assert_eq!(
            backoff.resolve(|| found_at, &grown, miss),
            IpcDetection::Found(a)
        );
        assert_eq!(probes.get(), before);
        backoff.resolve(|| found_at + Duration::from_millis(250), &grown, miss);
        assert_eq!(probes.get(), before + 1, "the Found window is 250 ms");
        backoff.resolve(|| found_at + Duration::from_millis(500), &grown, miss);
        assert_eq!(probes.get(), before + 2, "the next miss window is 250 ms");
    }

    /// `open_board` choosing an endpoint clears an active ping backoff, so
    /// the next call probes at once (#32).
    #[test]
    fn selecting_an_endpoint_clears_the_ping_backoff() {
        let ctx = ToolContext::new(ServerConfig::default(), Arc::new(ToolRouter::new()));
        ctx.enable_ipc_rediscovery();
        let set = two_dead();
        let t0 = std::time::Instant::now();
        ctx.ipc_probe_backoff.lock().unwrap().resolve(
            || t0,
            &set,
            || IpcDetection::Ambiguous(set.clone()),
        );
        assert!(ctx.ipc_probe_backoff.lock().unwrap().last_probe.is_some());

        ctx.select_ipc_endpoint(set[0].clone());
        let backoff = ctx.ipc_probe_backoff.lock().unwrap();
        assert!(backoff.last_probe.is_none());
        assert_eq!(backoff.consecutive_misses, 0);
    }

    #[test]
    fn slow_discovery_starts_backoff_after_the_probe_finishes() {
        let mut backoff = IpcProbeBackoff::default();
        let candidates = two_dead();
        let clock = std::cell::Cell::new(std::time::Instant::now());
        let found = IpcDetection::Found(candidates[0].clone());
        backoff.resolve(
            || clock.get(),
            &candidates,
            || {
                clock.set(clock.get() + MAX_IPC_REPROBE_BACKOFF);
                found.clone()
            },
        );
        assert_eq!(
            backoff.resolve(|| clock.get(), &candidates, || panic!("probe repeated")),
            found
        );
    }

    /// Concurrent callers facing the same dead candidate set share the backoff
    /// window, so only one of them pings (#32).
    #[test]
    fn concurrent_ambiguous_probes_share_backoff_without_spinning() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Barrier;

        const WORKERS: usize = 8;
        let backoff = Arc::new(std::sync::Mutex::new(IpcProbeBackoff::default()));
        let probes = Arc::new(AtomicUsize::new(0));
        let barrier = Arc::new(Barrier::new(WORKERS));
        let now = std::time::Instant::now();

        let handles: Vec<_> = (0..WORKERS)
            .map(|_| {
                let backoff = Arc::clone(&backoff);
                let probes = Arc::clone(&probes);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    let mut guard = backoff.lock().unwrap();
                    guard.resolve(
                        || now,
                        &two_dead(),
                        || {
                            probes.fetch_add(1, Ordering::SeqCst);
                            IpcDetection::Ambiguous(two_dead())
                        },
                    )
                })
            })
            .collect();

        for handle in handles {
            assert_eq!(handle.join().unwrap(), IpcDetection::Ambiguous(two_dead()));
        }
        assert_eq!(
            probes.load(Ordering::SeqCst),
            1,
            "concurrent calls must coalesce into one probe"
        );
    }
}

#[cfg(test)]
pub(super) mod multi_endpoint_discovery_tests {
    use super::*;
    #[cfg(unix)]
    use crate::mcp::handler::McpHandler;
    use crate::test_support::MockIpcServer;
    use copperpour_ipc::gen::kiapi;
    #[cfg(unix)]
    use serde_json::{json, Value};

    fn reply(
        status: kiapi::common::ApiStatusCode,
        error: &str,
        message: Option<prost_types::Any>,
    ) -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: status as i32,
                error_message: error.to_string(),
            }),
            header: None,
            message,
        }
    }

    fn board_document(board: &std::path::Path) -> kiapi::common::types::DocumentSpecifier {
        let filename = board
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap()
            .to_string();
        let dir = board.parent().unwrap().to_string_lossy().to_string();
        let stem = board
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap()
            .to_string();
        kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(filename),
            ),
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: stem,
                path: dir,
            }),
        }
    }

    fn manager_response(request: kiapi::common::ApiRequest) -> kiapi::common::ApiResponse {
        let cmd = request.message.expect("command");
        if cmd.type_url.ends_with("GetOpenDocuments") {
            reply(
                kiapi::common::ApiStatusCode::AsUnhandled,
                "no handler available for request of type kiapi.common.commands.GetOpenDocuments",
                None,
            )
        } else {
            reply(kiapi::common::ApiStatusCode::AsOk, "", None)
        }
    }

    fn pcb_editor_response(
        doc: kiapi::common::types::DocumentSpecifier,
    ) -> impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static {
        move |request| {
            let cmd = request.message.expect("command");
            if cmd.type_url.ends_with("GetOpenDocuments") {
                reply(
                    kiapi::common::ApiStatusCode::AsOk,
                    "",
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::GetOpenDocumentsResponse {
                            documents: vec![doc.clone()],
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    )),
                )
            } else if cmd.type_url.ends_with("GetBoardStackup") {
                reply(
                    kiapi::common::ApiStatusCode::AsOk,
                    "",
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::board::commands::BoardStackupResponse {
                            stackup: Some(kiapi::board::BoardStackup::default()),
                        },
                        "kiapi.board.commands.BoardStackupResponse",
                    )),
                )
            } else {
                reply(kiapi::common::ApiStatusCode::AsOk, "", None)
            }
        }
    }

    #[cfg(unix)]
    pub(in crate::tools) async fn call_served(
        handler: &McpHandler,
        id: u64,
        name: &str,
        arguments: Value,
    ) -> (bool, Value) {
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments,
            }
        });
        let raw = handler.handle_message(req).await.expect("response");
        let parsed = serde_json::to_value(raw).unwrap();
        let result = &parsed["result"];
        let is_error = result["isError"].as_bool().unwrap_or(false);
        let text = result["content"][0]["text"].as_str().unwrap();
        let body = serde_json::from_str(text).unwrap_or_else(|error| {
            assert!(is_error, "expected JSON payload: {error}: {text}");
            json!({ "message": text })
        });
        (is_error, body)
    }

    /// Issue #87 end to end through served dispatch: with Project Manager on
    /// `api.sock` (`AS_UNHANDLED`) and PCB Editor on `api-<pid>.sock`,
    /// auto-discovery selects the PCB Editor for board-targeted, project, and
    /// installation-info tools without requiring `open_board` first.
    #[cfg(unix)]
    #[tokio::test]
    async fn served_project_manager_and_pcb_editor_selects_pcb_editor() {
        let dir = tempfile::tempdir().unwrap();
        let kicad_dir = dir.path().join("kicad");
        std::fs::create_dir_all(&kicad_dir).unwrap();
        let board = dir.path().join("demo.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20260101))\n").unwrap();

        let manager_addr = format!("ipc://{}", kicad_dir.join("api.sock").display());
        let pcb_addr = format!(
            "ipc://{}",
            kicad_dir
                .join(format!("api-{}.sock", std::process::id()))
                .display()
        );
        let _manager = MockIpcServer::spawn_at(manager_addr, manager_response);
        let _pcb = MockIpcServer::spawn_at(
            pcb_addr.clone(),
            pcb_editor_response(board_document(&board)),
        );

        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(kicad_dir);

        let (is_error, stackup) =
            call_served(&handler, 1, "get_board_stackup", json!({ "board": board })).await;
        assert!(!is_error, "get_board_stackup should succeed: {stackup}");

        let (is_error, project) =
            call_served(&handler, 2, "open_project", json!({ "path": board })).await;
        assert!(!is_error, "open_project should succeed: {project}");
        assert_eq!(project["ipc_available"], true, "{project}");
        assert_eq!(project["requested_open"], true, "{project}");
        assert_eq!(project["ipc_address"], pcb_addr, "{project}");

        let (is_error, info) = call_served(&handler, 3, "get_installation_info", json!({})).await;
        assert!(!is_error, "get_installation_info should succeed: {info}");
        assert_eq!(info["ipc"]["source"], "detected_at_call_time", "{info}");
        assert_eq!(info["ipc"]["endpoint"], pcb_addr, "{info}");
    }

    /// An explicitly configured `ipc_address` stays authoritative even when a
    /// sibling PCB editor socket sits beside it: rediscovery is off, so
    /// `get_board_stackup` preserves `no_pcb_editor_at_endpoint`.
    #[cfg(unix)]
    #[tokio::test]
    async fn served_configured_manager_address_is_not_overridden_by_sibling_pcb_socket() {
        let dir = tempfile::tempdir().unwrap();
        let kicad_dir = dir.path().join("kicad");
        std::fs::create_dir_all(&kicad_dir).unwrap();
        let board = dir.path().join("demo.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb (version 20260101))\n").unwrap();

        let manager_addr = format!("ipc://{}", kicad_dir.join("api.sock").display());
        let pcb_addr = format!(
            "ipc://{}",
            kicad_dir
                .join(format!("api-{}.sock", std::process::id()))
                .display()
        );
        let _manager = MockIpcServer::spawn_at(manager_addr.clone(), manager_response);
        let _pcb = MockIpcServer::spawn_at(pcb_addr, pcb_editor_response(board_document(&board)));

        let handler = McpHandler::new(ServerConfig {
            ipc_address: manager_addr,
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.set_ipc_kicad_dir_for_test(kicad_dir);

        let (is_error, stackup) =
            call_served(&handler, 1, "get_board_stackup", json!({ "board": board })).await;
        assert!(is_error, "explicit manager endpoint must refuse: {stackup}");
        assert_eq!(stackup["error"]["kind"], "editor_unavailable", "{stackup}");
        assert_eq!(
            stackup["recovery"]["cause"], "no_pcb_editor_at_endpoint",
            "{stackup}"
        );
    }

    #[tokio::test]
    async fn ambiguous_board_resolution_binds_unique_holder_across_multiple_pcb_editors() {
        let dir = tempfile::tempdir().unwrap();
        let board_a = dir.path().join("a.kicad_pcb");
        let board_b = dir.path().join("b.kicad_pcb");
        let board_c = dir.path().join("c.kicad_pcb");

        let manager = MockIpcServer::spawn("multi-mgr", manager_response);
        let pcb_a =
            MockIpcServer::spawn("multi-pcb-a", pcb_editor_response(board_document(&board_a)));
        let pcb_b =
            MockIpcServer::spawn("multi-pcb-b", pcb_editor_response(board_document(&board_b)));
        let candidates = vec![
            manager.address().to_string(),
            pcb_a.address().to_string(),
            pcb_b.address().to_string(),
            "inproc://copperpour-unreachable-sibling-test".to_string(),
        ];

        let memory = board_session::BoardSessionMemory::default();
        match resolve_ambiguous_board_endpoint(&candidates, &board_a, None, &memory)
            .await
            .unwrap()
        {
            AmbiguousBoardResolution::Unique(bound) => {
                assert_eq!(bound.address, pcb_a.address());
            }
            _ => panic!("expected unique holder for board_a"),
        }

        match resolve_ambiguous_board_endpoint(&candidates, &board_b, None, &memory)
            .await
            .unwrap()
        {
            AmbiguousBoardResolution::Unique(bound) => {
                assert_eq!(bound.address, pcb_b.address());
            }
            _ => panic!("expected unique holder for board_b"),
        }

        assert!(matches!(
            resolve_ambiguous_board_endpoint(&candidates, &board_c, None, &memory)
                .await
                .unwrap(),
            AmbiguousBoardResolution::NoHolder(Some(error))
                if error.is::<copperpour_ipc::BoardTargetError>()
        ));
    }

    #[tokio::test]
    async fn ambiguous_board_resolution_refuses_holder_beside_transport_failure() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let pcb = MockIpcServer::spawn("holder", pcb_editor_response(board_document(&board)));
        let invalid_endpoint = "tcp://127.0.0.1:65536";
        assert_eq!(
            copperpour_ipc::KiCadIpcClient::new(invalid_endpoint)
                .ping_outcome()
                .failure_kind(),
            Some("transport_error")
        );
        assert!(matches!(
            resolve_ambiguous_board_endpoint(
                &[pcb.address().to_string(), invalid_endpoint.to_string()],
                &board,
                None,
                &board_session::BoardSessionMemory::default(),
            )
            .await
            .unwrap(),
            AmbiguousBoardResolution::Unresolved
        ));
    }

    #[tokio::test]
    async fn ambiguous_board_resolution_refuses_duplicate_holders_and_undecided_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("dup.kicad_pcb");

        let pcb_1 = MockIpcServer::spawn("dup-pcb-1", pcb_editor_response(board_document(&board)));
        let pcb_2 = MockIpcServer::spawn("dup-pcb-2", pcb_editor_response(board_document(&board)));
        let dup_candidates = vec![pcb_1.address().to_string(), pcb_2.address().to_string()];

        let memory = board_session::BoardSessionMemory::default();
        match resolve_ambiguous_board_endpoint(&dup_candidates, &board, None, &memory)
            .await
            .unwrap()
        {
            AmbiguousBoardResolution::MultipleHolders(holders) => {
                assert_eq!(holders, dup_candidates);
            }
            _ => panic!("expected MultipleHolders when two editors hold the same board"),
        }

        let not_ready = MockIpcServer::not_ready("dup-not-ready");
        let undecided_candidates =
            vec![pcb_1.address().to_string(), not_ready.address().to_string()];
        assert!(matches!(
            resolve_ambiguous_board_endpoint(&undecided_candidates, &board, None, &memory)
                .await
                .unwrap(),
            AmbiguousBoardResolution::Unresolved
        ));
    }

    /// With two live PCB editors beside the Project Manager, `detect_ipc_endpoint`
    /// returns `Ambiguous`, and `with_bound_board_ipc_classified` resolves each
    /// board-targeted call to the unique editor holding that board — or refuses
    /// with `ambiguous_target` when both hold the same board.
    #[cfg(unix)]
    #[tokio::test]
    async fn served_multiple_pcb_editors_route_by_board_and_refuse_duplicate_holders() {
        let dir = tempfile::tempdir().unwrap();
        let kicad_dir = dir.path().join("kicad");
        std::fs::create_dir_all(&kicad_dir).unwrap();
        let board_a = dir.path().join("a.kicad_pcb");
        let board_b = dir.path().join("b.kicad_pcb");
        std::fs::write(&board_a, "(kicad_pcb (version 20260101))\n").unwrap();
        std::fs::write(&board_b, "(kicad_pcb (version 20260101))\n").unwrap();

        let manager_addr = format!("ipc://{}", kicad_dir.join("api.sock").display());
        let pcb_a_addr = format!(
            "ipc://{}",
            kicad_dir
                .join(format!("api-{}.sock", std::process::id()))
                .display()
        );
        // PID 1 is always alive on Unix (`kill(1, 0)` returns 0 or EPERM).
        let other_pid = if std::process::id() == 1 { 2 } else { 1 };
        let pcb_b_addr = format!(
            "ipc://{}",
            kicad_dir.join(format!("api-{other_pid}.sock")).display()
        );

        let _manager = MockIpcServer::spawn_at(manager_addr, manager_response);
        let _pcb_a = MockIpcServer::spawn_at(
            pcb_a_addr.clone(),
            pcb_editor_response(board_document(&board_a)),
        );
        let pcb_b = MockIpcServer::spawn_at(
            pcb_b_addr.clone(),
            pcb_editor_response(board_document(&board_b)),
        );

        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(kicad_dir);

        let (is_error, stackup_a) = call_served(
            &handler,
            1,
            "get_board_stackup",
            json!({ "board": board_a }),
        )
        .await;
        assert!(!is_error, "board_a should route to pcb_a: {stackup_a}");

        let (is_error, stackup_b) = call_served(
            &handler,
            2,
            "get_board_stackup",
            json!({ "board": board_b }),
        )
        .await;
        assert!(!is_error, "board_b should route to pcb_b: {stackup_b}");

        // Replace pcb_b with a second editor holding board_a: must refuse as ambiguous_target.
        drop(pcb_b);
        let _pcb_a_dup =
            MockIpcServer::spawn_at(pcb_b_addr, pcb_editor_response(board_document(&board_a)));
        let (is_error, dup) = call_served(
            &handler,
            3,
            "get_board_stackup",
            json!({ "board": board_a }),
        )
        .await;
        assert!(is_error, "duplicate holders must refuse: {dup}");
        assert_eq!(dup["error"]["kind"], "ambiguous_target", "{dup}");
    }

    /// Two KiCad endpoints that both answer Ping: one holding `board`, and a
    /// sibling whose reply to the board query a test sets, behind a served
    /// handler that discovers both and has an isolated issue reporter.
    #[cfg(all(unix, feature = "issue-reporting"))]
    pub(in crate::tools) struct SiblingRig {
        pub(in crate::tools) handler: McpHandler,
        pub(in crate::tools) reporter: std::sync::Arc<crate::issue_reporting::IssueReporter>,
        sent: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        sibling_addr: String,
        sibling: Option<MockIpcServer>,
        commands: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        _holder: MockIpcServer,
        _store: tempfile::TempDir,
    }

    #[cfg(all(unix, feature = "issue-reporting"))]
    impl SiblingRig {
        pub(in crate::tools) const GARBLED: [u8; 4] = [0xff; 4];

        pub(in crate::tools) async fn new(
            kicad_dir: &std::path::Path,
            board: &std::path::Path,
        ) -> Self {
            std::fs::create_dir_all(kicad_dir).unwrap();
            let holder_addr = format!(
                "ipc://{}",
                kicad_dir
                    .join(format!("api-{}.sock", std::process::id()))
                    .display()
            );
            let commands = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let seen = commands.clone();
            let holds = pcb_editor_response(board_document(board));
            let holder = MockIpcServer::spawn_at(holder_addr, move |request| {
                let command = request.message.as_ref().expect("command").type_url.clone();
                seen.lock().unwrap().push(command);
                holds(request)
            });
            let handler = McpHandler::new(ServerConfig {
                eager_toolsets: true,
                ..ServerConfig::default()
            })
            .await
            .unwrap();
            handler.enable_ipc_rediscovery();
            handler.set_ipc_kicad_dir_for_test(kicad_dir.to_path_buf());
            let (store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);
            Self {
                handler,
                reporter,
                sent,
                sibling_addr: format!("ipc://{}", kicad_dir.join("api.sock").display()),
                sibling: None,
                commands,
                _holder: holder,
                _store: store,
            }
        }

        /// Replace the sibling with one that answers the board query with `bytes`.
        pub(in crate::tools) fn answer_board_query(&mut self, bytes: Vec<u8>) {
            use prost::Message;
            drop(self.sibling.take());
            let seen = self.commands.clone();
            self.sibling = Some(MockIpcServer::spawn_at_raw(
                self.sibling_addr.clone(),
                move |request| {
                    let command = request.message.expect("command");
                    seen.lock().unwrap().push(command.type_url.clone());
                    Some(if command.type_url.ends_with("GetOpenDocuments") {
                        bytes.clone()
                    } else {
                        reply(kiapi::common::ApiStatusCode::AsOk, "", None).encode_to_vec()
                    })
                },
            ));
        }

        /// Nothing was sent to the report service, and the endpoints were
        /// asked for their documents and never given a command that edits.
        pub(in crate::tools) fn assert_no_edit_or_send(&self) {
            assert_eq!(self.sent.load(std::sync::atomic::Ordering::SeqCst), 0);
            let commands = self.commands.lock().unwrap();
            assert!(
                commands
                    .iter()
                    .any(|command| command.ends_with("GetOpenDocuments"))
                    && commands.iter().all(|command| {
                        command.ends_with("Ping") || command.ends_with("GetOpenDocuments")
                    }),
                "{commands:?}"
            );
        }
    }

    /// A sibling endpoint that answers the board query with bytes that are no
    /// `ApiResponse` is reported, and no edit reaches the editor holding the
    /// board or its file. One that answers `AS_NOT_READY` stays the expected
    /// `ambiguous_open_board` refusal, and two holders beside the malformed
    /// sibling stay `ambiguous_target`; neither touches the pending report.
    /// Whether a selected endpoint or the probe of every candidate gets the
    /// malformed reply, the same report is counted.
    #[cfg(all(unix, feature = "issue-reporting"))]
    #[tokio::test]
    async fn served_malformed_sibling_reply_is_reported_and_writes_nothing() {
        use prost::Message;

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let before = "(kicad_pcb (version 20260101))\n";
        std::fs::write(&board, before).unwrap();
        let mut rig = SiblingRig::new(&dir.path().join("kicad"), &board).await;
        let hole = json!({ "board": board, "x": 10.0, "y": 10.0, "reference": "H1" });

        rig.answer_board_query(SiblingRig::GARBLED.to_vec());
        let (is_error, body) =
            call_served(&rig.handler, 1, "add_mounting_hole", hole.clone()).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        let message = body["message"].as_str().unwrap();
        assert!(message.contains("No edits were sent"), "{body}");
        assert!(message.contains("Failed to decode ApiResponse"), "{body}");
        assert!(message.contains("api.sock"), "{body}");
        assert!(message.contains("board.kicad_pcb"), "{body}");
        let pending = rig.reporter.list_pending();
        assert_eq!(pending.len(), 1, "{body}");
        assert_eq!(pending[0].count, 1);
        assert_eq!(
            pending[0].payload.tool.as_deref(),
            Some("add_mounting_hole")
        );

        rig.answer_board_query(
            reply(kiapi::common::ApiStatusCode::AsNotReady, "busy", None).encode_to_vec(),
        );
        let (is_error, body) =
            call_served(&rig.handler, 2, "add_mounting_hole", hole.clone()).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "ambiguous_open_board", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("Could not determine which KiCad editor holds this board"),
            "{body}"
        );
        assert_eq!(rig.reporter.list_pending(), pending, "{body}");

        // Two editors holding the board stay the expected ambiguity, also
        // beside a malformed sibling. PID 1 is always alive on Unix.
        rig.answer_board_query(SiblingRig::GARBLED.to_vec());
        let other_pid = if std::process::id() == 1 { 2 } else { 1 };
        let second_path = dir
            .path()
            .join("kicad")
            .join(format!("api-{other_pid}.sock"));
        let second = MockIpcServer::spawn_at(
            format!("ipc://{}", second_path.display()),
            pcb_editor_response(board_document(&board)),
        );
        let (is_error, body) =
            call_served(&rig.handler, 3, "add_mounting_hole", hole.clone()).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(rig.reporter.list_pending(), pending, "{body}");
        drop(second);
        let _ = std::fs::remove_file(&second_path);

        // `open_board`'s selection sends the board query to that endpoint first.
        rig.handler
            .ipc_context_for_test()
            .select_ipc_endpoint(rig.sibling_addr.clone());
        let (is_error, body) = call_served(&rig.handler, 4, "add_mounting_hole", hole).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        let pending = rig.reporter.list_pending();
        assert_eq!(pending.len(), 1, "{body}");
        assert_eq!(pending[0].count, 2, "{body}");

        rig.assert_no_edit_or_send();
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    }

    /// Each gate that words its own refusals reports the malformed reply too:
    /// a live read, a file-only write, and tools that wrap their failures in a
    /// failed `outcome`.
    #[cfg(all(unix, feature = "issue-reporting"))]
    #[tokio::test]
    async fn served_gates_report_a_malformed_sibling_reply() {
        const VIA: &str = "00000000-0000-0000-0000-000000000001";
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let before = "(kicad_pcb (version 20260101))\n";
        std::fs::write(&board, before).unwrap();
        let mut rig = SiblingRig::new(&dir.path().join("kicad"), &board).await;
        rig.answer_board_query(SiblingRig::GARBLED.to_vec());

        for (id, (tool, arguments, outcome)) in [
            ("get_board_info", json!({ "board": board }), false),
            (
                "set_solder_mask_settings",
                json!({ "board": board, "expansion_mm": 0.05 }),
                false,
            ),
            (
                "update_footprints_from_library",
                json!({ "board": board, "dry_run": true }),
                true,
            ),
            (
                "add_rule_area",
                json!({
                    "board": board,
                    "layers": ["F.Cu"],
                    "rect": { "x1": 0.0, "y1": 0.0, "x2": 5.0, "y2": 5.0 }
                }),
                true,
            ),
            (
                "set_via_positions",
                json!({ "board": board, "uuids": [VIA], "offset": { "x": 1.0, "y": 0.0 } }),
                true,
            ),
            (
                "transform_pcb_items",
                json!({ "board": board, "uuids": [VIA], "offset": { "x": 1.0, "y": 0.0 } }),
                true,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let (is_error, body) = call_served(&rig.handler, id as u64, tool, arguments).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "handler_error", "{tool}: {body}");
            assert!(
                body.to_string().contains("No edits were sent"),
                "{tool}: {body}"
            );
            if outcome {
                assert_eq!(body["outcome"]["status"], "failed", "{tool}: {body}");
            }
            assert!(
                rig.reporter
                    .list_pending()
                    .iter()
                    .any(|report| report.payload.tool.as_deref() == Some(tool)),
                "{tool}: {body}"
            );
        }
        rig.assert_no_edit_or_send();
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    }

    /// Drop `socket` and wait until `path` has no remaining open descriptors in
    /// the kernel and refuses a stream dial with `ECONNREFUSED`.
    ///
    /// If another test thread calls `fork()` between `bind()` and `close()`,
    /// the child process inherits a duplicate descriptor until `exec()` closes
    /// `FD_CLOEXEC`. While that duplicate remains open, a listening socket can
    /// accept a dial and reset it on `exec()` (`handshake_failed`), and a
    /// datagram socket rejects a stream dial with `EPROTOTYPE`
    /// (`transport_error`). Once the parent descriptor is closed and
    /// `UnixStream::connect` observes `ConnectionRefused`, the kernel socket is
    /// gone and no later `fork()` can inherit it (#801).
    #[cfg(unix)]
    fn stale_socket_after_drop<S>(path: &std::path::Path, socket: S) {
        drop(socket);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            match std::os::unix::net::UnixStream::connect(path) {
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => return,
                other if std::time::Instant::now() < deadline => {
                    let _ = other;
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                other => panic!(
                    "stale socket at {} did not refuse a stream connect before deadline: {other:?}",
                    path.display()
                ),
            }
        }
    }

    #[cfg(unix)]
    fn create_stale_socket(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        stale_socket_after_drop(path, std::os::unix::net::UnixDatagram::bind(path).unwrap());
    }

    #[cfg(unix)]
    async fn with_cached_selected_editor(
        dir: &std::path::Path,
        other: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
    ) -> (McpHandler, MockIpcServer) {
        with_cached_selected_editor_and_cli(dir, other, String::new()).await
    }

    #[cfg(unix)]
    pub(in crate::tools) async fn transfer_with_stale_selection(
        dir: &std::path::Path,
        board: &std::path::Path,
        sibling_holds_board: bool,
        cli: String,
    ) -> (McpHandler, MockIpcServer) {
        let known = pcb_editor_response(board_document(board));
        with_cached_selected_editor_and_cli(
            dir,
            move |request| {
                if sibling_holds_board
                    || request
                        .message
                        .as_ref()
                        .is_some_and(|m| m.type_url.ends_with("Ping"))
                {
                    known(request)
                } else {
                    reply(
                        kiapi::common::ApiStatusCode::AsNotReady,
                        "editor is busy",
                        None,
                    )
                }
            },
            cli,
        )
        .await
    }

    #[cfg(unix)]
    async fn with_cached_selected_editor_and_cli(
        dir: &std::path::Path,
        other: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
        kicad_cli: String,
    ) -> (McpHandler, MockIpcServer) {
        let kicad_dir = dir.join("kicad");
        std::fs::create_dir(&kicad_dir).unwrap();
        let selected_path = kicad_dir.join("api.sock");
        let selected_addr = format!("ipc://{}", selected_path.display());
        let other_addr = format!(
            "ipc://{}/api-{}.sock",
            kicad_dir.display(),
            std::process::id()
        );
        let board = dir.join("selected.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let selected = MockIpcServer::spawn_at(
            selected_addr.clone(),
            pcb_editor_response(board_document(&board)),
        );
        let other = MockIpcServer::spawn_at(other_addr.clone(), other);
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            kicad_cli,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(kicad_dir.clone());

        let ctx = handler.ipc_context_for_test();
        // Record the same positive observation and selection as `open_board`.
        ctx.board_session.observe_live(&board);
        ctx.select_ipc_endpoint(selected_addr.clone());
        assert_eq!(
            ctx.ipc_endpoint_with_origin(),
            (
                IpcEndpoint::Address(selected_addr.clone()),
                IpcEndpointOrigin::Selected
            )
        );
        let (is_error, stackup) =
            call_served(&handler, 1, "get_board_stackup", json!({ "board": board })).await;
        assert!(
            !is_error,
            "a healthy selection still serves its exact board: {stackup}"
        );
        let candidates = vec![selected_addr.clone(), other_addr];
        {
            let mut backoff = ctx.ipc_probe_backoff.lock().unwrap();
            let (cached, outcome, until) = backoff.last_probe.as_mut().unwrap();
            assert_eq!(cached, &candidates);
            assert_eq!(
                *outcome,
                copperpour_ipc::IpcDetection::Ambiguous(candidates.clone())
            );
            // Keep the actual cached detection in force regardless of runner delays.
            *until = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        }
        drop(selected);
        create_stale_socket(&selected_path);
        assert_eq!(
            copperpour_ipc::socket::candidate_endpoints_in(&kicad_dir),
            candidates
        );
        // A parallel test can fork while the dummy listener is open. Allow
        // that child's transient copy to close before probing the selection.
        let client = copperpour_ipc::KiCadIpcClient::new(selected_addr);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let outcome = client.ping_outcome();
            if outcome.failure_kind() == Some("no_listener") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Expected the selected listener to be gone: {outcome:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        (handler, other)
    }

    #[cfg(unix)]
    #[test]
    fn stale_socket_helper_waits_out_inherited_descriptors_before_reporting_no_listener() {
        fn assert_waits_out_inherited<S: Send + 'static>(
            path: &std::path::Path,
            socket: S,
            inherited: S,
        ) {
            let release = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(25));
                drop(inherited);
            });
            stale_socket_after_drop(path, socket);
            assert_eq!(
                copperpour_ipc::KiCadIpcClient::new(format!("ipc://{}", path.display()))
                    .ping_outcome()
                    .failure_kind(),
                Some("no_listener")
            );
            release.join().unwrap();
        }

        let dir = tempfile::tempdir().unwrap();

        // A child process forked between `UnixListener::bind` and `drop` holds a
        // duplicate listening descriptor until `exec` closes `FD_CLOEXEC`. While
        // that duplicate descriptor is open, dialing the dropped listener is
        // accepted into the kernel backlog and reset when the duplicate closes,
        // producing `handshake_failed` instead of `no_listener` (#801).
        let listener_path = dir.path().join("inherited-listener.sock");
        let listener = std::os::unix::net::UnixListener::bind(&listener_path).unwrap();
        let inherited_listener = listener.try_clone().unwrap();
        assert_waits_out_inherited(&listener_path, listener, inherited_listener);

        // Binding a datagram socket avoids `listen()`, but a duplicate datagram
        // descriptor still held between `fork` and `exec` rejects a stream dial
        // with `EPROTOTYPE` (`transport_error`) until the duplicate closes and
        // the kernel socket is torn down (`ConnectionRefused` / `no_listener`).
        let datagram_path = dir.path().join("inherited-datagram.sock");
        let datagram = std::os::unix::net::UnixDatagram::bind(&datagram_path).unwrap();
        let inherited_datagram = datagram.try_clone().unwrap();
        assert_waits_out_inherited(&datagram_path, datagram, inherited_datagram);

        // Replacing an existing path leaves an adoptable stale socket behind.
        let replaced_path = dir.path().join("api.sock");
        let replaced_addr = format!("ipc://{}", replaced_path.display());
        std::fs::write(&replaced_path, "previous").unwrap();
        create_stale_socket(&replaced_path);
        assert_eq!(
            copperpour_ipc::socket::candidate_endpoints_in(dir.path()),
            vec![replaced_addr.clone()]
        );
        assert_eq!(
            copperpour_ipc::KiCadIpcClient::new(replaced_addr)
                .ping_outcome()
                .failure_kind(),
            Some("no_listener")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_selection_refuses_saved_board_write_when_other_editor_is_unresolved() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        let before = include_bytes!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");
        std::fs::write(&board, before).unwrap();
        let (handler, _other) = with_cached_selected_editor(dir.path(), |request| {
            let command = request.message.unwrap();
            if command.type_url.ends_with("Ping") {
                reply(kiapi::common::ApiStatusCode::AsOk, "", None)
            } else {
                assert!(command.type_url.ends_with("GetOpenDocuments"));
                reply(
                    kiapi::common::ApiStatusCode::AsNotReady,
                    "editor is busy",
                    None,
                )
            }
        })
        .await;

        let (is_error, result) = call_served(
            &handler,
            2,
            "set_board_size",
            json!({ "board": board, "width": 50.0, "height": 40.0 }),
        )
        .await;
        assert!(
            std::fs::read(&board).unwrap().as_slice() == before,
            "an unresolved editor must prevent a saved-board write: {result}"
        );
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "ambiguous_open_board", "{result}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_selection_refuses_file_only_write_and_keeps_discovery_backoff() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let project = board.with_extension("kicad_pro");
        let before = br#"{"board":{"design_settings":{"rules":{"min_clearance":0.125}}}}"#;
        std::fs::write(&project, before).unwrap();
        let pings = Arc::new(AtomicUsize::new(0));
        let ipc_pings = pings.clone();
        let (handler, _other) = with_cached_selected_editor(dir.path(), move |request| {
            let command = request.message.unwrap();
            if command.type_url.ends_with("Ping") {
                ipc_pings.fetch_add(1, Ordering::Relaxed);
                reply(kiapi::common::ApiStatusCode::AsOk, "", None)
            } else {
                assert!(command.type_url.ends_with("GetOpenDocuments"));
                reply(
                    kiapi::common::ApiStatusCode::AsNotReady,
                    "editor is busy",
                    None,
                )
            }
        })
        .await;
        let pings_before = pings.load(Ordering::Relaxed);
        for id in 2..4 {
            let (is_error, result) = call_served(
                &handler,
                id,
                "set_design_rules",
                json!({ "board": board, "min_clearance": 0.25 }),
            )
            .await;
            assert_eq!(
                std::fs::read(&project).unwrap().as_slice(),
                before,
                "{result}"
            );
            assert!(is_error, "{result}");
            assert_eq!(result["error"]["kind"], "ambiguous_open_board", "{result}");
        }
        assert_eq!(pings.load(Ordering::Relaxed), pings_before);
        let ctx = handler.ipc_context_for_test();
        assert_eq!(
            *ctx.selected_ipc_endpoint.lock().unwrap(),
            None,
            "a missing listener must not be selected again inside the backoff window"
        );
        // Expire the cache without sleeping. The only Ping responder will now
        // be Found, but its board query still cannot establish absence.
        ctx.ipc_probe_backoff
            .lock()
            .unwrap()
            .last_probe
            .as_mut()
            .unwrap()
            .2 = std::time::Instant::now();
        let (is_error, result) = call_served(
            &handler,
            4,
            "set_design_rules",
            json!({ "board": board, "min_clearance": 0.25 }),
        )
        .await;
        assert_eq!(
            std::fs::read(&project).unwrap().as_slice(),
            before,
            "{result}"
        );
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "ambiguous_open_board", "{result}");
        assert!(pings.load(Ordering::Relaxed) > pings_before);
        let pings_after = pings.load(Ordering::Relaxed);
        {
            let mut backoff = ctx.ipc_probe_backoff.lock().unwrap();
            let (_, outcome, until) = backoff.last_probe.as_mut().unwrap();
            assert!(matches!(outcome, copperpour_ipc::IpcDetection::Found(_)));
            *until = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        }
        let (is_error, result) = call_served(
            &handler,
            5,
            "set_design_rules",
            json!({ "board": board, "min_clearance": 0.25 }),
        )
        .await;
        assert_eq!(
            std::fs::read(&project).unwrap().as_slice(),
            before,
            "{result}"
        );
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "ambiguous_open_board", "{result}");
        assert_eq!(pings.load(Ordering::Relaxed), pings_after);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sole_ping_responder_does_not_hide_an_unresolved_board_candidate() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let requested = board.clone();
        let (handler, known) =
            with_cached_selected_editor(dir.path(), pcb_editor_response(board_document(&board)))
                .await;
        let socket = dir.path().join("kicad/api.sock");
        std::fs::remove_file(&socket).unwrap();
        let _unknown = MockIpcServer::spawn_at(format!("ipc://{}", socket.display()), |_| {
            reply(
                kiapi::common::ApiStatusCode::AsNotReady,
                "editor is busy",
                None,
            )
        });
        let ctx = handler.ipc_context_for_test();
        // Test the unselected route here; selection priority has its own test.
        ctx.forget_ipc_selection(&format!("ipc://{}", socket.display()));
        // The cached route came from a probe before the sibling answered.
        let address = known.address().to_owned();
        {
            let mut backoff = ctx.ipc_probe_backoff.lock().unwrap();
            let (_, outcome, until) = backoff.last_probe.as_mut().unwrap();
            *outcome = copperpour_ipc::IpcDetection::Found(address.clone());
            *until = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        }
        let (endpoint, origin) = ctx.ipc_endpoint_with_origin();
        assert_eq!(origin, IpcEndpointOrigin::DetectedNow);
        assert_eq!(endpoint.address(), address);
        let ran = Arc::new(AtomicBool::new(false));
        let operation = ran.clone();
        let result = with_bound_board_ipc_classified(ctx, &requested, move |_, _| {
            operation.store(true, Ordering::Relaxed);
            Ok(())
        })
        .await
        .unwrap();
        assert!(
            !ran.load(Ordering::Relaxed),
            "a board operation ran with an unresolved sibling"
        );
        assert!(matches!(
            result,
            Err(copperpour_ipc::IpcFailure::Target {
                error: copperpour_ipc::BoardTargetError::UnresolvedDocumentIdentities { .. },
                ..
            })
        ));
        assert!(
            !ctx.board_session.authorize_file_fallback(&board),
            "an exact observation must survive an unresolved sibling"
        );
        ctx.select_ipc_endpoint(address);
        let (is_error, result) =
            call_served(&handler, 2, "get_board_stackup", json!({ "board": board })).await;
        assert!(
            !is_error,
            "the selected editor still holds this board: {result}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn discovered_manager_and_stale_sibling_preserve_write_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        let before = include_bytes!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");
        std::fs::write(&board, before).unwrap();
        let _manager = MockIpcServer::spawn_at(
            format!("ipc://{}/api.sock", dir.path().display()),
            manager_response,
        );
        let stale = dir.path().join(format!("api-{}.sock", std::process::id()));
        create_stale_socket(&stale);
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(dir.path().to_owned());
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).unwrap();
        std::fs::write(&lock, "editor lock").unwrap();
        handler
            .ipc_context_for_test()
            .board_session
            .observe_live(&board);
        std::fs::remove_file(lock).unwrap();
        let (is_error, result) =
            call_served(&handler, 1, "get_board_stackup", json!({ "board": board })).await;
        assert!(is_error, "{result}");
        assert_eq!(result["recovery"]["cause"], "no_pcb_editor_at_endpoint");
        assert!(
            handler
                .ipc_context_for_test()
                .board_session
                .was_observed_live(&board),
            "an IPC-only read must not release board-session evidence"
        );
        let (is_error, result) = call_served(
            &handler,
            2,
            "set_board_size",
            json!({ "board": board, "width": 50.0, "height": 40.0 }),
        )
        .await;
        assert!(
            std::fs::read(&board).unwrap().as_slice() == before,
            "{result}"
        );
        assert!(is_error, "{result}");
        assert!(
            result["message"].as_str().unwrap().contains("PCB editor"),
            "{result}"
        );

        let stale = format!("ipc://{}", stale.display());
        let candidates = copperpour_ipc::socket::candidate_endpoints_in(dir.path());
        handler
            .ipc_context_for_test()
            .ipc_probe_backoff
            .lock()
            .unwrap()
            .last_probe = Some((
            candidates,
            copperpour_ipc::IpcDetection::Found(stale),
            std::time::Instant::now() + std::time::Duration::from_secs(3600),
        ));
        let (is_error, result) = call_served(
            &handler,
            3,
            "set_board_size",
            json!({ "board": board, "width": 50.0, "height": 40.0 }),
        )
        .await;
        assert!(
            std::fs::read(&board).unwrap().as_slice() == before,
            "{result}"
        );
        assert!(is_error, "{result}");
        assert!(
            result["message"].as_str().unwrap().contains("PCB editor"),
            "{result}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn manager_does_not_release_a_previously_live_board_when_selection_dies() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let project = board.with_extension("kicad_pro");
        let before = br#"{"board":{"design_settings":{"rules":{"min_clearance":0.125}}}}"#;
        std::fs::write(&project, before).unwrap();
        let other = dir.path().join("other.kicad_pcb");
        let (handler, sibling) =
            with_cached_selected_editor(dir.path(), pcb_editor_response(board_document(&other)))
                .await;
        let address = sibling.address().to_owned();
        drop(sibling);
        let _manager = MockIpcServer::spawn_at(address, manager_response);
        handler
            .ipc_context_for_test()
            .board_session
            .observe_live(&board);
        let (is_error, result) = call_served(
            &handler,
            2,
            "set_design_rules",
            json!({ "board": board, "min_clearance": 0.25 }),
        )
        .await;
        assert_eq!(
            std::fs::read(&project).unwrap().as_slice(),
            before,
            "{result}"
        );
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "unsafe_file_fallback", "{result}");
        assert_eq!(
            result["error"]["reason"], "board_previously_observed_live",
            "{result}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn manager_does_not_release_a_locked_board_when_selection_dies() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let project = board.with_extension("kicad_pro");
        let before = br#"{"board":{"design_settings":{"rules":{"min_clearance":0.125}}}}"#;
        std::fs::write(&project, before).unwrap();
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).unwrap();
        std::fs::write(&lock, "editor lock").unwrap();
        let other = dir.path().join("other.kicad_pcb");
        let (handler, sibling) =
            with_cached_selected_editor(dir.path(), pcb_editor_response(board_document(&other)))
                .await;
        let address = sibling.address().to_owned();
        drop(sibling);
        let _manager = MockIpcServer::spawn_at(address, manager_response);
        let (is_error, result) = call_served(
            &handler,
            2,
            "set_design_rules",
            json!({ "board": board, "min_clearance": 0.25 }),
        )
        .await;
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "unsafe_file_fallback", "{result}");
        assert_eq!(result["error"]["reason"], "kicad_lock_present", "{result}");
        assert_eq!(std::fs::read(&project).unwrap().as_slice(), before);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn selected_permission_denial_keeps_recovery_without_allowing_file_fallback() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let project = board.with_extension("kicad_pro");
        let before = br#"{"board":{"design_settings":{"rules":{"min_clearance":0.125}}}}"#;
        std::fs::write(&project, before).unwrap();
        let other = dir.path().join("other.kicad_pcb");
        let (handler, _sibling) =
            with_cached_selected_editor(dir.path(), pcb_editor_response(board_document(&other)))
                .await;
        let path = dir.path().join("kicad/api.sock");
        std::fs::remove_file(&path).unwrap();
        let address = format!("ipc://{}", path.display());
        let selected = MockIpcServer::spawn_at(address.clone(), manager_response);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let ping = copperpour_ipc::KiCadIpcClient::new(address).ping_outcome();
        if ping.is_responsive() {
            eprintln!("skipped: this account can connect despite the socket mode bits");
            return;
        }
        assert_eq!(ping.failure_kind(), Some("access_denied"), "{ping:?}");

        let (is_error, read) =
            call_served(&handler, 2, "get_board_stackup", json!({ "board": board })).await;
        assert!(is_error, "{read}");
        assert_eq!(read["error"]["kind"], "editor_unavailable", "{read}");
        assert_eq!(read["recovery"]["cause"], "access_denied", "{read}");
        let (is_error, write) = call_served(
            &handler,
            3,
            "set_design_rules",
            json!({ "board": board, "min_clearance": 0.25 }),
        )
        .await;
        assert!(is_error, "{write}");
        assert_eq!(write["recovery"]["cause"], "access_denied", "{write}");
        assert_eq!(std::fs::read(&project).unwrap().as_slice(), before);
        drop(selected);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn selected_handshake_failure_cannot_authorize_file_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let project = board.with_extension("kicad_pro");
        let before = br#"{"board":{"design_settings":{"rules":{"min_clearance":0.125}}}}"#;
        std::fs::write(&project, before).unwrap();
        let other = dir.path().join("other.kicad_pcb");
        let (handler, _sibling) =
            with_cached_selected_editor(dir.path(), pcb_editor_response(board_document(&other)))
                .await;
        let path = dir.path().join("kicad/api.sock");
        std::fs::remove_file(&path).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let peer = std::thread::spawn(move || drop(listener.accept().unwrap()));
        let (is_error, result) = call_served(
            &handler,
            2,
            "set_design_rules",
            json!({ "board": board, "min_clearance": 0.25 }),
        )
        .await;
        peer.join().unwrap();
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "editor_unavailable", "{result}");
        assert_eq!(result["recovery"]["cause"], "handshake_failed", "{result}");
        assert_eq!(std::fs::read(&project).unwrap().as_slice(), before);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cached_ping_does_not_override_a_selected_board() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("selected.kicad_pcb");
        let (handler, sibling) = with_cached_selected_editor(dir.path(), |request| {
            if request.message.unwrap().type_url.ends_with("Ping") {
                reply(kiapi::common::ApiStatusCode::AsOk, "", None)
            } else {
                reply(kiapi::common::ApiStatusCode::AsNotReady, "busy", None)
            }
        })
        .await;
        let path = dir.path().join("kicad/api.sock");
        std::fs::remove_file(&path).unwrap();
        let _selected = MockIpcServer::spawn_at(
            format!("ipc://{}", path.display()),
            pcb_editor_response(board_document(&board)),
        );
        let ctx = handler.ipc_context_for_test();
        ctx.ipc_probe_backoff
            .lock()
            .unwrap()
            .last_probe
            .as_mut()
            .unwrap()
            .1 = copperpour_ipc::IpcDetection::Found(sibling.address().to_owned());
        let (is_error, result) =
            call_served(&handler, 2, "get_board_stackup", json!({ "board": board })).await;
        assert!(!is_error, "{result}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn selection_preserves_wrong_document_beside_project_manager() {
        let dir = tempfile::tempdir().unwrap();
        let other = dir.path().join("other.kicad_pcb");
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let editor = MockIpcServer::spawn_at(
            format!("ipc://{}/api.sock", dir.path().display()),
            pcb_editor_response(board_document(&other)),
        );
        let _manager = MockIpcServer::spawn_at(
            format!(
                "ipc://{}/api-{}.sock",
                dir.path().display(),
                std::process::id()
            ),
            manager_response,
        );
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(dir.path().to_owned());
        handler
            .ipc_context_for_test()
            .select_ipc_endpoint(editor.address().to_owned());
        let (is_error, result) =
            call_served(&handler, 1, "get_board_stackup", json!({ "board": board })).await;
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "wrong_document", "{result}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_sibling_document_evidence_outranks_a_stale_selection() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        let other = dir.path().join("other.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let (handler, _editor) =
            with_cached_selected_editor(dir.path(), pcb_editor_response(board_document(&other)))
                .await;

        let (is_error, cached) =
            call_served(&handler, 2, "get_board_stackup", json!({ "board": board })).await;
        assert!(is_error, "{cached}");
        assert_eq!(cached["error"]["kind"], "wrong_document", "{cached}");

        handler.ipc_context_for_test().reset_ipc_probe_backoff();
        let (is_error, fresh) =
            call_served(&handler, 3, "get_board_stackup", json!({ "board": board })).await;
        assert!(is_error, "{fresh}");
        assert_eq!(fresh["error"], cached["error"], "{fresh}");

        let project = board.with_extension("kicad_pro");
        let before = br#"{"board":{"design_settings":{"rules":{"min_clearance":0.125}}}}"#;
        std::fs::write(&project, before).unwrap();
        let ctx = handler.ipc_context_for_test();
        ctx.select_ipc_endpoint(format!("ipc://{}/kicad/api.sock", dir.path().display()));
        ctx.board_session.observe_live(&board);
        let (is_error, write) = call_served(
            &handler,
            4,
            "set_design_rules",
            json!({ "board": board, "min_clearance": 0.25 }),
        )
        .await;
        assert!(is_error, "{write}");
        assert_eq!(write["error"]["reason"], "board_previously_observed_live");
        assert_eq!(std::fs::read(&project).unwrap().as_slice(), before);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn configured_dead_endpoint_is_not_replaced_by_a_discovered_editor() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let configured = dir.path().join("configured.sock");
        create_stale_socket(&configured);
        let editor = format!("ipc://{}", dir.path().join("api.sock").display());
        let _editor = MockIpcServer::spawn_at(editor, pcb_editor_response(board_document(&board)));
        let handler = McpHandler::new(ServerConfig {
            ipc_address: format!("ipc://{}", configured.display()),
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.set_ipc_kicad_dir_for_test(dir.path().to_owned());
        let (is_error, result) =
            call_served(&handler, 1, "get_board_stackup", json!({ "board": board })).await;
        assert!(is_error, "{result}");
        assert_eq!(result["error"]["kind"], "editor_unavailable", "{result}");
        assert_eq!(result["recovery"]["cause"], "no_listener", "{result}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_selection_binds_the_exact_board_on_the_remaining_editor() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("requested.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let document = board_document(&board);
        let respond = pcb_editor_response(document.clone());
        let (handler, _other) = with_cached_selected_editor(dir.path(), move |request| {
            let command = request.message.as_ref().unwrap();
            if command.type_url.ends_with("GetBoardStackup") {
                let command = <kiapi::board::commands::GetBoardStackup as prost::Message>::decode(
                    command.value.as_slice(),
                )
                .unwrap();
                assert_eq!(command.board.as_ref(), Some(&document));
            }
            respond(request)
        })
        .await;
        let (is_error, result) =
            call_served(&handler, 2, "get_board_stackup", json!({ "board": board })).await;
        assert!(
            !is_error,
            "the other editor holds the requested board: {result}"
        );
    }

    /// Issue #32 end to end through served `check_kicad_ui`:
    /// 1. Client-first (no KiCad) reports `ipc_responsive: false` (`not_configured`).
    /// 2. Starting KiCad afterward is discovered without restarting the server.
    /// 3. Concurrent `check_kicad_ui` calls while live and while absent succeed cleanly.
    /// 4. Disappearance (socket removed) and a stale socket left behind never
    ///    present a dead address as responsive.
    #[cfg(unix)]
    #[tokio::test]
    async fn served_check_kicad_ui_discovers_kicad_after_startup_then_observes_disappearance_and_stale_socket(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let kicad_dir = dir.path().join("kicad");
        std::fs::create_dir_all(&kicad_dir).unwrap();
        let sock_path = kicad_dir.join("api.sock");
        let sock_addr = format!("ipc://{}", sock_path.display());

        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        handler.enable_ipc_rediscovery();
        handler.set_ipc_kicad_dir_for_test(kicad_dir);

        // 1. Client-first: no KiCad socket yet.
        let (is_error, before) = call_served(&handler, 1, "check_kicad_ui", json!({})).await;
        assert!(!is_error, "{before}");
        assert_eq!(before["ipc_responsive"], false, "{before}");
        assert_eq!(before["ipc_failure"]["kind"], "not_configured", "{before}");

        // 2. KiCad-second: bind the socket; the next call sees it.
        let server = MockIpcServer::spawn_at(sock_addr, |_| {
            reply(kiapi::common::ApiStatusCode::AsOk, "", None)
        });

        let (is_error, after) = call_served(&handler, 2, "check_kicad_ui", json!({})).await;
        assert!(!is_error, "{after}");
        assert_eq!(after["ipc_responsive"], true, "{after}");
        assert!(after["ipc_failure"].is_null(), "{after}");

        // 3. Concurrent calls against the live discovered endpoint.
        let (r1, r2, r3, r4) = tokio::join!(
            call_served(&handler, 3, "check_kicad_ui", json!({})),
            call_served(&handler, 4, "check_kicad_ui", json!({})),
            call_served(&handler, 5, "check_kicad_ui", json!({})),
            call_served(&handler, 6, "check_kicad_ui", json!({})),
        );
        for (err, body) in [r1, r2, r3, r4] {
            assert!(!err, "{body}");
            assert_eq!(body["ipc_responsive"], true, "{body}");
        }

        // 4. Disappearance: KiCad stops and removes the socket.
        drop(server);
        let _ = std::fs::remove_file(&sock_path);
        let (is_error, gone) = call_served(&handler, 7, "check_kicad_ui", json!({})).await;
        assert!(!is_error, "{gone}");
        assert_eq!(gone["ipc_responsive"], false, "{gone}");
        assert_eq!(gone["ipc_failure"]["kind"], "not_configured", "{gone}");

        // 5. Stale socket left behind by an exited KiCad: adopted by metadata
        //    on the next call, then Ping proves it is not responsive.
        create_stale_socket(&sock_path);
        assert!(sock_path.exists(), "sanity: stale socket file remains");

        let (is_error, stale) = call_served(&handler, 8, "check_kicad_ui", json!({})).await;
        assert!(!is_error, "{stale}");
        assert_eq!(stale["ipc_responsive"], false, "{stale}");
        assert_eq!(stale["ipc_failure"]["kind"], "no_listener", "{stale}");

        // 6. Remove stale socket and issue concurrent calls while absent: all
        //    serialize on the probe lock cleanly without deadlock or panic.
        let _ = std::fs::remove_file(&sock_path);
        let (a1, a2, a3, a4) = tokio::join!(
            call_served(&handler, 9, "check_kicad_ui", json!({})),
            call_served(&handler, 10, "check_kicad_ui", json!({})),
            call_served(&handler, 11, "check_kicad_ui", json!({})),
            call_served(&handler, 12, "check_kicad_ui", json!({})),
        );
        for (err, body) in [a1, a2, a3, a4] {
            assert!(!err, "{body}");
            assert_eq!(body["ipc_responsive"], false, "{body}");
            assert_eq!(body["ipc_failure"]["kind"], "not_configured", "{body}");
        }
    }
}
