//! `batch_place_components`: batch component placement with readback, plus
//! the shared placement/JSON error-text helpers.

use crate::mcp::protocol::CallToolResult;
use crate::tools::get_path;
use crate::tools::invalid_arg;
use crate::tools::opt_f64;
use crate::tools::opt_u32;
use crate::tools::require_array;
use crate::tools::sch_annotate::{format_designator, parse_designator};
use crate::tools::sch_components::place_one_component;
use crate::tools::sch_components::placed_component_readback;
use crate::tools::sch_connectivity::{newly_merged_nets, report_joined_pins};
use crate::tools::sch_project_text::{disclose_assumed_ratios, saved_label_ratios};
use copperpour_sexp::SexpNode;
use copperpour_sexp::geometry::{points_coincident, round6, snap_point};
use copperpour_sexp::parse_sexp;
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

/// An entry's `repeat`: how many copies it places, and the step between them
/// on the 1.27 mm grid.
struct Repeat {
    count: u32,
    dx: f64,
    dy: f64,
}

impl Repeat {
    fn of_entry(entry: &Value) -> Result<Self, CallToolResult> {
        let repeat = &entry["repeat"];
        if repeat.is_null() {
            return Ok(Self {
                count: 1,
                dx: 0.0,
                dy: 0.0,
            });
        }
        let count = opt_u32(repeat, "count")?.unwrap_or(1);
        // Snapping the step, not each copy, keeps the pitch even.
        let (dx, dy) = snap_point(
            opt_f64(repeat, "dx").unwrap_or(0.0),
            opt_f64(repeat, "dy").unwrap_or(0.0),
            1.27,
        );
        if dx == 0.0 && dy == 0.0 {
            return Err(invalid_arg(
                "repeat",
                "dx and dy both snap to 0 on the 1.27 mm grid, which would stack the copies; \
                 give a step of at least 1.27 mm on one axis",
            ));
        }
        Ok(Self { count, dx, dy })
    }

    /// `reference` for copy `copy`: a numbered one counts up from the first.
    fn reference(reference: &str, copy: u32) -> String {
        let designator = parse_designator(reference);
        match designator.number {
            Some(number) if copy > 0 => {
                format_designator(&designator.prefix, number.saturating_add(copy))
            }
            _ => reference.to_owned(),
        }
    }
}

fn unreadable_pins(reason: String) -> CallToolResult {
    let message = format!("the placed symbol's pins could not be read: {reason}");
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: "batch_place_components".to_owned(),
            reasons: vec![reason],
        },
        message,
    )
}

/// Where the tip of pin `pin_number` of the placed symbol `uuid` lies.
fn placed_pin_tip(
    tree: &SexpNode,
    uuid: &str,
    pin_number: &str,
) -> Result<(f64, f64), CallToolResult> {
    let Some((symbol, pins)) = crate::tools::drawn_symbol_pin_inventory(tree)
        .into_iter()
        .flatten()
        .find(|(symbol, _)| symbol.uuid.as_deref() == Some(uuid))
    else {
        return Err(unreadable_pins(
            crate::tools::UNRESOLVED_PIN_GEOMETRY.to_owned(),
        ));
    };
    let mut tips: Vec<(f64, f64)> = Vec::new();
    for (pin, transform) in pins.iter().filter(|(pin, _)| pin.number == pin_number) {
        let tip = crate::tools::sch_connectivity::schematic_pin_endpoint(pin, *transform);
        // Stacked pins that share a number are one connection point.
        if !tips
            .iter()
            .any(|seen| points_coincident(seen.0, seen.1, tip.0, tip.1, 1e-6))
        {
            tips.push(tip);
        }
    }
    match tips.as_slice() {
        [tip] => Ok(*tip),
        [] => Err(invalid_arg(
            "anchor_pin",
            format!(
                "'{pin_number}' is not a pin of {} unit {}, which has {}",
                symbol.lib_id,
                symbol.unit,
                crate::tools::join_bounded(&pins, 12, |(pin, _)| format!("'{}'", pin.number)),
            ),
        )),
        several => Err(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::AmbiguousTarget {
                target: "anchor_pin".to_owned(),
                candidates: several
                    .iter()
                    .map(|(x, y)| format!("({}, {})", round6(x - symbol.x), round6(y - symbol.y)))
                    .collect(),
            },
            format!(
                "{} unit {} has pin '{pin_number}' at {} positions; anchor on a pin number it \
                 has once",
                symbol.lib_id,
                symbol.unit,
                several.len()
            ),
        )),
    }
}

