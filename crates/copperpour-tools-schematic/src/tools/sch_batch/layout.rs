//! Read-only views: `get_schematic_layout` and the wire/component
//! connection validators.

use crate::mcp::protocol::CallToolResult;
use crate::tools::get_path;
use crate::tools::invalid_arg;
use crate::tools::sch_connectivity::COINCIDENT_TOLERANCE;
use crate::tools::sch_connectivity::ConnectivityIndex;
use copperpour_sexp::schematic::SymbolBounds;
use copperpour_sexp::schematic::extract_all_net_labels;
use copperpour_sexp::schematic::extract_buses;
use copperpour_sexp::schematic::extract_labels;
use copperpour_sexp::schematic::extract_symbol_instances;
use copperpour_sexp::schematic::extract_wires;
use copperpour_sexp::schematic::find_lib_symbol;
use copperpour_sexp::schematic::read_schematic;
use copperpour_sexp::schematic::symbol_bounds_for_instance;
use copperpour_sexp::text_bounds::free_note_bounds;
use serde_json::Value;
use serde_json::json;
use std::collections::HashSet;

pub(super) async fn handle_get_layout(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let include_wires = args["include_wires"].as_bool().unwrap_or(true);
    let include_labels = args["include_labels"].as_bool().unwrap_or(true);
    let include_notes = match args.get("include_notes") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(_) => return Ok(invalid_arg("include_notes", "must be a boolean")),
    };

    let (_, tree) = read_schematic(&sch_path)?;
    let instances = extract_symbol_instances(&tree);

    let lib_symbols = tree
        .find("lib_symbols")
        .map(|node| node.find_all("symbol"))
        .unwrap_or_default();
    let placements = instances
        .iter()
        .map(|instance| {
            let bounds = find_lib_symbol(&lib_symbols, instance)
                .and_then(|symbol| symbol_bounds_for_instance(symbol, instance));
            (instance, bounds)
        })
        .collect::<Vec<_>>();
    let bounds_json = |bounds: SymbolBounds| {
        json!({
            "x_min": bounds.min_x,
            "y_min": bounds.min_y,
            "x_max": bounds.max_x,
            "y_max": bounds.max_y,
            "width": bounds.width(),
            "height": bounds.height()
        })
    };
    let components: Vec<serde_json::Value> = placements
        .iter()
        .map(|(instance, bounds)| {
            json!({
                "reference": instance.reference,
                "value": instance.value,
                "lib_id": instance.lib_id,
                "unit": instance.unit,
                "x": instance.x, "y": instance.y,
                "rotation": instance.rotation,
                "mirror_x": instance.mirror_x,
                "mirror_y": instance.mirror_y,
                "bounds": bounds.map(&bounds_json)
            })
        })
        .collect();

    // Enclose actual placed graphics and pin extents. If a library definition
    // is missing, preserve the old origin coverage for that one instance and
    // report the unresolved reference instead of silently understating it.
    let mut overall: Option<SymbolBounds> = None;
    let mut unresolved_bounds = Vec::new();
    for (instance, bounds) in &placements {
        let bounds = bounds.unwrap_or_else(|| {
            unresolved_bounds.push(instance.reference.clone());
            SymbolBounds {
                min_x: instance.x,
                min_y: instance.y,
                max_x: instance.x,
                max_y: instance.y,
            }
        });
        match &mut overall {
            Some(overall) => {
                overall.min_x = overall.min_x.min(bounds.min_x);
                overall.min_y = overall.min_y.min(bounds.min_y);
                overall.max_x = overall.max_x.max(bounds.max_x);
                overall.max_y = overall.max_y.max(bounds.max_y);
            }
            None => overall = Some(bounds),
        }
    }
    let bbox = overall.map_or_else(
        || json!({ "x_min": 0, "y_min": 0, "x_max": 0, "y_max": 0, "width": 0, "height": 0 }),
        bounds_json,
    );

    let mut result = json!({
        "component_count": components.len(),
        "components": components,
        "bounding_box": bbox,
        "bounds_resolved": placements.len() - unresolved_bounds.len(),
        "bounds_unresolved": unresolved_bounds
    });

    if include_wires {
        let wires = extract_wires(&tree);
        let wire_data: Vec<serde_json::Value> = wires
            .iter()
            .map(|w| json!({ "x1": w.x1, "y1": w.y1, "x2": w.x2, "y2": w.y2, "uuid": w.uuid }))
            .collect();
        result["wire_count"] = json!(wire_data.len());
        result["wires"] = json!(wire_data);
    }

    if include_labels {
        let labels = extract_labels(&tree);
        let label_data: Vec<serde_json::Value> = labels
            .iter()
            .map(|l| json!({ "net": l.net, "type": format!("{:?}", l.kind), "x": l.x, "y": l.y }))
            .collect();
        result["label_count"] = json!(label_data.len());
        result["labels"] = json!(label_data);
    }

    if include_notes {
        let notes: Vec<_> = tree
            .children()
            .unwrap_or_default()
            .iter()
            .filter(|note| matches!(note.head(), Some("text" | "text_box")))
            .map(|note| {
                let (bounds, status, reason) = match free_note_bounds(note) {
                    Ok(Some(bounds)) => (Some(bounds_json(bounds)), "measured", None),
                    Ok(None) => (None, "no_ink", None),
                    Err(reason) => (None, "unmeasured", Some(reason)),
                };
                json!({
                    "uuid": note.find_str("uuid"),
                    "kind": note.head(),
                    "bounds": bounds,
                    "status": status,
                    "reason": reason
                })
            })
            .collect();
        result["note_count"] = json!(notes.len());
        result["notes"] = json!(notes);
    }

    Ok(CallToolResult::json(&result))
}

