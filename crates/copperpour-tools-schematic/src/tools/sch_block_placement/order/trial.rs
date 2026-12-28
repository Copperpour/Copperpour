use super::Selection;
use super::drawing::{Boundary, Drawing};
use super::placement::{Placement, translated};
use crate::tools::sch_analysis::added_clearance_findings;
use crate::tools::sch_block_placement::{
    candidate::to_source,
    inventory::Point,
    poses::{MAX_CONNECTOR_RUN, MIN_WIRE, span},
    topology::length,
};
use crate::tools::sch_connectivity::same_schematic_point;
use crate::tools::sch_page_fit::SheetBounds;
use crate::tools::sch_wire_runs::measure_wire_runs;
use crate::tools::sch_wiring::{RouteGuard, draw_route, ordered_route_paths};
use copperpour_sexp::geometry::round6;
use copperpour_sexp::schematic::{SymbolBounds, Wire, extract_junctions, extract_wires};
use copperpour_sexp::{SexpNode, parse_sexp};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn build(
    tree: &SexpNode,
    selection: &Selection<'_>,
    drawing: &Drawing<'_>,
    placement: &Placement,
    page: &SheetBounds,
) -> Result<(SexpNode, Value), String> {
    let replaced: Vec<_> = drawing
        .boundaries
        .iter()
        .filter(|boundary| {
            let edge = boundary.edge;
            placement.offsets[edge.from.node] != (0.0, 0.0)
                || placement.offsets[edge.to.node] != (0.0, 0.0)
                || boundary.length_mm > MAX_CONNECTOR_RUN + 1e-6
        })
        .collect();
    let remove: BTreeSet<_> = replaced
        .iter()
        .flat_map(|boundary| boundary.wires.iter().copied())
        .collect();
    let mut skeleton = tree.clone();
    let SexpNode::List(items) = &mut skeleton else {
        return Err("expected a schematic".into());
    };
    items.retain(|node| !remove.contains(node.find_str("uuid").unwrap_or_default()));
    let mut moved = vec![Vec::new(); selection.nodes.len()];
    for (uuid, owner) in &drawing.owners {
        let offset = placement.offsets[*owner];
        if offset == (0.0, 0.0) {
            continue;
        }
        let node = items
            .iter_mut()
            .find(|node| node.find_str("uuid") == Some(uuid))
            .ok_or_else(|| format!("cannot translate missing item {uuid}"))?;
        translate_item(node, offset)
            .ok_or_else(|| format!("cannot translate {} {uuid}", node.head().unwrap_or("item")))?;
        moved[*owner].push(*uuid);
    }

    let shapes: Vec<_> = skeleton
        .children()
        .into_iter()
        .flatten()
        .filter(|item| {
            matches!(
                item.head(),
                Some("text" | "text_box" | "rectangle" | "polyline" | "arc" | "circle" | "bezier")
            )
        })
        .filter_map(|item| {
            page.item(item, &[])
                .transpose()
                .map(|bounds| bounds.map(|bounds| (item, bounds)))
        })
        .collect::<Result<_, _>>()
        .map_err(|why| why.to_owned())?;
    let mut candidate = skeleton.clone();
    let mut routes = Vec::new();
    for boundary in replaced {
        let edge = boundary.edge;
        let [a, b] = [
            translated(boundary.ends[0], placement.offsets[edge.from.node]),
            translated(boundary.ends[1], placement.offsets[edge.to.node]),
        ];
        let name = edge.name(selection);
        let distance = span(a, b);
        if distance > MAX_CONNECTOR_RUN + 1e-6 {
            let locked: Vec<_> = [edge.from.node, edge.to.node]
                .into_iter()
                .filter(|&node| selection.nodes[node].locked)
                .map(|node| selection.nodes[node].reference)
                .collect();
            let lock = if locked.is_empty() {
                String::new()
            } else {
                format!("; locked {}", locked.join(", "))
            };
            return Err(format!(
                "{name} needs {distance:.2} mm (limit {MAX_CONNECTOR_RUN:.2} mm){lock}"
            ));
        }
        let (routed, segments, drawn_mm) = route(&candidate, page, boundary, a, b, &shapes)
            .map_err(|why| format!("{name}: {why}"))?;
        let prior_dots = extract_junctions(&candidate);
        let new_dots: Vec<_> = extract_junctions(&routed)
            .into_iter()
            .filter(|point| !prior_dots.contains(point))
            .collect();
        candidate = routed;
        routes.push(json!({
            "from_symbol": selection.nodes[edge.from.node].id,
            "to_symbol": selection.nodes[edge.to.node].id,
            "feedback": edge.feedback,
            "replace_wire_uuids": boundary.wires,
            "attachments": boundary.attachments,
            "segments_mm": segments,
            "new_junctions_mm": new_dots,
            "span_mm": round6(distance),
            "drawn_length_mm": drawn_mm,
        }));
    }
    let translations: Vec<_> = moved
        .into_iter()
        .enumerate()
        .filter(|(_, items)| !items.is_empty())
        .map(|(index, items)| {
            json!({
                "symbol": selection.nodes[index].id,
                "offset_mm": placement.offsets[index],
                "item_uuids": items,
            })
        })
        .collect();
    Ok((
        candidate,
        json!({"translations": translations, "routes": routes}),
    ))
}

