pub use copperpour_tool_api::router::call_tool_policy;
mod find_tools;
pub mod meta_tools;
pub(crate) mod modern;
pub mod registry;

use crate::tools::ToolDef;
use copperpour_tool_api::router::ToolRouter as SharedRouter;
use copperpour_tool_api::tools::HostRouter;
use std::sync::Arc;

/// Static metadata for a toolset (not the tools themselves).
#[derive(Debug, Clone)]
pub struct ToolsetMeta {
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
}

impl ToolsetMeta {
    /// Tools the toolset registers, counted from its definitions.
    pub fn tool_count(&self) -> usize {
        registry::tool_count(self.name)
    }
}

/// Tracks which toolsets from the full catalogue are loaded in the session.
pub struct ToolRouter(Arc<SharedRouter>);

impl ToolRouter {
    pub fn new() -> Self {
        Self(Arc::new(SharedRouter::from_catalogue(Arc::new(
            registry::CoreCatalogue,
        ))))
    }

    pub fn all_toolsets(&self) -> &'static [ToolsetMeta] {
        registry::ALL_TOOLSETS
    }

    /// Refuse a `startup_tools` name that is no tool or toolset.
    pub fn check_startup_tools(&self, names: &[String]) -> anyhow::Result<()> {
        self.0.startup_catalogue(Some(names)).map(drop)
    }

    pub async fn load(&self, name: &str) -> Option<Vec<ToolDef>> {
        self.0.load(name).await
    }

    pub async fn load_starter_kit(&self) {
        self.0.load_starter_kit().await;
    }

    pub async fn load_all(&self) {
        self.0.load_all().await;
    }

    pub fn find_toolset_for_tool(&self, tool_name: &str) -> Option<&'static str> {
        self.0.find_toolset_for_tool(tool_name)
    }

    pub fn tool_definition(&self, tool_name: &str) -> Option<ToolDef> {
        self.0.tool_definition(tool_name)
    }

    pub async fn unload(&self, name: &str) -> bool {
        self.0.unload(name).await
    }

    pub async fn is_active(&self, name: &str) -> bool {
        self.0.is_active(name).await
    }

    pub async fn active_names(&self) -> Vec<String> {
        self.0.active_names().await
    }

    pub async fn get_tool(&self, name: &str) -> Option<ToolDef> {
        self.0.get_tool(name).await
    }

    pub async fn active_tools(&self) -> Vec<ToolDef> {
        self.0.active_tools().await
    }
}

impl HostRouter for ToolRouter {
    fn shared_router(self: Arc<Self>) -> Arc<SharedRouter> {
        Arc::clone(&self.0)
    }
}

