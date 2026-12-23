//! No-connect markers: add, batch-add, delete, batch-delete.

use super::common::invalid_field;
use super::common::stale_item;
use super::pin_contact::truncate_symbol_angles;
use super::routing::unreadable_placement;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::sch_analysis::ORPHAN_TOLERANCE;
use crate::tools::sch_components::malformed_schematic_error;
use crate::tools::sch_connectivity::{ConnectivityIndex, PlacedPin, coincident};
use crate::tools::{
    PlacedPins, ToolContext, get_path, load_schematic_or_refusal, placed_pins_or_unresolved,
    replace_if_unchanged, require_array, require_f64, unresolved_symbols_reason,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    parser::parse_sexp,
    schematic::{extract_all_net_labels, extract_buses, extract_wires},
    writer::{
        SexpEdit, apply_edits, find_balanced_block, find_block_starts,
        find_block_with_leading_whitespace, read_consistent, write_atomic_if_unchanged,
    },
};
use serde_json::json;

pub(super) async fn handle_add_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let mut sch = cse::Schematic::load(&sch_path)?;
    sch.add_no_connect(x, y);
    sch.overwrite()?;
    Ok(CallToolResult::json(
        &json!({ "added_no_connect": { "x": x, "y": y } }),
    ))
}

pub(super) async fn handle_batch_add_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    if !args["pins"].is_null() {
        return flag_pins(args, &sch_path);
    }
    let positions = match require_array(args, "positions") {
        Ok(a) => a,
        Err(e) => return Ok(e),
    };

    let mut sch = cse::Schematic::load(&sch_path)?;
    let (added, errors) = flag_positions(&mut sch, positions);
    sch.overwrite()?;

    Ok(CallToolResult::json(&json!({
        "added_count": added.len(),
        "added": added,
        "errors": errors
    })))
}

fn flag_positions(
    sch: &mut cse::Schematic,
    positions: &[serde_json::Value],
) -> (Vec<serde_json::Value>, Vec<String>) {
    let mut added = Vec::new();
    let mut errors = Vec::new();
    for (i, p) in positions.iter().enumerate() {
        match (p["x"].as_f64(), p["y"].as_f64()) {
            (Some(x), Some(y)) => {
                sch.add_no_connect(x, y);
                added.push(json!({ "x": x, "y": y }));
            }
            _ => errors.push(format!("Position {i}: needs numeric x and y")),
        }
    }
    (added, errors)
}

const OPERATION: &str = "batch_add_no_connect";

fn no_pin_flagged(reasons: Vec<String>) -> CallToolResult {
    let message = format!("{OPERATION} flagged no pin: {}", reasons.join("; "));
    let operation = OPERATION.into();
    CallToolResult::error_kind(ToolErrorKind::PlanBlocked { operation, reasons }, message)
}

