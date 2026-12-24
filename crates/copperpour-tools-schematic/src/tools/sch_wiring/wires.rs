//! Wire segments: T-junction dots, add/batch-add/delete/split, junctions.

use super::common::insert_before_close;
use super::common::invalid_field;
use super::common::stale_item;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::sch_connectivity::COINCIDENT_TOLERANCE as TOLERANCE;
use crate::tools::{
    ToolContext, get_path, invalid_arg, opt_f64, opt_str, require_array, require_f64,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    geometry::{round6, snap_point},
    parser::parse_sexp,
    schematic::{
        Wire, extract_symbol_instances, extract_wires, format_junction, format_wire, parse_at,
        read_schematic, wire_end_needs_junction,
    },
    writer::{
        SexpEdit, apply_edits, find_balanced_block, find_block_starts,
        find_block_with_leading_whitespace, find_direct_child_blocks, find_enclosing_block,
        read_consistent, write_atomic_if_unchanged,
    },
};
use serde_json::json;

// ─── Bridge: convert copperpour-schematic-editor wires to copperpour_sexp wires ──────

pub(super) fn cse_wires_to_sexp(sch: &cse::Schematic) -> Vec<copperpour_sexp::schematic::Wire> {
    sch.wires
        .iter()
        .map(|w| copperpour_sexp::schematic::Wire {
            x1: w.start.0,
            y1: w.start.1,
            x2: w.end.0,
            y2: w.end.1,
            uuid: Some(w.uuid.clone()),
        })
        .collect()
}

// ─── Wire insertion with T-junction detection ─────────────────────────────────

/// Exits (pin tips, sheet pins, bus entry wire ends) that lie strictly inside
/// a wire segment. Each needs a junction dot: KiCad connects a mid-wire pin
/// only through a junction (verified with kicad-cli 10 — no wire split
/// required).
pub(super) fn pins_mid_segment(
    exits: &[(f64, f64)],
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
) -> Vec<(f64, f64)> {
    let tol = 0.01;
    exits
        .iter()
        .copied()
        .filter(|&(px, py)| {
            copperpour_sexp::geometry::point_on_segment(px, py, x1, y1, x2, y2, tol)
                && !copperpour_sexp::geometry::points_coincident(px, py, x1, y1, tol)
                && !copperpour_sexp::geometry::points_coincident(px, py, x2, y2, tol)
        })
        .collect()
}

/// Every junction dot a new wire `(x1, y1)→(x2, y2)` calls for. `wires` must
/// already hold the new wire, and `exits` comes from
/// [`crate::tools::junction_exit_points`].
///
/// The candidates are only points on the new wire: each wire end or exit it
/// passes over, and its two ends. Each is kept only where three or more exits
/// meet (mixelpixx/Konnect#897). A dot-less T elsewhere is two nets to KiCad,
/// and dotting it would join them (mixelpixx/Konnect#887, Copperpour#118).
pub(super) fn new_wire_junctions(
    wires: &[Wire],
    exits: &[(f64, f64)],
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
) -> Vec<(f64, f64)> {
    let ends_and_exits: Vec<(f64, f64)> = wires
        .iter()
        .flat_map(|w| w.ends())
        .chain(exits.iter().copied())
        .collect();
    let candidates = pins_mid_segment(&ends_and_exits, x1, y1, x2, y2)
        .into_iter()
        .chain([(x1, y1), (x2, y2)]);
    crate::tools::dedup_points(
        candidates.filter(|&(px, py)| wire_end_needs_junction(wires, exits, px, py, 0.01)),
    )
}

/// Add a junction dot at each position that does not already carry one.
///
/// A T on the new wire may already carry one, so an unguarded loop re-emits
/// it. `insert_wire_with_junctions` guards the same way on the string path.
/// Returns how many it added.
pub(super) fn add_missing_junctions(sch: &mut cse::Schematic, positions: &[(f64, f64)]) -> usize {
    let before = sch.junctions.len();
    for &(x, y) in positions {
        if !sch
            .junctions
            .iter()
            .any(|j| copperpour_sexp::geometry::points_coincident(x, y, j.x, j.y, TOLERANCE))
        {
            sch.add_junction(x, y);
        }
    }
    sch.junctions.len() - before
}

/// The junctions `content` holds, or `None` when it does not parse.
pub(super) fn junctions_of(content: &str) -> Option<Vec<(f64, f64)>> {
    copperpour_sexp::parse_sexp(content)
        .ok()
        .map(|tree| copperpour_sexp::schematic::extract_junctions(&tree))
}

/// Whether `content` holds `total` junctions, one or more at each of `positions`.
pub(super) fn junctions_landed(content: &str, positions: &[(f64, f64)], total: usize) -> bool {
    let Some(dots) = junctions_of(content) else {
        return false;
    };
    dots.len() == total
        && positions.iter().all(|&(x, y)| {
            dots.iter().any(|&(jx, jy)| {
                copperpour_sexp::geometry::points_coincident(x, y, jx, jy, TOLERANCE)
            })
        })
}

