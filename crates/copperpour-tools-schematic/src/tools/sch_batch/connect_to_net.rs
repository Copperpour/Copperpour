//! `batch_connect_to_net`: connect symbol pins to a named net with stub
//! wires and net labels.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::get_path;
use crate::tools::invalid_arg;
use crate::tools::opt_f64;
use crate::tools::opt_str;
use crate::tools::require_array;
use crate::tools::sch_annotate::opt_string;
use crate::tools::sch_connectivity::schematic_point;
use crate::tools::sch_wiring::add_stub_label;
use crate::tools::sch_wiring::add_stub_wire;
use crate::tools::sch_wiring::check_net_label_pin;
use crate::tools::sch_wiring::clear_stub_direction;
use crate::tools::PlacedPins;
use copperpour_schematic_editor as cse;
use copperpour_sexp::geometry::round6;
use copperpour_sexp::schematic::extract_labels;
use copperpour_sexp::schematic::format_net_label;
use copperpour_sexp::writer::write_atomic_if_unchanged;
use serde_json::json;
use std::collections::HashSet;

/// The net a `batch_connect_to_net` call names: `net_name`, or `net` as
/// `connect_to_net` spells it. Both may be given only when they agree.
fn batch_net_name(args: &serde_json::Value) -> Result<String, CallToolResult> {
    match (opt_string(args, "net_name")?, opt_string(args, "net")?) {
        (Some(a), Some(b)) if a != b => Err(invalid_arg(
            "net",
            "conflicts with 'net_name'; give one, or the same value in both",
        )),
        (Some(name), _) | (None, Some(name)) => Ok(name),
        (None, None) => Err(invalid_arg(
            "net_name",
            "missing; give 'net_name' or its alias 'net'",
        )),
    }
}

