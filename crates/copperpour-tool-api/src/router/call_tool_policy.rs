//! Which tools `call_tool` may run.
//!
//! An MCP client asks its user for approval per tool name. `call_tool` runs
//! another tool under its own name, so the client's approval of `call_tool`
//! would otherwise stand in for the approval of every tool behind it. The
//! server therefore decides here, by the target's name and before any part of
//! the target runs, and the decision does not depend on whether the target's
//! toolset is loaded.
//!
//! - A tool in [`READ_ONLY_TOOLS`] or [`READ_ONLY_META_TOOLS`] always runs.
//! - A tool in [`NEVER_THROUGH_CALL_TOOL`] never runs.
//! - Every other tool runs only when the operator set
//!   `call_tool_allow_writes = true` in the server configuration. No tool
//!   argument reaches that setting.
//!
//! # What "read-only" means here
//!
//! A tool is on a read-only list only if no combination of its arguments can
//!
//! - create, change or delete a file that outlives the call: a design,
//!   library or configuration file, an export, a report, a render or a cache
//!   (a temporary file the tool removes itself does not count);
//! - change anything in KiCad over IPC, the selection included;
//! - change server state that a later call observes, the loaded toolsets
//!   included (the call log records every call and is exempt);
//! - send a network request, or start a program that stays running.
//!
//! So a tool that plans by default and applies on request is not read-only,
//! and neither is a check that can write its report to a path the caller
//! names, one that leaves a render behind, or one that runs KiCad's DRC,
//! which puts its report beside the board before removing it. Such a tool is
//! called under its own name.
//!
//! What every tool does as the server's own bookkeeping is not counted, since
//! no argument steers it and no design depends on it: the call log, the empty
//! per-document lock file a consistent read creates in Copperpour's state
//! directory, in-memory result caches, and the note that a board was seen open
//! in KiCad, which only makes later file fallbacks refuse sooner.
//!
//! The lists are reviewed by hand. They are not derived from `BoardAccess`,
//! which says how a tool reaches a board and nothing about files,
//! configuration or the network, nor from MCP annotations, which describe a
//! tool to the client and enforce nothing.
//!
//! # Adding a tool
//!
//! `every_registered_tool_is_classified` fails for a tool in neither
//! [`READ_ONLY_TOOLS`] nor [`OTHER_TOOLS`]. Put it in `OTHER_TOOLS` unless you
//! have read its handler against the list above. An unlisted tool is treated
//! as one of `OTHER_TOOLS` at run time, so a missing entry fails closed.