pub async fn handle_batch_place_components<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    ctx: &crate::tools::ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let verbose = crate::tools::sch_components::wants_verbose(args);
    let components = match require_array(args, "components") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };

    let (before_source, tree, mut sch) = match crate::tools::load_schematic_or_refusal(&sch_path)? {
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
    let src = match crate::tools::library::KiCadSymbolSource::for_placement(&sch_path, ctx) {
        Ok(source) => source,
        Err(error) => return Ok(error.into_tool_result()),
    };

    let mut placements = Vec::new();
    let mut autoplace_uuids = Vec::new();
    // The catalog's report on each placement's LCSC number, in step with
    // `placements`.
    let mut lcsc_catalogs = Vec::new();
    let catalog = ctx.placement_catalog(args);
    // Each placement's `anchor_pin`, in step with `placements`.
    let mut anchors: Vec<Option<&str>> = Vec::new();
    // Symbols asked for: a repeated entry counts once per copy.
    let mut requested = 0;
    let mut errors: Vec<String> = Vec::new();
    let mut failures: Vec<Value> = Vec::new();
    let mut in_use = crate::tools::sch_annotate::DesignatorsInUse::new(
        &sch_path,
        &context.project_name,
        "batch_place_components",
        "reference",
    );

    for (index, comp) in components.iter().enumerate() {
        let repeat = Repeat::of_entry(comp);
        requested += repeat.as_ref().map_or(1, |repeat| repeat.count as usize);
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

        let anchor_pin = comp["anchor_pin"].as_str();
        let placed_before = sch.symbols.len();
        let mut place_entry = |repeat: &Repeat| {
            let (first_x, first_y) = snap_point(x, y, 1.27);
            // From a symbol's origin to its anchor pin, the same for every copy.
            let mut pin_offset = None;
            let mut copies = Vec::new();
            for copy in 0..repeat.count {
                let (x, y) = snap_point(
                    first_x + f64::from(copy) * repeat.dx,
                    first_y + f64::from(copy) * repeat.dy,
                    1.27,
                );
                let reference = reference.map(|reference| Repeat::reference(reference, copy));
                let placed = place_one_component(
                    &mut sch,
                    &context.instance_paths,
                    &context.project_name,
                    lib_id,
                    x,
                    y,
                    comp.get("rotation"),
                    mirror,
                    reference.as_deref(),
                    value,
                    footprint,
                    unit,
                    &src,
                    extras.clone(),
                    &mut in_use,
                    "batch_place_components",
                )?;
                let mut origin = (x, y);
                if let Some(pin) = anchor_pin {
                    let (dx, dy) = match pin_offset {
                        Some(offset) => offset,
                        None => {
                            let tree = parse_sexp(&sch.to_source())
                                .map_err(|error| unreadable_pins(error.to_string()))?;
                            let tip = placed_pin_tip(&tree, &placed.uuid, pin)?;
                            *pin_offset.insert((tip.0 - x, tip.1 - y))
                        }
                    };
                    origin = (round6(x - dx), round6(y - dy));
                    if let Some(symbol) = sch
                        .symbols
                        .iter_mut()
                        .find(|symbol| symbol.uuid == placed.uuid)
                    {
                        symbol.move_to(origin.0, origin.1);
                    }
                }
                copies.push((placed, origin));
            }
            Ok(copies)
        };

        match repeat
            .as_ref()
            .map_err(Clone::clone)
            .and_then(&mut place_entry)
        {
            Ok(copies) => {
                for (placed, (expected_x, expected_y)) in copies {
                    if autoplace {
                        autoplace_uuids.push(placed.uuid.clone());
                    }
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
                    anchors.push(anchor_pin);
                }
            }
            Err(error) => {
                let kind = crate::mcp::error::extract_error_kind(&error)
                    .unwrap_or_else(|| "placement_failed".to_string());
                let mut message = if kind == "plan_blocked" {
                    placement_error_message(&error)
                } else {
                    error_text(&error)
                };
                // All or nothing: a retry of the entry repeats every copy.
                let mut kept = 0;
                sch.symbols.retain(|_| {
                    kept += 1;
                    kept <= placed_before
                });
                if let Ok(Repeat { count, .. }) = repeat
                    && count > 1
                {
                    message += &format!(" None of this entry's {count} copies was placed.");
                }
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
    let mut merged_nets = Vec::new();
    let mut field_readback = None;
    let mut text_ratios = Value::Null;
    if !placements.is_empty() {
        let candidate = sch.to_source();
        let (candidate, added, pruned) =
            crate::tools::sch_wiring::reconcile_junctions_for_placement(&before_source, candidate);
        let (ratios, report) = saved_label_ratios(&sch_path);
        text_ratios = report;
        let (candidate, fields) = crate::tools::sch_field_autoplace::autoplace_authoring(
            &before_source,
            candidate,
            &autoplace_uuids,
            ratios,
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
                    requested,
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
                    requested,
                    0,
                    requested,
                    Some(crate::outcome::inspect_before_retry()),
                ),
            ));
        }
        let (saved, saved_tree, committed) =
            match crate::tools::sch_components::load_committed_placement(&sch_path) {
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
                            requested,
                            0,
                            requested,
                            Some(crate::outcome::inspect_before_retry()),
                        ),
                    ));
                }
            };
        for ((placement, lcsc_catalog), anchor_pin) in
            placements.iter().zip(&lcsc_catalogs).zip(&anchors)
        {
            let observed = placed_component_readback(&sch_path, &committed, placement, &context)
                .and_then(|result| {
                    let anchor = anchor_pin
                        .map(|pin| {
                            let uuid = result["uuid"].as_str().unwrap_or_default();
                            placed_pin_tip(&saved_tree, uuid, pin)
                                .map(|(x, y)| json!({"pin_number": pin, "x": x, "y": y}))
                        })
                        .transpose()?;
                    Ok((result, anchor))
                });
            match observed {
                Ok((mut result, anchor)) => {
                    if !verbose {
                        result = crate::tools::sch_components::compact_placement(&result);
                    }
                    if let Some(report) = lcsc_catalog {
                        result["lcsc_catalog"] = report.clone();
                    }
                    if let Some(anchor) = anchor {
                        result["anchor_pin"] = anchor;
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
                            requested,
                            placed.len(),
                            requested.saturating_sub(placed.len()),
                            Some(crate::outcome::inspect_before_retry()),
                        ),
                    ));
                }
            }
        }
        report_joined_pins(&saved_tree, &sch_path, &mut placed);
        merged_nets = newly_merged_nets(&tree, &saved_tree);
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
    if !merged_nets.is_empty() {
        reply["merged_nets"] = json!(merged_nets);
    }
    if field_readback.is_some() {
        disclose_assumed_ratios(&mut reply, &text_ratios);
    }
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
                    requested,
                    placed.len(),
                    requested - placed.len(),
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
            requested,
            placed.len(),
            requested - placed.len(),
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