/// Add the missing dots among `positions` and read the file back. `Ok(added)`, or
/// the refusal or `mutation_outcome_uncertain` result. A call that adds nothing
/// writes nothing, so a repeat cannot reserialize the sheet or hit KiCad's
/// autosave; it still refuses while KiCad holds the sheet, whose unsaved state
/// the file may not show.
pub(super) fn commit_junctions(
    sch_path: &std::path::Path,
    positions: &[(f64, f64)],
    operation: &str,
) -> anyhow::Result<Result<usize, CallToolResult>> {
    let source = read_consistent(sch_path)?;
    // Counted from the file, not the model, so a dot the model failed to load
    // and the rewrite dropped fails the readback.
    let before = junctions_of(&source).map_or(0, |dots| dots.len());
    let mut sch = cse::Schematic::from_source(sch_path, source.clone())?;
    let added = add_missing_junctions(&mut sch, positions);
    if added == 0 {
        copperpour_sexp::writer::ensure_kicad_design_document_is_closed(sch_path)?;
        return Ok(Ok(0));
    }
    if let Some(refusal) = crate::tools::replace_if_unchanged(
        sch_path,
        "schematic",
        operation,
        &source,
        sch.to_source(),
    )? {
        return Ok(Err(refusal));
    }
    match read_consistent(sch_path) {
        Ok(written) if junctions_landed(&written, positions, before + added) => Ok(Ok(added)),
        _ => Ok(Err(crate::tools::mutation_outcome_uncertain(
            sch_path,
            operation,
            "the written file does not hold the sheet's junctions plus one at each missing point",
        ))),
    }
}

pub(crate) fn insert_wire_with_junctions(
    content: String,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
) -> String {
    let tree = copperpour_sexp::parse_sexp(&content).ok();
    let exits = tree
        .as_ref()
        .map(crate::tools::junction_exit_points)
        .unwrap_or_default();
    insert_wire_with_exits(content, tree.as_ref(), &exits, (x1, y1), (x2, y2))
}

pub(super) fn insert_wire_with_exits(
    content: String,
    tree: Option<&copperpour_sexp::SexpNode>,
    exits: &[(f64, f64)],
    from: (f64, f64),
    to: (f64, f64),
) -> String {
    let new_uuid = copperpour_sexp::writer::new_uuid;
    insert_wire_with_uuids(content, tree, exits, from, to, false, new_uuid)
}

/// [`insert_wire_with_exits`] with caller-chosen UUIDs. `exact_junctions`
/// dots only points that lie exactly on the new wire.
pub(in crate::tools) fn insert_wire_with_uuids(
    content: String,
    tree: Option<&copperpour_sexp::SexpNode>,
    exits: &[(f64, f64)],
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
    exact_junctions: bool,
    mut next_uuid: impl FnMut() -> String,
) -> String {
    use copperpour_sexp::schematic::{format_junction_with_uuid, format_wire_with_uuid};
    let mut existing_wires = tree.map(extract_wires).unwrap_or_default();

    // Existing junction positions, so a hit already marked isn't re-inserted
    // (L-bends, and any loop calling this repeatedly, would otherwise double it).
    let existing_junctions = tree
        .map(copperpour_sexp::schematic::extract_junctions)
        .unwrap_or_default();

    // Add the new wire to the set before checking junctions (it may form T's too)
    let new_wire = copperpour_sexp::schematic::Wire {
        x1,
        y1,
        x2,
        y2,
        uuid: None,
    };
    existing_wires.push(new_wire.clone());

    let junctions = new_wire_junctions(&existing_wires, exits, (x1, y1), (x2, y2));

    let mut c = content;
    c = insert_before_close(&c, &format_wire_with_uuid(x1, y1, x2, y2, &next_uuid()));
    for (jx, jy) in junctions {
        // A tolerant candidate close to a route can be a T between old wires
        // that is electrically separate from this route in the saved file.
        if exact_junctions
            && !crate::tools::sch_connectivity::schematic_point_on_wire((jx, jy), &new_wire)
        {
            continue;
        }
        if existing_junctions
            .iter()
            .any(|(ex, ey)| copperpour_sexp::geometry::points_coincident(jx, jy, *ex, *ey, 0.01))
        {
            continue;
        }
        c = insert_before_close(&c, &format_junction_with_uuid(jx, jy, &next_uuid()));
    }
    c
}

