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
#[cfg(test)]
mod board_source_contract_tests;
mod board_stackup;
mod board_stackup_set;
#[cfg(test)]
mod board_title_block_tests;
#[cfg(test)]
mod bus_and_rules_writer_tests;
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
#[cfg(test)]
mod kicad10_schematic_identity_tests;
#[cfg(feature = "jlcpcb")]
pub(crate) mod lcsc_packages;
pub mod library;
mod library_footprint;
pub(crate) mod library_upgrade;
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

pub(crate) use copperpour_tool_api::tools::*;
pub use copperpour_tool_api::tools::{
    blank_schematic_template, blank_schematic_template_with_paper, ensure_lib_symbol_in_schematic,
    ensure_root_uuid, find_all_symbol_instance_blocks, find_symbol_instance_block, get_path,
    ipc_failure_evidence, ipc_failure_evidence_for_endpoint, kicad_config_dir,
    lib_symbol_not_found_error, opt_bool_flag, opt_f64, opt_positive_f64, opt_str, opt_str_list,
    opt_u32, project_name_for, require_array, require_f64, require_str, require_str_list,
    require_u64, with_ipc_classified, BoardAccess, IpcEndpoint, IpcEndpointOrigin, MissingArgument,
    QueryCache, ServerConfig, SheetInstanceContext,
};
pub mod cli {
    pub(crate) use copperpour_tool_api::tools::cli::*;
    pub use copperpour_tool_api::tools::cli::{
        export_3d, export_bom, export_drill, export_dxf, export_gencad, export_gerber,
        export_ipc2581, export_ipcd356, export_netlist, export_odb, export_pdf,
        export_position_file, export_schematic_pdf, export_schematic_svg, export_svg_pcb,
        long_timeout, netlist_cli_format, render_pcb_png, render_schematic_svg, run_drc,
        run_drc_as_project, run_drc_with, run_erc, set_long_timeout, BomOptions, DrcReport,
        DrcViolation, ErcCoordinateStatus, ErcCoordinates, ErcReport, ErcViolation, IgnoredCheck,
        OwnershipStatus, ReportItem, ReportPos, SchematicPdfOptions, SchematicSvgOptions,
        DEFAULT_LONG_TIMEOUT_SECS,
    };
}

use crate::router::ToolRouter;

pub type ToolContext = copperpour_tool_api::tools::ToolContext<ToolRouter>;
pub type ToolDef = copperpour_tool_api::tools::ToolDef<ToolRouter>;
pub type ToolHandlerFn = copperpour_tool_api::tools::ToolHandlerFn<ToolRouter>;

/// Define a tool whose handler receives the full-catalogue context.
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

use crate::mcp::protocol::CallToolResult;
use serde_json::Value;
#[cfg(test)]
use std::sync::Arc;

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
