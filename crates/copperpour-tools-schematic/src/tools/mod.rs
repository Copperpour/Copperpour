#[cfg(any(test, feature = "test-support"))]
pub mod batch_fixture;
pub mod erc_severity;
#[cfg(any(test, feature = "test-support"))]
pub mod layout_fixture;
#[cfg(any(test, feature = "test-support"))]
pub mod power_witness;
mod reference_hint;
pub mod sch_analysis;
pub mod sch_annotate;
pub mod sch_batch;
mod sch_block_move;
mod sch_block_placement;
pub mod sch_bus;
mod sch_cleanup;
pub mod sch_components;
pub mod sch_connectivity;
pub mod sch_export;
mod sch_field_autoplace;
pub mod sch_hierarchy;
mod sch_instance_repair;
mod sch_label_rename;
mod sch_layout_score;
mod sch_page_fit;
pub use sch_page_fit::schematic_drawing_area;
mod sch_pin_contacts;
mod sch_placement_check;
pub mod sch_readability;
mod sch_shapes;
mod sch_split_plan;
#[cfg(test)]
mod sch_split_plan_tests;
pub mod sch_tables;
mod sch_texts;
pub mod sch_transfer;
mod sch_wire_runs;
pub mod sch_wiring;
pub mod schematic_builder;
#[cfg(test)]
mod schematic_placement_tests;
#[cfg(test)]
mod schematic_title_block_tests;
#[cfg(test)]
mod schematic_worked_example_tests;
#[cfg(test)]
mod top_level_sheet_tests;

use crate::mcp::protocol::CallToolResult;
#[cfg(test)]
use crate::router::ToolRouter;
pub(crate) use copperpour_tool_api::tools::*;
pub(crate) use copperpour_tools_library::tools::{
    footprint_graphics, footprint_metadata, library, library_upgrade, symbol_fields, symbol_pins,
};
use serde_json::Value;
#[cfg(test)]
use std::sync::Arc;

/// A placement tool's schema as this build offers it. Without the JLCPCB
/// catalog (#210) nothing fills a symbol's fields from an LCSC number, so
/// `lcsc_id` isn't offered; the `LCSC` field can still be set with `fields`.
pub(crate) fn placement_schema<F: ContextFlavor>(mut schema: Value) -> Value {
    if !F::HAS_LCSC_CATALOG {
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
        drop_lcsc_id(&mut schema);
    }
    schema
}

/// Bound a parse diagnostic to 200 characters, matching the schematic
/// analysis readers, so a deeply nested or truncated sheet cannot push an
/// unbounded error string into a refusal.
pub fn bound_parse_reason(reason: &str) -> String {
    const MAX_PARSE_REASON_CHARS: usize = 200;
    if reason.chars().count() <= MAX_PARSE_REASON_CHARS {
        return reason.to_owned();
    }
    let truncated: String = reason.chars().take(MAX_PARSE_REASON_CHARS).collect();
    format!("{truncated}...")
}

pub fn is_directory_read_error(path: &std::path::Path, error: &copperpour_sexp::SexpError) -> bool {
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
pub fn load_schematic_tree_or_refusal(
    path: &std::path::Path,
) -> anyhow::Result<Result<(String, copperpour_sexp::SexpNode), CallToolResult>> {
    let content = match copperpour_sexp::read_consistent_with_stage(path) {
        Ok(content) => content,
        Err(error) => return Ok(Err(schematic_read_error(path, error)?)),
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

fn schematic_read_error(
    path: &std::path::Path,
    error: copperpour_sexp::DocumentReadError,
) -> anyhow::Result<CallToolResult> {
    if let copperpour_sexp::DocumentReadError::Document(error) = &error
        && is_directory_read_error(path, error)
    {
        return Ok(invalid_arg(
            "schematic",
            format!(
                "expected a schematic file, got a directory: '{}'",
                path.display()
            ),
        ));
    }
    Ok(
        classify_staged_required_file_read(Err(error), path, "Schematic", "Cannot read schematic")?
            .expect_err("a failed read cannot supply content"),
    )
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
pub fn load_schematic_or_refusal(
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
        .join("../copperpour-core/tests/fixtures/reference_prefix_kicad10");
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
    // SAFETY: `KICAD_ENV_LOCK` is held and returned to the caller as the guard.
    unsafe { std::env::set_var("KICAD10_SYMBOL_DIR", dir.path()) };
    (dir, guard)
}