/// The proposed schematic, the points the wire runs through, corners included,
/// and the wires and dots drawn for it.
pub(crate) struct Routed {
    pub(crate) content: String,
    pub(crate) path: Vec<(f64, f64)>,
    pub(crate) wires: Vec<Wire>,
    pub(crate) junctions: Vec<(f64, f64)>,
    /// References of the symbols whose bodies the wires run through.
    pub(crate) symbols_crossed: Vec<String>,
}

impl Routed {
    /// The route as a tool reports it, in `batch_add_wire`'s shape.
    pub(crate) fn report(&self) -> serde_json::Value {
        json!({
            "path": self.path,
            "wires": self.wires.iter().map(|wire| json!({
                "uuid": wire.uuid, "x1": wire.x1, "y1": wire.y1, "x2": wire.x2, "y2": wire.y2
            })).collect::<Vec<_>>(),
            "junctions_added": self.junctions.iter().map(|(x, y)| json!({ "x": x, "y": y }))
                .collect::<Vec<_>>(),
            "symbols_crossed": self.symbols_crossed,
        })
    }
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

const COLLAPSED_WIRE: &str = "wire endpoints coincide after snapping to the 1.27 mm grid";

pub(super) async fn handle_add_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let (x1, y1) = snap_point(x1, y1, 1.27);
    let (x2, y2) = snap_point(x2, y2, 1.27);
    if (x1, y1) == (x2, y2) {
        return Ok(invalid_arg("x2", COLLAPSED_WIRE));
    }

    let mut sch = cse::Schematic::load(&sch_path)?;

    // T-junction detection: bridge cse wires to copperpour_sexp wires
    let mut existing_wires = cse_wires_to_sexp(&sch);
    existing_wires.push(copperpour_sexp::schematic::Wire {
        x1,
        y1,
        x2,
        y2,
        uuid: None,
    });
    let (_, tree) = read_schematic(&sch_path)?;
    let exits = crate::tools::junction_exit_points(&tree);
    let junctions = new_wire_junctions(&existing_wires, &exits, (x1, y1), (x2, y2));

    let dots_before = sch.junctions.len();
    let added_wire = wire_json(sch.add_wire(x1, y1, x2, y2));
    add_missing_junctions(&mut sch, &junctions);
    sch.overwrite()?;

    Ok(CallToolResult::json(&json!({
        "added_wire": added_wire,
        "junctions_added": junctions_since(&sch, dots_before),
    })))
}

fn wire_json(wire: &cse::Wire) -> serde_json::Value {
    let ((x1, y1), (x2, y2)) = (wire.start, wire.end);
    json!({ "uuid": wire.uuid, "x1": x1, "y1": y1, "x2": x2, "y2": y2 })
}

/// The dots `sch` gained after its first `from`, as `add_power_symbol` reports them.
fn junctions_since(sch: &cse::Schematic, from: usize) -> serde_json::Value {
    json!(
        sch.junctions[from..]
            .iter()
            .map(|j| json!({ "x": round6(j.x), "y": round6(j.y) }))
            .collect::<Vec<_>>()
    )
}

pub(super) async fn handle_batch_add_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let wires = match require_array(args, "wires") {
        Ok(a) => a.clone(),
        Err(e) => return Ok(e),
    };

    // v0.6.0 made top-level required arguments refuse instead of defaulting,
    // but array items took the same silent path one level down (#234): an
    // element missing `x2` became a real wire to x=0 across the sheet,
    // reported as success. Validate every element before touching anything,
    // so a malformed batch changes nothing.
    for (i, w) in wires.iter().enumerate() {
        for key in ["x1", "y1", "x2", "y2"] {
            if w[key].as_f64().is_none() {
                return Ok(crate::tools::invalid_arg(
                    &format!("wires[{i}].{key}"),
                    "missing or not a number",
                ));
            }
        }
    }

    let mut sch = cse::Schematic::load(&sch_path)?;
    let dots_before = sch.junctions.len();
    let mut added = Vec::with_capacity(wires.len());

    // Exit points are fixed for the whole batch (only wires change below).
    let exits = read_schematic(&sch_path)
        .map(|(_, tree)| crate::tools::junction_exit_points(&tree))
        .unwrap_or_default();

    for (i, w) in wires.iter().enumerate() {
        let x1 = w["x1"].as_f64().unwrap_or(0.0);
        let y1 = w["y1"].as_f64().unwrap_or(0.0);
        let x2 = w["x2"].as_f64().unwrap_or(0.0);
        let y2 = w["y2"].as_f64().unwrap_or(0.0);
        let (x1, y1) = snap_point(x1, y1, 1.27);
        let (x2, y2) = snap_point(x2, y2, 1.27);
        if (x1, y1) == (x2, y2) {
            return Ok(invalid_arg(&format!("wires[{i}]"), COLLAPSED_WIRE));
        }

        // T-junction detection for each wire added incrementally.
        let mut existing_wires = cse_wires_to_sexp(&sch);
        existing_wires.push(copperpour_sexp::schematic::Wire {
            x1,
            y1,
            x2,
            y2,
            uuid: None,
        });
        let junctions = new_wire_junctions(&existing_wires, &exits, (x1, y1), (x2, y2));

        added.push(wire_json(sch.add_wire(x1, y1, x2, y2)));
        add_missing_junctions(&mut sch, &junctions);
    }

    sch.overwrite()?;
    Ok(CallToolResult::json(&json!({
        "added_wires": added.len(),
        "wires": added,
        "junctions_added": junctions_since(&sch, dots_before),
    })))
}

