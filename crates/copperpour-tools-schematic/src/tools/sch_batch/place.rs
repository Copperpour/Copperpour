//! `batch_place_components`: batch component placement with readback, plus
//! the shared placement/JSON error-text helpers.

use crate::mcp::protocol::CallToolResult;
use crate::tools::get_path;
use crate::tools::opt_u32;
use crate::tools::require_array;
use crate::tools::sch_components::place_one_component;
use crate::tools::sch_components::placed_component_readback;
use copperpour_sexp::geometry::snap_point;
use copperpour_sexp::writer::write_atomic_if_unchanged;
use serde_json::Value;
use serde_json::json;

/// Extract the message text out of a `CallToolResult` error, for folding a
/// single-item handler's structured error into a batch tool's `errors` list.
pub fn error_text(result: &CallToolResult) -> String {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        _ => "unknown error".to_string(),
    }
}

pub async fn handle_batch_place_components(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let verbose = crate::tools::sch_components::wants_verbose(args);
    let components = match require_array(args, "components") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };

    let (before_source, _tree, mut sch) = match crate::tools::load_schematic_or_refusal(&sch_path)?
    {
        Ok(loaded) => loaded,
        Err(refusal) => return Ok(refusal),
    };
    let context = match crate::tools::sheet_instance_context(&sch_path, &mut sch) {
        Ok(context) => context,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &sch, &context) {
        return Ok(error.into_tool_result());
    }
    // Built once: the lib-table parse is memoised across the whole batch.
    let src = match crate::tools::library::KiCadSymbolSource::for_file(&sch_path) {
        Ok(source) => source,
        Err(error) => return Ok(error.into_tool_result()),
    };

    let mut placements = Vec::new();
    let mut autoplace_uuids = Vec::new();
    // The catalog's report on each placement's LCSC number, in step with
    // `placements`.
    let mut lcsc_catalogs = Vec::new();
    let catalog = _ctx.placement_catalog(args);
    let mut errors: Vec<String> = Vec::new();
    let mut failures: Vec<Value> = Vec::new();
    let mut in_use = crate::tools::sch_annotate::DesignatorsInUse::new(
        &sch_path,
        &context.project_name,
        "batch_place_components",
        "reference",
    );

    for (index, comp) in components.iter().enumerate() {
        let Some(lib_id) = comp["lib_id"].as_str() else {
            let message = "Missing 'lib_id' in component spec".to_string();
            errors.push(message.clone());
            failures.push(json!({"index": index, "kind": "invalid_item", "message": message}));
            continue;
        };
        let (Some(x), Some(y)) = (comp["x"].as_f64(), comp["y"].as_f64()) else {
            let message = format!("Missing 'x'/'y' for '{}'", lib_id);
            errors.push(message.clone());
            failures.push(json!({"index": index, "lib_id": lib_id, "kind": "invalid_item", "message": message}));
            continue;
        };
        let autoplace = match crate::tools::opt_bool_flag(comp, "autoplace_fields") {
            Ok(value) => value == Some(true),
            Err(error) => {
                let message = error_text(&error);
                errors.push(message.clone());
                failures.push(json!({"index": index, "lib_id": lib_id, "kind": "invalid_item", "message": message}));
                continue;
            }
        };
        // One malformed entry refuses only itself, as every other per-entry
        // problem in this loop does; the batch is not abandoned because a
        // caller misspelled one axis.
        let mirror = match crate::tools::sch_components::mirror_arg(comp, "mirror") {
            Ok(mirror) => mirror,
            Err(_) => {
                let message = format!(
                    "Invalid 'mirror' for '{}': expected \"x\", \"y\" or \"none\"",
                    lib_id
                );
                errors.push(message.clone());
                failures.push(json!({"index": index, "lib_id": lib_id, "kind": "invalid_item", "message": message}));
                continue;
            }
        };
        let reference = comp["reference"].as_str();
        let value = comp["value"].as_str();
        let footprint = comp["footprint"].as_str();
        let unit = match opt_u32(comp, "unit") {
            Ok(unit) => unit.unwrap_or(1),
            Err(error) => {
                let message = error_text(&error);
                errors.push(message.clone());
                failures.push(json!({"index": index, "lib_id": lib_id, "kind": "invalid_item", "message": message}));
                continue;
            }
        };

        let lcsc_id = comp["lcsc_id"].as_str();
        let fields = comp["fields"].as_object();
        let extras = crate::tools::sch_components::ComponentPlacementExtras {
            lcsc_id,
            fields,
            catalog: Some(&catalog),
        };

        match place_one_component(
            &mut sch,
            &context.instance_paths,
            &context.project_name,
            lib_id,
            x,
            y,
            comp.get("rotation"),
            mirror,
            reference,
            value,
            footprint,
            unit,
            &src,
            extras,
            &mut in_use,
            "batch_place_components",
        ) {
            Ok(placed) => {
                if autoplace {
                    autoplace_uuids.push(placed.uuid.clone());
                }
                let (expected_x, expected_y) = snap_point(x, y, 1.27);
                placements.push(
                    crate::tools::sch_components::ComponentTargetUnit::placement(
                        &placed.uuid,
                        &context,
                        lib_id,
                        expected_x,
                        expected_y,
                        placed.requested_rotation,
                        mirror,
                        &placed.reference,
                        &placed.fields,
                        unit,
                    ),
                );
                lcsc_catalogs.push(placed.lcsc_catalog);
            }
            Err(error) => {
                let kind = crate::mcp::error::extract_error_kind(&error)
                    .unwrap_or_else(|| "placement_failed".to_string());
                let message = if kind == "plan_blocked" {
                    placement_error_message(&error)
                } else {
                    error_text(&error)
                };
                errors.push(message.clone());
                failures.push(json!({
                    "index": index,
                    "lib_id": lib_id,
                    "reference": reference.unwrap_or("?"),
                    "kind": kind,
                    "message": message
                }));
            }
        }
    }

    let mut placed = Vec::new();
    let mut junctions_added = 0;
    let mut junctions_pruned = 0;
    let mut field_readback = None;
    if !placements.is_empty() {
        let candidate = sch.to_source();
        let (candidate, added, pruned) =
            crate::tools::sch_wiring::reconcile_junctions_for_placement(&before_source, candidate);
        let (candidate, fields) = crate::tools::sch_field_autoplace::autoplace_authoring(
            &before_source,
            candidate,
            &autoplace_uuids,
        );
        junctions_added = added;
        junctions_pruned = pruned;
        if let Err(error) = write_atomic_if_unchanged(&sch_path, &before_source, &candidate) {
            if let Some(refusal) =
                crate::tools::unwritten_schematic_refusal("batch_place_components", &error)
            {
                return Ok(crate::outcome::refused_before_write(
                    refusal,
                    sch_path.display().to_string(),
                    components.len(),
                ));
            }
            let result = crate::tools::mutation_outcome_uncertain(
                &sch_path,
                "batch_place_components",
                format!("schematic persistence failed: {error}"),
            );
            return Ok(crate::outcome::attach(
                result,
                crate::outcome::summary(
                    crate::outcome::OutcomeStatus::Uncertain,
                    sch_path.display().to_string(),
                    "saved_file_readback",
                    components.len(),
                    0,
                    components.len(),
                    Some(crate::outcome::inspect_before_retry()),
                ),
            ));
        }
        let (saved, committed) =
            match crate::tools::sch_components::load_committed_component_snapshot(&sch_path) {
                Ok(committed) => committed,
                Err(error) => {
                    let result = crate::tools::mutation_outcome_uncertain(
                        &sch_path,
                        "batch_place_components",
                        format!("saved schematic could not be reloaded: {error}"),
                    );
                    return Ok(crate::outcome::attach(
                        result,
                        crate::outcome::summary(
                            crate::outcome::OutcomeStatus::Uncertain,
                            sch_path.display().to_string(),
                            "saved_file_readback",
                            components.len(),
                            0,
                            components.len(),
                            Some(crate::outcome::inspect_before_retry()),
                        ),
                    ));
                }
            };
        for (placement, lcsc_catalog) in placements.iter().zip(&lcsc_catalogs) {
            match placed_component_readback(&sch_path, &committed, placement, &context) {
                Ok(mut result) => {
                    if !verbose {
                        result = crate::tools::sch_components::compact_placement(&result);
                    }
                    if let Some(report) = lcsc_catalog {
                        result["lcsc_catalog"] = report.clone();
                    }
                    placed.push(result)
                }
                Err(error) => {
                    let reason = error_text(&error);
                    let uncertain = crate::tools::mutation_outcome_uncertain(
                        &sch_path,
                        "batch_place_components",
                        format!("saved placement readback failed: {reason}"),
                    );
                    return Ok(crate::outcome::attach(
                        uncertain,
                        crate::outcome::summary(
                            crate::outcome::OutcomeStatus::Uncertain,
                            sch_path.display().to_string(),
                            "saved_file_readback",
                            components.len(),
                            placed.len(),
                            components.len().saturating_sub(placed.len()),
                            Some(crate::outcome::inspect_before_retry()),
                        ),
                    ));
                }
            }
        }
        if !autoplace_uuids.is_empty() {
            field_readback =
                Some(fields.observe(&saved, &sch_path, &candidate, "batch_place_components"));
        }
    }

    let status = if failures.is_empty() {
        crate::outcome::OutcomeStatus::Complete
    } else if placed.is_empty() {
        crate::outcome::OutcomeStatus::Failed
    } else {
        crate::outcome::OutcomeStatus::Partial
    };
    let retry = match status {
        crate::outcome::OutcomeStatus::Complete => None,
        crate::outcome::OutcomeStatus::Partial => Some(crate::outcome::retry_failed_items(
            failures
                .iter()
                .filter_map(|failure| failure["index"].as_u64().map(|index| index as usize))
                .collect(),
        )),
        crate::outcome::OutcomeStatus::Failed => Some(crate::outcome::retry_whole_request()),
        crate::outcome::OutcomeStatus::Uncertain => unreachable!(),
    };
    let mut reply = json!({
        "placed": placed,
        "placed_count": placed.len(),
        "junctions_added_count": junctions_added,
        "junctions_pruned_count": junctions_pruned,
        "errors": errors,
        "failures": failures
    });
    in_use.disclose(&mut reply);
    match field_readback {
        Some(Ok(fields)) => reply["autoplaced_fields"] = fields,
        // The file was written and these placements were read back; keep them
        // so the caller knows what not to repeat.
        Some(Err(error)) => {
            return Ok(crate::outcome::attach(
                crate::outcome::extend(error, reply),
                crate::outcome::summary(
                    crate::outcome::OutcomeStatus::Uncertain,
                    sch_path.display().to_string(),
                    "saved_file_readback",
                    components.len(),
                    placed.len(),
                    components.len() - placed.len(),
                    Some(crate::outcome::inspect_before_retry()),
                ),
            ));
        }
        None => {}
    }
    // Every entry refused: type the request's refusal so it is not reported
    // as a handler error (#1653). When every entry was refused as a caller
    // error the refusal stays `invalid_argument`. Any other all-fail reason
    // — unresolvable symbols, blocked plans, refused placements — carries
    // `plan_blocked` with the per-entry reasons, as `batch_connect_to_net`
    // does since #1417.
    let result = if matches!(status, crate::outcome::OutcomeStatus::Failed) {
        if failures
            .iter()
            .all(|failure| failure["kind"] == "invalid_argument")
        {
            crate::outcome::extend(
                crate::tools::invalid_arg("components", "every entry was refused; see 'failures'"),
                reply,
            )
        } else {
            crate::outcome::extend(
                CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::PlanBlocked {
                        operation: "batch_place_components".to_owned(),
                        reasons: errors.clone(),
                    },
                    "batch_place_components placed no component; see 'failures'",
                ),
                reply,
            )
        }
    } else {
        let mut result = CallToolResult::json(&reply);
        result.is_error = placed.is_empty() && !errors.is_empty();
        result
    };
    Ok(crate::outcome::attach(
        result,
        crate::outcome::summary(
            status,
            sch_path.display().to_string(),
            "saved_file_readback",
            components.len(),
            placed.len(),
            failures.len(),
            retry,
        ),
    ))
}

pub(super) fn placement_error_message(error: &CallToolResult) -> String {
    error
        .content
        .iter()
        .find_map(|content| match content {
            crate::mcp::protocol::ToolContent::Text { text } => Some(
                serde_json::from_str::<Value>(text)
                    .ok()
                    .and_then(|body| body["message"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| text.clone()),
            ),
            _ => None,
        })
        .unwrap_or_else(|| "field placement could not be verified".to_owned())
}