/// Domain tools `call_tool` always runs. See the module documentation for the
/// test a tool has to pass.
pub const READ_ONLY_TOOLS: &[&str] = &[
    // project
    "get_project_info",
    "open_project",
    // editor_navigation
    "check_kicad_ui",
    "get_editor_selection",
    "get_editor_state",
    "resolve_cross_probe_target",
    "resolve_navigation_target",
    // sch_components
    "batch_get_schematic_pin_locations",
    "get_schematic_component",
    "get_schematic_pin_locations",
    "list_schematic_components",
    // sch_readability
    "check_connector_pin_signals",
    "check_placement",
    "check_schematic_overlaps",
    "check_schematic_page_fit",
    "check_schematic_wire_runs",
    "compare_schematic_layout",
    "find_pin_contacts",
    "plan_schematic_cleanup",
    "plan_schematic_split",
    "preview_block_order",
    "preview_block_placement",
    // sch_analysis
    "find_orphan_items",
    "find_shorted_nets",
    "find_single_pin_nets",
    "get_component_nets",
    "get_connected_items",
    "get_net_components",
    "get_net_connections",
    "get_net_connectivity",
    "get_pin_connections",
    "get_pin_net_name",
    "get_schematic_layout",
    "list_schematic_junctions",
    "list_schematic_labels",
    "list_schematic_nets",
    "list_schematic_wires",
    "trace_from_point",
    "validate_component_connections",
    "validate_wire_connections",
    // sch_batch
    "list_schematic_shapes",
    "list_schematic_texts",
    // sch_tables
    "list_schematic_tables",
    // sch_export
    "export_netlist_summary",
    // sch_hierarchy
    "get_sheet_hierarchy",
    "validate_sheet_pins",
    // pcb_board
    "get_board_extents",
    "get_board_info",
    "get_board_stackup",
    "get_layer_list",
    // pcb_text
    "list_board_texts",
    "list_footprint_fields",
    // pcb_components
    "find_component",
    "get_component_list",
    "get_component_pads",
    "get_pad_position",
    "list_board_footprint_graphics",
    // pcb_routing
    "get_nets_list",
    "query_traces",
    "query_vias",
    // pcb_copper
    "get_teardrop_settings",
    "query_pcb_items",
    // pcb_zones
    "list_via_stitching_areas",
    "list_zones",
    "plan_edge_stitching",
    "plan_zone_stitching",
    // pcb_rules
    "get_design_rules",
    "get_netclasses",
    "get_predefined_sizes",
    "get_solder_mask_settings",
    "get_tuning_profiles",
    "list_custom_rules",
    // autorouting
    "plan_routed_board_import",
    "plan_specctra_ses_import",
    // placement
    "get_placement_overview",
    "list_footprint_courtyards",
    "score_placement",
    // pcb_export
    "check_board_page_fit",
    "check_3d_models",
    // library
    "get_footprint_info",
    "get_symbol_info",
    "list_footprint_libraries",
    "list_library_footprints",
    "list_symbol_libraries",
    "list_symbols_in_library",
    "search_3d_models",
    "search_footprints",
    "search_symbols",
    // model_3d
    "get_3d_model_info",
    // integration
    "get_jlcpcb_database_stats",
    "get_jlcpcb_part",
    "list_jlcpcb_categories",
    "search_jlcpcb_parts",
    "suggest_jlcpcb_alternatives",
    // verification
    "check_clearance",
    // design_review
    "audit_connections",
    "audit_decoupling",
    "audit_manufacturing",
    "audit_power_rails",
    "check_bom_health",
    "check_design_requirements",
    "compare_kicad_files",
    // templates
    "get_template",
    "list_template_categories",
    "search_templates",
    // manufacturing
    "compare_gerbers",
    "estimate_cost",
    "get_gerber_info",
    "render_gerber_png",
];