/// `batch_add_no_connect` with `pins`: flag the named pins, or every pin of a
/// part that nothing is attached to.
fn flag_pins(
    args: &serde_json::Value,
    sch_path: &std::path::Path,
) -> anyhow::Result<CallToolResult> {
    let entries = match require_array(args, "pins") {
        Ok(a) => a,
        Err(e) => return Ok(e),
    };
    let positions = match &args["positions"] {
        serde_json::Value::Null => &[][..],
        _ => match require_array(args, "positions") {
            Ok(a) => a,
            Err(e) => return Ok(e),
        },
    };
    let (source, mut tree, mut sch) = match load_schematic_or_refusal(sch_path)? {
        Ok(loaded) => loaded,
        Err(refusal) => return Ok(refusal),
    };
    // A symbol whose pins are unknown could be what a bare pin touches.
    if let Err(unresolved) = placed_pins_or_unresolved(&tree) {
        return Ok(malformed_schematic_error(
            sch_path,
            unresolved_symbols_reason("tell which pins are unconnected", &unresolved),
        ));
    }
    if let Some(refusal) = unreadable_placement(&tree) {
        return Ok(no_pin_flagged(refusal.reasons()));
    }
    truncate_symbol_angles(&mut tree);
    let (wires, buses) = (extract_wires(&tree), extract_buses(&tree));
    let labels = extract_all_net_labels(&tree);
    let index = ConnectivityIndex::build(&tree, &wires, &buses, &labels, ORPHAN_TOLERANCE);
    // KiCad joins a hidden power input to the net of its name with nothing drawn.
    let connected = |placed: &PlacedPin| {
        index.attaches_pin(placed.at.0, placed.at.1)
            || (placed.pin.hidden && placed.pin.electrical_type == "power_in")
    };

    let (mut added, mut errors) = flag_positions(&mut sch, positions);
    let (mut skipped, mut already_present) = (Vec::new(), 0);
    let named = PlacedPins::new(&tree);
    for (i, entry) in entries.iter().enumerate() {
        let (reference, number) = match pin_entry(entry) {
            Ok(entry) => entry,
            Err(reason) => {
                errors.push(format!("pins[{i}]: {reason}"));
                continue;
            }
        };
        let targets: Vec<&PlacedPin> = match number {
            Some(number) => {
                if let Err(refusal) = named.resolve(reference, number) {
                    errors.push(refusal.describe());
                    continue;
                }
                let pin = index
                    .placed_pins()
                    .iter()
                    .find(|placed| placed.reference == reference && placed.pin.number == number);
                if pin.is_some_and(connected) {
                    errors.push(format!("{reference} pin {number}: already connected"));
                    continue;
                }
                pin.into_iter().collect()
            }
            None => {
                let part: Vec<_> = index
                    .placed_pins()
                    .iter()
                    .filter(|placed| placed.reference == reference)
                    .collect();
                if part.is_empty() {
                    errors.push(format!("{reference}: no placed pin has this reference"));
                    continue;
                }
                if part.iter().any(|a| {
                    part.iter()
                        .any(|b| a.symbol_index != b.symbol_index && a.unit == b.unit)
                }) {
                    errors.push(format!(
                        "{reference}: more than one placed part has this reference"
                    ));
                    continue;
                }
                part.into_iter()
                    .filter(|placed| placed.pin.electrical_type != "no_connect")
                    .filter(|placed| !connected(placed))
                    .collect()
            }
        };
        for placed in targets {
            let (x, y) = placed.at;
            let mut item = json!({
                "reference": reference, "pin_number": placed.pin.number, "x": x, "y": y
            });
            if sch
                .no_connects
                .iter()
                .any(|flag| coincident((flag.x, flag.y), (x, y)))
            {
                already_present += 1;
                continue;
            }
            // A flag on an unwired power pin silences the ERC errors for a missing
            // supply. A pin on a wire with no dot is unconnected to KiCad 10, where
            // a flag silences that error, and connected to KiCad 11.
            let reason = match placed.pin.electrical_type.as_str() {
                _ if number.is_some() => None,
                "power_in" | "power_out" => Some("unwired power pin"),
                _ if index.on_wire(x, y) => Some("on a wire with no junction dot"),
                _ => None,
            };
            if let Some(reason) = reason {
                item["reason"] = json!(reason);
                skipped.push(item);
                continue;
            }
            sch.add_no_connect(x, y);
            added.push(item);
        }
    }

    let nothing_done = added.is_empty() && already_present == 0 && skipped.is_empty();
    if nothing_done && !errors.is_empty() {
        return Ok(no_pin_flagged(errors));
    }
    if !added.is_empty() {
        let refusal =
            replace_if_unchanged(sch_path, "schematic", OPERATION, &source, sch.to_source())?;
        if let Some(refusal) = refusal {
            return Ok(refusal);
        }
    }
    Ok(CallToolResult::json(&json!({
        "added_count": added.len(),
        "added": added,
        "already_present": already_present,
        "skipped": skipped,
        "errors": errors
    })))
}