pub(super) async fn handle_delete_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let content = read_consistent(&sch_path)?;
    let expected = content.clone();

    let (del_start, del_end) = match locate_wire_for_delete(&content, args) {
        Ok(range) => range,
        Err(e) => return Ok(e),
    };

    let removed = wires_in_ranges(&content, &[(del_start, del_end)]);
    let edits = vec![SexpEdit::delete(del_start, del_end)];
    let new_content = apply_edits(content, edits);
    let (new_content, pruned) = prune_orphaned_junctions(new_content, &removed);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::text(match pruned {
        0 => "Wire deleted.".to_string(),
        n => format!("Wire deleted. Removed {n} orphaned junction(s)."),
    }))
}

/// Byte range of the wire block the `uuid` or `x1/y1/x2/y2` arguments name.
pub(super) fn locate_wire_for_delete(
    content: &str,
    args: &serde_json::Value,
) -> Result<(usize, usize), CallToolResult> {
    let (range, target) = if let Some(uuid) = opt_str(args, "uuid") {
        let range = match wire_uuid_index(content).get(uuid) {
            Some(None) => {
                return Err(wire_delete_blocked(
                    "delete_schematic_wire",
                    vec![duplicate_wire_uuid(uuid)],
                ));
            }
            Some(&range) => range,
            None => None,
        };
        if range.is_none() && !content.contains(&format!(r#"(uuid "{uuid}")"#)) {
            return Err(stale_item(
                format!("wire {uuid}"),
                format!("Wire UUID '{uuid}' not found"),
            ));
        }
        (range, format!("wire {uuid}"))
    } else {
        let keys = ["x1", "y1", "x2", "y2"];
        let [Some(x1), Some(y1), Some(x2), Some(y2)] = keys.map(|key| opt_f64(args, key)) else {
            // Name the first missing coordinate once any is given.
            let field = if keys.iter().all(|key| args[*key].is_null()) {
                "uuid"
            } else {
                keys.into_iter()
                    .find(|key| opt_f64(args, key).is_none())
                    .unwrap_or("uuid")
            };
            return Err(invalid_field(
                field,
                "give uuid, or all of x1, y1, x2 and y2",
                "Provide either uuid or all x1/y1/x2/y2 coordinates",
            ));
        };
        (
            find_wire_block_by_endpoints(content, x1, y1, x2, y2),
            format!("wire ({x1}, {y1})-({x2}, {y2})"),
        )
    };

    range.ok_or_else(|| {
        stale_item(
            target,
            "Cannot locate a wire block matching the requested identity",
        )
    })
}

/// The wires inside the given byte ranges of the document.
pub(super) fn wires_in_ranges(content: &str, ranges: &[(usize, usize)]) -> Vec<Wire> {
    // `extract_wires` expects wires as direct children of the parsed document
    // root, so wrap every range in one minimal root and parse it once.
    let mut wrapped = String::from("(kicad_sch ");
    for &(start, end) in ranges {
        wrapped.push_str(&content[start..end]);
    }
    wrapped.push(')');
    parse_sexp(&wrapped)
        .map(|node| extract_wires(&node))
        .unwrap_or_default()
}

/// Re-judge junction dots after a placement change from two in-memory sheet states.
///
/// The only candidate points are pin endpoints in the symmetric difference of
/// `before` and `after`. A pin that did not move cannot justify touching its
/// junction, and a sheet with no wires has neither a dot to strand nor a wire
/// for a pin to land on. Keeping this harness beside [`reconcile_junctions_at`]
/// gives every placement-changing handler the same short-circuit, pin
/// extraction, and canonical coincidence tolerance (#624).
///
/// Returns the reconciled `after` content plus (added, pruned). The caller owns
/// the single atomic write that commits the mutation and this reconciliation
/// together.
pub(crate) fn reconcile_junctions_for_placement(
    before: &str,
    after: String,
) -> (String, usize, usize) {
    if !before.contains("(wire") {
        return (after, 0, 0);
    }

    let (Ok(before_tree), Ok(after_tree)) = (parse_sexp(before), parse_sexp(&after)) else {
        return (after, 0, 0);
    };
    let before_pins = crate::tools::all_pin_endpoints(&before_tree);
    let after_pins = crate::tools::all_pin_endpoints(&after_tree);
    let differs = |a: &[(f64, f64)], b: &[(f64, f64)]| -> Vec<(f64, f64)> {
        a.iter()
            .copied()
            .filter(|&(x, y)| {
                !b.iter().any(|&(other_x, other_y)| {
                    copperpour_sexp::geometry::points_coincident(
                        x,
                        y,
                        other_x,
                        other_y,
                        crate::tools::sch_connectivity::COINCIDENT_TOLERANCE,
                    )
                })
            })
            .collect()
    };

    let mut points = differs(&before_pins, &after_pins);
    points.extend(differs(&after_pins, &before_pins));
    reconcile_junctions_at(after, &points)
}

/// Re-evaluate the junction dots at `points` after geometry moved.
///
/// `prune_orphaned_junctions` answers the same question for a *wire* deletion:
/// it knows which dots to look at because it knows which wires went away. A
/// component move changes no wires at all — it moves *pins* — so the candidate
/// set has to come from the pins that appeared or disappeared, and the dot at
/// the vacated position has to be re-judged (#120).
///
/// All connectivity answers come from the shared [`ConnectivityIndex`] — this
/// must not become a fifth private definition of "what is attached here"
/// (#323). Whether a dot belongs is [`ConnectivityIndex::needs_junction`], the
/// count of exits the wire tools write dots by: eeschema's
/// `JUNCTION_HELPERS::AnalyzePoint`, which its move and delete judge dots by
/// (#136). A dot is kept at three or more exits, and pruned below, except
/// where a wire passes mid-span and another wire is at the point: only the dot
/// (or a label over them) joins those, as at a collinear overlap, so it stays. Pins unresolvable
/// (`lib_symbols` lookup failed) are not "no pin here", so then only the
/// unambiguous zero-wire case prunes.
///
/// A dot is added only where a pin sits and makes three or more exits, with
/// two refusals. Where a wire passes mid-span and another wire is at the
/// point, as where wires cross, the wires are separate nets until a junction
/// says otherwise, and adding the dot would merge them — the same silent
/// connectivity change this pass exists to stop. A no-connect is the user
/// saying "this pin stays unconnected", which a move must not override.
///
/// Returns the content plus (added, pruned).
pub(crate) fn reconcile_junctions_at(
    content: String,
    points: &[(f64, f64)],
) -> (String, usize, usize) {
    reconcile_junctions(content, points, None)
}

pub(super) fn reconcile_junctions(
    content: String,
    points: &[(f64, f64)],
    wire_points: Option<&[(f64, f64)]>,
) -> (String, usize, usize) {
    use crate::tools::sch_connectivity::same_schematic_point;

    let wire_delete = wire_points.is_some();
    let wire_points = wire_points.unwrap_or_default();
    if points.is_empty() && wire_points.is_empty() {
        return (content, 0, 0);
    }
    let Ok(tree) = parse_sexp(&content) else {
        return (content, 0, 0);
    };
    let wires = extract_wires(&tree);
    let buses = copperpour_sexp::schematic::extract_buses(&tree);
    let labels = copperpour_sexp::schematic::extract_all_net_labels(&tree);
    let idx = crate::tools::sch_connectivity::ConnectivityIndex::build(
        &tree,
        &wires,
        &buses,
        &labels,
        crate::tools::sch_connectivity::COINCIDENT_TOLERANCE,
    );
    // A bus junction remains outside ordinary wire-junction mutation. The
    // shared index owns this geometric answer so validators and mutation do
    // not drift apart again (#328).
    let pins_known = !idx.placed_pins().is_empty() || extract_symbol_instances(&tree).is_empty();

    // Existing dots at the candidate points, with the byte range to delete —
    // the one thing the index does not hold.
    struct Dot {
        range: (usize, usize),
        at: (f64, f64),
    }
    let mut existing: Vec<Dot> = Vec::new();
    for start in find_block_starts(&content, "junction") {
        let Some((ws_start, block_end)) = find_block_with_leading_whitespace(&content, start)
        else {
            continue;
        };
        let Ok(node) = parse_sexp(&content[start..block_end]) else {
            continue;
        };
        let Some((jx, jy, _)) = parse_at(&node) else {
            continue;
        };
        existing.push(Dot {
            range: (ws_start, block_end),
            at: (jx, jy),
        });
    }

    const TOL: f64 = crate::tools::sch_connectivity::COINCIDENT_TOLERANCE;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut to_add: Vec<(f64, f64)> = Vec::new();
    for &(px, py) in points.iter().chain(wire_points) {
        if idx.on_bus(px, py) {
            continue;
        }
        let here: Vec<&Dot> = existing
            .iter()
            .filter(|d| {
                if wire_delete {
                    same_schematic_point(d.at, (px, py))
                } else {
                    copperpour_sexp::geometry::points_coincident(px, py, d.at.0, d.at.1, TOL)
                }
            })
            .collect();
        // eeschema joins a wire passing mid-span to the others at the point
        // only through a dot there, or a label over two or more wires, so
        // this pass neither adds nor removes one.
        let dot_joins_wires = idx.wires_at(px, py) >= 2 && idx.on_wire_interior(px, py);
        if here.is_empty() {
            // Removing a wire cannot justify a new connection. In a mixed
            // delete, a nearby surviving pin could make a bare crossing
            // look like a junction to the tolerant exit count.
            if !wire_delete
                && idx.has_pin(px, py)
                && idx.needs_junction(px, py)
                && !dot_joins_wires
                && !idx.has_no_connect(px, py)
            {
                to_add.push((px, py));
            }
        } else {
            let keep = if pins_known {
                dot_joins_wires || idx.needs_junction(px, py)
            } else {
                idx.wires_at(px, py) > 0
            };
            if !keep {
                ranges.extend(here.iter().filter_map(|d| {
                    // Use the same safety check for both sets of touched dots.
                    let protected = wire_delete && idx.keep_touched_dot(d.at.0, d.at.1, pins_known);
                    (!protected).then_some(d.range)
                }));
            }
        }
    }

    // Two coincident pin endpoints vacating one spot produce the same
    // candidate twice — dedup BEFORE counting, or the counts overstate what
    // happened and the add branch writes the same dot twice.
    ranges.sort_unstable();
    ranges.dedup();
    let pruned = ranges.len();
    let mut out = apply_edits(
        content,
        ranges
            .into_iter()
            .map(|(s, e)| SexpEdit::delete(s, e))
            .collect(),
    );
    let mut to_add: Vec<(f64, f64)> = to_add
        .into_iter()
        // `format_junction` interpolates the f64 verbatim. Pin endpoints arrive
        // rounded (#747), but other callers' points may not, so round to the
        // 6 decimals KiCAD writes rather than leaking float noise into the file.
        .map(|(x, y)| (round6(x), round6(y)))
        .collect();
    to_add.sort_by(|a, b| a.partial_cmp(b).expect("rounded coordinates are finite"));
    to_add.dedup();
    let added = to_add.len();
    // `insert_before_close` writes each dot in the sheet's line ending, so a
    // CRLF candidate from the schematic editor's save stays CRLF (#1513).
    for (x, y) in to_add {
        out = insert_before_close(&out, &format_junction(x, y));
    }
    (out, added, pruned)
}

/// Drop the junction dots the removed wires left with nothing to justify them.
///
/// Deleting a wire used to leave its dots behind, so relocating a block — delete
/// its wires, re-add them elsewhere — stranded junctions at the old coordinates.
/// Recheck each dot a removed wire touched against the remaining exits. A T
/// whose branch is deleted loses its dot at the corner left (#136). A wire
/// deletion leaves dots on unclassified diagonal spans alone.
pub(super) fn prune_orphaned_junctions(content: String, removed: &[Wire]) -> (String, usize) {
    let (content, _, pruned) = reconcile_junctions_after_wire_deletions(content, removed, &[]);
    (content, pruned)
}

/// Reconcile removed-wire dots and vacated pin positions in one pass over the
/// post-deletion sheet, so the pin pass cannot discard a protected wire dot.
pub(crate) fn reconcile_junctions_after_wire_deletions(
    content: String,
    removed: &[Wire],
    affected_pins: &[(f64, f64)],
) -> (String, usize, usize) {
    use crate::tools::sch_connectivity::{schematic_point, schematic_point_on_wire};

    // The dots the removed wires ran through. Most deletions find none, and
    // the reconcile's document parse is only for those.
    let mut points: Vec<(f64, f64)> = Vec::new();
    for start in find_block_starts(&content, "junction") {
        let Some((_, block_end)) = find_block_with_leading_whitespace(&content, start) else {
            continue;
        };
        let Ok(node) = parse_sexp(&content[start..block_end]) else {
            continue;
        };
        let Some((jx, jy, _)) = parse_at(&node) else {
            continue;
        };
        let p = schematic_point(jx, jy);
        if removed.iter().any(|w| {
            let a = schematic_point(w.x1, w.y1);
            let b = schematic_point(w.x2, w.y2);
            if a.0 == b.0 || a.1 == b.1 {
                schematic_point_on_wire((jx, jy), w)
            } else {
                p == a || p == b
            }
        }) {
            points.push((jx, jy));
        }
    }
    reconcile_junctions(content, affected_pins, Some(&points))
}

pub(super) async fn handle_batch_delete_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let uuids: Vec<String> = match require_array(args, "uuids") {
        Ok(a) => a
            .iter()
            .filter_map(|v| v.as_str().map(String::from))
            .collect(),
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let mut errors = Vec::new();

    let by_uuid = wire_uuid_index(&content);
    let mut blocked = false;
    // Collect all delete ranges first, then apply in reverse order
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for uuid in &uuids {
        match by_uuid.get(uuid) {
            Some(Some(range)) => ranges.push(*range),
            Some(None) => {
                blocked = true;
                errors.push(duplicate_wire_uuid(uuid));
            }
            None if content.contains(&format!(r#"(uuid "{uuid}")"#)) => errors.push(format!(
                "UUID '{uuid}' exists but is not inside a parseable wire block"
            )),
            None => errors.push(format!("Wire UUID '{uuid}' not found")),
        }
    }
    ranges.sort_unstable();
    ranges.dedup();
    let deleted = ranges.len();

    if deleted == 0 && !uuids.is_empty() {
        if blocked {
            return Ok(wire_delete_blocked("batch_delete_schematic_wire", errors));
        }
        return Ok(stale_item(
            "uuids",
            format!("No wires deleted: {}", errors.join("; ")),
        ));
    }

    let removed = wires_in_ranges(&content, &ranges);
    let edits: Vec<SexpEdit> = ranges
        .into_iter()
        .map(|(s, e)| SexpEdit::delete(s, e))
        .collect();
    let content = apply_edits(content, edits);
    let (content, pruned) = prune_orphaned_junctions(content, &removed);
    write_atomic_if_unchanged(&sch_path, &expected, &content)?;
    Ok(CallToolResult::json(&json!({
        "deleted": deleted,
        "junctions_pruned_count": pruned,
        "errors": errors
    })))
}

pub(super) fn duplicate_wire_uuid(uuid: &str) -> String {
    format!("Wire UUID '{uuid}' is shared by multiple wires; repair the duplicate UUIDs")
}

pub(super) fn wire_delete_blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
    let message = format!("No wires deleted: {}", reasons.join("; "));
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons,
        },
        message,
    )
}