pub(super) async fn handle_validate_wire_connections(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let tol = args["tolerance"].as_f64().unwrap_or(0.01);

    let (_, tree) = read_schematic(&sch_path)?;
    let wires = extract_wires(&tree);
    let buses = extract_buses(&tree);
    let labels = extract_all_net_labels(&tree);
    let index = ConnectivityIndex::build(&tree, &wires, &buses, &labels, tol);

    let floating: Vec<serde_json::Value> = index
        .floating_wire_ends()
        .into_iter()
        .map(|(x, y, wire_uuid)| json!({ "x": x, "y": y, "wire_uuid": wire_uuid }))
        .collect();

    Ok(CallToolResult::json(&json!({
        "valid": floating.is_empty(),
        "floating_count": floating.len(),
        "floating_endpoints": floating
    })))
}

pub(super) async fn handle_validate_component_connections(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let filter_refs: HashSet<String> = args["references"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let ignore_power_pins = args["ignore_power_pins"].as_bool().unwrap_or(false);
    let (_, tree) = read_schematic(&sch_path)?;
    let wires = extract_wires(&tree);
    let buses = extract_buses(&tree);
    let labels = extract_all_net_labels(&tree);
    let index = ConnectivityIndex::build(&tree, &wires, &buses, &labels, COINCIDENT_TOLERANCE);

    let mut unconnected: Vec<serde_json::Value> = Vec::new();

    for placed in index.placed_pins() {
        if !filter_refs.is_empty() && !filter_refs.contains(&placed.reference) {
            continue;
        }
        let (px, py) = placed.at;

        // A library-declared no-connect pin is intentional by definition and
        // does not need a placed X marker (#267).
        if placed.pin.electrical_type == "no_connect" {
            continue;
        }
        if ignore_power_pins
            && matches!(
                placed.pin.electrical_type.as_str(),
                "power_in" | "power_out"
            )
        {
            continue;
        }

        // Skip intentional no-connects.
        if index.has_no_connect(px, py) {
            continue;
        }

        if !index.attaches_pin(px, py) {
            unconnected.push(json!({
                "reference": placed.reference,
                "value": placed.value,
                "pin": placed.pin.number,
                "pin_name": placed.pin.name,
                "pin_type": placed.pin.electrical_type,
                "x": px,
                "y": py
            }));
        }
    }

    Ok(CallToolResult::json(&json!({
        "valid": unconnected.is_empty(),
        "unconnected_count": unconnected.len(),
        "unconnected_pins": unconnected
    })))
}