impl Default for ToolRouter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Services come with the catalogue, so a context built from another
    /// context's shared router keeps them (#2142).
    #[cfg(all(feature = "issue-reporting", feature = "dblib", feature = "jlcpcb"))]
    #[test]
    fn a_context_on_the_shared_router_keeps_this_builds_services() {
        use crate::issue_reporting::ContextIssueReporter;
        use crate::tools::{ServerConfig, ToolContext, dblib::Databases};

        let first = ToolContext::new(ServerConfig::default(), Arc::new(ToolRouter::new()));
        let context = ToolContext::new(ServerConfig::default(), first.router.clone());

        context.issue_reporter();
        let missing = std::path::Path::new("no-such-dir/parts.sqlite");
        let error = Databases::of(&context).provider.open(missing, true).err();
        assert_eq!(error.unwrap().kind(), std::io::ErrorKind::NotFound);
        let args = serde_json::json!({ "db_path": "no-such-dir/parts.db" });
        let catalog = context.placement_catalog(&args);
        assert_eq!(
            catalog.path(),
            Some(std::path::Path::new("no-such-dir/parts.db"))
        );
    }

    /// Embedders keep their own router beside the context (#2142).
    #[tokio::test]
    async fn a_context_shares_loaded_toolsets_with_the_callers_router() {
        use crate::tools::{ServerConfig, ToolContext};

        let router = Arc::new(ToolRouter::new());
        let context = ToolContext::new(ServerConfig::default(), router.clone());
        assert!(!context.router.is_active("project").await);

        router.load("project").await.expect("known toolset");
        assert!(context.router.is_active("project").await);

        assert!(context.router.unload("project").await);
        assert!(!router.is_active("project").await);
    }

    #[tokio::test]
    async fn every_toolset_loads() {
        let router = ToolRouter::new();
        for meta in registry::ALL_TOOLSETS {
            assert!(
                router.load(meta.name).await.is_some(),
                "toolset '{}' failed to load",
                meta.name
            );
        }
        assert!(router.load("nonexistent_toolset").await.is_none());
    }

    #[tokio::test]
    async fn loaded_tools_reuse_their_compiled_input_schema() {
        let router = ToolRouter::new();
        router.load("project").await.expect("known toolset");

        let first = router
            .get_tool("create_project")
            .await
            .expect("loaded tool");
        let second = router
            .get_tool("create_project")
            .await
            .expect("loaded tool");
        assert!(std::sync::Arc::ptr_eq(
            &first.input_validator,
            &second.input_validator
        ));

        let catalogue_first = registry::tools_for("project").expect("registered toolset");
        let catalogue_second = registry::tools_for("project").expect("registered toolset");
        assert!(std::sync::Arc::ptr_eq(
            &catalogue_first[0].input_validator,
            &catalogue_second[0].input_validator
        ));
    }

    #[test]
    fn every_registered_input_schema_is_valid_draft_2020_12() {
        for toolset in registry::ALL_TOOLSETS {
            for tool in registry::tools_for(toolset.name).expect("registered toolset") {
                assert!(
                    jsonschema::draft202012::meta::is_valid(&tool.input_schema),
                    "{} has an invalid input schema",
                    tool.name
                );
            }
        }
    }

    /// MCP allows them, but some clients drop such a tool or hide its
    /// arguments (#2037). State the rule in the handler and the description.
    #[test]
    fn no_input_schema_has_a_combinator_at_its_root() {
        let check = |name: &str, schema: &serde_json::Value| {
            for keyword in ["oneOf", "anyOf", "allOf"] {
                assert!(
                    schema.get(keyword).is_none(),
                    "{name} has a top-level {keyword}"
                );
            }
        };
        for toolset in registry::ALL_TOOLSETS {
            for tool in registry::tools_for(toolset.name).expect("registered toolset") {
                check(tool.name, &tool.input_schema);
            }
        }
        for tool in meta_tools::meta_tool_descriptions_for(true) {
            check(&tool.name, &tool.input_schema);
        }
    }

    #[test]
    fn fixed_records_are_closed_and_only_reviewed_maps_are_extensible() {
        fn visit(value: &serde_json::Value, path: &str) {
            if value["type"] == "object"
                || value["type"]
                    .as_array()
                    .is_some_and(|types| types.iter().any(|t| t == "object"))
                || value.get("properties").is_some()
                || value.get("patternProperties").is_some()
            {
                let policy = value
                    .get("additionalProperties")
                    .expect("every record has an explicit policy");
                if policy != false {
                    assert!(
                        matches!(
                            path,
                            "add_schematic_component/properties/fields" |
                        "batch_place_components/properties/components/items/properties/fields" |
                        "edit_schematic_component/properties/fields" |
                        "edit_schematic_component/properties/field_placements" |
                        "batch_edit_schematic_components/properties/edits/items/properties/fields" |
                        "batch_edit_schematic_components/properties/edits/items/properties/field_placements" |
                        "create_symbol/properties/fields" |
                        "derive_symbol/properties/fields" |
                        "copy_symbol/properties/fields" |
                        "set_symbol_properties/properties/fields" |
                        "set_symbol_properties/properties/rename_fields" |
                        "set_symbol_properties/properties/field_placements" |
                        "set_footprint_metadata/properties/field_placements" |
                        "copy_routing_pattern/properties/net_map" |
                        "apply_pcb_design_block/properties/net_map" |
                        "apply_pcb_design_block/properties/footprint_map" |
                        "apply_template/properties/net_mappings" |
                        "set_erc_severity/properties/severities" |
                        "set_drc_severity/properties/severities" |
                        // A marker as the project stores it, compared whole.
                        "remove_drc_exclusion/properties/exclusion" |
                        // Passed through to Freerouting; what it does not
                        // apply is read back and refused before routing.
                        "route_specctra_dsn/properties/router_settings" |
                        // The target tool's arguments; its own closed
                        // schema validates them before it runs.
                        "call_tool/properties/arguments" |
                        // Caller-named groups of net patterns.
                        "get_placement_overview/properties/net_groups" |
                        // Caller-named groups of nets.
                        "list_net_lengths/properties/net_groups"
                        ),
                        "unreviewed open input record: {path}"
                    );
                }
            }
            // Traverse schema positions, not object-valued defaults/examples.
            for keyword in [
                "properties",
                "patternProperties",
                "$defs",
                "definitions",
                "dependentSchemas",
            ] {
                if let Some(children) = value[keyword].as_object() {
                    for (key, child) in children {
                        visit(child, &format!("{path}/{keyword}/{key}"));
                    }
                }
            }
            for keyword in ["allOf", "anyOf", "oneOf", "prefixItems"] {
                if let Some(children) = value[keyword].as_array() {
                    for (index, child) in children.iter().enumerate() {
                        visit(child, &format!("{path}/{keyword}/{index}"));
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
                if let Some(child) = value.get(keyword) {
                    visit(child, &format!("{path}/{keyword}"));
                }
            }
        }
        for meta in registry::ALL_TOOLSETS {
            for tool in registry::tools_for(meta.name).unwrap() {
                visit(&tool.input_schema, tool.name);
            }
        }
        for tool in meta_tools::meta_tool_descriptions_for(true) {
            visit(&tool.input_schema, &tool.name);
        }
    }

    #[tokio::test]
    async fn starter_kit_loads_expected_toolsets_and_nothing_more() {
        let router = ToolRouter::new();
        router.load_starter_kit().await;
        let active: std::collections::HashSet<String> =
            router.active_names().await.into_iter().collect();
        for expected in registry::STARTER_KIT {
            assert!(
                active.contains(*expected),
                "starter kit missing toolset '{}'",
                expected
            );
        }
        // On-demand toolsets must not be auto-loaded
        assert!(!active.contains("pcb_board"));
        assert!(!active.contains("integration"));
        assert!(!active.contains("templates"));
    }

    /// The eager path exists so a client that never re-fetches `tools/list`
    /// still sees every tool. That only holds if `load_all` really loads all
    /// of them — a partial listing would leave exactly the silent
    /// uncallable-tool failure it is meant to cure (#134, #169).
    #[tokio::test]
    async fn load_all_activates_every_registered_toolset() {
        let router = ToolRouter::new();
        router.load_all().await;
        let active: std::collections::HashSet<String> =
            router.active_names().await.into_iter().collect();
        for ts in registry::ALL_TOOLSETS {
            assert!(active.contains(ts.name), "load_all missed '{}'", ts.name);
        }
        assert_eq!(active.len(), registry::ALL_TOOLSETS.len());

        // And the listing it produces is the full catalogue.
        let listed = router.active_tools().await.len();
        let registered: usize = registry::ALL_TOOLSETS.iter().map(|t| t.tool_count()).sum();
        assert_eq!(
            listed, registered,
            "an eager tools/list must carry every registered tool"
        );
    }

    #[tokio::test]
    async fn find_toolset_for_tool_resolves_unloaded_tools() {
        let router = ToolRouter::new();
        router.load_starter_kit().await;
        // pcb_board is NOT in starter kit, but this lookup must still find it
        assert_eq!(
            router.find_toolset_for_tool("place_component"),
            Some("pcb_components")
        );
        assert_eq!(
            router.find_toolset_for_tool("route_trace"),
            Some("pcb_routing")
        );
        assert_eq!(router.find_toolset_for_tool("nonexistent_tool"), None);
    }

    /// The workflow grouping of #1765, restated from the issue: a client that
    /// loads one of these toolsets gets the whole workflow.
    #[test]
    fn workflow_toolsets_hold_their_tools() {
        let groups: &[(&str, &[&str])] = &[
            (
                "autorouting",
                &[
                    "export_specctra_dsn",
                    "plan_specctra_ses_import",
                    "apply_specctra_ses",
                    "plan_routed_board_import",
                ],
            ),
            #[cfg(feature = "freerouting")]
            ("autorouting", &["route_specctra_dsn", "check_freerouting"]),
            (
                "pcb_zones",
                &[
                    "add_zone",
                    "list_zones",
                    "delete_zone",
                    "add_copper_pour",
                    "refill_zones",
                    "plan_zone_stitching",
                    "plan_edge_stitching",
                    "list_via_stitching_areas",
                ],
            ),
            (
                "pcb_rules",
                &[
                    "set_design_rules",
                    "get_design_rules",
                    "get_solder_mask_settings",
                    "set_solder_mask_settings",
                    "set_predefined_sizes",
                    "get_predefined_sizes",
                    "set_layer_constraints",
                    "set_custom_rule",
                    "delete_custom_rule",
                    "list_custom_rules",
                    "create_netclass",
                    "get_netclasses",
                    "assign_net_to_class",
                    "delete_netclass",
                    "get_tuning_profiles",
                    "set_tuning_profile",
                    "delete_tuning_profile",
                    "list_net_chains",
                ],
            ),
            ("verification", &["run_drc", "get_drc_violations"]),
            (
                "editor_navigation",
                &["check_kicad_ui", "launch_kicad_ui", "open_board"],
            ),
            ("pcb_routing", &["copy_routing_pattern"]),
            ("pcb_board", &["set_board_layer_name"]),
            ("pcb_text", &["add_board_text", "set_footprint_field"]),
            (
                "sch_analysis",
                &[
                    "get_schematic_layout",
                    "validate_wire_connections",
                    "validate_component_connections",
                ],
            ),
            (
                "symbol_editing",
                &[
                    "create_symbol",
                    "derive_symbol",
                    "copy_symbol",
                    "rename_symbol",
                    "delete_symbol",
                    "set_symbol_properties",
                    "set_symbol_graphics",
                    "edit_symbol_pin",
                    "edit_symbol_pins",
                    "add_symbol_pin",
                    "delete_symbol_pin",
                ],
            ),
            (
                "footprint_editing",
                &[
                    "create_footprint",
                    "edit_footprint_pad",
                    "set_footprint_graphics",
                    "set_footprint_metadata",
                    "set_footprint_models",
                    "set_footprint_rule_areas",
                    "rename_footprint",
                    "delete_footprint",
                ],
            ),
        ];
        let router = ToolRouter::new();
        for (toolset, tools) in groups {
            for tool in *tools {
                assert_eq!(router.find_toolset_for_tool(tool), Some(*toolset), "{tool}");
            }
        }
    }

    // ─── Registry invariants ─────────────────────────────────────────────────
    //
    // These are the guardrails that protect future work:
    //
    // - No toolset grows past ~20 tools. Past that, split it — 20 tool
    //   descriptions at ~400 bytes each is already a 1.6KB payload in
    //   `tools/list` when loaded, and tool selection accuracy degrades.

    /// The cap above which a toolset must be split. If you hit this, either
    /// move tools to a sibling toolset or add a new one — don't raise this
    /// number without a conversation.
    const MAX_TOOLS_PER_TOOLSET: usize = 20;

    #[test]
    fn no_toolset_has_duplicate_tool_names() {
        for meta in registry::ALL_TOOLSETS {
            let defs = registry::tools_for(meta.name).unwrap();
            let mut seen = std::collections::HashSet::new();
            for d in &defs {
                assert!(
                    seen.insert(d.name),
                    "duplicate tool name '{}' inside toolset '{}'",
                    d.name,
                    meta.name
                );
            }
        }
    }

    #[test]
    fn tool_names_unique_across_toolsets() {
        // Duplicate names across toolsets are a silent foot-gun: whichever
        // toolset is loaded last wins in `loaded_tools`, so behavior depends
        // on load order. Aliases that point at the same handler are fine; the
        // test fails on first occurrence so the committer has to decide.
        let mut owner: std::collections::HashMap<&'static str, &'static str> =
            std::collections::HashMap::new();
        let mut collisions = Vec::new();
        for meta in registry::ALL_TOOLSETS {
            let defs = registry::tools_for(meta.name).unwrap();
            for d in &defs {
                if let Some(prev) = owner.insert(d.name, meta.name)
                    && prev != meta.name
                {
                    collisions.push(format!(
                        "'{}' declared in both '{}' and '{}'",
                        d.name, prev, meta.name
                    ));
                }
            }
        }
        assert!(
            collisions.is_empty(),
            "tool name collisions across toolsets (last-loaded wins in the router):\n  {}",
            collisions.join("\n  ")
        );
    }

    #[test]
    fn no_toolset_exceeds_max_size() {
        for meta in registry::ALL_TOOLSETS {
            assert!(
                meta.tool_count() <= MAX_TOOLS_PER_TOOLSET,
                "toolset '{}' has {} tools, which exceeds the soft cap of {}. \
                 Split it into two before bumping this cap.",
                meta.name,
                meta.tool_count(),
                MAX_TOOLS_PER_TOOLSET
            );
        }
    }

    #[test]
    fn starter_kit_entries_are_all_valid_toolsets() {
        for name in registry::STARTER_KIT {
            assert!(
                registry::tools_for(name).is_some(),
                "STARTER_KIT references unknown toolset '{}'",
                name
            );
        }
    }
}