/// Every other domain tool: `call_tool` runs these only with
/// `call_tool_allow_writes`. Most write; some are here because one of their
/// arguments can, or because nobody has yet read them against the module's
/// list.
pub const OTHER_TOOLS: &[&str] = &[
    "add_board_outline",
    "add_board_text",
    "add_bus",
    "add_bus_entry",
    "add_component_annotation",
    "add_copper_pour",
    "add_design_rule",
    "add_drc_exclusion",
    "add_fastener_keepouts",
    "add_hierarchical_sheet",
    "add_junction",
    "add_layer",
    "add_mounting_hole",
    "add_net",
    "add_no_connect",
    "add_power_symbol",
    "add_rule_area",
    "add_schematic_component",
    "add_schematic_connection",
    "add_schematic_net_label",
    "add_schematic_shapes",
    "add_schematic_table",
    "add_schematic_text",
    "add_sheet_pin",
    "add_stackup_table",
    "add_symbol_pin",
    "add_via",
    "add_wire",
    "add_zone",
    "align_components",
    "annotate_schematic",
    "apply_copper",
    "apply_pcb_design_block",
    "apply_schematic_cleanup",
    "apply_schematic_split",
    "apply_specctra_ses",
    "apply_template",
    "assign_net_to_class",
    "audit_reference_planes",
    "auto_place_from_schematic",
    "autoplace_schematic_fields",
    "batch_add_bus",
    "batch_add_junction",
    "batch_add_no_connect",
    "batch_add_power_symbol",
    "batch_add_schematic_net_label",
    "batch_add_wire",
    "batch_connect_pins",
    "batch_connect_to_net",
    "batch_delete",
    "batch_delete_no_connect",
    "batch_delete_schematic_components",
    "batch_delete_schematic_wire",
    "batch_edit_schematic_components",
    "batch_place_components",
    "batch_rotate_labels",
    "bulk_move_schematic_components",
    "check_freerouting",
    "compare_board_visual_baseline",
    "compare_visual_baseline",
    "connect_passthrough",
    "connect_pins",
    "connect_pins_to_bus",
    "connect_to_net",
    "copy_routing_pattern",
    "copy_symbol",
    "create_3d_model",
    "create_footprint",
    "create_netclass",
    "create_project",
    "create_schematic",
    "create_symbol",
    "delete_component",
    "delete_custom_rule",
    "delete_footprint",
    "delete_graphics",
    "delete_netclass",
    "delete_tuning_profile",
    "delete_no_connect",
    "delete_routing",
    "delete_schematic_component",
    "delete_schematic_net_label",
    "delete_schematic_text",
    "delete_schematic_wire",
    "delete_sheet",
    "delete_sheet_pin",
    "delete_symbol",
    "delete_symbol_pin",
    "delete_trace",
    "delete_via",
    "delete_zone",
    "derive_symbol",
    "downgrade_design",
    "download_jlcpcb_database",
    "duplicate_component",
    "duplicate_sheet",
    "edit_board_footprint_graphic",
    "edit_board_text",
    "edit_component",
    "edit_footprint_field",
    "edit_footprint_pad",
    "edit_schematic_component",
    "edit_schematic_table",
    "edit_schematic_text",
    "edit_sheet",
    "edit_sheet_pin",
    "edit_symbol_pin",
    "edit_symbol_pins",
    "enrich_datasheets",
    "exchange_schematic_wires_and_labels",
    "expand_copper_layers",
    "export_3d",
    "export_bom",
    "export_dxf",
    "export_gencad",
    "export_gerber",
    "export_ipc2581",
    "export_manufacturing_package",
    "export_netlist",
    "export_odb",
    "export_pdf",
    "export_position_file",
    "export_schematic_pdf",
    "export_schematic_svg",
    "export_specctra_dsn",
    "export_svg",
    "fix_connectivity",
    "flip_component",
    "generate_jlcpcb_order_link",
    "generate_netlist",
    "get_board_2d_view",
    "get_datasheet_url",
    "get_drc_violations",
    "get_effective_config",
    "get_schematic_view",
    "group_components",
    "import_design",
    "import_jlcpcb_part",
    "import_sheet_pins",
    "import_svg_logo",
    "launch_kicad_ui",
    "list_design_rules",
    "list_drc_exclusions",
    "list_net_lengths",
    "load_project_config",
    "load_user_config",
    "mirror_schematic_component",
    "modify_trace",
    "move_component",
    "move_connected",
    "move_labels_by_offset",
    "move_region",
    "move_schematic_component",
    "move_schematic_label",
    "move_schematic_objects_between_sheets",
    "move_sheet",
    "move_via",
    "mutate_editor_selection",
    "open_board",
    "open_schematic_viewer",
    "place_component",
    "place_component_array",
    "place_decoupling_caps",
    "plan_bga_fanout",
    "refill_zones",
    "refine_placement_force_directed",
    "register_footprint_library",
    "register_symbol_library",
    "remove_drc_exclusion",
    "rename_footprint",
    "rename_project",
    "rename_schematic_net_label",
    "rename_symbol",
    "render_board_png",
    "render_schematic_png",
    "renumber_sheet_pages",
    "repair_corrupted_footprints",
    "repair_instance_metadata",
    "repeat_layout",
    "replace_board_outline",
    "replace_component",
    "reset_schematic_field_positions",
    "rotate_component",
    "rotate_schematic_component",
    "rotate_schematic_label",
    "route_differential_pair",
    "route_pad_to_pad",
    "route_specctra_dsn",
    "route_trace",
    "run_design_review",
    "run_drc",
    "run_erc",
    "save_pcb_design_block",
    "save_project",
    "save_project_config",
    "save_user_config",
    "set_active_layer",
    "set_board_layer_name",
    "set_board_page",
    "set_board_size",
    "set_board_stackup",
    "set_board_title_block",
    "set_board_visual_baseline",
    "set_component_placements",
    "set_custom_rule",
    "set_design_rules",
    "set_drc_severity",
    "set_erc_severity",
    "set_footprint_field",
    "set_footprint_field_style",
    "set_footprint_graphics",
    "set_footprint_metadata",
    "set_footprint_models",
    "set_footprint_rule_areas",
    "set_layer_constraints",
    "set_pad_net",
    "set_placed_footprint_models",
    "set_predefined_sizes",
    "set_routing_lock",
    "set_routing_net",
    "set_schematic_page",
    "set_schematic_title_block",
    "set_solder_mask_settings",
    "set_symbol_graphics",
    "set_symbol_properties",
    "set_teardrop_settings",
    "set_tuning_profile",
    "set_via_positions",
    "set_visual_baseline",
    "snapshot_project",
    "split_wire_at_point",
    "transform_pcb_items",
    "unregister_footprint_library",
    "unregister_symbol_library",
    "update_footprints_from_library",
    "update_pcb_from_schematic",
    "update_symbols_from_library",
    "upgrade_library",
    "validate_for_manufacturing",
];

