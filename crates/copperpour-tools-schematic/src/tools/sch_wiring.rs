//! `sch_wiring` toolset — wires, net labels, power symbols, junctions, no-connects.
//!
//! Key rule: Every wire add operation must dot the T-junctions its own wire
//! forms, and no others: a dot-less T is two nets to KiCad. Most go through
//! `new_wire_junctions`, which uses
//! `copperpour_sexp::schematic::wire_end_needs_junction`.

use crate::tool;
use crate::tools::ToolDef;
use serde_json::json;

mod common;
mod connections;
mod labels;
mod no_connect_carry;
mod no_connects;
mod pin_contact;
mod power;
mod routing;
#[cfg(test)]
pub(crate) mod test_support;
mod wires;

pub(super) use common::find_first_symbol_instance;
pub use common::insert_before_close;
pub(crate) use common::stale_item;
pub(super) use connections::check_net_label_pin;
pub(crate) use connections::{add_stub_label, add_stub_wire, clear_stub_direction};
pub(super) use labels::{LABEL_TAGS, handle_move_schematic_label, same_point};
pub(crate) use labels::{LABEL_TYPES, handle_batch_add_schematic_net_label};
pub(super) use no_connect_carry::plan_drawn_no_connect_carry;
pub(crate) use no_connect_carry::{
    NoConnectCarry, apply_no_connect_carries, carry_no_connects, no_connect_carry_unreadable,
    no_connect_carry_unwritable, observed_no_connect_moves, plan_no_connect_carry,
    plan_no_connect_carry_for_replacement,
};
pub(super) use pin_contact::contact_instance_paths;
pub use power::handle_add_power_symbol;
pub(super) use power::library_power_clearance_reason;
pub(crate) use power::{handle_batch_add_power_symbol, select_power_symbol_rotation};
pub(crate) use routing::{PinRoute, route_between_pins, route_blocked};
pub(super) use routing::{
    RouteGuard, draw_route, draw_route_with_drawn_pins, ordered_route_paths, route_between_where,
    route_paths,
};
pub(super) use wires::insert_wire_with_uuids;
pub(crate) use wires::{
    insert_wire_with_junctions, reconcile_junctions_after_wire_deletions, reconcile_junctions_at,
    reconcile_junctions_for_placement,
};