/// The reference and pin number a `pins` entry gives. A misspelled or non-string
/// `pin_number` is refused: read as left out, it would flag the whole part.
fn pin_entry(entry: &serde_json::Value) -> Result<(&str, Option<&str>), String> {
    let known = |key: &String| ["reference", "pin_number"].contains(&key.as_str());
    if let Some(key) = entry
        .as_object()
        .and_then(|fields| fields.keys().find(|key| !known(key)))
    {
        return Err(format!("unknown field '{key}'"));
    }
    let reference = entry["reference"].as_str().ok_or("needs a reference")?;
    match entry.get("pin_number") {
        None => Ok((reference, None)),
        Some(number) => match number.as_str() {
            Some(number) => Ok((reference, Some(number))),
            None => Err("pin_number must be a string".into()),
        },
    }
}

pub(super) async fn handle_delete_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let Some((del_start, del_end)) = find_no_connect_block_at(&content, x, y) else {
        return Ok(stale_item(
            format!("no_connect at ({x}, {y})"),
            "No-connect not found at that position",
        ));
    };
    let new_content = apply_edits(content, vec![SexpEdit::delete(del_start, del_end)]);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::text("No-connect deleted."))
}

/// Byte range of the `(no_connect …)` block whose `(at …)` is `(x, y)`.
///
/// The previous implementation searched for the literal
/// `"(no_connect (at {x} {y})"`. No-connect blocks are never written on one
/// line — this crate's writer takes the multi-line branch for any node with
/// list children, and eeschema does the same with tabs — so that string never
/// matched anything and both delete tools were inert (#114). Same failure
/// class as the wire deletion in #64; this reuses the #69 block machinery the
/// wire path already uses, including its coordinate tolerance.
pub(super) fn find_no_connect_block_at(content: &str, x: f64, y: f64) -> Option<(usize, usize)> {
    const TOLERANCE: f64 = 1e-6;
    let same = |a: f64, b: f64| (a - b).abs() <= TOLERANCE;

    for start in find_block_starts(content, "no_connect") {
        let Some((block_start, block_end)) = find_balanced_block(content, start) else {
            continue;
        };
        let Ok(node) = parse_sexp(&content[block_start..block_end]) else {
            continue;
        };
        let Some(at) = node.find("at") else { continue };
        let (Some(bx), Some(by)) = (at.get_f64(1), at.get_f64(2)) else {
            continue;
        };
        if same(bx, x) && same(by, y) {
            return find_block_with_leading_whitespace(content, block_start);
        }
    }
    None
}

pub(super) async fn handle_batch_delete_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let positions = match require_array(args, "positions") {
        Ok(a) => a.clone(),
        Err(e) => return Ok(e),
    };

    // One read, collect every range, one write — matching batch_delete_wire.
    // The old loop delegated to the single-item handler and counted `.is_ok()`,
    // but that handler returns `Ok(CallToolResult::error(..))` when nothing
    // matches, so every failure counted as a success and the tool reported
    // deletions it had not made (#114).
    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut malformed = None;
    for (i, pos) in positions.iter().enumerate() {
        let (Some(x), Some(y)) = (pos["x"].as_f64(), pos["y"].as_f64()) else {
            errors.push(format!("Position {pos} needs numeric x and y"));
            malformed.get_or_insert(i);
            continue;
        };
        match find_no_connect_block_at(&content, x, y) {
            Some(range) => ranges.push(range),
            None => errors.push(format!("No no-connect at ({x}, {y})")),
        }
    }
    ranges.sort_unstable();
    ranges.dedup();
    let deleted = ranges.len();

    if deleted == 0 && !positions.is_empty() {
        let message = format!("No no-connects deleted: {}", errors.join("; "));
        // A bad item is the caller's to fix before any marker is missing.
        return Ok(match malformed {
            Some(i) => invalid_field(&format!("positions[{i}]"), "needs numeric x and y", message),
            None => stale_item("positions", message),
        });
    }

    let edits: Vec<SexpEdit> = ranges
        .into_iter()
        .map(|(s, e)| SexpEdit::delete(s, e))
        .collect();
    let content = apply_edits(content, edits);
    write_atomic_if_unchanged(&sch_path, &expected, &content)?;
    Ok(CallToolResult::json(&json!({
        "deleted": deleted,
        "errors": errors
    })))
}

#[cfg(test)]
mod batch_no_connect_tests;
#[cfg(test)]
mod flag_pins_tests;
#[cfg(test)]
mod no_connect_delete_tests;