/// Meta-tools `call_tool` always runs: they report and change nothing.
pub const READ_ONLY_META_TOOLS: &[&str] = &[
    "find_tools",
    "get_active_toolsets",
    "get_guidance",
    "get_installation_info",
    "get_recent_calls",
    "list_toolboxes",
    "server_stats",
];

/// Meta-tools that change which tools the session lists. They are not
/// read-only, so `call_tool` runs them only with `call_tool_allow_writes`,
/// and then they send `notifications/tools/list_changed` as a direct call
/// does.
pub const SESSION_META_TOOLS: &[&str] = &["load_toolset", "unload_toolset"];

/// Meta-tools that send issue reports off the machine or mutate local pending
/// reports / user config. Neither read-only nor forbidden: `call_tool` reaches
/// them only with `call_tool_allow_writes` (#824).
pub const ISSUE_REPORTING_META_TOOLS: &[&str] = &["discard_pending_reports", "report_issue"];

/// Tools `call_tool` never runs, whatever the configuration: itself, since a
/// nested call would only hide its target one level deeper, and
/// `reload_server`, which replaces the serving process and asks for its own
/// explicit confirmation.
pub const NEVER_THROUGH_CALL_TOOL: &[&str] = &["call_tool", "reload_server"];

/// Meta-tools that only make sense with a mutable session tool list, so MCP
/// `2026-07-28` requests can neither list nor call them, whatever the
/// configuration.
pub const LEGACY_ONLY_META_TOOLS: &[&str] =
    &["load_toolset", "unload_toolset", "get_active_toolsets"];

/// Why `call_tool` does not run a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The target is not on a read-only list and the operator has not set
    /// `call_tool_allow_writes`.
    WritesNotEnabled,
    /// The target is in [`NEVER_THROUGH_CALL_TOOL`].
    Never,
    /// A `2026-07-28` request named one of [`LEGACY_ONLY_META_TOOLS`].
    LegacyOnly,
}

impl Refusal {
    /// The `reason` of the `tool_not_permitted` error.
    pub fn code(self) -> &'static str {
        match self {
            Self::WritesNotEnabled => "writes_not_enabled",
            Self::Never => "never_through_call_tool",
            Self::LegacyOnly => "legacy_protocol_only",
        }
    }
}

/// Whether `call_tool` refuses `target`, a tool that exists, given the
/// operator's `call_tool_allow_writes`. A name on no list is refused like one
/// of [`OTHER_TOOLS`].
pub fn refusal(target: &str, allow_writes: bool) -> Option<Refusal> {
    if NEVER_THROUGH_CALL_TOOL.contains(&target) {
        return Some(Refusal::Never);
    }
    if allow_writes || READ_ONLY_TOOLS.contains(&target) || READ_ONLY_META_TOOLS.contains(&target) {
        return None;
    }
    Some(Refusal::WritesNotEnabled)
}

/// As [`refusal`], for a `2026-07-28` request.
pub fn modern_refusal(target: &str, allow_writes: bool) -> Option<Refusal> {
    if LEGACY_ONLY_META_TOOLS.contains(&target) {
        return Some(Refusal::LegacyOnly);
    }
    refusal(target, allow_writes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_decision_follows_the_lists() {
        for allow_writes in [false, true] {
            assert_eq!(refusal("get_component_nets", allow_writes), None);
            assert_eq!(refusal("server_stats", allow_writes), None);
            assert_eq!(refusal("call_tool", allow_writes), Some(Refusal::Never));
            assert_eq!(refusal("reload_server", allow_writes), Some(Refusal::Never));
        }
        for target in ["add_wire", "load_toolset", "a_tool_added_tomorrow"] {
            assert_eq!(refusal(target, false), Some(Refusal::WritesNotEnabled));
            assert_eq!(refusal(target, true), None);
        }
    }

    #[test]
    fn teardrop_reads_are_allowed_but_settings_need_write_permission() {
        assert_eq!(refusal("get_teardrop_settings", false), None);
        assert_eq!(
            refusal("set_teardrop_settings", false),
            Some(Refusal::WritesNotEnabled)
        );
        assert_eq!(refusal("set_teardrop_settings", true), None);
    }
}