/// Index UUIDs on wire blocks only, accepting quoted strings and bare atoms.
/// A UUID on multiple wires has no unique range.
pub(super) fn wire_uuid_index(
    content: &str,
) -> std::collections::HashMap<String, Option<(usize, usize)>> {
    let mut by_uuid = std::collections::HashMap::new();
    for (uuid, range) in find_direct_child_blocks(content, "kicad_sch")
        .into_iter()
        .filter_map(|(start, end)| {
            let node = parse_sexp(&content[start..end]).ok()?;
            if node.head() != Some("wire") {
                return None;
            }
            let uuid = node.find_str("uuid")?.to_owned();
            Some((uuid, find_block_with_leading_whitespace(content, start)?))
        })
    {
        by_uuid
            .entry(uuid)
            .and_modify(|entry| *entry = None)
            .or_insert(Some(range));
    }
    by_uuid
}

pub(super) fn wire_block_with_leading_whitespace(
    content: &str,
    contained_offset: usize,
) -> Option<(usize, usize)> {
    let (wire_start, _) = find_enclosing_block(content, "wire", contained_offset)?;
    find_block_with_leading_whitespace(content, wire_start)
}

pub(super) fn find_wire_block_by_endpoints(
    content: &str,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
) -> Option<(usize, usize)> {
    const TOLERANCE: f64 = 1e-6;
    let same = |a: f64, b: f64| (a - b).abs() <= TOLERANCE;

    for start in find_block_starts(content, "wire") {
        let Some((block_start, block_end)) = find_balanced_block(content, start) else {
            continue;
        };
        let matches = wires_in_ranges(content, &[(block_start, block_end)])
            .into_iter()
            .any(|wire| {
                (same(wire.x1, x1) && same(wire.y1, y1) && same(wire.x2, x2) && same(wire.y2, y2))
                    || (same(wire.x1, x2)
                        && same(wire.y1, y2)
                        && same(wire.x2, x1)
                        && same(wire.y2, y1))
            });
        if matches {
            return find_block_with_leading_whitespace(content, block_start);
        }
    }
    None
}