use connections::{handle_add_schematic_connection, handle_connect_pins, handle_connect_to_net};
use labels::{
    handle_add_net_label, handle_batch_rotate_labels, handle_delete_net_label,
    handle_move_labels_by_offset, handle_rotate_label,
};
pub use no_connects::handle_batch_add_no_connect;
use no_connects::{
    handle_add_no_connect, handle_batch_delete_no_connect, handle_delete_no_connect,
};
use wires::{
    handle_add_junction, handle_add_wire, handle_batch_add_junction, handle_batch_add_wire,
    handle_batch_delete_wire, handle_delete_wire, handle_split_wire_at_point,
};

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![
        tool!(
            "add_wire",
            "Add a wire segment between two points. The wire must be horizontal or vertical. \
             Refuses if both endpoints snap to the same point on the 1.27 mm grid. \
             Junction dots are added where this wire forms a T or meets three or more \
             wire ends and pins; a dot-less T elsewhere on the sheet is left alone. \
             Returns the new wire's uuid and endpoints in added_wire, and the dots this \
             call wrote in junctions_added as [{x, y}] (not dots already there).",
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
            "Add multiple wire segments in a single file read/write cycle. \
             Writes nothing if any segment's endpoints snap to the same point on the 1.27 mm grid. \
             Returns the count in added_wires, each new wire's uuid and endpoints in wires \
             (input order), and the dots this call wrote in junctions_added as [{x, y}] \
             (not dots already there).",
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
             or 'hierarchical_label'. Reports merged_nets when the added label joins \
             differently named nets.",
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
            "Move all labels matching a net name by a given X/Y offset. Accepts both displayed '/' and stored '{slash}' in net names.",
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
            "Add a power symbol (VCC, GND, etc.) to the schematic. power_net is written as the \
             placed symbol's Value, which names the rail (a PWR_FLAG flags an existing one). \
             The symbol is lib_id when given (it must be a power symbol), else the one a power \
             symbol with this Value and the same pin role already on this sheet uses, \
             else power:<power_net>; PWR_FLAG uses a power output, rails use a power input. \
             lib_id_source reports which. For a custom global rail name, \
             give lib_id: power:VCC with power_net: +24V_ISO, for example. Name the pin it ties to \
             with reference + pin_number, or give x + y. A named pin gets a straight outward \
             stub (2.54 mm by default); a blocked stub refuses with plan_blocked without writing. \
             The symbol keeps its library direction where clear, or faces away from the pin's body. \
             An explicit rotation wins. Reports the overlaps the symbol adds (text_overlaps) and any \
             bounds_unresolved that could not be checked; by-pin placements also report the stub \
             and orientation. For a pin whose net is already wired, give x + y at a free point on \
             that wire. If any symbol's pins cannot \
             be resolved, new stubs are refused; use stub_length: 0 to place on the tip without a wire. \
             Placement by coordinates snaps to the 1.27 mm grid. Reports the placed \
             coordinates. Auto-numbers the \
             internal reference in the library symbol's prefix (#PWR, or #FLG for PWR_FLAG; each \
             prefix its own series) to the lowest number free in the whole hierarchy, one per \
             instance of a sheet placed more than once; a sheet no project owns is numbered \
             against itself alone, and a sheet file that cannot be read is named in \
             other_sheets_unreadable, its numbers unseen. Preserves every \
             saved hierarchy instance and reports committed-file readback; refuses stale \
             instance metadata before writing. Reports merged_nets when the placed symbol \
             joins differently named nets.",
            json!({
                "type": "object",
                "properties": {
                    "verbose": { "type": "boolean", "description": "Return the full saved readback per part (fields, field placements, instance paths, units) instead of the compact entry. Default false." },
                    "schematic": { "type": "string" },
                    "power_net": { "type": "string", "minLength": 1, "description": "Rail name, written as the symbol's Value (e.g. 'VCC', 'GND'). Determines the default symbol when lib_id is omitted" },
                    "lib_id": { "type": "string", "description": "Power symbol to place, e.g. 'MyPower:GND' or 'power:VCC'. Its definition must carry KiCad's power flag. Default: see the tool description" },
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
             add_no_connect. Give positions, pins, or both. A pins entry with a pin_number \
             flags that pin; one without flags every pin of that part that nothing is \
             attached to, except pins of type no_connect, and except power inputs and \
             outputs and pins on a wire with no junction dot, which are listed in \
             skipped with the reason: a flag would hide a missing supply or a missing \
             dot. A connected pin named in pins is listed in errors, \
             and a flagged one counts as already_present. Only pins are checked: a \
             position is flagged as given.",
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
                    },
                    "pins": {
                        "type": "array",
                        "description": "Pins to flag by name; leave out pin_number for every unconnected pin of the part",
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "pin_number": { "type": "string" }
                            },
                            "required": ["reference"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["schematic"]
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
             A missing schematic is file_not_found, a directory given as the schematic is \
             invalid_argument, and a non-UTF-8, unparseable or non-`kicad_sch` file is \
             malformed_file. \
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
            "Connect two component pins by reference and pin number. Looks up pin coordinates \
             automatically and routes a wire between them, preferring fewer crossed symbols, \
             then label and field text runs, then wires, then shorter new wire, and stopping at \
             a wire already drawn to either pin. Refuses with plan_blocked if no candidate \
             avoids joining another net in KiCad, including pins with legacy saved angles, or if \
             a wire would miss a pin or have zero length. Also refuses unverified contact, \
             repeated position records on any placed symbol, or a saved symbol angle that \
             prevents KiCad from loading the sheet. A straight route must be horizontal or \
             vertical in saved coordinates. Refuses routes it cannot check on a sheet with an \
             almost horizontal or vertical diagonal wire. Reports already_connected with x and y \
             without writing for verified pin-tip contact on the saved schematic, including \
             hidden pins. With detour: true, three-leg routes whose middle leg lies within 10.16 \
             mm of either pin are ranked alongside the elbows, clearest first; without it a \
             refusal says so and tries none. Reports the drawn path, corners included (which can \
             start or end on an existing wire), each new wire's uuid and endpoints in wires, the \
             dots it wrote in junctions_added, and any crossed symbol bodies in symbols_crossed. \
             Conflict diagnostics use the net's primary name. A missing schematic is \
             file_not_found, a directory given as the schematic is invalid_argument, and a \
             non-UTF-8, unparseable or non-`kicad_sch` file is malformed_file. The outcome \
             reports a verified result, a refusal before writing, or an uncertain result \
             requiring inspection before retrying.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "ref1": { "type": "string", "description": "First component reference (e.g. 'R1')" },
                    "pin1": { "type": "string", "description": "First pin number (e.g. '1')" },
                    "ref2": { "type": "string", "description": "Second component reference (e.g. 'U1')" },
                    "pin2": { "type": "string", "description": "Second pin number (e.g. '3')" },
                    "detour": {
                        "type": "boolean", "default": false,
                        "description": "Also rank three-leg routes alongside the elbows to route around symbols and blocked paths"
                    }
                },
                "required": ["schematic", "ref1", "pin1", "ref2", "pin2"]
            }),
            |args, ctx| async move { handle_connect_pins(args, ctx).await }
        ),
        tool!(
            "add_schematic_connection",
            "Connect two schematic points with a straight wire or a two-leg elbow. Routes as \
             connect_pins does (without detour) and reports the drawn path and symbols_crossed. \
             A missing schematic is file_not_found, a directory given as the schematic is \
             invalid_argument, and a non-UTF-8, unparseable or non-`kicad_sch` file is \
             malformed_file. Refuses with plan_blocked if no candidate avoids joining another \
             net or if the route would contain a zero-length segment. A straight route must be \
             horizontal or vertical in saved coordinates. Refuses routes it cannot check on a \
             sheet with an almost horizontal or vertical diagonal wire. Use connect_pins if you \
             have references instead of coordinates.",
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

#[cfg(test)]
mod common_tests;
#[cfg(test)]
mod error_kind_tests;
