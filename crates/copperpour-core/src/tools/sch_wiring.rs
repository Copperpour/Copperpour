//! `sch_wiring` toolset — wires, net labels, power symbols, junctions, no-connects.
//!
//! Key rule: Every wire add operation must dot the T-junctions its own wire
//! forms, and no others: a dot-less T is two nets to KiCad. Most go through
//! `new_wire_junctions`, which uses
//! `copperpour_sexp::schematic::wire_end_needs_junction`.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::sch_connectivity::{
    kicad_schematic_mm, schematic_pin_endpoint, COINCIDENT_TOLERANCE as TOLERANCE,
};
use crate::tools::{
    get_path, opt_f64, opt_str, require_array, require_f64, require_str, NamedPin, PlacedPins,
    StubDirection, ToolContext, ToolDef,
};
use copperpour_schematic_editor as cse;
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::{
    geometry::{round6, snap_point},
    parser::{parse_sexp, SexpNode},
    schematic::{
        extract_symbol_instances, extract_wires, find_lib_symbol, find_t_junctions,
        format_junction, format_wire, parse_at, pin_endpoint, read_schematic,
        symbol_geometry_for_instance, wire_end_needs_junction, Wire,
    },
    text_bounds::text_extents,
    writer::{
        apply_edits, direct_children_with_tag, find_balanced_block, find_block_starts,
        find_block_with_leading_whitespace, find_direct_child_blocks, find_enclosing_block,
        read_consistent, write_atomic_if_unchanged, SexpEdit,
    },
};
use serde_json::json;

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "add_wire",
            "Add a wire segment between two points. The wire must be horizontal or vertical. \
             Junction dots are added where this wire forms a T or meets three or more \
             wire ends and pins; a dot-less T elsewhere on the sheet is left alone.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "x1": { "type": "number" }, "y1": { "type": "number" },
                    "x2": { "type": "number" }, "y2": { "type": "number" }
                },
                "required": ["schematic", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_add_wire(args, ctx).await }
        ),
        tool!(
            "batch_add_wire",
            "Add multiple wire segments in a single file read/write cycle.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "wires": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "x1": { "type": "number" }, "y1": { "type": "number" },
                                "x2": { "type": "number" }, "y2": { "type": "number" }
                            },
                            "required": ["x1", "y1", "x2", "y2"]
                        }
                    }
                },
                "required": ["schematic", "wires"]
            }),
            |args, ctx| async move { handle_batch_add_wire(args, ctx).await }
        ),
        tool!(
            "delete_schematic_wire",
            "Delete a wire segment by its UUID, or by matching BOTH endpoints \
             (all four of x1/y1/x2/y2, either direction). Fails without deleting \
             anything when no wire matches. Junction dots the wire leaves \
             unjustified are removed with it.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "uuid": { "type": "string", "description": "Wire UUID (preferred)" },
                    "x1": { "type": "number", "description": "Endpoint 1 X in mm (required with y1/x2/y2 when no uuid)" },
                    "y1": { "type": "number" },
                    "x2": { "type": "number" }, "y2": { "type": "number" }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_delete_wire(args, ctx).await }
        ),
        tool!(
            "batch_delete_schematic_wire",
            "Delete multiple wire segments in a single file read/write cycle. \
             Junction dots the wires leave unjustified are removed with them, \
             reported as junctions_pruned_count.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "uuids": { "type": "array", "items": { "type": "string" } }
                },
                "required": ["schematic", "uuids"]
            }),
            |args, ctx| async move { handle_batch_delete_wire(args, ctx).await }
        ),
        tool!(
            "split_wire_at_point",
            "Split a wire at a given point, creating two wire segments and a junction. \
             Note: a pin landing mid-wire only needs a junction dot to connect \
             (see add_junction) — splitting the wire is not required.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "x": { "type": "number" }, "y": { "type": "number" }
                },
                "required": ["schematic", "x", "y"]
            }),
            |args, ctx| async move { handle_split_wire_at_point(args, ctx).await }
        ),
        tool!(
            "add_schematic_net_label",
            "Add a net label to the schematic. Type can be 'net_label', 'global_label', \
             or 'hierarchical_label'.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "net": { "type": "string", "description": "Net name" },
                    "x": { "type": "number" }, "y": { "type": "number" },
                    "rotation": { "type": "number", "default": 0 },
                    "label_type": {
                        "type": "string",
                        "enum": ["net_label", "global_label", "hierarchical_label"],
                        "default": "net_label"
                    },
                    "shape": {
                        "type": "string",
                        "enum": super::sch_hierarchy::ALLOWED_PIN_TYPES,
                        "description": "Shape for global/hierarchical labels; a net_label writes none",
                        "default": "input"
                    }
                },
                "required": ["schematic", "net", "x", "y"]
            }),
            |args, ctx| async move { handle_add_net_label(args, ctx).await }
        ),
        tool!(
            "delete_schematic_net_label",
            "Delete a net label by `net` name and `x`/`y` position.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "net": { "type": "string" },
                    "x": { "type": "number" }, "y": { "type": "number" }
                },
                "required": ["schematic", "net", "x", "y"]
            }),
            |args, ctx| async move { handle_delete_net_label(args, ctx).await }
        ),
        tool!(
            "rotate_schematic_label",
            "Rotate one net label, by uuid or by net and position, to a new angle and update \
             its justify direction. If several labels match by net and position, retry by uuid.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "uuid": { "type": "string", "description": "One label's uuid, as list_schematic_labels reports it. Given alone" },
                    "net": { "type": "string", "description": "The label's name, with x and y" },
                    "x": { "type": "number", "description": "With net and y: the label's position in mm, as delete_schematic_net_label takes it" },
                    "y": { "type": "number", "description": "With net and x: the label's position in mm" },
                    "rotation": { "type": "number" }
                },
                "required": ["schematic", "rotation"]
            }),
            |args, ctx| async move { handle_rotate_label(args, ctx).await }
        ),
        tool!(
            "move_labels_by_offset",
            "Move all labels matching a net name by a given X/Y offset.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "net": { "type": "string" },
                    "dx": { "type": "number" }, "dy": { "type": "number" }
                },
                "required": ["schematic", "net", "dx", "dy"]
            }),
            |args, ctx| async move { handle_move_labels_by_offset(args, ctx).await }
        ),
        tool!(
            "batch_rotate_labels",
            "Rotate multiple labels, each by uuid or by net and position, in a single file \
             read/write cycle. A missing or ambiguous label, or a label named twice, \
             refuses the whole batch without writing.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "labels": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "uuid": { "type": "string", "description": "One label's uuid, as list_schematic_labels reports it. Given alone" },
                                "net": { "type": "string", "description": "The label's name, with x and y" },
                                "x": { "type": "number", "description": "With net and y: the label's position in mm, as delete_schematic_net_label takes it" },
                                "y": { "type": "number", "description": "With net and x: the label's position in mm" },
                                "rotation": { "type": "number" }
                            },
                            "required": ["rotation"]
                        }
                    }
                },
                "required": ["schematic", "labels"]
            }),
            |args, ctx| async move { handle_batch_rotate_labels(args, ctx).await }
        ),
        tool!(
            "add_power_symbol",
            "Add a power symbol (VCC, GND, etc.) to the schematic. For a custom global rail name, \
             use add_schematic_component with lib_id: power:VCC and value: +24V_ISO, for example. \
             The placed symbol's Value names the net. Name the pin it ties to \
             with reference + pin_number, or give x + y. A named pin gets a straight outward \
             stub (2.54 mm by default); a blocked stub refuses with plan_blocked without writing. \
             The symbol keeps its library direction where clear, or faces away from the pin's body. \
             An explicit rotation wins. By-pin placements report the stub, orientation, overlaps \
             and any bounds_unresolved that could not be checked. If any symbol's pins cannot \
             be resolved, new stubs are refused; use stub_length: 0 to place on the tip without a wire. \
             Placement by coordinates snaps to the 1.27 mm grid. Reports the placed \
             coordinates. Auto-numbers the \
             internal reference in the library symbol's prefix (#PWR, or #FLG for PWR_FLAG; each \
             prefix its own series) to the lowest number free in the whole hierarchy, one per \
             instance of a sheet placed more than once; a sheet no project owns is numbered \
             against itself alone, and a sheet file that cannot be read is named in \
             other_sheets_unreadable, its numbers unseen. Preserves every \
             saved hierarchy instance and reports committed-file readback; refuses stale \
             instance metadata before writing.",
            json!({
                "type": "object",
                "properties": {
                    "verbose": { "type": "boolean", "description": "Return the full saved readback per part (fields, field placements, instance paths, units) instead of the compact entry. Default false." },
                    "schematic": { "type": "string" },
                    "power_net": { "type": "string", "description": "Name of a symbol in KiCad's power library (e.g. 'VCC', 'GND')" },
                    "reference": { "type": "string",
                        "description": "Component reference, e.g. 'U1'. Use with pin_number instead of x/y." },
                    "pin_number": { "type": "string", "description": "Pin number, e.g. '3'" },
                    "x": { "type": "number", "description": "X in mm; alternative to reference + pin_number" },
                    "y": { "type": "number", "description": "Y in mm" },
                    "rotation": { "type": "number",
                        "description": "Degrees, an exact multiple of 90. For a named pin, overrides automatic orientation; for x + y, defaults to 0." },
                    "stub_length": { "type": "number", "minimum": 0, "default": 2.54,
                        "description": "Named pins only: stub length in mm, a multiple of 1.27. Zero keeps placement on the pin tip, with the original facing-away rotation unless rotation is given." }
                },
                "required": ["schematic", "power_net"]
            }),
            |args, ctx| async move { handle_add_power_symbol(args, ctx).await }
        ),
        tool!(
            "add_no_connect",
            "Add a no-connect flag (X marker) to an unconnected pin endpoint.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "x": { "type": "number" }, "y": { "type": "number" }
                },
                "required": ["schematic", "x", "y"]
            }),
            |args, ctx| async move { handle_add_no_connect(args, ctx).await }
        ),
        tool!(
            "delete_no_connect",
            "Remove a no-connect flag at a given position.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "x": { "type": "number" }, "y": { "type": "number" }
                },
                "required": ["schematic", "x", "y"]
            }),
            |args, ctx| async move { handle_delete_no_connect(args, ctx).await }
        ),
        tool!(
            "batch_delete_no_connect",
            "Delete multiple no-connect flags in a single file read/write cycle.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "positions": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": { "x": { "type": "number" }, "y": { "type": "number" } }
                        }
                    }
                },
                "required": ["schematic", "positions"]
            }),
            |args, ctx| async move { handle_batch_delete_no_connect(args, ctx).await }
        ),
        tool!(
            "batch_add_no_connect",
            "Add multiple no-connect flags in a single file read/write cycle. Marking the unused \
             pins of one MCU is routinely 15-20 flags, which is 15-20 round trips through \
             add_no_connect.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "positions": {
                        "type": "array",
                        "description": "Pin endpoints to flag, as {x, y}",
                        "items": {
                            "type": "object",
                            "properties": { "x": { "type": "number" }, "y": { "type": "number" } },
                            "required": ["x", "y"]
                        }
                    }
                },
                "required": ["schematic", "positions"]
            }),
            |args, ctx| async move { handle_batch_add_no_connect(args, ctx).await }
        ),
        tool!(
            "add_junction",
            "Add a junction dot at a point where wires cross or T-intersect, or where \
             a pin lands mid-wire. A junction alone connects a mid-wire pin; \
             splitting the wire is not required. A point that already has a dot \
             is reported as `already_present` and the file is left unwritten.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "x": { "type": "number" }, "y": { "type": "number" }
                },
                "required": ["schematic", "x", "y"]
            }),
            |args, ctx| async move { handle_add_junction(args, ctx).await }
        ),
        tool!(
            "batch_add_junction",
            "Add multiple junction dots in a single file read/write cycle. `added` \
             counts the dots written; points that already have one, or repeat in \
             the call, count as `already_present`. A call that adds none writes nothing.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "positions": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": { "x": { "type": "number" }, "y": { "type": "number" } },
                            "required": ["x", "y"]
                        }
                    }
                },
                "required": ["schematic", "positions"]
            }),
            |args, ctx| async move { handle_batch_add_junction(args, ctx).await }
        ),
        tool!(
            "connect_to_net",
            "Connect a pin to a named net by adding a short wire stub and a net label. \
             Name the pin with reference + pin_number, or give its coordinates directly. \
             Refuses a named pin if KiCad would read the wire or label anchor away from its tip. \
             Returns the stub_length used, text_overlaps added by the wire and label, \
             and bounds_unresolved for symbols whose bounds could not be checked. \
             The label is sheet-local: a sheet instanced N times gets N independent nets. \
             A rail shared by every instance needs add_power_symbol or a global_label, \
             which are one net across all sheets and instances.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "reference": { "type": "string",
                        "description": "Component reference, e.g. 'U1'. Use with pin_number instead of pin_x/pin_y." },
                    "pin_number": { "type": "string", "description": "Pin number, e.g. '3'" },
                    "pin_x": { "type": "number", "description": "Pin X in mm; alternative to reference + pin_number" },
                    "pin_y": { "type": "number", "description": "Pin Y in mm" },
                    "net": { "type": "string" },
                    "direction": {
                        "type": "string",
                        "description": "Direction to route the wire stub. 'auto' (default) points it \
                                        away from the symbol body so the label text does not run back \
                                        across the pin names; it falls back to 'right' on a bare point. \
                                        The tool tries permitted lengths outward before turning across. \
                                        If none clear, it uses the first electrically safe stub, or \
                                        refuses with plan_blocked if none is electrically safe.",
                        "enum": ["auto", "right", "left", "up", "down"],
                        "default": "auto"
                    },
                    "stub_length": { "type": "number", "minimum": 0,
                        "description": "Length of the wire stub in mm. When omitted, the tool \
                                        tries 2.54, 5.08, and 7.62 mm for clearance. An explicit \
                                        length stays fixed; 0 puts the label on the point with no wire." },
                    "label_type": {
                        "type": "string",
                        "enum": ["net_label", "global_label"],
                        "default": "net_label"
                    }
                },
                "required": ["schematic", "net"]
            }),
            |args, ctx| async move { handle_connect_to_net(args, ctx).await }
        ),
        tool!(
            "connect_pins",
            "Connect two component pins by reference and pin number. \
             Looks up pin coordinates automatically and routes a wire between them, \
             preferring an elbow that crosses fewer symbol bodies, then fewer label and field \
             text runs. Refuses with plan_blocked if no candidate avoids joining another net \
             in KiCad, including pins with legacy saved angles, or if a wire would miss a pin \
             or have zero length. Also refuses unverified contact, repeated position records \
             on any placed symbol, or a saved symbol angle that prevents KiCad from loading \
             the sheet. A straight route must be horizontal or \
             vertical in saved coordinates. Refuses routes it cannot check on a sheet with \
             an almost horizontal or vertical diagonal wire. \
             Reports already_connected with x and y without writing for verified pin-tip \
             contact on the saved schematic, including hidden pins. \
             Reports the drawn path, corner included. Conflict diagnostics use the net's \
             primary name.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "ref1": { "type": "string", "description": "First component reference (e.g. 'R1')" },
                    "pin1": { "type": "string", "description": "First pin number (e.g. '1')" },
                    "ref2": { "type": "string", "description": "Second component reference (e.g. 'U1')" },
                    "pin2": { "type": "string", "description": "Second pin number (e.g. '3')" }
                },
                "required": ["schematic", "ref1", "pin1", "ref2", "pin2"]
            }),
            |args, ctx| async move { handle_connect_pins(args, ctx).await }
        ),
        tool!(
            "add_schematic_connection",
            "Connect two schematic points with a straight wire or a two-leg elbow. Routes as \
             connect_pins does and reports the drawn path. Refuses with plan_blocked if no \
             candidate avoids joining another net or if the route would contain a zero-length \
             segment. A straight route must be horizontal or vertical in saved coordinates. \
             Refuses routes it cannot check on a sheet with an almost horizontal or vertical \
             diagonal wire. \
             Use connect_pins if you have references instead of coordinates.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "x1": { "type": "number" }, "y1": { "type": "number" },
                    "x2": { "type": "number" }, "y2": { "type": "number" }
                },
                "required": ["schematic", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_add_schematic_connection(args, ctx).await }
        ),
    ]
}

// ─── Shared: insert wires/labels BEFORE symbol instances ─────────────────────
//
// KiCAD 10 requires this element order in .kicad_sch files:
//   1. lib_symbols
//   2. wire, bus, junction, no_connect, net_label, global_label, text, etc.
//   3. symbol (instances) — MUST come last
//
// So wires and labels must be inserted before the first (symbol block,
// NOT at the end of the file.

pub(crate) fn insert_before_close(content: &str, new_sexp: &str) -> String {
    // Find the first top-level (symbol block — insert before it
    let item_pos = find_first_symbol_instance(content)
        .unwrap_or_else(|| content.rfind(')').unwrap_or(content.len()));
    let line_start = content[..item_pos].rfind('\n').map_or(0, |pos| pos + 1);
    let insert_pos = if content[line_start..item_pos]
        .chars()
        .all(char::is_whitespace)
    {
        line_start
    } else {
        item_pos
    };
    let insertion = format!("{}\n", new_sexp.trim_matches('\n'));
    let edits = vec![SexpEdit::insert(insert_pos, insertion)];
    apply_edits(content.to_string(), edits)
}

/// Find the byte offset of the first top-level symbol instance in the schematic.
/// Top-level instances have `(lib_id` as a child, while lib_symbols definitions don't.
/// Returns the position where wires/labels should be inserted BEFORE.
pub(super) fn find_first_symbol_instance(content: &str) -> Option<usize> {
    for (start, end) in find_direct_child_blocks(content, "kicad_sch") {
        let block = &content[start..end];
        if block.starts_with("(symbol") && block.contains("(lib_id ") {
            return Some(start);
        }
    }
    None
}

// ─── Bridge: convert copperpour-schematic-editor wires to copperpour_sexp wires ──────

fn cse_wires_to_sexp(sch: &cse::Schematic) -> Vec<copperpour_sexp::schematic::Wire> {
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
fn pins_mid_segment(exits: &[(f64, f64)], x1: f64, y1: f64, x2: f64, y2: f64) -> Vec<(f64, f64)> {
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
fn new_wire_junctions(
    wires: &[Wire],
    exits: &[(f64, f64)],
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
) -> Vec<(f64, f64)> {
    let ends_and_exits: Vec<(f64, f64)> = wires
        .iter()
        .flat_map(|w| [(w.x1, w.y1), (w.x2, w.y2)])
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
fn add_missing_junctions(sch: &mut cse::Schematic, positions: &[(f64, f64)]) -> usize {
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
fn junctions_of(content: &str) -> Option<Vec<(f64, f64)>> {
    copperpour_sexp::parse_sexp(content)
        .ok()
        .map(|tree| copperpour_sexp::schematic::extract_junctions(&tree))
}

/// Whether `content` holds `total` junctions, one or more at each of `positions`.
fn junctions_landed(content: &str, positions: &[(f64, f64)], total: usize) -> bool {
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
fn commit_junctions(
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

fn insert_wire_with_exits(
    content: String,
    tree: Option<&copperpour_sexp::SexpNode>,
    exits: &[(f64, f64)],
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
) -> String {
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
    existing_wires.push(new_wire);

    let junctions = new_wire_junctions(&existing_wires, exits, (x1, y1), (x2, y2));

    let mut c = content;
    c = insert_before_close(&c, &format_wire(x1, y1, x2, y2));
    for (jx, jy) in junctions {
        if existing_junctions
            .iter()
            .any(|(ex, ey)| copperpour_sexp::geometry::points_coincident(jx, jy, *ex, *ey, 0.01))
        {
            continue;
        }
        c = insert_before_close(&c, &format_junction(jx, jy));
    }
    c
}

/// The proposed schematic and the points the wire runs through, corner included.
pub(crate) struct Routed {
    pub(crate) content: String,
    pub(super) path: Vec<(f64, f64)>,
}

pub(crate) enum ConnectionRefusal {
    ZeroLengthSegment,
    UnprovenContact,
    PinNotPlaced,
    MissedPin,
    RepeatedSavedPosition(String),
    UnsupportedSavedOrientation(String),
    Unsafe(Vec<String>),
}

impl ConnectionRefusal {
    pub(crate) fn reasons(self) -> Vec<String> {
        match self {
            Self::ZeroLengthSegment => vec!["KiCad would read a zero-length wire segment".into()],
            Self::UnprovenContact => vec![
                "the pin tips coincide, but contact cannot be confirmed for an electrically \
                 unconnected or unresolved pin"
                    .into(),
            ],
            Self::PinNotPlaced => {
                vec!["the requested pin position is not verified in its placed body style".into()]
            }
            Self::MissedPin => {
                vec!["KiCad would read a wire end away from its requested pin".into()]
            }
            Self::RepeatedSavedPosition(reference) => {
                vec![format!(
                    "{reference} has more than one saved position record"
                )]
            }
            Self::UnsupportedSavedOrientation(reference) => vec![format!(
                "{reference} has a saved symbol angle KiCad cannot load"
            )],
            Self::Unsafe(reasons) => reasons,
        }
    }

    fn result(self, operation: &str) -> CallToolResult {
        let reasons = match self {
            Self::Unsafe(reasons) => return route_blocked(operation, reasons),
            other => other.reasons(),
        };
        let message = format!("{operation} did not draw a wire: {}", reasons.join("; "));
        CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::PlanBlocked {
                operation: operation.into(),
                reasons,
            },
            message,
        )
    }
}

fn saved_wire_point((x, y): (f64, f64)) -> (f64, f64) {
    (kicad_schematic_mm(round6(x)), kicad_schematic_mm(round6(y)))
}

fn kicad_reads_symbol_angle(position: Option<&copperpour_sexp::SexpNode>) -> bool {
    use copperpour_sexp::SexpNode::Atom;
    // KiCad requires a numeric token and switches on its truncated value.
    // The general-purpose parse_at defaults missing or malformed angles to zero.
    let read_angle = || {
        let [_, _, _, Atom(value)] = position?.children()? else {
            return None;
        };
        let angle: f64 = value.parse().ok()?;
        Some(angle.trunc())
    };
    matches!(read_angle(), Some(0.0 | 90.0 | 180.0 | 270.0))
}

struct PlacedPinDefinition<'a> {
    placed: &'a copperpour_sexp::SexpNode,
    instance: copperpour_sexp::schematic::SymbolInstance,
    pins: Vec<&'a copperpour_sexp::SexpNode>,
}

fn placed_pin_definition<'a>(
    tree: &'a copperpour_sexp::SexpNode,
    named: &NamedPin,
) -> Option<PlacedPinDefinition<'a>> {
    use copperpour_sexp::schematic::{lib_pin_nodes_for_body_style, symbol_instance};
    let uuid = named.instance_uuid.as_deref()?;
    let mut instances = tree
        .find_all("symbol")
        .into_iter()
        .filter(|node| node.find_str("uuid") == Some(uuid));
    let placed = instances.next()?;
    if instances.next().is_some() {
        return None;
    }
    let inst = symbol_instance(placed)?;
    let libs = tree.find("lib_symbols")?.find_all("symbol");
    let lib = find_lib_symbol(&libs, &inst)?;
    let pins: Vec<_> =
        lib_pin_nodes_for_body_style(lib, inst.unit, super::symbol_body_style(placed))
            .into_iter()
            .filter(|pin| pin.find_str("number") == Some(named.pin.number.as_str()))
            .collect();
    let verified = !pins.is_empty()
        && pins.iter().all(|pin| {
            parse_at(pin).is_some_and(|(x, y, _)| (x, y) == (named.pin.local_x, named.pin.local_y))
        });
    verified.then_some(PlacedPinDefinition {
        placed,
        instance: inst,
        pins,
    })
}

fn can_confirm_pin_contact(definition: &PlacedPinDefinition<'_>, number: &str) -> bool {
    let PlacedPinDefinition { placed, pins, .. } = definition;
    // KiCad uses the last position if (at ...) is repeated, but pin lookup
    // uses the first. Only confirm contact when the saved position is unique.
    let positions = placed.find_all("at");
    let [position] = positions.as_slice() else {
        return false;
    };
    // Read the saved angle without parse_at's zero default.
    let angle = position.get_f64(3);
    if !matches!(angle.map(f64::trunc), Some(0.0 | 90.0 | 180.0 | 270.0)) {
        return false;
    }
    // The same first-vs-last placement ambiguity applies inside library pins.
    if pins.iter().any(|pin| pin.find_all("at").len() != 1) {
        return false;
    }
    let mut placed_pins = placed
        .find_all("pin")
        .into_iter()
        .filter(|pin| pin.get(1).and_then(|n| n.as_str()) == Some(number));
    let selected = placed_pins.next();
    if placed_pins.next().is_some() {
        return false;
    }
    let selections = selected.map_or_else(Vec::new, |pin| pin.find_all("alternate"));
    let alternate = match selections.as_slice() {
        [] => None,
        [selection] => match selection.get(1).and_then(|n| n.as_str()) {
            Some(name) => (!name.is_empty()).then_some(name),
            None => return false,
        },
        _ => return false,
    };
    // Visibility does not disqualify a pin from electrical contact.
    let eligible = |pin: &copperpour_sexp::SexpNode| {
        let kind = match alternate {
            None => pin.get(1)?.as_str()?,
            Some(name) => {
                let mut definitions = pin
                    .find_all("alternate")
                    .into_iter()
                    .filter(|alt| alt.get(1).and_then(|n| n.as_str()) == Some(name));
                let selected = definitions.next()?;
                if definitions.next().is_some() {
                    return Some(false);
                }
                selected.get(2)?.as_str()?
            }
        };
        Some(!matches!(kind, "no_connect" | "unconnected"))
    };
    // A repeated pin number in one body must not let one eligible copy mask
    // an ineligible one. Resolve the electrical type of each.
    pins.iter().all(|pin| eligible(pin) == Some(true))
}

fn saved_contact_references<'a>(
    definition: &PlacedPinDefinition<'a>,
) -> Option<Vec<(&'a str, &'a str)>> {
    let mut records = Vec::new();
    for instances in definition.placed.find_all("instances") {
        for project in instances.find_all("project") {
            for path in project.find_all("path") {
                let (references, units) = (path.find_all("reference"), path.find_all("unit"));
                let ([reference], [unit]) = (references.as_slice(), units.as_slice()) else {
                    return None;
                };
                let reference = reference
                    .get(1)?
                    .as_str()
                    .filter(|value| !value.is_empty())?;
                let path = path.get(1)?.as_str()?;
                if unit.get_f64(1) != Some(f64::from(definition.instance.unit)) {
                    return None;
                }
                records.push((path, reference));
            }
        }
    }
    Some(records)
}

pub(super) fn contact_instance_paths(
    schematic: &std::path::Path,
    tree: &copperpour_sexp::SexpNode,
) -> Option<Vec<String>> {
    match super::resolve_schematic_ownership(schematic).ok()? {
        Some(owner) => Some(owner.instance_paths),
        None => tree.find_str("uuid").map(|uuid| vec![format!("/{uuid}")]),
    }
}

fn is_canonical_instance_path(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|path| {
        path.split('/').all(|segment| {
            uuid::Uuid::try_parse(segment).is_ok_and(|id| {
                id.hyphenated()
                    .encode_lower(&mut uuid::Uuid::encode_buffer())
                    == segment
            })
        })
    })
}

fn contact_references_agree<'a>(
    from: &PlacedPinDefinition<'_>,
    to: &PlacedPinDefinition<'_>,
    instance_paths: impl FnOnce() -> Option<&'a [String]>,
) -> bool {
    let (Some(from_records), Some(to_records)) =
        (saved_contact_references(from), saved_contact_references(to))
    else {
        return false;
    };
    let endpoints = [
        (from.instance.reference.as_str(), from_records),
        (to.instance.reference.as_str(), to_records),
    ];
    // If KiCad can pick a different annotation, prove both requested
    // references occur together in the actual hierarchy, not a foreign path.
    if endpoints
        .iter()
        .all(|(reference, records)| records.iter().all(|(_, saved)| saved == reference))
    {
        return true;
    }
    // KiCad treats alternate UUID spellings and extra slashes as the same
    // path. Do not let a second spelling evade the conflict check.
    if endpoints.iter().any(|(_, records)| {
        records
            .iter()
            .any(|(path, _)| !is_canonical_instance_path(path))
    }) {
        return false;
    }
    instance_paths().is_some_and(|paths| {
        paths.iter().any(|path| {
            endpoints.iter().all(|(reference, records)| {
                if records.is_empty() {
                    return true;
                }
                let mut on_path = records.iter().filter(|(saved_path, _)| *saved_path == path);
                on_path.next().is_some_and(|(_, saved)| saved == reference)
                    && on_path.next().is_none()
            })
        })
    })
}

pub(crate) enum PinRoute {
    Drawn(Routed),
    AlreadyConnected { x: f64, y: f64 },
}

pub(crate) fn route_between_pins<'a>(
    content: &str,
    tree: &copperpour_sexp::SexpNode,
    from: &NamedPin,
    to: &NamedPin,
    instance_paths: impl FnOnce() -> Option<&'a [String]>,
) -> anyhow::Result<Result<PinRoute, ConnectionRefusal>> {
    let (Some(from_definition), Some(to_definition)) = (
        placed_pin_definition(tree, from),
        placed_pin_definition(tree, to),
    ) else {
        return Ok(Err(ConnectionRefusal::PinNotPlaced));
    };
    let (from_tip, to_tip) = (
        schematic_pin_endpoint(&from.pin, from.t),
        schematic_pin_endpoint(&to.pin, to.t),
    );
    let touching = from_tip == to_tip;
    if touching
        && (!can_confirm_pin_contact(&from_definition, &from.pin.number)
            || !can_confirm_pin_contact(&to_definition, &to.pin.number)
            || !contact_references_agree(&from_definition, &to_definition, instance_paths))
    {
        return Ok(Err(ConnectionRefusal::UnprovenContact));
    }
    // Preserve unverified-contact refusals, but check the whole sheet before
    // reporting verified contact or drawing a route.
    for symbol in tree.find_all("symbol") {
        let positions = symbol.find_all("at");
        // KiCad reads every record and uses the last; our pin lookups use the first.
        if positions.len() > 1 {
            // The position can be unreadable even when the reference is intact.
            let reference = symbol
                .find_all("property")
                .into_iter()
                .find(|field| field.get(1).and_then(|name| name.as_str()) == Some("Reference"))
                .and_then(|field| field.get(2)?.as_str())
                .filter(|reference| !reference.is_empty())
                .or_else(|| symbol.find_str("uuid"))
                .unwrap_or("A placed symbol");
            return Ok(Err(ConnectionRefusal::RepeatedSavedPosition(
                reference.into(),
            )));
        }
        if !kicad_reads_symbol_angle(positions.first().copied()) {
            let reference = copperpour_sexp::schematic::symbol_instance(symbol)
                .map_or_else(|| "A placed symbol".into(), |instance| instance.reference);
            return Ok(Err(ConnectionRefusal::UnsupportedSavedOrientation(
                reference,
            )));
        }
    }
    if touching {
        let (x, y) = from_tip;
        return Ok(Ok(PinRoute::AlreadyConnected { x, y }));
    }
    // Keep the planner and its unrelated-net guard on the same geometry.
    // Do not move a wire end to reach a pin the current planner models differently.
    let (from_raw, to_raw) = (from.endpoint(), to.endpoint());
    if saved_wire_point(from_raw) != from_tip || saved_wire_point(to_raw) != to_tip {
        return Ok(Err(ConnectionRefusal::MissedPin));
    }
    Ok(route_on_sheet(content, tree, from_raw, to_raw, true, |_| true)?.map(PinRoute::Drawn))
}

/// Route a straight wire when aligned, otherwise try the two elbows in order
/// of readability. Each candidate still goes through T-junction detection and
/// can join only the two endpoints' own nets (#887).
///
/// The inner `Err` holds one reason per bend in horizontal-first, vertical-first
/// order, or why no candidate could be drawn or checked.
pub(super) fn route_between(
    content: &str,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
) -> anyhow::Result<Result<Routed, ConnectionRefusal>> {
    route_between_where(content, (x1, y1), (x2, y2), |_| true)
}

pub(super) fn route_between_where(
    content: &str,
    from: (f64, f64),
    to: (f64, f64),
    allows_path: impl Fn(&[(f64, f64)]) -> bool,
) -> anyhow::Result<Result<Routed, ConnectionRefusal>> {
    route_on_sheet(content, &parse_sexp(content)?, from, to, false, allows_path)
}

fn route_on_sheet(
    content: &str,
    before: &copperpour_sexp::SexpNode,
    from: (f64, f64),
    to: (f64, f64),
    verify_saved_pins: bool,
    allows_path: impl Fn(&[(f64, f64)]) -> bool,
) -> anyhow::Result<Result<Routed, ConnectionRefusal>> {
    let (start, end) = (saved_wire_point(from), saved_wire_point(to));
    let same_x = start.0 == end.0;
    let same_y = start.1 == end.1;
    let aligned = route_uses_straight_wire(from, to);
    // Either elbow has a zero-length leg when just one axis collapses.
    if (same_x && same_y) || (!aligned && (same_x || same_y)) {
        return Ok(Err(ConnectionRefusal::ZeroLengthSegment));
    }
    // Keep the straight-route planner's orthogonal-only preflight.
    if aligned && !same_x && !same_y {
        return Ok(Err(ConnectionRefusal::Unsafe(vec![
            "cannot check what a diagonal straight route would join; align its endpoints in saved coordinates".into(),
        ])));
    }
    let guard = if verify_saved_pins {
        RouteGuard::for_saved_pins(before, from, to)
    } else {
        RouteGuard::new(before, from, &[to])
    };
    let Some(guard) = guard else {
        return Ok(Err(ConnectionRefusal::Unsafe(vec![format!(
            "cannot check what the route would join: {}",
            crate::tools::UNRESOLVED_PIN_GEOMETRY
        )])));
    };
    let (bends, prefer_vertical) = ordered_route_paths(before, from, to);
    let mut refused = Vec::new();
    for (bend, points) in bends {
        if !allows_path(&points) {
            refused.push(format!("{bend} route overlaps a retained wire"));
            continue;
        }
        let routed = draw_route(content, &points);
        let after = parse_sexp(&routed)?;
        let name = format!("{bend} route");
        let refusal = guard.refusal_in(&name, &after);
        match refusal {
            Some(reason) => refused.push(reason),
            None => {
                return Ok(Ok(Routed {
                    content: routed,
                    path: points,
                }));
            }
        }
    }
    if prefer_vertical {
        refused.reverse();
    }
    Ok(Err(ConnectionRefusal::Unsafe(refused)))
}

type RoutePaths = Vec<(&'static str, Vec<(f64, f64)>)>;

pub(super) fn ordered_route_paths(
    tree: &copperpour_sexp::SexpNode,
    from: (f64, f64),
    to: (f64, f64),
) -> (RoutePaths, bool) {
    let mut bends = route_paths(from, to);
    let prefer_vertical = match bends.as_slice() {
        [(_, horizontal), (_, vertical)] => vertical_elbow_is_clearer(
            tree,
            [horizontal[0], horizontal[1], horizontal[2]],
            [vertical[0], vertical[1], vertical[2]],
        ),
        _ => false,
    };
    if prefer_vertical {
        bends.reverse();
    }
    (bends, prefer_vertical)
}

fn route_uses_straight_wire(from: (f64, f64), to: (f64, f64)) -> bool {
    (from.0 - to.0).abs() < TOLERANCE || (from.1 - to.1).abs() < TOLERANCE
}

fn is_near_axis_diagonal(wire: &Wire) -> bool {
    let from = (wire.x1, wire.y1);
    let to = (wire.x2, wire.y2);
    let a = super::sch_connectivity::schematic_point(from.0, from.1);
    let b = super::sch_connectivity::schematic_point(to.0, to.1);
    route_uses_straight_wire(from, to) && a.0 != b.0 && a.1 != b.1
}

pub(super) fn route_paths(from: (f64, f64), to: (f64, f64)) -> RoutePaths {
    if route_uses_straight_wire(from, to) {
        vec![("straight", vec![from, to])]
    } else {
        vec![
            ("horizontal-first", vec![from, (to.0, from.1), to]),
            ("vertical-first", vec![from, (from.0, to.1), to]),
        ]
    }
}

pub(super) fn draw_route(content: &str, points: &[(f64, f64)]) -> String {
    points.windows(2).fold(content.to_owned(), |c, leg| {
        insert_wire_with_junctions(c, leg[0].0, leg[0].1, leg[1].0, leg[1].1)
    })
}

pub(super) fn draw_route_with_drawn_pins(
    content: &str,
    points: &[(f64, f64)],
) -> anyhow::Result<String> {
    let tree = parse_sexp(content)?;
    let pins = super::drawn_symbol_pins(&tree)
        .ok_or_else(|| anyhow::anyhow!(super::UNRESOLVED_PIN_GEOMETRY))?;
    let exits = super::junction_exits(
        &pins,
        copperpour_sexp::schematic::extract_sheet_pins(&tree),
        super::sch_connectivity::bus_entry_wire_ends(
            &tree,
            &copperpour_sexp::schematic::extract_buses(&tree),
            super::sch_connectivity::COINCIDENT_TOLERANCE,
        ),
    );
    let mut content = content.to_owned();
    for leg in points.windows(2) {
        let tree = parse_sexp(&content)?;
        content = insert_wire_with_exits(content, Some(&tree), &exits, leg[0], leg[1]);
    }
    Ok(content)
}

fn vertical_elbow_is_clearer(
    tree: &copperpour_sexp::SexpNode,
    horizontal: [(f64, f64); 3],
    vertical: [(f64, f64); 3],
) -> bool {
    let libraries = tree
        .find("lib_symbols")
        .map(|node| node.find_all("symbol"))
        .unwrap_or_default();
    let symbols: Vec<_> = extract_symbol_instances(tree)
        .iter()
        .filter_map(|instance| {
            let library = find_lib_symbol(&libraries, instance)?;
            symbol_geometry_for_instance(library, instance)
        })
        .collect();
    let texts = text_extents(tree);
    let score = |points: [(f64, f64); 3]| {
        // Score the coordinates format_wire will write, using the same body
        // interior and outward pin-tip rule as check_schematic_overlaps.
        let points = points.map(|(x, y)| (round6(x), round6(y)));
        let bodies = symbols
            .iter()
            .filter(|symbol| {
                symbol.body.is_some_and(|body| {
                    points.windows(2).any(|leg| {
                        body.segment_enters(leg[0], leg[1])
                            && !symbol.wire_leaves_pin(leg[0], leg[1])
                    })
                })
            })
            .count();
        let text_runs = texts
            .iter()
            .filter(|text| {
                let bounds = text.wire_crossing_bounds();
                points
                    .windows(2)
                    .any(|leg| bounds.segment_enters(leg[0], leg[1]))
            })
            .count();
        (bodies, text_runs)
    };
    score(vertical) < score(horizontal)
}

/// The refusal for a route that [`route_between`] could not draw.
pub(crate) fn route_blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
    let message = format!(
        "{operation} refuses to draw a wire that joins another net: {}",
        reasons.join("; ")
    );
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons,
        },
        message,
    )
}

/// What a sheet held before a wire from `from`, built once for every bend or
/// direction tried. Wire ends are not terminals: a net is joined through what it
/// carries, and a net of bare wires has nothing to short.
pub(super) struct RouteGuard {
    /// The nets at `from` and `also`, and those of any wire one lies on: a route
    /// ending mid-span is dotted there, so tapping a wire is the caller's ask.
    allowed: Vec<crate::tools::sch_connectivity::NetRoot>,
    a: (f64, f64),
    /// What sits at each point, in sheet order, so one join is reported once.
    terminals: Vec<Terminal>,
    /// Named-pin routes use the selected pin functions to derive power drivers.
    saved_pins: Option<crate::tools::PlacedPinsByReference>,
}

struct Terminal {
    at: (f64, f64),
    descs: Vec<String>,
    root: crate::tools::sch_connectivity::NetRoot,
    /// ` on net X`, or empty when nothing names the net.
    net: String,
}

impl RouteGuard {
    /// `None` when a placed symbol's pins cannot be resolved: the guard would
    /// not see them, and a route over them would join them unchecked.
    pub(super) fn new(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
    ) -> Option<Self> {
        let pins = crate::tools::resolved_placed_pins_by_reference(before)?;
        Some(Self::with_pins(before, from, also, pins, None, false))
    }

    pub(super) fn for_drawn_pins(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
    ) -> Option<Self> {
        let pins = super::drawn_symbol_pins(before)?;
        Some(Self::with_pins(before, from, also, pins, None, false))
    }

    fn for_saved_pins(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Option<Self> {
        let pins = super::drawn_pins_for_power_drivers(before)
            .into_iter()
            .collect::<Option<_>>()?;
        Some(Self::with_pins(before, from, &[to], pins, None, true))
    }

    fn for_power(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
        power_net: &str,
    ) -> Self {
        Self::with_pins(
            before,
            from,
            also,
            super::sch_pin_contacts::clearance_pin_inventory(before).0,
            Some(power_net),
            false,
        )
    }

    fn with_pins(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
        pins: crate::tools::PlacedPinsByReference,
        power_net: Option<&str>,
        saved: bool,
    ) -> Self {
        use crate::tools::sch_connectivity::{
            net_graph_for, saved_route_net_graph, schematic_point, schematic_point_on_wire,
        };
        use copperpour_sexp::schematic::{extract_sheet_pins, LabelKind};
        let labels = Self::labels(before, saved);
        let wires = extract_wires(before);
        let mut graph = if saved {
            saved_route_net_graph(before, &wires, &labels, &pins)
        } else {
            net_graph_for(before, &wires, &labels)
        };

        let mut terminals: Vec<Terminal> = Vec::new();
        let mut index: std::collections::HashMap<(i64, i64), usize> = Default::default();
        let mut push = |at: (f64, f64), desc: String| match index.get(&schematic_point(at.0, at.1))
        {
            Some(&i) => terminals[i].descs.push(desc),
            None => {
                let root = graph.root_at(at.0, at.1);
                let net = graph
                    .name_of_root(root)
                    .map(|n| format!(" on net {n}"))
                    .unwrap_or_default();
                index.insert(schematic_point(at.0, at.1), terminals.len());
                terminals.push(Terminal {
                    at,
                    descs: vec![desc],
                    root,
                    net,
                });
            }
        };
        for (inst, pins) in &pins {
            for (pin, t) in pins {
                push(
                    schematic_pin_endpoint(pin, *t),
                    format!("{} pin {}", inst.reference, pin.number),
                );
            }
        }
        // Named-pin routing gets its electrical drivers from the effective
        // placed pins. Keep the saved power marks in diagnostics as well.
        let power_marks = if saved {
            super::sch_connectivity::saved_power_labels(before)
        } else {
            Vec::new()
        };
        for label in labels.iter().chain(&power_marks) {
            let kind = match label.kind {
                LabelKind::NetLabel => "label",
                LabelKind::GlobalLabel => "global label",
                LabelKind::HierarchicalLabel => "hierarchical label",
                LabelKind::PowerSymbol => "power symbol",
            };
            push((label.x, label.y), format!("{kind} {}", label.net));
        }
        for at in extract_sheet_pins(before) {
            push(at, "a sheet pin".into());
        }

        let ends: Vec<_> = std::iter::once(from)
            .chain(also.iter().copied())
            .map(saved_wire_point)
            .collect();
        let mut allowed: Vec<_> = ends.iter().map(|p| graph.root_at(p.0, p.1)).collect();
        if power_net.is_none() {
            for w in &wires {
                if ends.iter().any(|&p| schematic_point_on_wire(p, w)) {
                    allowed.push(graph.root_at(w.x1, w.y1));
                }
            }
        }
        allowed.extend(
            labels
                .iter()
                .filter(|l| Some(l.net.as_str()) == power_net)
                .map(|l| graph.root_at(l.x, l.y)),
        );
        RouteGuard {
            allowed,
            a: ends[0],
            terminals,
            saved_pins: saved.then_some(pins),
        }
    }

    fn labels(
        tree: &copperpour_sexp::SexpNode,
        saved: bool,
    ) -> Vec<copperpour_sexp::schematic::Label> {
        if saved {
            // The saved graph derives power drivers from their actual pin tips.
            copperpour_sexp::schematic::extract_labels(tree)
        } else {
            super::sch_connectivity::saved_net_labels(tree)
        }
    }

    /// Why the `candidate` sheet in `after` is refused, or `None` when its
    /// geometry can be checked and it joins no foreign terminals.
    pub(super) fn refusal(&self, candidate: &str, after: &str) -> anyhow::Result<Option<String>> {
        Ok(self.refusal_in(candidate, &parse_sexp(after)?))
    }

    fn refusal_in(&self, candidate: &str, after: &copperpour_sexp::SexpNode) -> Option<String> {
        match self.checked_foreign_joins(after) {
            Ok(joined) => (!joined.is_empty())
                .then(|| format!("the {candidate} would join {}", joined.join(", "))),
            Err(reason) => Some(format!("the {candidate} {reason}")),
        }
    }

    fn checked_foreign_joins(
        &self,
        after: &copperpour_sexp::SexpNode,
    ) -> Result<Vec<String>, &'static str> {
        let wires = extract_wires(after);
        // The route writer and its junction checks are not qualified for
        // almost-orthogonal wires. Do not clear a route on these sheets.
        if wires.iter().any(is_near_axis_diagonal) {
            return Err("cannot be checked on a sheet with a near-axis diagonal wire");
        }
        Ok(self.foreign_joins_with_wires(after, &wires))
    }

    /// Cleanup apply needs individual terminal diagnostics. An uncheckable
    /// route must also return a reason so it cannot be cleared for writing.
    pub(super) fn foreign_joins(&self, after: &copperpour_sexp::SexpNode) -> Vec<String> {
        self.checked_foreign_joins(after)
            .unwrap_or_else(|reason| vec![format!("the cleanup route {reason}")])
    }

    /// Each point whose items `after` puts on `a`'s net although they were on
    /// no allowed net before.
    fn foreign_joins_with_wires(
        &self,
        after: &copperpour_sexp::SexpNode,
        wires: &[Wire],
    ) -> Vec<String> {
        use crate::tools::sch_connectivity::{net_graph_for, saved_route_net_graph};
        let labels = Self::labels(after, self.saved_pins.is_some());
        let mut graph = match &self.saved_pins {
            Some(pins) => saved_route_net_graph(after, wires, &labels, pins),
            None => net_graph_for(after, wires, &labels),
        };
        let routed = graph.root_at(self.a.0, self.a.1);
        self.terminals
            .iter()
            .filter(|t| !self.allowed.contains(&t.root) && graph.root_at(t.at.0, t.at.1) == routed)
            .map(|t| {
                format!(
                    "{} at ({}, {}){}",
                    t.descs.join(" and "),
                    fmt_f64(t.at.0),
                    fmt_f64(t.at.1),
                    t.net
                )
            })
            .collect()
    }
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_add_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

    sch.add_wire(x1, y1, x2, y2);
    add_missing_junctions(&mut sch, &junctions);
    sch.overwrite()?;

    Ok(CallToolResult::json(
        &json!({ "added_wire": { "x1": x1, "y1": y1, "x2": x2, "y2": y2 } }),
    ))
}

async fn handle_batch_add_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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
    let mut added = 0usize;

    // Exit points are fixed for the whole batch (only wires change below).
    let exits = read_schematic(&sch_path)
        .map(|(_, tree)| crate::tools::junction_exit_points(&tree))
        .unwrap_or_default();

    for w in &wires {
        let x1 = w["x1"].as_f64().unwrap_or(0.0);
        let y1 = w["y1"].as_f64().unwrap_or(0.0);
        let x2 = w["x2"].as_f64().unwrap_or(0.0);
        let y2 = w["y2"].as_f64().unwrap_or(0.0);
        let (x1, y1) = snap_point(x1, y1, 1.27);
        let (x2, y2) = snap_point(x2, y2, 1.27);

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

        sch.add_wire(x1, y1, x2, y2);
        add_missing_junctions(&mut sch, &junctions);
        added += 1;
    }

    sch.overwrite()?;
    Ok(CallToolResult::json(&json!({ "added_wires": added })))
}

async fn handle_delete_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

/// A `stale_target` refusal: the schematic holds no item `target` names.
pub(crate) fn stale_item(target: impl Into<String>, message: impl Into<String>) -> CallToolResult {
    let message = message.into();
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: target.into(),
            reason: message.clone(),
        },
        message,
    )
}

/// An `invalid_argument` refusal on `field` that keeps its own `message`.
fn invalid_field(field: &str, reason: &str, message: impl Into<String>) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: reason.to_string(),
        },
        message,
    )
}

/// Byte range of the wire block the `uuid` or `x1/y1/x2/y2` arguments name.
fn locate_wire_for_delete(
    content: &str,
    args: &serde_json::Value,
) -> Result<(usize, usize), CallToolResult> {
    let (range, target) = if let Some(uuid) = opt_str(args, "uuid") {
        let range = match wire_uuid_index(content).get(uuid) {
            Some(None) => {
                return Err(wire_delete_blocked(
                    "delete_schematic_wire",
                    vec![duplicate_wire_uuid(uuid)],
                ))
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
fn wires_in_ranges(content: &str, ranges: &[(usize, usize)]) -> Vec<Wire> {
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

/// A no-connect marker's owner, as far as a placement change is concerned.
///
/// The marker is a sheet item at a coordinate, but what it means is "this pin
/// stays unconnected", so a placement change has to follow the *pin* (#626).
/// Coordinate coincidence cannot say which pin that is: two pins may share a
/// point and only one of them be moving.
///
/// The symbol instance UUID, the unit it places, and the pin number are the
/// native identity. Library-local pin geometry joins them because a number is
/// not unique on its own: one unit may declare the same pin number twice at
/// different local positions, and that geometry is invariant under a placement
/// change, so it separates them without ever separating a pin from itself. A
/// mutation that changes the symbol definition moves it, which is how a
/// replacement that renumbers the protected pin is refused rather than guessed
/// at. Two pins genuinely stacked on one local point share an identity and are
/// refused as unmappable — this key splits duplicates, it does not resolve
/// them.
///
/// Quantized with [`crate::tools::sch_connectivity::pt_key`], the crate's
/// coordinate equality key, rather than a private rounding.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PinIdentity {
    symbol_uuid: String,
    unit: u32,
    number: String,
    local_key: (i64, i64),
}

/// A placed pin, with the identity that survives a placement change.
struct IdentifiedPin {
    identity: PinIdentity,
    reference: String,
    at: (f64, f64),
}

/// Every placed pin with its identity.
///
/// Fails rather than answering short: a `lib_symbols` lookup that failed, or an
/// instance with no UUID, is stale state and not evidence that no pin is there.
/// [`reconcile_junctions_at`] draws the same distinction with `pins_known`,
/// more coarsely — it cannot see one symbol of ten failing to resolve.
fn identified_pins(
    tree: &copperpour_sexp::SexpNode,
    resolve: PinResolver,
) -> Result<Vec<IdentifiedPin>, NoConnectCarryError> {
    let unresolved = || NoConnectCarryError::Unmappable {
        reason: format!(
            "{}, so the pin each no-connect protects cannot be identified",
            crate::tools::UNRESOLVED_PIN_GEOMETRY
        ),
    };
    let grouped = resolve(tree).ok_or_else(unresolved)?;
    let mut pins = Vec::new();
    for (instance, placed) in grouped {
        let symbol_uuid = instance.uuid.clone().ok_or_else(unresolved)?;
        for (pin, transform) in placed {
            pins.push(IdentifiedPin {
                identity: PinIdentity {
                    symbol_uuid: symbol_uuid.clone(),
                    unit: instance.unit,
                    number: pin.number.clone(),
                    local_key: crate::tools::sch_connectivity::pt_key(pin.local_x, pin.local_y),
                },
                reference: instance.reference.clone(),
                at: pin_endpoint(&pin, transform),
            });
        }
    }
    Ok(pins)
}

/// A no-connect marker following its pin to where the pin has landed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct NoConnectCarry {
    pub(crate) uuid: String,
    pub(crate) from: (f64, f64),
    pub(crate) to: (f64, f64),
}

/// Why a placement change must refuse rather than write.
#[derive(Debug)]
pub(crate) enum NoConnectCarryError {
    /// The marker's pin does not map onto one arrival point.
    Ambiguous {
        target: String,
        candidates: Vec<String>,
    },
    /// The sheet cannot be read well enough to follow the marker at all.
    Unmappable { reason: String },
}

impl NoConnectCarryError {
    pub(crate) fn into_result(self, path: &std::path::Path) -> CallToolResult {
        match self {
            Self::Ambiguous { target, candidates } => {
                let reason = format!(
                    "the pin it protects does not map onto one arrival point: {}",
                    candidates.join(", ")
                );
                CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::AmbiguousTarget {
                        target: target.clone(),
                        candidates,
                    },
                    format!("refusing to move {target}: {reason}. Nothing was written."),
                )
            }
            Self::Unmappable { reason } => {
                let target = path.display().to_string();
                CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::StaleTarget {
                        target: target.clone(),
                        reason: reason.clone(),
                    },
                    format!(
                        "refusing to change placement in '{target}': {reason}. Nothing was written."
                    ),
                )
            }
        }
    }
}

/// How a marker is described when it is the subject of a refusal.
fn marker_label(uuid: &str, (x, y): (f64, f64)) -> String {
    format!("no-connect {uuid} at ({x}, {y})")
}

/// Plan where a placement change leaves each no-connect marker, given the
/// sheet before the change and the sheet the change produces.
///
/// [`reconcile_junctions_at`] refuses to add a dot where a no-connect sits,
/// but it looks at the point the pin *arrives* at while the marker is still at
/// the point the pin *left* — so on its own that guard misses exactly the case
/// it exists for, and a pin the user declared unconnected is wired into the
/// net it lands on (#626). The marker has to travel with the pin, in the same
/// write as the symbol, for the guard to see it.
///
/// A marker is carried only when the pins under it map one-to-one onto a
/// single arrival point. It refuses when:
///
/// * a pin under the marker is gone from the result or its identity no longer
///   resolves — a replacement that removes or renumbers the pin;
/// * the pins under the marker land on different points, one moving and one
///   staying say, where carrying it would strip the protection from the pin
///   left behind;
/// * carrying it would stack it on a marker it did not start with, leaving two
///   markers on one point and no way to tell which pin either belongs to.
///
/// A marker with no pin under it is already dangling and stays where it is;
/// that is ERC's to report, not this pass's to move.
///
/// Note this derives "which pins moved where" from pin *identity*, while
/// [`reconcile_junctions_at`]'s callers derive it from the symmetric
/// difference of pin *coordinates*. The identity derivation is the stricter
/// of the two — it sees a pin vacating a point another pin still occupies,
/// which the coordinate difference cannot. Folding the junction pass onto it
/// would change which dots that pass judges, so the two are kept apart here
/// and the unification tracked separately.
///
/// The gap that leaves: two pins of one symbol *swapping* coordinates — a
/// `Device:R` turned 180° — leave the coordinate sets equal, so the junction
/// pass gets no candidates and any dot between them stands. A marker carried
/// onto that dot then sits on a pin that is still on the net. Measured against
/// KiCad 10.0.6, the pin is on that net with or without this carry, so the
/// carry does not cause it; what changes is that ERC now reports it as
/// `no_connect_connected` instead of leaving a stranded marker and a silent
/// connection. Closing it needs the junction pass to take its candidates from
/// the identity derivation above.
///
/// A placement tool adopts this contract in three steps, in this order: plan
/// here, apply with [`carry_no_connects`] (typed model) or
/// [`apply_no_connect_carries`] (S-expression edits) in the same write as the
/// symbol, then report with [`observed_no_connect_moves`] after it. #622 and
/// #623 use the placement identity below; #625 uses the replacement variant
/// because changing a library symbol deliberately changes local pin geometry.
pub(crate) fn plan_no_connect_carry(
    before: &copperpour_sexp::SexpNode,
    after: &copperpour_sexp::SexpNode,
) -> Result<Vec<NoConnectCarry>, NoConnectCarryError> {
    plan_no_connect_carry_with(
        before,
        after,
        true,
        super::resolved_placed_pins_by_reference,
    )
}

/// Cleanup plans against the drawn sheet, so only selected body-style pins can
/// own a marker. The legacy placement and replacement tools keep their resolver.
pub(super) fn plan_drawn_no_connect_carry(
    before: &copperpour_sexp::SexpNode,
    after: &copperpour_sexp::SexpNode,
) -> Result<Vec<NoConnectCarry>, NoConnectCarryError> {
    plan_no_connect_carry_with(before, after, true, super::drawn_symbol_pins)
}

/// Follow a no-connect through a symbol replacement by the identity that the
/// replacement contract preserves: symbol UUID, unit, and pin number.
///
/// Local pin geometry is deliberately excluded because replacing a symbol is
/// allowed to move that pin. The one-to-one check remains strict: a removed,
/// renumbered, or duplicated pin produces zero or multiple arrivals and
/// refuses before any write rather than guessing correspondence (#625).
pub(crate) fn plan_no_connect_carry_for_replacement(
    before: &copperpour_sexp::SexpNode,
    after: &copperpour_sexp::SexpNode,
) -> Result<Vec<NoConnectCarry>, NoConnectCarryError> {
    plan_no_connect_carry_with(
        before,
        after,
        false,
        super::resolved_placed_pins_by_reference,
    )
}

type PinResolver = fn(&copperpour_sexp::SexpNode) -> Option<super::PlacedPinsByReference>;

fn plan_no_connect_carry_with(
    before: &copperpour_sexp::SexpNode,
    after: &copperpour_sexp::SexpNode,
    require_same_local_geometry: bool,
    resolve: PinResolver,
) -> Result<Vec<NoConnectCarry>, NoConnectCarryError> {
    const TOL: f64 = crate::tools::sch_connectivity::COINCIDENT_TOLERANCE;
    let coincident = |a: (f64, f64), b: (f64, f64)| {
        copperpour_sexp::geometry::points_coincident(a.0, a.1, b.0, b.1, TOL)
    };

    let mut markers: Vec<(String, (f64, f64))> = Vec::new();
    for node in before.find_all("no_connect") {
        let Some((x, y, _)) = parse_at(node) else {
            continue;
        };
        // An empty UUID counts as absent: the typed model reads a missing one
        // as "" and writes it back as (uuid ""), so accepting it would let the
        // typed path carry a marker the S-expression path refuses — and two of
        // them would share that one key.
        let Some(uuid) = node.find_str("uuid").filter(|uuid| !uuid.is_empty()) else {
            return Err(NoConnectCarryError::Unmappable {
                reason: format!("the no-connect at ({x}, {y}) has no UUID to follow"),
            });
        };
        markers.push((uuid.to_owned(), (x, y)));
    }
    if markers.is_empty() {
        return Ok(Vec::new());
    }

    let (before_pins, after_pins) = (
        identified_pins(before, resolve)?,
        identified_pins(after, resolve)?,
    );

    let mut carries: Vec<NoConnectCarry> = Vec::new();
    for (uuid, from) in &markers {
        let owners = before_pins.iter().filter(|p| coincident(p.at, *from));
        let mut arrivals: Vec<(&IdentifiedPin, (f64, f64))> = Vec::new();
        for owner in owners {
            let landed: Vec<&IdentifiedPin> = after_pins
                .iter()
                .filter(|p| {
                    p.identity.symbol_uuid == owner.identity.symbol_uuid
                        && p.identity.unit == owner.identity.unit
                        && p.identity.number == owner.identity.number
                        && (!require_same_local_geometry
                            || p.identity.local_key == owner.identity.local_key)
                })
                .collect();
            let [arrival] = landed[..] else {
                return Err(NoConnectCarryError::Unmappable {
                    reason: format!(
                        "{} is protected by {}, which the change leaves {} matching pins",
                        marker_label(uuid, *from),
                        pin_label(owner),
                        landed.len()
                    ),
                });
            };
            arrivals.push((owner, arrival.at));
        }
        // No pin under the marker: already dangling, and not this pass's to fix.
        let Some(&(_, to)) = arrivals.first() else {
            continue;
        };
        if arrivals.iter().any(|&(_, at)| !coincident(at, to)) {
            return Err(NoConnectCarryError::Ambiguous {
                target: marker_label(uuid, *from),
                candidates: sorted_labels(
                    arrivals
                        .iter()
                        .map(|(owner, at)| format!("{} -> ({}, {})", pin_label(owner), at.0, at.1)),
                ),
            });
        }
        if coincident(to, *from) {
            continue;
        }
        carries.push(NoConnectCarry {
            uuid: uuid.clone(),
            from: *from,
            to,
        });
    }

    // Where every marker ends up, so a carry cannot silently stack one marker
    // on another. Markers that started on one point stay a pair; a carry that
    // creates the pair is the outcome with no one-to-one reading.
    struct Landing<'a> {
        uuid: &'a str,
        from: (f64, f64),
        to: (f64, f64),
    }
    let landings: Vec<Landing<'_>> = markers
        .iter()
        .map(|(uuid, from)| Landing {
            uuid,
            from: *from,
            to: carries
                .iter()
                .find(|carry| carry.uuid == *uuid)
                .map_or(*from, |carry| carry.to),
        })
        .collect();
    for (index, landing) in landings.iter().enumerate() {
        for other in &landings[index + 1..] {
            if !coincident(landing.to, other.to) || coincident(landing.from, other.from) {
                continue;
            }
            // Whichever of the pair moved is the one being refused; if both
            // did, either names the collision as well as the other.
            let moved = carries
                .iter()
                .find(|carry| carry.uuid == landing.uuid || carry.uuid == other.uuid)
                .expect("a newly created collision has at least one carried marker");
            return Err(NoConnectCarryError::Ambiguous {
                target: marker_label(&moved.uuid, moved.from),
                candidates: sorted_labels([
                    marker_label(landing.uuid, landing.from),
                    marker_label(other.uuid, other.from),
                ]),
            });
        }
    }
    Ok(carries)
}

/// The refusal a caller raises when it cannot parse a sheet well enough to
/// follow its markers.
///
/// Shared so a caller's own parse failure is the same `stale_target` the
/// planner raises rather than a different kind of answer on each path.
pub(crate) fn no_connect_carry_unreadable(path: &std::path::Path) -> CallToolResult {
    NoConnectCarryError::Unmappable {
        reason: "the schematic cannot be re-parsed to follow its no-connect markers".into(),
    }
    .into_result(path)
}

/// The refusal a caller raises when a planned carry cannot be located in the
/// content it is about to write.
pub(crate) fn no_connect_carry_unwritable(path: &std::path::Path) -> CallToolResult {
    NoConnectCarryError::Unmappable {
        reason: "a no-connect marker that must travel with a pin cannot be located".into(),
    }
    .into_result(path)
}

/// Refusal candidates, ordered so a caller comparing two runs sees one list.
fn sorted_labels(labels: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut labels: Vec<String> = labels.into_iter().collect();
    labels.sort();
    labels
}

/// How a pin is named in a refusal: the reference a caller sees, plus the
/// identity behind it, because a pre-annotation sheet is all `R?`.
fn pin_label(pin: &IdentifiedPin) -> String {
    format!(
        "{} [{}] unit {} pin {}",
        pin.reference, pin.identity.symbol_uuid, pin.identity.unit, pin.identity.number
    )
}

/// Rewrite each carried marker's `(at …)` in `content`.
///
/// Returns `None` when a marker cannot be located, which the caller must treat
/// as a refusal: writing the placement change without its markers is the very
/// outcome this pass exists to prevent.
pub(crate) fn apply_no_connect_carries(
    content: String,
    carries: &[NoConnectCarry],
) -> Option<String> {
    if carries.is_empty() {
        return Some(content);
    }
    let ranges = no_connect_at_ranges(&content);
    let edits = carries
        .iter()
        .map(|carry| {
            let &(start, end) = ranges.get(carry.uuid.as_str())?;
            Some(SexpEdit::replace(
                start,
                end,
                format!("{} {}", fmt_f64(carry.to.0), fmt_f64(carry.to.1)),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(apply_edits(content, edits))
}

/// Every marker's UUID against the byte range of the coordinates inside its
/// `(at …)`.
///
/// Built in one pass: locating a marker costs a scan of the whole file, so a
/// per-carry lookup would rescan it once per marker moved.
fn no_connect_at_ranges(content: &str) -> std::collections::HashMap<&str, (usize, usize)> {
    let mut ranges = std::collections::HashMap::new();
    for start in find_block_starts(content, "no_connect") {
        let Some((_, end)) = find_balanced_block(content, start) else {
            continue;
        };
        let block = &content[start..end];
        let Some(uuid) = parse_sexp(block)
            .ok()
            .as_ref()
            .and_then(|node| node.find_str("uuid"))
            .and_then(|uuid| block.find(uuid).map(|at| &block[at..at + uuid.len()]))
        else {
            continue;
        };
        let Some(at_rel) = block.find("(at ").map(|offset| offset + "(at ".len()) else {
            continue;
        };
        let Some(close_rel) = block[at_rel..].find(')') else {
            continue;
        };
        ranges.insert(uuid, (start + at_rel, start + at_rel + close_rel));
    }
    ranges
}

/// Move the no-connect markers a placement change relocates, in the same
/// mutation as the symbols themselves.
///
/// `before_source` is the sheet as it was loaded; `sch` already carries the
/// placement change but has not been written. The markers are applied to `sch`
/// so one `overwrite` commits symbol and marker together — a marker written
/// separately would leave a window where the pin is on a net it was declared
/// off (#626).
///
/// This is the typed-model half of the apply step;
/// [`apply_no_connect_carries`] is the S-expression half. Refuses before any
/// write when a marker's pin cannot be followed one-to-one, and returns the
/// carries for the caller to confirm against the written file with
/// [`observed_no_connect_moves`].
pub(crate) fn carry_no_connects(
    path: &std::path::Path,
    before_source: &str,
    sch: &mut cse::Schematic,
) -> Result<Vec<NoConnectCarry>, CallToolResult> {
    if sch.no_connects.is_empty() {
        return Ok(Vec::new());
    }
    let after_source = sch.to_source();
    let (Ok(before), Ok(after)) = (parse_sexp(before_source), parse_sexp(&after_source)) else {
        return Err(no_connect_carry_unreadable(path));
    };
    let carries =
        plan_no_connect_carry(&before, &after).map_err(|error| error.into_result(path))?;
    for carry in &carries {
        let Some(marker) = sch
            .no_connects
            .iter_mut()
            .find(|marker| marker.uuid == carry.uuid)
        else {
            return Err(no_connect_carry_unwritable(path));
        };
        marker.x = carry.to.0;
        marker.y = carry.to.1;
    }
    Ok(carries)
}

/// The marker moves as the written file records them.
///
/// Planned positions are not evidence: a move is reported only where the file
/// now has that marker at that point, and a marker the readback cannot find
/// there makes the whole mutation's outcome uncertain rather than a success
/// with a footnote.
pub(crate) fn observed_no_connect_moves(
    path: &std::path::Path,
    operation: &str,
    carries: &[NoConnectCarry],
) -> anyhow::Result<Result<Vec<serde_json::Value>, CallToolResult>> {
    if carries.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let content = read_consistent(path)?;
    let Ok(tree) = parse_sexp(&content) else {
        return Ok(Err(crate::tools::mutation_outcome_uncertain(
            path,
            operation,
            "the written schematic cannot be parsed to confirm the no-connect markers moved",
        )));
    };
    let markers = tree.find_all("no_connect");
    let mut moves = Vec::new();
    for carry in carries {
        let landed = markers.iter().find_map(|node| {
            (node.find_str("uuid") == Some(carry.uuid.as_str()))
                .then(|| copperpour_sexp::schematic::parse_at(node))
                .flatten()
        });
        let Some((x, y, _)) = landed.filter(|&(x, y, _)| {
            copperpour_sexp::geometry::points_coincident(x, y, carry.to.0, carry.to.1, 0.01)
        }) else {
            return Ok(Err(crate::tools::mutation_outcome_uncertain(
                path,
                operation,
                format!(
                    "no-connect {} is not at ({}, {}) in the written file, so the pin it protects may be on a net",
                    carry.uuid, carry.to.0, carry.to.1
                ),
            )));
        };
        moves.push(json!({
            "uuid": carry.uuid,
            "from": { "x": carry.from.0, "y": carry.from.1 },
            "to": { "x": x, "y": y }
        }));
    }
    Ok(Ok(moves))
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

fn reconcile_junctions(
    content: String,
    points: &[(f64, f64)],
    wire_points: Option<&[(f64, f64)]>,
) -> (String, usize, usize) {
    use super::sch_connectivity::schematic_point;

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
                    schematic_point(d.at.0, d.at.1) == schematic_point(px, py)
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
fn prune_orphaned_junctions(content: String, removed: &[Wire]) -> (String, usize) {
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
    use super::sch_connectivity::{schematic_point, schematic_point_on_wire};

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

async fn handle_batch_delete_wire(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

fn duplicate_wire_uuid(uuid: &str) -> String {
    format!("Wire UUID '{uuid}' is shared by multiple wires; repair the duplicate UUIDs")
}

fn wire_delete_blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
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
fn wire_uuid_index(content: &str) -> std::collections::HashMap<String, Option<(usize, usize)>> {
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

fn wire_block_with_leading_whitespace(
    content: &str,
    contained_offset: usize,
) -> Option<(usize, usize)> {
    let (wire_start, _) = find_enclosing_block(content, "wire", contained_offset)?;
    find_block_with_leading_whitespace(content, wire_start)
}

fn find_wire_block_by_endpoints(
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

async fn handle_split_wire_at_point(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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
            ))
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
        return Ok(super::sch_components::malformed_schematic_error(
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

async fn handle_add_net_label(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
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
    let rotation = opt_f64(args, "rotation").unwrap_or(0.0);
    let label_type = opt_str(args, "label_type").unwrap_or("net_label");
    // KiCad cannot load a sheet whose label has a shape it does not know, and
    // indexes past its hierarchical label shapes drawing a flag shape.
    let shapes = super::sch_hierarchy::ALLOWED_PIN_TYPES;
    let shape = match &args["shape"] {
        serde_json::Value::Null => "input",
        given => match given.as_str().filter(|shape| shapes.contains(shape)) {
            Some(shape) => shape,
            None => {
                let reason = format!("{given} is not one of {}", shapes.join(", "));
                return Ok(crate::tools::invalid_arg("shape", &reason));
            }
        },
    };

    let mut sch = cse::Schematic::load(&sch_path)?;
    push_net_label(&mut sch, label_type, &net, shape, (x, y), rotation);
    sch.overwrite()?;

    Ok(CallToolResult::json(
        &json!({ "added_label": net, "type": label_type, "x": x, "y": y }),
    ))
}

/// The `label_type`s `add_schematic_net_label` writes, in `LABEL_TAGS` order.
pub(crate) const LABEL_TYPES: [&str; 3] = ["net_label", "global_label", "hierarchical_label"];

/// Add one label to `sch` as `add_schematic_net_label` writes it; a
/// `label_type` it does not know is a plain label, and only a global or
/// hierarchical label takes `shape`.
fn push_net_label(
    sch: &mut cse::Schematic,
    label_type: &str,
    net: &str,
    shape: &str,
    (x, y): (f64, f64),
    rotation: f64,
) {
    // set_rotation also writes the (effects … (justify …)) block. justify is
    // what turns the text away from the anchor, so a label created without one
    // renders backwards at 180°/270°, over whatever it points at.
    match label_type {
        "global_label" => {
            sch.add_global_label(net, shape, x, y);
            let idx = sch.global_labels.len() - 1;
            if let Some(gl) = sch.global_labels.get_mut(idx) {
                gl.set_rotation(rotation);
            }
        }
        "hierarchical_label" => {
            sch.add_hierarchical_label(net, shape, x, y);
            let idx = sch.hierarchical_labels.len() - 1;
            if let Some(hl) = sch.hierarchical_labels.get_mut(idx) {
                hl.set_rotation(rotation);
            }
        }
        _ => {
            let label = sch.add_label(net, x, y);
            label.set_rotation(rotation);
        }
    }
}

/// One entry of `batch_add_schematic_net_label`'s `labels`.
struct LabelRequest<'a> {
    net: &'a str,
    x: f64,
    y: f64,
    rotation: f64,
    label_type: &'a str,
    shape: Option<&'a str>,
}

impl<'a> LabelRequest<'a> {
    /// `labels[index]`, or the refusal naming its field. Dispatch checks the
    /// schema first; a direct call gets the same answers here.
    fn parse(label: &'a serde_json::Value, index: usize) -> Result<Self, CallToolResult> {
        let refuse = |key: &str, reason: &str| {
            crate::tools::invalid_arg(&format!("labels[{index}].{key}"), reason)
        };
        let number = |key: &str| {
            label[key]
                .as_f64()
                .ok_or_else(|| refuse(key, "missing or not a number"))
        };
        let one_of = |key: &str, allowed: &[&str]| match &label[key] {
            serde_json::Value::Null => Ok(None),
            value => value
                .as_str()
                .filter(|v| allowed.contains(v))
                .map(Some)
                .ok_or_else(|| refuse(key, &format!("must be one of {}", allowed.join(", ")))),
        };
        let net = label["net"]
            .as_str()
            .ok_or_else(|| refuse("net", "missing or not a string"))?;
        let (x, y) = (number("x")?, number("y")?);
        let rotation = match label["rotation"] {
            serde_json::Value::Null => 0.0,
            _ => number("rotation")?,
        };
        let label_type = one_of("label_type", &LABEL_TYPES)?.unwrap_or("net_label");
        let shape = one_of("shape", super::sch_hierarchy::ALLOWED_PIN_TYPES)?;
        // KiCad's format gives a plain label no shape, so one would be dropped.
        if label_type == "net_label" && shape.is_some() {
            return Err(refuse(
                "shape",
                "a net_label has no shape; only a global or hierarchical label takes one",
            ));
        }
        Ok(Self {
            net,
            x,
            y,
            rotation,
            label_type,
            shape,
        })
    }
}

/// A label as a written file holds it.
struct PlacedLabel {
    label_type: &'static str,
    net: String,
    x: f64,
    y: f64,
    rotation: f64,
    shape: Option<String>,
    uuid: Option<String>,
}

impl PlacedLabel {
    fn is(&self, label_type: &str, net: &str, at: (f64, f64, f64), shape: Option<&str>) -> bool {
        self.label_type == label_type
            && self.net == net
            && same_point(self.x, at.0)
            && same_point(self.y, at.1)
            && same_point(self.rotation, at.2)
            && self.shape.as_deref() == shape
    }

    fn answers(&self, request: &LabelRequest) -> bool {
        let shape = (request.label_type != "net_label").then(|| request.shape.unwrap_or("input"));
        self.is(
            request.label_type,
            request.net,
            (request.x, request.y, request.rotation),
            shape,
        )
    }
}

/// Every label on the sheet `tree`.
fn placed_labels(tree: &copperpour_sexp::parser::SexpNode) -> Vec<PlacedLabel> {
    let mut labels = Vec::new();
    for (tag, label_type) in LABEL_TAGS.into_iter().zip(LABEL_TYPES) {
        for node in tree.find_all(tag) {
            let (x, y, rotation) = parse_at(node).unwrap_or((0.0, 0.0, 0.0));
            labels.push(PlacedLabel {
                label_type,
                net: node
                    .get(1)
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_owned(),
                x,
                y,
                rotation,
                shape: node.find_str("shape").map(str::to_owned),
                uuid: node.find_str("uuid").map(str::to_owned),
            });
        }
    }
    labels
}

/// What `after` gained over `before`, one entry per request in its order,
/// when that is exactly `requests` and every label `before` held is still
/// there unchanged; `None` otherwise.
fn added_labels(
    before: &[PlacedLabel],
    after: &[PlacedLabel],
    requests: &[LabelRequest],
) -> Option<Vec<serde_json::Value>> {
    let mut pool: Vec<&PlacedLabel> = after.iter().collect();
    for old in before {
        let at = (old.x, old.y, old.rotation);
        let same = |l: &PlacedLabel| l.is(old.label_type, &old.net, at, old.shape.as_deref());
        // An old label without a uuid takes one without a uuid first, so a
        // new label just like it keeps its own uuid in `added`.
        let i = match old.uuid {
            Some(_) => pool.iter().position(|l| same(l) && l.uuid == old.uuid),
            None => pool
                .iter()
                .position(|l| same(l) && l.uuid.is_none())
                .or_else(|| pool.iter().position(|l| same(l))),
        }?;
        pool.swap_remove(i);
    }
    let added = requests
        .iter()
        .map(|request| {
            let label = pool.swap_remove(pool.iter().position(|l| l.answers(request))?);
            Some(json!({
                "net": label.net,
                "label_type": label.label_type,
                "shape": label.shape,
                "x": label.x,
                "y": label.y,
                "rotation": label.rotation,
                "uuid": label.uuid
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    pool.is_empty().then_some(added)
}

pub(crate) async fn handle_batch_add_schematic_net_label(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "batch_add_schematic_net_label";
    let sch_path = get_path(args, "schematic")?;
    let labels = match require_array(args, "labels") {
        Ok(a) => a,
        Err(e) => return Ok(e),
    };
    // Check every label before touching the file, as batch_add_wire does, so
    // a malformed batch changes nothing.
    let mut requests = Vec::with_capacity(labels.len());
    for (index, label) in labels.iter().enumerate() {
        match LabelRequest::parse(label, index) {
            Ok(request) => requests.push(request),
            Err(refusal) => return Ok(refusal),
        }
    }

    let (content, tree) = read_schematic(&sch_path)?;
    if requests.is_empty() {
        return Ok(CallToolResult::json(
            &json!({ "added_count": 0, "added": [] }),
        ));
    }
    let before = placed_labels(&tree);
    let mut sch = cse::Schematic::from_source(&sch_path, content)?;
    for request in &requests {
        let shape = request.shape.unwrap_or("input");
        let at = (request.x, request.y);
        push_net_label(
            &mut sch,
            request.label_type,
            request.net,
            shape,
            at,
            request.rotation,
        );
    }
    #[cfg(test)]
    crate::tools::write_hook::run(&sch_path);
    // Revision-checked against `content`: a save in between refuses the write.
    if let Err(error) = sch.overwrite() {
        if let Some(refusal) = crate::tools::unwritten_schematic_refusal(OPERATION, &error) {
            return Ok(refusal);
        }
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            OPERATION,
            format!("schematic persistence failed: {error}"),
        ));
    }

    let uncertain =
        |reason: String| crate::tools::mutation_outcome_uncertain(&sch_path, OPERATION, reason);
    let written = match read_schematic(&sch_path) {
        Ok((_, written)) => written,
        Err(error) => {
            return Ok(uncertain(format!(
                "the sheet could not be read back: {error}"
            )))
        }
    };
    let Some(added) = added_labels(&before, &placed_labels(&written), &requests) else {
        return Ok(uncertain(
            "the written file does not hold exactly the requested labels beside the ones it had"
                .to_owned(),
        ));
    };
    Ok(CallToolResult::json(&json!({
        "added_count": added.len(),
        "added": added
    })))
}

async fn handle_delete_net_label(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let target_x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let target_y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();

    let labels = find_label_blocks(&content);
    let named: Vec<&LabelBlock> = labels.iter().filter(|l| l.net == net).collect();

    if named.is_empty() {
        return Ok(stale_item(
            format!("label '{net}' at ({target_x}, {target_y})"),
            format!("No label named '{}' in this schematic", net),
        ));
    }

    // Exact position match. Deleting the *nearest* label instead would silently
    // remove a same-named label elsewhere on the sheet — same-named labels are
    // how KiCAD joins nets, so they are the normal case, not an edge case.
    let matched: Vec<&&LabelBlock> = named
        .iter()
        .filter(|l| same_point(l.x, target_x) && same_point(l.y, target_y))
        .collect();

    let label = match matched.as_slice() {
        [one] => **one,
        [] => {
            let positions: Vec<String> = named
                .iter()
                .map(|l| format!("{} at ({}, {})", l.kind, l.x, l.y))
                .collect();
            return Ok(stale_item(
                format!("label '{net}' at ({target_x}, {target_y})"),
                format!(
                    "No label '{}' at ({}, {}). Found {} label(s) named '{}': {}",
                    net,
                    target_x,
                    target_y,
                    named.len(),
                    net,
                    positions.join("; ")
                ),
            ));
        }
        _ => {
            // Not ambiguous_target: this tool takes no uuid to choose by.
            let message = format!(
                "{} labels named '{}' share position ({}, {}) — delete by uuid is not \
                 supported yet; remove the duplicates in eeschema",
                matched.len(),
                net,
                target_x,
                target_y
            );
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "delete_schematic_net_label".to_string(),
                    reasons: vec![message.clone()],
                },
                message,
            ));
        }
    };

    let (del_start, del_end) = find_block_with_leading_whitespace(&content, label.start)
        .ok_or_else(|| anyhow::anyhow!("Cannot parse label block"))?;

    let kind = label.kind;
    let edits = vec![SexpEdit::delete(del_start, del_end)];
    let new_content = apply_edits(content, edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::json(&json!({
        "deleted_label": net,
        "type": kind,
        "at": { "x": target_x, "y": target_y }
    })))
}

/// One label block located in the raw file text.
struct LabelBlock {
    /// Byte offset of the block's opening paren.
    start: usize,
    /// Byte offset just past the block's closing paren.
    end: usize,
    /// S-expression tag: `label`, `global_label`, or `hierarchical_label`.
    kind: &'static str,
    net: String,
    x: f64,
    y: f64,
    /// The label's own `(uuid …)`.
    uuid: Option<String>,
}

/// KiCAD's three label tags. `label` is the plain net label — the type
/// `add_schematic_net_label` writes by default. (`net_label` is this codebase's
/// internal name for it and never appears in a .kicad_sch.)
pub(super) const LABEL_TAGS: [&str; 3] = ["label", "global_label", "hierarchical_label"];

/// Locate every label block in `content` by scanning forward for the label tags
/// and parsing each block, rather than searching for a name string and walking
/// backwards — a quoted net name also appears in symbol properties, pin names,
/// and sheet pins, and walking back from one of those lands on an unrelated
/// block.
fn find_label_blocks(content: &str) -> Vec<LabelBlock> {
    let mut out = Vec::new();
    for kind in LABEL_TAGS {
        for start in find_block_starts(content, kind) {
            let Some((bs, be)) = find_balanced_block(content, start) else {
                continue;
            };
            let Ok(node) = parse_sexp(&content[bs..be]) else {
                continue;
            };
            // (label "NAME" (at X Y ROT) …) — the name is the first argument,
            // and (at) is a direct child, so a nested (at) on a global label's
            // intersheet-refs property can't be mistaken for the anchor.
            let Some(net) = node.get(1).and_then(|n| n.as_str()) else {
                continue;
            };
            let Some((x, y, _)) = parse_at(&node) else {
                continue;
            };
            out.push(LabelBlock {
                start: bs,
                end: be,
                kind,
                net: net.to_string(),
                x,
                y,
                uuid: node.find_str("uuid").map(str::to_string),
            });
        }
    }
    out
}

/// Compare schematic coordinates. KiCAD stores mm to 4 decimals, so this is an
/// exact match in practice while tolerating float round-trip noise.
pub(super) fn same_point(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

async fn handle_rotate_label(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let target = match LabelRef::parse(args, "") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let rotation = match require_f64(args, "rotation") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let turn = match turn_label(&content, &target, rotation)? {
        Ok(turn) => turn,
        Err(refusal) => return Ok(refusal.into_result(None)),
    };
    let new_content = apply_edits(content, turn.edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::json(&turn.reply))
}

/// One label turned as `rotate_schematic_label` turns it.
struct LabelTurn {
    /// Byte offset of the label's block in the text it was found in.
    start: usize,
    edits: Vec<SexpEdit>,
    /// What `rotate_schematic_label` answers.
    reply: serde_json::Value,
}

/// How a rotate names its label: by `uuid` alone, or by `net` with `x` and
/// `y`, as `rename_schematic_net_label` names one label.
enum LabelRef<'a> {
    Uuid(&'a str),
    At { net: &'a str, x: f64, y: f64 },
}

impl<'a> LabelRef<'a> {
    /// The label `args` names, or the refusal naming its field, worded as
    /// `rename_schematic_net_label` words it. `item` prefixes the field: empty
    /// for `rotate_schematic_label`, `labels[1].` for a batch item.
    fn parse(args: &'a serde_json::Value, item: &str) -> Result<Self, CallToolResult> {
        let refuse =
            |key: &str, reason: &str| crate::tools::invalid_arg(&format!("{item}{key}"), reason);
        let given = |key: &str| !args[key].is_null();
        if let Some(uuid) = opt_str(args, "uuid") {
            if ["net", "x", "y"].iter().any(|key| given(key)) {
                return Err(refuse(
                    "uuid",
                    "is given alone; net with x and y chooses the label instead",
                ));
            }
            return Ok(Self::Uuid(uuid));
        }
        let net = require_str(args, "net")
            .map_err(|_| refuse("net", "give uuid, or net with x and y"))?;
        if !given("x") && !given("y") {
            return Err(refuse("net", "goes with x and y"));
        }
        let number = |key: &str| {
            args[key]
                .as_f64()
                .ok_or_else(|| refuse(key, "missing or not a number"))
        };
        Ok(Self::At {
            net,
            x: number("x")?,
            y: number("y")?,
        })
    }
}

/// A label `turn_label` could not uniquely select.
struct LabelRefusal {
    target: String,
    message: String,
    candidates: Option<Vec<String>>,
}

impl LabelRefusal {
    fn into_result(self, batch_index: Option<usize>) -> CallToolResult {
        let message = match batch_index {
            Some(i) => format!("labels[{i}]: {}. No label was rotated.", self.message),
            None => self.message,
        };
        match self.candidates {
            Some(candidates) => CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: self.target,
                    candidates,
                },
                message,
            ),
            None => stale_item(self.target, message),
        }
    }
}

/// The edits that turn the label `target` names in `content` to `rotation`,
/// or why it could not be uniquely selected.
fn turn_label(
    content: &str,
    target: &LabelRef,
    rotation: f64,
) -> anyhow::Result<Result<LabelTurn, LabelRefusal>> {
    let labels = find_label_blocks(content);
    let (label, x, y) = match *target {
        LabelRef::Uuid(uuid) => {
            let Some(label) = labels.iter().find(|l| l.uuid.as_deref() == Some(uuid)) else {
                return Ok(Err(LabelRefusal {
                    target: format!("label {uuid}"),
                    message: format!("No label with uuid '{uuid}' in this schematic"),
                    candidates: None,
                }));
            };
            (label, label.x, label.y)
        }
        LabelRef::At { net, x, y } => {
            let named: Vec<&LabelBlock> = labels.iter().filter(|l| l.net == net).collect();
            let here: Vec<_> = named
                .iter()
                .copied()
                .filter(|l| same_point(l.x, x) && same_point(l.y, y))
                .collect();
            let Some(&label) = here.first() else {
                let positions: Vec<String> = named
                    .iter()
                    .map(|l| format!("{} at ({}, {})", l.kind, l.x, l.y))
                    .collect();
                return Ok(Err(LabelRefusal {
                    target: format!("label '{net}' at ({x}, {y})"),
                    message: if positions.is_empty() {
                        format!("No label named '{}' in this schematic", net)
                    } else {
                        format!(
                            "No label '{}' at ({}, {}). Found: {}",
                            net,
                            x,
                            y,
                            positions.join("; ")
                        )
                    },
                    candidates: None,
                }));
            };
            if here.len() > 1 {
                return Ok(Err(LabelRefusal {
                    target: format!("label '{net}' at ({x}, {y})"),
                    message: format!(
                        "{} labels named '{net}' share ({x}, {y}); choose the label by uuid",
                        here.len()
                    ),
                    candidates: Some(here.iter().filter_map(|l| l.uuid.clone()).collect()),
                }));
            }
            (label, x, y)
        }
    };
    let net = label.net.as_str();

    let (block_start, block_end) = find_balanced_block(content, label.start)
        .ok_or_else(|| anyhow::anyhow!("Cannot parse label block"))?;
    let block = &content[block_start..block_end];
    // The label's own children, never a text match: the name, or a global
    // label's Intersheetrefs field, can hold `(at `, `(justify ` or `(uuid`
    // too, and editing that text renames the label and leaves it unturned
    // (#94).
    let child = |source: &str, parent: &str, tag: &str| {
        copperpour_sexp::writer::direct_children_with_tag(source, parent, tag)
            .into_iter()
            .next()
    };

    let mut edits = Vec::new();

    // 1. The (at X Y ROT) anchor.
    let (at_start, at_end) =
        child(block, label.kind, "at").ok_or_else(|| anyhow::anyhow!("No (at) in label block"))?;
    edits.push(SexpEdit::replace(
        block_start + at_start,
        block_start + at_end,
        format!("(at {x} {y} {rotation})"),
    ));

    // 2. The justify, which is what actually turns the text — rotating the
    //    anchor alone leaves the text running back over whatever the label
    //    points at. Plain labels also carry `bottom` to lift text off the wire.
    let plain = label.kind == "label";
    let justify = copperpour_sexp::schematic::label_justify(rotation);
    let justify_sexp = if plain {
        format!("(justify {justify} bottom)")
    } else {
        format!("(justify {justify})")
    };

    let effects = child(block, label.kind, "effects");
    let old_justify = effects.and_then(|(e_start, e_end)| {
        child(&block[e_start..e_end], "effects", "justify")
            .map(|(j_start, j_end)| (e_start + j_start, e_start + j_end))
    });
    if let Some((j_start, j_end)) = old_justify {
        // Replace the existing justify in place.
        edits.push(SexpEdit::replace(
            block_start + j_start,
            block_start + j_end,
            justify_sexp,
        ));
    } else if let Some((_, e_end)) = effects {
        // An effects block with no justify — add one just inside it.
        edits.push(SexpEdit::insert(
            block_start + e_end - 1,
            format!(" {justify_sexp}"),
        ));
    } else {
        // No effects at all — the shape add_schematic_net_label used to write.
        // Insert a complete block where eeschema puts it: before the uuid,
        // matching that line's indentation.
        let insert_at = child(block, label.kind, "uuid")
            .map(|(start, _)| block_start + start)
            .unwrap_or(block_end - 1);
        let line_start = content[..insert_at]
            .rfind('\n')
            .map(|p| p + 1)
            .unwrap_or(insert_at);
        let indent: String = content[line_start..insert_at]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        edits.push(SexpEdit::insert(
            insert_at,
            format!("(effects (font (size 1.27 1.27)) {justify_sexp})\n{indent}"),
        ));
    }

    Ok(Ok(LabelTurn {
        start: label.start,
        edits,
        reply: json!({
            "rotated_label": net,
            "type": label.kind,
            "rotation": rotation,
            "justify": justify
        }),
    }))
}

pub(super) async fn handle_move_schematic_label(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let coordinate = |key| {
        let raw = require_f64(args, key)?;
        // Like KiCad, write zero without a sign when rounding crosses zero.
        let rounded = (raw * 10_000.0).round() / 10_000.0 + 0.0;
        if rounded.abs() > MAX_LABEL_COORDINATE_MM {
            return Err(crate::tools::invalid_arg(
                key,
                "position is outside KiCad's schematic coordinate range",
            ));
        }
        Ok(rounded)
    };
    let plan = || {
        Ok((
            require_str(args, "uuid")?,
            coordinate("x")?,
            coordinate("y")?,
        ))
    };
    let (uuid, x, y) = match plan() {
        Ok(plan) => plan,
        Err(error) => return Ok(error),
    };
    let (source, tree) = read_schematic(&sch_path)?;
    let target = format!("label {uuid}");
    let stale = || {
        stale_item(
            &target,
            format!("No usable label with UUID '{uuid}' in this schematic"),
        )
    };
    if tree.head() != Some("kicad_sch") {
        return Ok(stale());
    }
    // KiCad's UUID registry includes nested items such as symbol pins.
    let mut candidates = Vec::new();
    label_uuid_owners(&tree, uuid, &mut candidates);
    if candidates.len() > 1 {
        return Ok(LabelRefusal {
            target,
            message: format!("UUID '{uuid}' is shared by multiple schematic items"),
            candidates: Some(candidates),
        }
        .into_result(None));
    }
    let Some((node, kind, (start, end))) = find_direct_child_blocks(&source, "kicad_sch")
        .into_iter()
        .find_map(|range @ (start, end)| {
            let node = parse_sexp(&source[start..end]).ok()?;
            let kind = LABEL_TAGS
                .into_iter()
                .find(|&tag| node.head() == Some(tag))?;
            node.find_str("uuid")
                .is_some_and(|saved| same_label_uuid(saved, uuid))
                .then_some((node, kind, range))
        })
    else {
        return Ok(stale());
    };
    if node.find_all("uuid").len() != 1 {
        return Ok(stale_item(
            &target,
            "The saved label has more than one UUID record",
        ));
    }
    if node.find_all("at").len() != 1 {
        return Ok(stale_item(
            &target,
            "The saved label does not have exactly one anchor",
        ));
    }
    let Some((old_x, old_y, _)) = parse_at(&node) else {
        return Ok(stale());
    };
    let moved = (old_x, old_y) != (x, y);
    let (saved_x, saved_y) = if moved {
        let (dx, dy) = (x - old_x, y - old_y);
        let block = &source[start..end];
        let mut edits = label_offset_edits(block, (0, block.len()), kind, dx, dy)?;
        // Legacy global labels store their intersheet reference as (iref X Y).
        for (start, end) in direct_children_with_tag(block, kind, "iref") {
            edits.push(offset_position(&block[start..end], "iref", start, dx, dy)?);
        }
        // The first edit is the separately checked anchor. A field can still
        // leave KiCad's range when the anchor is in range.
        for edit in edits.iter().skip(1) {
            let at = parse_sexp(&edit.replacement)?;
            for (index, axis) in [(1, "x"), (2, "y")] {
                if !at
                    .get_f64(index)
                    .is_some_and(|value| value.abs() <= MAX_LABEL_COORDINATE_MM)
                {
                    return Ok(crate::tools::invalid_arg(
                        axis,
                        "the destination would move a label field outside KiCad's coordinate range",
                    ));
                }
            }
        }
        let changed_count = edits.len();
        let changed = apply_edits(block.to_owned(), edits);
        let written = parse_sexp(&changed)?;
        let Some((saved_x, saved_y, _)) = parse_at(&written).filter(|p| (p.0, p.1) == (x, y))
        else {
            return Ok(stale_item(
                &target,
                "Cannot place the saved label at the requested position",
            ));
        };
        let field_positions: usize = node
            .find_all("property")
            .iter()
            .map(|p| p.find_all("at").len())
            .sum();
        let positions = 1 + node.find_all("iref").len() + field_positions;
        if changed_count != positions {
            return Ok(stale_item(
                &target,
                "Cannot carry all saved label field positions",
            ));
        }
        let next = apply_edits(source.clone(), vec![SexpEdit::replace(start, end, changed)]);
        // The writer verifies these exact bytes under the document lock.
        write_atomic_if_unchanged(&sch_path, &source, &next)?;
        (saved_x, saved_y)
    } else {
        (old_x, old_y)
    };
    Ok(CallToolResult::json(&json!({
        "uuid": node.find_str("uuid"),
        "moved": moved,
        "x": saved_x,
        "y": saved_y,
    })))
}

// `parseInternalUnits` in KiCad clamps to INT_MAX * 0.7071 before rounding
// to the nearest 0.0001 mm.
const MAX_LABEL_COORDINATE_MM: f64 = 151_848.568_7;

fn same_label_uuid(left: &str, right: &str) -> bool {
    fn kiid(id: &str) -> Option<uuid::Uuid> {
        // KiCad's KIID constructor zero-extends legacy hex timestamps.
        if id.len() <= 8 {
            return u32::from_str_radix(id, 16)
                .ok()
                .filter(|_| id.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .map(|stamp| uuid::Uuid::from_u128(stamp.into()));
        }
        // Boost also accepts braces around the simple (unhyphenated) form.
        let bare = id.strip_prefix('{').and_then(|id| id.strip_suffix('}'));
        let digits = bare.unwrap_or(id);
        match digits.len() {
            32 | 36 => uuid::Uuid::parse_str(digits).ok(),
            _ => None,
        }
    }
    match (kiid(left), kiid(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left == right,
    }
}

fn label_uuid_owners(node: &SexpNode, uuid: &str, owners: &mut Vec<String>) {
    for child in node.children().unwrap_or_default() {
        if child.head() == Some("uuid")
            && child
                .get(1)
                .and_then(SexpNode::as_str)
                .is_some_and(|saved| same_label_uuid(saved, uuid))
        {
            owners.push(node.head().unwrap_or("item").to_owned());
        }
        label_uuid_owners(child, uuid, owners);
    }
}

async fn handle_move_labels_by_offset(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let dx = match require_f64(args, "dx") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let dy = match require_f64(args, "dy") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let labels = find_label_blocks(&content);
    let matching: Vec<&LabelBlock> = labels.iter().filter(|l| l.net == net).collect();
    if matching.is_empty() {
        return Ok(stale_item(
            format!("label '{net}'"),
            format!("No label named '{}' in this schematic", net),
        ));
    }

    let mut edits = Vec::new();
    for label in &matching {
        edits.extend(label_offset_edits(
            &content,
            (label.start, label.end),
            label.kind,
            dx,
            dy,
        )?);
    }

    let targets: Vec<(f64, f64)> = matching
        .iter()
        .map(|l| (round6(l.x + dx), round6(l.y + dy)))
        .collect();
    let new_content = apply_edits(content, edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    if !labels_landed(&read_consistent(&sch_path)?, &net, &targets) {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            "move_labels_by_offset",
            format!("the written file does not hold every '{net}' label at its moved anchor"),
        ));
    }
    Ok(CallToolResult::json(
        &json!({ "moved_labels": targets.len(), "net": net }),
    ))
}

/// Whether `content` holds exactly one `net` label at each of `targets`, and
/// no other label of that name.
fn labels_landed(content: &str, net: &str, targets: &[(f64, f64)]) -> bool {
    let mut missing = targets.to_vec();
    for label in find_label_blocks(content).iter().filter(|l| l.net == net) {
        let Some(i) = missing
            .iter()
            .position(|&(x, y)| same_point(label.x, x) && same_point(label.y, y))
        else {
            return false;
        };
        missing.swap_remove(i);
    }
    missing.is_empty()
}

/// Edits that move one label block by `(dx, dy)`: its anchor and each field's
/// position, as KiCad's own move does. Only direct children are edited, so a
/// label or field value that reads `(at …)` is left alone (#803).
fn label_offset_edits(
    content: &str,
    (block_start, block_end): (usize, usize),
    kind: &str,
    dx: f64,
    dy: f64,
) -> anyhow::Result<Vec<SexpEdit>> {
    let block = &content[block_start..block_end];
    let mut ats = direct_children_with_tag(block, kind, "at");
    for (start, end) in direct_children_with_tag(block, kind, "property") {
        let fields = direct_children_with_tag(&block[start..end], "property", "at");
        ats.extend(fields.into_iter().map(|(s, e)| (start + s, start + e)));
    }
    ats.into_iter()
        .map(|(start, end)| offset_position(&block[start..end], "at", block_start + start, dx, dy))
        .collect()
}

/// Move a coordinate block, found at byte `offset` of the file, by
/// `(dx, dy)`, keeping any rotation after the coordinates.
fn offset_position(
    at: &str,
    tag: &str,
    offset: usize,
    dx: f64,
    dy: f64,
) -> anyhow::Result<SexpEdit> {
    let malformed = || anyhow::anyhow!("Malformed {at}");
    let body = at
        .strip_prefix('(')
        .and_then(|s| s.strip_prefix(tag))
        .and_then(|s| s.strip_suffix(')'))
        .ok_or_else(malformed)?;
    let mut parts = body.split_whitespace();
    let mut coord = || parts.next().and_then(|s| s.parse::<f64>().ok());
    let (Some(x), Some(y)) = (coord(), coord()) else {
        return Err(malformed());
    };
    let mut tokens = vec![round6(x + dx).to_string(), round6(y + dy).to_string()];
    tokens.extend(parts.map(str::to_owned));
    let moved = format!("({tag} {})", tokens.join(" "));
    Ok(SexpEdit::replace(offset, offset + at.len(), moved))
}

async fn handle_batch_rotate_labels(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let labels = match require_array(args, "labels") {
        Ok(a) => a.clone(),
        Err(e) => return Ok(e),
    };
    // A label missing `rotation` used to be counted as rotated and left as it
    // was (#724). Check every label before touching the file, as
    // batch_add_junction does, so a malformed batch changes nothing.
    let mut targets = Vec::with_capacity(labels.len());
    for (i, label) in labels.iter().enumerate() {
        let target = match LabelRef::parse(label, &format!("labels[{i}].")) {
            Ok(target) => target,
            Err(e) => return Ok(e),
        };
        let Some(rotation) = label["rotation"].as_f64() else {
            return Ok(crate::tools::invalid_arg(
                &format!("labels[{i}].rotation"),
                "missing or not a number",
            ));
        };
        targets.push((target, rotation));
    }
    if labels.is_empty() {
        return Ok(CallToolResult::json(&json!({ "rotated": 0 })));
    }
    // One read and one write: an unresolved label refuses the whole batch.
    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let mut edits = Vec::new();
    let mut turned: Vec<usize> = Vec::new();
    for (i, (target, rotation)) in targets.iter().enumerate() {
        let turn = match turn_label(&content, target, *rotation)? {
            Ok(turn) => turn,
            Err(refusal) => return Ok(refusal.into_result(Some(i))),
        };
        // Two items for one label would write over each other.
        if let Some(first) = turned.iter().position(|&start| start == turn.start) {
            return Ok(crate::tools::invalid_arg(
                &format!("labels[{i}]"),
                &format!("names the same label as labels[{first}]"),
            ));
        }
        turned.push(turn.start);
        edits.extend(turn.edits);
    }
    let new_content = apply_edits(content, edits);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    Ok(CallToolResult::json(&json!({ "rotated": labels.len() })))
}

/// The number of a designator in the `prefix` series, when it is one.
fn number_in_series(designator: &str, prefix: &str) -> Option<u32> {
    let parsed = super::sch_annotate::parse_designator(designator);
    (parsed.prefix == prefix).then_some(parsed.number).flatten()
}

/// The numbers of a new power symbol's prefix series that the hierarchy it
/// joins already holds, and the numbers it hands out.
///
/// The prefix is the library symbol's, as eeschema takes it when it places
/// one (`SCH_SYMBOL`'s constructor, `eeschema/sch_symbol.cpp:104` in KiCad
/// 10.0.8): `#PWR` for a rail, `#FLG` for `PWR_FLAG`. Annotation numbers each
/// prefix on its own, so a flag neither takes nor skips a `#PWR` number
/// (#110).
///
/// eeschema checks annotation over the whole hierarchy with power symbols
/// included, so a number held on any sheet is held for all of them. Taking
/// the lowest number no symbol uses, rather than counting the power symbols,
/// also avoids re-issuing a live designator after a deletion: drop `#PWR028`
/// from a sheet of 29 and the count is 28, so the next symbol would be handed
/// `#PWR029`, still in use.
#[derive(Clone)]
struct PwrNumbering {
    /// The series numbered, such as `#PWR` or `#FLG`.
    prefix: String,
    held: std::collections::HashSet<u32>,
    /// The file's instance paths in eeschema's hierarchy order, as it numbers
    /// its pages. The first is the instance whose designator eeschema saves
    /// as the file's `Reference` property.
    hierarchy_order: Vec<String>,
    /// The other sheet files read for their numbers, and those that could not
    /// be, whose numbers stayed invisible. Reported like `annotate_schematic`.
    consulted: Vec<String>,
    unreadable: Vec<String>,
}

impl PwrNumbering {
    /// The series of `lib_id`, whose definition `sch` must already embed:
    /// this sheet's own designators in it, property and instance records,
    /// plus the project's instance records on every other sheet file of the
    /// hierarchy that owns it (`reserved_on_other_sheets`, as
    /// `annotate_schematic` reads them). In a file KiCad saved the
    /// `Reference` property is one of the instance records, so the records
    /// hold every number. A sheet no project owns is numbered against itself
    /// alone; a file that cannot be read is named in `unreadable`.
    fn for_sheet(
        sch_path: &std::path::Path,
        sch: &cse::Schematic,
        lib_id: &str,
        context: &crate::tools::SheetInstanceContext,
    ) -> Self {
        // Split as eeschema's `GetRefDesPrefix` splits it, trailing digits
        // and `?` dropped. A library symbol with no prefix keeps `#PWR`, the
        // series this tool always used, whose `#` keeps the symbol out of the
        // netlist.
        let prefix = match super::sch_annotate::parse_designator(
            &cse::library::symbol_metadata(sch, lib_id).reference,
        )
        .prefix
        {
            prefix if prefix.is_empty() => "#PWR".to_owned(),
            prefix => prefix,
        };
        let numbered = |designator: &str| number_in_series(designator, &prefix);
        let mut held = std::collections::HashSet::new();
        for symbol in &sch.symbols {
            held.extend(symbol.reference().and_then(numbered));
            for instance in symbol.instances() {
                if instance.project.as_deref() == Some(context.project_name.as_str()) {
                    held.extend(instance.reference.as_deref().and_then(numbered));
                }
            }
        }
        let mut hierarchy_order = Vec::new();
        let mut consulted = Vec::new();
        let mut unreadable = Vec::new();
        if let Ok(Some(ownership)) = crate::tools::resolve_schematic_ownership(sch_path) {
            for top_level in &ownership.top_level_sheets {
                let (reserved, seen, missed) = super::sch_annotate::reserved_on_other_sheets(
                    &top_level.schematic,
                    sch_path,
                    &context.project_name,
                );
                held.extend(reserved.get(&prefix).into_iter().flatten().copied());
                consulted.extend(seen);
                unreadable.extend(missed);
            }
            match crate::tools::sch_hierarchy::load_saved_hierarchy(&ownership.root_schematic) {
                Ok(hierarchy) => {
                    hierarchy_order = hierarchy
                        .instances
                        .iter()
                        .filter(|instance| {
                            crate::tools::same_schematic_document(
                                &hierarchy.files[instance.file].path,
                                sch_path,
                            )
                        })
                        .map(|instance| instance.path.clone())
                        .collect();
                }
                // Without the saved hierarchy there is no page order: the
                // paths are numbered as given, and the file it stopped at is
                // named.
                Err(
                    crate::tools::sch_hierarchy::SavedHierarchyError::Missing { path }
                    | crate::tools::sch_hierarchy::SavedHierarchyError::Invalid { path, .. },
                ) => unreadable.push(path.display().to_string()),
            }
            consulted.sort();
            consulted.dedup();
            unreadable.sort();
            unreadable.dedup();
        }
        Self {
            prefix,
            held,
            hierarchy_order,
            consulted,
            unreadable,
        }
    }

    /// The reply's account of what was read, in `annotate_schematic`'s keys.
    fn disclose(&self, reply: &mut serde_json::Value) {
        reply["other_sheets_consulted"] = json!(self.consulted);
        reply["other_sheets_unreadable"] = json!(self.unreadable);
    }

    /// One number per instance path, each the lowest still free, in
    /// hierarchy order (a path the walk did not see follows, in the order
    /// given); and the `Reference` property eeschema would save for the file.
    fn issue(&mut self, instance_paths: &[String]) -> (String, Vec<(String, String)>) {
        let walked = self
            .hierarchy_order
            .iter()
            .filter(|path| instance_paths.contains(path));
        let unseen = instance_paths
            .iter()
            .filter(|path| !self.hierarchy_order.contains(path));
        let ordered: Vec<String> = walked.chain(unseen).cloned().collect();
        let records: Vec<(String, String)> = ordered
            .iter()
            .map(|path| {
                let number = (1u32..).find(|n| !self.held.contains(n)).unwrap_or(1);
                self.held.insert(number);
                (
                    path.clone(),
                    super::sch_annotate::format_designator(&self.prefix, number),
                )
            })
            .collect();
        let property = records
            .iter()
            .find(|(path, _)| Some(path) == self.hierarchy_order.first())
            .or_else(|| records.first())
            .map(|(_, reference)| reference.clone())
            .unwrap_or_default();
        (property, records)
    }
}

/// Where `add_power_symbol` was asked to put the symbol.
enum PowerSelector {
    Point {
        x: f64,
        y: f64,
    },
    Pin {
        reference: String,
        pin_number: String,
    },
}

impl PowerSelector {
    /// Exactly one way in: `reference` + `pin_number`, or `x` + `y`. Mixed or
    /// half-given selectors are refused before the file is read.
    fn from_args(args: &serde_json::Value) -> Result<Self, CallToolResult> {
        const EITHER: &str = "give either 'reference' + 'pin_number' or 'x' + 'y'";
        // A missing half names the other way in; a malformed one keeps the
        // helper's own reason.
        fn text<'a>(args: &'a serde_json::Value, key: &str) -> Result<&'a str, CallToolResult> {
            if args[key].is_null() {
                return Err(crate::tools::invalid_arg(key, EITHER));
            }
            require_str(args, key)
        }
        fn number(args: &serde_json::Value, key: &str) -> Result<f64, CallToolResult> {
            if args[key].is_null() {
                return Err(crate::tools::invalid_arg(key, EITHER));
            }
            require_f64(args, key)
        }
        let given = |key: &str| !args[key].is_null();
        if given("reference") || given("pin_number") {
            if let Some(field) = ["x", "y"].into_iter().find(|key| given(key)) {
                return Err(crate::tools::invalid_arg(
                    field,
                    &format!("{EITHER}, not both"),
                ));
            }
            let reference = text(args, "reference")?;
            let pin_number = text(args, "pin_number")?;
            return Ok(Self::Pin {
                reference: reference.to_owned(),
                pin_number: pin_number.to_owned(),
            });
        }
        Ok(Self::Point {
            x: number(args, "x")?,
            y: number(args, "y")?,
        })
    }
}

/// The selector with any named pin resolved against the file.
enum PowerSite {
    Point {
        x: f64,
        y: f64,
    },
    /// The pin's endpoint and the direction leading away from its body.
    Pin {
        endpoint: (f64, f64),
        outward: f64,
    },
}

const POWER_STUB_MM: f64 = 2.54;

fn power_stub_length(args: &serde_json::Value, allow_zero: bool) -> Result<f64, CallToolResult> {
    let length = if args["stub_length"].is_null() {
        POWER_STUB_MM
    } else {
        require_f64(args, "stub_length")?
    };
    if !length.is_finite() || length < 0.0 || (!allow_zero && length == 0.0) {
        let reason = if allow_zero {
            "must be a finite, nonnegative length in mm"
        } else {
            "must be a finite length greater than zero"
        };
        return Err(crate::tools::invalid_arg("stub_length", reason));
    }
    let grid_length = (length / 1.27).round() * 1.27;
    if (length - grid_length).abs() > 1e-6
        || (length > 0.0 && grid_length == 0.0)
        || !(grid_length * 1e6).is_finite()
    {
        return Err(crate::tools::invalid_arg(
            "stub_length",
            "must be a multiple of 1.27 mm",
        ));
    }
    Ok(grid_length)
}

/// The one pin `reference` + `pin_number` names, refused as
/// `add_power_symbol` words it.
fn resolve_power_pin(
    pins: &PlacedPins,
    reference: &str,
    pin_number: &str,
) -> Result<crate::tools::NamedPin, CallToolResult> {
    pins.resolve(reference, pin_number).map_err(|refusal| {
        refusal.result(
            "place a power symbol on",
            "Give x + y for the one you mean.",
        )
    })
}

/// The single pin of the power symbol `lib_id` as embedded in `sch`, or `None`
/// when the definition is missing or has other than one pin.
fn power_symbol_pin(
    sch: &cse::Schematic,
    lib_id: &str,
) -> Option<copperpour_sexp::schematic::LibPin> {
    let embedded = cse::library::embedded_lib_symbol(sch, lib_id)?;
    // Pin parsing lives in copperpour-sexp, which has its own node type.
    let node = parse_sexp(&cse::sexp::writer::write(embedded)).ok()?;
    match copperpour_sexp::schematic::extract_lib_pins_for_unit(&node, 1).as_slice() {
        [pin] => Some(pin.clone()),
        _ => None,
    }
}

/// Where a power symbol goes so its pin, not its origin, lands on `point`.
fn power_symbol_origin(
    power_pin: &copperpour_sexp::schematic::LibPin,
    point: (f64, f64),
    rotation: f64,
) -> (f64, f64) {
    let (dx, dy) = super::sch_connectivity::schematic_pin_endpoint(
        power_pin,
        copperpour_sexp::geometry::PinTransform {
            comp_x: 0.0,
            comp_y: 0.0,
            rotation_deg: rotation,
            mirror_x: false,
            mirror_y: false,
        },
    );
    (point.0 - dx, point.1 - dy)
}

/// Choose a rail's default rotation. Only a quarter-turn away from the
/// library direction needs a clearance trial; a half-turn keeps the graphic
/// from pointing back across the part.
pub(crate) fn select_power_symbol_rotation(
    power_pin: &copperpour_sexp::schematic::LibPin,
    outward: f64,
    library_blocked: impl FnOnce() -> anyhow::Result<Option<String>>,
) -> anyhow::Result<(f64, Option<String>)> {
    let facing = copperpour_sexp::schematic::rotation_facing(power_pin, outward);
    match facing {
        0.0 => Ok((0.0, None)),
        180.0 => Ok((
            facing,
            Some("the pin faces against the library direction".into()),
        )),
        _ => match library_blocked()? {
            Some(reason) => Ok((facing, Some(reason))),
            None => Ok((0.0, None)),
        },
    }
}

/// The `power_net` power symbols already on a sheet, by the net each one is on.
struct ExistingPower {
    graph: super::sch_connectivity::NetGraph,
    /// Each symbol's net, pin point and reference.
    symbols: Vec<(super::sch_connectivity::NetRoot, (f64, f64), String)>,
}

impl ExistingPower {
    fn new(tree: &copperpour_sexp::SexpNode, power_net: &str) -> Self {
        use super::sch_connectivity::{saved_net_labels, saved_power_labels};
        let mut graph = super::sch_connectivity::net_graph_for(
            tree,
            &extract_wires(tree),
            &saved_net_labels(tree),
        );
        let instances = extract_symbol_instances(tree);
        let symbols = saved_power_labels(tree)
            .into_iter()
            .filter(|l| l.net == power_net)
            .filter_map(|l| {
                let uuid = l.uuid.as_deref()?;
                let reference = instances
                    .iter()
                    .find(|i| i.uuid.as_deref() == Some(uuid))?
                    .reference
                    .clone();
                Some((graph.root_at(l.x, l.y), (l.x, l.y), reference))
            })
            .collect();
        Self { graph, symbols }
    }

    /// The nearest `power_net` symbol already on the net at `point`. Compared
    /// by net identity, so a symbol reached through a wire counts; every
    /// same-named symbol on the sheet is that net, hence "nearest".
    fn at(&mut self, point: (f64, f64)) -> Option<String> {
        if self.symbols.is_empty() {
            return None;
        }
        let root = self.graph.root_at(point.0, point.1);
        let distance = |(x, y): (f64, f64)| (x - point.0).hypot(y - point.1);
        self.symbols
            .iter()
            .filter(|(r, _, _)| *r == root)
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
            .map(|(_, _, reference)| reference.clone())
    }
}

/// Add a `power_net` symbol at (x, y), numbered with the next free number of
/// its prefix series (`#PWR`, `#FLG`) for each sheet instance. Returns its
/// reference and the placement the readback is checked against.
#[allow(clippy::too_many_arguments)]
fn add_power_symbol_to(
    sch: &mut cse::Schematic,
    context: &crate::tools::SheetInstanceContext,
    numbering: &mut PwrNumbering,
    lib_id: &str,
    power_net: &str,
    x: f64,
    y: f64,
    rotation: f64,
) -> (String, String, super::sch_components::ComponentTargetUnit) {
    // Spelled by the rule `annotate_schematic` uses, which is eeschema's:
    // `#PWR01`, `#PWR010`, `#PWR0100`. `{:03}` put a second spelling of the
    // same number beside every eeschema-numbered symbol (#583).
    let (pwr_ref, records) = numbering.issue(&context.instance_paths);
    let metadata = cse::library::symbol_metadata(sch, lib_id);
    let placement_fields =
        super::sch_components::PlacementFields::resolve(lib_id, &metadata, Some(power_net), None);

    // Build the Symbol struct
    let mut sym = cse::Symbol::new(format!("power:{}", power_net), x, y);
    sym.at.rotation = Some(rotation);
    sym.normalize_orientation();
    sym.unit = 1;
    // The library's exclusions, copied as `place_one_component` copies them.
    sym.exclude_from_sim = metadata.exclude_from_sim;
    sym.in_bom = placement_fields.in_bom;
    sym.on_board = placement_fields.on_board;
    sym.in_pos_files = metadata.in_pos_files;
    sym.uuid = uuid::Uuid::new_v4().to_string();

    // Property (at …) is absolute sheet coords — same as add_schematic_component.
    // Bare Property::new writes no (at); KiCad then defaults to (0,0) and every
    // #PWR piles up in the top-left corner. Each field's visibility is copied
    // from the library, as eeschema does (#853); a library that omits a field
    // falls back to the default a power symbol has always had: Reference
    // hidden, the rest of the metadata fields hidden, Value shown.
    //
    // The library anchors matter most here: GND anchors Value below the
    // graphic but VCC/+5V/+3V3 anchor it above, so one fixed offset cannot
    // suit both (#101).
    let anchors = cse::library::field_anchors(sch, lib_id);
    let t = copperpour_sexp::geometry::PinTransform {
        comp_x: x,
        comp_y: y,
        rotation_deg: rotation,
        mirror_x: false,
        mirror_y: false,
    };
    let (ref_x, ref_y, ref_rot) =
        crate::tools::field_at(anchors.reference_at, crate::tools::FALLBACK_REFERENCE_AT, t);
    let (val_x, val_y, val_rot) =
        crate::tools::field_at(anchors.value_at, crate::tools::FALLBACK_VALUE_AT, t);
    let positioned = crate::tools::positioned_property;
    let centred = cse::library::FieldJustify::default();
    let hidden_in_library = |name: &str, default: bool| {
        cse::library::field_hidden(sch, lib_id, name).unwrap_or(default)
    };
    sym.properties.push(positioned(
        "Reference",
        &pwr_ref,
        ref_x,
        ref_y,
        ref_rot,
        hidden_in_library("Reference", true),
        anchors.reference_justify,
    ));
    sym.properties.push(positioned(
        "Value",
        &placement_fields.value,
        val_x,
        val_y,
        val_rot,
        hidden_in_library("Value", false),
        anchors.value_justify,
    ));
    sym.properties.push(positioned(
        "Footprint",
        &placement_fields.footprint,
        x,
        y,
        0.0,
        hidden_in_library("Footprint", true),
        centred,
    ));
    sym.properties.push(positioned(
        "Datasheet",
        &metadata.datasheet,
        x,
        y,
        0.0,
        hidden_in_library("Datasheet", true),
        centred,
    ));
    sym.properties.push(positioned(
        "Description",
        &metadata.description,
        x,
        y,
        0.0,
        hidden_in_library("Description", true),
        centred,
    ));

    // Instance entry, keyed to the root sheet UUID like eeschema writes it —
    // without a resolvable "/<root-uuid>" path KiCAD's netlister drops the
    // symbol from net formation.
    for (instance_path, reference) in &records {
        sym.set_instance_path(&context.project_name, instance_path, reference, 1);
    }

    let uuid = sym.uuid.clone();
    let placement = super::sch_components::ComponentTargetUnit::placement(
        &uuid,
        context,
        lib_id,
        x,
        y,
        rotation,
        // add_power_symbol takes no mirror; a power symbol is placed upright
        // and the readback asserts nothing put a reflection on it.
        None,
        &pwr_ref,
        &placement_fields,
        1,
    )
    .with_instance_references(records.iter().map(|(_, reference)| reference.as_str()));
    sch.add_symbol(sym);
    (pwr_ref, uuid, placement)
}

struct PinPowerPlacement {
    segment: Option<Segment>,
    wire_uuid: Option<String>,
    orientation_reason: Option<String>,
    automatic: bool,
}

impl PinPowerPlacement {
    fn disclose(
        &self,
        observed: &mut serde_json::Value,
        before: &copperpour_sexp::SexpNode,
        tree: &copperpour_sexp::SexpNode,
    ) -> Result<(), String> {
        let wires = extract_wires(tree);
        let wire = match (&self.wire_uuid, self.segment) {
            (Some(uuid), Some((a, b))) => {
                Some(observed_power_wire(&wires, uuid, a, b).ok_or_else(|| {
                    format!("stub wire {uuid} was not read back at its planned endpoints")
                })?)
            }
            _ => None,
        };
        observed["wire"] = match wire {
            Some(w) => json!({"x1": w.x1, "y1": w.y1, "x2": w.x2, "y2": w.y2, "uuid": w.uuid}),
            None => serde_json::Value::Null,
        };
        let rotation = observed["rotation"]
            .as_f64()
            .ok_or_else(|| "the saved power symbol's rotation could not be read".to_string())?;
        observed["orientation"] = json!(match rotation.rem_euclid(360.0) {
            0.0 => "library",
            180.0 => "inverted",
            _ => "sideways",
        });
        if let Some(reason) = &self.orientation_reason {
            observed["orientation_reason"] = json!(reason);
        }
        let uuid = observed["uuid"]
            .as_str()
            .ok_or_else(|| "the saved power symbol's UUID could not be read".to_string())?;
        let mut changed = vec![uuid];
        changed.extend(self.wire_uuid.as_deref());
        let report = super::sch_analysis::added_clearance_findings(before, tree, &changed);
        let mut findings = report.findings;
        if let Some((anchor, _)) = self.segment {
            for crossing in power_corridor_crossings(before, tree, uuid, anchor) {
                if self.automatic {
                    let reason = crossing["message"]
                        .as_str()
                        .expect("corridor has a message");
                    let previous = observed["orientation_reason"].as_str();
                    observed["orientation_reason"] = json!(match previous {
                        Some(previous) => format!("{previous}; {reason}"),
                        None => reason.to_owned(),
                    });
                }
                findings.push(crossing);
            }
        }
        observed["text_overlaps"] = json!(findings);
        observed["bounds_unresolved"] = json!(report.bounds_unresolved);
        Ok(())
    }
}

fn observed_power_wire<'a>(
    wires: &'a [Wire],
    uuid: &str,
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
) -> Option<&'a Wire> {
    use copperpour_sexp::geometry::points_coincident;
    wires.iter().find(|w| {
        w.uuid.as_deref() == Some(uuid)
            && points_coincident(w.x1, w.y1, x1, y1, TOLERANCE)
            && points_coincident(w.x2, w.y2, x2, y2, TOLERANCE)
    })
}

fn power_corridor_crossings(
    before: &copperpour_sexp::SexpNode,
    tree: &copperpour_sexp::SexpNode,
    symbol_uuid: &str,
    anchor: (f64, f64),
) -> Vec<serde_json::Value> {
    use copperpour_sexp::geometry::{point_on_segment, points_coincident};
    use copperpour_sexp::schematic::{
        pin_outward_direction, PinSegment, SymbolBounds, SymbolGeometry,
    };
    use copperpour_sexp::text_bounds::TextOwner;

    let Some(instance) = extract_symbol_instances(tree)
        .into_iter()
        .find(|i| i.uuid.as_deref() == Some(symbol_uuid))
    else {
        return Vec::new();
    };
    let Some(lib) = tree.find("lib_symbols") else {
        return Vec::new();
    };
    let Some(geometry) = find_lib_symbol(&lib.find_all("symbol"), &instance)
        .and_then(|lib| symbol_geometry_for_instance(lib, &instance))
    else {
        return Vec::new();
    };
    let texts = text_extents(tree);
    let value = texts.iter().find(|text| {
        matches!(&text.owner, TextOwner::Field { field, symbol_uuid: uuid, .. }
            if uuid.as_deref() == Some(symbol_uuid) && field == "Value")
    });
    // Planned batch wires do not consume a corridor before their symbols
    // have had an orientation trial.
    let wires = extract_wires(before);
    let no_connects = copperpour_sexp::schematic::extract_no_connects(tree);
    let mut crossings = Vec::new();
    for (other, pins) in crate::tools::drawn_symbol_pin_inventory(tree)
        .into_iter()
        .flatten()
    {
        if other.uuid.as_deref() == Some(symbol_uuid)
            || crate::tools::is_power_symbol_reference(&other.reference)
        {
            continue;
        }
        for (pin, transform) in pins {
            let tip = pin_endpoint(&pin, transform);
            let near = |(x, y)| points_coincident(tip.0, tip.1, x, y, TOLERANCE);
            let dir =
                crate::tools::stub_direction("auto", Some(pin_outward_direction(&pin, transform)));
            let end = dir.end(tip, POWER_STUB_MM);
            if pin.hidden
                || near(anchor)
                || wires.iter().any(|wire| {
                    point_on_segment(tip.0, tip.1, wire.x1, wire.y1, wire.x2, wire.y2, TOLERANCE)
                        && [(wire.x1, wire.y1), (wire.x2, wire.y2)]
                            .into_iter()
                            .any(|(x, y)| {
                                !near((x, y))
                                    && if tip.0 == end.0 {
                                        (x - tip.0).abs() <= TOLERANCE
                                            && (y - tip.1).signum() == (end.1 - tip.1).signum()
                                    } else {
                                        (y - tip.1).abs() <= TOLERANCE
                                            && (x - tip.0).signum() == (end.0 - tip.0).signum()
                                    }
                            })
                })
                || no_connects.iter().copied().any(near)
            {
                continue;
            }
            let corridor = SymbolGeometry {
                body: None,
                pins: vec![PinSegment { tip, root: end }],
            };
            let bounds = SymbolBounds {
                min_x: tip.0.min(end.0),
                min_y: tip.1.min(end.1),
                max_x: tip.0.max(end.0),
                max_y: tip.1.max(end.1),
            };
            // The future symbol sits at the far endpoint, so touching it
            // with an edge of this graphic is enough to rule out this rotation.
            if geometry.body.is_some_and(|body| !body.separated(bounds))
                || geometry.collides(&corridor)
                || value.is_some_and(|text| text.compared.segment_enters(tip, end))
            {
                crossings.push(json!({
                    "type": "pin_stub_corridor_overlap",
                    "a": {"kind": "symbol", "reference": instance.reference, "symbol_uuid": symbol_uuid},
                    "b": {"kind": "pin_stub_corridor", "reference": other.reference, "unit": other.unit,
                          "symbol_uuid": other.uuid, "pin_number": pin.number,
                          "x1": round6(tip.0), "y1": round6(tip.1), "x2": end.0, "y2": end.1},
                    "message": format!("the power symbol crosses the stub corridor of {} pin {}", other.reference, pin.number)
                }));
            }
        }
    }
    crossings
}

/// Why a candidate library-facing power symbol fails the clearance rule.
/// The caller supplies the parsed candidate, including the new or moved
/// symbol at its proposed origin, with the final wiring already present.
pub(super) fn library_power_clearance_reason(
    before: &copperpour_sexp::SexpNode,
    candidate: &copperpour_sexp::SexpNode,
    symbol_uuid: &str,
    source_pin: (f64, f64),
) -> Option<String> {
    if let Some(crossing) =
        power_corridor_crossings(before, candidate, symbol_uuid, source_pin).first()
    {
        return crossing["message"].as_str().map(str::to_owned);
    }
    let report = super::sch_analysis::added_clearance_findings(before, candidate, &[symbol_uuid]);
    report.findings.first().map(|finding| {
        format!(
            "the library direction would leave a {}",
            finding["type"].as_str().unwrap_or("collision")
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn add_power_on_pin(
    sch: &mut cse::Schematic,
    context: &crate::tools::SheetInstanceContext,
    numbering: &mut PwrNumbering,
    power_net: &str,
    lib_id: &str,
    power_pin: &copperpour_sexp::schematic::LibPin,
    endpoint: (f64, f64),
    outward: f64,
    wire: Option<(Segment, String)>,
    requested_rotation: Option<f64>,
    before: &copperpour_sexp::SexpNode,
) -> anyhow::Result<(
    String,
    super::sch_components::ComponentTargetUnit,
    PinPowerPlacement,
)> {
    let (segment, wire_uuid) =
        wire.map_or((None, None), |(segment, uuid)| (Some(segment), Some(uuid)));
    let point = segment.map_or(endpoint, |(_, end)| end);
    let (rotation, orientation_reason) = if let Some(rotation) = requested_rotation {
        (rotation, None)
    } else if segment.is_none() {
        let rotation = copperpour_sexp::schematic::rotation_facing(power_pin, outward);
        (
            rotation,
            (rotation != 0.0).then(|| "stub_length 0 keeps the on-tip orientation".into()),
        )
    } else {
        select_power_symbol_rotation(power_pin, outward, || {
            let (x, y) = power_symbol_origin(power_pin, point, 0.0);
            let (_, trial_uuid, _) = add_power_symbol_to(
                sch,
                context,
                &mut numbering.clone(),
                lib_id,
                power_net,
                x,
                y,
                0.0,
            );
            let candidate = sch.to_source();
            sch.symbols.remove_by_uuid(&trial_uuid);
            let tree = parse_sexp(&candidate)?;
            Ok(library_power_clearance_reason(
                before,
                &tree,
                &trial_uuid,
                endpoint,
            ))
        })?
    };
    let (x, y) = power_symbol_origin(power_pin, point, rotation);
    let (reference, _, placement) =
        add_power_symbol_to(sch, context, numbering, lib_id, power_net, x, y, rotation);
    Ok((
        reference,
        placement,
        PinPowerPlacement {
            segment,
            wire_uuid,
            orientation_reason,
            automatic: requested_rotation.is_none(),
        },
    ))
}

fn checked_power_stub(
    obstacles: &PowerObstacles,
    endpoint: (f64, f64),
    outward: f64,
    length: f64,
) -> Result<Segment, Vec<String>> {
    let dir = crate::tools::stub_direction("auto", Some(outward));
    let stub = (endpoint, dir.end(endpoint, length));
    if let Some(reason) = obstacles.blocking(&[stub], &[endpoint]) {
        return Err(vec![reason]);
    }
    Ok(stub)
}

fn power_stub_blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
    let message = format!(
        "{operation} could not add an outward power stub: {}",
        reasons.join("; ")
    );
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons,
        },
        message,
    )
}

async fn handle_add_power_symbol(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let power_net = match require_str(args, "power_net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let selector = match PowerSelector::from_args(args) {
        Ok(selector) => selector,
        Err(e) => return Ok(e),
    };
    let requested_rotation = if args["rotation"].is_null() {
        None
    } else {
        match super::symbol_rotation_arg(&args["rotation"], "rotation") {
            Ok(rotation) => Some(rotation),
            Err(error) => return Ok(error),
        }
    };
    let length = match selector {
        PowerSelector::Pin { .. } => match power_stub_length(args, true) {
            Ok(length) => length,
            Err(error) => return Ok(error),
        },
        PowerSelector::Point { .. }
            if !args["stub_length"].is_null() && args["stub_length"].as_f64() != Some(0.0) =>
        {
            return Ok(crate::tools::invalid_arg(
                "stub_length",
                "a nonzero stub length requires a named pin",
            ));
        }
        PowerSelector::Point { .. } => 0.0,
    };

    // One read serves both the pin lookup and the edit, so the pin cannot
    // come from a revision other than the one the write is checked against.
    let content = read_consistent(&sch_path)?;
    let mut pin_tree = None;
    let mut pin_obstacles = None;
    let site = match selector {
        PowerSelector::Point { x, y } => PowerSite::Point { x, y },
        PowerSelector::Pin {
            reference,
            pin_number,
        } => {
            let tree = parse_sexp(&content)?;
            let placed = if length == 0.0 {
                PlacedPins::new(&tree)
            } else {
                let (obstacles, placed) = PowerObstacles::with_drawn_pins(&tree);
                if obstacles.pin_geometry_unresolved(&reference) {
                    return Ok(power_stub_blocked(
                        "add_power_symbol",
                        obstacles.unresolved_pin_reason().into_iter().collect(),
                    ));
                }
                pin_obstacles = Some(obstacles);
                placed
            };
            let site = match resolve_power_pin(&placed, &reference, &pin_number) {
                Ok(pin) => PowerSite::Pin {
                    endpoint: schematic_pin_endpoint(&pin.pin, pin.t),
                    outward: pin.outward(),
                },
                Err(e) => return Ok(e),
            };
            // A pin already on this rail needs no second symbol; on a stacked
            // pin it would hide exactly behind the first (#856).
            if let PowerSite::Pin { endpoint, .. } = site {
                if let Some(existing) = ExistingPower::new(&tree, &power_net).at(endpoint) {
                    return Ok(CallToolResult::json(&json!({
                        "already_connected": true,
                        "power_net": power_net,
                        "existing_reference": existing,
                        "x": round6(endpoint.0),
                        "y": round6(endpoint.1),
                    })));
                }
            }
            pin_tree = Some(tree);
            site
        }
    };
    let mut sch = cse::Schematic::from_source(&sch_path, content)?;
    let context = match crate::tools::sheet_instance_context(&sch_path, &mut sch) {
        Ok(context) => context,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &sch, &context) {
        return Ok(error.into_tool_result());
    }

    // Embed the power symbol definition in lib_symbols
    let lib_id = format!("power:{}", power_net);
    let src = match crate::tools::library::KiCadSymbolSource::for_file(&sch_path) {
        Ok(source) => source,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if !cse::library::ensure_lib_symbol(&mut sch, &lib_id, &src) {
        return Ok(crate::tools::lib_symbol_not_found_error(&lib_id, &src));
    }
    let mut numbering = PwrNumbering::for_sheet(&sch_path, &sch, &lib_id, &context);
    let (pwr_ref, placement, pin_placement) = match site {
        // Snap like `place_one_component` does for the other two placers. Wires
        // and labels are snapped to this grid, so a power symbol left off it
        // cannot be reached by them: ERC reports the endpoint off grid and the
        // pin unconnected (#662). Everything below, including the bound
        // placement intent the readback is checked against, uses the snapped
        // point.
        PowerSite::Point { x, y } => {
            let (x, y) = copperpour_sexp::geometry::snap_point(x, y, 1.27);
            let (reference, _, placement) = add_power_symbol_to(
                &mut sch,
                &context,
                &mut numbering,
                &lib_id,
                &power_net,
                x,
                y,
                requested_rotation.unwrap_or(0.0),
            );
            (reference, placement, None)
        }
        // Not snapped: the pin is where its symbol put it, and a snapped
        // symbol would miss an off-grid pin.
        PowerSite::Pin { endpoint, outward } => {
            let Some(power_pin) = power_symbol_pin(&sch, &lib_id) else {
                return Ok(crate::tools::invalid_arg(
                    "power_net",
                    &format!("'{lib_id}' does not have exactly one pin; give x + y instead"),
                ));
            };
            let segment = if length == 0.0 {
                None
            } else {
                let obstacles = pin_obstacles
                    .as_ref()
                    .expect("a positive-length stub uses the drawn pin inventory");
                match checked_power_stub(obstacles, endpoint, outward, length) {
                    Ok(segment) => Some(segment),
                    Err(reasons) => return Ok(power_stub_blocked("add_power_symbol", reasons)),
                }
            };
            let wire = segment.map(|stub @ ((x1, y1), (x2, y2))| {
                (stub, sch.add_wire(x1, y1, x2, y2).uuid.clone())
            });
            let (reference, placement, pin) = add_power_on_pin(
                &mut sch,
                &context,
                &mut numbering,
                &power_net,
                &lib_id,
                &power_pin,
                endpoint,
                outward,
                wire,
                requested_rotation,
                pin_tree.as_ref().expect("named pin has a source tree"),
            )?;
            (reference, placement, Some(pin))
        }
    };
    let segment = pin_placement.as_ref().and_then(|pin| pin.segment);
    let mut stub_junctions = Vec::new();
    if let Some((start, end)) = segment {
        let tree = pin_tree.as_ref().expect("only named pins get a stub");
        let exits = power_junction_exits(tree);
        for (x, y) in new_wire_junctions(&cse_wires_to_sexp(&sch), &exits, start, end) {
            if add_missing_junctions(&mut sch, &[(x, y)]) != 0 {
                stub_junctions.push((x, y));
            }
        }
        let guard = RouteGuard::for_power(tree, start, &[], &power_net);
        if let Some(reason) = guard.refusal("power stub", &sch.to_source())? {
            return Ok(power_stub_blocked("add_power_symbol", vec![reason]));
        }
    } else if pin_placement.is_some() {
        let tree = pin_tree.as_ref().expect("named pin has a source tree");
        let at = match site {
            PowerSite::Pin { endpoint, .. } => endpoint,
            PowerSite::Point { .. } => unreachable!(),
        };
        if extract_wires(tree)
            .iter()
            .any(|w| !pins_mid_segment(&[at], w.x1, w.y1, w.x2, w.y2).is_empty())
            && add_missing_junctions(&mut sch, &[at]) != 0
        {
            stub_junctions.push(at);
        }
    }
    sch.overwrite()?;

    // A power pin landing mid-segment on an existing wire needs a junction
    // dot, or KiCad ERC reports it as not connected.
    let junctions_added = if pin_placement.is_some() {
        stub_junctions
    } else {
        match crate::tools::add_pin_midwire_junctions(&sch_path, &pwr_ref) {
            Ok(junctions) => junctions,
            Err(error) if crate::tools::readback_mismatch_path(&error).is_some() => {
                return Err(error)
            }
            Err(error) => {
                return Ok(crate::tools::mutation_outcome_uncertain(
                    &sch_path,
                    "add_power_symbol",
                    format!("post-write junction processing failed: {error}"),
                ))
            }
        }
    };
    let uncertain = |reason: String| {
        crate::tools::mutation_outcome_uncertain(&sch_path, "add_power_symbol", reason)
    };
    #[cfg(test)]
    power_orientation_tests::run_before_power_readback(&sch_path);
    let committed_source = match read_consistent(&sch_path) {
        Ok(source) => source,
        Err(error) => {
            return Ok(uncertain(format!(
                "saved schematic could not be read: {error}"
            )))
        }
    };
    let committed = match cse::Schematic::from_source(&sch_path, committed_source.as_str()) {
        Ok(committed) => committed,
        Err(error) => {
            return Ok(uncertain(format!(
                "saved schematic could not be loaded: {error}"
            )))
        }
    };
    let mut observed = match super::sch_components::placed_component_readback(
        &sch_path, &committed, &placement, &context,
    ) {
        Ok(result) => result,
        Err(error) if pin_placement.is_some() => {
            return Ok(uncertain(format!(
                "saved power symbol readback failed: {}",
                super::sch_batch::error_text(&error)
            )));
        }
        Err(error) => return Ok(error),
    };
    if !super::sch_components::wants_verbose(args) {
        let mut compact = super::sch_components::compact_placement(&observed);
        compact["schematic"] = observed["schematic"].clone();
        observed = compact;
    }
    observed["added_power"] = observed["value"].clone();
    numbering.disclose(&mut observed);
    observed["junctions_added"] = json!(junctions_added
        .iter()
        .map(|(x, y)| json!({"x": x, "y": y}))
        .collect::<Vec<_>>());
    if let Some(pin) = pin_placement {
        let tree = match parse_sexp(&committed_source) {
            Ok(tree) => tree,
            Err(error) => {
                return Ok(uncertain(format!(
                    "saved pin placement could not be read: {error}"
                )))
            }
        };
        let saved_dots = copperpour_sexp::schematic::extract_junctions(&tree);
        if junctions_added.iter().any(|at| !saved_dots.contains(at)) {
            return Ok(uncertain(
                "a new junction was not found in the saved file".to_string(),
            ));
        }
        if let Err(reason) = pin.disclose(
            &mut observed,
            pin_tree.as_ref().expect("named pin has a source tree"),
            &tree,
        ) {
            return Ok(uncertain(reason));
        }
    }

    Ok(CallToolResult::json(&observed))
}

/// One endpoint `batch_add_power_symbol` powers: every requested pin that ends
/// there, and the direction leading away from their body.
#[derive(Debug, Clone)]
struct PowerPoint {
    pins: Vec<(String, String)>,
    endpoint: (f64, f64),
    outward: f64,
    rotation_requests: Vec<usize>,
    rotation: Option<f64>,
}

impl PowerPoint {
    /// Distance along the outward axis, and across it.
    fn depth_and_cross(&self) -> (f64, f64) {
        let (x, y) = self.endpoint;
        if self.outward == 0.0 || self.outward == 180.0 {
            (x, y)
        } else {
            (y, x)
        }
    }

    fn pins_json(&self) -> serde_json::Value {
        json!(self
            .pins
            .iter()
            .map(|(r, n)| json!({"reference": r, "pin_number": n}))
            .collect::<Vec<_>>())
    }
}

/// Check agreement at an unjoined point. Only a stub that will be drawn uses
/// the angle, so only that case requires quarter turns.
fn power_rotation_agreement(
    point: &PowerPoint,
    requested: &[serde_json::Value],
    will_draw: bool,
) -> Result<Option<f64>, CallToolResult> {
    let rotations = point
        .rotation_requests
        .iter()
        .map(|&index| {
            let value = &requested[index]["rotation"];
            let rotation = if will_draw {
                super::symbol_rotation_arg(value, &format!("pins[{index}].rotation"))?
            } else {
                // Already checked when the request was read. Keep the old
                // stacked-pin conflict check even if the stub is blocked.
                value
                    .as_f64()
                    .expect("validated rotation")
                    .rem_euclid(360.0)
            };
            Ok((index, rotation))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some(&(_, first)) = rotations.first() else {
        return Ok(None);
    };
    if let Some(&(index, _)) = rotations.iter().find(|&&(_, rotation)| rotation != first) {
        return Err(crate::tools::invalid_arg(
            &format!("pins[{index}].rotation"),
            "stacked pins sharing a power symbol must agree on rotation",
        ));
    }
    Ok(Some(first))
}

/// Split points into rows that can share one bar: same outward direction, same
/// approximate depth, and no gap wider than `max_gap` between neighbours. Order follows the
/// first point of each row, and each row runs along its cross axis.
fn group_power_points(points: Vec<PowerPoint>, max_gap: f64) -> Vec<Vec<PowerPoint>> {
    let tol = 0.01;
    let mut rows: Vec<Vec<PowerPoint>> = Vec::new();
    for point in points {
        let (depth, _) = point.depth_and_cross();
        match rows.iter_mut().find(|row| {
            row[0].outward == point.outward && (row[0].depth_and_cross().0 - depth).abs() <= tol
        }) {
            Some(row) => row.push(point),
            None => rows.push(vec![point]),
        }
    }
    let mut groups = Vec::new();
    for mut row in rows {
        row.sort_by(|a, b| a.depth_and_cross().1.total_cmp(&b.depth_and_cross().1));
        let mut current: Vec<PowerPoint> = Vec::new();
        for point in row {
            if let Some(last) = current.last() {
                if point.depth_and_cross().1 - last.depth_and_cross().1 > max_gap + tol {
                    groups.push(std::mem::take(&mut current));
                }
            }
            current.push(point);
        }
        groups.push(current);
    }
    groups
}

type Segment = ((f64, f64), (f64, f64));

/// The wires joining a group and where its one power pin goes: a stub out of
/// each pin, a bar across the stub ends, and the symbol on the middle stub's end.
fn power_bar(group: &[PowerPoint], stub_length: f64) -> (Vec<Segment>, (f64, f64)) {
    let dir = crate::tools::stub_direction("auto", Some(group[0].outward));
    let ends: Vec<(f64, f64)> = group
        .iter()
        .map(|p| {
            let (x, y) = dir.end(p.endpoint, stub_length);
            (round6(x), round6(y))
        })
        .collect();
    let mut wires: Vec<Segment> = group
        .iter()
        .zip(&ends)
        .map(|(p, e)| (p.endpoint, *e))
        .collect();
    wires.push((ends[0], ends[ends.len() - 1]));
    (wires, ends[(ends.len() - 1) / 2])
}

/// Everything already on the sheet that a new wire must not touch.
struct PowerObstacles {
    points: Vec<((f64, f64), &'static str)>,
    wires: Vec<Segment>,
    junctions: Vec<(f64, f64)>,
    unresolved_pins: Vec<String>,
}

impl PowerObstacles {
    fn with_drawn_pins(tree: &copperpour_sexp::SexpNode) -> (Self, PlacedPins) {
        use copperpour_sexp::schematic as ks;
        let (pins, unresolved_pins) = super::sch_pin_contacts::clearance_pin_inventory(tree);
        let mut points: Vec<_> = pins
            .iter()
            .flat_map(|(_, pins)| {
                pins.iter().map(|(pin, t)| {
                    (
                        super::sch_connectivity::schematic_pin_endpoint(pin, *t),
                        "pin",
                    )
                })
            })
            .collect();
        points.extend(
            ks::extract_labels(tree)
                .into_iter()
                .map(|l| ((l.x, l.y), "label")),
        );
        points.extend(
            ["netclass_flag", "directive_label"]
                .into_iter()
                .flat_map(|tag| {
                    tree.find_all(tag).into_iter().filter_map(|node| {
                        parse_at(node).map(|(x, y, _)| ((x, y), "directive label"))
                    })
                }),
        );
        let junctions = ks::extract_junctions(tree);
        points.extend(junctions.iter().copied().map(|p| (p, "junction")));
        points.extend(
            ks::extract_no_connects(tree)
                .into_iter()
                .map(|p| (p, "no-connect flag")),
        );
        points.extend(
            ks::extract_sheet_pins(tree)
                .into_iter()
                .map(|p| (p, "sheet pin")),
        );
        let wires = extract_wires(tree)
            .into_iter()
            .chain(ks::extract_buses(tree))
            .map(|w| ((w.x1, w.y1), (w.x2, w.y2)))
            .collect();
        let obstacles = Self {
            points,
            wires,
            junctions,
            unresolved_pins,
        };
        (obstacles, PlacedPins::from_drawn(pins))
    }

    fn pin_geometry_unresolved(&self, reference: &str) -> bool {
        self.unresolved_pins.iter().any(|name| name == reference)
    }

    fn unresolved_pin_reason(&self) -> Option<String> {
        (!self.unresolved_pins.is_empty()).then(|| {
            format!(
                "cannot check what the stub would touch: unresolved pin geometry for {}. \
             Repair the embedded symbol definitions, or use add_power_symbol with \
             stub_length: 0 on a resolved pin to place on the tip without adding a wire",
                self.unresolved_pins.join(", ")
            )
        })
    }

    /// Why `segments` cannot be drawn, or `None` when they touch nothing but
    /// the group's own pin endpoints.
    fn blocking(&self, segments: &[Segment], own: &[(f64, f64)]) -> Option<String> {
        use copperpour_sexp::geometry::{point_on_segment, points_coincident};
        if let Some(reason) = self.unresolved_pin_reason() {
            return Some(reason);
        }
        let tol = 0.01;
        let is_own = |p: (f64, f64)| {
            own.iter()
                .any(|o| (round6(o.0), round6(o.1)) == (round6(p.0), round6(p.1)))
        };
        let on =
            |p: (f64, f64), (a, b): Segment| point_on_segment(p.0, p.1, a.0, a.1, b.0, b.1, tol);
        let at = |p: (f64, f64)| format!("({}, {})", fmt_f64(p.0), fmt_f64(p.1));
        for &segment in segments {
            if let Some((p, kind)) = self
                .points
                .iter()
                .find(|(p, _)| on(*p, segment) && !is_own(*p))
            {
                return Some(format!("a wire would touch a {kind} at {}", at(*p)));
            }
            for &wire in &self.wires {
                let at_endpoint = |p: (f64, f64)| {
                    [wire.0, wire.1]
                        .into_iter()
                        .any(|end| points_coincident(p.0, p.1, end.0, end.1, tol))
                };
                let already_bound = |p: (f64, f64)| {
                    is_own(p)
                        && (at_endpoint(p)
                            || self
                                .junctions
                                .iter()
                                .any(|j| points_coincident(p.0, p.1, j.0, j.1, tol)))
                };
                let ((ax, ay), (bx, _)) = segment;
                let ((cx, cy), (dx, dy)) = wire;
                let (delta, offset) = if ax == bx {
                    (dx - cx, ax - cx)
                } else {
                    (dy - cy, ay - cy)
                };
                let crossing = (delta.abs() > 1e-6)
                    .then(|| {
                        let t = offset / delta;
                        (t, (cx + t * (dx - cx), cy + t * (dy - cy)))
                    })
                    .filter(|(t, p)| (0.0..=1.0).contains(t) && on(*p, segment))
                    .map(|(_, p)| p);
                let touch = [segment.0, segment.1]
                    .into_iter()
                    .find(|p| on(*p, wire) && !already_bound(*p))
                    .or_else(|| {
                        [wire.0, wire.1]
                            .into_iter()
                            .find(|p| on(*p, segment) && !is_own(*p))
                    })
                    .or_else(|| crossing.filter(|p| !already_bound(*p)));
                if let Some(p) = touch {
                    return Some(format!("a wire would touch an existing wire at {}", at(p)));
                }
            }
        }
        None
    }
}

/// One power symbol the batch will place, and the points it serves.
struct PlannedPower {
    points: Vec<PowerPoint>,
    pin_at: (f64, f64),
    outward: f64,
    wires: Vec<Segment>,
    not_joined_reason: Option<String>,
}

fn power_junction_exits(tree: &copperpour_sexp::SexpNode) -> Vec<(f64, f64)> {
    use super::sch_connectivity::{bus_entry_wire_ends, COINCIDENT_TOLERANCE};
    use copperpour_sexp::schematic::{extract_buses, extract_sheet_pins};
    super::junction_exits(
        &super::sch_pin_contacts::clearance_pin_inventory(tree).0,
        extract_sheet_pins(tree),
        bus_entry_wire_ends(tree, &extract_buses(tree), COINCIDENT_TOLERANCE),
    )
}

fn power_wires_refusal(
    tree: &copperpour_sexp::SexpNode,
    sch: &cse::Schematic,
    segments: &[Segment],
    sources: &[(f64, f64)],
    power_net: &str,
) -> anyhow::Result<Option<String>> {
    let mut candidate = cse::Schematic::from_source(sch.filepath(), sch.to_source())?;
    let exits = power_junction_exits(tree);
    for &((x1, y1), (x2, y2)) in segments {
        add_stub_wire(&mut candidate, &exits, (x1, y1), (x2, y2));
    }
    RouteGuard::for_power(tree, sources[0], &sources[1..], power_net)
        .refusal("power wiring", &candidate.to_source())
}

pub(crate) async fn handle_batch_add_power_symbol(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    use copperpour_sexp::geometry::{point_on_segment, points_coincident};
    let sch_path = get_path(args, "schematic")?;
    let power_net = match require_str(args, "power_net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let requested = match require_array(args, "pins") {
        Ok(v) => v.clone(),
        Err(e) => return Ok(e),
    };
    if requested.is_empty() {
        return Ok(crate::tools::invalid_arg("pins", "give at least one pin"));
    }
    let max_gap = match &args["max_gap"] {
        serde_json::Value::Null => 10.16,
        v => match v.as_f64() {
            Some(gap) if gap >= 0.0 => gap,
            _ => {
                return Ok(crate::tools::invalid_arg(
                    "max_gap",
                    "must be a number of mm, 0 or more",
                ))
            }
        },
    };
    let stub_length = match power_stub_length(args, false) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let tree = parse_sexp(&content)?;
    // Ownership first, like the other placers: an unowned sheet is a
    // conflict whatever pins were named.
    let mut sch = cse::Schematic::from_source(&sch_path, content)?;
    let context = match crate::tools::sheet_instance_context(&sch_path, &mut sch) {
        Ok(context) => context,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &sch, &context) {
        return Ok(error.into_tool_result());
    }

    // Validate every selector before planning. Missing pin geometry is a
    // safety refusal, distinct from a stale or ambiguous selector.
    let mut points: Vec<PowerPoint> = Vec::new();
    let (mut obstacles, placed_pins) = PowerObstacles::with_drawn_pins(&tree);
    let mut errors = Vec::new();
    let mut blocking_reasons = Vec::new();
    for (index, pin) in requested.iter().enumerate() {
        let field = |key: &str| {
            pin[key].as_str().map(str::to_owned).ok_or_else(|| {
                crate::tools::invalid_arg(
                    &format!("pins[{index}].{key}"),
                    "missing or not a string",
                )
            })
        };
        let (reference, pin_number) = match (field("reference"), field("pin_number")) {
            (Ok(r), Ok(n)) => (r, n),
            (Err(e), _) | (_, Err(e)) => return Ok(e),
        };
        let rotation_index = match &pin["rotation"] {
            serde_json::Value::Null => None,
            value if value.as_f64().is_some_and(f64::is_finite) => Some(index),
            _ => {
                return Ok(crate::tools::invalid_arg(
                    &format!("pins[{index}].rotation"),
                    "must be a finite number of degrees",
                ))
            }
        };
        if obstacles.pin_geometry_unresolved(&reference) {
            let reason = obstacles
                .unresolved_pin_reason()
                .expect("reference is unresolved");
            errors.push(json!({
                "reference": reference,
                "pin_number": pin_number,
                "kind": "plan_blocked",
                "reasons": [&reason],
            }));
            blocking_reasons.push(reason);
            continue;
        }
        let (endpoint, outward) = match resolve_power_pin(&placed_pins, &reference, &pin_number) {
            Ok(pin) => (schematic_pin_endpoint(&pin.pin, pin.t), pin.outward()),
            Err(e) => return Ok(e),
        };
        let pin = (reference, pin_number);
        match points.iter_mut().find(|p| p.endpoint == endpoint) {
            Some(point) => {
                point.rotation_requests.extend(rotation_index);
                if !point.pins.contains(&pin) {
                    point.pins.push(pin);
                }
            }
            None => points.push(PowerPoint {
                pins: vec![pin],
                endpoint,
                outward,
                rotation_requests: rotation_index.into_iter().collect(),
                rotation: None,
            }),
        }
    }

    let mut existing = ExistingPower::new(&tree, &power_net);
    let mut already_connected = Vec::new();
    points.retain(|point| match existing.at(point.endpoint) {
        Some(existing) => {
            already_connected.push(json!({
                "pins": point.pins_json(),
                "existing_reference": existing,
                "x": round6(point.endpoint.0),
                "y": round6(point.endpoint.1),
            }));
            false
        }
        None => true,
    });

    let mut plans = Vec::new();
    let mut unjoined = Vec::new();
    for (index, group) in group_power_points(points, max_gap).into_iter().enumerate() {
        let mut not_joined_reason = None;
        if group.len() > 1 {
            let (wires, pin_at) = power_bar(&group, stub_length);
            let own: Vec<_> = group.iter().map(|point| point.endpoint).collect();
            let depth = group[0].depth_and_cross().0;
            let blocker = if group.iter().any(|point| point.depth_and_cross().0 != depth) {
                Some("pin tips are not exactly aligned for a shared bar".into())
            } else {
                match obstacles.blocking(&wires, &own) {
                    some @ Some(_) => some,
                    None => power_wires_refusal(&tree, &sch, &wires, &own, &power_net)?,
                }
            };
            if let Some(reason) = blocker {
                not_joined_reason = Some(reason);
            } else {
                obstacles.wires.extend(wires.iter().copied());
                obstacles.points.push((pin_at, "pin"));
                plans.push((
                    index,
                    PlannedPower {
                        outward: group[0].outward,
                        points: group,
                        pin_at,
                        wires,
                        not_joined_reason: None,
                    },
                ));
                continue;
            }
        }
        unjoined.push((index, group, not_joined_reason));
    }
    for (index, group, not_joined_reason) in unjoined {
        for mut point in group {
            let checked =
                match checked_power_stub(&obstacles, point.endpoint, point.outward, stub_length) {
                    Ok(stub) => match power_wires_refusal(
                        &tree,
                        &sch,
                        &[stub],
                        &[point.endpoint],
                        &power_net,
                    )? {
                        Some(reason) => Err(vec![reason]),
                        None => Ok(stub),
                    },
                    Err(reasons) => Err(reasons),
                };
            let stub = match checked {
                Ok(stub) => stub,
                Err(reasons) => {
                    if obstacles.unresolved_pins.is_empty() && point.rotation_requests.len() > 1 {
                        if let Err(error) = power_rotation_agreement(&point, &requested, false) {
                            return Ok(error);
                        }
                    }
                    errors.extend(point.pins.iter().map(|(reference, pin_number)| {
                        json!({
                            "reference": reference,
                            "pin_number": pin_number,
                            "kind": "plan_blocked",
                            "reasons": reasons,
                        })
                    }));
                    for reason in reasons {
                        if !blocking_reasons.contains(&reason) {
                            blocking_reasons.push(reason);
                        }
                    }
                    continue;
                }
            };
            point.rotation = match power_rotation_agreement(&point, &requested, true) {
                Ok(rotation) => rotation,
                Err(error) => return Ok(error),
            };
            obstacles.wires.push(stub);
            obstacles.points.push((stub.1, "pin"));
            plans.push((
                index,
                PlannedPower {
                    pin_at: stub.1,
                    outward: point.outward,
                    points: vec![point],
                    wires: vec![stub],
                    not_joined_reason: not_joined_reason.clone(),
                },
            ));
        }
    }
    plans.sort_by_key(|(index, _)| *index);
    let plans: Vec<_> = plans.into_iter().map(|(_, plan)| plan).collect();

    if plans.is_empty() {
        let mut reply = json!({
            "power_net": power_net,
            "groups": [],
            "already_connected": already_connected,
            "placed_count": 0,
            "wires_added_count": 0,
            "junctions_added": [],
        });
        if !errors.is_empty() {
            reply["message"] = json!("No new power stubs could be drawn. Nothing was written.");
            reply["error"] = json!({
                "kind": "plan_blocked",
                "operation": "batch_add_power_symbol",
                "reasons": blocking_reasons,
            });
            reply["errors"] = json!(errors);
            let mut result = CallToolResult::json(&reply);
            result.is_error = true;
            return Ok(result);
        }
        return Ok(CallToolResult::json(&reply));
    }

    let lib_id = format!("power:{power_net}");
    let src = match crate::tools::library::KiCadSymbolSource::for_file(&sch_path) {
        Ok(source) => source,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if !cse::library::ensure_lib_symbol(&mut sch, &lib_id, &src) {
        return Ok(crate::tools::lib_symbol_not_found_error(&lib_id, &src));
    }
    let Some(power_pin) = power_symbol_pin(&sch, &lib_id) else {
        return Ok(crate::tools::invalid_arg(
            "power_net",
            &format!("'{lib_id}' does not have exactly one pin"),
        ));
    };

    let existing_wires = cse_wires_to_sexp(&sch);
    let mut numbering = PwrNumbering::for_sheet(&sch_path, &sch, &lib_id, &context);
    let mut placed = Vec::new();
    let mut new_wires: Vec<copperpour_sexp::schematic::Wire> = Vec::new();
    let planned_wire_ids: Vec<Vec<String>> = plans
        .iter()
        .map(|plan| {
            plan.wires
                .iter()
                .map(|&((x1, y1), (x2, y2))| {
                    let uuid = sch.add_wire(x1, y1, x2, y2).uuid.clone();
                    new_wires.push(Wire {
                        x1,
                        y1,
                        x2,
                        y2,
                        uuid: Some(uuid.clone()),
                    });
                    uuid
                })
                .collect()
        })
        .collect();
    // Joined symbols have fixed rotation. Draw them before choosing a lone
    // symbol's rotation so the trial sees their bodies and fields as well as
    // their wires, even when the joined group was requested later.
    let mut placement_order: Vec<_> = plans.iter().zip(planned_wire_ids).enumerate().collect();
    placement_order.sort_by_key(|(_, (plan, _))| plan.points.len() == 1);
    for (index, (plan, wire_uuids)) in placement_order {
        if let [point] = plan.points.as_slice() {
            let (_, placement, pin) = add_power_on_pin(
                &mut sch,
                &context,
                &mut numbering,
                &power_net,
                &lib_id,
                &power_pin,
                point.endpoint,
                point.outward,
                Some((plan.wires[0], wire_uuids[0].clone())),
                point.rotation,
                &tree,
            )?;
            placed.push((index, (placement, wire_uuids, Some(pin))));
            continue;
        }
        let rotation = copperpour_sexp::schematic::rotation_facing(&power_pin, plan.outward);
        let (x, y) = power_symbol_origin(&power_pin, plan.pin_at, rotation);
        let (_, _, placement) = add_power_symbol_to(
            &mut sch,
            &context,
            &mut numbering,
            &lib_id,
            &power_net,
            x,
            y,
            rotation,
        );
        placed.push((index, (placement, wire_uuids, None)));
    }
    placed.sort_by_key(|(index, _)| *index);

    // Dots where a stub meets the bar mid-span, and where a new power pin
    // lands mid-wire; KiCad connects neither without one.
    let all_wires: Vec<Wire> = existing_wires.iter().chain(&new_wires).cloned().collect();
    let on_new = |(x, y): (f64, f64)| {
        new_wires
            .iter()
            .any(|w| point_on_segment(x, y, w.x1, w.y1, w.x2, w.y2, 0.01))
    };
    let mut junctions: Vec<(f64, f64)> = find_t_junctions(&all_wires, 0.01)
        .into_iter()
        .filter(|p| on_new(*p))
        .collect();
    let power_pins: Vec<(f64, f64)> = plans.iter().map(|p| p.pin_at).collect();
    for w in &all_wires {
        junctions.extend(pins_mid_segment(&power_pins, w.x1, w.y1, w.x2, w.y2));
    }
    // A bar's corners and its power pin, judged as a new wire's ends are: a
    // two-pin group's symbol sits on a corner, where the stub, the bar and
    // the power pin are three exits (#376).
    let exits: Vec<(f64, f64)> = power_junction_exits(&tree)
        .into_iter()
        .chain(power_pins.iter().copied())
        .collect();
    for plan in &plans {
        // `power_bar` draws the bar last.
        let Some(&(first, last)) = plan.wires.last() else {
            continue;
        };
        junctions.extend(
            [first, last, plan.pin_at]
                .into_iter()
                .filter(|&(x, y)| wire_end_needs_junction(&all_wires, &exits, x, y, 0.01)),
        );
    }
    let mut junctions_added: Vec<(f64, f64)> = Vec::new();
    for (x, y) in junctions {
        let present = sch
            .junctions
            .iter()
            .map(|j| (j.x, j.y))
            .chain(junctions_added.iter().copied())
            .any(|(jx, jy)| points_coincident(x, y, jx, jy, 0.01));
        if !present {
            sch.add_junction(x, y);
            junctions_added.push((x, y));
        }
    }
    sch.overwrite()?;

    let uncertain = |reason: String| {
        Ok(super::mutation_outcome_uncertain(
            &sch_path,
            "batch_add_power_symbol",
            reason,
        ))
    };
    #[cfg(test)]
    power_orientation_tests::run_before_power_readback(&sch_path);
    let committed_source = match read_consistent(&sch_path) {
        Ok(source) => source,
        Err(error) => return uncertain(format!("saved schematic could not be read: {error}")),
    };
    let committed = match cse::Schematic::from_source(&sch_path, committed_source.as_str()) {
        Ok(committed) => committed,
        Err(error) => return uncertain(format!("saved schematic could not be loaded: {error}")),
    };
    let committed_tree = match parse_sexp(&committed_source) {
        Ok(tree) => tree,
        Err(error) => return uncertain(format!("saved wire placement could not be read: {error}")),
    };
    let committed_wires = extract_wires(&committed_tree);
    let committed_junctions = copperpour_sexp::schematic::extract_junctions(&committed_tree);
    for w in &new_wires {
        let found = w.uuid.as_deref().and_then(|uuid| {
            observed_power_wire(&committed_wires, uuid, (w.x1, w.y1), (w.x2, w.y2))
        });
        if found.is_none() {
            return uncertain(format!(
                "wire {} is not in the saved file",
                w.uuid.as_deref().unwrap_or("")
            ));
        }
    }
    for &(x, y) in &junctions_added {
        if !committed_junctions
            .iter()
            .any(|&(jx, jy)| points_coincident(x, y, jx, jy, 0.01))
        {
            return uncertain(format!(
                "junction at ({}, {}) is not in the saved file",
                fmt_f64(x),
                fmt_f64(y)
            ));
        }
    }

    let mut groups = Vec::new();
    for (plan, (_, (placement, wire_uuids, pin))) in plans.iter().zip(&placed) {
        let observed = match super::sch_components::placed_component_readback(
            &sch_path, &committed, placement, &context,
        ) {
            Ok(observed) => observed,
            Err(error) => {
                return uncertain(format!(
                    "saved power symbol readback failed: {}",
                    super::sch_batch::error_text(&error)
                ))
            }
        };
        let pins: Vec<serde_json::Value> = plan
            .points
            .iter()
            .flat_map(|p| p.pins_json().as_array().cloned().unwrap_or_default())
            .collect();
        let mut group = json!({
            "pins": pins,
            "joined": plan.points.len() > 1,
            "symbol": {
                "reference": observed["reference"],
                "uuid": observed["uuid"],
                "x": observed["x"],
                "y": observed["y"],
                "rotation": observed["rotation"],
            },
            "wire_uuids": wire_uuids,
        });
        if let Some(pin) = pin {
            if let Err(reason) = pin.disclose(&mut group["symbol"], &tree, &committed_tree) {
                return uncertain(reason);
            }
        } else {
            let ignored: Vec<_> = pins
                .iter()
                .filter(|pin| {
                    requested.iter().any(|entry| {
                        !entry["rotation"].is_null()
                            && entry["reference"] == pin["reference"]
                            && entry["pin_number"] == pin["pin_number"]
                    })
                })
                .collect();
            if !ignored.is_empty() {
                group["ignored_rotations"] = json!(ignored);
            }
        }
        if let Some(reason) = &plan.not_joined_reason {
            group["not_joined_reason"] = json!(reason);
        }
        groups.push(group);
    }

    let mut reply = json!({
        "power_net": power_net,
        "groups": groups,
        "already_connected": already_connected,
        "placed_count": placed.len(),
        "wires_added_count": new_wires.len(),
        "junctions_added": junctions_added
            .iter()
            .map(|(x, y)| json!({"x": round6(*x), "y": round6(*y)}))
            .collect::<Vec<_>>(),
    });
    if !errors.is_empty() {
        reply["errors"] = json!(errors);
    }
    numbering.disclose(&mut reply);
    Ok(CallToolResult::json(&reply))
}

async fn handle_add_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

async fn handle_batch_add_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let positions = match require_array(args, "positions") {
        Ok(a) => a.clone(),
        Err(e) => return Ok(e),
    };

    let mut sch = cse::Schematic::load(&sch_path)?;
    let mut added: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for (i, p) in positions.iter().enumerate() {
        match (p["x"].as_f64(), p["y"].as_f64()) {
            (Some(x), Some(y)) => {
                sch.add_no_connect(x, y);
                added.push(json!({ "x": x, "y": y }));
            }
            _ => errors.push(format!("Position {i}: needs numeric x and y")),
        }
    }
    sch.overwrite()?;

    Ok(CallToolResult::json(&json!({
        "added_count": added.len(),
        "added": added,
        "errors": errors
    })))
}

async fn handle_delete_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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
fn find_no_connect_block_at(content: &str, x: f64, y: f64) -> Option<(usize, usize)> {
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

async fn handle_batch_delete_no_connect(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

async fn handle_add_junction(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

async fn handle_batch_add_junction(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

pub(super) fn check_net_label_pin(reference: &str, pin: &NamedPin) -> Result<(), String> {
    // With a stub the wire starts here; without one the label is drawn here.
    if saved_wire_point(pin.endpoint()) != schematic_pin_endpoint(&pin.pin, pin.t) {
        return Err(format!(
            "{reference}.{}: KiCad would read the wire or label anchor away from the pin tip",
            pin.pin.number
        ));
    }
    Ok(())
}

async fn handle_connect_to_net(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let net = match require_str(args, "net") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let direction = opt_str(args, "direction").unwrap_or("auto");
    let fixed_length = opt_f64(args, "stub_length");
    // A negative length would flip the stub's direction; 0 is a label on the
    // point with no wire, as in batch_connect_to_net.
    if fixed_length.is_some_and(|length| length < 0.0 || !length.is_finite()) {
        return Ok(invalid_field(
            "stub_length",
            "must be a finite number >= 0",
            "'stub_length' must be a finite number >= 0 (0 places the label on the point with no wire)",
        ));
    }
    let label_type = opt_str(args, "label_type").unwrap_or("net_label");

    let (source, tree) = read_schematic(&sch_path)?;

    // Name the pin, or give its coordinates. A named anchor must match where
    // KiCad reads the pin, not just where the planner would draw it.
    let unpaired = |missing: &str| {
        invalid_field(
            missing,
            "'reference' and 'pin_number' go together",
            "'reference' and 'pin_number' must be given together",
        )
    };
    let (pin_x, pin_y, outward) = match (opt_str(args, "reference"), opt_str(args, "pin_number")) {
        (Some(reference), Some(pin_number)) => {
            match PlacedPins::new(&tree).resolve(reference, pin_number) {
                Ok(pin) => {
                    if let Err(reason) = check_net_label_pin(reference, &pin) {
                        let message = format!("connect_to_net did not place a label: {reason}");
                        return Ok(CallToolResult::error_kind(
                            ToolErrorKind::PlanBlocked {
                                operation: "connect_to_net".into(),
                                reasons: vec![reason],
                            },
                            message,
                        ));
                    }
                    let (x, y) = pin.endpoint();
                    (x, y, Some(pin.outward()))
                }
                Err(refusal) => {
                    return Ok(refusal.result("connect", "Give pin_x + pin_y for the one you mean."))
                }
            }
        }
        (Some(_), None) => return Ok(unpaired("pin_number")),
        (None, Some(_)) => return Ok(unpaired("reference")),
        (None, None) => match (require_f64(args, "pin_x"), require_f64(args, "pin_y")) {
            (Ok(x), Ok(y)) => (x, y, None),
            // Structured, not free text: a missing coordinate is an
            // InvalidArgument like any other, and the reason names the way in
            // that the caller did not take.
            (x, _) => {
                let field = if x.is_err() { "pin_x" } else { "pin_y" };
                return Ok(invalid_field(
                    field,
                    "give either 'reference' + 'pin_number' or 'pin_x' + 'pin_y'",
                    format!(
                        "Missing '{field}': give either 'reference' + 'pin_number' \
                         or 'pin_x' + 'pin_y'"
                    ),
                ));
            }
        },
    };

    // Where the stub goes, and how the label at its end must read: text
    // running back over the symbol covers its pin names (pin_label_rotation).
    let outward = outward.or_else(|| crate::tools::pin_outward_at(&tree, pin_x, pin_y));
    let pin = (pin_x, pin_y);
    let dirs = crate::tools::stub_directions(direction, outward);
    let exits = crate::tools::junction_exit_points(&tree);
    const LENGTHS: [f64; 3] = [2.54, 5.08, 7.62];
    let lengths = fixed_length
        .as_ref()
        .map_or(LENGTHS.as_slice(), std::slice::from_ref);
    let scratch = || cse::Schematic::from_source(&sch_path, source.as_str());
    // A label on the anchor introduces no extra joins through a wire.
    let guard = if fixed_length == Some(0.0) {
        None
    } else {
        let guard = match stub_route_guard(scratch()?, pin, label_type, &net, &[])? {
            Ok(guard) => guard,
            Err(reasons) => return Ok(route_blocked("connect_to_net", reasons)),
        };
        Some(guard)
    };

    let mut selected = None;
    let mut refused = Vec::new();
    'directions: for dir in dirs {
        for &length in lengths {
            let mut candidate = scratch()?;
            let (label_uuid, wire_uuid) =
                add_net_stub(&mut candidate, &exits, pin, &dir, length, label_type, &net);
            let content = candidate.to_source();
            let after = parse_sexp(&content)?;
            if let Some(reason) = guard
                .as_ref()
                .and_then(|guard| guard.refusal_in(&format!("{} stub", dir.name), &after))
            {
                // A pin at the end of a short stub can block longer tries too.
                if !refused.contains(&reason) {
                    refused.push(reason);
                }
                continue;
            }
            let mut changed_uuids = vec![label_uuid.as_str()];
            changed_uuids.extend(wire_uuid.as_deref());
            let clearance =
                super::sch_analysis::added_clearance_findings(&tree, &after, &changed_uuids);
            let clear = clearance.findings.is_empty();
            if selected.is_none() || clear {
                selected = Some((content, after, dir, label_uuid, wire_uuid, clearance));
                if clear {
                    break 'directions;
                }
            }
        }
    }
    let Some((content, after, dir, label_uuid, wire_uuid, clearance)) = selected else {
        return Ok(route_blocked("connect_to_net", refused));
    };
    let tag = if label_type == "global_label" {
        "global_label"
    } else {
        "label"
    };
    let (label_x, label_y, label_rot) = after
        .find_all(tag)
        .into_iter()
        .find(|node| node.find_str("uuid") == Some(label_uuid.as_str()))
        .and_then(parse_at)
        .ok_or_else(|| anyhow::anyhow!("prepared stub label has no saved position"))?;
    let wire = wire_uuid
        .map(|uuid| {
            extract_wires(&after)
                .into_iter()
                .find(|wire| wire.uuid.as_deref() == Some(uuid.as_str()))
                .ok_or_else(|| anyhow::anyhow!("prepared stub wire has no saved endpoints"))
        })
        .transpose()?;
    write_atomic_if_unchanged(&sch_path, &source, &content)?;

    Ok(CallToolResult::json(&json!({
        "connected": net,
        "direction": dir.name,
        "wire": wire.as_ref().map(|w| json!({ "x1": pin_x, "y1": pin_y, "x2": w.x2, "y2": w.y2 })),
        "label": { "x": label_x, "y": label_y, "rotation": label_rot },
        "stub_length": wire.map_or(0.0, |w| round6((w.x2 - w.x1).hypot(w.y2 - w.y1))),
        "text_overlaps": clearance.findings,
        "bounds_unresolved": clearance.bounds_unresolved,
    })))
}

fn stub_route_guard(
    mut asked: cse::Schematic,
    pin: (f64, f64),
    label_type: &str,
    net: &str,
    requested: &[(f64, f64)],
) -> anyhow::Result<Result<RouteGuard, Vec<String>>> {
    add_stub_label(&mut asked, label_type, net, pin, 0.0);
    let before = parse_sexp(&asked.to_source())?;
    Ok(RouteGuard::new(&before, pin, requested).ok_or_else(|| {
        vec![format!(
            "cannot check what the stub would join: {}",
            crate::tools::UNRESOLVED_PIN_GEOMETRY
        )]
    }))
}

/// Draw `connect_to_net`'s stub: a wire `stub_length` from `pin` along `dir`
/// with the junctions it needs, and a net or global label at its end. Returns
/// the UUIDs of the label and the optional wire.
fn add_net_stub(
    sch: &mut cse::Schematic,
    exits: &[(f64, f64)],
    pin: (f64, f64),
    dir: &StubDirection,
    stub_length: f64,
    label_type: &str,
    net: &str,
) -> (String, Option<String>) {
    let end = dir.end(pin, stub_length);
    // A zero-length stub is a label on the point: no degenerate wire.
    let wire = (stub_length > 0.0).then(|| add_stub_wire(sch, exits, pin, end));
    let label = add_stub_label(sch, label_type, net, end, dir.label_rotation);
    (label, wire)
}

/// The first of `dirs` along which [`add_net_stub`] from `pin` joins nothing
/// beyond the net the caller asked for (#117): what a label named `net` on
/// `pin` would join, and the nets at `requested`. A stub ending on or running
/// over another pin dots it, and joins it to that net.
///
/// The inner `Err` holds one reason per direction tried, or why none could be
/// checked.
#[allow(clippy::too_many_arguments)]
pub(crate) fn clear_stub_direction(
    sch: &cse::Schematic,
    exits: &[(f64, f64)],
    pin: (f64, f64),
    dirs: &[StubDirection],
    stub_length: f64,
    label_type: &str,
    net: &str,
    requested: &[(f64, f64)],
) -> anyhow::Result<Result<StubDirection, Vec<String>>> {
    let source = sch.to_source();
    let scratch = || cse::Schematic::from_source(sch.filepath(), source.as_str());
    let guard = match stub_route_guard(scratch()?, pin, label_type, net, requested)? {
        Ok(guard) => guard,
        Err(reasons) => return Ok(Err(reasons)),
    };
    let mut refused = Vec::new();
    for dir in dirs {
        let mut stubbed = scratch()?;
        add_net_stub(&mut stubbed, exits, pin, dir, stub_length, label_type, net);
        match guard.refusal(&format!("{} stub", dir.name), &stubbed.to_source())? {
            Some(reason) => refused.push(reason),
            None => return Ok(Ok(*dir)),
        }
    }
    Ok(Err(refused))
}

/// The wire half of [`add_net_stub`]: the wire, plus the junction dots
/// [`new_wire_junctions`] calls for.
pub(crate) fn add_stub_wire(
    sch: &mut cse::Schematic,
    exits: &[(f64, f64)],
    (x1, y1): (f64, f64),
    (x2, y2): (f64, f64),
) -> String {
    // T-junction detection for the wire stub
    let mut existing_wires = cse_wires_to_sexp(sch);
    existing_wires.push(copperpour_sexp::schematic::Wire {
        x1,
        y1,
        x2,
        y2,
        uuid: None,
    });
    let junctions = new_wire_junctions(&existing_wires, exits, (x1, y1), (x2, y2));

    let uuid = sch.add_wire(x1, y1, x2, y2).uuid.clone();
    add_missing_junctions(sch, &junctions);
    uuid
}

/// The label half of [`add_net_stub`].
pub(crate) fn add_stub_label(
    sch: &mut cse::Schematic,
    label_type: &str,
    net: &str,
    (x, y): (f64, f64),
    rotation: f64,
) -> String {
    // set_rotation, not `at.rotation = …`: a bare rotation leaves `effects`
    // unset, and KiCad then centres the text on the anchor (#43).
    match label_type {
        "global_label" => {
            sch.add_global_label(net, "input", x, y);
            let idx = sch.global_labels.len() - 1;
            let gl = sch.global_labels.get_mut(idx).expect("just pushed");
            gl.set_rotation(rotation);
            gl.uuid.clone()
        }
        _ => {
            let label = sch.add_label(net, x, y);
            label.set_rotation(rotation);
            label.uuid.clone()
        }
    }
}

async fn handle_connect_pins(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let ref1 = match require_str(args, "ref1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin1 = match require_str(args, "pin1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let ref2 = match require_str(args, "ref2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin2 = match require_str(args, "pin2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    // Parse the schematic tree
    let (content, tree) = read_schematic(&sch_path)?;
    let pins = PlacedPins::new(&tree);
    // No coordinate form here: an ambiguous pin is wired by its endpoint.
    const RECOVERY: &str = "Call add_schematic_connection with the endpoint of the one you mean.";
    let from = match pins.resolve(&ref1, &pin1) {
        Ok(pin) => pin,
        Err(refusal) => return Ok(refusal.result("connect", RECOVERY)),
    };
    let to = match pins.resolve(&ref2, &pin2) {
        Ok(pin) => pin,
        Err(refusal) => return Ok(refusal.result("connect", RECOVERY)),
    };
    // Route wire(s) between the two pin endpoints
    let instance_paths = std::cell::OnceCell::new();
    let routed = match route_between_pins(&content, &tree, &from, &to, || {
        instance_paths
            .get_or_init(|| contact_instance_paths(&sch_path, &tree))
            .as_deref()
    })? {
        Ok(PinRoute::Drawn(routed)) => routed,
        Ok(PinRoute::AlreadyConnected { x, y }) => {
            return Ok(CallToolResult::json(&json!({
                "already_connected": true, "x": x, "y": y,
            })));
        }
        Err(refusal) => return Ok(refusal.result("connect_pins")),
    };

    write_atomic_if_unchanged(&sch_path, &content, &routed.content)?;

    let (x1, y1) = routed.path[0];
    let (x2, y2) = *routed.path.last().expect("a drawn route has an endpoint");
    Ok(CallToolResult::json(&json!({
        "connected": {
            "from": { "ref": ref1, "pin": pin1, "x": x1, "y": y1 },
            "to":   { "ref": ref2, "pin": pin2, "x": x2, "y": y2 }
        },
        "path": routed.path
    })))
}

async fn handle_add_schematic_connection(
    args: &serde_json::Value,
    _ctx: &ToolContext,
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

    let content = read_consistent(&sch_path)?;
    let routed = match route_between(&content, x1, y1, x2, y2)? {
        Ok(routed) => routed,
        Err(refusal) => return Ok(refusal.result("add_schematic_connection")),
    };

    write_atomic_if_unchanged(&sch_path, &content, &routed.content)?;
    Ok(CallToolResult::json(&json!({
        "connected": { "from": [x1, y1], "to": [x2, y2] },
        "path": routed.path
    })))
}

#[cfg(test)]
mod unit_aware_wiring_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    /// A schematic with an embedded LM2904-style dual op-amp (unit 1 = pins
    /// 1-3, unit 2 = pins 5-7) placed twice: U1 as unit 1, U2 as unit 2.
    fn dual_opamp_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let pin = |num: &str, x: f64, y: f64, angle: u32| {
            format!(
                "\t\t\t(pin passive line (at {x} {y} {angle}) (length 2.54)\n\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t(number \"{num}\" (effects (font (size 1.27 1.27))))\n\t\t\t)\n"
            )
        };
        let lib_sym = format!(
            "\t\t(symbol \"Test:OP2\"\n\t\t\t(symbol \"OP2_1_1\"\n{}{}{}\t\t\t)\n\t\t\t(symbol \"OP2_2_1\"\n{}{}{}\t\t\t)\n\t\t)\n",
            pin("1", -7.62, 2.54, 0),
            pin("2", -7.62, -2.54, 0),
            pin("3", 7.62, 0.0, 180),
            pin("5", -7.62, 2.54, 0),
            pin("6", -7.62, -2.54, 0),
            pin("7", 7.62, 0.0, 180),
        );
        let inst = |reference: &str, unit: u32, x: f64, uuid: &str| {
            format!(
                "\t(symbol\n\t\t(lib_id \"Test:OP2\")\n\t\t(at {x} 80 0)\n\t\t(unit {unit})\n\t\t(uuid \"{uuid}\")\n\t\t(property \"Reference\" \"{reference}\"\n\t\t\t(at {x} 75 0)\n\t\t)\n\t)\n"
            )
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dual.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20250610)\n\t(generator \"konnect\")\n\t(uuid \"3af69a4c-1faa-40bd-91dc-c4fc245c4cbd\")\n\t(lib_symbols\n{}\t)\n{}{})\n",
                lib_sym,
                inst("U1", 1, 100.0, "aaaaaaaa-1111-1111-1111-111111111111"),
                inst("U2", 2, 150.0, "bbbbbbbb-2222-2222-2222-222222222222"),
            ),
        )
        .unwrap();
        (dir, path)
    }

    /// `connect_pins` routes between two pin endpoints that are `f64` sums,
    /// `101.6 - 3.81` and `120.65 + 3.81`, through the raw wire and junction
    /// formatters. The file must carry them as KiCad writes them (#766).
    #[tokio::test]
    async fn connect_pins_writes_the_coordinates_kicad_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("written_coordinates_kicad10.kicad_sch");
        std::fs::write(
            &path,
            include_str!("../../tests/fixtures/written_coordinates_kicad10.kicad_sch"),
        )
        .unwrap();
        let result = handle_connect_pins(
            &json!({
                "schematic": path.display().to_string(),
                "ref1": "R1", "pin1": "1",
                "ref2": "R2", "pin2": "2"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("(xy 139.7 97.79) (xy 124.46 97.79)"),
            "{after}"
        );
        assert!(
            after.contains("(xy 124.46 97.79) (xy 124.46 96.52)"),
            "{after}"
        );
        // The new wire starts mid-span on the wire from label A, so a dot
        // is added there too.
        assert!(after.contains("(at 139.7 97.79)"), "{after}");
        assert!(!after.contains("97.78999"), "{after}");
        assert!(!after.contains("124.46000"), "{after}");
    }

    #[tokio::test]
    async fn connect_pins_uses_the_instance_unit() {
        let (_d, path) = dual_opamp_schematic();

        // U1 is unit 1: its pins are 1-3. U2 is unit 2: pins 5-7.
        let ok = handle_connect_pins(
            &json!({
                "schematic": path.display().to_string(),
                "ref1": "U1", "pin1": "1",
                "ref2": "U2", "pin2": "5"
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(
            !ok.is_error,
            "unit-owned pins must connect: {:?}",
            ok.content
        );

        // Pin 5 belongs to unit 2 — asking for it on the unit-1 instance must
        // fail instead of wiring to a superimposed phantom position (#35).
        let err = handle_connect_pins(
            &json!({
                "schematic": path.display().to_string(),
                "ref1": "U1", "pin1": "5",
                "ref2": "U2", "pin2": "6"
            }),
            &test_ctx(),
        )
        .await;
        let msg = format!("{:?}", err);
        assert!(
            err.is_err() || err.as_ref().is_ok_and(|r| r.is_error),
            "pin 5 on a unit-1 instance must not resolve: {msg}"
        );
        assert!(
            msg.contains("unit 1"),
            "error should name the instance unit: {msg}"
        );
    }

    /// U1 has a single pin at (101.6, 76.2) — on the 1.27 grid so add_wire's
    /// snapping keeps the new wire exactly through it.
    fn single_pin_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pin.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Test:P1\"\n\t\t\t(symbol \"P1_1_1\"\n\t\t\t\t(pin passive line (at 0 0 0) (length 2.54)\n\t\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 101.6 76.2 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\"\n\t\t\t(at 101.6 71.12 0)\n\t\t)\n\t)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n",
        )
        .unwrap();
        (dir, path)
    }

    /// Drawing a wire across an existing pin mid-segment must auto-insert a
    /// junction dot — KiCad connects a mid-wire pin only through a junction.
    #[tokio::test]
    async fn add_wire_over_pin_inserts_junction() {
        let (_d, path) = single_pin_schematic();
        let result = handle_add_wire(
            &json!({
                "schematic": path.display().to_string(),
                "x1": 96.52, "y1": 76.2, "x2": 106.68, "y2": 76.2
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        let after = std::fs::read_to_string(&path).unwrap();
        let tree = copperpour_sexp::parse_sexp(&after).unwrap();
        let juncs = copperpour_sexp::schematic::extract_junctions(&tree);
        assert!(
            juncs
                .iter()
                .any(|&(x, y)| (x - 101.6).abs() < 0.01 && (y - 76.2).abs() < 0.01),
            "junction expected at the mid-wire pin, got {juncs:?}"
        );
    }

    /// #744: the response echoes the snapped point, and 132 × 1.27 is
    /// `167.64000000000001` in `f64`.
    #[tokio::test]
    async fn add_wire_reports_the_snapped_point_as_kicad_writes_it() {
        let (_d, path) = bare_schematic();
        let result = handle_add_wire(
            &json!({
                "schematic": path.display().to_string(),
                "x1": 101.6, "y1": 167.64, "x2": 111.76, "y2": 167.64
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(
            body["added_wire"],
            json!({ "x1": 101.6, "y1": 167.64, "x2": 111.76, "y2": 167.64 })
        );
    }

    // ─── One junction per T, however many wires arrive ─────────────────────

    /// An empty sheet: these tests only need somewhere to put wires.
    fn bare_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bare.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n",
        )
        .unwrap();
        (dir, path)
    }

    /// A rail plus three taps hanging off it: each tap makes one T.
    fn rail_and_taps() -> (Vec<serde_json::Value>, Vec<(f64, f64)>) {
        let rail = json!({ "x1": 101.6, "y1": 101.6, "x2": 127.0, "y2": 101.6 });
        let taps: Vec<f64> = vec![106.68, 111.76, 116.84];
        let wires = std::iter::once(rail)
            .chain(
                taps.iter()
                    .map(|&x| json!({ "x1": x, "y1": 101.6, "x2": x, "y2": 106.68 })),
            )
            .collect();
        (wires, taps.into_iter().map(|x| (x, 101.6)).collect())
    }

    fn junctions_at(path: &std::path::Path, x: f64, y: f64) -> usize {
        let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        copperpour_sexp::schematic::extract_junctions(&tree)
            .iter()
            .filter(|&&(jx, jy)| (jx - x).abs() < 0.01 && (jy - y).abs() < 0.01)
            .count()
    }

    /// Each call used to re-emit a dot at every T already on the sheet — five
    /// wires left five dots stacked on one point.
    #[tokio::test]
    async fn repeated_add_wire_leaves_one_junction_per_t() {
        let (_d, path) = bare_schematic();
        let (wires, tees) = rail_and_taps();
        for w in &wires {
            let mut args = json!({ "schematic": path.display().to_string() });
            for (k, v) in w.as_object().unwrap() {
                args[k] = v.clone();
            }
            let result = handle_add_wire(&args, &test_ctx()).await.unwrap();
            assert!(!result.is_error, "{:?}", result.content);
        }
        for (x, y) in tees {
            assert_eq!(junctions_at(&path, x, y), 1, "T at ({x}, {y})");
        }
    }

    /// The same in one batch, where the duplication was quadratic.
    #[tokio::test]
    async fn batch_add_wire_leaves_one_junction_per_t() {
        let (_d, path) = bare_schematic();
        let (wires, tees) = rail_and_taps();
        let result = handle_batch_add_wire(
            &json!({ "schematic": path.display().to_string(), "wires": wires }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        for (x, y) in tees {
            assert_eq!(junctions_at(&path, x, y), 1, "T at ({x}, {y})");
        }
    }

    /// Fixture provenance: built with Konnect tools against the stock `Device:R`,
    /// then rewritten by `kicad-cli sch upgrade` so the committed text is
    /// eeschema's own output — it carries `ki_fp_filters`, `embedded_fonts`,
    /// `exclude_from_sim` and full pin geometry that a hand-written sheet does
    /// not (CONTRIBUTING.md). One sheet holds every case at a distinct
    /// coordinate, so each test also proves the pass leaves the others alone.
    ///
    ///   (120.65, 139.7)   R1's pin mid-span on a lone wire, dot earned
    ///   (120.65, 170.18)  a real T of two wires, dot always justified
    ///   (190.5,  140.0)   two wires merely crossing, no dot
    ///   (190.5,  200.66)  R3's pin mid-span but flagged no-connect, no dot
    ///   (260.35, 140.0)   a bus tee with its dot
    const RECONCILE_SCH: &str = include_str!("../../tests/fixtures/junction_reconcile.kicad_sch");

    fn dots(src: &str) -> Vec<(String, String)> {
        regex_lite_junctions(src)
    }

    /// Junction coordinates, as written.
    fn regex_lite_junctions(src: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for chunk in src.split("(junction").skip(1) {
            if let Some(at) = chunk.split("(at ").nth(1) {
                if let Some(inner) = at.split(')').next() {
                    let mut it = inner.split_whitespace();
                    if let (Some(x), Some(y)) = (it.next(), it.next()) {
                        out.push((x.to_string(), y.to_string()));
                    }
                }
            }
        }
        out
    }

    fn has_dot(src: &str, x: &str, y: &str) -> bool {
        dots(src).iter().any(|(a, b)| a == x && b == y)
    }

    /// R1's pin still sits at (120.65, 139.7), so its dot is justified and must
    /// survive being asked about. The pruning case needs the pin to actually
    /// leave, which is a move — covered end-to-end in sch_batch against this
    /// same fixture.
    #[test]
    fn reconcile_keeps_a_dot_its_pin_still_justifies() {
        let (out, added, pruned) =
            reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(120.65, 139.7)]);
        assert_eq!((added, pruned), (0, 0), "the pin is still there");
        assert!(has_dot(&out, "120.65", "139.7"));
    }

    /// A hierarchical sheet pin justifies a dot exactly as a symbol pin does —
    /// it is one of the exits the keep rule counts, and nothing else here
    /// reaches that. Candidate points come from moved *symbol* pins, so the branch
    /// only decides anything when a symbol pin vacates a point a sheet pin also
    /// holds: in this fixture R1's pin, `test`'s SHPIN and the dot all sit at
    /// (139.7, 190.5) on a wire's interior. Ask about it with R1 gone — the
    /// post-move state — and the dot must stay.
    ///
    /// Its own fixture rather than an addition to `junction_reconcile`, so the
    /// tests already merged against that sheet keep the inputs they were written
    /// for. Built with Konnect tools, then rewritten by `kicad-cli sch upgrade`
    /// so the committed text is eeschema's own — including the sheet-pin
    /// placement, which KiCad snaps to the sheet border.
    #[test]
    fn reconcile_keeps_a_dot_a_sheet_pin_still_justifies() {
        const SHEET_PIN_SCH: &str =
            include_str!("../../tests/fixtures/junction_sheet_pin.kicad_sch");
        let without_r1 = fixture_without_symbol(SHEET_PIN_SCH, "R1");

        let (out, added, pruned) = reconcile_junctions_at(without_r1, &[(139.7, 190.5)]);
        assert_eq!(
            (added, pruned),
            (0, 0),
            "the sheet pin still justifies the dot"
        );
        assert!(
            has_dot(&out, "139.7", "190.5"),
            "the dot must survive: {out}"
        );
    }

    /// The fixture with one placed symbol removed, so its pins vanish — the
    /// post-move state without needing a move.
    ///
    /// Guarded, because a silent failure here would be invisible:
    /// `reconcile_junctions_at` returns its input unchanged when the sheet does
    /// not parse, which is exactly what a passing sheet-pin test looks like. If
    /// this ever stops removing what it should, the assertions below fail loudly
    /// instead of the test going quietly green.
    fn fixture_without_symbol(src: &str, reference: &str) -> String {
        let needle = format!("(property \"Reference\" \"{reference}\"");
        let at = src.find(&needle).expect("fixture carries that reference");
        let start = src[..at]
            .rfind("(symbol")
            .expect("reference sits inside a symbol");
        let mut depth = 0usize;
        let mut end = start;
        for (i, c) in src[start..].char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + i + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        assert!(end > start, "never closed the symbol block");
        let out = format!("{}{}", &src[..start], &src[end..]);
        assert!(!out.contains(&needle), "the symbol is still there");
        assert_eq!(
            out.matches('(').count(),
            out.matches(')').count(),
            "removal left unbalanced parens, so the sheet would not parse"
        );
        out
    }

    /// A real T — two wires meeting — is never touched.
    #[test]
    fn reconcile_keeps_a_real_tee() {
        let (out, added, pruned) =
            reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(120.65, 170.18)]);
        assert_eq!((added, pruned), (0, 0), "a T stays");
        assert!(has_dot(&out, "120.65", "170.18"));
    }

    /// Two wires that merely CROSS are separate nets in KiCad until a junction
    /// says otherwise. A pin landing there must NOT get one: that would merge
    /// two nets, the silent connectivity change #120 exists to stop.
    #[test]
    fn a_pin_landing_on_a_crossing_does_not_merge_the_nets() {
        let before = dots(RECONCILE_SCH).len();
        let (out, added, pruned) =
            reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(190.5, 140.0)]);
        assert_eq!(
            (added, pruned),
            (0, 0),
            "an ambiguous crossing is left alone"
        );
        assert_eq!(dots(&out).len(), before, "no dot invented at the crossing");
    }

    /// A no-connect flag is the user saying "this pin stays unconnected" — a
    /// move landing it mid-span must not wire it up with a dot.
    #[test]
    fn reconcile_does_not_add_a_dot_over_a_no_connect() {
        let (out, added, pruned) =
            reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(190.5, 200.66)]);
        assert_eq!((added, pruned), (0, 0), "a no-connect forbids the dot");
        assert!(!has_dot(&out, "190.5", "200.66"));
    }

    /// The fixture with R1's justified dot removed — the sheet as it would
    /// look after that dot was lost, so the ADD branch has real work.
    fn fixture_missing_r1s_dot() -> String {
        let src = RECONCILE_SCH;
        let at = src
            .find("(at 120.65 139.7)")
            .expect("fixture carries R1's dot");
        let start = src[..at].rfind("(junction").expect("inside a junction");
        let mut depth = 0usize;
        let mut end = start;
        for (offset, byte) in src[start..].bytes().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = start + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let stripped = format!("{}{}", &src[..start], &src[end..]);
        assert!(!has_dot(&stripped, "120.65", "139.7"), "dot removed");
        stripped
    }

    #[test]
    fn placement_harness_prunes_a_dot_when_its_pin_disappears() {
        let after = fixture_without_symbol(RECONCILE_SCH, "R1");
        let (out, added, pruned) = reconcile_junctions_for_placement(RECONCILE_SCH, after);

        assert_eq!((added, pruned), (0, 1));
        assert!(!has_dot(&out, "120.65", "139.7"));
    }

    #[test]
    fn placement_harness_adds_a_dot_when_its_pin_appears() {
        let before = fixture_without_symbol(RECONCILE_SCH, "R1");
        let (out, added, pruned) =
            reconcile_junctions_for_placement(&before, fixture_missing_r1s_dot());

        assert_eq!((added, pruned), (1, 0));
        assert!(has_dot(&out, "120.65", "139.7"));
    }

    /// The positive half of the reconcile: a pin sitting mid-span on exactly
    /// one wire with no dot gets one, and float noise in the candidate
    /// coordinate never reaches the file.
    #[test]
    fn a_pin_left_mid_wire_gets_its_dot_back() {
        let (out, added, pruned) =
            reconcile_junctions_at(fixture_missing_r1s_dot(), &[(120.65, 139.70000000000002)]);
        assert_eq!((added, pruned), (1, 0), "the missing dot comes back");
        assert!(
            has_dot(&out, "120.65", "139.7"),
            "rounded, not 139.70000000000002"
        );
        assert!(
            !out.contains("139.70000000000002"),
            "no float noise in the file"
        );
    }

    /// Two coincident pin endpoints vacating or landing on one spot hand the
    /// reconciler the same candidate twice. The counts must describe what
    /// happened to the sheet, not how many times we asked — and the sheet
    /// must not gain two identical dots.
    #[test]
    fn duplicate_candidates_produce_one_dot_and_honest_counts() {
        let (out, added, _pruned) = reconcile_junctions_at(
            fixture_missing_r1s_dot(),
            &[(120.65, 139.7), (120.65, 139.7)],
        );
        assert_eq!(added, 1, "one dot added, however many times we were asked");
        let dots_there = dots(&out)
            .iter()
            .filter(|(x, y)| x == "120.65" && y == "139.7")
            .count();
        assert_eq!(dots_there, 1, "exactly one junction block written");
    }

    /// A sheet whose pins cannot be resolved is not a sheet with no pins. R1's
    /// dot on its lone wire stays, though the count cannot see the pin.
    #[test]
    fn reconcile_keeps_a_dot_on_a_wire_when_the_pins_cannot_be_resolved() {
        let unresolved = RECONCILE_SCH.replacen(
            r#"(symbol "Device:R""#,
            r#"(symbol "Device:R_unresolved""#,
            1,
        );
        assert!(
            crate::tools::all_pin_endpoints(&parse_sexp(&unresolved).unwrap()).is_empty(),
            "no pin resolves"
        );
        let (out, added, pruned) = reconcile_junctions_at(unresolved, &[(120.65, 139.7)]);
        assert_eq!((added, pruned), (0, 0), "the pin may still be there");
        assert!(has_dot(&out, "120.65", "139.7"));
    }

    /// A dot on a bus tee is a BUS junction — it joins bus segments, which no
    /// wire count can see. Bus points are outside this pass's jurisdiction.
    #[test]
    fn reconcile_never_touches_a_dot_on_a_bus() {
        let (out, added, pruned) =
            reconcile_junctions_at(RECONCILE_SCH.to_string(), &[(260.35, 140.0)]);
        assert_eq!(
            (added, pruned),
            (0, 0),
            "bus junctions are not ours to judge"
        );
        assert!(has_dot(&out, "260.35", "140"), "the bus tee keeps its dot");
    }

    /// Regression for #234: a malformed element used to default its missing
    /// coordinate to 0 and land a real wire across the sheet, while the
    /// single-wire tool refused the same omission.
    #[tokio::test]
    async fn batch_add_wire_refuses_a_malformed_element_and_writes_nothing() {
        let (_d, path) = bare_schematic();
        let before = std::fs::read_to_string(&path).unwrap();

        let result = handle_batch_add_wire(
            &json!({
                "schematic": path.display().to_string(),
                "wires": [
                    { "x1": 150.0, "y1": 150.0, "x2": 160.0, "y2": 150.0 },
                    { "x1": 170.0, "y1": 170.0, "y2": 170.0 }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(result.is_error, "{:?}", result.content);
        let msg = format!("{:?}", result.content);
        assert!(
            msg.contains("wires[1].x2"),
            "must name the element and field: {msg}"
        );
        // The valid first element must not have been written either — the
        // batch fails atomically.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    // ─── connect_to_net stub orientation ───────────────────────────────────

    async fn connect_to_net(path: &std::path::Path, args: serde_json::Value) -> String {
        let mut full = json!({ "schematic": path.display().to_string() });
        for (k, v) in args.as_object().unwrap() {
            full[k] = v.clone();
        }
        let result = handle_connect_to_net(&full, &test_ctx()).await.unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        std::fs::read_to_string(path).unwrap()
    }

    /// U1's pins 1 and 2 face west, so the stub must leave westward and its
    /// label read right-to-left, clear of the body.
    #[tokio::test]
    async fn auto_routes_the_stub_away_from_the_symbol_body() {
        let (_d, path) = dual_opamp_schematic();
        let after = connect_to_net(
            &path,
            json!({ "reference": "U1", "pin_number": "1", "net": "IN" }),
        )
        .await;
        // Pin 1 tip is (92.38, 77.46); the stub runs 2.54 mm further west.
        assert!(after.contains("(at 89.84 77.46 180)"), "{after}");
        // An east-facing pin on the same part goes the other way.
        let after = connect_to_net(
            &path,
            json!({ "reference": "U1", "pin_number": "3", "net": "OUT" }),
        )
        .await;
        assert!(after.contains("(at 110.16 80 0)"), "{after}");
    }

    /// Labels here used to carry no `(effects)` at all, so KiCad centred the
    /// text on the anchor — the defect #43 fixed for add_schematic_net_label.
    #[tokio::test]
    async fn the_label_carries_a_justify_matching_its_rotation() {
        let (_d, path) = dual_opamp_schematic();
        let after = connect_to_net(
            &path,
            json!({ "reference": "U1", "pin_number": "1", "net": "IN" }),
        )
        .await;
        assert!(
            after.contains("(justify right"),
            "a 180° label must be right-justified: {after}"
        );
    }

    fn written_coordinates_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("written_coordinates_kicad10.kicad_sch");
        std::fs::write(
            &path,
            include_str!("../../tests/fixtures/written_coordinates_kicad10.kicad_sch"),
        )
        .unwrap();
        (dir, path)
    }

    /// stub_length 0 puts the label on the pin and writes no wire (#143).
    /// KiCad nets R1 pin 2 as `/RST` afterwards; see the fixture README.
    #[tokio::test]
    async fn a_zero_length_stub_writes_no_wire() {
        let (_d, path) = written_coordinates_schematic();
        let before = std::fs::read_to_string(&path).unwrap();
        let args = json!({ "schematic": path.display().to_string(), "reference": "R1",
                           "pin_number": "2", "net": "RST", "stub_length": 0 });
        let result = handle_connect_to_net(&args, &test_ctx()).await.unwrap();
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        assert!(!result.is_error, "{text}");
        let response: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(response["wire"], serde_json::Value::Null, "{text}");

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after.matches("(wire").count(),
            before.matches("(wire").count(),
            "{after}"
        );
        assert!(
            after.contains("(label \"RST\"\n\t\t(at 139.7 105.41 0)"),
            "{after}"
        );
    }

    /// A negative length would flip the stub; it is refused before any write.
    #[tokio::test]
    async fn a_negative_stub_length_is_refused() {
        let (_d, path) = written_coordinates_schematic();
        let before = std::fs::read(&path).unwrap();
        let args = json!({ "schematic": path.display().to_string(), "reference": "R1",
                           "pin_number": "2", "net": "RST", "stub_length": -2.54 });
        let result = handle_connect_to_net(&args, &test_ctx()).await.unwrap();
        assert!(result.is_error, "{:?}", result.content);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        assert!(text.contains("\"kind\":\"invalid_argument\""), "{text}");
        assert!(text.contains("\"field\":\"stub_length\""), "{text}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn schema_refuses_a_negative_stub() {
        let def = tools()
            .into_iter()
            .find(|t| t.name == "connect_to_net")
            .unwrap();
        let args = |stub: f64| {
            json!({ "schematic": "s.kicad_sch", "net": "N", "pin_x": 0.0, "pin_y": 0.0,
                    "stub_length": stub })
        };
        assert!(def.input_validator.is_valid(&args(0.0)));
        assert!(def.input_validator.is_valid(&args(2.54)));
        assert!(!def.input_validator.is_valid(&args(-1.0)));
    }

    /// An explicit direction still wins over the derived one.
    #[tokio::test]
    async fn an_explicit_direction_overrides_the_derived_one() {
        let (_d, path) = dual_opamp_schematic();
        let after = connect_to_net(
            &path,
            json!({ "reference": "U1", "pin_number": "1", "net": "IN",
                    "direction": "right" }),
        )
        .await;
        assert!(after.contains("(at 94.92 77.46 0)"), "{after}");
    }

    /// A vertical stub keeps its text horizontal: of 2562 wire-anchored labels
    /// in the KiCad demos, only ~1% are rotated 90 or 270.
    #[tokio::test]
    async fn a_vertical_stub_keeps_its_label_horizontal() {
        let (_d, path) = dual_opamp_schematic();
        let after = connect_to_net(
            &path,
            json!({ "reference": "U1", "pin_number": "1", "net": "IN",
                    "direction": "down" }),
        )
        .await;
        assert!(after.contains("(at 92.38 80 0)"), "{after}");
    }

    /// Coordinates still work, and a bare point falls back to the old default.
    #[tokio::test]
    async fn coordinates_still_work_and_a_bare_point_goes_right() {
        let (_d, path) = dual_opamp_schematic();
        let after = connect_to_net(
            &path,
            json!({ "pin_x": 50.0, "pin_y": 50.0, "net": "FREE" }),
        )
        .await;
        assert!(after.contains("(at 52.54 50 0)"), "{after}");
    }

    /// [`single_pin_schematic`] with a second part butted onto U1's pin: both
    /// tips sit at (101.6, 76.2) and face opposite ways.
    fn butted_pins_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, path) = single_pin_schematic();
        let content = std::fs::read_to_string(&path).unwrap();
        let u2 = "\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 101.6 76.2 180)\n\t\t(unit 1)\n\t\t(uuid \"u2\")\n\t\t(property \"Reference\" \"U2\"\n\t\t\t(at 101.6 71.12 0)\n\t\t)\n\t)\n";
        let at = content.find("\t(sheet_instances").unwrap();
        std::fs::write(&path, format!("{}{u2}{}", &content[..at], &content[at..])).unwrap();
        (dir, path)
    }

    /// Naming a pin carries its own direction. Deriving one from a coordinate
    /// cannot: two pins share this point and disagree about which way is out,
    /// so that path has to fall back to "right".
    #[tokio::test]
    async fn a_named_pin_outranks_the_coordinate_lookup_where_pins_stack() {
        let (_d, path) = butted_pins_schematic();
        let after = connect_to_net(
            &path,
            json!({ "reference": "U1", "pin_number": "1", "net": "SHARED" }),
        )
        .await;
        assert!(after.contains("(at 99.06 76.2 180)"), "{after}");

        let (_d, path) = butted_pins_schematic();
        let after = connect_to_net(
            &path,
            json!({ "pin_x": 101.6, "pin_y": 76.2, "net": "SHARED" }),
        )
        .await;
        assert!(after.contains("(at 104.14 76.2 0)"), "{after}");
    }

    /// [`dual_opamp_schematic`] with both units placed under one reference.
    /// KiCad gives every unit its own `(symbol …)` node sharing the Reference
    /// property — 26 of the KiCad 10 demo schematics do this.
    fn multi_unit_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, path) = dual_opamp_schematic();
        let content = std::fs::read_to_string(&path)
            .unwrap()
            .replace("\"U2\"", "\"U1\"");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    /// Pin 5 belongs to unit 2, so resolving it means searching every unit
    /// placed under the reference. Stopping at the first would make an
    /// op-amp's power pins unreachable by name.
    #[tokio::test]
    async fn a_pin_on_another_unit_of_the_same_reference_resolves() {
        let (_d, path) = multi_unit_schematic();
        let after = connect_to_net(
            &path,
            json!({ "reference": "U1", "pin_number": "5", "net": "PWR" }),
        )
        .await;
        // Unit 2 sits at x=150, putting pin 5's tip at (142.38, 77.46).
        assert!(after.contains("(at 139.84 77.46 180)"), "{after}");
    }

    /// A pin on no placed unit still fails, and the error names every unit
    /// that was searched rather than only the first.
    #[tokio::test]
    async fn a_pin_on_no_placed_unit_names_the_units_searched() {
        let (_d, path) = multi_unit_schematic();
        let result = handle_connect_to_net(
            &json!({ "schematic": path.display().to_string(),
                     "reference": "U1", "pin_number": "99", "net": "NOPE" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{:?}", result.content);
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            other => panic!("expected text content, got {other:?}"),
        };
        assert!(text.contains("units 1, 2"), "{text}");
    }

    #[tokio::test]
    async fn naming_only_half_a_pin_is_an_error() {
        let (_d, path) = dual_opamp_schematic();
        let result = handle_connect_to_net(
            &json!({ "schematic": path.display().to_string(),
                     "reference": "U1", "net": "IN" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{:?}", result.content);
    }
}

#[cfg(test)]
mod label_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::project_file_writer_tests::{served_call, text_of};
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    fn sch_with(labels: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("labels.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"3af69a4c-1faa-40bd-91dc-c4fc245c4cbd\")\n  (paper \"A4\")\n  (lib_symbols\n  )\n{labels}\n)\n"
            ),
        )
        .unwrap();
        (dir, path)
    }

    async fn delete(path: &std::path::Path, net: &str, x: f64, y: f64) -> CallToolResult {
        handle_delete_net_label(
            &json!({ "schematic": path.display().to_string(), "net": net, "x": x, "y": y }),
            &test_ctx(),
        )
        .await
        .unwrap()
    }

    const TWO_PLAIN: &str = "  (label \"VCC\"\n    (at 100 100 0)\n    (uuid \"11111111-1111-1111-1111-111111111111\")\n  )\n  (label \"VCC\"\n    (at 200 100 0)\n    (uuid \"22222222-2222-2222-2222-222222222222\")\n  )";

    #[tokio::test]
    async fn deletes_the_plain_label_the_add_tool_writes() {
        let (_d, path) = sch_with(TWO_PLAIN);
        let result = delete(&path, "VCC", 200.0, 100.0).await;
        assert!(!result.is_error, "plain (label) blocks must be deletable");

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("(at 100 100 0)"),
            "the label at (100,100) must survive"
        );
        assert!(
            !after.contains("(at 200 100 0)"),
            "the targeted label at (200,100) must be gone"
        );
    }

    #[tokio::test]
    async fn wrong_coordinates_delete_nothing_and_report_the_real_positions() {
        let (_d, path) = sch_with(TWO_PLAIN);
        let before = std::fs::read_to_string(&path).unwrap();

        let result = delete(&path, "VCC", 300.0, 300.0).await;
        assert!(result.is_error, "a miss must not fall back to nearest-wins");

        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected a text result");
        };
        assert!(
            text.contains("100") && text.contains("200"),
            "error should list the actual label positions: {text}"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "file must be untouched when nothing matched"
        );
    }

    #[tokio::test]
    async fn same_name_label_of_another_kind_elsewhere_is_not_collateral() {
        // The old backwards-scan could walk from any occurrence of the quoted
        // name to an unrelated block and delete that instead.
        let (_d, path) = sch_with(
            "  (global_label \"VBUS\"\n    (shape input)\n    (at 50 50 0)\n    (uuid \"33333333-3333-3333-3333-333333333333\")\n  )\n  (label \"VBUS\"\n    (at 150 150 0)\n    (uuid \"44444444-4444-4444-4444-444444444444\")\n  )",
        );

        let result = delete(&path, "VBUS", 150.0, 150.0).await;
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("(global_label \"VBUS\""),
            "the global label at a different position must survive"
        );
        assert!(!after.contains("(at 150 150 0)"));
    }

    #[tokio::test]
    async fn global_and_hierarchical_labels_are_deletable_by_exact_position() {
        for (kind, block) in [
            (
                "global_label",
                "  (global_label \"NET\"\n    (shape input)\n    (at 10 20 0)\n    (uuid \"55555555-5555-5555-5555-555555555555\")\n  )",
            ),
            (
                "hierarchical_label",
                "  (hierarchical_label \"NET\"\n    (shape input)\n    (at 10 20 0)\n    (uuid \"66666666-6666-6666-6666-666666666666\")\n  )",
            ),
        ] {
            let (_d, path) = sch_with(block);
            let result = delete(&path, "NET", 10.0, 20.0).await;
            assert!(!result.is_error, "{kind} should be deletable");
            assert!(!std::fs::read_to_string(&path).unwrap().contains(kind));
        }
    }

    #[tokio::test]
    async fn a_net_name_appearing_in_a_property_does_not_confuse_the_match() {
        // "VCC" also occurs as a symbol property value; only the real label
        // block at the requested position may be deleted.
        let (_d, path) = sch_with(
            "  (symbol\n    (lib_id \"Device:R\")\n    (at 60 60 0)\n    (property \"Value\" \"VCC\"\n      (at 60 62 0)\n    )\n  )\n  (label \"VCC\"\n    (at 100 100 0)\n    (uuid \"77777777-7777-7777-7777-777777777777\")\n  )",
        );

        let result = delete(&path, "VCC", 100.0, 100.0).await;
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("(property \"Value\" \"VCC\""),
            "the symbol property must be untouched"
        );
        assert!(!after.contains("(label \"VCC\""));
    }

    #[tokio::test]
    async fn unknown_net_name_is_an_error() {
        let (_d, path) = sch_with(TWO_PLAIN);
        let result = delete(&path, "NOPE", 100.0, 100.0).await;
        assert!(result.is_error);
    }

    // ─── shape ─────────────────────────────────────────────────────────────

    fn shaped_label(
        path: &std::path::Path,
        label_type: &str,
        shape: serde_json::Value,
    ) -> serde_json::Value {
        json!({ "schematic": path.display().to_string(), "net": "IFACE", "x": 127.0,
                "y": 97.79, "label_type": label_type, "shape": shape })
    }

    /// Each of the five shapes is written as given.
    #[tokio::test]
    async fn add_net_label_writes_each_label_shape() {
        for shape in crate::tools::sch_hierarchy::ALLOWED_PIN_TYPES {
            for label_type in ["hierarchical_label", "global_label"] {
                let (_d, path) = label_move_sheet();
                let args = shaped_label(&path, label_type, json!(shape));
                let result = handle_add_net_label(&args, &test_ctx()).await.unwrap();
                assert!(!result.is_error, "{shape}: {:?}", result.content);
                let tree = parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
                let written: Vec<_> = tree
                    .find_all(label_type)
                    .into_iter()
                    .filter(|l| l.get(1).and_then(|n| n.as_str()) == Some("IFACE"))
                    .map(|l| l.find_str("shape"))
                    .collect();
                assert_eq!(written, [Some(*shape)], "{label_type}");
            }
        }
    }

    /// Any other shape is refused by name on every label type, served and
    /// called directly, and nothing is written: KiCad 10.0.6 cannot load a
    /// sheet whose label has `bidir`, and kicad-cli crashes plotting a
    /// hierarchical label with `dot`.
    #[tokio::test]
    async fn add_net_label_refuses_another_shape() {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        for (label_type, shape) in [
            ("hierarchical_label", json!("bidir")),
            ("hierarchical_label", json!("dot")),
            ("hierarchical_label", json!(5)),
            ("global_label", json!("dot")),
            ("net_label", json!("bidir")),
        ] {
            let (_d, path) = label_move_sheet();
            let args = shaped_label(&path, label_type, shape.clone());
            let served = crate::tools::project_file_writer_tests::served_call(
                &handler,
                "add_schematic_net_label",
                args.clone(),
            )
            .await;
            let direct = handle_add_net_label(&args, &test_ctx()).await.unwrap();
            for result in [served, direct] {
                assert!(result.is_error, "{label_type} {shape}");
                let text = crate::tools::project_file_writer_tests::text_of(&result);
                let body: serde_json::Value = serde_json::from_str(text).unwrap();
                assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
                assert_eq!(body["error"]["field"], json!("shape"), "{body}");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
            }
        }
    }

    /// The schema advertises the shapes the handler takes, so dispatch
    /// refuses the others before the handler runs.
    #[test]
    fn add_net_label_advertises_its_shapes() {
        let tool = tools()
            .into_iter()
            .find(|t| t.name == "add_schematic_net_label")
            .unwrap();
        assert_eq!(
            tool.input_schema["properties"]["shape"]["enum"],
            json!(["input", "output", "bidirectional", "tri_state", "passive"])
        );
    }

    /// A plain label still takes the schema's default shape, and writes none.
    #[tokio::test]
    async fn add_net_label_still_takes_a_shape_on_a_plain_label() {
        let (_d, path) = label_move_sheet();
        let args = shaped_label(&path, "net_label", json!("input"));
        let result = handle_add_net_label(&args, &test_ctx()).await.unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        let tree = parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let label = tree
            .find_all("label")
            .into_iter()
            .find(|l| l.get(1).and_then(|n| n.as_str()) == Some("IFACE"))
            .expect("the plain label");
        assert_eq!(label.find_str("shape"), None);
    }

    // ─── justify / rotation ────────────────────────────────────────────────

    async fn rotate(path: &std::path::Path, net: &str, x: f64, y: f64, rot: f64) -> CallToolResult {
        handle_rotate_label(
            &json!({ "schematic": path.display().to_string(), "net": net,
                     "x": x, "y": y, "rotation": rot }),
            &test_ctx(),
        )
        .await
        .unwrap()
    }

    fn justify_of(body: &str, net: &str) -> String {
        let start = body.find(&format!("\"{net}\"")).expect("label present");
        let block = &body[start..];
        let end = block.find("(uuid").unwrap_or(block.len());
        match block[..end].find("(justify ") {
            Some(j) => {
                let rest = &block[..end][j + "(justify ".len()..];
                rest[..rest.find(')').unwrap()].trim().to_string()
            }
            None => "<none>".to_string(),
        }
    }

    #[tokio::test]
    async fn rotate_creates_the_effects_block_when_absent() {
        // The shape add_schematic_net_label used to write: no (effects) at all.
        let (_d, path) = sch_with(
            "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 0)\n    (uuid \"88888888-8888-8888-8888-888888888888\")\n  )",
        );
        let result = rotate(&path, "EN", 10.0, 20.0, 180.0).await;
        assert!(!result.is_error);
        let reply: serde_json::Value =
            serde_json::from_str(crate::tools::project_file_writer_tests::text_of(&result))
                .unwrap();
        assert_eq!(reply["justify"], json!("right"), "{reply}");

        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("(at 10 20 180)"), "anchor must rotate");
        assert_eq!(
            justify_of(&body, "EN"),
            "right",
            "a 180° label must be right-justified or its text renders backwards"
        );
    }

    #[tokio::test]
    async fn rotate_replaces_an_existing_justify_and_keeps_the_font() {
        let (_d, path) = sch_with(
            "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 0)\n    (effects (font (size 2.54 2.54)) (justify left))\n    (uuid \"99999999-9999-9999-9999-999999999999\")\n  )",
        );
        assert!(!rotate(&path, "EN", 10.0, 20.0, 180.0).await.is_error);

        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(justify_of(&body, "EN"), "right");
        assert!(
            body.contains("(size 2.54 2.54)"),
            "the file's own font must be preserved"
        );
        assert_eq!(body.matches("(justify").count(), 1, "no duplicate justify");
    }

    /// The reply's `justify` is the direction written, not where the label's
    /// old justify sat in the file. Both labels of the KiCad-saved sheet
    /// carry a justify for the edit to replace.
    #[tokio::test]
    async fn rotate_reports_the_justify_it_writes() {
        for (net, kind, y, rotation, justify, written) in [
            ("(at 1 2)", "label", 97.79, 180.0, "right", "right bottom"),
            ("PWR", "global_label", 105.41, 90.0, "left", "left"),
        ] {
            let (_d, path) = label_move_sheet();
            let result = rotate(&path, net, 114.3, y, rotation).await;
            let text = crate::tools::project_file_writer_tests::text_of(&result);
            assert!(!result.is_error, "{text}");
            let sheet = std::fs::read_to_string(&path).unwrap();
            assert_eq!(justify_of(&sheet, net), written);
            let body: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(
                body,
                json!({
                    "rotated_label": net,
                    "type": kind,
                    "rotation": rotation,
                    "justify": justify
                })
            );
        }
    }

    #[tokio::test]
    async fn rotate_adds_justify_to_an_effects_block_that_lacks_one() {
        let (_d, path) = sch_with(
            "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 0)\n    (effects (font (size 1.27 1.27)))\n    (uuid \"aaaaaaaa-9999-9999-9999-999999999999\")\n  )",
        );
        assert!(!rotate(&path, "EN", 10.0, 20.0, 270.0).await.is_error);
        let body = std::fs::read_to_string(&path).unwrap();
        assert_eq!(justify_of(&body, "EN"), "right", "270° is right-justified");
        assert_eq!(body.matches("(effects").count(), 1);
    }

    #[tokio::test]
    async fn rotating_back_to_zero_restores_left() {
        let (_d, path) = sch_with(
            "  (global_label \"EN\"\n    (shape input)\n    (at 10 20 180)\n    (effects (font (size 1.27 1.27)) (justify right))\n    (uuid \"bbbbbbbb-9999-9999-9999-999999999999\")\n  )",
        );
        assert!(!rotate(&path, "EN", 10.0, 20.0, 0.0).await.is_error);
        assert_eq!(
            justify_of(&std::fs::read_to_string(&path).unwrap(), "EN"),
            "left"
        );
    }

    #[tokio::test]
    async fn plain_labels_keep_the_bottom_alignment_eeschema_writes() {
        let (_d, path) = sch_with(
            "  (label \"MID\"\n    (at 10 20 0)\n    (uuid \"cccccccc-9999-9999-9999-999999999999\")\n  )",
        );
        assert!(!rotate(&path, "MID", 10.0, 20.0, 180.0).await.is_error);
        assert_eq!(
            justify_of(&std::fs::read_to_string(&path).unwrap(), "MID"),
            "right bottom"
        );
    }

    #[tokio::test]
    async fn rotate_reports_real_positions_when_coordinates_miss() {
        let (_d, path) = sch_with(TWO_PLAIN);
        let result = rotate(&path, "VCC", 555.0, 555.0, 180.0).await;
        assert!(result.is_error, "must not rotate the nearest label instead");
    }

    // ─── batch rotation ────────────────────────────────────────────────────

    /// Both labels of the KiCad-saved sheet, each turned to 180.
    fn both_labels_turned() -> serde_json::Value {
        json!([
            { "net": "(at 1 2)", "x": 114.3, "y": 97.79, "rotation": 180 },
            { "net": "PWR", "x": 114.3, "y": 105.41, "rotation": 180 }
        ])
    }

    async fn handler() -> crate::mcp::handler::McpHandler {
        crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    async fn batch_rotate(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        labels: serde_json::Value,
    ) -> CallToolResult {
        served_call(
            handler,
            "batch_rotate_labels",
            json!({ "schematic": path.display().to_string(), "labels": labels }),
        )
        .await
    }

    /// The rotation in the `(at …)` of the `kind` label named `net`.
    fn rotation_of(path: &std::path::Path, kind: &str, net: &str) -> f64 {
        let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        let label = tree
            .find_all(kind)
            .into_iter()
            .find(|l| l.get(1).and_then(|n| n.as_str()) == Some(net))
            .expect("the label");
        label.find("at").and_then(|at| at.get_f64(3)).unwrap()
    }

    /// Both labels turned in one write: the sheet is what two
    /// `rotate_schematic_label` calls make of it, byte for byte.
    #[tokio::test]
    async fn batch_rotate_labels_turns_every_label() {
        let handler = handler().await;
        let (_d, path) = label_move_sheet();
        let result = batch_rotate(&handler, &path, both_labels_turned()).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body, json!({ "rotated": 2 }));
        assert_eq!(rotation_of(&path, "label", "(at 1 2)"), 180.0);
        assert_eq!(rotation_of(&path, "global_label", "PWR"), 180.0);

        let (_one, single) = label_move_sheet();
        for mut label in both_labels_turned().as_array().unwrap().clone() {
            label["schematic"] = json!(single.display().to_string());
            let result = served_call(&handler, "rotate_schematic_label", label).await;
            assert!(!result.is_error, "{}", text_of(&result));
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::fs::read_to_string(&single).unwrap()
        );
    }

    /// The message of a `stale_target` refusal.
    fn stale_message(result: &CallToolResult) -> String {
        let body = crate::tools::project_file_writer_tests::body_of(result);
        assert_eq!(body["error"]["kind"], "stale_target", "{body}");
        body["message"].as_str().unwrap().to_string()
    }

    /// A label not found at its position used to be counted and left as it
    /// was. It refuses the whole batch by name, first or last, and nothing is
    /// written.
    #[tokio::test]
    async fn batch_rotate_labels_refuses_a_label_it_cannot_find() {
        let handler = handler().await;
        for (missing, refusal) in [
            (1, "labels[1]: No label 'PWR' at (114.3, 0)"),
            (0, "labels[0]: No label '(at 1 2)' at (114.3, 0)"),
        ] {
            let (_d, path) = label_move_sheet();
            let mut labels = both_labels_turned();
            labels[missing]["y"] = json!(0.0);
            let result = batch_rotate(&handler, &path, labels).await;
            assert!(result.is_error, "{}", text_of(&result));
            let text = stale_message(&result);
            assert!(text.starts_with(refusal), "{text}");
            assert!(text.ends_with("No label was rotated."), "{text}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        }
    }

    /// Two items naming one label would write over each other; the second is
    /// refused by name, and nothing is written. Its `y` is the first one's, or
    /// within `same_point`'s tolerance of it.
    #[tokio::test]
    async fn batch_rotate_labels_refuses_a_label_named_twice() {
        let handler = handler().await;
        for y in [97.79, 97.79 + 5e-7] {
            let (_d, path) = label_move_sheet();
            let mut labels = both_labels_turned();
            labels[1] = json!({ "net": "(at 1 2)", "x": 114.3, "y": y, "rotation": 90 });
            let result = batch_rotate(&handler, &path, labels).await;
            assert!(result.is_error, "{}", text_of(&result));
            let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!("labels[1]"), "{body}");
            assert_eq!(
                body["error"]["reason"],
                json!("names the same label as labels[0]"),
                "{body}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        }
    }

    /// A label missing `rotation` used to be counted and left as it was. It
    /// is refused by name at the schema gate before anything is written.
    #[tokio::test]
    async fn batch_rotate_labels_refuses_a_label_missing_a_field() {
        let handler = handler().await;
        let (_d, path) = label_move_sheet();
        let mut labels = both_labels_turned();
        labels[1].as_object_mut().unwrap().remove("rotation");
        let result = batch_rotate(&handler, &path, labels).await;
        assert!(result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(
            body["error"]["field"],
            json!("labels[1].rotation"),
            "{body}"
        );
        assert_eq!(
            body["error"]["reason"],
            json!("\"rotation\" is a required property"),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
    }

    /// The handler refuses the same labels when the schema gate is not in
    /// front of it, and a field of the wrong type as well, before the first
    /// label is written.
    #[tokio::test]
    async fn batch_rotate_labels_handler_checks_every_label_first() {
        for (key, value, field) in [
            ("rotation", None, "labels[1].rotation"),
            ("net", None, "labels[1].net"),
            ("rotation", Some(json!("180")), "labels[1].rotation"),
            ("x", Some(json!("114.3")), "labels[1].x"),
        ] {
            let (_d, path) = label_move_sheet();
            let mut labels = both_labels_turned();
            let label = labels[1].as_object_mut().unwrap();
            match value {
                Some(value) => label.insert(key.to_string(), value),
                None => label.remove(key),
            };
            let result = handle_batch_rotate_labels(
                &json!({ "schematic": path.display().to_string(), "labels": labels }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(result.is_error, "{}", text_of(&result));
            let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        }
    }

    // ─── rotation by uuid ──────────────────────────────────────────────────

    /// The uuids of the KiCad-saved sheet's two labels, and of the wire the
    /// first sits on.
    const AT_LABEL: &str = "3031ddf4-4f23-44fc-bceb-58bba2ec8575";
    const PWR_LABEL: &str = "c6653f40-dca2-48f0-85fa-e9e371c6a1b0";
    const AT_WIRE: &str = "1f044f87-1a20-43d1-a365-bf361a33fb02";

    const MOVE_UUID_SHEET: &str =
        include_str!("../../tests/fixtures/move_label_by_uuid_kicad10.kicad_sch");
    const MOVE_INPUT: &str = "b731831b-6493-4eb9-8e60-2f1b77956bad";
    const MOVE_OUTPUT: &str = "14c0db89-d736-4b8a-a4d8-814f740c0e39";
    const MOVE_WIRE: &str = "41fce114-f799-42d8-9776-598e6fdd61dd";
    const MOVE_SYMBOL: &str = "609ed07f-803c-4c15-a3d6-db85e832a334";
    const MOVE_PIN: &str = "5191f314-c251-428c-bb18-c4bc355b3bec";
    const MOVE_HIER: &str = "98961eb2-0a93-4e64-806c-d44fca7754f5";
    const MOVE_LOCAL: &str = "298e36da-38fa-46b8-9de3-68d3353e0e42";

    fn move_uuid_sheet(source: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("move-label-by-uuid.kicad_sch");
        std::fs::write(&path, source).unwrap();
        (directory, path)
    }

    async fn move_label_by_uuid(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        uuid: &str,
        x: f64,
        y: f64,
    ) -> CallToolResult {
        served_call(
            handler,
            "move_schematic_label",
            json!({ "schematic": path, "uuid": uuid, "x": x, "y": y }),
        )
        .await
    }

    fn move_reply(result: CallToolResult, is_error: bool) -> serde_json::Value {
        assert_eq!(result.is_error, is_error, "{}", text_of(&result));
        serde_json::from_str(text_of(&result)).unwrap()
    }

    #[tokio::test]
    async fn list_schematic_labels_reports_each_saved_shape() {
        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        let list = move_reply(
            served_call(
                &handler,
                "list_schematic_labels",
                json!({ "schematic": path }),
            )
            .await,
            false,
        );
        assert_eq!(list["count"], 4);
        let shapes: Vec<_> = list["labels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["uuid"].as_str().unwrap(),
                    row["type"].as_str().unwrap(),
                    row.get("shape").map(|s| s.as_str().unwrap()),
                )
            })
            .collect();
        assert_eq!(
            shapes,
            [
                (MOVE_LOCAL, "NetLabel", None),
                (MOVE_OUTPUT, "GlobalLabel", Some("output")),
                (MOVE_INPUT, "GlobalLabel", Some("input")),
                (MOVE_HIER, "HierarchicalLabel", Some("bidirectional")),
            ]
        );
    }

    #[tokio::test]
    async fn move_schematic_label_keeps_the_peer_and_carries_fields() {
        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
        assert_eq!(
            move_reply(result, false),
            json!({
                "uuid": MOVE_INPUT, "moved": true, "x": 63.5, "y": 50.8
            })
        );
        let expected = MOVE_UUID_SHEET
            .replace("(at 50.8 50.8 180)", "(at 63.5 50.8 180)")
            .replace("(at 50.8 50.8 0)", "(at 63.5 50.8 0)");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    #[tokio::test]
    async fn move_schematic_label_does_not_write_at_the_same_position() {
        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
        assert_eq!(move_reply(result, false)["moved"], true);
        let before = std::fs::read_to_string(&path).unwrap();
        // A byte comparison alone would miss publishing identical bytes.
        copperpour_sexp::writer::test_hooks::save_before_compare(&path, MOVE_UUID_SHEET);
        assert_eq!(
            move_reply(
                move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.50001, 50.8).await,
                false
            ),
            json!({ "uuid": MOVE_INPUT, "moved": false, "x": 63.5, "y": 50.8 })
        );
        assert!(copperpour_sexp::writer::test_hooks::armed(&path));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[tokio::test]
    async fn move_schematic_label_keeps_a_fields_offset_from_the_anchor() {
        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(LABEL_MOVE);
        let result = move_label_by_uuid(&handler, &path, PWR_LABEL, 116.84, 106.68).await;
        assert_eq!(move_reply(result, false)["moved"], true);
        let expected = LABEL_MOVE
            .replace("(at 114.3 105.41 0)", "(at 116.84 106.68 0)")
            .replace("(at 124.46 101.6 0)", "(at 127 102.87 0)");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    #[tokio::test]
    async fn move_schematic_label_handles_local_and_hierarchical_labels() {
        let handler = handler().await;
        for (uuid, x) in [(MOVE_LOCAL, 76.2), (MOVE_HIER, 50.8)] {
            let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
            let result = move_label_by_uuid(&handler, &path, uuid, x, 66.04).await;
            assert_eq!(
                move_reply(result, false),
                json!({
                    "uuid": uuid, "moved": true, "x": x, "y": 66.04
                })
            );
            let expected =
                MOVE_UUID_SHEET.replace(&format!("(at {x} 63.5 0)"), &format!("(at {x} 66.04 0)"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn move_schematic_label_refuses_unknown_and_wrong_kind_uuids() {
        let handler = handler().await;
        for uuid in ["deadbeef-0000-0000-0000-000000000000", MOVE_SYMBOL] {
            let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
            let result = move_label_by_uuid(&handler, &path, uuid, 63.5, 50.8).await;
            let error = move_reply(result, true);
            assert_eq!(error["error"]["kind"], "stale_target", "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), MOVE_UUID_SHEET);
        }
    }

    #[tokio::test]
    async fn move_schematic_label_refuses_duplicate_uuids() {
        let handler = handler().await;
        for (peer, replacement) in [
            (MOVE_OUTPUT, MOVE_INPUT.to_owned()),
            (MOVE_OUTPUT, format!("{{{MOVE_INPUT}}}")),
            (MOVE_OUTPUT, format!("{{{}}}", MOVE_INPUT.replace('-', ""))),
            (MOVE_WIRE, MOVE_INPUT.to_owned()),
            (MOVE_PIN, MOVE_INPUT.to_ascii_uppercase()),
        ] {
            let source = MOVE_UUID_SHEET.replace(peer, &replacement);
            let (_d, path) = move_uuid_sheet(&source);
            let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
            let error = move_reply(result, true);
            assert_eq!(error["error"]["kind"], "ambiguous_target", "{error}");
            assert_eq!(error["error"]["candidates"].as_array().unwrap().len(), 2);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        }
        let canonical = "00000000-0000-0000-0000-000000000abc";
        let source = MOVE_UUID_SHEET
            .replace(MOVE_INPUT, canonical)
            .replace(MOVE_OUTPUT, "aBc");
        let (_d, path) = move_uuid_sheet(&source);
        let result = move_label_by_uuid(&handler, &path, canonical, 63.5, 50.8).await;
        let error = move_reply(result, true);
        assert_eq!(error["error"]["kind"], "ambiguous_target", "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }

    #[tokio::test]
    async fn move_schematic_label_accepts_kicads_braced_simple_uuid() {
        let handler = handler().await;
        let braced = format!("{{{}}}", MOVE_INPUT.replace('-', ""));
        let source = MOVE_UUID_SHEET.replace(MOVE_INPUT, &braced);
        let (_d, path) = move_uuid_sheet(&source);
        let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
        assert_eq!(
            move_reply(result, false),
            json!({ "uuid": braced, "moved": true, "x": 63.5, "y": 50.8 })
        );
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        let result = move_label_by_uuid(&handler, &path, &braced, 63.5, 50.8).await;
        assert_eq!(
            move_reply(result, false),
            json!({ "uuid": MOVE_INPUT, "moved": true, "x": 63.5, "y": 50.8 })
        );
    }

    #[tokio::test]
    async fn move_schematic_label_refuses_repeated_identity_or_anchor_records() {
        let handler = handler().await;
        let uuid = format!(r#"(uuid "{MOVE_INPUT}")"#);
        for (before, after) in [
            (
                "(at 50.8 50.8 180)",
                "(at 50.8 50.8 180) (at 52.07 50.8 0)".to_owned(),
            ),
            ("(at 50.8 50.8 180)", "(at 50.8)".to_owned()),
            (
                uuid.as_str(),
                format!("{uuid} (uuid \"deadbeef-0000-0000-0000-000000000000\")"),
            ),
        ] {
            let source = MOVE_UUID_SHEET.replace(before, &after);
            let (_d, path) = move_uuid_sheet(&source);
            for x in [63.5, 50.8] {
                let error = move_reply(
                    move_label_by_uuid(&handler, &path, MOVE_INPUT, x, 50.8).await,
                    true,
                );
                assert_eq!(error["error"]["kind"], "stale_target", "{error}");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
            }
        }
    }

    #[tokio::test]
    async fn move_schematic_label_refuses_a_non_schematic_document() {
        let source = format!("(other {MOVE_UUID_SHEET})");
        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(&source);
        let error = move_reply(
            move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await,
            true,
        );
        assert_eq!(error["error"]["kind"], "stale_target", "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }

    #[tokio::test]
    async fn move_schematic_label_refuses_a_destination_or_field_out_of_range() {
        let handler = handler().await;
        for (source, uuid, x, y, axis) in [
            (MOVE_UUID_SHEET, MOVE_LOCAL, 200000.0, 63.5, "x"),
            (MOVE_UUID_SHEET, MOVE_LOCAL, 76.2, 200000.0, "y"),
            // In this KiCad-saved sheet the field is 10.16 mm right of the
            // anchor and 3.81 mm above it. Only the field goes out of range.
            (LABEL_MOVE, PWR_LABEL, 151848.0, 105.41, "x"),
            (LABEL_MOVE, PWR_LABEL, 114.3, -151848.0, "y"),
        ] {
            let (_d, path) = move_uuid_sheet(source);
            let error = move_reply(move_label_by_uuid(&handler, &path, uuid, x, y).await, true);
            assert_eq!(error["error"]["kind"], "invalid_argument", "{error}");
            assert_eq!(error["error"]["field"], axis, "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        }
    }

    #[tokio::test]
    async fn move_schematic_label_refuses_when_an_anchor_or_field_cannot_be_edited() {
        let handler = handler().await;
        for (source, reason) in [
            (
                MOVE_UUID_SHEET
                    .replace("(global_label \"SIG_TEST\"", "( global_label \"SIG_TEST\""),
                "Cannot place the saved label at the requested position",
            ),
            (
                MOVE_UUID_SHEET.replace(
                    "(property \"Intersheetrefs\"",
                    "( property \"Intersheetrefs\"",
                ),
                "Cannot carry all saved label field positions",
            ),
        ] {
            let (_d, path) = move_uuid_sheet(&source);
            let error = move_reply(
                move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await,
                true,
            );
            assert_eq!(error["error"]["kind"], "stale_target", "{error}");
            assert_eq!(error["error"]["reason"], reason);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        }
    }

    #[tokio::test]
    async fn move_schematic_label_carries_a_legacy_intersheet_reference() {
        // Switch only the field's encoding in the saved label. KiCad still
        // reads this form, though current KiCad writes the property form.
        let (before, field) = LABEL_MOVE
            .split_once("\t\t(property \"Intersheetrefs\"")
            .unwrap();
        let (_, after) = field.split_once("\n\t\t)\n").unwrap();
        let source = format!("{before}\t\t(iref 124.46 101.6)\n{after}");
        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(&source);
        let result = move_label_by_uuid(&handler, &path, PWR_LABEL, 116.84, 106.68).await;
        assert_eq!(move_reply(result, false)["moved"], true);
        let expected = source
            .replace("(at 114.3 105.41 0)", "(at 116.84 106.68 0)")
            .replace("(iref 124.46 101.6)", "(iref 127 102.87)");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    #[tokio::test]
    async fn move_schematic_label_reports_an_unverified_write_as_uncertain() {
        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        copperpour_sexp::writer::test_hooks::save_after_replace(&path, MOVE_UUID_SHEET);
        let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
        let error = move_reply(result, true);
        assert_eq!(
            error["error"]["kind"], "mutation_outcome_uncertain",
            "{error}"
        );
        assert_eq!(
            error["error"]["operation"], "move_schematic_label",
            "{error}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), MOVE_UUID_SHEET);
    }

    #[tokio::test]
    #[ignore = "requires KiCad CLI; run with TEST_KICAD_CLI if not on PATH"]
    async fn move_schematic_label_keeps_kicad_netlist() {
        use std::{path::Path, process::Command};

        let netlist = |path: &Path| {
            let cli =
                crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into());
            let output = path.with_extension("net");
            let run = Command::new(cli)
                .args(["sch", "export", "netlist", "-o"])
                .arg(&output)
                .arg(path)
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
            let tree = parse_sexp(&std::fs::read_to_string(output).unwrap()).unwrap();
            let nets = tree.find("nets").unwrap();
            let net = nets.find("net").unwrap();
            assert_eq!(net.find_str("name"), Some("SIG_TEST"));
            let pin = net.find("node").unwrap();
            assert_eq!(
                (pin.find_str("ref"), pin.find_str("pin")),
                (Some("J1"), Some("1"))
            );
            (tree.find("components").unwrap().clone(), nets.clone())
        };

        let handler = handler().await;
        let (_d, path) = move_uuid_sheet(MOVE_UUID_SHEET);
        let before = netlist(&path);
        let result = move_label_by_uuid(&handler, &path, MOVE_INPUT, 63.5, 50.8).await;
        assert_eq!(move_reply(result, false)["moved"], true);
        assert_eq!(netlist(&path), before);
    }

    async fn rotate_label(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        mut args: serde_json::Value,
    ) -> CallToolResult {
        args["schematic"] = json!(path.display().to_string());
        served_call(handler, "rotate_schematic_label", args).await
    }

    /// A label named by its uuid turns as it does named by net and position:
    /// the same reply, and the same sheet byte for byte.
    #[tokio::test]
    async fn rotate_schematic_label_takes_a_uuid() {
        let handler = handler().await;
        for (uuid, net, y) in [(AT_LABEL, "(at 1 2)", 97.79), (PWR_LABEL, "PWR", 105.41)] {
            let (_d, by_uuid) = label_move_sheet();
            let (_e, by_position) = label_move_sheet();
            let one =
                rotate_label(&handler, &by_uuid, json!({ "uuid": uuid, "rotation": 180 })).await;
            assert!(!one.is_error, "{}", text_of(&one));
            let args = json!({ "net": net, "x": 114.3, "y": y, "rotation": 180 });
            let other = rotate_label(&handler, &by_position, args).await;
            assert!(!other.is_error, "{}", text_of(&other));
            assert_eq!(text_of(&one), text_of(&other));
            let turned = std::fs::read_to_string(&by_uuid).unwrap();
            assert_eq!(turned, std::fs::read_to_string(&by_position).unwrap());
            assert_ne!(turned, LABEL_MOVE);
        }
    }

    /// A uuid that is no label's, here the wire's under the first label, is
    /// refused by either tool, the batch naming its item, first or last.
    /// Nothing is written.
    #[tokio::test]
    async fn rotate_tools_refuse_a_uuid_not_on_the_sheet() {
        let handler = handler().await;
        let (_d, path) = label_move_sheet();
        let result =
            rotate_label(&handler, &path, json!({ "uuid": AT_WIRE, "rotation": 180 })).await;
        assert!(result.is_error, "{}", text_of(&result));
        assert_eq!(
            stale_message(&result),
            format!("No label with uuid '{AT_WIRE}' in this schematic")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        for missing in [1, 0] {
            let (_d, path) = label_move_sheet();
            let mut labels = both_labels_turned();
            labels[missing] = json!({ "uuid": AT_WIRE, "rotation": 180 });
            let result = batch_rotate(&handler, &path, labels).await;
            assert!(result.is_error, "{}", text_of(&result));
            assert_eq!(
                stale_message(&result),
                format!(
                    "labels[{missing}]: No label with uuid '{AT_WIRE}' in this schematic. \
                     No label was rotated."
                )
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        }
    }

    /// `uuid` is given alone, and `net` goes with `x` and `y`, worded as
    /// rename_schematic_net_label words them. A batch item's refusal names it.
    /// Nothing is written.
    #[tokio::test]
    async fn rotate_tools_take_uuid_alone_or_net_with_x_and_y() {
        let handler = handler().await;
        let alone = "is given alone; net with x and y chooses the label instead";
        for (label, field, reason) in [
            (
                json!({ "uuid": AT_LABEL, "net": "(at 1 2)" }),
                "uuid",
                alone,
            ),
            (json!({ "uuid": AT_LABEL, "x": 114.3 }), "uuid", alone),
            (json!({ "uuid": AT_LABEL, "y": 97.79 }), "uuid", alone),
            (json!({}), "net", "give uuid, or net with x and y"),
            (json!({ "net": "(at 1 2)" }), "net", "goes with x and y"),
            (
                json!({ "net": "(at 1 2)", "x": 114.3 }),
                "y",
                "missing or not a number",
            ),
        ] {
            let mut label = label;
            label["rotation"] = json!(180);
            let (_d, path) = label_move_sheet();
            let single = rotate_label(&handler, &path, label.clone()).await;
            let (_e, batch_path) = label_move_sheet();
            let labels = json!([both_labels_turned()[1].clone(), label]);
            let batch = batch_rotate(&handler, &batch_path, labels).await;
            for (result, field) in [
                (single, field.to_string()),
                (batch, format!("labels[1].{field}")),
            ] {
                assert!(result.is_error, "{}", text_of(&result));
                let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
                assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
                assert_eq!(body["error"]["field"], json!(field), "{body}");
                assert_eq!(body["error"]["reason"], json!(reason), "{body}");
            }
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
            assert_eq!(std::fs::read_to_string(&batch_path).unwrap(), LABEL_MOVE);
        }
    }

    /// The single tool's handler refuses a field of the wrong type when the
    /// schema gate is not in front of it, before anything is written.
    #[tokio::test]
    async fn rotate_schematic_label_handler_checks_the_label_first() {
        for (key, value, field) in [
            ("x", json!("114.3"), "x"),
            ("y", json!("97.79"), "y"),
            ("net", json!(7), "net"),
            ("rotation", json!("180"), "rotation"),
        ] {
            let (_d, path) = label_move_sheet();
            let mut args = json!({
                "schematic": path.display().to_string(),
                "net": "(at 1 2)", "x": 114.3, "y": 97.79, "rotation": 180
            });
            args[key] = value;
            let result = handle_rotate_label(&args, &test_ctx()).await.unwrap();
            assert!(result.is_error, "{}", text_of(&result));
            let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        }
    }

    /// A batch takes a label by uuid beside one by net and position, and the
    /// sheet is the one net and position alone make.
    #[tokio::test]
    async fn batch_rotate_labels_takes_a_uuid() {
        let handler = handler().await;
        let (_d, path) = label_move_sheet();
        let mut labels = both_labels_turned();
        labels[0] = json!({ "uuid": AT_LABEL, "rotation": 180 });
        let result = batch_rotate(&handler, &path, labels).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body, json!({ "rotated": 2 }));
        let (_e, by_position) = label_move_sheet();
        let result = batch_rotate(&handler, &by_position, both_labels_turned()).await;
        assert!(!result.is_error, "{}", text_of(&result));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::fs::read_to_string(&by_position).unwrap()
        );
    }

    /// One label named twice, by uuid both times or by uuid once and by net
    /// and position once, is refused as a label named twice by position is.
    #[tokio::test]
    async fn batch_rotate_labels_refuses_a_uuid_naming_a_label_twice() {
        let handler = handler().await;
        let by_uuid = json!({ "uuid": AT_LABEL, "rotation": 90 });
        let by_position = json!({ "net": "(at 1 2)", "x": 114.3, "y": 97.79, "rotation": 90 });
        for (first, second) in [
            (&by_uuid, &by_uuid),
            (&by_uuid, &by_position),
            (&by_position, &by_uuid),
        ] {
            let (_d, path) = label_move_sheet();
            let labels = json!([first, both_labels_turned()[1].clone(), second]);
            let result = batch_rotate(&handler, &path, labels).await;
            assert!(result.is_error, "{}", text_of(&result));
            let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!("labels[2]"), "{body}");
            assert_eq!(
                body["error"]["reason"],
                json!("names the same label as labels[0]"),
                "{body}"
            );
            assert_eq!(std::fs::read_to_string(&path).unwrap(), LABEL_MOVE);
        }
    }

    /// The KiCad-saved sheet with a plain label `PWR` on the global label
    /// `PWR`'s anchor, and the plain label's uuid.
    const COINCIDENT: &str =
        include_str!("../../tests/fixtures/coincident_labels_kicad10.kicad_sch");
    const PLAIN_PWR: &str = "0d4d3a43-7e99-4613-b6d3-aa71f4b45928";

    fn coincident_sheet() -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, path) = sch_with("");
        std::fs::write(&path, COINCIDENT).unwrap();
        (dir, path)
    }

    /// Two labels of one name on one anchor, which net and position cannot
    /// tell apart: each turns alone by its uuid, the other left as it was, and
    /// one batch turns both.
    #[tokio::test]
    async fn a_uuid_turns_one_of_two_labels_on_one_anchor() {
        let handler = handler().await;
        for (uuid, turned, kept) in [
            (PWR_LABEL, "global_label", "label"),
            (PLAIN_PWR, "label", "global_label"),
        ] {
            let (_d, path) = coincident_sheet();
            let args = json!({ "uuid": uuid, "rotation": 180 });
            let result = rotate_label(&handler, &path, args).await;
            assert!(!result.is_error, "{}", text_of(&result));
            assert_eq!(rotation_of(&path, turned, "PWR"), 180.0);
            assert_eq!(rotation_of(&path, kept, "PWR"), 0.0);
        }
        let (_d, path) = coincident_sheet();
        let labels = json!([
            { "uuid": PWR_LABEL, "rotation": 180 },
            { "uuid": PLAIN_PWR, "rotation": 90 }
        ]);
        let result = batch_rotate(&handler, &path, labels).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body: serde_json::Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body, json!({ "rotated": 2 }));
        assert_eq!(rotation_of(&path, "global_label", "PWR"), 180.0);
        assert_eq!(rotation_of(&path, "label", "PWR"), 90.0);
    }

    // ─── move by offset ────────────────────────────────────────────────────

    #[tokio::test]
    async fn move_labels_by_offset_actually_moves_every_matching_label() {
        let (_d, path) = sch_with(TWO_PLAIN);
        let result = handle_move_labels_by_offset(
            &json!({ "schematic": path.display().to_string(), "net": "VCC", "dx": 2.54, "dy": -1.27 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            after.contains("(at 102.54 98.73 0)"),
            "first label moved: {after}"
        );
        assert!(
            after.contains("(at 202.54 98.73 0)"),
            "second label moved: {after}"
        );
    }

    /// `167.64 - 5.08` is `162.55999999999997` in `f64`. KiCad writes the
    /// label at `(at 142.24 162.56 0)` when it resaves the moved sheet, which
    /// is what the file must already say (#766).
    #[tokio::test]
    async fn move_labels_by_offset_writes_the_coordinates_kicad_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("written_coordinates_kicad10.kicad_sch");
        std::fs::write(
            &path,
            include_str!("../../tests/fixtures/written_coordinates_kicad10.kicad_sch"),
        )
        .unwrap();
        let result = handle_move_labels_by_offset(
            &json!({ "schematic": path.display().to_string(), "net": "SIG", "dx": 2.54, "dy": -5.08 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains("(at 142.24 162.56 0)"), "{after}");
    }

    #[tokio::test]
    async fn move_labels_by_offset_errors_on_unknown_net() {
        let (_d, path) = sch_with(TWO_PLAIN);
        let before = std::fs::read_to_string(&path).unwrap();
        let result = handle_move_labels_by_offset(
            &json!({ "schematic": path.display().to_string(), "net": "NOPE", "dx": 1.0, "dy": 1.0 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "zero matches must not report success");
        assert_eq!(before, std::fs::read_to_string(&path).unwrap());
    }

    const LABEL_MOVE: &str = include_str!("../../tests/fixtures/label_move_kicad10.kicad_sch");

    fn label_move_sheet() -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, path) = sch_with("");
        std::fs::write(&path, LABEL_MOVE).unwrap();
        (dir, path)
    }

    async fn move_label(path: &std::path::Path, net: &str, dx: f64, dy: f64) -> String {
        let result = handle_move_labels_by_offset(
            &json!({ "schematic": path.display().to_string(), "net": net, "dx": dx, "dy": dy }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["moved_labels"], 1);
        std::fs::read_to_string(path).unwrap()
    }

    /// The label named `(at 1 2)` moves 2.54mm along its wire and keeps its
    /// name, which is the only line that changes (#803).
    #[tokio::test]
    async fn move_labels_by_offset_moves_a_label_whose_name_reads_at() {
        let (_d, path) = label_move_sheet();

        let after = move_label(&path, "(at 1 2)", 2.54, 0.0).await;
        let expected = LABEL_MOVE.replace(
            "(label \"(at 1 2)\"\n\t\t(at 114.3 97.79 0)",
            "(label \"(at 1 2)\"\n\t\t(at 116.84 97.79 0)",
        );
        assert_ne!(expected, LABEL_MOVE);
        assert_eq!(after, expected);
    }

    /// Moving both labels gives the committed result, which KiCad resaves
    /// byte for byte: `PWR`'s Intersheetrefs field moves with its anchor,
    /// as KiCad's own move takes it (#803).
    #[tokio::test]
    async fn move_labels_by_offset_moves_a_global_labels_fields() {
        let (_d, path) = label_move_sheet();

        move_label(&path, "(at 1 2)", 2.54, 0.0).await;
        let after = move_label(&path, "PWR", 2.54, 0.0).await;
        assert_eq!(
            after,
            include_str!("../../tests/fixtures/label_move_kicad10.moved.kicad_sch")
        );
    }

    /// `114.3 - 2.54` is `111.75999999999999` in `f64`. A moved field is
    /// written without that noise, like the anchor (#803).
    #[tokio::test]
    async fn move_labels_by_offset_writes_field_positions_kicad_writes() {
        let (_d, path) = label_move_sheet();

        let after = move_label(&path, "PWR", -2.54, -2.54).await;
        assert!(after.contains("(at 111.76 102.87 0)"), "{after}");
        assert!(after.contains("(at 121.92 99.06 0)"), "{after}");
        assert!(!after.contains("9999"), "{after}");
    }

    /// The same move through `tools/call`, as a client sends it (#803).
    #[tokio::test]
    async fn move_labels_by_offset_through_the_served_dispatch() {
        let (_d, path) = label_move_sheet();
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");

        for net in ["(at 1 2)", "PWR"] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 803,
                    "method": "tools/call",
                    "params": {
                        "name": "move_labels_by_offset",
                        "arguments": {
                            "schematic": path.display().to_string(),
                            "net": net, "dx": 2.54, "dy": 0
                        }
                    }
                }))
                .await
                .expect("tools/call receives a response");
            let result = response.result.expect("successful JSON-RPC response");
            assert_ne!(result["isError"], json!(true), "{result}");
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            include_str!("../../tests/fixtures/label_move_kicad10.moved.kicad_sch")
        );
    }

    /// Readback refuses the file the text search used to write: the label
    /// renamed `(at 116.84 97.79 0)` and left at (114.3, 97.79) (#803).
    #[test]
    fn labels_landed_refuses_a_renamed_label() {
        let moved = include_str!("../../tests/fixtures/label_move_kicad10.moved.kicad_sch");
        let target = [(116.84, 97.79)];
        assert!(labels_landed(moved, "(at 1 2)", &target));

        let renamed = LABEL_MOVE.replace("(label \"(at 1 2)\"", "(label \"(at 116.84 97.79 0)\"");
        assert_ne!(renamed, LABEL_MOVE);
        assert!(!labels_landed(&renamed, "(at 1 2)", &target));
        assert!(!labels_landed(LABEL_MOVE, "(at 1 2)", &target));
    }
}

#[cfg(test)]
mod batch_net_label_tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::tools::project_file_writer_tests::{served_call, text_of};
    use crate::tools::ServerConfig;
    use serde_json::Value;
    use std::path::{Path, PathBuf};

    /// A KiCad-saved project whose child sheet `interface` holds J1 (see the
    /// fixture's README).
    const PROJECT: [&str; 3] = [
        "batch_net_labels.kicad_pro",
        "batch_net_labels.kicad_sch",
        "interface.kicad_sch",
    ];
    /// `interface` after `interface_labels`, which KiCad resaves byte for byte.
    const LABELLED: &str =
        include_str!("../../tests/fixtures/batch_net_labels_kicad10/interface.labelled.kicad_sch");

    fn project() -> (tempfile::TempDir, PathBuf) {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/batch_net_labels_kicad10");
        let dir = tempfile::tempdir().unwrap();
        for name in PROJECT {
            std::fs::copy(fixtures.join(name), dir.path().join(name)).unwrap();
        }
        let child = dir.path().join("interface.kicad_sch");
        (dir, child)
    }

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    async fn direct(arguments: Value) -> CallToolResult {
        handle_batch_add_schematic_net_label(
            &arguments,
            &ToolContext::new(
                ServerConfig::default(),
                std::sync::Arc::new(crate::router::ToolRouter::new()),
            ),
        )
        .await
        .unwrap()
    }

    fn body(result: &CallToolResult) -> Value {
        serde_json::from_str(text_of(result)).unwrap()
    }

    /// A hierarchical label on each of J1's four pins, pointing away from it.
    fn interface_labels() -> Value {
        json!([
            { "net": "SDA", "x": 96.52, "y": 99.06, "rotation": 180,
              "label_type": "hierarchical_label", "shape": "bidirectional" },
            { "net": "SCL", "x": 96.52, "y": 101.6, "rotation": 180,
              "label_type": "hierarchical_label", "shape": "input" },
            { "net": "INT", "x": 96.52, "y": 104.14, "rotation": 180,
              "label_type": "hierarchical_label", "shape": "output" },
            { "net": "EN", "x": 96.52, "y": 106.68, "rotation": 180,
              "label_type": "hierarchical_label" }
        ])
    }

    fn arguments(child: &Path, labels: Value) -> Value {
        json!({ "schematic": child.display().to_string(), "labels": labels })
    }

    /// A malformed label is refused by name at the schema gate before
    /// anything is written, wherever it stands in the list.
    #[tokio::test]
    async fn the_schema_gate_refuses_a_malformed_label_and_writes_nothing() {
        let handler = handler().await;
        let good = json!({ "net": "SDA", "x": 96.52, "y": 99.06 });
        for (labels, field) in [
            (json!([{ "x": 96.52, "y": 99.06 }]), "labels[0].net"),
            (
                json!([good.clone(), { "net": "SCL", "y": 101.6 }]),
                "labels[1].x",
            ),
            (
                json!([{ "net": "SDA", "x": "96.52", "y": 99.06 }]),
                "labels[0].x",
            ),
            (
                json!([{ "net": "SDA", "x": 96.52, "y": 99.06,
                         "label_type": "hierarchical_label", "shape": "bidir" }]),
                "labels[0].shape",
            ),
            (
                json!([{ "net": "SDA", "x": 96.52, "y": 99.06, "label_type": "power" }]),
                "labels[0].label_type",
            ),
            // The schema allows it; the handler refuses it.
            (
                json!([good.clone(), { "net": "SCL", "x": 96.52, "y": 101.6, "shape": "input" }]),
                "labels[1].shape",
            ),
        ] {
            let (_d, child) = project();
            let before = std::fs::read_to_string(&child).unwrap();
            let result = served_call(
                &handler,
                "batch_add_schematic_net_label",
                arguments(&child, labels),
            )
            .await;
            assert!(result.is_error, "{field}");
            let body = body(&result);
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(std::fs::read_to_string(&child).unwrap(), before, "{field}");
        }
    }

    /// The handler refuses the same labels when the schema gate is not in
    /// front of it, and a shape KiCad gives no global or hierarchical label.
    #[tokio::test]
    async fn the_handler_checks_every_label_before_writing() {
        let good = json!({ "net": "SDA", "x": 96.52, "y": 99.06 });
        for (labels, field) in [
            (
                json!([good.clone(), { "net": "SCL", "x": 96.52 }]),
                "labels[1].y",
            ),
            (
                json!([{ "net": 5, "x": 96.52, "y": 99.06 }]),
                "labels[0].net",
            ),
            (
                json!([{ "net": "SDA", "x": 96.52, "y": 99.06, "rotation": "180" }]),
                "labels[0].rotation",
            ),
            (
                json!([good.clone(), { "net": "SCL", "x": 96.52, "y": 101.6, "shape": "output" }]),
                "labels[1].shape",
            ),
            (
                json!([{ "net": "SDA", "x": 96.52, "y": 99.06,
                         "label_type": "hierarchical_label", "shape": "dot" }]),
                "labels[0].shape",
            ),
            (
                json!([{ "net": "SDA", "x": 96.52, "y": 99.06, "label_type": "label" }]),
                "labels[0].label_type",
            ),
        ] {
            let (_d, child) = project();
            let before = std::fs::read_to_string(&child).unwrap();
            let result = direct(arguments(&child, labels)).await;
            assert!(result.is_error, "{field}");
            let body = body(&result);
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(std::fs::read_to_string(&child).unwrap(), before, "{field}");
        }
    }

    /// Eeschema locks only the root, so its lock refuses a write to the child.
    #[tokio::test]
    async fn the_roots_editor_lock_refuses_the_childs_labels() {
        let (dir, child) = project();
        let root = dir.path().join("batch_net_labels.kicad_sch");
        std::fs::write(
            dir.path().join("~batch_net_labels.kicad_sch.lck"),
            r#"{"hostname":"x","username":"y"}"#,
        )
        .unwrap();
        let before = std::fs::read_to_string(&child).unwrap();
        let result = served_call(
            &handler().await,
            "batch_add_schematic_net_label",
            arguments(&child, interface_labels()),
        )
        .await;
        let body = body(&result);
        assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
        assert_eq!(body["error"]["paths"], json!([root]), "{body}");
        assert_eq!(std::fs::read_to_string(&child).unwrap(), before);
    }

    /// A save between the read and the write is refused as `conflict` and kept.
    #[tokio::test]
    async fn a_save_made_after_the_read_is_kept() {
        let (_d, child) = project();
        let before = std::fs::read_to_string(&child).unwrap();
        let saved = before.replacen("(paper \"A4\")", "(paper \"A3\")", 1);
        assert_ne!(saved, before);
        crate::tools::write_hook::set(saved.clone());
        let result = served_call(
            &handler().await,
            "batch_add_schematic_net_label",
            arguments(&child, interface_labels()),
        )
        .await;
        assert!(!crate::tools::write_hook::armed(), "the write never ran");
        let body = body(&result);
        assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
        assert_eq!(std::fs::read_to_string(&child).unwrap(), saved);
    }

    /// Four hierarchical labels land in one write as KiCad writes them, and
    /// `added` reports each from the file, with its uuid.
    #[tokio::test]
    async fn a_sheets_interface_lands_in_one_write() {
        let (_d, child) = project();
        let result = served_call(
            &handler().await,
            "batch_add_schematic_net_label",
            arguments(&child, interface_labels()),
        )
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        let body = body(&result);
        assert_eq!(body["added_count"], json!(4), "{body}");
        let added = body["added"].as_array().unwrap();
        let shapes: Vec<_> = added.iter().map(|l| (&l["net"], &l["shape"])).collect();
        assert_eq!(
            shapes,
            [
                (&json!("SDA"), &json!("bidirectional")),
                (&json!("SCL"), &json!("input")),
                (&json!("INT"), &json!("output")),
                (&json!("EN"), &json!("input")),
            ]
        );

        // KiCad's resave differs from the written file only in the new uuids.
        let oracle = placed_labels(&parse_sexp(LABELLED).unwrap());
        assert_eq!(oracle.len(), 4);
        let mut written = std::fs::read_to_string(&child).unwrap();
        for (label, kicad) in added.iter().zip(&oracle) {
            let uuid = label["uuid"].as_str().unwrap();
            assert_eq!(written.matches(uuid).count(), 1, "{uuid}");
            written = written.replace(uuid, kicad.uuid.as_deref().unwrap());
        }
        assert_eq!(written, LABELLED);
    }

    /// A global and a plain label land with the hierarchical one, each with
    /// the shape its kind takes.
    #[tokio::test]
    async fn every_label_type_lands_in_the_same_write() {
        let (_d, child) = project();
        let result = served_call(
            &handler().await,
            "batch_add_schematic_net_label",
            arguments(
                &child,
                json!([
                    { "net": "VBUS", "x": 96.52, "y": 99.06, "rotation": 180,
                      "label_type": "global_label", "shape": "passive" },
                    { "net": "SCL", "x": 96.52, "y": 101.6, "rotation": 180 },
                    { "net": "INT", "x": 96.52, "y": 104.14, "rotation": 180,
                      "label_type": "hierarchical_label", "shape": "tri_state" }
                ]),
            ),
        )
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        let kinds: Vec<_> = body(&result)["added"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| (l["label_type"].clone(), l["shape"].clone()))
            .collect();
        assert_eq!(
            kinds,
            [
                (json!("global_label"), json!("passive")),
                (json!("net_label"), Value::Null),
                (json!("hierarchical_label"), json!("tri_state")),
            ]
        );
        let file = std::fs::read_to_string(&child).unwrap();
        let tree = parse_sexp(&file).unwrap();
        let labels = copperpour_sexp::schematic::extract_labels(&tree);
        assert_eq!(labels.len(), 3, "{file}");
    }

    /// An empty list adds nothing and leaves the file alone.
    #[tokio::test]
    async fn an_empty_list_writes_nothing() {
        let (_d, child) = project();
        let before = std::fs::read_to_string(&child).unwrap();
        let result = served_call(
            &handler().await,
            "batch_add_schematic_net_label",
            arguments(&child, json!([])),
        )
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(body(&result), json!({ "added_count": 0, "added": [] }));
        assert_eq!(std::fs::read_to_string(&child).unwrap(), before);
    }

    /// The readback holds the file to exactly the requested labels beside
    /// the ones it had.
    #[test]
    fn added_labels_refuses_a_missing_extra_or_changed_label() {
        let labels = interface_labels();
        let requests: Vec<_> = labels
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, l)| LabelRequest::parse(l, i).ok().unwrap())
            .collect();
        let labelled = placed_labels(&parse_sexp(LABELLED).unwrap());
        let added = added_labels(&[], &labelled, &requests).expect("exact");
        assert_eq!(added.len(), 4);
        assert!(
            added_labels(&[], &labelled, &requests[..3]).is_none(),
            "an extra label"
        );
        assert!(
            added_labels(&[], &labelled[..3], &requests).is_none(),
            "a missing label"
        );
        assert!(
            added_labels(&labelled, &labelled, &[]).is_some_and(|a| a.is_empty()),
            "nothing requested, nothing changed"
        );
        let reshaped = LABELLED.replacen("(shape output)", "(shape input)", 1);
        assert_ne!(reshaped, LABELLED);
        let reshaped = placed_labels(&parse_sexp(&reshaped).unwrap());
        assert!(
            added_labels(&[], &reshaped, &requests).is_none(),
            "a new label's shape"
        );
        assert!(
            added_labels(&labelled, &reshaped, &[]).is_none(),
            "an old label's shape"
        );
    }

    /// A new label just like an old one is reported with its own uuid,
    /// written before the old one, and whether or not the old has a uuid.
    /// Eeschema writes every label's uuid, so the label without one is cut here.
    #[test]
    fn added_labels_reports_the_new_twin_of_an_old_label() {
        const NEW: &str = "5da01e1b-bde0-4b3d-8aa1-47f589375546";
        let labels = interface_labels();
        let sda = LabelRequest::parse(&labels[0], 0).ok().unwrap();
        let old = placed_labels(&parse_sexp(LABELLED).unwrap())[0]
            .uuid
            .clone()
            .unwrap();
        let start = LABELLED.find("\t(hierarchical_label \"SDA\"").unwrap();
        let end = start + LABELLED[start..].find("\n\t)\n").unwrap() + "\n\t)\n".len();
        let block = &LABELLED[start..end];
        let twin = block.replace(&old, NEW);
        let unnamed = block.replace(&format!("\t\t(uuid \"{old}\")\n"), "");
        assert_ne!(unnamed, block);
        for before in [LABELLED.to_owned(), LABELLED.replacen(block, &unnamed, 1)] {
            let after = before.replacen(block, &format!("{twin}{block}"), 1);
            let after = after.replacen(&unnamed, &format!("{twin}{unnamed}"), 1);
            let before = placed_labels(&parse_sexp(&before).unwrap());
            let after = placed_labels(&parse_sexp(&after).unwrap());
            assert_eq!(after.len(), before.len() + 1);
            let added = added_labels(&before, &after, std::slice::from_ref(&sda)).unwrap();
            assert_eq!(added[0]["uuid"], json!(NEW));
        }
    }
}

#[cfg(test)]
mod wire_delete_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    const WIRE_1: &str = "11111111-1111-1111-1111-111111111111";
    const WIRE_2: &str = "22222222-2222-2222-2222-222222222222";

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    fn tab_indented_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wire-delete.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(generator_version \"10.0\")\n\t(uuid \"00000000-0000-0000-0000-000000000001\")\n\t(paper \"A4\")\n\t(wire\n\t\t(pts\n\t\t\t(xy 50.8 50.8) (xy 60.96 50.8)\n\t\t)\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{WIRE_1}\")\n\t)\n\t(wire\n\t\t(pts\n\t\t\t(xy 50.8 60.96) (xy 60.96 60.96)\n\t\t)\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{WIRE_2}\")\n\t)\n\t(sheet_instances\n\t\t(path \"/\" (page \"1\"))\n\t)\n)\n"
            ),
        )
        .unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn delete_wire_preserves_tab_indented_schematic_and_neighbors() {
        let (_dir, path) = tab_indented_schematic();
        let result = handle_delete_wire(
            &json!({ "schematic": path.display().to_string(), "uuid": WIRE_1 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains(WIRE_1));
        assert!(after.contains(WIRE_2));
        assert!(after.contains("(sheet_instances"));
        assert!(copperpour_sexp::parse_sexp(&after).is_ok());
    }

    #[tokio::test]
    async fn delete_wire_matches_reversed_endpoint_coordinates() {
        let (_dir, path) = tab_indented_schematic();
        let result = handle_delete_wire(
            &json!({
                "schematic": path.display().to_string(),
                "x1": 60.96,
                "y1": 50.8,
                "x2": 50.8,
                "y2": 50.8
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains(WIRE_1));
        assert!(after.contains(WIRE_2));
        assert!(copperpour_sexp::parse_sexp(&after).is_ok());
    }

    #[tokio::test]
    async fn batch_delete_wire_handles_tabs_and_duplicate_requests() {
        let (_dir, path) = tab_indented_schematic();
        let result = handle_batch_delete_wire(
            &json!({
                "schematic": path.display().to_string(),
                "uuids": [WIRE_1, WIRE_1, WIRE_2]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains(WIRE_1));
        assert!(!after.contains(WIRE_2));
        assert!(after.contains("(sheet_instances"));
        assert!(copperpour_sexp::parse_sexp(&after).is_ok());
    }

    #[tokio::test]
    async fn batch_delete_wire_fails_closed_when_nothing_matches() {
        let (_dir, path) = tab_indented_schematic();
        let before = std::fs::read_to_string(&path).unwrap();
        let result = handle_batch_delete_wire(
            &json!({
                "schematic": path.display().to_string(),
                "uuids": ["ffffffff-ffff-ffff-ffff-ffffffffffff"]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    // ─── Deleting a wire takes its junction dots with it ───────────────────

    /// The same two wires the fixtures above use, named for their role here.
    const RAIL: &str = WIRE_1;
    const TAP: &str = WIRE_2;

    /// A rail with one tap onto it, the dot at the T, and a second dot far
    /// away that no delete below touches.
    fn t_junction_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("junction-prune.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols)\n\t(wire\n\t\t(pts (xy 50.8 50.8) (xy 76.2 50.8))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{RAIL}\")\n\t)\n\t(wire\n\t\t(pts (xy 63.5 50.8) (xy 63.5 63.5))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{TAP}\")\n\t)\n\t(junction (at 63.5 50.8) (diameter 0) (color 0 0 0 0) (uuid \"aaaa0000-0000-0000-0000-000000000001\"))\n\t(junction (at 25.4 25.4) (diameter 0) (color 0 0 0 0) (uuid \"aaaa0000-0000-0000-0000-000000000002\"))\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();
        (dir, path)
    }

    fn junctions_in(path: &std::path::Path) -> Vec<(f64, f64)> {
        let content = std::fs::read_to_string(path).unwrap();
        let tree = copperpour_sexp::parse_sexp(&content).unwrap();
        copperpour_sexp::schematic::extract_junctions(&tree)
    }

    #[tokio::test]
    async fn deleting_every_wire_through_a_junction_removes_the_dot() {
        let (_dir, path) = t_junction_schematic();
        let result = handle_batch_delete_wire(
            &json!({ "schematic": path.display().to_string(), "uuids": [RAIL, TAP] }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        // The far dot is on no deleted wire, so it stays whatever justifies it.
        assert_eq!(junctions_in(&path), vec![(25.4, 25.4)]);
    }

    #[tokio::test]
    async fn deleting_the_tap_removes_the_dot_left_on_the_rail() {
        let (_dir, path) = t_junction_schematic();
        let result = handle_delete_wire(
            &json!({ "schematic": path.display().to_string(), "uuid": TAP }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(after.contains(RAIL), "the rail must survive: {after}");
        assert_eq!(junctions_in(&path), vec![(25.4, 25.4)]);
        assert!(copperpour_sexp::parse_sexp(&after).is_ok());
    }

    #[tokio::test]
    async fn a_dot_on_a_mid_segment_pin_survives_losing_its_second_wire() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pin-junction.kicad_sch");
        // U1's pin tip is at (101.6, 76.2): a rail straight through it, a stub
        // arriving from below, and the dot the T needs.
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Test:P1\"\n\t\t\t(symbol \"P1_1_1\"\n\t\t\t\t(pin passive line (at 0 0 0) (length 2.54)\n\t\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 101.6 76.2 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\"\n\t\t\t(at 101.6 71.12 0)\n\t\t)\n\t)\n\t(wire\n\t\t(pts (xy 96.52 76.2) (xy 106.68 76.2))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{RAIL}\")\n\t)\n\t(wire\n\t\t(pts (xy 101.6 76.2) (xy 101.6 68.58))\n\t\t(stroke (width 0) (type default))\n\t\t(uuid \"{TAP}\")\n\t)\n\t(junction (at 101.6 76.2) (diameter 0) (color 0 0 0 0) (uuid \"aaaa0000-0000-0000-0000-000000000003\"))\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();

        let result = handle_delete_wire(
            &json!({ "schematic": path.display().to_string(), "uuid": TAP }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        // One wire left through the dot, but the pin lands mid-segment there —
        // that is the connection, and pruning it would silently break the net.
        assert_eq!(junctions_in(&path), vec![(101.6, 76.2)]);
    }

    #[tokio::test]
    async fn split_wire_keeps_the_dots_on_the_wire_it_replaces() {
        let (_dir, path) = t_junction_schematic();
        let result = handle_split_wire_at_point(
            &json!({ "schematic": path.display().to_string(), "x": 68.58, "y": 50.8 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        // Only the two halves meet at the split point, so it gets no dot (#570).
        let mut juncs = junctions_in(&path);
        juncs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(juncs, vec![(25.4, 25.4), (63.5, 50.8)]);
    }

    #[tokio::test]
    async fn split_wire_without_uuid_deletes_by_complete_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wire-split.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(wire\n\t\t(pts (xy 0 0) (xy 10 0))\n\t\t(stroke (width 0) (type default))\n\t)\n)\n",
        )
        .unwrap();

        let result = handle_split_wire_at_point(
            &json!({
                "schematic": path.display().to_string(),
                "x": 5.0,
                "y": 0.0
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        let parsed = copperpour_sexp::parse_sexp(&after).unwrap();
        let wires = extract_wires(&parsed);
        assert_eq!(wires.len(), 2);
        assert!(!after.contains("(junction"));
        assert!(!wires.iter().any(|wire| wire.x1 == 0.0 && wire.x2 == 10.0));
    }
}

#[cfg(test)]
mod power_symbol_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    #[tokio::test]
    async fn add_power_symbol_places_hidden_reference_near_the_symbol() {
        // Pre-seed lib_symbols so ensure_lib_symbol succeeds without a KiCad install.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("power.kicad_sch");
        std::fs::write(
            &path,
            // Anchors copied from KiCad 10's power.kicad_sym: GND points down,
            // so both fields anchor below the origin in Y-up library space.
            "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0) (hide yes))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n    )\n  )\n)\n",
        )
        .unwrap();

        let result = handle_add_power_symbol(
            &json!({
                "schematic": path.display().to_string(),
                "power_net": "GND",
                // On the 1.27 mm grid (79 x 1.27, 63 x 1.27), so the anchor
                // offsets asserted below are not mixed with the snap (#662).
                "x": 100.33,
                "y": 80.01
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(&path).unwrap();
        let sch = cse::Schematic::load(&path).unwrap();
        let sym = sch
            .symbols
            .iter()
            .find(|s| s.reference() == Some("#PWR01"))
            .expect("power symbol instance");
        let ref_prop = sym
            .properties
            .iter()
            .find(|p| p.name == "Reference")
            .unwrap();
        let ref_sexp = cse::sexp::writer::write(&ref_prop.to_sexp());
        assert!(
            ref_sexp.contains("(at 100.33") && ref_sexp.contains("86.36"),
            "Reference must sit at the library's anchor near the symbol, not \
             sheet origin: {ref_sexp}"
        );
        let hide_at = ref_sexp
            .find("(hide yes)")
            .expect("KiCad 10 property-level hide");
        let effects_at = ref_sexp.find("(effects").expect("effects");
        assert!(
            hide_at < effects_at,
            "hide must be a property sibling before effects (not inside effects): {ref_sexp}"
        );
        let val_prop = sym.properties.iter().find(|p| p.name == "Value").unwrap();
        let val_sexp = cse::sexp::writer::write(&val_prop.to_sexp());
        assert!(
            val_sexp.contains("(at 100.33") && val_sexp.contains("83.82"),
            "Value must sit near the symbol: {val_sexp}"
        );
        assert!(
            !val_sexp.contains("hide"),
            "Value must stay visible on power symbols: {val_sexp}"
        );
        assert!(
            !after.contains("(property \"Reference\" \"#PWR01\")\n"),
            "must not write a bare Reference with no (at)"
        );
    }

    #[tokio::test]
    async fn add_power_symbol_copies_library_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("power-metadata.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n      (property \"Footprint\" \"Test:Power_Point\" (at 0 0 0))\n      (property \"Datasheet\" \"https://example.com/gnd.pdf\" (at 0 0 0))\n      (property \"Description\" \"Ground power symbol\" (at 0 0 0))\n    )\n  )\n)\n",
        )
        .unwrap();

        let result = handle_add_power_symbol(
            &json!({
                "schematic": path.display().to_string(),
                "power_net": "GND",
                "x": 100.0,
                "y": 80.0
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let sch = cse::Schematic::load(&path).unwrap();
        let sym = sch
            .symbols
            .iter()
            .find(|s| s.reference() == Some("#PWR01"))
            .expect("power symbol instance");
        assert_eq!(
            sym.footprint(),
            Some("Test:Power_Point"),
            "power-symbol placement must not discard a library footprint"
        );
        assert_eq!(
            sym.properties
                .iter()
                .find(|p| p.name == "Datasheet")
                .map(|p| p.value.as_str()),
            Some("https://example.com/gnd.pdf")
        );
        assert_eq!(
            sym.properties
                .iter()
                .find(|p| p.name == "Description")
                .map(|p| p.value.as_str()),
            Some("Ground power symbol")
        );
    }

    #[tokio::test]
    async fn add_power_symbol_copies_legacy_hidden_value_from_library() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("power-legacy-hidden-value.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0) (hide yes))\n      (property \"Value\" \"GND\" (at 0 -3.81 0) (effects (font (size 1.27 1.27)) hide))\n    )\n  )\n)\n",
        )
        .unwrap();

        let result = handle_add_power_symbol(
            &json!({
                "schematic": path.display().to_string(),
                "power_net": "GND",
                "x": 100.0,
                "y": 80.0
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let sch = cse::Schematic::load(&path).unwrap();
        let sym = sch
            .symbols
            .iter()
            .find(|s| s.reference() == Some("#PWR01"))
            .expect("power symbol instance");
        let value = cse::sexp::writer::write(
            &sym.properties
                .iter()
                .find(|property| property.name == "Value")
                .unwrap()
                .to_sexp(),
        );
        assert!(
            value.contains("(hide yes)"),
            "add_power_symbol must copy a hidden Value from a KiCad 6/7 library: {value}"
        );
    }

    /// An up-pointing rail anchors its Value *above* the graphic, where a
    /// fixed +3.81 offset used to put it below (#101). VCC's library anchor is
    /// (0, +3.556) in Y-up space, so the sheet coordinate is y − 3.556.
    #[tokio::test]
    async fn up_pointing_power_symbol_puts_value_above_the_graphic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vcc.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:VCC\"\n      (property \"Reference\" \"#PWR\" (at 0 -3.81 0))\n      (property \"Value\" \"VCC\" (at 0 3.556 0))\n    )\n  )\n)\n",
        )
        .unwrap();

        let result = handle_add_power_symbol(
            &json!({
                "schematic": path.display().to_string(),
                "power_net": "VCC",
                // On the 1.27 mm grid (79 x 1.27, 63 x 1.27), so the anchor
                // offsets asserted below are not mixed with the snap (#662).
                "x": 100.33,
                "y": 80.01
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let sch = cse::Schematic::load(&path).unwrap();
        let sym = sch
            .symbols
            .iter()
            .find(|s| s.reference() == Some("#PWR01"))
            .expect("power symbol instance");
        let val_prop = sym.properties.iter().find(|p| p.name == "Value").unwrap();
        let val_sexp = cse::sexp::writer::write(&val_prop.to_sexp());
        assert!(
            val_sexp.contains("76.454"),
            "VCC's Value belongs above the symbol at y-3.556, not below: {val_sexp}"
        );
    }

    /// Numbering by count re-issued a designator that was still on the sheet:
    /// delete `#PWR02` of three and the next add produced a second `#PWR03`.
    #[tokio::test]
    async fn add_power_symbol_fills_a_freed_number_instead_of_duplicating() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gnd.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n    )\n  )\n)\n",
        )
        .unwrap();

        let add = |x: f64| {
            let args = json!({
                "schematic": path.display().to_string(),
                "power_net": "GND",
                "x": x,
                "y": 80.0
            });
            async move {
                let result = handle_add_power_symbol(&args, &test_ctx()).await.unwrap();
                assert!(!result.is_error, "{result:?}");
            }
        };
        add(100.0).await;
        add(110.0).await;
        add(120.0).await;

        let mut sch = cse::Schematic::load(&path).unwrap();
        sch.symbols.retain(|s| s.reference() != Some("#PWR02"));
        sch.overwrite().unwrap();

        add(130.0).await;

        let sch = cse::Schematic::load(&path).unwrap();
        let mut refs: Vec<&str> = sch.symbols.iter().filter_map(|s| s.reference()).collect();
        refs.sort_unstable();
        assert_eq!(
            refs,
            ["#PWR01", "#PWR02", "#PWR03"],
            "the freed number belongs to the new symbol, and nothing may repeat"
        );
    }

    /// KiCad's `ecc83-pp` demo as eeschema saved it. Its power symbols are
    /// numbered `#PWR01`-`#PWR04`, `#PWR06`, `#PWR08` and `#PWR09`.
    const ECC83: &str = include_str!("../../tests/fixtures/ecc83_multiunit.kicad_sch");

    /// A copy of the ecc83 sheet that can take a `power:GND` without a KiCad
    /// install. The sheet draws ground from its own `ecc83-pp:GND`, so that
    /// eeschema-written definition is spliced in a second time under the name
    /// `power:GND`. Every other byte of the copy is as eeschema wrote it.
    fn ecc83_with_power_gnd(dir: &std::path::Path) -> std::path::PathBuf {
        let opening = "(symbol \"ecc83-pp:GND\"";
        let start = ECC83.find(opening).expect("the sheet's own GND definition");
        let (_, end) = find_balanced_block(ECC83, start).expect("balanced block");
        let renamed = ECC83[start..end].replacen("ecc83-pp:GND", "power:GND", 1);
        let mut content = ECC83.to_string();
        content.insert_str(start, &format!("{renamed}\n\t\t"));
        let path = dir.join("ecc83-pp.kicad_sch");
        std::fs::write(&path, content).unwrap();
        path
    }

    async fn add_gnd(path: &std::path::Path, x: f64) -> serde_json::Value {
        add_power(path, "GND", x).await
    }

    async fn add_power(path: &std::path::Path, power_net: &str, x: f64) -> serde_json::Value {
        let result = handle_add_power_symbol(
            &json!({
                "schematic": path.display().to_string(),
                "power_net": power_net,
                "x": x,
                "y": 25.4
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
            other => panic!("expected a JSON text response, got {other:?}"),
        }
    }

    /// Both places a designator lives in a schematic: the `Reference`
    /// property and the `(reference …)` of each instance record.
    fn designator_spellings(content: &str, designator: &str) -> (usize, usize) {
        (
            content
                .matches(&format!("(property \"Reference\" \"{designator}\""))
                .count(),
            content
                .matches(&format!("(reference \"{designator}\")"))
                .count(),
        )
    }

    /// A symbol added to a sheet eeschema numbered continues eeschema's
    /// series in eeschema's spelling. The sheet has 1-4, 6, 8 and 9, so the
    /// free numbers are 5, 7 and then 10: `{:03}` spelled those `#PWR005`,
    /// `#PWR007` and `#PWR010` beside neighbours named `#PWR04` and `#PWR06`
    /// (#583).
    #[tokio::test]
    async fn a_sheet_eeschema_numbered_is_continued_in_eeschemas_spelling() {
        let dir = tempfile::tempdir().unwrap();
        let path = ecc83_with_power_gnd(dir.path());

        let mut reported = Vec::new();
        for x in [25.4, 38.1, 50.8] {
            let response = add_gnd(&path, x).await;
            reported.push(response["reference"].as_str().unwrap().to_string());
        }
        assert_eq!(reported, ["#PWR05", "#PWR07", "#PWR010"]);

        let after = std::fs::read_to_string(&path).unwrap();
        for designator in &reported {
            assert_eq!(
                designator_spellings(&after, designator),
                (1, 1),
                "{designator} is written once as the property and once in the instance record"
            );
        }
        for stale in ["#PWR005", "#PWR007"] {
            assert_eq!(designator_spellings(&after, stale), (0, 0), "{stale}");
        }
        for untouched in [
            "#PWR01", "#PWR02", "#PWR03", "#PWR04", "#PWR06", "#PWR08", "#PWR09",
        ] {
            assert_eq!(
                designator_spellings(&after, untouched),
                designator_spellings(ECC83, untouched),
                "{untouched} is eeschema's and stays as eeschema wrote it"
            );
        }
    }

    /// #583 through the served boundary: `tools/call` on the eeschema-numbered
    /// sheet reports eeschema's spelling, and the committed file carries the
    /// designator the response reported, in both places it lives.
    #[tokio::test]
    async fn the_served_dispatch_reports_the_spelling_it_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let path = ecc83_with_power_gnd(dir.path());
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 583,
                "method": "tools/call",
                "params": {
                    "name": "add_power_symbol",
                    "arguments": {
                        "schematic": path.display().to_string(),
                        "power_net": "GND", "x": 25.4, "y": 25.4
                    }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let placed: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(placed["reference"], "#PWR05", "{placed}");

        let committed = cse::Schematic::load(&path).unwrap();
        let symbol = committed
            .symbols
            .iter()
            .find(|symbol| Some(symbol.uuid.as_str()) == placed["uuid"].as_str())
            .expect("the placed symbol is in the committed file");
        assert_eq!(symbol.reference(), placed["reference"].as_str());
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(designator_spellings(&after, "#PWR05"), (1, 1));
    }

    /// A schematic holding one power symbol per designator, as text. Each
    /// symbol records its instance under `project`, which the placement
    /// preflight holds to the name of the file it is written to.
    fn sheet_with_power_symbols(project: &str, designators: &[String]) -> String {
        let mut sheet = String::from(
            "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n    (symbol \"power:GND\"\n      (property \"Reference\" \"#PWR\" (at 0 -6.35 0))\n      (property \"Value\" \"GND\" (at 0 -3.81 0))\n    )\n  )\n",
        );
        for (index, designator) in designators.iter().enumerate() {
            sheet.push_str(&format!(
                "  (symbol\n    (lib_id \"power:GND\")\n    (at {x} 50.8 0)\n    (unit 1)\n    (uuid \"00000000-0000-0000-0000-{index:012}\")\n    (property \"Reference\" \"{designator}\" (at {x} 57.15 0))\n    (property \"Value\" \"GND\" (at {x} 54.61 0))\n    (instances (project \"{project}\" (path \"/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\" (reference \"{designator}\") (unit 1))))\n  )\n",
                x = 25.4 + 2.54 * index as f64,
            ));
        }
        sheet.push_str(")\n");
        sheet
    }

    /// Past ninety-nine the `0` stays: eeschema writes `#PWR0100`, where
    /// `{:03}` wrote `#PWR100`.
    #[tokio::test]
    async fn the_hundredth_power_symbol_keeps_the_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hundred.kicad_sch");
        let used: Vec<String> = (1..=99).map(|n| format!("#PWR0{n}")).collect();
        std::fs::write(&path, sheet_with_power_symbols("hundred", &used)).unwrap();

        let response = add_gnd(&path, 25.4).await;
        assert_eq!(response["reference"], "#PWR0100");
        let sch = cse::Schematic::load(&path).unwrap();
        assert!(
            sch.symbols
                .iter()
                .any(|s| s.reference() == Some("#PWR0100")),
            "the committed file carries eeschema's spelling"
        );
        assert!(
            !sch.symbols.iter().any(|s| s.reference() == Some("#PWR100")),
            "and not the old one"
        );
    }

    /// A sheet that already holds Konnect's older `#PWR001` and `#PWR002`
    /// counts them as 1 and 2, hands out 3 in the new spelling, and leaves
    /// the older two alone: re-spelling what is already in a file belongs
    /// to `annotate_schematic`, not to placing a symbol.
    #[tokio::test]
    async fn older_spellings_on_the_sheet_are_counted_and_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.kicad_sch");
        let used = vec!["#PWR001".to_string(), "#PWR002".to_string()];
        std::fs::write(&path, sheet_with_power_symbols("mixed", &used)).unwrap();

        let response = add_gnd(&path, 25.4).await;
        assert_eq!(response["reference"], "#PWR03");
        let sch = cse::Schematic::load(&path).unwrap();
        let mut refs: Vec<&str> = sch.symbols.iter().filter_map(|s| s.reference()).collect();
        refs.sort_unstable();
        assert_eq!(refs, ["#PWR001", "#PWR002", "#PWR03"]);
    }

    // ─── #PWR numbered across the hierarchy ────────────────────────────────
    //
    // On the KiCad-saved `annotate_nested_hierarchy` project (see its README):
    // `#PWR01`..`#PWR016` are held across its three files, `bank` is placed
    // twice and `cell` four times, and the pages differ from the walk and from
    // the path strings.

    const NESTED_PRO: &str =
        include_str!("../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro");
    const NESTED_ROOT: &str =
        include_str!("../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch");
    const NESTED_BANK: &str =
        include_str!("../../tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch");
    const NESTED_CELL: &str =
        include_str!("../../tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch");

    /// The instance paths of `cell.kicad_sch` in page order: under `south`
    /// (page 2) `east` (3) and `west` (4), under `north` (page 10) `west` (11)
    /// and `east` (12).
    const CELL_PATHS_BY_PAGE: [&str; 4] = [
        "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff/380650f1-fcab-4acf-8bbe-d7c7771fd834",
        "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff/69a89bb1-464e-4f4e-948b-24cc8540975b",
        "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548/69a89bb1-464e-4f4e-948b-24cc8540975b",
        "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548/380650f1-fcab-4acf-8bbe-d7c7771fd834",
    ];

    /// Lay fixture files out in a fresh directory: the contents are the
    /// KiCad-saved fixture files, nothing is composed here.
    fn lay_out(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in files {
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        dir
    }

    fn nested_project() -> tempfile::TempDir {
        lay_out(&[
            ("nested_pages.kicad_pro", NESTED_PRO),
            ("nested_pages.kicad_sch", NESTED_ROOT),
            ("bank.kicad_sch", NESTED_BANK),
            ("cell.kicad_sch", NESTED_CELL),
        ])
    }

    async fn served_handler() -> crate::mcp::handler::McpHandler {
        crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    /// The placed symbol with `uuid`: its `Reference` property and its
    /// instance records as (path, reference), sorted by path.
    fn property_and_records(path: &std::path::Path, uuid: &str) -> (String, Vec<(String, String)>) {
        let sch = cse::Schematic::load(path).unwrap();
        let symbol = sch.symbols.iter().find(|s| s.uuid == uuid).unwrap();
        let mut records: Vec<(String, String)> = symbol
            .instances()
            .into_iter()
            .map(|i| (i.path.unwrap(), i.reference.unwrap()))
            .collect();
        records.sort();
        (symbol.reference().unwrap().to_string(), records)
    }

    /// The expected records of one symbol: `prefix` numbered `first`,
    /// `first + 1`, ... on `CELL_PATHS_BY_PAGE`, sorted by path.
    fn cell_records(prefix: &str, first: u32) -> Vec<(String, String)> {
        let mut records: Vec<(String, String)> = CELL_PATHS_BY_PAGE
            .iter()
            .zip(first..)
            .map(|(path, number)| (path.to_string(), format!("{prefix}0{number}")))
            .collect();
        records.sort();
        records
    }

    #[tokio::test]
    async fn a_sheet_placed_four_times_is_numbered_across_the_hierarchy_in_page_order() {
        let dir = nested_project();
        let cell = dir.path().join("cell.kicad_sch");
        let placed = super::batch_power_tests::serve(
            &served_handler().await,
            "add_power_symbol",
            &cell,
            json!({"power_net": "+3V3", "x": 25.4, "y": 25.4}),
        )
        .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        // `#PWR01`..`#PWR016` are held, on this sheet and on the others, so the
        // lowest free are 17..20, handed out in page order. The property is
        // the file's first instance in page order, as `property_after` sets it.
        let (property, records) = property_and_records(&cell, placed["uuid"].as_str().unwrap());
        assert_eq!(records, cell_records("#PWR", 17));
        assert_eq!(property, "#PWR017");
        assert_eq!(placed["reference"], json!("#PWR017"), "{placed}");
        // The other two files were read, none was unreadable.
        assert_eq!(
            placed["other_sheets_consulted"].as_array().map(Vec::len),
            Some(2),
            "{placed}"
        );
        assert_eq!(placed["other_sheets_unreadable"], json!([]), "{placed}");
    }

    #[tokio::test]
    async fn a_batch_numbers_each_symbol_after_the_previous_one() {
        let dir = nested_project();
        let cell = dir.path().join("cell.kicad_sch");
        let body = super::batch_power_tests::serve(
            &served_handler().await,
            "batch_add_power_symbol",
            &cell,
            json!({
                "power_net": "+3V3",
                "max_gap": 10,
                "pins": [
                    {"reference": "R6", "pin_number": "1"},
                    {"reference": "R7", "pin_number": "1"},
                ],
            }),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        let groups = body["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 2, "{body}");
        // The first symbol takes 17..20, the second 21..24, each in page order.
        for (group, first) in groups.iter().zip([17, 21]) {
            let uuid = group["symbol"]["uuid"].as_str().unwrap();
            let (property, records) = property_and_records(&cell, uuid);
            assert_eq!(records, cell_records("#PWR", first), "{body}");
            assert_eq!(property, format!("#PWR0{first}"));
        }
        assert_eq!(body["other_sheets_unreadable"], json!([]), "{body}");
    }

    #[tokio::test]
    async fn an_unreadable_sheet_is_named_in_the_reply() {
        // `cell.kicad_sch` is gone: its numbers cannot be seen, and the page
        // order of the hierarchy cannot be loaded.
        let dir = lay_out(&[
            ("nested_pages.kicad_pro", NESTED_PRO),
            ("nested_pages.kicad_sch", NESTED_ROOT),
            ("bank.kicad_sch", NESTED_BANK),
        ]);
        let bank = dir.path().join("bank.kicad_sch");
        let placed = super::batch_power_tests::serve(
            &served_handler().await,
            "add_power_symbol",
            &bank,
            json!({"power_net": "+3V3", "x": 25.4, "y": 25.4}),
        )
        .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        let unreadable: Vec<&str> = placed["other_sheets_unreadable"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|file| file.as_str())
            .collect();
        assert_eq!(unreadable.len(), 1, "{placed}");
        assert!(unreadable[0].ends_with("cell.kicad_sch"), "{placed}");
    }

    #[tokio::test]
    async fn a_sheet_no_project_owns_is_numbered_against_itself() {
        // The root alone, with no project file: nothing proves that it owns
        // the sheets beside it, and `bank.kicad_sch` holds #PWR03. The root
        // holds #PWR01 and #PWR02.
        let dir = lay_out(&[
            ("nested_pages.kicad_sch", NESTED_ROOT),
            ("bank.kicad_sch", NESTED_BANK),
            ("cell.kicad_sch", NESTED_CELL),
        ]);
        let root = dir.path().join("nested_pages.kicad_sch");
        let placed = super::batch_power_tests::serve(
            &served_handler().await,
            "add_power_symbol",
            &root,
            json!({"power_net": "+3V3", "x": 25.4, "y": 25.4}),
        )
        .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        assert_eq!(placed["reference"], json!("#PWR03"), "{placed}");
        assert_eq!(placed["other_sheets_consulted"], json!([]), "{placed}");
    }

    // ─── Each library prefix is its own series (#110) ──────────────────────
    //
    // `stock_reference_prefix_libraries` resolves `power:PWR_FLAG` to KiCad's
    // own definition, whose `Reference` is `#FLG`; nothing here embeds it
    // beforehand. The tests hold its env guard across awaits on purpose; see
    // the note on `sch_components::tests`.

    /// The issue's reproduction, `PWR_FLAG` then `GND` on a fresh sheet,
    /// carried on. The flag takes the library's `#FLG` and its own numbers,
    /// so the first `GND` is still `#PWR01`; the two flags after it continue
    /// from the flag on the sheet, not from the `GND`.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn pwr_flag_takes_the_librarys_flg_in_a_series_of_its_own() {
        let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
        let path = dir.path().join("flags.kicad_sch");
        std::fs::write(&path, sheet_with_power_symbols("flags", &[])).unwrap();

        let mut reported = Vec::new();
        for (power_net, x) in [
            ("PWR_FLAG", 25.4),
            ("GND", 38.1),
            ("PWR_FLAG", 50.8),
            ("PWR_FLAG", 63.5),
            ("GND", 76.2),
        ] {
            let placed = add_power(&path, power_net, x).await;
            reported.push(placed["reference"].as_str().unwrap().to_string());
        }
        assert_eq!(reported, ["#FLG01", "#PWR01", "#FLG02", "#FLG03", "#PWR02"]);
        let placed = |lib_id: &str, designator: &str| {
            (
                lib_id.to_string(),
                designator.to_string(),
                vec![designator.to_string()],
            )
        };
        assert_eq!(
            crate::tools::placed_references(&path),
            vec![
                placed("power:GND", "#PWR01"),
                placed("power:GND", "#PWR02"),
                placed("power:PWR_FLAG", "#FLG01"),
                placed("power:PWR_FLAG", "#FLG02"),
                placed("power:PWR_FLAG", "#FLG03"),
            ]
        );
    }

    /// The nested project as KiCad saved it, laid out beside the stock
    /// `sym-lib-table`.
    fn nested_project_with_stock_libraries(dir: &std::path::Path) {
        for (name, content) in [
            ("nested_pages.kicad_pro", NESTED_PRO),
            ("nested_pages.kicad_sch", NESTED_ROOT),
            ("bank.kicad_sch", NESTED_BANK),
            ("cell.kicad_sch", NESTED_CELL),
        ] {
            std::fs::write(dir.join(name), content).unwrap();
        }
    }

    /// No sheet of the nested project holds a `#FLG`, so its `#PWR01`..
    /// `#PWR016` do not push a flag to 17. A flag on `bank.kicad_sch` takes
    /// `#FLG01` under `south` (page 2) and `#FLG02` under `north` (page 10);
    /// one on `cell.kicad_sch` then reads those from the other file and
    /// takes `#FLG03`..`#FLG06` in page order.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn pwr_flag_is_numbered_across_the_hierarchy_apart_from_pwr() {
        let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
        nested_project_with_stock_libraries(dir.path());
        let handler = served_handler().await;
        let flag = json!({"power_net": "PWR_FLAG", "x": 25.4, "y": 25.4});

        let bank = dir.path().join("bank.kicad_sch");
        let placed =
            super::batch_power_tests::serve(&handler, "add_power_symbol", &bank, flag.clone())
                .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        assert_eq!(placed["reference"], json!("#FLG01"), "{placed}");
        let (property, records) = property_and_records(&bank, placed["uuid"].as_str().unwrap());
        assert_eq!(
            records,
            [
                (
                    "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548"
                        .to_string(),
                    "#FLG02".to_string()
                ),
                (
                    "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff"
                        .to_string(),
                    "#FLG01".to_string()
                ),
            ]
        );
        assert_eq!(property, "#FLG01");

        let cell = dir.path().join("cell.kicad_sch");
        let placed =
            super::batch_power_tests::serve(&handler, "add_power_symbol", &cell, flag).await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        let (property, records) = property_and_records(&cell, placed["uuid"].as_str().unwrap());
        assert_eq!(records, cell_records("#FLG", 3));
        assert_eq!(property, "#FLG03");
        assert_eq!(placed["other_sheets_unreadable"], json!([]), "{placed}");
    }

    /// `batch_add_power_symbol` numbers its flags in the same series: the
    /// first takes `#FLG01`..`#FLG04`, the second `#FLG05`..`#FLG08`.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn a_batch_of_pwr_flags_is_numbered_in_the_flg_series() {
        let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
        nested_project_with_stock_libraries(dir.path());
        let cell = dir.path().join("cell.kicad_sch");
        let body = super::batch_power_tests::serve(
            &served_handler().await,
            "batch_add_power_symbol",
            &cell,
            json!({
                "power_net": "PWR_FLAG",
                "max_gap": 10,
                "pins": [
                    {"reference": "R6", "pin_number": "1"},
                    {"reference": "R7", "pin_number": "1"},
                ],
            }),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        let groups = body["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 2, "{body}");
        for (group, first) in groups.iter().zip([1, 5]) {
            let uuid = group["symbol"]["uuid"].as_str().unwrap();
            let (property, records) = property_and_records(&cell, uuid);
            assert_eq!(records, cell_records("#FLG", first), "{body}");
            assert_eq!(property, format!("#FLG0{first}"));
        }
    }
}

#[cfg(test)]
mod power_on_pin_tests {
    //! `add_power_symbol` with `reference` + `pin_number` (#727), through the
    //! served dispatch. Expected points are KiCad's ERC pin positions and
    //! expected rotations the README's table; see
    //! `tests/fixtures/power_on_pin_kicad10.README.md`.
    use super::*;
    use crate::tools::ServerConfig;

    const SHEET: &str = include_str!("../../tests/fixtures/power_on_pin_kicad10.kicad_sch");
    const DEMO: &str = include_str!("../../tests/fixtures/power_on_off_grid_pin.kicad_sch");

    /// Write `content` where its instance records expect it: the placement
    /// preflight holds them to the file's project name.
    fn sheet(dir: &std::path::Path, name: &str, content: &str) -> std::path::PathBuf {
        let path = dir.join(format!("{name}.kicad_sch"));
        std::fs::write(&path, content).unwrap();
        path
    }

    async fn handler() -> crate::mcp::handler::McpHandler {
        crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    async fn serve(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        serve_tool(handler, "add_power_symbol", path, arguments).await
    }

    use super::batch_power_tests::serve as serve_tool;

    /// The committed symbol the response names: its point and rotation.
    fn committed_at(path: &std::path::Path, placed: &serde_json::Value) -> (f64, f64, f64) {
        let sch = cse::Schematic::load(path).unwrap();
        let symbol = sch
            .symbols
            .iter()
            .find(|s| Some(s.uuid.as_str()) == placed["uuid"].as_str())
            .expect("the placed symbol is in the committed file");
        (symbol.at.x, symbol.at.y, symbol.at.rotation.unwrap_or(0.0))
    }

    #[tokio::test]
    async fn zero_length_keeps_kicads_pin_endpoint_and_the_legacy_facing_away_rotation() {
        let handler = handler().await;
        // (net, reference, pin, KiCad's ERC position, rotation). GND's pin
        // points up into a body below it and +3V3's down into a body above,
        // so a rail on a pin pointing away in direction D turns by D - 270
        // or D - 90.
        let cases = [
            ("GND", "R1", "2", (100.33, 83.82), 0.0),  // pin points down
            ("+3V3", "R1", "1", (100.33, 76.2), 0.0),  // pin points up
            ("GND", "R2", "2", (134.62, 80.01), 90.0), // pin points right
            ("GND", "R2", "1", (127.0, 80.01), 270.0), // pin points left
            ("GND", "R3", "1", (160.02, 83.82), 0.0),  // mirrored: pin 1 below
            ("+3V3", "U1", "8", (137.16, 113.03), 0.0), // unit 3 only
            ("GND", "U1", "4", (137.16, 128.27), 0.0),
            ("+3V3", "U1", "1", (107.95, 120.65), 270.0),
            ("+3V3", "U1", "3", (92.71, 118.11), 90.0),
            ("GND", "U2", "3", (248.92, 120.65), 90.0), // drawn by both body styles
        ];
        for (net, reference, pin, (x, y), rotation) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
            let placed = serve(
                &handler,
                &path,
                json!({"power_net": net, "reference": reference, "pin_number": pin, "stub_length": 0}),
            )
            .await;
            assert_eq!(
                placed["is_error"],
                json!(false),
                "{reference}.{pin}: {placed}"
            );
            assert_eq!(
                (placed["x"].as_f64(), placed["y"].as_f64()),
                (Some(x), Some(y)),
                "{reference}.{pin}: {placed}"
            );
            assert_eq!(
                placed["rotation"].as_f64(),
                Some(rotation),
                "{reference}.{pin}"
            );
            assert_eq!(
                committed_at(&path, &placed),
                (x, y, rotation),
                "{reference}.{pin}"
            );
            assert_eq!(placed["wire"], serde_json::Value::Null, "{placed}");
        }
    }

    #[tokio::test]
    async fn an_explicit_rotation_wins_over_the_pin() {
        let handler = handler().await;
        for (length, x) in [(0.0, 134.62), (5.08, 139.7)] {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
            let placed = serve(
                &handler,
                &path,
                json!({"power_net": "GND", "reference": "R2", "pin_number": "2",
                       "rotation": 180, "stub_length": length}),
            )
            .await;
            assert_eq!(placed["is_error"], json!(false), "{placed}");
            assert_eq!(committed_at(&path, &placed), (x, 80.01, 180.0));
            assert!(placed.get("orientation_reason").is_none(), "{placed}");
            assert_eq!(placed["wire"].is_null(), length == 0.0, "{placed}");
        }
    }

    #[tokio::test]
    async fn coordinates_still_snap_and_default_to_no_rotation() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let placed = serve(
            &handler,
            &path,
            json!({"power_net": "GND", "x": 221.0, "y": 100.0}),
        )
        .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        assert_eq!(committed_at(&path, &placed), (220.98, 100.33, 0.0));
    }

    /// The pin form does not snap: KiCad's hv_converter demo draws C4 off the
    /// 1.27mm grid, and KiCad's netlist joins its pin 2 to GND only if the
    /// symbol lands on the pin's own point. Snapped, it touches nothing.
    #[tokio::test]
    async fn an_off_grid_pin_is_reached_where_it_is() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "HSCConverter4_load", DEMO);
        let placed = serve(
            &handler,
            &path,
            json!({"power_net": "GND", "reference": "C4", "pin_number": "2", "stub_length": 0}),
        )
        .await;
        assert_eq!(placed["is_error"], json!(false), "{placed}");
        assert_eq!(committed_at(&path, &placed), (149.352, 84.328, 90.0));
    }

    #[tokio::test]
    async fn bad_selectors_are_refused_without_writing() {
        let handler = handler().await;
        // (arguments, kind, field or target)
        let cases = [
            (
                json!({"reference": "R1", "pin_number": "1", "x": 100.33, "y": 76.2}),
                "invalid_argument",
                "x",
            ),
            (
                json!({"reference": "R1", "pin_number": "1", "y": 76.2}),
                "invalid_argument",
                "y",
            ),
            (json!({"reference": "R1"}), "invalid_argument", "pin_number"),
            (json!({"pin_number": "1"}), "invalid_argument", "reference"),
            (json!({"x": 100.33}), "invalid_argument", "y"),
            (json!({}), "invalid_argument", "x"),
            (
                json!({"reference": "R99", "pin_number": "1"}),
                "stale_target",
                "R99 pin 1",
            ),
            (
                json!({"reference": "R1", "pin_number": "9"}),
                "stale_target",
                "R1 pin 9",
            ),
        ];
        for (mut arguments, kind, subject) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
            arguments["power_net"] = json!("GND");
            let refused = serve(&handler, &path, arguments.clone()).await;
            assert_eq!(refused["is_error"], json!(true), "{arguments}: {refused}");
            let error = &refused["error"];
            assert_eq!(error["kind"], kind, "{arguments}: {refused}");
            let named = if kind == "invalid_argument" {
                &error["field"]
            } else {
                &error["target"]
            };
            assert_eq!(named, subject, "{arguments}: {refused}");
            // A missing component and a missing pin read differently.
            let reason = match subject {
                "R99 pin 1" => Some("component R99 is not present"),
                "R1 pin 9" => Some("R1 has no pin 9 on placed unit 1"),
                _ => None,
            };
            if let Some(reason) = reason {
                assert_eq!(error["reason"], reason, "{refused}");
            }
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                SHEET,
                "{arguments} wrote"
            );
        }
    }

    /// Called directly, past the schema gate, a malformed half keeps the
    /// helper's own reason instead of being reported as missing.
    #[tokio::test]
    async fn a_malformed_selector_keeps_its_own_reason() {
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let refused = handle_add_power_symbol(
            &json!({
                "schematic": path.display().to_string(),
                "power_net": "GND", "reference": "R1", "pin_number": 1
            }),
            &crate::tools::ToolContext::new(
                ServerConfig::default(),
                std::sync::Arc::new(crate::router::ToolRouter::new()),
            ),
        )
        .await
        .unwrap();
        let Some(crate::mcp::protocol::ToolContent::Text { text }) = refused.content.first() else {
            panic!("expected text content, got {refused:?}");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["field"], "pin_number", "{body}");
        assert_eq!(body["error"]["reason"], "missing or not a string", "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
    }

    /// One `R4` copy loses its library definition, so it may be the one
    /// carrying pin 1. The other copy must not be chosen in its place.
    #[tokio::test]
    async fn a_copy_without_a_definition_is_not_skipped() {
        let handler = handler().await;
        let second = SHEET.find("(at 200.66 120.65").expect("the second R4");
        let lib_id = SHEET[..second]
            .rfind("(lib_id \"Device:R\")")
            .expect("its lib_id");
        let mut content = SHEET.to_string();
        content.replace_range(
            lib_id..lib_id + "(lib_id \"Device:R\")".len(),
            "(lib_id \"Device:R_unembedded\")",
        );
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", &content);
        let refused = serve(
            &handler,
            &path,
            json!({"power_net": "GND", "reference": "R4", "pin_number": "1", "stub_length": 0}),
        )
        .await;
        assert_eq!(refused["error"]["kind"], "stale_target", "{refused}");
        assert_eq!(refused["error"]["target"], "R4 pin 1", "{refused}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
    }

    /// Two placed symbols carry `R4`. Naming its pin 1 is a choice between
    /// them, and KiCad's netlist keeps them as two nets.
    #[tokio::test]
    async fn a_pin_two_symbols_share_is_ambiguous_and_nothing_is_written() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let refused = serve(
            &handler,
            &path,
            json!({"power_net": "GND", "reference": "R4", "pin_number": "1"}),
        )
        .await;
        assert_eq!(refused["is_error"], json!(true), "{refused}");
        let error = &refused["error"];
        assert_eq!(error["kind"], "ambiguous_target", "{refused}");
        assert_eq!(error["target"], "R4 pin 1");
        let candidates: Vec<&str> = error["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap())
            .collect();
        assert_eq!(candidates.len(), 2, "{refused}");
        assert!(candidates[0].ends_with("at (180.34, 116.84)"), "{refused}");
        assert!(candidates[1].ends_with("at (200.66, 116.84)"), "{refused}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
    }

    /// The refusal `add_power_symbol` gives for R4 pin 1, from the wiring
    /// tools (#88): both copies named at KiCad's ERC positions, nothing written.
    fn assert_r4_is_ambiguous(refused: &serde_json::Value, path: &std::path::Path) {
        assert_eq!(refused["is_error"], json!(true), "{refused}");
        let error = &refused["error"];
        assert_eq!(error["kind"], "ambiguous_target", "{refused}");
        assert_eq!(error["target"], "R4 pin 1", "{refused}");
        let candidates = error["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 2, "{refused}");
        for (candidate, at) in candidates
            .iter()
            .zip(["(180.34, 116.84)", "(200.66, 116.84)"])
        {
            let candidate = candidate.as_str().unwrap();
            assert!(candidate.starts_with("unit 1 "), "{refused}");
            assert!(candidate.ends_with(&format!("at {at}")), "{refused}");
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), SHEET);
    }

    #[tokio::test]
    async fn connect_to_net_refuses_a_pin_two_symbols_share() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let refused = serve_tool(
            &handler,
            "connect_to_net",
            &path,
            json!({"reference": "R4", "pin_number": "1", "net": "SIG"}),
        )
        .await;
        assert_r4_is_ambiguous(&refused, &path);
        assert!(
            refused["message"]
                .as_str()
                .unwrap()
                .contains("Give pin_x + pin_y for the one you mean."),
            "{refused}"
        );
    }

    /// Either end of the pair may be the ambiguous one.
    #[tokio::test]
    async fn connect_pins_refuses_a_pin_two_symbols_share_at_either_end() {
        let handler = handler().await;
        for (first, second) in [(("R4", "1"), ("R1", "1")), (("R1", "1"), ("R4", "1"))] {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
            let refused = serve_tool(
                &handler,
                "connect_pins",
                &path,
                json!({"ref1": first.0, "pin1": first.1, "ref2": second.0, "pin2": second.1}),
            )
            .await;
            assert_r4_is_ambiguous(&refused, &path);
        }
    }

    /// A missing component or pin is a `stale_target` too, not free text.
    #[tokio::test]
    async fn the_wiring_tools_refuse_a_missing_pin_as_stale() {
        let handler = handler().await;
        let cases = [
            (
                "connect_to_net",
                json!({"reference": "R99", "pin_number": "1", "net": "SIG"}),
                "R99 pin 1",
                "component R99 is not present",
            ),
            (
                "connect_to_net",
                json!({"reference": "U1", "pin_number": "9", "net": "SIG"}),
                "U1 pin 9",
                "U1 has no pin 9 on placed units 1, 3",
            ),
            (
                "connect_pins",
                json!({"ref1": "R1", "pin1": "1", "ref2": "R99", "pin2": "1"}),
                "R99 pin 1",
                "component R99 is not present",
            ),
            // Two copies of one unit name that unit once.
            (
                "connect_to_net",
                json!({"reference": "R4", "pin_number": "9", "net": "SIG"}),
                "R4 pin 9",
                "R4 has no pin 9 on placed unit 1",
            ),
        ];
        for (tool, arguments, target, reason) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
            let refused = serve_tool(&handler, tool, &path, arguments.clone()).await;
            assert_eq!(
                refused["is_error"],
                json!(true),
                "{tool} {arguments}: {refused}"
            );
            let error = &refused["error"];
            assert_eq!(error["kind"], "stale_target", "{tool}: {refused}");
            assert_eq!(error["target"], target, "{tool}: {refused}");
            assert_eq!(error["reason"], reason, "{tool}: {refused}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                SHEET,
                "{tool} wrote"
            );
        }
    }

    /// One `R4` copy loses its library definition, so it may be the one
    /// carrying pin 1: the wiring tools refuse rather than wire the other.
    #[tokio::test]
    async fn the_wiring_tools_refuse_a_copy_without_a_definition() {
        let handler = handler().await;
        let second = SHEET.find("(at 200.66 120.65").expect("the second R4");
        let lib_id = SHEET[..second]
            .rfind("(lib_id \"Device:R\")")
            .expect("its lib_id");
        let mut content = SHEET.to_string();
        content.replace_range(
            lib_id..lib_id + "(lib_id \"Device:R\")".len(),
            "(lib_id \"Device:R_unembedded\")",
        );
        for (tool, arguments) in [
            (
                "connect_to_net",
                json!({"reference": "R4", "pin_number": "1", "net": "SIG"}),
            ),
            (
                "connect_pins",
                json!({"ref1": "R1", "pin1": "1", "ref2": "R4", "pin2": "1"}),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", &content);
            let refused = serve_tool(&handler, tool, &path, arguments).await;
            assert_eq!(
                refused["error"]["kind"], "stale_target",
                "{tool}: {refused}"
            );
            assert_eq!(
                refused["error"]["reason"],
                "a placed unit of R4 has no embedded library definition",
                "{tool}: {refused}"
            );
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                content,
                "{tool} wrote"
            );
        }
    }

    /// What must still resolve: a pin only the separately placed power unit
    /// carries (U1.8), and a De Morgan pin both body styles draw at one point
    /// (U2.3). Each lands on KiCad's ERC position.
    #[tokio::test]
    async fn the_wiring_tools_still_resolve_a_unit_owned_and_a_de_morgan_pin() {
        let handler = handler().await;
        // The partner is a pin of the same symbol, so the route has a clear path.
        for (reference, pin, at, partner) in [
            ("U1", "8", (137.16, 113.03), "4"),
            ("U2", "3", (248.92, 120.65), "1"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
            let wired = serve_tool(
                &handler,
                "connect_to_net",
                &path,
                json!({"reference": reference, "pin_number": pin, "net": "SIG"}),
            )
            .await;
            assert_eq!(
                wired["is_error"],
                json!(false),
                "{reference}.{pin}: {wired}"
            );
            assert_eq!(
                wired["wire"]["x1"],
                json!(at.0),
                "{reference}.{pin}: {wired}"
            );
            assert_eq!(
                wired["wire"]["y1"],
                json!(at.1),
                "{reference}.{pin}: {wired}"
            );

            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
            let wired = serve_tool(
                &handler,
                "connect_pins",
                &path,
                json!({"ref1": reference, "pin1": pin, "ref2": reference, "pin2": partner}),
            )
            .await;
            assert_eq!(
                wired["is_error"],
                json!(false),
                "{reference}.{pin}: {wired}"
            );
            assert_eq!(wired["connected"]["from"]["x"], json!(at.0), "{wired}");
            assert_eq!(wired["connected"]["from"]["y"], json!(at.1), "{wired}");
        }
    }

    /// In a batch the ambiguous pin is skipped and named, and the rest land,
    /// as an unresolved pin's always have.
    #[tokio::test]
    async fn batch_connect_to_net_skips_a_pin_two_symbols_share() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let result = serve_tool(
            &handler,
            "batch_connect_to_net",
            &path,
            json!({"net_name": "SIG", "pins": [
                {"reference": "R4", "pin_number": "1"},
                {"reference": "R1", "pin_number": "2"}
            ]}),
        )
        .await;
        assert_eq!(result["is_error"], json!(false), "{result}");
        let added = result["added"].as_array().unwrap();
        assert_eq!(added.len(), 1, "{result}");
        assert_eq!(added[0]["reference"], "R1", "{result}");
        let errors = result["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{result}");
        let error = errors[0].as_str().unwrap();
        assert!(
            error.starts_with("R4 pin 1 names more than one placed pin: unit 1 "),
            "{result}"
        );
        assert!(error.contains("(180.34, 116.84)") && error.contains("(200.66, 116.84)"));
        let labels: Vec<(f64, f64)> = copperpour_sexp::schematic::extract_labels(
            &parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap(),
        )
        .iter()
        .filter(|l| l.net == "SIG")
        .map(|l| (l.x, l.y))
        .collect();
        // R1.2 at KiCad's ERC position, and neither R4 copy.
        assert_eq!(labels, vec![(100.33, 83.82)], "{result}");
    }

    #[tokio::test]
    async fn batch_connect_pins_skips_a_pin_two_symbols_share() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path(), "power_on_pin_kicad10", SHEET);
        let result = serve_tool(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [
                {"ref1": "R1", "pin1": "1", "ref2": "R4", "pin2": "1"}
            ]}),
        )
        .await;
        assert_eq!(result["is_error"], json!(true), "{result}");
        assert_eq!(result["connected_count"], 0, "{result}");
        let error = result["errors"][0].as_str().unwrap();
        assert!(
            error.starts_with("R4 pin 1 names more than one placed pin"),
            "{result}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
    }
}

#[cfg(test)]
mod saved_route_power_tests {
    use super::{parse_sexp, RouteGuard};
    use crate::tools::sch_connectivity::schematic_point;

    #[test]
    fn saved_route_uses_effective_power_drivers_at_connected_pins() {
        const FIXTURES: &str = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/power_driver_priority_kicad10"
        );
        for (case, primary) in [
            ("before", "VCC"),
            ("midwire", "GND"),
            ("midwire_junction", "VCC"),
            ("passive_alternate", "GND"),
        ] {
            let path = format!("{FIXTURES}/{case}/ERC_same_name_local_global_power_port.kicad_sch");
            let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
            let guard = RouteGuard::for_saved_pins(&tree, (134.62, 96.52), (160.02, 88.9)).unwrap();
            let rail = guard
                .terminals
                .iter()
                .find(|t| schematic_point(t.at.0, t.at.1) == schematic_point(134.62, 88.9))
                .unwrap();
            assert_eq!(rail.net, format!(" on net {primary}"), "{case}");
        }
    }
}

#[cfg(test)]
mod diagonal_route_join_tests {
    use super::{draw_route, extract_wires, parse_sexp, RouteGuard};

    #[test]
    fn the_route_join_calculation_sees_a_foreign_label_at_the_diagonal_cutoff() {
        let before = include_str!(
            "../../tests/fixtures/label_attachment_kicad10/precision-before/opamp_stage.kicad_sch"
        );
        let tree = parse_sexp(before).unwrap();
        let from = (20.0, 20.0);
        // Public routing still refuses near-axis diagonals. Test the join
        // calculation here, without relaxing that preflight policy.
        for (to, expected) in [
            (
                (120.0377, 20.0007),
                vec!["label REVIEW_BOUNDARY at (64.7193, 20.0005) on net REVIEW_BOUNDARY"],
            ),
            ((120.0377, 20.002), vec![]),
        ] {
            let guard = RouteGuard::new(&tree, from, &[to]).unwrap();
            let candidate = parse_sexp(&draw_route(before, &[from, to])).unwrap();
            assert_eq!(
                guard.foreign_joins_with_wires(&candidate, &extract_wires(&candidate)),
                expected,
                "{to:?}"
            );
        }
    }
}

#[cfg(test)]
mod coincident_route_tests {
    use super::batch_power_tests::serve;
    use super::{extract_wires, json, parse_sexp};
    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;
    use std::path::PathBuf;

    const SHEET: &str =
        include_str!("../../tests/fixtures/pin_contact_kicad10/pin_contact.kicad_sch");

    async fn setup(source: &str) -> (McpHandler, tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pin_contact.kicad_sch");
        std::fs::write(&path, source).unwrap();
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        (handler, dir, path)
    }

    fn assert_blocked(result: &serde_json::Value, operation: &str, reason: &str) {
        assert_eq!(result["is_error"], true, "{result}");
        assert_eq!(result["error"]["kind"], "plan_blocked", "{result}");
        assert_eq!(result["error"]["operation"], operation, "{result}");
        assert_eq!(result["error"]["reasons"], json!([reason]), "{result}");
    }

    async fn batch_legacy_contact(handler: &McpHandler, path: &std::path::Path, touches: bool) {
        let before = std::fs::read(path).unwrap();
        let result = serve(
            handler,
            "batch_connect_pins",
            path,
            json!({"connections": [{"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}]}),
        )
        .await;
        let expected = if touches {
            json!({"is_error": false, "connected_count": 0, "errors": [],
                   "already_connected": [{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}]})
        } else {
            json!({"is_error": true, "connected_count": 0, "already_connected": [],
                   "errors": ["J1.1 -> R1.1: KiCad would read a wire end away from its requested pin"]})
        };
        assert_eq!(result, expected);
        assert!(
            std::fs::read(path).unwrap() == before,
            "batch changed sheet"
        );
    }

    #[tokio::test]
    async fn connect_pins_reports_coincident_tips_without_writing() {
        // KiCad rounds the resistor origin and its local pin coordinate separately.
        // These both move by less than one half-unit, but their sum would move the
        // written wire by a full unit if only route_between checked its length.
        let source = SHEET
            .replacen("(at 59.69 50.8 90)", "(at 59.689951 50.8 90)", 1)
            .replacen("(at 0 3.81 270)", "(at 0 3.810049 270)", 1);
        let (handler, _dir, path) = setup(&source).await;
        let result = serve(
            &handler,
            "connect_pins",
            &path,
            json!({"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}),
        )
        .await;
        assert!(
            std::fs::read(&path).unwrap() == source.as_bytes(),
            "sheet changed"
        );
        assert_eq!(
            result,
            json!({"is_error": false, "already_connected": true, "x": 55.88, "y": 50.8})
        );
        batch_legacy_contact(&handler, &path, true).await;
    }

    #[tokio::test]
    async fn connect_pins_reports_tips_that_touch_after_kicad_truncates_the_angle() {
        let source = SHEET.replacen("(at 59.69 50.8 90)", "(at 59.69 50.8 90.5)", 1);
        let (handler, _dir, path) = setup(&source).await;
        let result = serve(
            &handler,
            "connect_pins",
            &path,
            json!({"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}),
        )
        .await;
        assert!(
            std::fs::read(&path).unwrap() == source.as_bytes(),
            "sheet changed"
        );
        assert_eq!(
            result,
            json!({"is_error": false, "already_connected": true, "x": 55.88, "y": 50.8})
        );
        batch_legacy_contact(&handler, &path, true).await;
    }

    #[tokio::test]
    async fn named_pin_routes_check_sheet_angles_before_reporting_hidden_contact() {
        let source = HIDDEN.replacen("(at 59.69 76.2 90)", "(at 59.69 76.2 45)", 1);
        assert_ne!(source, HIDDEN);
        let (handler, _dir, path) = setup(&source).await;
        let pair = json!({"ref1": "#PWR01", "pin1": "1", "ref2": "R30", "pin2": "1"});
        let reason = "R3 has a saved symbol angle KiCad cannot load";
        let single = serve(&handler, "connect_pins", &path, pair.clone()).await;
        assert_blocked(&single, "connect_pins", reason);
        assert!(single.get("already_connected").is_none(), "{single}");
        let batch = serve(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [pair]}),
        )
        .await;
        assert_eq!(
            batch,
            json!({"is_error": true, "connected_count": 0, "already_connected": [],
                   "errors": [format!("#PWR01.1 -> R30.1: {reason}")]})
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }

    fn repeated_position_route_args(tool: &str) -> serde_json::Value {
        let pair = json!({"ref1": "R20", "pin1": "2", "ref2": "R21", "pin2": "2"});
        if tool == "connect_pins" {
            pair
        } else {
            json!({"connections": [pair]})
        }
    }

    async fn check_repeated_symbol_position(tool: &str, positions: &str) {
        let token = "\n\t\t(at 59.69 50.8 90)";
        assert_eq!(SHEET.matches(token).count(), 1);
        let reason = "R1 has more than one saved position record";
        let input = SHEET.replacen(token, positions, 1);
        let (handler, _dir, path) = setup(&input).await;
        let result = serve(&handler, tool, &path, repeated_position_route_args(tool)).await;
        if tool == "connect_pins" {
            assert_blocked(&result, tool, reason);
        } else {
            assert_eq!(
                result,
                json!({"is_error": true, "connected_count": 0, "already_connected": [],
                       "errors": [format!("R20.2 -> R21.2: {reason}")]}),
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), input);
    }

    const MALFORMED_SECOND: &str = "\n\t\t(at 59.69 50.8 90)\n\t\t(at 124.46 140.97 wrong)";
    const VALID_SECOND: &str = "\n\t\t(at 59.69 50.8 90)\n\t\t(at 124.46 140.97 0)";

    #[tokio::test]
    async fn connect_pins_refuses_a_malformed_second_symbol_position() {
        check_repeated_symbol_position("connect_pins", MALFORMED_SECOND).await;
    }

    #[tokio::test]
    async fn batch_connect_pins_refuses_a_malformed_second_symbol_position() {
        check_repeated_symbol_position("batch_connect_pins", MALFORMED_SECOND).await;
    }

    #[tokio::test]
    async fn connect_pins_refuses_a_valid_second_symbol_position() {
        check_repeated_symbol_position("connect_pins", VALID_SECOND).await;
    }

    #[tokio::test]
    async fn batch_connect_pins_refuses_a_valid_second_symbol_position() {
        check_repeated_symbol_position("batch_connect_pins", VALID_SECOND).await;
    }

    #[tokio::test]
    async fn named_pin_routes_name_the_repeated_position_with_unreadable_coordinates() {
        for tool in ["connect_pins", "batch_connect_pins"] {
            check_repeated_symbol_position(
                tool,
                "\n\t\t(at wrong 50.8 90)\n\t\t(at 124.46 140.97 0)",
            )
            .await;
        }
    }

    #[tokio::test]
    async fn named_pin_routes_draw_on_a_single_position_sheet() {
        for tool in ["connect_pins", "batch_connect_pins"] {
            let (handler, _dir, path) = setup(SHEET).await;
            let result = serve(&handler, tool, &path, repeated_position_route_args(tool)).await;
            assert_eq!(result["is_error"], false, "{tool}: {result}");
            assert_added_wire(&path, (63.5, 143.51), (81.28, 143.51));
        }
    }

    const MISSED_NET_ANCHOR: &str =
        "R1.2: KiCad would read the wire or label anchor away from the pin tip";

    fn fractional_net_anchor_sheet(angle: &str) -> String {
        let position = "\n\t\t(at 59.69 50.8 90)";
        assert_eq!(SHEET.matches(position).count(), 1);
        SHEET.replacen(position, &format!("\n\t\t(at 59.69 50.8 {angle})"), 1)
    }

    #[tokio::test]
    async fn connect_to_net_refuses_a_missed_net_anchor() {
        let source = fractional_net_anchor_sheet("90.5");
        let (handler, _dir, path) = setup(&source).await;
        let tool = "connect_to_net";
        let args = json!({"reference": "R1", "pin_number": "2", "net": "PROBE"});
        let result = serve(&handler, tool, &path, args.clone()).await;
        assert_blocked(&result, tool, MISSED_NET_ANCHOR);
        assert_eq!(
            result["message"],
            format!("connect_to_net did not place a label: {MISSED_NET_ANCHOR}"),
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);

        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(&handler, tool, &path, args).await;
        assert_eq!(result["connected"], "PROBE", "{result}");
        assert_added_wire(&path, (63.5, 50.8), (66.04, 50.8));
    }

    #[tokio::test]
    async fn batch_connect_to_net_refuses_a_missed_net_anchor() {
        let source = fractional_net_anchor_sheet("90.5");
        let (handler, _dir, path) = setup(&source).await;
        let tool = "batch_connect_to_net";
        let args = json!({"pins": [{"reference": "R1", "pin_number": "2"}], "net": "PROBE"});
        let result = serve(&handler, tool, &path, args).await;
        assert_blocked(&result, tool, MISSED_NET_ANCHOR);
        assert_eq!(result["added_count"], 0, "{result}");
        assert_eq!(result["errors"], json!([MISSED_NET_ANCHOR]), "{result}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }

    #[tokio::test]
    async fn batch_connect_to_net_keeps_good_stubs_next_to_a_missed_net_anchor() {
        let source = fractional_net_anchor_sheet("90.5");
        let (handler, _dir, path) = setup(&source).await;
        let result = serve(
            &handler,
            "batch_connect_to_net",
            &path,
            json!({"pins": [{"reference": "R1", "pin_number": "2"},
                            {"reference": "R20", "pin_number": "2"}],
                   "net": "PROBE", "direction": "right", "stub_length": 2.54}),
        )
        .await;
        assert_eq!(result["is_error"], false, "{result}");
        assert!(result.get("error").is_none(), "{result}");
        assert_eq!(result["added_count"], 1, "{result}");
        assert_eq!(result["errors"], json!([MISSED_NET_ANCHOR]), "{result}");
        assert_eq!(result["added"][0]["reference"], "R20", "{result}");
        assert_added_wire(&path, (63.5, 143.51), (66.04, 143.51));
        let tree = parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let anchors: Vec<_> = copperpour_sexp::schematic::extract_labels(&tree)
            .into_iter()
            .filter(|label| label.net == "PROBE")
            .map(|label| (label.x, label.y))
            .collect();
        assert_eq!(anchors, [(66.04, 143.51)]);
    }

    #[tokio::test]
    async fn a_missed_net_anchor_does_not_allow_a_join_to_its_wire() {
        // R1.2 is at (63.5, 50.8) in KiCad. The raw fractional tip falls
        // just above it, on the wire leading to OTHER.
        let (handler, _dir, path) = setup(&fractional_net_anchor_sheet("90.05")).await;
        for (tool, args) in [
            (
                "move_schematic_component",
                json!({"reference": "R20", "x": 67.31, "y": 46.99}),
            ),
            (
                "add_wire",
                json!({"x1": 63.5, "y1": 50.8, "x2": 63.5, "y2": 48.26}),
            ),
            (
                "add_schematic_net_label",
                json!({"net": "OTHER", "x": 63.5, "y": 48.26}),
            ),
        ] {
            let result = serve(&handler, tool, &path, args).await;
            assert_eq!(result["is_error"], false, "{tool}: {result}");
        }
        let before = std::fs::read(&path).unwrap();
        let result = serve(
            &handler,
            "batch_connect_to_net",
            &path,
            json!({"pins": [{"reference": "R1", "pin_number": "2"},
                            {"reference": "R20", "pin_number": "2"}],
                   "net": "PROBE", "direction": "left", "stub_length": 3.81}),
        )
        .await;
        assert_eq!(result["is_error"], true, "{result}");
        assert_eq!(result["added_count"], 0, "{result}");
        assert_eq!(
            result["errors"],
            json!([MISSED_NET_ANCHOR,
                   "R20.2: the left stub would join R1 pin 2 at (63.5, 50.8) on net OTHER, label OTHER at (63.5, 48.26) on net OTHER"]),
            "{result}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[tokio::test]
    async fn retry_places_a_label_when_the_legacy_label_misses_the_pin() {
        let (handler, _dir, path) = setup(SHEET).await;
        // Keep the old label at the 90.05-degree tip, but the symbol is now at 90.
        let result = serve(
            &handler,
            "connect_to_net",
            &path,
            json!({"pin_x": 63.499999, "pin_y": 50.796675, "net": "PROBE", "stub_length": 0}),
        )
        .await;
        assert_eq!(result["is_error"], false, "{result}");
        let request = json!({"pins": [{"reference": "R1", "pin_number": "2"}], "net": "PROBE"});
        let result = serve(&handler, "batch_connect_to_net", &path, request.clone()).await;
        assert_eq!(result["is_error"], false, "{result}");
        assert!(result["added"][0].get("deduplicated").is_none(), "{result}");
        let saved = std::fs::read_to_string(&path).unwrap();
        let mut anchors: Vec<_> =
            copperpour_sexp::schematic::extract_labels(&parse_sexp(&saved).unwrap())
                .into_iter()
                .filter(|label| label.net == "PROBE")
                .map(|label| (label.x, label.y))
                .collect();
        anchors.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(anchors, [(63.499999, 50.796675), (63.5, 50.8)]);

        let result = serve(&handler, "batch_connect_to_net", &path, request).await;
        assert_eq!(result["added"][0]["deduplicated"], true, "{result}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    }

    #[tokio::test]
    async fn retry_places_a_wire_when_the_legacy_stub_misses_the_pin() {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(
            &handler,
            "connect_to_net",
            &path,
            json!({"pin_x": 63.499999, "pin_y": 50.796675, "net": "PROBE",
                   "direction": "right", "stub_length": 2.54}),
        )
        .await;
        assert_eq!(result["is_error"], false, "{result}");
        let before = extract_wires(&parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap());
        let args = json!({"pins": [{"reference": "R1", "pin_number": "2"}], "net": "PROBE",
                          "direction": "right", "stub_length": 2.54});
        let result = serve(&handler, "batch_connect_to_net", &path, args.clone()).await;
        assert_eq!(result["is_error"], false, "{result}");
        let saved = std::fs::read_to_string(&path).unwrap();
        let after = extract_wires(&parse_sexp(&saved).unwrap());
        let new: Vec<_> = after
            .iter()
            .filter(|wire| !before.iter().any(|old| old.uuid == wire.uuid))
            .map(|wire| ((wire.x1, wire.y1), (wire.x2, wire.y2)))
            .collect();
        assert_eq!(new, [((63.5, 50.8), (66.04, 50.8))], "{result}");

        let result = serve(&handler, "batch_connect_to_net", &path, args).await;
        assert_eq!(result["added"][0]["deduplicated"], true, "{result}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    }

    #[tokio::test]
    async fn connect_pins_refuses_a_nonzero_wire_that_would_miss_a_pin() {
        let source = SHEET
            .replacen("(at 59.69 50.8 90)", "(at 59.690151 50.8 90)", 1)
            .replacen("(at 0 3.81 270)", "(at 0 3.810049 270)", 1);
        // KiCad puts R1.1 at 55.8802; the raw wire would end at 55.8801.
        let (handler, _dir, path) = setup(&source).await;
        let result = serve(
            &handler,
            "connect_pins",
            &path,
            json!({"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}),
        )
        .await;
        assert!(
            std::fs::read(&path).unwrap() == source.as_bytes(),
            "sheet changed"
        );
        assert_blocked(
            &result,
            "connect_pins",
            "KiCad would read a wire end away from its requested pin",
        );
        batch_legacy_contact(&handler, &path, false).await;
    }

    #[tokio::test]
    async fn connect_pins_refuses_a_pin_from_an_inactive_body_style() {
        let source = SHEET.replacen(
            "(symbol \"R_1_1\"",
            "(symbol \"R_1_2\"\n\
             (pin passive line (at 0 -3.81 90) (length 1.27)\n\
             (name \"\" (effects (font (size 1.27 1.27))))\n\
             (number \"99\" (effects (font (size 1.27 1.27))))))\n\
             (symbol \"R_1_1\"",
            1,
        );
        assert_ne!(source, SHEET);
        let (handler, _dir, path) = setup(&source).await;
        let pair = json!({"ref1": "R20", "pin1": "99", "ref2": "R21", "pin2": "2"});
        let result = serve(&handler, "connect_pins", &path, pair.clone()).await;
        assert!(
            std::fs::read(&path).unwrap() == source.as_bytes(),
            "sheet changed"
        );
        assert_blocked(
            &result,
            "connect_pins",
            "the requested pin position is not verified in its placed body style",
        );
        let batch = serve(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [pair]}),
        )
        .await;
        assert_eq!(
            batch,
            json!({
                "is_error": true,
                "connected_count": 0,
                "already_connected": [],
                "errors": [
                    "R20.99 -> R21.2: the requested pin position is not verified in its placed body style"
                ]
            })
        );
        assert_eq!(std::fs::read(&path).unwrap(), source.as_bytes());
    }

    const HIDDEN: &str = include_str!("../../tests/fixtures/hidden_pin_contact_kicad10.kicad_sch");
    const VISIBLE: &str =
        include_str!("../../tests/fixtures/visible_pin_contact_kicad10.kicad_sch");
    const ALTERNATE: &str =
        include_str!("../../tests/fixtures/alternate_pin_contact_kicad10.kicad_sch");
    const UNPROVEN_CONTACT: &str = "the pin tips coincide, but contact cannot be confirmed \
                                    for an electrically unconnected or unresolved pin";

    async fn assert_contact(source: &str, from: &str, to: &str, x: f64, y: f64) {
        let (handler, _dir, path) = setup(source).await;
        assert_contact_at(&handler, &path, source, from, to, (x, y)).await;
    }

    async fn assert_contact_at(
        handler: &McpHandler,
        path: &std::path::Path,
        source: &str,
        from: &str,
        to: &str,
        (x, y): (f64, f64),
    ) {
        let pair = json!({"ref1": from, "pin1": "1", "ref2": to, "pin2": "1"});
        let single = serve(handler, "connect_pins", path, pair.clone()).await;
        assert_eq!(
            single,
            json!({"is_error": false, "already_connected": true, "x": x, "y": y})
        );
        assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());

        let batch = serve(
            handler,
            "batch_connect_pins",
            path,
            json!({"connections": [pair]}),
        )
        .await;
        assert_eq!(
            batch,
            json!({
                "is_error": false,
                "connected_count": 0,
                "already_connected": [{"pair": format!("{from}.1 -> {to}.1"), "x": x, "y": y}],
                "errors": []
            })
        );
        assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());
    }

    #[tokio::test]
    async fn reports_hidden_power_pin_contact_without_writing() {
        assert_contact(HIDDEN, "#PWR01", "R30", 124.46, 137.16).await;
    }

    #[tokio::test]
    async fn reports_visible_power_pin_contact_without_writing() {
        assert_contact(VISIBLE, "#PWR01", "R30", 124.46, 137.16).await;
    }

    #[tokio::test]
    async fn reports_hidden_passive_pin_contact_without_writing() {
        assert_contact(HIDDEN, "R2", "R1", 55.88, 50.8).await;
    }

    async fn assert_contact_refusal(source: &str, a: (&str, &str), b: (&str, &str)) {
        let (handler, _dir, path) = setup(source).await;
        assert_contact_refusal_at(&handler, &path, source, a, b).await;
    }

    async fn assert_contact_refusal_at(
        handler: &McpHandler,
        path: &std::path::Path,
        source: &str,
        a: (&str, &str),
        b: (&str, &str),
    ) {
        for ((from, pin1), (to, pin2)) in [(a, b), (b, a)] {
            let pair = json!({"ref1": from, "pin1": pin1, "ref2": to, "pin2": pin2});
            let single = serve(handler, "connect_pins", path, pair.clone()).await;
            assert_blocked(&single, "connect_pins", UNPROVEN_CONTACT);
            assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());

            let batch = serve(
                handler,
                "batch_connect_pins",
                path,
                json!({"connections": [pair]}),
            )
            .await;
            assert_eq!(
                batch,
                json!({
                    "is_error": true,
                    "connected_count": 0,
                    "already_connected": [],
                    "errors": [format!("{from}.{pin1} -> {to}.{pin2}: {UNPROVEN_CONTACT}")]
                })
            );
            assert_eq!(std::fs::read(path).unwrap(), source.as_bytes());
        }
    }

    #[tokio::test]
    async fn refuses_contact_with_a_no_connect_pin() {
        assert_contact_refusal(HIDDEN, ("R3", "1"), ("R4", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_with_an_unconnected_pin() {
        // Keep the existing fail-closed check for this noncanonical type.
        let source = HIDDEN.replacen("(pin no_connect line", "(pin unconnected line", 1);
        assert_contact_refusal(&source, ("R3", "1"), ("R4", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_with_a_selected_no_connect_alternate() {
        assert_contact_refusal(ALTERNATE, ("U1", "16"), ("R1", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_with_a_selected_legacy_unconnected_alternate() {
        // KiCad normalizes the old spelling when resaving this definition.
        let source = ALTERNATE.replacen(
            "(alternate \"NC\" no_connect line)",
            "(alternate \"NC\" unconnected line)",
            1,
        );
        assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_for_an_unresolved_pin_number() {
        let (handler, _dir, path) = setup(HIDDEN).await;
        let pair = json!({"ref1": "#PWR01", "pin1": "1", "ref2": "R30", "pin2": "99"});
        let single = serve(&handler, "connect_pins", &path, pair.clone()).await;
        assert_eq!(single["is_error"], true, "{single}");
        assert_eq!(
            single["error"],
            json!({
                "kind": "stale_target",
                "target": "R30 pin 99",
                "reason": "R30 has no pin 99 on placed unit 1",
            }),
        );
        assert_eq!(std::fs::read(&path).unwrap(), HIDDEN.as_bytes());
        let batch = serve(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [pair]}),
        )
        .await;
        assert_eq!(
            batch,
            json!({
                "is_error": true,
                "connected_count": 0,
                "already_connected": [],
                "errors": ["R30 pin 99: R30 has no pin 99 on placed unit 1"]
            })
        );
        assert_eq!(std::fs::read(&path).unwrap(), HIDDEN.as_bytes());
    }

    #[tokio::test]
    async fn refuses_contact_when_the_placement_has_two_positions() {
        let source = HIDDEN.replacen(
            "(at 124.46 137.16 0)",
            "(at 124.46 137.16 0)\n\t\t(at 127 137.16 0)",
            1,
        );
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_the_library_pin_has_two_positions() {
        let source = HIDDEN.replacen("(at 0 0 270)", "(at 0 0 270)\n\t\t\t\t\t(at 2.54 0 270)", 1);
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_placed_symbol_has_an_invalid_orientation() {
        // KiCad cannot save a symbol with this angle. Only change the target's
        // angle in a copy of its saved fixture; GND still has a zero pin offset.
        let source = HIDDEN.replacen("(at 124.46 137.16 0)", "(at 124.46 137.16 45)", 1);
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_saved_orientation_is_not_numeric() {
        for replacement in ["(at 124.46 137.16)", "(at 124.46 137.16 bogus)"] {
            let source = HIDDEN.replacen("(at 124.46 137.16 0)", replacement, 1);
            assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
        }
    }

    async fn setup_reused_contact(
        swap_resistor_references: bool,
    ) -> (McpHandler, tempfile::TempDir, PathBuf, String) {
        let root = "11111111-1111-4111-8111-111111111111";
        let source = VISIBLE
            .replace(
                "(project \"visible_pin_contact_kicad10\"",
                "(project \"reuse\"",
            )
            .replacen(
                "(uuid \"4be0b2af-bd2b-4f96-9495-a33ac608abb9\")",
                "(uuid \"44444444-4444-4444-8444-444444444444\")",
                1,
            );
        let source = [("#PWR01", "#PWR02"), ("R30", "R31")].into_iter().fold(
            source,
            |source, (first, second)| {
                let fields = |reference| {
                    format!(
                        "\n\t\t\t\t\t(reference \"{reference}\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)"
                    )
                };
                let path = |sheet, reference| {
                    format!("\t\t\t\t(path \"/{root}/{sheet}\"{}", fields(reference))
                };
                let (on_a, on_b) = if swap_resistor_references && first == "R30" {
                    (second, first)
                } else {
                    (first, second)
                };
                let changed = source.replacen(
                    &format!(
                        "\t\t\t\t(path \"/4be0b2af-bd2b-4f96-9495-a33ac608abb9\"{}",
                        fields(first)
                    ),
                    &format!(
                        "{}\n{}",
                        path("22222222-2222-4222-8222-222222222222", on_a),
                        path("33333333-3333-4333-8333-333333333333", on_b)
                    ),
                    1,
                );
                assert_ne!(changed, source);
                changed
            },
        );
        let (handler, dir, path) = setup(&source).await;
        let sheets = [
            "22222222-2222-4222-8222-222222222222",
            "33333333-3333-4333-8333-333333333333",
        ]
        .map(|uuid| {
            format!(
                "(sheet (at 50.8 50.8) (size 25.4 12.7) (uuid \"{uuid}\") \
                     (property \"Sheetfile\" \"pin_contact.kicad_sch\" (at 50.8 50.8 0)))"
            )
        });
        std::fs::write(dir.path().join("reuse.kicad_pro"), "{}").unwrap();
        std::fs::write(
            dir.path().join("reuse.kicad_sch"),
            format!(
                "(kicad_sch (version 20260306) (uuid \"{root}\") (lib_symbols) {} {})",
                sheets[0], sheets[1]
            ),
        )
        .unwrap();
        (handler, dir, path, source)
    }

    #[tokio::test]
    async fn reports_contact_on_a_reused_sheet_with_different_references() {
        let (handler, _dir, path, source) = setup_reused_contact(false).await;
        assert_contact_at(&handler, &path, &source, "#PWR01", "R30", (124.46, 137.16)).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_references_only_match_on_different_sheet_paths() {
        let (handler, _dir, path, source) = setup_reused_contact(true).await;
        assert_contact_refusal_at(&handler, &path, &source, ("#PWR01", "1"), ("R30", "1")).await;
    }

    fn with_foreign_reference(value: &str, unit: u32) -> String {
        let source = VISIBLE.replacen(
            "(reference \"R30\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)\n\t\t\t)",
            &format!(
                "(reference \"R30\")\n\t\t\t\t\t(unit 1)\n\t\t\t\t)\n\t\t\t)\n\
                 \t\t\t(project \"another_project\"\n\
                 \t\t\t\t(path \"/dab0b233-ece6-4f85-a589-8d8164617309\"\n\
                 \t\t\t\t\t{value}\n\t\t\t\t\t(unit {unit})\n\t\t\t\t)\n\t\t\t)"
            ),
            1,
        );
        assert_ne!(source, VISIBLE);
        source
    }

    #[tokio::test]
    async fn reports_contact_with_a_different_reference_in_another_project() {
        let source = with_foreign_reference("(reference \"R99\")", 1);
        assert_contact(&source, "#PWR01", "R30", 124.46, 137.16).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_only_another_project_matches_the_reference() {
        let source = with_foreign_reference("(reference \"R30\")", 1).replacen(
            "(reference \"R30\")",
            "(reference \"R99\")",
            1,
        );
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_a_saved_path_has_conflicting_references() {
        let source = with_foreign_reference("(reference \"R99\")", 1).replacen(
            "/dab0b233-ece6-4f85-a589-8d8164617309",
            "/4be0b2af-bd2b-4f96-9495-a33ac608abb9",
            1,
        );
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_a_path_alias_hides_a_conflicting_reference() {
        for alias in [
            "//4be0b2af-bd2b-4f96-9495-a33ac608abb9",
            "/4BE0B2AF-BD2B-4F96-9495-A33AC608ABB9",
        ] {
            let source = with_foreign_reference("(reference \"R99\")", 1).replacen(
                "/dab0b233-ece6-4f85-a589-8d8164617309",
                alias,
                1,
            );
            assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
        }
    }

    #[tokio::test]
    async fn refuses_contact_when_saved_instance_unit_disagrees() {
        let source = with_foreign_reference("(reference \"R99\")", 2);
        assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_no_saved_instance_reference_matches() {
        let source = HIDDEN.replacen("(reference \"R1\")", "(reference \"R99\")", 1);
        assert_contact_refusal(&source, ("R1", "1"), ("R2", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_a_saved_instance_repeats_identity_fields() {
        for replacement in [
            "(reference \"R1\") (reference \"R99\")\n\t\t\t\t\t(unit 1)",
            "(reference \"R1\")\n\t\t\t\t\t(unit 1) (unit 2)",
        ] {
            let source = HIDDEN.replacen("(reference \"R1\")\n\t\t\t\t\t(unit 1)", replacement, 1);
            assert_contact_refusal(&source, ("R1", "1"), ("R2", "1")).await;
        }
    }

    #[tokio::test]
    async fn refuses_contact_when_a_saved_instance_omits_an_identity_field() {
        for replacement in ["(reference \"R1\")", "(unit 1)"] {
            let source = HIDDEN.replacen("(reference \"R1\")\n\t\t\t\t\t(unit 1)", replacement, 1);
            assert_contact_refusal(&source, ("R1", "1"), ("R2", "1")).await;
        }
    }

    #[tokio::test]
    async fn refuses_contact_when_a_saved_instance_has_no_reference_value() {
        for replacement in ["(reference)", "(reference \"\")"] {
            let source = with_foreign_reference(replacement, 1);
            assert_contact_refusal(&source, ("#PWR01", "1"), ("R30", "1")).await;
        }
    }

    #[tokio::test]
    async fn refuses_contact_when_selected_alternate_has_two_definitions() {
        let source = ALTERNATE.replacen(
            "(alternate \"NC\" no_connect line)",
            "(alternate \"NC\" input line)\n\t\t\t\t\t(alternate \"NC\" no_connect line)",
            1,
        );
        assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_a_placed_pin_repeats_its_alternate_selection() {
        let source = ALTERNATE.replacen(
            "(alternate \"NC\")",
            "(alternate \"VPP\") (alternate \"NC\")",
            1,
        );
        assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
    }

    #[tokio::test]
    async fn refuses_contact_when_a_placed_pin_has_no_alternate_name() {
        let source = ALTERNATE.replacen("(alternate \"NC\")", "(alternate)", 1);
        assert_contact_refusal(&source, ("U1", "16"), ("R1", "1")).await;
    }

    #[tokio::test]
    async fn keeps_hidden_contact_when_another_touching_pair_is_refused() {
        let (handler, _dir, path) = setup(HIDDEN).await;
        let result = serve(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [
                {"ref1": "R1", "pin1": "1", "ref2": "R2", "pin2": "1"},
                {"ref1": "R3", "pin1": "1", "ref2": "R4", "pin2": "1"}
            ]}),
        )
        .await;
        assert_eq!(
            result,
            json!({
                "is_error": false,
                "connected_count": 0,
                "already_connected": [{"pair": "R1.1 -> R2.1", "x": 55.88, "y": 50.8}],
                "errors": [format!("R3.1 -> R4.1: {UNPROVEN_CONTACT}")]
            })
        );
        assert_eq!(std::fs::read(&path).unwrap(), HIDDEN.as_bytes());
    }

    #[tokio::test]
    async fn coordinate_route_refuses_endpoints_that_kicad_reads_as_one_point() {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(
            &handler,
            "add_schematic_connection",
            &path,
            json!({"x1": 40.0, "y1": 25.0, "x2": 40.000049, "y2": 25.000049}),
        )
        .await;
        assert!(
            std::fs::read(&path).unwrap() == SHEET.as_bytes(),
            "sheet changed"
        );
        assert_blocked(
            &result,
            "add_schematic_connection",
            "KiCad would read a zero-length wire segment",
        );
    }

    #[tokio::test]
    async fn coordinate_route_refuses_a_bend_with_a_collapsed_leg() {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(
            &handler,
            "add_schematic_connection",
            &path,
            json!({"x1": 160000.0, "y1": 25.0, "x2": 160001.0, "y2": 26.0}),
        )
        .await;
        assert!(
            std::fs::read(&path).unwrap() == SHEET.as_bytes(),
            "sheet changed"
        );
        assert_blocked(
            &result,
            "add_schematic_connection",
            "KiCad would read a zero-length wire segment",
        );
    }

    #[tokio::test]
    async fn coordinate_route_draws_a_short_nonzero_wire() {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(
            &handler,
            "add_schematic_connection",
            &path,
            json!({"x1": 40.0, "y1": 25.0, "x2": 40.000051, "y2": 25.0}),
        )
        .await;
        assert_eq!(result["is_error"], false, "{result}");
        assert_eq!(result["path"], json!([[40.0, 25.0], [40.000051, 25.0]]));
        assert_added_wire(&path, (40.0, 25.0), (40.000051, 25.0));
    }

    fn assert_added_wire(path: &std::path::Path, from: (f64, f64), to: (f64, f64)) {
        let before = extract_wires(&parse_sexp(SHEET).unwrap());
        let after = std::fs::read_to_string(path).unwrap();
        let wires = extract_wires(&parse_sexp(&after).unwrap());
        assert_eq!(wires.len(), before.len() + 1);
        let added = wires
            .iter()
            .find(|wire| !before.iter().any(|old| old.uuid == wire.uuid))
            .unwrap();
        assert_eq!(((added.x1, added.y1), (added.x2, added.y2)), (from, to));
    }

    #[tokio::test]
    async fn batch_connect_pins_reports_coincident_pairs_without_writing() {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [
                {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"}
            ]}),
        )
        .await;
        assert!(
            std::fs::read(&path).unwrap() == SHEET.as_bytes(),
            "sheet changed"
        );
        assert_eq!(
            result,
            json!({
                "is_error": false,
                "connected_count": 0,
                "already_connected": [{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}],
                "errors": []
            })
        );
    }

    #[tokio::test]
    async fn batch_connect_pins_keeps_contact_success_when_another_pair_fails() {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [
                {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"},
                {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "99"}
            ]}),
        )
        .await;
        assert!(
            std::fs::read(&path).unwrap() == SHEET.as_bytes(),
            "sheet changed"
        );
        assert_eq!(result["is_error"], false, "{result}");
        assert_eq!(result["connected_count"], 0, "{result}");
        assert_eq!(
            result["already_connected"],
            json!([{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}]),
            "{result}"
        );
        assert_eq!(result["errors"].as_array().unwrap().len(), 1, "{result}");
        assert!(result["errors"][0].as_str().unwrap().contains("pin 99"));
    }

    #[tokio::test]
    async fn batch_connect_pins_still_draws_valid_routes_next_to_coincident_pairs() {
        let (handler, _dir, path) = setup(SHEET).await;
        let result = serve(
            &handler,
            "batch_connect_pins",
            &path,
            json!({"connections": [
                {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"},
                {"ref1": "R20", "pin1": "2", "ref2": "R21", "pin2": "2"}
            ]}),
        )
        .await;
        assert_eq!(result["is_error"], false, "{result}");
        assert_eq!(result["connected_count"], 1, "{result}");
        assert_eq!(
            result["already_connected"],
            json!([{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}]),
            "{result}"
        );
        assert_eq!(result["errors"], json!([]), "{result}");
        assert_added_wire(&path, (63.5, 143.51), (81.28, 143.51));
    }
}

#[cfg(test)]
#[path = "power_orientation_tests.rs"]
mod power_orientation_tests;

#[cfg(test)]
#[path = "wire_stroke_tests.rs"]
mod wire_stroke_tests;

#[cfg(test)]
mod no_connect_carry_tests {
    use super::*;

    const CARRY: &str = include_str!("../../tests/fixtures/no_connect_carry_kicad10.kicad_sch");

    /// The marker on `R2` pin 1, as KiCad wrote it into the fixture.
    const R2_MARKER: &str = "1a251b9a-30be-43fa-bf5f-04706ed82788";

    fn tree(content: &str) -> copperpour_sexp::SexpNode {
        parse_sexp(content).expect("the fixture parses")
    }

    /// The fixture with `reference`'s placed symbol block cut out, standing in
    /// for a mutation that removes the pin a marker protects.
    fn without_symbol(reference: &str) -> String {
        let blocks = crate::tools::find_all_symbol_instance_blocks(CARRY, reference);
        assert_eq!(blocks.len(), 1, "the fixture places {reference} once");
        let (start, end) = blocks[0];
        format!("{}{}", &CARRY[..start], &CARRY[end..])
    }

    fn with_only_marker(uuid: &str) -> String {
        let mut content = CARRY.to_owned();
        let mut ranges = find_block_starts(CARRY, "no_connect")
            .into_iter()
            .filter_map(|start| find_balanced_block(CARRY, start))
            .filter(|&(start, end)| !CARRY[start..end].contains(uuid))
            .collect::<Vec<_>>();
        ranges.sort_by_key(|&(start, _)| std::cmp::Reverse(start));
        for (start, end) in ranges {
            content.replace_range(start..end, "");
        }
        content
    }

    #[test]
    fn a_sheet_no_placement_change_touched_carries_nothing() {
        let carries = plan_no_connect_carry(&tree(CARRY), &tree(CARRY)).expect("nothing refuses");
        assert!(carries.is_empty(), "{carries:?}");
    }

    #[test]
    fn replacement_matches_a_moved_pin_by_uuid_unit_and_number() {
        let before = with_only_marker(R2_MARKER);
        let after = before.replacen("(at 0 3.81 270)", "(at -3.81 0 0)", 1);
        assert_ne!(after, before);

        let placement_error = plan_no_connect_carry(&tree(&before), &tree(&after))
            .expect_err("ordinary placement identity includes unchanged local geometry");
        let NoConnectCarryError::Unmappable { .. } = placement_error else {
            panic!("expected an unmappable placement refusal: {placement_error:?}");
        };

        let carries = plan_no_connect_carry_for_replacement(&tree(&before), &tree(&after))
            .expect("replacement preserves the one symbol/unit/pin-number identity");
        let carry = carries
            .iter()
            .find(|carry| carry.uuid == R2_MARKER)
            .expect("R2's marker follows pin 1");
        assert_eq!(carry.from, (158.75, 156.21));
        assert_eq!(carry.to, (154.94, 160.02));
    }

    #[test]
    fn replacement_refuses_a_renumbered_protected_pin() {
        let before = with_only_marker(R2_MARKER);
        let after = before.replacen("(number \"1\"", "(number \"3\"", 1);
        assert_ne!(after, before);
        let error = plan_no_connect_carry_for_replacement(&tree(&before), &tree(&after))
            .expect_err("pin 1 has no one-to-one arrival after renumbering");
        let NoConnectCarryError::Unmappable { reason } = error else {
            panic!("expected an unmappable replacement refusal: {error:?}");
        };
        assert!(reason.contains(R2_MARKER), "{reason}");
        assert!(reason.contains("0 matching pins"), "{reason}");
    }

    #[test]
    fn replacement_refuses_a_duplicated_protected_pin_number() {
        let before = with_only_marker(R2_MARKER);
        let (start, end) = find_block_starts(&before, "pin")
            .into_iter()
            .find_map(|start| find_balanced_block(&before, start))
            .expect("the fixture embeds a pin block");
        let duplicate = before[start..end].to_owned();
        let mut after = before.clone();
        after.insert_str(end, &duplicate);

        let error = plan_no_connect_carry_for_replacement(&tree(&before), &tree(&after))
            .expect_err("two arrivals for one protected pin are ambiguous");
        let NoConnectCarryError::Unmappable { reason } = error else {
            panic!("expected an unmappable replacement refusal: {error:?}");
        };
        assert!(reason.contains(R2_MARKER), "{reason}");
        assert!(reason.contains("2 matching pins"), "{reason}");
    }

    #[test]
    fn a_marker_whose_pin_left_the_result_refuses_rather_than_orphaning_it() {
        let after = without_symbol("R2");
        let error = plan_no_connect_carry(&tree(CARRY), &tree(&after))
            .expect_err("R2 pin 1 is gone, so its marker cannot be followed");
        let NoConnectCarryError::Unmappable { reason } = error else {
            panic!("expected an unmappable refusal, got {error:?}");
        };
        assert!(reason.contains(R2_MARKER), "{reason}");
        assert!(reason.contains("0 matching pins"), "{reason}");
    }

    #[test]
    fn unresolved_library_geometry_refuses_rather_than_reading_absence_as_no_pin() {
        // Cutting lib_symbols leaves every placed symbol without pin geometry,
        // which is stale state rather than evidence no pin is under a marker.
        let (start, end) = find_block_starts(CARRY, "lib_symbols")
            .first()
            .and_then(|&start| find_balanced_block(CARRY, start))
            .expect("the fixture carries lib_symbols");
        let stripped = format!("{}{}", &CARRY[..start], &CARRY[end..]);
        let error = plan_no_connect_carry(&tree(&stripped), &tree(&stripped))
            .expect_err("pins that do not resolve cannot answer for a marker");
        let NoConnectCarryError::Unmappable { reason } = error else {
            panic!("expected an unmappable refusal, got {error:?}");
        };
        assert!(
            reason.contains("unresolved library pin geometry"),
            "{reason}"
        );
    }

    #[test]
    fn a_marker_with_no_uuid_refuses_rather_than_being_left_behind() {
        let anchor = format!("\t\t(uuid \"{R2_MARKER}\")\n");
        assert_eq!(CARRY.matches(anchor.as_str()).count(), 1);
        let anonymous = CARRY.replace(anchor.as_str(), "");
        let error = plan_no_connect_carry(&tree(&anonymous), &tree(&anonymous))
            .expect_err("a marker with no UUID cannot be identified to move");
        let NoConnectCarryError::Unmappable { reason } = error else {
            panic!("expected an unmappable refusal, got {error:?}");
        };
        assert!(reason.contains("has no UUID"), "{reason}");
    }
}

#[cfg(test)]
mod no_connect_delete_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    /// Tab-indented, multi-line no-connects — the shape eeschema and this
    /// crate's own writer both produce. The old literal-string search looked
    /// for `(no_connect (at X Y)` on one line, which no real file contains.
    fn schematic_with_two_no_connects() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nc.kicad_sch");
        std::fs::write(
            &path,
            "(kicad_sch
	(version 20250610)
	(generator \"eeschema\")
	(uuid \"root\")
	(paper \"A4\")
	(no_connect
		(at 127 63.5)
		(uuid \"nc-1\")
	)
	(no_connect
		(at 140 70)
		(uuid \"nc-2\")
	)
)
",
        )
        .unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn delete_no_connect_removes_a_multiline_block() {
        let (_d, path) = schematic_with_two_no_connects();
        let result = handle_delete_no_connect(
            &json!({ "schematic": path.display().to_string(), "x": 127.0, "y": 63.5 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            !after.contains("nc-1"),
            "the targeted no-connect is still on disk: {after}"
        );
        assert!(after.contains("nc-2"), "deleted the wrong block: {after}");
        assert!(
            copperpour_sexp::parse_sexp(&after).is_ok(),
            "file no longer parses: {after}"
        );
    }

    #[tokio::test]
    async fn deleting_a_missing_no_connect_reports_an_error() {
        let (_d, path) = schematic_with_two_no_connects();
        let before = std::fs::read_to_string(&path).unwrap();
        let result = handle_delete_no_connect(
            &json!({ "schematic": path.display().to_string(), "x": 999.0, "y": 999.0 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "a miss must not report success");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            before,
            "a failed delete must leave the file byte-identical"
        );
    }

    /// The batch variant used to count `.is_ok()` on a handler that returns
    /// `Ok(CallToolResult::error(..))` for a miss, so it reported a deletion
    /// for every position whether or not anything was removed.
    #[tokio::test]
    async fn batch_delete_counts_only_what_it_removed() {
        let (_d, path) = schematic_with_two_no_connects();
        let result = handle_batch_delete_no_connect(
            &json!({
                "schematic": path.display().to_string(),
                "positions": [ { "x": 127.0, "y": 63.5 }, { "x": 999.0, "y": 999.0 } ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["deleted"], 1, "only one position exists: {body}");
        assert_eq!(
            body["errors"].as_array().map(|e| e.len()),
            Some(1),
            "the missing position must be reported: {body}"
        );

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains("nc-1"));
        assert!(after.contains("nc-2"));
    }
}

#[cfg(test)]
mod batch_no_connect_tests {
    use super::tools;
    use crate::tools::ToolContext;
    use serde_json::json;
    use std::io::Write;
    use std::sync::Arc;

    const SCH: &str = "(kicad_sch\n  (version 20260306)\n  (generator \"eeschema\")\n  (uuid \"root\")\n  (paper \"A4\")\n  (lib_symbols)\n  (sheet_instances (path \"/\" (page \"1\")))\n)\n";

    async fn run(positions: serde_json::Value) -> (String, serde_json::Value) {
        let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        f.write_all(SCH.as_bytes()).unwrap();
        f.flush().unwrap();
        let def = tools()
            .into_iter()
            .find(|t| t.name == "batch_add_no_connect")
            .unwrap();
        let cfg = crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        };
        let ctx = Arc::new(ToolContext::new(
            cfg,
            Arc::new(crate::router::ToolRouter::new()),
        ));
        let args = json!({ "schematic": f.path().to_str().unwrap(), "positions": positions });
        let res = (def.handler)(&args, ctx).await.unwrap();
        let crate::mcp::protocol::ToolContent::Text { text } = &res.content[0] else {
            panic!("expected text content")
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        (std::fs::read_to_string(f.path()).unwrap(), body)
    }

    #[tokio::test]
    async fn writes_every_flag_in_one_pass() {
        let (out, body) = run(json!([{"x": 10.0, "y": 20.0}, {"x": 30.0, "y": 40.0}])).await;
        assert_eq!(body["added_count"], 2);
        assert_eq!(out.matches("(no_connect").count(), 2);
    }

    /// A malformed entry must not abort the rest — the useful failure mode when
    /// flagging twenty pins is "nineteen landed and one is reported".
    #[tokio::test]
    async fn a_bad_entry_is_reported_without_losing_the_others() {
        let (out, body) =
            run(json!([{"x": 10.0, "y": 20.0}, {"x": "nope"}, {"x": 1.0, "y": 2.0}])).await;
        assert_eq!(body["added_count"], 2);
        assert_eq!(body["errors"].as_array().unwrap().len(), 1);
        assert_eq!(out.matches("(no_connect").count(), 2);
    }

    #[tokio::test]
    async fn empty_list_is_a_no_op() {
        let (out, body) = run(json!([])).await;
        assert_eq!(body["added_count"], 0);
        assert_eq!(out.matches("(no_connect").count(), 0);
    }
}

#[cfg(test)]
mod wire_end_junction_tests {
    //! #897: a dot where three or more wire exits meet at a wire end. The
    //! expected dots are KiCad's rule (`JUNCTION_HELPERS::AnalyzePoint`),
    //! corroborated by its demo corpus; see the fixture README. #136: a move
    //! and a wire delete judge their dots by the same count. #570: so does a
    //! split.
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    /// A KiCad-resaved sheet with no wires. See the fixture README for what
    /// sits at each of these points.
    const SHEET: &str = include_str!("../../tests/fixtures/wire_end_junctions_kicad10.kicad_sch");
    const PIN_1: (f64, f64) = (152.4, 97.79);
    /// `U1`'s output: pin 3 of both of its body styles.
    const GATE_OUT: (f64, f64) = (198.12, 101.6);
    const SHEET_PIN: (f64, f64) = (81.28, 147.32);
    const BUS_ENTRY: (f64, f64) = (213.36, 147.32);
    const T: (f64, f64) = (114.3, 101.6);

    type Segment = ((f64, f64), (f64, f64));
    /// A case's name, its wires, and the dots KiCad would draw.
    type Case = (&'static str, Vec<Segment>, Vec<(f64, f64)>);
    /// A `connect_passthrough` case: its name, the wires drawn first, the
    /// stub's direction from `T`, and the dots KiCad would draw.
    type StubCase = (&'static str, Vec<Segment>, &'static str, Vec<(f64, f64)>);
    /// A `split_wire_at_point` case: its name, the wires drawn, whether their
    /// dot is taken out, the split point, the dots after, and how many it adds.
    type SplitCase = (
        &'static str,
        Vec<Segment>,
        bool,
        (f64, f64),
        Vec<(f64, f64)>,
        usize,
    );

    fn cases() -> Vec<Case> {
        vec![
            (
                "three wire ends at a T",
                vec![((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))],
                vec![T],
            ),
            (
                "a branch landing mid-span (control)",
                vec![((101.6, 101.6), (127.0, 101.6)), (T, (114.3, 88.9))],
                vec![T],
            ),
            (
                "a wire laid across an existing wire end",
                vec![(T, (114.3, 88.9)), ((101.6, 101.6), (127.0, 101.6))],
                vec![T],
            ),
            (
                "four wire ends at a cross",
                vec![
                    ((101.6, 101.6), T),
                    (T, (127.0, 101.6)),
                    (T, (114.3, 88.9)),
                    ((114.3, 114.3), T),
                ],
                vec![T],
            ),
            (
                "two wire ends at a corner",
                vec![((101.6, 101.6), T), (T, (114.3, 88.9))],
                vec![],
            ),
            (
                "a duplicated segment leaves the same way twice",
                vec![
                    ((101.6, 101.6), T),
                    (T, (127.0, 101.6)),
                    (T, (127.0, 101.6)),
                ],
                vec![],
            ),
            (
                "two wire ends at a pin tip",
                vec![((139.7, 97.79), PIN_1), (PIN_1, (152.4, 88.9))],
                vec![PIN_1],
            ),
            (
                "one wire end at a pin tip",
                vec![((139.7, 97.79), PIN_1)],
                vec![],
            ),
            (
                "a collinear overlap ending mid-span",
                vec![((101.6, 101.6), (127.0, 101.6)), (T, (120.65, 101.6))],
                vec![],
            ),
            (
                "one wire end at a pin both body styles put there",
                vec![(GATE_OUT, (210.82, 101.6))],
                vec![],
            ),
            (
                "two wire ends at a sheet pin",
                vec![(SHEET_PIN, (93.98, 147.32)), (SHEET_PIN, (81.28, 134.62))],
                vec![SHEET_PIN],
            ),
            (
                "two wire ends at a bus entry",
                vec![((200.66, 147.32), BUS_ENTRY), (BUS_ENTRY, (213.36, 134.62))],
                vec![BUS_ENTRY],
            ),
        ]
    }

    fn wire_json(((x1, y1), (x2, y2)): Segment) -> serde_json::Value {
        json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2 })
    }

    fn sheet() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wire_end_junctions_kicad10.kicad_sch");
        std::fs::write(&path, SHEET).unwrap();
        (dir, path)
    }

    fn assert_dots(case: &str, src: &str, expected: &[(f64, f64)]) {
        let got = copperpour_sexp::schematic::extract_junctions(&parse_sexp(src).unwrap());
        assert_eq!(got.len(), expected.len(), "{case}: {got:?}");
        for &(x, y) in expected {
            assert!(
                got.iter()
                    .any(|&(gx, gy)| copperpour_sexp::geometry::points_coincident(
                        x, y, gx, gy, 0.01
                    )),
                "{case}: no dot at ({x}, {y}) in {got:?}"
            );
        }
    }

    /// The issue's table through the served `tools/call` boundary.
    #[tokio::test]
    async fn batch_add_wire_dots_three_exits_through_the_served_dispatch() {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        for (case, wires, expected) in cases() {
            let (_dir, path) = sheet();
            let wires: Vec<_> = wires.into_iter().map(wire_json).collect();
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 897,
                    "method": "tools/call",
                    "params": {
                        "name": "batch_add_wire",
                        "arguments": { "schematic": path.display().to_string(), "wires": wires }
                    }
                }))
                .await
                .expect("tools/call receives a response");
            let result = response.result.expect("successful JSON-RPC response");
            assert_ne!(result["isError"], json!(true), "{case}: {result}");
            assert_dots(case, &std::fs::read_to_string(&path).unwrap(), &expected);
        }
    }

    /// `connect_passthrough`'s stub from a point where wires already are,
    /// through the served `tools/call` boundary (#137).
    #[tokio::test]
    async fn connect_passthrough_dots_its_stub_through_the_served_dispatch() {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let cases: [StubCase; 4] = [
            (
                "a stub from a corner",
                vec![((101.6, 101.6), T), (T, (114.3, 88.9))],
                "right",
                vec![T],
            ),
            (
                "a stub from mid-span",
                vec![((101.6, 101.6), (127.0, 101.6))],
                "up",
                vec![T],
            ),
            (
                "a stub from a T already dotted keeps one dot",
                vec![((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))],
                "down",
                vec![T],
            ),
            (
                "a stub straight on from one wire end (control)",
                vec![((101.6, 101.6), T)],
                "right",
                vec![],
            ),
        ];
        for (case, wires, direction, expected) in cases {
            let (_dir, path) = sheet();
            let schematic = path.display().to_string();
            let wires: Vec<_> = wires.into_iter().map(wire_json).collect();
            let stub = json!({
                "schematic": schematic,
                "net_name": "SIG",
                "x": T.0,
                "y": T.1,
                "direction": direction
            });
            for (name, arguments) in [
                (
                    "batch_add_wire",
                    json!({ "schematic": schematic, "wires": wires }),
                ),
                ("connect_passthrough", stub),
            ] {
                let response = handler
                    .handle_message(json!({
                        "jsonrpc": "2.0",
                        "id": 137,
                        "method": "tools/call",
                        "params": { "name": name, "arguments": arguments }
                    }))
                    .await
                    .expect("tools/call receives a response");
                let result = response.result.expect("successful JSON-RPC response");
                assert_ne!(result["isError"], json!(true), "{case}, {name}: {result}");
            }
            let written = std::fs::read_to_string(&path).unwrap();
            assert_dots(case, &written, &expected);
            assert!(written.contains("(label \"SIG\""), "{case}: no label");
        }
    }

    /// `add_wire`, one wire per call.
    #[tokio::test]
    async fn add_wire_dots_three_exits() {
        let ctx = ToolContext::new(ServerConfig::default(), Arc::new(ToolRouter::new()));
        for (case, wires, expected) in cases() {
            let (_dir, path) = sheet();
            for w in wires {
                let mut args = wire_json(w);
                args["schematic"] = json!(path.display().to_string());
                let result = handle_add_wire(&args, &ctx).await.unwrap();
                assert!(!result.is_error, "{case}: {:?}", result.content);
            }
            assert_dots(case, &std::fs::read_to_string(&path).unwrap(), &expected);
        }
    }

    /// The string path the routed tools take.
    #[test]
    fn insert_wire_with_junctions_dots_three_exits() {
        for (case, wires, expected) in cases() {
            let mut src = SHEET.to_string();
            for ((x1, y1), (x2, y2)) in wires {
                src = insert_wire_with_junctions(src, x1, y1, x2, y2);
            }
            assert_dots(case, &src, &expected);
        }
    }

    /// The stub path `connect_to_net` and its batch take.
    #[test]
    fn add_stub_wire_dots_three_exits() {
        for (case, wires, expected) in cases() {
            let (_dir, path) = sheet();
            let mut sch = cse::Schematic::load(&path).unwrap();
            let (_, tree) = read_schematic(&path).unwrap();
            let exits = crate::tools::junction_exit_points(&tree);
            for (a, b) in wires {
                add_stub_wire(&mut sch, &exits, a, b);
            }
            sch.overwrite().unwrap();
            assert_dots(case, &std::fs::read_to_string(&path).unwrap(), &expected);
        }
    }

    // #136: a move and a wire delete use the same exit count. Wire deletion
    // also preserves a touched dot where that count omits a diagonal span.

    async fn served() -> crate::mcp::handler::McpHandler {
        crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    /// One `tools/call`, which must succeed, and its first text.
    async fn call(
        handler: &crate::mcp::handler::McpHandler,
        tool: &str,
        path: &std::path::Path,
        mut arguments: serde_json::Value,
    ) -> String {
        arguments["schematic"] = json!(path.display().to_string());
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 136,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{tool}: {result}");
        result["content"][0]["text"].as_str().unwrap().to_string()
    }

    async fn draw(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        wires: &[Segment],
    ) {
        let wires: Vec<_> = wires.iter().copied().map(wire_json).collect();
        call(handler, "batch_add_wire", path, json!({ "wires": wires })).await;
    }

    /// Moves `R1` to `(x, y)`, which puts its pin 1 at `(x, y - 3.81)`, and
    /// returns (added, pruned).
    async fn move_r1(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        (x, y): (f64, f64),
    ) -> (serde_json::Value, serde_json::Value) {
        let text = call(
            handler,
            "move_schematic_component",
            path,
            json!({ "reference": "R1", "x": x, "y": y }),
        )
        .await;
        let body: serde_json::Value = serde_json::from_str(&text).unwrap();
        (
            body["junctions_added_count"].clone(),
            body["junctions_pruned_count"].clone(),
        )
    }

    fn file(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// The issue's reproduction: pin 1 moved onto a corner makes three exits
    /// and gets a dot. Moved off again, it leaves two, and the dot goes.
    #[tokio::test]
    async fn a_pin_moved_onto_a_corner_gets_a_dot_and_takes_it_away() {
        let handler = served().await;
        let (_dir, path) = sheet();
        draw(&handler, &path, &[((101.6, 101.6), T), (T, (114.3, 88.9))]).await;
        assert_dots("the corner alone", &file(&path), &[]);

        let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
        assert_eq!(counts, (json!(1), json!(0)), "moved onto the corner");
        assert_dots("pin 1 on the corner", &file(&path), &[T]);

        let counts = move_r1(&handler, &path, (152.4, 101.6)).await;
        assert_eq!(counts, (json!(0), json!(1)), "moved back");
        assert_dots("pin 1 off the corner", &file(&path), &[]);
    }

    #[tokio::test]
    async fn a_pin_moved_onto_a_corner_with_a_short_arm_gets_a_dot() {
        let handler = served().await;
        let (_dir, path) = sheet();
        draw(&handler, &path, &[((101.6, 101.6), T)]).await;
        call(
            &handler,
            "connect_to_net",
            &path,
            json!({"pin_x": T.0, "pin_y": T.1, "direction": "up",
                   "stub_length": 0.005, "net": "SHORT_ARM"}),
        )
        .await;
        assert_dots("before moving the pin", &file(&path), &[]);
        assert_eq!(
            move_r1(&handler, &path, (114.3, 105.41)).await,
            (json!(1), json!(0))
        );
        assert_dots("pin on the corner with a short arm", &file(&path), &[T]);
    }

    /// Two wires crossing with nothing ending there are two nets. A pin
    /// landing on the crossing gets no dot, which would join them.
    #[tokio::test]
    async fn a_pin_moved_onto_a_bare_crossing_gets_no_dot() {
        let handler = served().await;
        let (_dir, path) = sheet();
        let crossing = [
            ((101.6, 101.6), (127.0, 101.6)),
            ((114.3, 88.9), (114.3, 106.68)),
        ];
        draw(&handler, &path, &crossing).await;

        let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
        assert_eq!(counts, (json!(0), json!(0)));
        assert_dots("pin 1 on the crossing", &file(&path), &[]);
    }

    /// The comment on #136: deleting a T's branch leaves a corner, two exits.
    #[tokio::test]
    async fn deleting_a_tees_branch_prunes_its_dot() {
        let handler = served().await;
        let (_dir, path) = sheet();
        draw(
            &handler,
            &path,
            &[((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))],
        )
        .await;
        assert_dots("the T", &file(&path), &[T]);

        let text = call(
            &handler,
            "delete_schematic_wire",
            &path,
            json!({ "x1": 114.3, "y1": 101.6, "x2": 114.3, "y2": 88.9 }),
        )
        .await;
        assert_eq!(text, "Wire deleted. Removed 1 orphaned junction(s).");
        assert_dots("the corner left", &file(&path), &[]);
    }

    // The saved geometry and case names are documented beside the fixture.
    const CROSS: (f64, f64) = (114.3, 50.8);
    const CROSS_ARMS: [Segment; 4] = [
        ((101.6, 50.8), CROSS),
        (CROSS, (127.0, 50.8)),
        (CROSS, (114.3, 43.18)),
        ((114.3, 58.42), CROSS),
    ];
    const DIAGONAL_TEE: (f64, f64) = (38.1, 50.8);
    const DIAGONAL_BRANCH: Segment = (DIAGONAL_TEE, (45.72, 43.18));
    const MIXED_BRANCH: Segment = (T, (127.0, 101.6));
    const DIAGONAL_RAIL: Segment = ((76.2, 105.41), PIN_1);
    const VACATED_DOT: (f64, f64) = (88.905, 104.136);

    fn dotted_sheet() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wire_delete_dots_kicad10.kicad_sch");
        std::fs::write(
            &path,
            include_bytes!("../../tests/fixtures/wire_delete_dots_kicad10.kicad_sch"),
        )
        .unwrap();
        (dir, path)
    }

    fn wire_uuid(wires: &[Wire], (a, b): Segment) -> &str {
        wires
            .iter()
            .find(|w| [(w.x1, w.y1), (w.x2, w.y2)] == [a, b])
            .expect("selected segment exists in the fixture")
            .uuid
            .as_deref()
            .unwrap()
    }

    fn assert_deleted_dots(
        before: &copperpour_sexp::SexpNode,
        after: &copperpour_sexp::SexpNode,
        pruned: &[(f64, f64)],
    ) -> Vec<String> {
        let (removed, survivors): (Vec<_>, Vec<_>) =
            before.find_all("junction").into_iter().partition(|dot| {
                let (x, y, _) = parse_at(dot).unwrap();
                pruned.contains(&(x, y))
            });
        assert_eq!(removed.len(), pruned.len(), "fixture has each expected dot");
        assert_eq!(
            after.find_all("junction"),
            survivors,
            "saved surviving dots"
        );
        let mut removed_ids: Vec<_> = removed
            .into_iter()
            .map(|dot| dot.find_str("uuid").unwrap().to_owned())
            .collect();
        removed_ids.sort_unstable();
        removed_ids
    }

    async fn compare_batch_wire_deletes(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        removed: &[Segment],
        pruned_dots: &[(f64, f64)],
    ) -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, dedicated_path) = dotted_sheet();
        std::fs::copy(path, &dedicated_path).unwrap();
        let before = parse_sexp(&file(path)).unwrap();
        let wires = extract_wires(&before);
        let uuids = removed
            .iter()
            .map(|&segment| wire_uuid(&wires, segment))
            .collect::<Vec<_>>();
        let mut results = Vec::new();
        for (tool, target) in [
            ("batch_delete_schematic_wire", dedicated_path.as_path()),
            ("batch_delete", path),
        ] {
            let text = call(handler, tool, target, json!({ "uuids": uuids })).await;
            let result: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(result["errors"], json!([]), "{tool}: {result}");
            let after = parse_sexp(&file(target)).unwrap();
            let pruned = assert_deleted_dots(&before, &after, pruned_dots);
            let surviving_wires = extract_wires(&after);
            assert_eq!(
                result["junctions_pruned_count"],
                pruned.len(),
                "{tool}: {result}"
            );
            if tool == "batch_delete" {
                assert_eq!(result["junctions_pruned_uuids"], json!(pruned), "{tool}");
                assert_eq!(result["deleted_item_uuids"], json!(uuids), "{tool}");
            }
            assert_eq!(surviving_wires.len(), wires.len() - uuids.len(), "{tool}");
            assert!(surviving_wires
                .iter()
                .all(|w| !uuids.contains(&w.uuid.as_deref().unwrap())));
            results.push(after);
        }
        assert_eq!(results[0], results[1], "the tools must save the same items");
        (dir, dedicated_path)
    }

    #[tokio::test]
    async fn batch_delete_prunes_a_dot_when_two_cross_arms_go() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        compare_batch_wire_deletes(&handler, &path, &CROSS_ARMS[2..], &[CROSS]).await;
    }

    async fn delete_beside_short_arm(
        replaced_arm: usize,
        (start, end): Segment,
        direction: &str,
        removed: Segment,
        pruned: &[(f64, f64)],
    ) {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        let original = parse_sexp(&file(&path)).unwrap();
        call(
            &handler,
            "delete_schematic_wire",
            &path,
            wire_json(CROSS_ARMS[replaced_arm]),
        )
        .await;
        call(
            &handler,
            "connect_to_net",
            &path,
            json!({"pin_x": start.0, "pin_y": start.1, "direction": direction,
                   "stub_length": 0.005,
                   "net": "SHORT_TIP"}),
        )
        .await;
        // Different names make the connectivity check depend on geometry.
        call(
            &handler,
            "add_schematic_net_label",
            &path,
            json!({"x": 101.6, "y": 50.8, "net": "SHORT_ARM"}),
        )
        .await;
        let stub = (start, end);
        let before = parse_sexp(&file(&path)).unwrap();
        assert_deleted_dots(&original, &before, &[]);
        let wires = extract_wires(&before);
        let short_uuid = wire_uuid(&wires, stub);
        let (_single_dir, single) = dotted_sheet();
        std::fs::copy(&path, &single).unwrap();
        compare_batch_wire_deletes(&handler, &path, &[removed], pruned).await;
        let body = call(
            &handler,
            "delete_schematic_wire",
            &single,
            json!({"uuid": wire_uuid(&wires, removed)}),
        )
        .await;
        let expected_text = if pruned.is_empty() {
            "Wire deleted."
        } else {
            "Wire deleted. Removed 1 orphaned junction(s)."
        };
        assert_eq!(body, expected_text);
        let after = parse_sexp(&file(&path)).unwrap();
        assert_eq!(parse_sexp(&file(&single)).unwrap(), after);
        assert_eq!(wire_uuid(&extract_wires(&after), stub), short_uuid);

        let text = call(
            &handler,
            "get_net_connectivity",
            &path,
            json!({"net": "SHORT_ARM"}),
        )
        .await;
        let net: serde_json::Value = serde_json::from_str(&text).unwrap();
        let mut actual = net["wires"]
            .as_array()
            .unwrap()
            .iter()
            .map(|wire| wire["uuid"].as_str().unwrap())
            .collect::<Vec<_>>();
        let mut expected = CROSS_ARMS
            .iter()
            .copied()
            .filter(|&wire| wire != CROSS_ARMS[replaced_arm] && wire != removed)
            .map(|wire| wire_uuid(&wires, wire))
            .collect::<Vec<_>>();
        if pruned.is_empty() {
            expected.push(short_uuid);
        }
        actual.sort_unstable();
        expected.sort_unstable();
        assert_eq!(actual, expected, "{net}");

        if !pruned.is_empty() {
            // Move the short wire from near the cross to its saved point.
            // Remove the unrelated nearby dot first: the stub writer would
            // otherwise suppress a new dot as a duplicate.
            let nearby_dot = after
                .find_all("junction")
                .into_iter()
                .find(|dot| parse_at(dot) == Some((114.305, 50.805, 0.0)))
                .unwrap();
            call(
                &handler,
                "batch_delete",
                &path,
                json!({"uuids": [short_uuid, nearby_dot.find_str("uuid").unwrap()]}),
            )
            .await;
            let undotted = parse_sexp(&file(&path)).unwrap();
            call(
                &handler,
                "connect_to_net",
                &path,
                json!({"pin_x": start.0, "pin_y": start.1, "direction": "down",
                       "stub_length": 0.005, "net": "SHORT_ARM"}),
            )
            .await;
            assert_deleted_dots(&parse_sexp(&file(&path)).unwrap(), &undotted, &[CROSS]);
        }
    }

    #[tokio::test]
    async fn wire_delete_keeps_the_dot_beside_a_short_east_arm() {
        delete_beside_short_arm(1, (CROSS, (114.305, 50.8)), "right", CROSS_ARMS[3], &[]).await;
    }

    #[tokio::test]
    async fn wire_delete_keeps_the_dot_beside_a_reversed_short_north_arm() {
        delete_beside_short_arm(2, ((114.3, 50.795), CROSS), "down", CROSS_ARMS[3], &[]).await;
    }

    #[tokio::test]
    async fn wire_delete_prunes_the_dot_near_a_disconnected_short_wire() {
        delete_beside_short_arm(
            2,
            ((114.3, 50.795), (114.3, 50.79)),
            "up",
            CROSS_ARMS[3],
            &[CROSS],
        )
        .await;
    }

    async fn draw_reversed_short_stub_on_through_wire(split: bool) {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        let seed = parse_sexp(&file(&path)).unwrap();
        let wires = extract_wires(&seed);
        let uuids = CROSS_ARMS
            .iter()
            .map(|&arm| wire_uuid(&wires, arm))
            .chain(
                seed.find_all("junction")
                    .into_iter()
                    .filter(|dot| {
                        parse_at(dot)
                            .is_some_and(|(x, y, _)| [(114.305, 50.805), CROSS].contains(&(x, y)))
                    })
                    .map(|dot| dot.find_str("uuid").unwrap()),
            )
            .collect::<Vec<_>>();
        call(&handler, "batch_delete", &path, json!({"uuids": uuids})).await;
        draw(&handler, &path, &[(CROSS_ARMS[0].0, CROSS_ARMS[1].1)]).await;

        let before = parse_sexp(&file(&path)).unwrap();
        call(
            &handler,
            "connect_to_net",
            &path,
            json!({"pin_x": 114.3, "pin_y": 50.795, "direction": "down",
                   "stub_length": 0.005, "net": "SHORT_ARM"}),
        )
        .await;
        let drawn = parse_sexp(&file(&path)).unwrap();
        if !split {
            assert_deleted_dots(&drawn, &before, &[CROSS]);
            return;
        }
        let added: Vec<_> = drawn
            .find_all("junction")
            .into_iter()
            .filter(|dot| !before.find_all("junction").contains(dot))
            .map(|dot| dot.find_str("uuid").unwrap())
            .collect();
        if !added.is_empty() {
            call(&handler, "batch_delete", &path, json!({"uuids": added})).await;
        }
        let text = call(
            &handler,
            "split_wire_at_point",
            &path,
            json!({"x": CROSS.0, "y": CROSS.1}),
        )
        .await;
        let split: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(split["junctions_added_count"], 1, "{split}");
        let after = parse_sexp(&file(&path)).unwrap();
        assert_deleted_dots(&after, &before, &[CROSS]);
    }

    #[tokio::test]
    async fn short_stub_dots_the_contact_not_the_free_end() {
        draw_reversed_short_stub_on_through_wire(false).await;
    }

    #[tokio::test]
    async fn splitting_a_through_wire_dots_its_short_arm() {
        draw_reversed_short_stub_on_through_wire(true).await;
    }

    #[tokio::test]
    async fn wire_delete_prunes_the_dot_at_either_end_of_a_diagonal_branch() {
        let handler = served().await;
        for (branch, dot) in [
            (DIAGONAL_BRANCH, DIAGONAL_TEE),
            (((71.12, 43.18), (63.5, 50.8)), (63.5, 50.8)),
        ] {
            let (_dir, path) = dotted_sheet();
            let (_single_dir, single) = dotted_sheet();
            compare_batch_wire_deletes(&handler, &path, &[branch], &[dot]).await;

            let deleted = call(
                &handler,
                "delete_schematic_wire",
                &single,
                wire_json(branch),
            )
            .await;
            assert_eq!(deleted, "Wire deleted. Removed 1 orphaned junction(s).");
            assert_eq!(
                parse_sexp(&file(&single)).unwrap(),
                parse_sexp(&file(&path)).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn wire_delete_leaves_a_nearby_dot_off_the_removed_wire() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        compare_batch_wire_deletes(
            &handler,
            &path,
            &[CROSS_ARMS[2], CROSS_ARMS[3], DIAGONAL_BRANCH],
            &[CROSS, DIAGONAL_TEE],
        )
        .await;
    }

    #[tokio::test]
    async fn wire_delete_keeps_a_dot_on_a_surviving_diagonal_interior() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        compare_batch_wire_deletes(&handler, &path, &[MIXED_BRANCH], &[]).await;
        assert_pin_net(&handler, &path, "R1", "1", "DIAG").await;
    }

    #[tokio::test]
    async fn wire_delete_keeps_a_dot_just_inside_a_surviving_orthogonal_wire() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        let wire_branch = ((38.1, 76.2), (48.26, 66.04));
        let pin_branch = ((63.5, 88.9), (53.34, 78.74));
        compare_batch_wire_deletes(&handler, &path, &[wire_branch, pin_branch], &[]).await;
        assert_pin_net(&handler, &path, "U3", "2", "CLOSE_PINS").await;
    }

    async fn assert_pin_net(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        reference: &str,
        pin_number: &str,
        net: &str,
    ) {
        let text = call(
            handler,
            "get_pin_net_name",
            path,
            json!({ "reference": reference, "pin_number": pin_number }),
        )
        .await;
        let pin: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(pin["net"], net, "{pin}");
    }

    async fn delete_symbol_and_wire(
        handler: &crate::mcp::handler::McpHandler,
        path: &std::path::Path,
        reference: &str,
        segment: Segment,
        pruned_dots: &[(f64, f64)],
    ) {
        let before = parse_sexp(&file(path)).unwrap();
        let wires = extract_wires(&before);
        let wire = wire_uuid(&wires, segment);
        let result = call(
            handler,
            "batch_delete",
            path,
            json!({ "references": [reference], "uuids": [wire] }),
        )
        .await;
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result["errors"], json!([]), "{result}");
        assert_eq!(result["deleted_count"], 2, "{result}");
        assert_eq!(result["deleted_item_uuids"], json!([wire]), "{result}");
        let after = parse_sexp(&file(path)).unwrap();
        let actual = assert_deleted_dots(&before, &after, pruned_dots);
        assert_eq!(result["junctions_pruned_uuids"], json!(actual), "{result}");
        assert_eq!(result["junctions_pruned_count"], actual.len(), "{result}");
        assert_eq!(result["junctions_added_count"], 0, "{result}");
        assert_eq!(result["junctions_added_uuids"], json!([]), "{result}");
        assert!(!extract_wires(&after)
            .iter()
            .any(|w| w.uuid.as_deref() == Some(wire)));
        assert!(!extract_symbol_instances(&after)
            .iter()
            .any(|i| i.reference == reference));
    }

    #[tokio::test]
    async fn mixed_delete_keeps_a_dot_on_a_surviving_diagonal_interior() {
        let handler = served().await;
        // A wire candidate and a pin-only candidate both need protection.
        for segment in [MIXED_BRANCH, CROSS_ARMS[2]] {
            let (_dir, path) = dotted_sheet();
            delete_symbol_and_wire(&handler, &path, "U1", segment, &[]).await;
            assert_pin_net(&handler, &path, "R1", "1", "DIAG").await;
        }
    }

    #[tokio::test]
    async fn mixed_delete_prunes_at_the_vacated_pin_but_not_the_nearby_dot() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        let removed = ((88.905, 96.511), (93.985, 96.511));
        assert_pin_net(&handler, &path, "U3", "3", "NEAR_BRANCH").await;
        delete_symbol_and_wire(&handler, &path, "U2", removed, &[VACATED_DOT]).await;
        assert_pin_net(&handler, &path, "U3", "3", "NEAR_BRANCH").await;
    }

    #[tokio::test]
    async fn mixed_delete_does_not_join_an_unmarked_crossing() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        let check_separate = || async {
            let mut ids = Vec::new();
            for net in ["CROSS_H", "CROSS_V"] {
                let text = call(
                    &handler,
                    "get_net_connectivity",
                    &path,
                    json!({ "net": net }),
                )
                .await;
                let result: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(result["wires"].as_array().unwrap().len(), 1, "{result}");
                ids.push(result["wires"][0]["uuid"].as_str().unwrap().to_owned());
            }
            assert_ne!(ids[0], ids[1]);
            ids
        };
        let before = check_separate().await;
        delete_symbol_and_wire(&handler, &path, "U4", CROSS_ARMS[2], &[]).await;
        assert_eq!(check_separate().await, before);
    }

    #[tokio::test]
    async fn batch_delete_prunes_a_dot_inside_a_removed_rail() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        let rail = ((81.28, 50.8), (96.52, 50.8));
        compare_batch_wire_deletes(&handler, &path, &[rail], &[(88.9, 50.8)]).await;
    }

    #[tokio::test]
    async fn wire_delete_does_not_prune_dots_inside_a_removed_diagonal() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        compare_batch_wire_deletes(&handler, &path, &[DIAGONAL_RAIL], &[]).await;
    }

    #[tokio::test]
    async fn batch_delete_prunes_a_dot_when_all_its_wires_go() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        compare_batch_wire_deletes(&handler, &path, &CROSS_ARMS, &[CROSS]).await;
    }

    #[tokio::test]
    async fn batch_delete_keeps_needed_and_untouched_dots() {
        let handler = served().await;
        let (_dir, path) = dotted_sheet();
        let (_peer_dir, peer) =
            compare_batch_wire_deletes(&handler, &path, &[CROSS_ARMS[3], MIXED_BRANCH], &[]).await;
        for target in [&path, &peer] {
            assert_pin_net(&handler, target, "R1", "1", "DIAG").await;
        }
    }

    /// One arm off a cross leaves a T, three exits, and the dot stays.
    #[tokio::test]
    async fn deleting_an_arm_of_a_cross_keeps_its_dot() {
        let handler = served().await;
        let (_dir, path) = sheet();
        draw(
            &handler,
            &path,
            &[
                ((101.6, 101.6), T),
                (T, (127.0, 101.6)),
                (T, (114.3, 88.9)),
                ((114.3, 114.3), T),
            ],
        )
        .await;

        let text = call(
            &handler,
            "delete_schematic_wire",
            &path,
            json!({ "x1": 114.3, "y1": 114.3, "x2": 114.3, "y2": 101.6 }),
        )
        .await;
        assert_eq!(text, "Wire deleted.");
        assert_dots("the T left", &file(&path), &[T]);
    }

    /// Two wire ends at a pin tip are three exits. Deleting one leaves a wire
    /// ending on the pin, two exits, and the dot goes.
    #[tokio::test]
    async fn deleting_one_of_two_wires_at_a_pin_tip_prunes_its_dot() {
        let handler = served().await;
        let (_dir, path) = sheet();
        draw(
            &handler,
            &path,
            &[((139.7, 97.79), PIN_1), (PIN_1, (152.4, 88.9))],
        )
        .await;
        assert_dots("two wire ends at the pin", &file(&path), &[PIN_1]);

        let text = call(
            &handler,
            "delete_schematic_wire",
            &path,
            json!({ "x1": 152.4, "y1": 97.79, "x2": 152.4, "y2": 88.9 }),
        )
        .await;
        assert_eq!(text, "Wire deleted. Removed 1 orphaned junction(s).");
        assert_dots("one wire end at the pin", &file(&path), &[]);
    }

    /// A point a pin leaves is judged too, but only a pin earns a new dot.
    /// Three wire ends with no dot and no pin, as a sheet drawn before #897
    /// can hold them, are left as they are.
    #[test]
    fn a_tee_with_no_pin_gets_no_dot_from_the_reconcile() {
        let mut src = SHEET.to_string();
        for ((x1, y1), (x2, y2)) in [((101.6, 101.6), T), (T, (127.0, 101.6)), (T, (114.3, 88.9))] {
            src = insert_wire_with_junctions(src, x1, y1, x2, y2);
        }
        let start = find_block_starts(&src, "junction")[0];
        let (from, to) = find_block_with_leading_whitespace(&src, start).unwrap();
        let undotted = format!("{}{}", &src[..from], &src[to..]);
        assert_dots("the T, its dot taken out", &undotted, &[]);

        let (out, added, pruned) = reconcile_junctions_at(undotted, &[T]);
        assert_eq!((added, pruned), (0, 0));
        assert_dots("after the reconcile", &out, &[]);
    }

    /// The first dot in `path`'s file taken out, as a sheet drawn before #897
    /// can lack it.
    fn take_out_the_dot(path: &std::path::Path) {
        let src = file(path);
        let start = find_block_starts(&src, "junction")[0];
        let (from, to) = find_block_with_leading_whitespace(&src, start).unwrap();
        std::fs::write(path, format!("{}{}", &src[..from], &src[to..])).unwrap();
        assert_dots("the dot taken out", &file(path), &[]);
    }

    /// Two wires in line, one ending mid-span on the other, are two exits, but
    /// eeschema joins them there only through the dot. A pin leaving it leaves
    /// it as it is.
    #[tokio::test]
    async fn a_dot_joining_a_collinear_overlap_stays_when_a_pin_leaves() {
        let handler = served().await;
        let (_dir, path) = sheet();
        draw(
            &handler,
            &path,
            &[((101.6, 101.6), (127.0, 101.6)), (T, (139.7, 101.6))],
        )
        .await;
        call(
            &handler,
            "add_junction",
            &path,
            json!({ "x": T.0, "y": T.1 }),
        )
        .await;

        let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
        assert_eq!(counts, (json!(0), json!(0)), "moved onto the overlap");
        let counts = move_r1(&handler, &path, (152.4, 101.6)).await;
        assert_eq!(counts, (json!(0), json!(0)), "moved off it");
        assert_dots("the overlap", &file(&path), &[T]);
    }

    /// A branch ending mid-span on a wire with no dot is not joined to it, so
    /// a pin landing there gets no dot, which would join them.
    #[tokio::test]
    async fn a_pin_moved_onto_an_undotted_tee_gets_no_dot() {
        let handler = served().await;
        let (_dir, path) = sheet();
        draw(
            &handler,
            &path,
            &[((101.6, 101.6), (127.0, 101.6)), (T, (114.3, 88.9))],
        )
        .await;
        take_out_the_dot(&path);

        let counts = move_r1(&handler, &path, (114.3, 105.41)).await;
        assert_eq!(counts, (json!(0), json!(0)));
        assert_dots("pin 1 on the T", &file(&path), &[]);
    }

    /// A sheet pin or a bus entry's wire end mid-span on the wire left is
    /// three exits, so deleting the branch keeps the dot.
    #[tokio::test]
    async fn deleting_a_branch_keeps_a_dot_at_a_sheet_pin_or_bus_entry_mid_span() {
        let handler = served().await;
        for (case, (x, y)) in [("sheet pin", SHEET_PIN), ("bus entry", BUS_ENTRY)] {
            let (_dir, path) = sheet();
            draw(
                &handler,
                &path,
                &[((x - 12.7, y), (x + 12.7, y)), ((x, y), (x, y - 12.7))],
            )
            .await;
            assert_dots(case, &file(&path), &[(x, y)]);

            let text = call(
                &handler,
                "delete_schematic_wire",
                &path,
                json!({ "x1": x, "y1": y, "x2": x, "y2": y - 12.7 }),
            )
            .await;
            assert_eq!(text, "Wire deleted.", "{case}");
            assert_dots(case, &file(&path), &[(x, y)]);
        }
    }

    /// #570: a split dots its point only where it is a T with no dot, and
    /// counts the dot it writes. The two halves are two exits, as the wire
    /// through the point was. A bare crossing stays apart: the halves end
    /// mid-span on the other wire, which a dot would join. A T on a crossing
    /// gets its dot, as `add_wire` gives it one.
    #[tokio::test]
    async fn split_wire_at_point_dots_only_a_point_that_needs_one() {
        let handler = served().await;
        let rail = ((101.6, 101.6), (127.0, 101.6));
        let branch = (T, (114.3, 88.9));
        let crossing = ((114.3, 88.9), (114.3, 114.3));
        let diagonal = (T, (124.46, 91.44));
        let through_pin_1 = ((139.7, 97.79), (165.1, 97.79));
        let cases: [SplitCase; 8] = [
            (
                "mid-span, nothing else there",
                vec![rail],
                false,
                T,
                vec![],
                0,
            ),
            (
                "a T's through wire",
                vec![rail, branch],
                false,
                T,
                vec![T],
                0,
            ),
            (
                "a T with its dot taken out",
                vec![rail, branch],
                true,
                T,
                vec![T],
                1,
            ),
            (
                "a collinear wire ending at the point",
                vec![rail, (T, (139.7, 101.6))],
                false,
                T,
                vec![],
                0,
            ),
            ("a bare crossing", vec![rail, crossing], false, T, vec![], 0),
            (
                "a T on a crossing with its dot taken out",
                vec![rail, crossing, diagonal],
                true,
                T,
                vec![T],
                1,
            ),
            (
                "a wire through pin 1",
                vec![through_pin_1],
                false,
                PIN_1,
                vec![PIN_1],
                0,
            ),
            (
                "a wire through pin 1 with its dot taken out",
                vec![through_pin_1],
                true,
                PIN_1,
                vec![PIN_1],
                1,
            ),
        ];
        for (case, wires, undotted, (x, y), dots, added) in cases {
            let (_dir, path) = sheet();
            draw(&handler, &path, &wires).await;
            if undotted {
                take_out_the_dot(&path);
            }

            let text = call(
                &handler,
                "split_wire_at_point",
                &path,
                json!({ "x": x, "y": y }),
            )
            .await;
            let body: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(body["junctions_added_count"], json!(added), "{case}");
            let after = file(&path);
            assert_dots(case, &after, &dots);
            let split = extract_wires(&parse_sexp(&after).unwrap());
            assert_eq!(split.len(), wires.len() + 1, "{case}");
        }
    }
}

#[cfg(test)]
mod batch_power_tests {
    //! `batch_add_power_symbol`, and `add_power_symbol` declining a pin already
    //! on its rail (#856). Pin points are KiCad's ERC positions; see
    //! `tests/fixtures/power_rows_kicad10.README.md`.
    use super::*;
    use crate::tools::ServerConfig;

    const SHEET: &str = include_str!("../../tests/fixtures/power_rows_kicad10.kicad_sch");

    type Seg = ((f64, f64), (f64, f64));

    fn sheet(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join("power_rows_kicad10.kicad_sch");
        std::fs::write(&path, SHEET).unwrap();
        path
    }

    pub(super) async fn handler() -> crate::mcp::handler::McpHandler {
        crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    pub(super) async fn serve(
        handler: &crate::mcp::handler::McpHandler,
        tool: &str,
        path: &std::path::Path,
        mut arguments: serde_json::Value,
    ) -> serde_json::Value {
        arguments["schematic"] = json!(path.display().to_string());
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 856,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        let mut body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        body["is_error"] = json!(result["isError"] == json!(true));
        body
    }

    pub(super) fn pins(list: &[&str]) -> serde_json::Value {
        json!(list
            .iter()
            .map(|p| {
                let (reference, pin) = p.split_once('.').unwrap();
                json!({"reference": reference, "pin_number": pin})
            })
            .collect::<Vec<_>>())
    }

    /// Each group's pins as `REF.PIN`, sorted and comma-joined, with the
    /// committed point and rotation of its symbol and whether it was joined.
    fn groups(
        path: &std::path::Path,
        body: &serde_json::Value,
    ) -> Vec<(String, bool, (f64, f64, f64))> {
        let sch = cse::Schematic::load(path).unwrap();
        let mut out: Vec<_> = body["groups"]
            .as_array()
            .unwrap()
            .iter()
            .map(|g| {
                let mut names: Vec<String> = g["pins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|p| {
                        format!(
                            "{}.{}",
                            p["reference"].as_str().unwrap(),
                            p["pin_number"].as_str().unwrap()
                        )
                    })
                    .collect();
                names.sort();
                let symbol = sch
                    .symbols
                    .iter()
                    .find(|s| Some(s.uuid.as_str()) == g["symbol"]["uuid"].as_str())
                    .expect("the group's symbol is in the committed file");
                (
                    names.join(","),
                    g["joined"].as_bool().unwrap(),
                    (symbol.at.x, symbol.at.y, symbol.at.rotation.unwrap_or(0.0)),
                )
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    fn sorted_groups(
        mut expected: Vec<(&str, bool, (f64, f64, f64))>,
    ) -> Vec<(String, bool, (f64, f64, f64))> {
        expected.sort_by(|a, b| a.0.cmp(b.0));
        expected
            .into_iter()
            .map(|(n, j, s)| (n.to_owned(), j, s))
            .collect()
    }

    /// Committed wires, each written low end first, sorted.
    fn wires_in(path: &std::path::Path) -> Vec<Seg> {
        let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        sorted_segs(
            extract_wires(&tree)
                .into_iter()
                .map(|w| ((w.x1, w.y1), (w.x2, w.y2)))
                .collect(),
        )
    }

    fn sorted_segs(segs: Vec<Seg>) -> Vec<Seg> {
        let mut segs: Vec<Seg> = segs
            .into_iter()
            .map(|(a, b)| {
                if (a.0, a.1) <= (b.0, b.1) {
                    (a, b)
                } else {
                    (b, a)
                }
            })
            .collect();
        segs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        segs
    }

    fn junctions_in(path: &std::path::Path) -> Vec<(f64, f64)> {
        let tree = parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut j = copperpour_sexp::schematic::extract_junctions(&tree);
        j.sort_by(|a, b| a.partial_cmp(b).unwrap());
        j
    }

    #[tokio::test]
    async fn a_row_shares_one_symbol_and_every_other_pin_keeps_its_own() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        let body = serve(
            &handler,
            "batch_add_power_symbol",
            &path,
            json!({"power_net": "GND", "pins": pins(&[
                "U1.23", "U1.35", "U1.47", "U1.8", "C1.2", "C2.2", "C3.2", "C4.2",
                "C7.2", "C8.2", "R1.1", "R1.2", "C5.2", "C6.2",
            ])}),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        // The README's case table: (pins, joined, symbol point and rotation).
        let expected = sorted_groups(vec![
            // Stacked VSS pins and VSSA 2.54 mm away: one bar.
            ("U1.23,U1.35,U1.47,U1.8", true, (101.6, 132.08, 0.0)),
            ("C1.2,C2.2,C3.2", true, (147.32, 146.05, 0.0)),
            // 20.32 mm from C3, past max_gap.
            ("C4.2", false, (175.26, 146.05, 0.0)),
            // Same row as C8.2, facing the other way.
            ("C7.2", false, (195.58, 146.05, 0.0)),
            ("C8.2", false, (203.2, 140.97, 180.0)),
            ("R1.1", false, (133.35, 63.5, 0.0)),
            ("R1.2", false, (146.05, 63.5, 0.0)),
            // Their bar would run through the BLOCK label.
            ("C5.2", false, (139.7, 176.53, 0.0)),
            ("C6.2", false, (147.32, 176.53, 0.0)),
        ]);
        assert_eq!(groups(&path, &body), expected, "{body}");
        assert_eq!(
            wires_in(&path),
            sorted_segs(vec![
                ((101.6, 129.54), (101.6, 132.08)),
                ((104.14, 129.54), (104.14, 132.08)),
                ((101.6, 132.08), (104.14, 132.08)),
                ((139.7, 143.51), (139.7, 146.05)),
                ((147.32, 143.51), (147.32, 146.05)),
                ((154.94, 143.51), (154.94, 146.05)),
                ((139.7, 146.05), (154.94, 146.05)),
                ((175.26, 143.51), (175.26, 146.05)),
                ((195.58, 143.51), (195.58, 146.05)),
                ((203.2, 143.51), (203.2, 140.97)),
                ((135.89, 63.5), (133.35, 63.5)),
                ((143.51, 63.5), (146.05, 63.5)),
                ((139.7, 173.99), (139.7, 176.53)),
                ((147.32, 173.99), (147.32, 176.53)),
            ])
        );
        // The middle cap's stub meets the bar mid-span; the U1 bar's symbol
        // sits on its corner, beside the stub and the bar.
        assert_eq!(junctions_in(&path), vec![(101.6, 132.08), (147.32, 146.05)]);
    }

    /// The case #376 was filed for: with two pins the symbol takes the first
    /// stub's end, a corner of the bar.
    #[tokio::test]
    async fn a_two_pin_bar_dots_the_corner_its_symbol_sits_on() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        let body = serve(
            &handler,
            "batch_add_power_symbol",
            &path,
            json!({"power_net": "GND", "pins": pins(&["C1.2", "C2.2"])}),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        assert_eq!(
            groups(&path, &body),
            sorted_groups(vec![("C1.2,C2.2", true, (139.7, 146.05, 0.0))])
        );
        assert_eq!(
            wires_in(&path),
            sorted_segs(vec![
                ((139.7, 143.51), (139.7, 146.05)),
                ((147.32, 143.51), (147.32, 146.05)),
                ((139.7, 146.05), (147.32, 146.05)),
            ])
        );
        assert_eq!(junctions_in(&path), vec![(139.7, 146.05)]);
        assert_eq!(
            body["junctions_added"],
            json!([{"x": 139.7, "y": 146.05}]),
            "{body}"
        );
    }

    #[tokio::test]
    async fn an_ic_supply_row_gets_a_dot_at_every_inner_stub() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        let body = serve(
            &handler,
            "batch_add_power_symbol",
            &path,
            json!({"power_net": "+3V3", "pins": pins(&["U1.1", "U1.24", "U1.36", "U1.48", "U1.9"])}),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        assert_eq!(
            groups(&path, &body),
            sorted_groups(vec![(
                "U1.1,U1.24,U1.36,U1.48,U1.9",
                true,
                (101.6, 45.72, 0.0)
            )])
        );
        let mut expected: Vec<Seg> = [96.52, 99.06, 101.6, 104.14, 106.68]
            .into_iter()
            .map(|x| ((x, 45.72), (x, 48.26)))
            .collect();
        expected.push(((96.52, 45.72), (106.68, 45.72)));
        assert_eq!(wires_in(&path), sorted_segs(expected));
        assert_eq!(
            junctions_in(&path),
            vec![(99.06, 45.72), (101.6, 45.72), (104.14, 45.72)]
        );
    }

    #[tokio::test]
    async fn a_bar_that_would_touch_a_label_is_not_drawn() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        let body = serve(
            &handler,
            "batch_add_power_symbol",
            &path,
            json!({"power_net": "GND", "pins": pins(&["C5.2", "C6.2"])}),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        for group in body["groups"].as_array().unwrap() {
            assert_eq!(
                group["not_joined_reason"], "a wire would touch a label at (143.51, 176.53)",
                "{body}"
            );
        }
        assert_eq!(
            groups(&path, &body),
            sorted_groups(vec![
                ("C5.2", false, (139.7, 176.53, 0.0)),
                ("C6.2", false, (147.32, 176.53, 0.0)),
            ])
        );
        assert_eq!(
            wires_in(&path),
            sorted_segs(vec![
                ((139.7, 173.99), (139.7, 176.53)),
                ((147.32, 173.99), (147.32, 176.53)),
            ])
        );
    }

    #[tokio::test]
    async fn max_gap_decides_who_joins() {
        let handler = handler().await;
        // (max_gap, groups). C1..C3 are 7.62 mm apart and C4 20.32 from C3.
        let cases = [
            (
                7.62,
                vec![
                    ("C1.2,C2.2,C3.2", true, (147.32, 146.05, 0.0)),
                    ("C4.2", false, (175.26, 146.05, 0.0)),
                ],
            ),
            (
                7.6,
                vec![
                    ("C1.2", false, (139.7, 146.05, 0.0)),
                    ("C2.2", false, (147.32, 146.05, 0.0)),
                    ("C3.2", false, (154.94, 146.05, 0.0)),
                    ("C4.2", false, (175.26, 146.05, 0.0)),
                ],
            ),
            // Four stubs: the symbol takes the second, nearest the middle.
            (
                20.32,
                vec![("C1.2,C2.2,C3.2,C4.2", true, (147.32, 146.05, 0.0))],
            ),
        ];
        for (max_gap, expected) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path());
            let body = serve(
                &handler,
                "batch_add_power_symbol",
                &path,
                json!({"power_net": "GND", "max_gap": max_gap,
                       "pins": pins(&["C1.2", "C2.2", "C3.2", "C4.2"])}),
            )
            .await;
            assert_eq!(body["is_error"], json!(false), "{max_gap}: {body}");
            assert_eq!(
                groups(&path, &body),
                sorted_groups(expected),
                "max_gap {max_gap}"
            );
        }
    }

    /// The case #856 was filed for: VSS pins 23, 35 and 47 are stacked.
    #[tokio::test]
    async fn a_stacked_pin_already_on_the_rail_gets_no_second_symbol() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        let first = serve(
            &handler,
            "add_power_symbol",
            &path,
            json!({"power_net": "GND", "reference": "U1", "pin_number": "23"}),
        )
        .await;
        assert_eq!(first["is_error"], json!(false), "{first}");
        let after_first = std::fs::read_to_string(&path).unwrap();

        let again = serve(
            &handler,
            "add_power_symbol",
            &path,
            json!({"power_net": "GND", "reference": "U1", "pin_number": "35"}),
        )
        .await;
        assert_eq!(again["is_error"], json!(false), "{again}");
        assert_eq!(again["already_connected"], json!(true), "{again}");
        assert_eq!(again["existing_reference"], first["reference"], "{again}");
        assert_eq!(
            (again["x"].as_f64(), again["y"].as_f64()),
            (Some(101.6), Some(129.54))
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after_first);

        // The batch skips it too, and still serves the pin beside it.
        let body = serve(
            &handler,
            "batch_add_power_symbol",
            &path,
            json!({"power_net": "GND", "pins": pins(&["U1.47", "U1.8"])}),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        assert_eq!(
            body["already_connected"][0]["pins"],
            pins(&["U1.47"]),
            "{body}"
        );
        assert_eq!(
            body["already_connected"][0]["existing_reference"],
            first["reference"]
        );
        assert_eq!(
            groups(&path, &body),
            sorted_groups(vec![("U1.8", false, (104.14, 132.08, 0.0))])
        );
    }

    /// C2 reaches the rail through the bar, not through a symbol on its pin.
    #[tokio::test]
    async fn a_pin_wired_to_the_rail_gets_no_second_symbol() {
        let handler = handler().await;
        let dir = tempfile::tempdir().unwrap();
        let path = sheet(dir.path());
        let body = serve(
            &handler,
            "batch_add_power_symbol",
            &path,
            json!({"power_net": "GND", "pins": pins(&["C1.2", "C2.2", "C3.2"])}),
        )
        .await;
        assert_eq!(body["is_error"], json!(false), "{body}");
        let bar_symbol = body["groups"][0]["symbol"]["reference"].clone();
        let after_batch = std::fs::read_to_string(&path).unwrap();

        let again = serve(
            &handler,
            "add_power_symbol",
            &path,
            json!({"power_net": "GND", "reference": "C1", "pin_number": "2"}),
        )
        .await;
        assert_eq!(again["already_connected"], json!(true), "{again}");
        // The nearest GND symbol, not the one placed elsewhere on the sheet.
        assert_eq!(again["existing_reference"], bar_symbol, "{again}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), after_batch);

        // A different rail is not "already connected".
        let other = serve(
            &handler,
            "add_power_symbol",
            &path,
            json!({"power_net": "+3V3", "reference": "C1", "pin_number": "2", "stub_length": 0}),
        )
        .await;
        assert_eq!(other["is_error"], json!(false), "{other}");
        assert!(other["already_connected"].is_null(), "{other}");
    }

    #[tokio::test]
    async fn refusals_write_nothing() {
        let handler = handler().await;
        // (arguments, kind, field or target)
        let cases = [
            (
                json!({"pins": pins(&["C1.2", "C9.2"])}),
                "stale_target",
                "C9 pin 2",
            ),
            (
                json!({"pins": pins(&["C1.2", "C1.7"])}),
                "stale_target",
                "C1 pin 7",
            ),
            (
                json!({"pins": pins(&["C1.2", "C2.2"]), "stub_length": 1.0}),
                "invalid_argument",
                "stub_length",
            ),
            (
                json!({"pins": pins(&["C1.2"]), "stub_length": 0}),
                "invalid_argument",
                "stub_length",
            ),
            (json!({"pins": []}), "invalid_argument", "pins"),
        ];
        for (mut arguments, kind, subject) in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = sheet(dir.path());
            arguments["power_net"] = json!("GND");
            let refused = serve(&handler, "batch_add_power_symbol", &path, arguments.clone()).await;
            assert_eq!(refused["is_error"], json!(true), "{arguments}: {refused}");
            let error = &refused["error"];
            assert_eq!(error["kind"], kind, "{arguments}: {refused}");
            let named = if kind == "invalid_argument" {
                &error["field"]
            } else {
                &error["target"]
            };
            assert_eq!(named, subject, "{arguments}: {refused}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                SHEET,
                "{arguments} wrote"
            );
        }
    }
}

#[cfg(test)]
mod add_junction_tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::tools::project_file_writer_tests::{served_call, text_of};
    use crate::tools::ServerConfig;
    use copperpour_sexp::geometry::points_coincident;
    use serde_json::Value;
    use std::time::{Duration, SystemTime};

    /// eeschema-saved; its T at (120.65, 170.18) already has its dot, and
    /// (190.5, 140.0) is a plain crossing with none (see `RECONCILE_SCH`).
    const SHEET: &str = include_str!("../../tests/fixtures/junction_reconcile.kicad_sch");
    /// An mtime no write can leave behind.
    fn aged() -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1)
    }

    fn sheet() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("junction_reconcile.kicad_sch");
        std::fs::write(&path, SHEET).unwrap();
        (dir, path)
    }

    fn dots_at(path: &std::path::Path, x: f64, y: f64) -> usize {
        let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        copperpour_sexp::schematic::extract_junctions(&tree)
            .iter()
            .filter(|&&(jx, jy)| points_coincident(x, y, jx, jy, 0.01))
            .count()
    }

    fn mtime(path: &std::path::Path) -> SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    fn age(path: &std::path::Path) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(aged())
            .unwrap();
    }

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds")
    }

    async fn call(handler: &McpHandler, tool: &str, arguments: Value) -> Value {
        let result = served_call(handler, tool, arguments).await;
        assert!(!result.is_error, "{:?}", result.content);
        serde_json::from_str(text_of(&result)).unwrap()
    }

    /// A dot already at the T is reported, not stacked, and the file is not
    /// rewritten (#281).
    #[tokio::test]
    async fn add_junction_on_a_dotted_t_adds_and_writes_nothing() {
        let (_d, path) = sheet();
        age(&path);
        let out = call(
            &handler().await,
            "add_junction",
            json!({ "schematic": path.display().to_string(), "x": 120.65, "y": 170.18 }),
        )
        .await;
        assert_eq!(out["already_present"], json!(true), "{out}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
        assert_eq!(mtime(&path), aged(), "file rewritten");
    }

    /// A new point gets one dot, and a second call at it adds none.
    #[tokio::test]
    async fn add_junction_twice_leaves_one_dot() {
        let (_d, path) = sheet();
        let args = json!({ "schematic": path.display().to_string(), "x": 190.5, "y": 140.0 });
        let handler = handler().await;
        let first = call(&handler, "add_junction", args.clone()).await;
        assert_eq!(first["already_present"], json!(false), "{first}");
        let second = call(&handler, "add_junction", args).await;
        assert_eq!(second["already_present"], json!(true), "{second}");
        assert_eq!(dots_at(&path, 190.5, 140.0), 1);
    }

    /// `added` counts the dots written: a point listed twice and one already
    /// dotted are `already_present` (#281).
    #[tokio::test]
    async fn batch_add_junction_counts_only_the_dots_it_writes() {
        let (_d, path) = sheet();
        let out = call(
            &handler().await,
            "batch_add_junction",
            json!({ "schematic": path.display().to_string(), "positions": [
                { "x": 120.65, "y": 170.18 }, { "x": 190.5, "y": 140.0 }, { "x": 190.5, "y": 140.0 }
            ] }),
        )
        .await;
        assert_eq!(out, json!({ "added": 1, "already_present": 2 }));
        assert_eq!(dots_at(&path, 120.65, 170.18), 1);
        assert_eq!(dots_at(&path, 190.5, 140.0), 1);
    }

    /// A batch that adds nothing leaves the file alone.
    #[tokio::test]
    async fn batch_add_junction_of_present_dots_writes_nothing() {
        let (_d, path) = sheet();
        age(&path);
        let out = call(
            &handler().await,
            "batch_add_junction",
            json!({ "schematic": path.display().to_string(), "positions": [
                { "x": 120.65, "y": 170.18 }, { "x": 120.65, "y": 139.7 }
            ] }),
        )
        .await;
        assert_eq!(out, json!({ "added": 0, "already_present": 2 }));
        assert_eq!(mtime(&path), aged(), "file rewritten");
    }

    /// A position missing `x` or `y` is refused by name at the schema gate
    /// before anything is written, rather than becoming a dot at 0 on that
    /// axis (#282).
    #[tokio::test]
    async fn batch_add_junction_refuses_a_position_missing_a_coordinate() {
        let handler = handler().await;
        for (positions, field, reason) in [
            (
                json!([{ "x": 5 }]),
                "positions[0].y",
                "\"y\" is a required property",
            ),
            (
                json!([{}]),
                "positions[0].x",
                "\"x\" is a required property",
            ),
            (
                json!([{ "x": 190.5, "y": 140.0 }, { "y": 30.0 }]),
                "positions[1].x",
                "\"x\" is a required property",
            ),
        ] {
            let (_d, path) = sheet();
            let result = served_call(
                &handler,
                "batch_add_junction",
                json!({ "schematic": path.display().to_string(), "positions": positions }),
            )
            .await;
            let body: Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(body["error"]["reason"], json!(reason), "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET, "{field}");
        }
    }

    /// The handler refuses the same positions when the schema gate is not in
    /// front of it, and a non-numeric coordinate as well.
    #[tokio::test]
    async fn batch_add_junction_handler_checks_every_position_first() {
        for (positions, field) in [
            (
                json!([{ "x": 190.5, "y": 140.0 }, { "x": 30.0 }]),
                "positions[1].y",
            ),
            (json!([{ "x": "190.5", "y": 140.0 }]), "positions[0].x"),
        ] {
            let (_d, path) = sheet();
            let result = handle_batch_add_junction(
                &json!({ "schematic": path.display().to_string(), "positions": positions }),
                &crate::tools::ToolContext::new(
                    ServerConfig::default(),
                    std::sync::Arc::new(crate::router::ToolRouter::new()),
                ),
            )
            .await
            .unwrap();
            assert!(result.is_error, "{:?}", result.content);
            let body: Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET, "{field}");
        }
    }

    /// KiCad holding the sheet refuses even a call that would add nothing,
    /// since its unsaved state may lack the dot the file shows.
    #[tokio::test]
    async fn add_junction_refuses_while_kicad_holds_the_sheet() {
        let (dir, path) = sheet();
        std::fs::write(dir.path().join("~junction_reconcile.kicad_sch.lck"), "{}").unwrap();
        let handler = handler().await;
        for (x, y) in [(120.65, 170.18), (190.5, 140.0)] {
            let result = served_call(
                &handler,
                "add_junction",
                json!({ "schematic": path.display().to_string(), "x": x, "y": y }),
            )
            .await;
            let body: Value = serde_json::from_str(text_of(&result)).unwrap();
            assert_eq!(
                body["error"]["kind"],
                json!("conflict"),
                "({x}, {y}): {body}"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SHEET);
    }

    /// A save between the read and the write is refused as `conflict` and kept.
    #[tokio::test]
    async fn batch_add_junction_keeps_a_save_made_after_its_read() {
        let (_d, path) = sheet();
        let saved = SHEET.replacen("(paper \"A4\")", "(paper \"A3\")", 1);
        assert_ne!(saved, SHEET);
        crate::tools::write_hook::set(saved.clone());
        let result = served_call(
            &handler().await,
            "batch_add_junction",
            json!({ "schematic": path.display().to_string(),
                    "positions": [{ "x": 190.5, "y": 140.0 }] }),
        )
        .await;
        assert!(!crate::tools::write_hook::armed(), "the write never ran");
        let body: Value = serde_json::from_str(text_of(&result)).unwrap();
        assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    }

    /// The readback refuses a file missing a requested dot, or holding an extra one.
    #[test]
    fn junctions_landed_refuses_a_missing_or_extra_dot() {
        let tree = copperpour_sexp::parse_sexp(SHEET).unwrap();
        let n = copperpour_sexp::schematic::extract_junctions(&tree).len();
        assert!(junctions_landed(SHEET, &[(120.65, 170.18)], n));
        assert!(
            !junctions_landed(SHEET, &[(190.5, 140.0)], n),
            "missing dot"
        );
        assert!(
            !junctions_landed(SHEET, &[(120.65, 170.18)], n + 1),
            "wrong total"
        );
    }
}

#[cfg(test)]
#[path = "sch_wiring_error_kind_tests.rs"]
mod error_kind_tests;