fn route(
    before: &SexpNode,
    page: &SheetBounds,
    boundary: &Boundary<'_>,
    a: Point,
    b: Point,
    notes_and_shapes: &[(&SexpNode, SymbolBounds)],
) -> Result<(SexpNode, Vec<[Point; 2]>, f64), String> {
    let guard = RouteGuard::new(before, a, &[b]).ok_or("cannot check route joins")?;
    let content = to_source(before);
    let retained = items_by_uuid(before);
    let paths = ordered_route_paths(before, a, b, page.label_ratios());
    let mut blocker = "no compact orthogonal route".to_owned();
    for (_, path) in paths {
        if path.windows(2).any(|p| {
            length([p[0], p[1]]) + 1e-6 < MIN_WIRE || (p[0].0 != p[1].0 && p[0].1 != p[1].1)
        }) {
            blocker = "route would require a diagonal or a segment shorter than 2.54 mm".into();
            continue;
        }
        let routed = draw_route(&content, &path);
        let trial = parse_sexp(&routed).map_err(|error| error.to_string())?;
        let trial_items = items_by_uuid(&trial);
        if retained
            .iter()
            .any(|(uuid, item)| trial_items.get(uuid) != Some(item))
        {
            blocker = "route would alter retained drawing".into();
            continue;
        }
        let joins = guard.foreign_joins(&trial);
        if !joins.is_empty() {
            blocker = format!("foreign_joins: {}", joins.join(", "));
            continue;
        }
        let new_ids: BTreeSet<_> = trial_items
            .iter()
            .filter_map(|(&uuid, item)| {
                (!retained.contains_key(uuid) && item.head() == Some("wire")).then_some(uuid)
            })
            .collect();
        let (segments, length_mm) = match measured_boundary(&trial, a, b, &new_ids) {
            Ok(measurement) => measurement,
            Err(reason) => {
                blocker = reason;
                continue;
            }
        };
        if let Some(conflict) = segments
            .iter()
            .find_map(|&[a, b]| page.conflict(SymbolBounds::spanning(a, b)))
        {
            blocker = format!("route would conflict with the {conflict}");
            continue;
        }
        if let Some((item, _)) = notes_and_shapes
            .iter()
            .find(|(_, bounds)| segments.iter().any(|&[a, b]| bounds.segment_enters(a, b)))
        {
            blocker = format!(
                "route crosses {} {}",
                item.head().unwrap_or("item"),
                item.find_str("uuid").unwrap_or_default()
            );
            continue;
        }
        let changed: Vec<_> = new_ids.iter().copied().collect();
        let clearance = added_clearance_findings(before, &trial, &changed, page.label_ratios());
        if !clearance.findings.is_empty() || !clearance.bounds_unresolved.is_empty() {
            blocker = "route would cross or overlap retained geometry, or its clearance could not be checked".into();
            continue;
        }
        return Ok((trial, segments, length_mm));
    }
    let attachments = if boundary.attachments.is_empty() {
        String::new()
    } else {
        format!("; retained attachments: {}", json!(boundary.attachments))
    };
    Err(format!("{blocker}{attachments}"))
}

fn measured_boundary(
    tree: &SexpNode,
    a: Point,
    b: Point,
    new_ids: &BTreeSet<&str>,
) -> Result<(Vec<[Point; 2]>, f64), String> {
    let runs = measure_wire_runs(tree)?;
    let (length_mm, ids) = runs
        .runs_with_wire_ids()
        .find_map(|([p, q], length, ids)| {
            ((same_schematic_point(p, a) && same_schematic_point(q, b))
                || (same_schematic_point(p, b) && same_schematic_point(q, a)))
            .then_some((length, ids))
        })
        .ok_or("no complete drawn boundary run")?;
    if ids.into_iter().collect::<BTreeSet<_>>() != *new_ids {
        return Err("drawn boundary run does not match the new wires".into());
    }
    if length_mm > MAX_CONNECTOR_RUN + 1e-6 {
        return Err(format!(
            "drawn route needs {length_mm:.2} mm (limit {MAX_CONNECTOR_RUN:.2} mm)"
        ));
    }
    let segments = extract_wires(tree)
        .iter()
        .filter(|wire| {
            wire.uuid
                .as_deref()
                .is_some_and(|uuid| new_ids.contains(uuid))
        })
        .map(Wire::ends)
        .collect();
    Ok((segments, length_mm))
}

fn items_by_uuid(tree: &SexpNode) -> BTreeMap<&str, &SexpNode> {
    tree.children()
        .into_iter()
        .flatten()
        .filter_map(|node| Some((node.find_str("uuid")?, node)))
        .collect()
}

pub(super) fn translate_item(node: &mut SexpNode, offset: Point) -> Option<()> {
    let SexpNode::List(children) = node else {
        return None;
    };
    for child in children {
        match child.head() {
            Some("at" | "start" | "mid" | "end" | "center" | "xy") => {
                let point = (child.get_f64(1)?, child.get_f64(2)?);
                let (x, y) = translated(point, offset);
                let SexpNode::List(at) = child else {
                    return None;
                };
                at[1] = SexpNode::Atom(x.to_string());
                at[2] = SexpNode::Atom(y.to_string());
            }
            Some("property" | "pts") => translate_item(child, offset)?,
            _ => {}
        }
    }
    Some(())
}
