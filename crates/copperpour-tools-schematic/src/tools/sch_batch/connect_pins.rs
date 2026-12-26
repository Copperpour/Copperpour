//! Pin-to-pin batch routing: `batch_connect_pins` and `connect_passthrough`.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::PlacedPins;
use crate::tools::get_path;
use crate::tools::opt_str;
use crate::tools::require_array;
use crate::tools::require_f64;
use crate::tools::require_str;
use crate::tools::sch_project_text::{disclose_assumed_ratios, saved_label_ratios};
use crate::tools::sch_wiring::PinRoute;
use crate::tools::sch_wiring::clear_stub_direction;
use crate::tools::sch_wiring::contact_instance_paths;
use crate::tools::sch_wiring::route_between_pins;
use crate::tools::sch_wiring::route_blocked;
use copperpour_schematic_editor as cse;
use copperpour_sexp::parser::parse_sexp;
use copperpour_sexp::schematic::format_net_label;
use copperpour_sexp::writer::write_atomic_if_unchanged;
use serde_json::json;

pub(super) async fn handle_batch_connect_pins(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let connections = match require_array(args, "connections") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };
    let detour = match crate::tools::opt_bool(args, "detour") {
        Ok(value) => value,
        Err(error) => return Ok(error),
    };

    // An unreadable sheet is a typed refusal naming it, not the dispatch
    // fallback `handler_error` an unclassified `?` gets (#1459), through
    // the one shared staged loader, as in `batch_connect_to_net` (#1417).
    let (content, tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refusal),
    };
    let expected = content.clone();
    let placed_pins = PlacedPins::new(&tree);

    // Resolve every endpoint from the initial tree before any wire is
    // inserted -- symbols/lib_symbols never change as wires are added, so
    // this is safe to do up front instead of re-resolving per connection.
    let mut resolved = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for conn in &connections {
        let (Some(ref1), Some(pin1), Some(ref2), Some(pin2)) = (
            conn["ref1"].as_str(),
            conn["pin1"].as_str(),
            conn["ref2"].as_str(),
            conn["pin2"].as_str(),
        ) else {
            errors.push("Missing ref1/pin1/ref2/pin2 in connection spec".into());
            continue;
        };
        match (
            placed_pins.resolve(ref1, pin1),
            placed_pins.resolve(ref2, pin2),
        ) {
            (Ok(a), Ok(b)) => resolved.push((format!("{ref1}.{pin1} -> {ref2}.{pin2}"), a, b)),
            (Err(e), _) | (_, Err(e)) => errors.push(e.describe()),
        }
    }

    // ponytail: re-parses content and rebuilds net graphs per wire; incremental tree
    // edits if batches get huge.
    // A route that would join another net is skipped and reported; the rest
    // still land, as an unresolved pin's do.
    let mut new_content = content;
    let mut staged = tree;
    let mut routes = Vec::new();
    let mut hint = None;
    let mut already_connected = Vec::new();
    let (ratios, text_ratios) = saved_label_ratios(&sch_path);
    let instance_paths = std::cell::OnceCell::new();
    for (pair, from, to) in &resolved {
        match route_between_pins(&new_content, &staged, from, to, detour, ratios, || {
            instance_paths
                .get_or_init(|| contact_instance_paths(&sch_path, &staged))
                .as_deref()
        })? {
            Ok(PinRoute::Drawn(routed)) => {
                staged = parse_sexp(&routed.content)?;
                let mut route = routed.report();
                route["pair"] = json!(pair);
                routes.push(route);
                new_content = routed.content;
            }
            Ok(PinRoute::AlreadyConnected { x, y }) => {
                already_connected.push(json!({"pair": pair, "x": x, "y": y}));
            }
            Err(refusal) => {
                hint = hint.or(refusal.detour_hint());
                errors.push(format!("{pair}: {}", refusal.reasons().join("; ")));
            }
        }
    }

    let connected = routes.len();
    if connected > 0 {
        write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    }

    // A call that connected nothing failed (#1459): carry a typed
    // `plan_blocked` refusal with the per-pair reasons, as
    // `batch_connect_to_net` does — a kindless `isError` reads back as
    // `handler_error`. Partial success (some pairs connected or already
    // connected, others refused) stays a non-error response.
    let is_error = connected == 0 && already_connected.is_empty() && !errors.is_empty();
    let mut body = json!({
        "connected_count": connected,
        "already_connected": already_connected,
        "errors": errors
    });
    if connected > 0 {
        body["routes"] = json!(routes);
        disclose_assumed_ratios(&mut body, &text_ratios);
    }
    if let Some(hint) = hint {
        body["hint"] = json!(hint);
    }
    if is_error {
        body["message"] = json!("batch_connect_pins connected no pin");
        body["error"] = json!(ToolErrorKind::PlanBlocked {
            operation: "batch_connect_pins".into(),
            reasons: errors.clone(),
        });
    }
    let mut result = CallToolResult::json(&body);
    result.is_error = is_error;
    Ok(result)
}

pub(super) async fn handle_connect_passthrough(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let direction = opt_str(args, "direction").unwrap_or("auto");

    // As in `batch_connect_pins` above: an unreadable sheet is the typed
    // refusal from the shared staged loader, not `handler_error` (#1459).
    let (content, tree) = match crate::tools::load_schematic_tree_or_refusal(&sch_path)? {
        Ok(pair) => pair,
        Err(refusal) => return Ok(refusal),
    };
    let outward = crate::tools::pin_outward_at(&tree, x, y);
    let dirs = crate::tools::stub_directions(direction, outward);
    let sch = cse::Schematic::from_source(&sch_path, &content)?;
    let exits = crate::tools::junction_exit_points(&tree);

    // Stub is 2.54mm (2×1.27 grid units)
    let stub = 2.54_f64;
    let dir =
        match clear_stub_direction(&sch, &exits, (x, y), &dirs, stub, "label", &net_name, &[])? {
            Ok(dir) => dir,
            Err(reasons) => return Ok(route_blocked("connect_passthrough", reasons)),
        };
    let (wire_end_x, wire_end_y) = dir.end((x, y), stub);

    let label_sexp = format_net_label(&net_name, wire_end_x, wire_end_y, dir.label_rotation);

    let expected = content.clone();
    // The stub gets the dots a new wire calls for, as one drawn with add_wire does (#137).
    let with_stub =
        crate::tools::sch_wiring::insert_wire_with_junctions(content, x, y, wire_end_x, wire_end_y);
    // Wires and labels are element class 2; symbol instances MUST come last.
    let new_content = crate::tools::sch_wiring::insert_before_close(&with_stub, &label_sexp);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    Ok(CallToolResult::json(&json!({
        "net": net_name,
        "stub_root": { "x": x, "y": y },
        "label_position": { "x": wire_end_x, "y": wire_end_y },
        "direction": dir.name,
        "label_rotation": dir.label_rotation
    })))
}
