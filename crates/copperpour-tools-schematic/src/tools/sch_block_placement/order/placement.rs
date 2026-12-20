use super::Selection;
use super::drawing::Drawing;
use crate::tools::sch_block_placement::inventory::Point;
use crate::tools::sch_block_placement::poses::{CONNECTOR_GAP, MIN_WIRE};
use crate::tools::sch_page_fit::SheetBounds;
use copperpour_sexp::SexpNode;
use copperpour_sexp::geometry::round6;
use copperpour_sexp::schematic::SymbolBounds;
use std::collections::BTreeSet;

pub(super) struct Placement {
    pub offsets: Vec<Point>,
    pub before: Vec<SymbolBounds>,
    pub after: Vec<SymbolBounds>,
}

pub(super) fn pack(
    tree: &SexpNode,
    page: &SheetBounds,
    selection: &Selection<'_>,
    drawing: &Drawing<'_>,
    columns: &[usize],
) -> Result<Placement, String> {
    let libraries = tree
        .find("lib_symbols")
        .map(|n| n.find_all("symbol"))
        .unwrap_or_default();
    let removed: BTreeSet<_> = drawing
        .boundaries
        .iter()
        .flat_map(|edge| edge.wires.iter().copied())
        .collect();
    let mut envelopes = vec![None; columns.len()];
    let mut obstacles = Vec::new();
    for item in tree.children().into_iter().flatten() {
        let id = item.find_str("uuid").unwrap_or_default();
        if removed.contains(id) {
            continue;
        }
        let bounds = page.item(item, &libraries).map_err(|why| {
            format!(
                "cannot measure {} {id}: {why}",
                item.head().unwrap_or("item")
            )
        })?;
        let Some(bounds) = bounds else {
            continue;
        };
        if let Some(&node) = drawing.owners.get(id) {
            let envelope = envelopes[node].get_or_insert(bounds);
            envelope.include(bounds.min_x, bounds.min_y);
            envelope.include(bounds.max_x, bounds.max_y);
        } else {
            obstacles.push((item, bounds));
        }
    }
    let before: Vec<_> = envelopes
        .into_iter()
        .zip(&selection.nodes)
        .map(|(bounds, node)| {
            bounds.ok_or_else(|| format!("{} has no measurable drawing", node.reference))
        })
        .collect::<Result<_, _>>()?;
    let mut groups = vec![Vec::new(); columns.iter().max().copied().unwrap_or(0) + 1];
    for (node, &column) in columns.iter().enumerate() {
        groups[column].push(node);
    }
    let pivot = groups
        .iter()
        .position(|group| {
            group.iter().any(|&node| {
                selection.nodes[node].locked && selection.nodes[node].connector.is_none()
            })
        })
        .unwrap_or(0);
    let mut offsets = vec![(0.0, 0.0); columns.len()];
    let mut after = before.clone();
    // Keep an input in place when it is the first column. If a stage is
    // pinned, pack outward from it so an unlocked input can move towards it.
    // Nodes in the pivot column and locked connectors keep their positions.
    // Rows line up with an already placed neighbour, so an edge that skips
    // over the pivot is not lined up.
    let before_pivot = (0..pivot).rev().map(|column| (column, true));
    let after_pivot = (pivot + 1..groups.len()).map(|column| (column, false));
    for (column, leftwards) in before_pivot.chain(after_pivot) {
        let neighbor = if leftwards { column + 1 } else { column - 1 };
        let edge = |bounds: SymbolBounds| {
            if leftwards {
                -bounds.min_x
            } else {
                bounds.max_x
            }
        };
        let previous_edge = groups[neighbor]
            .iter()
            .map(|&node| edge(after[node]))
            .fold(f64::NEG_INFINITY, f64::max);
        for &node in &groups[column] {
            let spec = &selection.nodes[node];
            if spec.locked {
                continue;
            }
            let side = if leftwards { -1.0 } else { 1.0 };
            let x = if leftwards {
                -before[node].max_x
            } else {
                before[node].min_x
            };
            // `+ 0.0` turns a zero offset's -0.0 into 0.0 in the JSON.
            let dx = side * ceil_grid(previous_edge + CONNECTOR_GAP - x) + 0.0;
            let dy = drawing
                .boundaries
                .iter()
                .filter(|b| !b.edge.feedback)
                .find_map(|b| {
                    let [from, to] = [b.edge.from.node, b.edge.to.node];
                    if leftwards && from == node && columns[to] > column {
                        Some(nearest_grid(b.ends[1].1 + offsets[to].1 - b.ends[0].1))
                    } else if !leftwards && to == node && columns[from] < column {
                        Some(nearest_grid(b.ends[0].1 + offsets[from].1 - b.ends[1].1))
                    } else {
                        None
                    }
                })
                .unwrap_or(0.0);
            offsets[node] = (dx, dy);
            after[node] = translate_bounds(before[node], (dx, dy));
        }
    }
    for (column, next) in groups.iter().zip(groups.iter().skip(1)) {
        for &left in column {
            for &right in next {
                if after[right].min_x + 1e-6 < after[left].max_x + CONNECTOR_GAP {
                    return Err(format!(
                        "order conflict between {} and {}: locked placement prevents the 7.62 mm gap",
                        selection.nodes[left].reference, selection.nodes[right].reference
                    ));
                }
            }
        }
    }
    for (index, bounds) in after.iter().enumerate() {
        // A node that stays put adds no new conflict.
        if offsets[index] == (0.0, 0.0) {
            continue;
        }
        let reference = selection.nodes[index].reference;
        if let Some(conflict) = page.conflict(*bounds) {
            return Err(format!("{reference} would conflict with the {conflict}"));
        }
        if let Some((item, _)) = obstacles
            .iter()
            .find(|(_, other)| bounds.interiors_intersect(*other))
        {
            return Err(format!(
                "{reference} would overlap fixed {} {}",
                item.head().unwrap_or("item"),
                item.find_str("uuid").unwrap_or_default()
            ));
        }
        if let Some(other) = (0..after.len())
            .find(|&other| other != index && bounds.interiors_intersect(after[other]))
        {
            return Err(format!(
                "{reference} would overlap {}",
                selection.nodes[other].reference
            ));
        }
    }
    Ok(Placement {
        offsets,
        before,
        after,
    })
}

fn ceil_grid(distance: f64) -> f64 {
    round6(((distance - 1e-6) / MIN_WIRE).ceil() * MIN_WIRE)
}

fn nearest_grid(distance: f64) -> f64 {
    round6((distance / MIN_WIRE).round() * MIN_WIRE)
}

pub(super) fn translated(point: Point, offset: Point) -> Point {
    (round6(point.0 + offset.0), round6(point.1 + offset.1))
}

fn translate_bounds(bounds: SymbolBounds, offset: Point) -> SymbolBounds {
    SymbolBounds::spanning(
        translated((bounds.min_x, bounds.min_y), offset),
        translated((bounds.max_x, bounds.max_y), offset),
    )
}