pub(super) async fn handle_split_wire_at_point(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let px = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let py = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let tree = parse_sexp(&content)?;
    let wires = extract_wires(&tree);

    // Find the wire that contains point (px, py) but is not an endpoint
    let target = wires.iter().find(|w| {
        !copperpour_sexp::geometry::points_coincident(px, py, w.x1, w.y1, 0.01)
            && !copperpour_sexp::geometry::points_coincident(px, py, w.x2, w.y2, 0.01)
            && copperpour_sexp::geometry::point_on_segment(px, py, w.x1, w.y1, w.x2, w.y2, 0.01)
    });

    let w = match target {
        Some(w) => w.clone(),
        None => {
            return Ok(stale_item(
                format!("wire through ({px}, {py})"),
                "No wire found passing through that point",
            ));
        }
    };

    // A dot only where the point is a T and has none (#570): KiCad keeps a
    // second dot, or one where only the halves meet, and reports neither. A T
    // is a wire end or exit at the point. Where none is, a dot would only join
    // a wire crossing there, which is apart from this one. The wire through
    // the point is two exits, as its halves will be.
    let exits = crate::tools::junction_exit_points(&tree);
    let at_point =
        |x: f64, y: f64| copperpour_sexp::geometry::points_coincident(px, py, x, y, TOLERANCE);
    let dotted = copperpour_sexp::schematic::extract_junctions(&tree)
        .iter()
        .any(|&(x, y)| at_point(x, y));
    let tee = exits.iter().any(|&(x, y)| at_point(x, y))
        || wires
            .iter()
            .any(|o| at_point(o.x1, o.y1) || at_point(o.x2, o.y2));
    let add_junction = !dotted && tee && wire_end_needs_junction(&wires, &exits, px, py, TOLERANCE);

    // Delete the original wire and insert two halves and that dot. Not through
    // `handle_delete_wire`: the two halves cover the same segment, so the
    // wire's junctions stay justified and must not be pruned in between.
    let block = match &w.uuid {
        Some(uuid) => content
            .find(&format!(r#"(uuid "{uuid}")"#))
            .and_then(|offset| wire_block_with_leading_whitespace(&content, offset)),
        None => None,
    }
    // An unquoted uuid (written before KiCad 8), or one an earlier item
    // repeats, misses the text search; the endpoints still find the wire.
    .or_else(|| find_wire_block_by_endpoints(&content, w.x1, w.y1, w.x2, w.y2));
    // The wire was parsed from this source, so a miss is a block the text
    // scan cannot read.
    let Some((del_start, del_end)) = block else {
        return Ok(crate::tools::sch_components::malformed_schematic_error(
            &sch_path,
            "Cannot locate a wire block matching the requested identity",
        ));
    };
    let content = apply_edits(content, vec![SexpEdit::delete(del_start, del_end)]);

    let w1 = format_wire(w.x1, w.y1, px, py);
    let w2 = format_wire(px, py, w.x2, w.y2);
    let junc = if add_junction {
        format_junction(px, py)
    } else {
        String::new()
    };
    let insert = format!("{w1}{w2}{junc}");
    let new_content = insert_before_close(&content, &insert);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    Ok(CallToolResult::json(&json!({
        "split_at": { "x": px, "y": py },
        "wire_a": { "x1": w.x1, "y1": w.y1, "x2": px, "y2": py },
        "wire_b": { "x1": px, "y1": py, "x2": w.x2, "y2": w.y2 },
        "junctions_added_count": usize::from(add_junction)
    })))
}

pub(super) async fn handle_add_junction(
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

    // KiCad keeps a stacked dot through a resave and ERC never reports it, so
    // a repeat would leave clutter nothing cleans up.
    let added = match commit_junctions(&sch_path, &[(x, y)], "add_junction")? {
        Ok(n) => n,
        Err(uncertain) => return Ok(uncertain),
    };
    Ok(CallToolResult::json(&json!({
        "added_junction": { "x": x, "y": y },
        "already_present": added == 0
    })))
}

pub(super) async fn handle_batch_add_junction(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let positions = match require_array(args, "positions") {
        Ok(a) => a,
        Err(e) => return Ok(e),
    };
    // A position missing `x` or `y` used to become a dot at 0 on that axis,
    // reported as added (#282). Check every one before touching the file, as
    // `batch_add_wire` does, so a malformed batch changes nothing.
    for (i, pos) in positions.iter().enumerate() {
        for key in ["x", "y"] {
            if pos[key].as_f64().is_none() {
                return Ok(crate::tools::invalid_arg(
                    &format!("positions[{i}].{key}"),
                    "missing or not a number",
                ));
            }
        }
    }
    let points: Vec<(f64, f64)> = positions
        .iter()
        .map(|pos| {
            (
                pos["x"].as_f64().unwrap_or(0.0),
                pos["y"].as_f64().unwrap_or(0.0),
            )
        })
        .collect();
    let added = match commit_junctions(&sch_path, &points, "batch_add_junction")? {
        Ok(n) => n,
        Err(uncertain) => return Ok(uncertain),
    };
    Ok(CallToolResult::json(&json!({
        "added": added,
        "already_present": points.len() - added
    })))
}

#[cfg(test)]
mod add_junction_tests;
#[cfg(test)]
mod add_wire_report_tests;
#[cfg(test)]
mod unit_aware_wiring_tests;
#[cfg(test)]
mod wire_delete_tests;
#[cfg(test)]
mod wire_end_junction_tests;
#[cfg(test)]
mod wire_stroke_tests;