pub(crate) async fn handle_batch_connect_to_net(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net_name = match batch_net_name(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let pins = match require_array(args, "pins") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };
    // Defaults are the batch tool's own output from before these options:
    // a local label on the pin endpoint and no wire (#701).
    let direction = opt_str(args, "direction").unwrap_or("auto");
    let stub_length = opt_f64(args, "stub_length").unwrap_or(0.0);
    let label_type = opt_str(args, "label_type").unwrap_or("net_label");
    // Plain labels on the pin keep the string splice; anything else goes
    // through the editor model connect_to_net uses.
    let is_splice = stub_length == 0.0 && label_type == "net_label";
    let is_legacy_placement = is_splice && direction == "auto";

    // A sheet that cannot be found or read is a typed refusal naming it,
    // not the dispatch fallback `handler_error` an unclassified `?` gets
    // (#1417), through the one shared staged loader
    // (`load_schematic_tree_or_refusal`): a lock-stage failure propagates
    // as `Err` there, never as a missing sheet, because the lock root can
    // fail with ENOENT for a sheet that exists.
    let (content, tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refusal),
    };
    let placed_pins = PlacedPins::new(&tree);
    let mut sch = if is_splice {
        None
    } else {
        Some(cse::Schematic::from_source(&sch_path, content.clone())?)
    };
    // Only a stub wire can pass over a pin mid-segment or meet other exits.
    let exit_points = if stub_length > 0.0 {
        crate::tools::junction_exit_points(&tree)
    } else {
        Vec::new()
    };
    let mut blocked_anchors = Vec::new();
    let placements: Vec<_> = pins
        .iter()
        .map(|spec| {
            let reference = spec["reference"]
                .as_str()
                .ok_or("Missing 'reference' in pin spec")?;
            let pin_number = spec["pin_number"]
                .as_str()
                .ok_or("Missing 'pin_number' in pin spec")?;
            let pin = placed_pins
                .resolve(reference, pin_number)
                .map_err(|refusal| refusal.describe())?;
            if let Err(reason) = check_net_label_pin(reference, &pin) {
                blocked_anchors.push(reason.clone());
                return Err(reason);
            }
            Ok::<_, String>((reference, pin_number, pin))
        })
        .collect();
    // A stub may end on another requested pin (#117), but not on an anchor
    // that was refused and will not receive a label.
    let requested: Vec<(f64, f64)> = placements
        .iter()
        .filter(|_| stub_length > 0.0)
        .filter_map(|placement| placement.as_ref().ok().map(|(_, _, pin)| pin.endpoint()))
        .collect();
    let mut is_changed = false;

    let mut inserts = String::new();
    let mut added: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    // Label positions already carrying this net, so a second never lands on
    // the first. Seeded from the file, extended as we go.
    let mut labelled: HashSet<_> = extract_labels(&tree)
        .iter()
        .filter(|l| l.net == net_name)
        .map(|l| schematic_point(l.x, l.y))
        .collect();

    for placement in placements {
        let (reference, pin_number, pin) = match placement {
            Ok(placement) => placement,
            Err(reason) => {
                errors.push(reason);
                continue;
            }
        };
        let (px, py) = pin.endpoint();
        // `auto` is pin_label_rotation's direction, so the default rotation
        // is unchanged.
        let outward = Some(pin.outward());
        let dir = match sch.as_ref() {
            Some(sch) if stub_length > 0.0 => {
                // ponytail: re-parses the sheet and rebuilds net graphs per pin and
                // direction, as batch_connect_pins does per wire.
                let dirs = crate::tools::stub_directions(direction, outward);
                match clear_stub_direction(
                    sch,
                    &exit_points,
                    (px, py),
                    &dirs,
                    stub_length,
                    label_type,
                    &net_name,
                    &requested,
                )? {
                    Ok(dir) => dir,
                    Err(reasons) => {
                        errors.push(format!("{reference}.{pin_number}: {}", reasons.join("; ")));
                        continue;
                    }
                }
            }
            _ => crate::tools::stub_direction(direction, outward),
        };
        let (lx, ly) = dir.end((px, py), stub_length);
        let rotation = dir.label_rotation;

        // Symbols stack several pins on one endpoint; a label each renders as
        // a smear. They stay connected by that endpoint. Two stubs can also
        // end on one spot, so the label is judged apart from this pin's wire.
        // A nearby legacy label might not touch this pin or stub.
        let needs_label = labelled.insert(schematic_point(round6(lx), round6(ly)));
        let needs_wire = match sch.as_ref() {
            Some(sch) if stub_length > 0.0 => !has_wire(sch, (px, py), (lx, ly)),
            _ => false,
        };
        if needs_wire {
            if let Some(sch) = sch.as_mut() {
                add_stub_wire(sch, &exit_points, (px, py), (lx, ly));
            }
        }
        if needs_label {
            if let Some(sch) = sch.as_mut() {
                add_stub_label(sch, label_type, &net_name, (lx, ly), rotation);
            } else {
                inserts.push_str(&format_net_label(&net_name, lx, ly, rotation));
            }
        }
        let duplicate = !needs_wire && !needs_label;
        is_changed |= !duplicate;
        let mut entry = json!({
            "reference": reference,
            "pin": pin_number,
            "x": px,
            "y": py,
            "rotation": rotation
        });
        if !is_legacy_placement {
            entry["direction"] = json!(dir.name);
            entry["label"] = json!({ "x": lx, "y": ly, "rotation": rotation });
            if needs_wire {
                entry["wire"] = json!({ "x1": px, "y1": py, "x2": lx, "y2": ly });
            }
        }
        if duplicate {
            entry["deduplicated"] = json!(true);
        }
        added.push(entry);
    }

    if is_changed {
        match sch {
            // Revision-checked against `content`: a concurrent edit refuses
            // the write rather than being overwritten.
            Some(sch) => sch.overwrite()?,
            None => {
                let expected = content.clone();
                // Labels are element class 2; symbol instances MUST come last, so a
                // splice at the file's final `)` puts them after the instances and
                // KiCad refuses the whole file (#156, same bug as add_schematic_text).
                let new_content = crate::tools::sch_wiring::insert_before_close(&content, &inserts);
                write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
            }
        }
    }

    let mut body = json!({
        "net": net_name,
        "added": added,
        "added_count": added.len(),
        "errors": errors
    });
    if !is_legacy_placement {
        body["stub_length"] = json!(stub_length);
        body["label_type"] = json!(label_type);
    }
    // As batch_connect_pins: a call that connected nothing failed (#117).
    // The refusal carries its kind for every all-fail reason — stale or
    // ambiguous pins, blocked anchors, blocked stubs — not only blocked
    // anchors: a kindless `isError` reads back as `handler_error` (#1417).
    // `errors` keeps one string per pin; `reasons` is the same list, so a
    // caller branching on `error.kind` need not re-derive it.
    let is_error = added.is_empty() && !errors.is_empty();
    if is_error {
        body["message"] = json!(if blocked_anchors.is_empty() {
            "batch_connect_to_net connected no pin"
        } else {
            "batch_connect_to_net did not place a label"
        });
        body["error"] = json!(ToolErrorKind::PlanBlocked {
            operation: "batch_connect_to_net".into(),
            reasons: errors.clone(),
        });
    }
    let mut result = CallToolResult::json(&body);
    result.is_error = is_error;
    Ok(result)
}

/// Whether `sch` already has a wire between `a` and `b`, either way round.
fn has_wire(sch: &cse::Schematic, a: (f64, f64), b: (f64, f64)) -> bool {
    let point = |(x, y)| schematic_point(round6(x), round6(y));
    let at = |p, q| point(p) == point(q);
    sch.wires
        .iter()
        .any(|w| (at(w.start, a) && at(w.end, b)) || (at(w.start, b) && at(w.end, a)))
}
