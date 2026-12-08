//! `sch_batch` toolset — bulk/batch operations on schematic elements.
//!
//! **Critical invariant**: plan mutations in memory against one document
//! revision, then commit exactly once. Saved-file readbacks verify the write.
//! This fixes the Python bug where `batch_connect_to_net` did N separate
//! read/write cycles.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    find_all_symbol_instance_blocks, get_path, invalid_arg, opt_f64, opt_str, opt_u32,
    require_array, require_f64, require_str, ToolDef,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::{
    geometry::{round6, snap_point},
    parser::parse_sexp,
    schematic::{
        extract_all_net_labels, extract_buses, extract_labels, extract_symbol_instances,
        extract_wires, find_lib_symbol, format_net_label, parse_at, read_schematic,
        symbol_bounds_for_instance, SymbolBounds,
    },
    text_bounds::free_note_bounds,
    writer::{apply_edits, new_uuid, read_consistent, write_atomic_if_unchanged, SexpEdit},
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::sch_connectivity::{schematic_point, ConnectivityIndex, COINCIDENT_TOLERANCE};
// Re-use the single-item component placer and pin-to-pin router.
use super::sch_annotate::opt_string;
use super::sch_components::{
    commit_component_deletion, dnp_property_refusal, field_placement_unit,
    field_placement_unit_schema, field_placements_schema, indexed_uuid_items, is_dnp_property,
    place_one_component, placed_component_readback, plan_batch_field_placements,
    plan_component_and_item_deletions, set_dnp_attribute, set_property_value,
    validate_field_placement_unit_scope, verify_component_mutation_intents,
    ComponentDeleteTargetError, ComponentMutationIntent,
};
use super::sch_wiring::{
    add_stub_label, add_stub_wire, check_net_label_pin, clear_stub_direction,
    contact_instance_paths, route_between_pins, route_blocked, PinRoute,
};
use super::PlacedPins;

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    vec![
        super::sch_cleanup::apply::definition(),
        tool!(
            "batch_connect_to_net",
            "Connect multiple component pins to a named net. By default it adds a net label \
             at each pin endpoint with no wire. Pass stub_length, direction and label_type \
             for connect_to_net's placement, applied to every pin in the call. \
             Skips and reports a pin if KiCad would read the wire or label anchor away \
             from its tip. Labels and wires are deduplicated at their saved positions. \
             Single file read → all edits → single file write. \
             Labels are sheet-local: a sheet instanced N times gets N independent nets. \
             Use add_power_symbol or a global_label for a rail shared by every instance, and \
             only a local label for one that must stay per-instance — power symbols and \
             global labels are one net across all sheets and instances.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "net_name": { "type": "string", "description": "Name of the net to connect pins to" },
                    "net": { "type": "string",
                        "description": "Alias of net_name, as connect_to_net names it. Giving both with different values is an error." },
                    "direction": {
                        "type": "string",
                        "description": "Direction of each pin's stub, and of its label text. 'auto' (default) \
                                        points away from the symbol body, and turns across when that stub \
                                        would join another net. A pin whose stub would join one either way \
                                        is skipped and reported in errors.",
                        "enum": ["auto", "right", "left", "up", "down"],
                        "default": "auto"
                    },
                    "stub_length": { "type": "number", "minimum": 0, "default": 0,
                        "description": "Length in mm of the wire stub at each pin. 0 (default) puts the \
                                        label on the pin endpoint with no wire; connect_to_net uses 2.54." },
                    "label_type": {
                        "type": "string",
                        "enum": ["net_label", "global_label"],
                        "default": "net_label"
                    },
                    "pins": {
                        "type": "array",
                        "description": "List of {reference, pin_number} objects to connect",
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "pin_number": { "type": "string" }
                            },
                            "required": ["reference", "pin_number"]
                        }
                    }
                },
                "required": ["schematic", "pins"]
            }),
            |args, ctx| async move { handle_batch_connect_to_net(args, ctx).await }
        ),
        tool!(
            "batch_add_schematic_net_label",
            "Add multiple net labels in a single file read/write cycle, each as \
             add_schematic_net_label takes it: a sheet's hierarchical labels are one call. \
             Every label is checked before the file is touched, so a malformed one adds \
             none. `added` is read back from the written file, with each label's uuid.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "labels": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "net": { "type": "string", "description": "Net name" },
                                "x": { "type": "number" }, "y": { "type": "number" },
                                "rotation": { "type": "number", "default": 0 },
                                "label_type": {
                                    "type": "string",
                                    "enum": super::sch_wiring::LABEL_TYPES,
                                    "default": "net_label"
                                },
                                "shape": {
                                    "type": "string",
                                    "enum": super::sch_hierarchy::ALLOWED_PIN_TYPES,
                                    "description": "Shape of a global or hierarchical label, input when omitted; a net_label has none"
                                }
                            },
                            "required": ["net", "x", "y"]
                        }
                    }
                },
                "required": ["schematic", "labels"]
            }),
            |args, ctx| async move {
                super::sch_wiring::handle_batch_add_schematic_net_label(args, ctx).await
            }
        ),
        tool!(
            "batch_add_power_symbol",
            "Tie several pins to one power net the way a schematic is drawn by hand: pins \
             that face the same way, sit on one row and lie within max_gap of a neighbour \
             get a short stub each, a bar joining the stubs, and ONE power symbol on the \
             bar. Use it for the GND or supply pins along one edge of an IC, or for a row \
             of decoupling caps (one call per rail). A pin that cannot join gets a symbol on \
             its own outward stub, with the same orientation rule as add_power_symbol. An optional \
             rotation on that pin overrides the rule; joined bars ignore it. The reply lists \
             any bounds_unresolved next to text_overlaps for individual placements. Joined \
             groups list ignored overrides in ignored_rotations. If any \
             symbol's pins cannot be resolved, all new stubs are listed in errors. \
             Stacked pins share one symbol, and \
             a pin already carrying this net's power symbol is skipped. A group whose stubs \
             or bar would touch any other pin, wire, label or junction is not joined; its \
             pins get a symbol each and the group reports why. A blocked individual stub is \
             listed in errors; other pins proceed, and if none can be placed, nothing is written. \
             Unresolvable pins refuse the whole call. Each symbol takes the library symbol's reference \
             prefix (#PWR, or #FLG for PWR_FLAG; each prefix its own series) and the lowest \
             number free in it in the whole hierarchy, after the previous symbol's (one per \
             instance of a sheet placed more than once; a sheet no project owns is numbered \
             against itself alone; a \
             sheet file that cannot be read is named in other_sheets_unreadable, its numbers \
             unseen). One \
             file write with committed-file readback.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "power_net": { "type": "string", "description": "Net name (e.g. 'GND', '+3V3')" },
                    "pins": {
                        "type": "array",
                        "minItems": 1,
                        "description": "Pins to tie to power_net, as {reference, pin_number}",
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "pin_number": { "type": "string" },
                                "rotation": { "type": "number", "description": "Degrees, used only for a pin on its own stub. If used, must be an exact multiple of 90 or the call is refused before writing." }
                            },
                            "required": ["reference", "pin_number"]
                        }
                    },
                    "max_gap": { "type": "number", "minimum": 0, "default": 10.16,
                        "description": "Largest distance in mm between neighbouring pins of one group" },
                    "stub_length": { "type": "number", "exclusiveMinimum": 0, "default": 2.54,
                        "description": "Stub length in mm from each pin to the bar or individual symbol; a positive multiple of 1.27" }
                },
                "required": ["schematic", "power_net", "pins"]
            }),
            |args, ctx| async move { super::sch_wiring::handle_batch_add_power_symbol(args, ctx).await }
        ),
        tool!(
            "batch_place_components",
            "Place multiple symbols from KiCAD libraries in one write with committed-file \
             readback. Preserves every saved hierarchy instance and preflights stale metadata \
             before any placement. Copies each library Value and Footprint unless that entry \
             explicitly overrides it. Pins that land mid-segment on an existing wire, or \
             where wire ends meet, gain the required junction in the same atomic write; \
             the response reports \
             junctions_added_count and junctions_pruned_count. \
             There is no auto-numbering: an omitted reference becomes the library prefix \
             plus '?' (e.g. 'R?', '#FLG?'), like an eeschema-unannotated symbol, same as \
             add_schematic_component; annotate_schematic numbers it. An entry under a \
             numbered reference already held, by an earlier entry too, is refused as \
             add_schematic_component refuses it. An entry whose fields object holds a reserved \
             name or a non-string value is refused too; valid entries can still be placed. \
             If every entry is refused as an invalid argument, the call returns invalid_argument.",
            super::placement_schema(json!({
                "type": "object",
                "properties": {
                    "verbose": { "type": "boolean", "description": "Return the full saved readback per part (fields, field placements, instance paths, units) instead of the compact entry. Default false." },
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "components": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "lib_id": { "type": "string" },
                                "x": { "type": "number" }, "y": { "type": "number" },
                                "rotation": { "type": "number", "description": "Symbol rotation in degrees, an exact multiple of 90. An invalid angle refuses only this entry.", "default": 0 },
                                "autoplace_fields": super::sch_field_autoplace::opt_in_schema(),
                                "mirror": { "type": "string", "enum": ["x", "y", "none"], "description": "Reflect the placed symbol about an axis, using eeschema's own vocabulary: 'x' negates screen-Y, 'y' negates screen-X. Omit (or 'none') for an unmirrored symbol. Mirroring is applied after rotation, and is not interchangeable with rotation 180 for a symbol whose pins are not symmetric. The stored orientation is normalized to the rotation and mirror pair eeschema writes (for example, 180° with 'x' is stored and reported as 0° with 'y')." },
                                "reference": { "type": "string" },
                                "value": { "type": "string" },
                                "footprint": { "type": "string" },
                                "unit": { "type": "integer", "minimum": 1, "default": 1 },
                                "lcsc_id": { "type": "string", "description": "Optional LCSC part number (e.g. 'C2856837'). Fills MPN, Manufacturer, Datasheet and Description from the local JLCPCB catalog (the jlcpcb_db_path setting, else its default path) at placement time; the response's lcsc_catalog says what the catalog gave." },
                                "fields": { "type": "object", "additionalProperties": true, "description": "String-valued properties (e.g. {\"LCSC\": \"C123\", \"MPN\": \"...\"}). Reference, Value, Footprint and DNP are reserved and refused for this entry in any case. Datasheet or Description in any case overrides that field." }
                            },
                            "required": ["lib_id", "x", "y"]
                        }
                    }
                },
                "required": ["schematic", "components"]
            })),
            |args, ctx| async move { handle_batch_place_components(args, ctx).await }
        ),
        tool!(
            "batch_connect_pins",
            "Connect multiple component pin pairs by reference and pin number, in a single \
             file read/write cycle. Routes as connect_pins does; a pair whose route would \
             join another net, miss a pin or draw a zero-length segment is skipped and listed \
             in errors. Repeated position records on any placed symbol block routes. \
             Verified contacts on the saved sheet, including hidden pins, are listed in \
             already_connected, not counted as drawn routes.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "connections": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "ref1": { "type": "string" }, "pin1": { "type": "string" },
                                "ref2": { "type": "string" }, "pin2": { "type": "string" }
                            },
                            "required": ["ref1", "pin1", "ref2", "pin2"]
                        }
                    }
                },
                "required": ["schematic", "connections"]
            }),
            |args, ctx| async move { handle_batch_connect_pins(args, ctx).await }
        ),
        tool!(
            "batch_delete",
            "Delete multiple schematic items (wires, labels, junctions, components) by UUID \
              (`uuids`) or component reference designator (`references`) in a single file write. \
              Prunes redundant junctions touched by removed wires.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "uuids": {
                        "type": "array",
                        "description": "UUIDs of items to delete. Reference designators go in references.",
                        "items": { "type": "string" }
                    },
                    "references": {
                        "type": "array",
                        "description": "Component reference designators to delete",
                        "items": { "type": "string" }
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_batch_delete(args, ctx).await }
        ),
        tool!(
            "bulk_move_schematic_components",
            "Move multiple components by a uniform dx/dy offset in a single atomic file \
             write. Junction dots are re-judged where the pins moved: a dot left with \
             fewer than three exits (wires, pins, sheet pins, bus entries) is removed \
             unless it is what joins wires there, and a pin that makes three, mid-span \
             on one wire or where wire ends meet, gains one, reported as \
             junctions_pruned_count and junctions_added_count. A \
             no-connect flag travels with the pin it protects, reported as \
             no_connects_moved; the shift is refused before writing when that pin \
             cannot be followed one-to-one.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "references": {
                        "type": "array",
                        "description": "Reference designators to move",
                        "items": { "type": "string" }
                    },
                    "dx": { "type": "number", "description": "X offset in mm" },
                    "dy": { "type": "number", "description": "Y offset in mm" }
                },
                "required": ["schematic", "references", "dx", "dy"]
            }),
            |args, ctx| async move { handle_bulk_move(args, ctx).await }
        ),
        tool!(
            "batch_edit_schematic_components",
            "Apply field updates (Value, Footprint, custom properties) and KiCad's native \
             do-not-populate (DNP) attribute to multiple components in a single atomic file \
             write. Missing custom properties are created on every placed unit only when \
             create_missing is true. Field text placements use absolute schematic coordinates; unit selects their placed unit only. Placement entries include saved-file units readback.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "create_missing": {
                        "type": "boolean",
                        "default": false,
                        "description": "Create missing custom properties on every placed unit. Built-in properties remain update-only."
                    },
                    "edits": {
                        "type": "array",
                        "description": "List of {reference, value?, footprint?, dnp?, fields?, field_placements?, unit?} edit objects",
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "value": { "type": "string" },
                                "footprint": { "type": "string" },
                                "dnp": {
                                    "type": "boolean",
                                    "description": "Set KiCad's native do-not-populate attribute, (dnp yes|no), on every placed unit of this component. A property named DNP is refused in 'fields'."
                                },
                                "field_placements": field_placements_schema(),
                                "unit": field_placement_unit_schema(),
                                "fields": {
                                    "type": "object",
                                    "additionalProperties": { "type": "string" },
                                    "description": "Additional property fields as key:value pairs"
                                }
                            },
                            "required": ["reference"]
                        }
                    }
                },
                "required": ["schematic", "edits"]
            }),
            |args, ctx| async move { handle_batch_edit(args, ctx).await }
        ),
        tool!(
            "batch_delete_schematic_components",
            "Delete multiple components by reference designator in a single atomic file write.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "references": {
                        "type": "array",
                        "description": "Reference designators to delete",
                        "items": { "type": "string" }
                    }
                },
                "required": ["schematic", "references"]
            }),
            |args, ctx| async move { handle_batch_delete_components(args, ctx).await }
        ),
        tool!(
            "connect_passthrough",
            "Add a wire stub and matching net label at a point to route a signal through \
             a region without drawing a full wire path. Direction controls stub orientation.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "net_name": { "type": "string", "description": "Net name for the passthrough label" },
                    "x": { "type": "number", "description": "X position of the stub root in mm" },
                    "y": { "type": "number", "description": "Y position of the stub root in mm" },
                    "direction": {
                        "type": "string",
                        "description": "Stub direction. 'auto' (default) points it away from \
                                        the symbol body when a pin sits at (x, y), so the label \
                                        text does not run back across the symbol, and falls back \
                                        to 'right' on a bare point. An 'auto' stub that would join \
                                        another net turns across instead; a named one, or 'auto' \
                                        with every direction blocked, refuses with plan_blocked.",
                        "enum": ["auto", "right", "left", "up", "down"],
                        "default": "auto"
                    }
                },
                "required": ["schematic", "net_name", "x", "y"]
            }),
            |args, ctx| async move { handle_connect_passthrough(args, ctx).await }
        ),
        tool!(
            "add_schematic_text",
            "Add a text annotation (non-net label) to the schematic at a given position.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "text": { "type": "string", "description": "Text content to add" },
                    "x": { "type": "number", "description": "X position in mm" },
                    "y": { "type": "number", "description": "Y position in mm" },
                    "size": { "type": "number", "description": "Font size in mm", "default": 1.27 },
                    "rotation": { "type": "number", "description": "Rotation in degrees", "default": 0 },
                    "bold": { "type": "boolean", "description": "Draw the text bold (default false).", "default": false },
                    "italic": { "type": "boolean", "description": "Draw the text italic (default false).", "default": false },
                    "thickness": { "type": "number", "description": "Stroke thickness in mm. KiCad pairs it with size - it writes 0.254 at size 1.27 and 0.4 at size 2. Omitted, KiCad picks its own." },
                    "color": {
                        "type": "array",
                        "description": "Text colour as KiCad writes it: [r, g, b] or [r, g, b, a], channels 0-255 and alpha 0-1 (default 1). Omitted, the text takes the sheet's default colour.",
                        "items": { "type": "number" },
                        "minItems": 3,
                        "maxItems": 4
                    },
                    "justify": {
                        "type": "string",
                        "description": "Alignment of the text against x/y: at most one horizontal token (left, right) and one vertical token (top, bottom), space separated. An axis you leave out is centred - KiCad has no 'center' keyword and encodes centring by omission, so 'bottom' means horizontally centred and bottom-aligned. 'center' is shorthand for centring both axes. Defaults to 'left bottom', what KiCad itself writes for a placed annotation; a centred horizontal axis can carry a long line off the page.",
                        "default": "left bottom"
                    }
                },
                "required": ["schematic", "text", "x", "y"]
            }),
            |args, ctx| async move { handle_add_schematic_text(args, ctx).await }
        ),
        super::sch_texts::list_tool(),
        super::sch_texts::edit_tool(),
        super::sch_texts::delete_tool(),
        super::sch_shapes::add_tool(),
        super::sch_shapes::list_tool(),
        tool!(
            "get_schematic_layout",
            "Return a compact spatial summary of the saved schematic: component positions, \
             transformed drawing/pin bounds, and optionally wire segments, label locations, \
             and free-text note bounds. The bounding_box covers symbols only. Reports \
             geometry it could not resolve.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "include_wires": { "type": "boolean", "description": "Include wire data", "default": true },
                    "include_labels": { "type": "boolean", "description": "Include label data", "default": true },
                    "include_notes": { "type": "boolean", "description": "Include bounds of supported stroke-font notes and identify unmeasured notes and text boxes. Does not change bounding_box.", "default": false }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_get_layout(args, ctx).await }
        ),
        tool!(
            "validate_wire_connections",
            "Check all wire endpoints for floating ends (not connected to a pin, label, \
             or another wire). Reports each floating endpoint with its coordinates.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "tolerance": { "type": "number", "description": "Snap tolerance in mm", "default": 0.01 }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_validate_wire_connections(args, ctx).await }
        ),
        tool!(
            "validate_component_connections",
            "Check that every connectable pin on every component has at least one wire \
             or label connected. Symbol pins typed no_connect and pins carrying a \
             no-connect marker are exempt. Reports unconnected pins with reference, \
             pin number, electrical type, and schematic position.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "ignore_power_pins": {
                        "type": "boolean",
                        "description": "Skip power-type pins in the check",
                        "default": false
                    },
                    "references": {
                        "type": "array",
                        "description": "Limit check to these reference designators (empty = all)",
                        "items": { "type": "string" }
                    }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_validate_component_connections(args, ctx).await }
        ),
    ]
}

// ─── Private helpers ──────────────────────────────────────────────────────────

/// Find every `(symbol ...)` block for a reference designator, each with its
/// leading whitespace so deletion leaves clean formatting.
///
/// One entry per unit: deleting a multi-unit part means deleting all of them.
/// Returns `(block_start, block_end)` byte offsets in `content`.
#[cfg(test)]
fn find_symbol_blocks(content: &str, reference: &str) -> Vec<(usize, usize)> {
    find_all_symbol_instance_blocks(content, reference)
        .into_iter()
        .filter_map(|(sym_start, _)| {
            copperpour_sexp::writer::find_block_with_leading_whitespace(content, sym_start)
        })
        .collect()
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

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
    _ctx: &crate::tools::ToolContext,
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

    let (content, tree) = read_schematic(&sch_path)?;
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
    let is_error = added.is_empty() && !errors.is_empty();
    if is_error && !blocked_anchors.is_empty() {
        body["message"] = json!("batch_connect_to_net did not place a label");
        body["error"] = json!(ToolErrorKind::PlanBlocked {
            operation: "batch_connect_to_net".into(),
            reasons: blocked_anchors,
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

/// Extract the message text out of a `CallToolResult` error, for folding a
/// single-item handler's structured error into a batch tool's `errors` list.
pub(crate) fn error_text(result: &CallToolResult) -> String {
    match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        _ => "unknown error".to_string(),
    }
}

async fn handle_batch_place_components(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let verbose = super::sch_components::wants_verbose(args);
    let components = match require_array(args, "components") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };

    let before_source = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::from_source(&sch_path, before_source.clone())?;
    let context = match crate::tools::sheet_instance_context(&sch_path, &mut sch) {
        Ok(context) => context,
        Err(error) => return Ok(error.into_tool_result()),
    };
    if let Err(error) = crate::tools::validate_sheet_instance_state(&sch_path, &sch, &context) {
        return Ok(error.into_tool_result());
    }
    // Built once: the lib-table parse is memoised across the whole batch.
    let src = match crate::tools::library::KiCadSymbolSource::for_file(&sch_path) {
        Ok(source) => source,
        Err(error) => return Ok(error.into_tool_result()),
    };

    let mut placements = Vec::new();
    let mut autoplace_uuids = Vec::new();
    // The catalog's report on each placement's LCSC number, in step with
    // `placements`.
    let mut lcsc_catalogs = Vec::new();
    let catalog = crate::sourcing::LcscCatalog::resolve(args, _ctx);
    let mut errors: Vec<String> = Vec::new();
    let mut failures: Vec<Value> = Vec::new();
    let mut in_use = super::sch_annotate::DesignatorsInUse::new(
        &sch_path,
        &context.project_name,
        "batch_place_components",
        "reference",
    );

    for (index, comp) in components.iter().enumerate() {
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
        let autoplace = match super::opt_bool_flag(comp, "autoplace_fields") {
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
        let mirror = match super::sch_components::mirror_arg(comp, "mirror") {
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
        let extras = super::sch_components::ComponentPlacementExtras {
            lcsc_id,
            fields,
            catalog: Some(&catalog),
        };

        match place_one_component(
            &mut sch,
            &context.instance_paths,
            &context.project_name,
            lib_id,
            x,
            y,
            comp.get("rotation"),
            mirror,
            reference,
            value,
            footprint,
            unit,
            &src,
            extras,
            &mut in_use,
            "batch_place_components",
        ) {
            Ok(placed) => {
                if autoplace {
                    autoplace_uuids.push(placed.uuid.clone());
                }
                let (expected_x, expected_y) = snap_point(x, y, 1.27);
                placements.push(super::sch_components::ComponentTargetUnit::placement(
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
                ));
                lcsc_catalogs.push(placed.lcsc_catalog);
            }
            Err(error) => {
                let kind = crate::mcp::error::extract_error_kind(&error)
                    .unwrap_or_else(|| "placement_failed".to_string());
                let message = if kind == "plan_blocked" {
                    placement_error_message(&error)
                } else {
                    error_text(&error)
                };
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
    let mut field_readback = None;
    if !placements.is_empty() {
        let candidate = sch.to_source();
        let (candidate, added, pruned) =
            super::sch_wiring::reconcile_junctions_for_placement(&before_source, candidate);
        let (candidate, fields) = super::sch_field_autoplace::autoplace_authoring(
            &before_source,
            candidate,
            &autoplace_uuids,
        );
        junctions_added = added;
        junctions_pruned = pruned;
        if let Err(error) = write_atomic_if_unchanged(&sch_path, &before_source, &candidate) {
            if let Some(refusal) =
                super::unwritten_schematic_refusal("batch_place_components", &error)
            {
                return Ok(crate::outcome::refused_before_write(
                    refusal,
                    sch_path.display().to_string(),
                    components.len(),
                ));
            }
            let result = super::mutation_outcome_uncertain(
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
                    components.len(),
                    0,
                    components.len(),
                    Some(crate::outcome::inspect_before_retry()),
                ),
            ));
        }
        let (saved, committed) =
            match super::sch_components::load_committed_component_snapshot(&sch_path) {
                Ok(committed) => committed,
                Err(error) => {
                    let result = super::mutation_outcome_uncertain(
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
                            components.len(),
                            0,
                            components.len(),
                            Some(crate::outcome::inspect_before_retry()),
                        ),
                    ));
                }
            };
        for (placement, lcsc_catalog) in placements.iter().zip(&lcsc_catalogs) {
            match placed_component_readback(&sch_path, &committed, placement, &context) {
                Ok(mut result) => {
                    if !verbose {
                        result = super::sch_components::compact_placement(&result);
                    }
                    if let Some(report) = lcsc_catalog {
                        result["lcsc_catalog"] = report.clone();
                    }
                    placed.push(result)
                }
                Err(error) => {
                    let reason = error_text(&error);
                    let uncertain = super::mutation_outcome_uncertain(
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
                            components.len(),
                            placed.len(),
                            components.len().saturating_sub(placed.len()),
                            Some(crate::outcome::inspect_before_retry()),
                        ),
                    ));
                }
            }
        }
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
                    components.len(),
                    placed.len(),
                    components.len() - placed.len(),
                    Some(crate::outcome::inspect_before_retry()),
                ),
            ));
        }
        None => {}
    }
    // Every entry refused as a caller error: type the request's refusal so it
    // is not reported as a handler error.
    let result = if matches!(status, crate::outcome::OutcomeStatus::Failed)
        && failures
            .iter()
            .all(|failure| failure["kind"] == "invalid_argument")
    {
        crate::outcome::extend(
            crate::tools::invalid_arg("components", "every entry was refused; see 'failures'"),
            reply,
        )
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
            components.len(),
            placed.len(),
            failures.len(),
            retry,
        ),
    ))
}

async fn handle_batch_connect_pins(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let connections = match require_array(args, "connections") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };

    let (content, tree) = read_schematic(&sch_path)?;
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
    let mut connected = 0;
    let mut already_connected = Vec::new();
    let instance_paths = std::cell::OnceCell::new();
    for (pair, from, to) in &resolved {
        match route_between_pins(&new_content, &staged, from, to, || {
            instance_paths
                .get_or_init(|| contact_instance_paths(&sch_path, &staged))
                .as_deref()
        })? {
            Ok(PinRoute::Drawn(routed)) => {
                staged = parse_sexp(&routed.content)?;
                new_content = routed.content;
                connected += 1;
            }
            Ok(PinRoute::AlreadyConnected { x, y }) => {
                already_connected.push(json!({"pair": pair, "x": x, "y": y}));
            }
            Err(refusal) => errors.push(format!("{pair}: {}", refusal.reasons().join("; "))),
        }
    }

    if connected > 0 {
        write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;
    }

    let mut result = CallToolResult::json(&json!({
        "connected_count": connected,
        "already_connected": already_connected,
        "errors": errors
    }));
    result.is_error = connected == 0 && already_connected.is_empty() && !errors.is_empty();
    Ok(result)
}

async fn handle_batch_delete(
    args: &serde_json::Value,
    ctx: &crate::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    handle_structural_batch_delete(args, ctx, true).await
}

// Blocklist of structural forms, not an allowlist of item kinds: deleting a
// drawing item (text, bus, sheet, image, polyline, …) by UUID has always
// worked and must keep working — only the schematic's skeleton is protected.
fn is_deletable_schematic_tag(tag: &str) -> bool {
    !matches!(
        tag,
        "version"
            | "generator"
            | "generator_version"
            | "uuid"
            | "paper"
            | "title_block"
            | "lib_symbols"
            | "sheet_instances"
            | "symbol_instances"
            | "embedded_fonts"
    )
}

/// Edits translating every `(property …)` anchor inside the symbol block at
/// `sym_start..sym_end` by `(ddx, ddy)`.
///
/// A property's own rotation is left untouched: a translation does not turn
/// text. Each property is a direct child of the symbol, and its anchor the
/// direct `(at …)` child of the property, so a name or value containing
/// `(property` or `(at ` is never taken for one (#94).
fn property_translation_edits(
    content: &str,
    sym_start: usize,
    sym_end: usize,
    ddx: f64,
    ddy: f64,
) -> Vec<SexpEdit> {
    use copperpour_sexp::writer::direct_children_with_tag;
    if ddx == 0.0 && ddy == 0.0 {
        return Vec::new();
    }
    let symbol = &content[sym_start..sym_end];
    let mut edits = Vec::new();
    for (prop_start, prop_end) in direct_children_with_tag(symbol, "symbol", "property") {
        let prop = &symbol[prop_start..prop_end];
        let Some((at_start, at_end)) = direct_children_with_tag(prop, "property", "at")
            .into_iter()
            .next()
        else {
            continue;
        };
        // Between the `(at` head and the closing parenthesis.
        let at_abs = sym_start + prop_start + at_start + "(at".len();
        let at_end = sym_start + prop_start + at_end - 1;
        let parts: Vec<&str> = content[at_abs..at_end].split_whitespace().collect();
        let (Some(px), Some(py)) = (
            parts.first().and_then(|s| s.parse::<f64>().ok()),
            parts.get(1).and_then(|s| s.parse::<f64>().ok()),
        ) else {
            continue;
        };
        let rot = parts.get(2).copied().unwrap_or("0");
        edits.push(SexpEdit::replace(
            at_abs,
            at_end,
            format!(
                " {} {} {rot}",
                cse::types::fmt_f64(px + ddx),
                cse::types::fmt_f64(py + ddy)
            ),
        ));
    }
    edits
}

async fn handle_bulk_move(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let refs = match require_array(args, "references") {
        Ok(a) => a.clone(),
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
    let mut edits: Vec<SexpEdit> = Vec::new();
    let mut moved: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for ref_val in &refs {
        let reference = match ref_val.as_str() {
            Some(r) => r,
            None => continue,
        };

        // Every placement of this reference — a multi-unit part has one block
        // per unit, and shifting only the first would tear the part apart.
        let blocks = find_all_symbol_instance_blocks(&content, reference);
        if blocks.is_empty() {
            errors.push(format!("'{}' not found", reference));
            continue;
        }

        let mut placements: Vec<serde_json::Value> = Vec::new();
        for (sym_start, sym_end) in blocks {
            // The symbol's own (at X Y [ROT]): its direct child, not the
            // first `(at ` in the text, which a lib_id can hold (#94).
            let sym_block = &content[sym_start..sym_end];
            let Some((at_rel, at_close)) =
                copperpour_sexp::writer::direct_children_with_tag(sym_block, "symbol", "at")
                    .into_iter()
                    .next()
            else {
                errors.push(format!("No (at) in symbol '{}'", reference));
                continue;
            };
            let at_abs = sym_start + at_rel + "(at".len();
            let at_end = sym_start + at_close - 1;

            let at_str = &content[at_abs..at_end];
            let parts: Vec<&str> = at_str.split_whitespace().collect();
            let x = parts
                .first()
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let y = parts
                .get(1)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let rot = parts
                .get(2)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);

            let (new_x, new_y) = snap_point(x + dx, y + dy, 1.27);
            edits.push(SexpEdit::replace(
                at_abs,
                at_end,
                format!(" {new_x} {new_y} {rot}"),
            ));
            // Property coordinates are ABSOLUTE in .kicad_sch, so the field
            // text does not follow the symbol on its own — moving only the
            // symbol's own (at …) strands Reference and Value at the old
            // location (#202). Shift them by the delta the symbol *actually*
            // moved, which is the snapped one, or they drift relative to the
            // part. `Symbol::translate` does the same on the typed path.
            edits.extend(property_translation_edits(
                &content,
                sym_start,
                sym_end,
                new_x - x,
                new_y - y,
            ));
            placements.push(json!({
                "old_x": x, "old_y": y,
                "new_x": new_x, "new_y": new_y
            }));
        }

        if !placements.is_empty() {
            moved.push(json!({
                "reference": reference,
                "units": placements.len(),
                "placements": placements
            }));
        }
    }

    // No-connect carry needs the symbols behind its markers (#626). Junction
    // reconciliation owns the content-to-content pin diff below (#624), so a
    // sheet without markers skips this separate planning parse entirely.
    let needs_trees = expected.contains("(no_connect");
    let tree_of = |src: &str| -> Option<copperpour_sexp::SexpNode> {
        needs_trees
            .then(|| copperpour_sexp::parse_sexp(src).ok())
            .flatten()
    };
    let before_tree = tree_of(&expected);

    let new_content = apply_edits(content, edits);
    let after_tree = tree_of(&new_content);

    // A no-connect belongs to the pin, not to the coordinate it was dropped
    // on, so it travels in this same write — and the reconciliation below then
    // sees it at the arrival point and adds no dot (#626).
    let carried = if expected.contains("(no_connect") {
        let (Some(before), Some(after)) = (&before_tree, &after_tree) else {
            return Ok(crate::tools::sch_wiring::no_connect_carry_unreadable(
                &sch_path,
            ));
        };
        match crate::tools::sch_wiring::plan_no_connect_carry(before, after) {
            Ok(carried) => carried,
            Err(error) => return Ok(error.into_result(&sch_path)),
        }
    } else {
        Vec::new()
    };
    let Some(new_content) =
        crate::tools::sch_wiring::apply_no_connect_carries(new_content, &carried)
    else {
        return Ok(crate::tools::sch_wiring::no_connect_carry_unwritable(
            &sch_path,
        ));
    };

    let (new_content, junctions_added, junctions_pruned) =
        crate::tools::sch_wiring::reconcile_junctions_for_placement(&expected, new_content);

    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    let moved_markers = match crate::tools::sch_wiring::observed_no_connect_moves(
        &sch_path,
        "bulk_move_schematic_components",
        &carried,
    )? {
        Ok(moved) => moved,
        Err(error) => return Ok(error),
    };

    Ok(CallToolResult::json(&json!({
        "moved_count": moved.len(),
        "moved": moved,
        "dx": dx, "dy": dy,
        "junctions_added_count": junctions_added,
        "junctions_pruned_count": junctions_pruned,
        "no_connects_moved_count": moved_markers.len(),
        "no_connects_moved": moved_markers,
        "errors": errors
    })))
}

fn placement_error_message(error: &CallToolResult) -> String {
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

async fn handle_batch_edit(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let edits_arr = match require_array(args, "edits") {
        Ok(values) => values.clone(),
        Err(error) => return Ok(error),
    };

    let create_missing = match args.get("create_missing") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Ok(invalid_arg("create_missing", "must be a boolean")),
    };

    // A property named DNP anywhere refuses the whole batch before anything
    // is read for writing; no other entry is applied.
    for (index, edit_spec) in edits_arr.iter().enumerate() {
        if let Some(name) = edit_spec["fields"]
            .as_object()
            .and_then(|fields| fields.keys().find(|name| is_dnp_property(name)))
        {
            return Ok(invalid_arg(
                &format!("edits[{index}].fields"),
                &dnp_property_refusal(name),
            ));
        }
    }

    let expected = read_consistent(&sch_path)?;
    let mut content = expected.clone();
    let mut changed: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut seen_assignments = HashSet::new();
    let mut dnp_references = HashSet::new();
    let mut updated_unit_copies = 0;
    let mut created_unit_copies = 0;
    // (index into `changed`, reference, requested state) for the readback.
    let mut dnp_writes: Vec<(usize, String, bool)> = Vec::new();
    let mut placement_writes: Vec<(usize, String, ComponentMutationIntent)> = Vec::new();
    let mut placement_assignments = HashSet::new();
    let mut final_fields: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut final_dnp = BTreeMap::new();

    for edit_spec in &edits_arr {
        let reference = match edit_spec["reference"].as_str() {
            Some(r) => r,
            None => {
                errors.push("Missing 'reference' in edit spec".into());
                continue;
            }
        };

        if let Err(error) = validate_field_placement_unit_scope(
            edit_spec,
            edit_spec["dnp"].as_bool().map(|_| "dnp"),
        ) {
            errors.push(format!(
                "'{reference}': {}",
                placement_error_message(&error)
            ));
            continue;
        }

        if edit_spec["field_placements"].is_object() {
            if let Err(error) = field_placement_unit(edit_spec) {
                errors.push(format!(
                    "'{reference}': {}",
                    placement_error_message(&error)
                ));
                continue;
            }
        }

        let mut component_changes: Vec<String> = Vec::new();
        let mut field_results = Vec::new();
        let mut updated_fields = BTreeSet::new();
        let mut created_fields = BTreeSet::new();

        // Standard fields, then arbitrary extra fields from the "fields" object.
        // Each is rewritten in every unit's block, which is where a multi-unit
        // part keeps its copies of the value.
        let extra = match edit_spec.get("fields") {
            None | Some(Value::Null) => None,
            Some(Value::Object(fields)) => Some(fields),
            Some(_) => {
                errors.push(format!("'fields' for '{reference}' must be an object"));
                None
            }
        };
        let mut specs: Vec<(String, String, bool)> =
            [("Value", "value"), ("Footprint", "footprint")]
                .into_iter()
                .filter_map(|(field, key)| {
                    edit_spec[key]
                        .as_str()
                        .map(|value| (field.to_string(), value.to_string(), false))
                })
                .collect();

        if let Some(extra) = extra {
            for (name, value) in extra {
                let Some(value) = value.as_str() else {
                    errors.push(format!(
                        "Field '{name}' on '{reference}' must have a string value"
                    ));
                    continue;
                };
                if name == "Reference" {
                    errors.push(format!(
                        "Field 'Reference' on '{reference}' cannot be edited through 'fields'"
                    ));
                    continue;
                }
                let may_create =
                    create_missing && !matches!(name.as_str(), "Value" | "Footprint" | "Datasheet");
                specs.push((name.clone(), value.to_string(), may_create));
            }
        }

        for (field, new_val, may_create) in specs {
            if !seen_assignments.insert((reference.to_string(), field.clone())) {
                errors.push(format!(
                    "Duplicate assignment for field '{field}' on '{reference}'"
                ));
                continue;
            }

            let (next, counts) =
                match set_property_value(&content, reference, &field, &new_val, may_create) {
                    Ok(result) => result,
                    Err(error) => {
                        errors.push(error.to_string());
                        continue;
                    }
                };
            content = next;
            final_fields
                .entry(reference.to_owned())
                .or_default()
                .insert(field.clone(), new_val.clone());
            updated_unit_copies += counts.updated;
            created_unit_copies += counts.added;
            if counts.updated > 0 {
                updated_fields.insert(field.clone());
            }
            if counts.added > 0 {
                created_fields.insert(field.clone());
            }
            let units = counts.updated + counts.added;
            component_changes.push(if units > 1 {
                format!("{} → {} ({} units)", field, new_val, units)
            } else {
                format!("{} → {}", field, new_val)
            });
            field_results.push(json!({
                "name": field,
                "value": new_val,
                "updated_units": counts.updated,
                "created_units": counts.added
            }));
        }

        let requested_dnp = match edit_spec.get("dnp") {
            None | Some(Value::Null) => None,
            Some(Value::Bool(dnp)) => Some(*dnp),
            Some(_) => {
                errors.push(format!("'dnp' for '{reference}' must be a boolean"));
                None
            }
        };
        let mut applied_dnp = None;
        if let Some(dnp) = requested_dnp {
            if !dnp_references.insert(reference.to_string()) {
                errors.push(format!("Duplicate assignment for 'dnp' on '{reference}'"));
            } else {
                match set_dnp_attribute(&content, reference, dnp) {
                    Ok((next, units)) => {
                        content = next;
                        applied_dnp = Some(dnp);
                        final_dnp.insert(reference.to_owned(), dnp);
                        let state = if dnp { "yes" } else { "no" };
                        component_changes.push(if units > 1 {
                            format!("dnp → {state} ({units} units)")
                        } else {
                            format!("dnp → {state}")
                        });
                    }
                    Err(error) => errors.push(format!("dnp on '{reference}': {error}")),
                }
            }
        }

        if edit_spec["field_placements"].is_object() {
            let mut candidate = content.clone();
            match plan_batch_field_placements(&sch_path, &mut candidate, reference, edit_spec) {
                Ok(plan) => {
                    errors.extend(
                        plan.errors
                            .into_iter()
                            .map(|why| format!("'{reference}': {why}")),
                    );
                    let keys = plan.intent.placement_keys();
                    if keys.iter().any(|key| placement_assignments.contains(key)) {
                        errors.push(format!("Duplicate field placement assignment on '{reference}'; placements in this entry were not applied"));
                    } else if !plan.changes.is_empty() {
                        placement_assignments.extend(keys);
                        content = candidate;
                        component_changes.extend(plan.changes);
                        placement_writes.push((changed.len(), reference.to_owned(), plan.intent));
                    }
                }
                Err(failure) if failure.abort_batch => return Ok(failure.error),
                Err(failure) => errors.push(format!(
                    "'{reference}': {}",
                    placement_error_message(&failure.error)
                )),
            }
        }

        if !component_changes.is_empty() {
            if let Some(dnp) = applied_dnp {
                dnp_writes.push((changed.len(), reference.to_string(), dnp));
            }
            changed.push(json!({
                "reference": reference,
                "changes": component_changes,
                "fields": field_results,
                "updated_fields": updated_fields,
                "created_fields": created_fields
            }));
        }
    }

    let placement_intents: Vec<_> = placement_writes
        .iter()
        .map(|(_, reference, intent)| {
            intent.clone().with_batch_updates(
                final_fields.get(reference).unwrap_or(&BTreeMap::new()),
                final_dnp.get(reference).copied(),
            )
        })
        .collect();
    #[cfg(test)]
    let content = apply_batch_placement_prospective_fault(content);
    if !placement_intents.is_empty() {
        // Refuse an unprovable candidate before writing any successful sibling.
        let prospective = cse::Schematic::from_source(&sch_path, content.clone())?;
        if let Err(error) = verify_component_mutation_intents(
            &sch_path,
            &prospective,
            &placement_intents,
            "prospective",
        ) {
            return Ok(error);
        }
    }

    #[cfg(test)]
    let content = apply_batch_write_fault(content);
    write_atomic_if_unchanged(&sch_path, &expected, &content)?;

    // The DNP state reported is the one the saved file holds, read back from
    // it, not the one requested.
    if !dnp_writes.is_empty() || !placement_writes.is_empty() {
        // An uncertain outcome still names what the write carried, so the
        // caller can inspect those entries rather than re-derive them.
        let carried = changed
            .iter()
            .map(|entry| {
                let changes = entry["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("{} ({changes})", entry["reference"].as_str().unwrap_or("?"))
            })
            .collect::<Vec<_>>()
            .join("; ");
        let uncertain = |why: String| {
            crate::tools::mutation_outcome_uncertain(
                &sch_path,
                "batch_edit_schematic_components",
                format!("{why}. Entries in the write: {carried}"),
            )
        };
        let committed = match cse::Schematic::load(&sch_path) {
            Ok(committed) => committed,
            Err(error) => {
                return Ok(uncertain(format!(
                    "The written schematic could not be loaded: {error}"
                )))
            }
        };
        let placements = match verify_component_mutation_intents(
            &sch_path,
            &committed,
            &placement_intents,
            "post-commit",
        ) {
            Ok(observations) => observations,
            Err(error) => return Ok(uncertain(placement_error_message(&error))),
        };
        for ((index, _, _), observed) in placement_writes.iter().zip(placements) {
            changed[*index]["unit_count"] = observed["unit_count"].clone();
            changed[*index]["units"] = observed["units"].clone();
        }
        for (index, reference, requested) in dnp_writes {
            match observed_dnp(&committed, &reference) {
                Ok(observed) if observed == requested => changed[index]["dnp"] = json!(observed),
                Ok(observed) => {
                    return Ok(uncertain(format!(
                        "'{reference}' reads back with dnp {observed}, not {requested}"
                    )))
                }
                Err(why) => return Ok(uncertain(why)),
            }
        }
    }

    Ok(CallToolResult::json(&json!({
        "updated_count": changed.len(),
        "updated_unit_copies": updated_unit_copies,
        "created_unit_copies": created_unit_copies,
        "updated": changed,
        "errors": errors
    })))
}

#[cfg(test)]
thread_local! {
    /// One-shot corruption of the text the batch is about to write, so a
    /// test can reach the readback's refusal of a write that did not land.
    pub(crate) static BATCH_WRITE_FAULT: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static BATCH_PLACEMENT_PROSPECTIVE_FAULT: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn apply_batch_placement_prospective_fault(content: String) -> String {
    BATCH_PLACEMENT_PROSPECTIVE_FAULT.with(|fault| match fault.borrow_mut().take() {
        Some((from, to)) => {
            assert!(
                content.contains(&from),
                "prospective fault anchor absent: {from}"
            );
            content.replacen(&from, &to, 1)
        }
        None => content,
    })
}

#[cfg(test)]
fn apply_batch_write_fault(content: String) -> String {
    BATCH_WRITE_FAULT.with(|fault| match fault.borrow_mut().take() {
        Some((from, to)) => {
            assert!(content.contains(&from), "batch fault anchor absent: {from}");
            content.replacen(&from, &to, 1)
        }
        None => content,
    })
}

/// The one native DNP state every placed unit of `reference` holds in
/// `committed`. Units that disagree have no one state, and KiCad's exports
/// disagree about them too: its BOM marks the part DNP while a BOM with DNP
/// exclusion still lists it as fitted.
pub(crate) fn observed_dnp(committed: &cse::Schematic, reference: &str) -> Result<bool, String> {
    let states = committed
        .symbols
        .iter()
        .filter(|symbol| symbol.reference() == Some(reference))
        .map(|symbol| symbol.dnp)
        .collect::<BTreeSet<_>>();
    match states.len() {
        1 => Ok(*states.first().expect("one state")),
        0 => Err(format!(
            "'{reference}' has no placed unit in the written file"
        )),
        _ => Err(format!("the placed units of '{reference}' disagree on dnp")),
    }
}

async fn handle_batch_delete_components(
    args: &serde_json::Value,
    ctx: &crate::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    handle_structural_batch_delete(args, ctx, false).await
}

async fn handle_structural_batch_delete(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
    allow_uuids: bool,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let refs = match require_array(args, "references") {
        Ok(values) => values.clone(),
        Err(_) if allow_uuids => Vec::new(),
        Err(error) => return Ok(error),
    };

    let content = read_consistent(&sch_path)?;
    let tree = match copperpour_sexp::parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(ComponentDeleteTargetError::Stale {
                target: sch_path.display().to_string(),
                reason: error.to_string(),
            }
            .into_result());
        }
    };
    let instances = extract_symbol_instances(&tree);
    let available_references = instances
        .iter()
        .map(|instance| instance.reference.clone())
        .collect::<BTreeSet<_>>();
    let mut reference_by_uuid: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for instance in &instances {
        if let Some(uuid) = &instance.uuid {
            reference_by_uuid
                .entry(uuid.clone())
                .or_default()
                .insert(instance.reference.clone());
        }
    }
    let indexed = match indexed_uuid_items(&sch_path, &content) {
        Ok(indexed) => indexed,
        Err(error) => return Ok(error.into_result()),
    };

    let mut selected_references = Vec::new();
    let mut seen_references = HashSet::new();
    let mut selected_item_uuids = Vec::new();
    let mut seen_item_uuids = HashSet::new();
    let mut errors: Vec<String> = Vec::new();

    for ref_val in &refs {
        let reference = match ref_val.as_str() {
            Some(r) => r,
            None => {
                errors.push("Component reference must be a string".to_owned());
                continue;
            }
        };
        if !available_references.contains(reference) {
            errors.push(format!("Component '{}' not found", reference));
            continue;
        }
        if seen_references.insert(reference.to_owned()) {
            selected_references.push(reference.to_owned());
        }
    }

    if allow_uuids {
        if let Some(uuids) = args["uuids"].as_array() {
            for uuid_value in uuids {
                let Some(uuid) = uuid_value.as_str() else {
                    errors.push("Schematic UUID must be a string".to_owned());
                    continue;
                };
                let Some(item) = indexed.get(uuid) else {
                    let mut error = format!("UUID '{uuid}' not found");
                    // A reference also passed in `references` was found there.
                    if available_references.contains(uuid) && !seen_references.contains(uuid) {
                        error +=
                            &format!("; '{uuid}' is a component reference, pass it in references");
                    }
                    errors.push(error);
                    continue;
                };
                if !is_deletable_schematic_tag(&item.kind) {
                    errors.push(format!(
                        "UUID '{}' belongs to protected schematic structure '{}'",
                        uuid, item.kind
                    ));
                    continue;
                }
                if item.kind == "symbol" {
                    let Some(references) = reference_by_uuid.get(uuid) else {
                        return Ok(ComponentDeleteTargetError::Stale {
                            target: format!("schematic symbol UUID {uuid}"),
                            reason: "the symbol has no structural reference identity".to_owned(),
                        }
                        .into_result());
                    };
                    if references.len() != 1 {
                        return Ok(ComponentDeleteTargetError::Ambiguous {
                            target: format!("schematic symbol UUID {uuid}"),
                            candidates: references.iter().cloned().collect(),
                        }
                        .into_result());
                    }
                    let reference = references.iter().next().expect("one reference").clone();
                    if seen_references.insert(reference.clone()) {
                        selected_references.push(reference);
                    }
                } else if seen_item_uuids.insert(uuid.to_owned()) {
                    selected_item_uuids.push(uuid.to_owned());
                }
            }
        }
    }

    if selected_references.is_empty() && selected_item_uuids.is_empty() {
        return Ok(ComponentDeleteTargetError::Stale {
            target: sch_path.display().to_string(),
            reason: if errors.is_empty() {
                "no schematic items were selected".to_owned()
            } else {
                errors.join("; ")
            },
        }
        .into_result());
    }

    let plan = match plan_component_and_item_deletions(
        &sch_path,
        &content,
        &selected_references,
        &selected_item_uuids,
    ) {
        Ok(plan) => plan,
        Err(error) => return Ok(error.into_result()),
    };
    let outcome = match commit_component_deletion(&sch_path, plan)? {
        Ok(outcome) => outcome,
        Err(refusal) => return Ok(refusal),
    };

    let deleted_references = selected_references
        .into_iter()
        .filter(|reference| outcome.units_by_reference.contains_key(reference))
        .collect::<Vec<_>>();
    let deleted_items = selected_item_uuids
        .into_iter()
        .filter(|uuid| outcome.item_uuids.contains(uuid))
        .collect::<Vec<_>>();
    let deleted_components = deleted_references
        .iter()
        .map(|reference| {
            let unit_uuids = &outcome.units_by_reference[reference];
            json!({
                "reference": reference,
                "deleted_units": unit_uuids.len(),
                "deleted_unit_uuids": unit_uuids
            })
        })
        .collect::<Vec<_>>();
    let deleted = deleted_references
        .iter()
        .cloned()
        .chain(deleted_items.iter().cloned())
        .collect::<Vec<_>>();

    Ok(CallToolResult::json(&json!({
        "deleted_count": deleted.len(),
        "deleted": deleted,
        "deleted_components": deleted_components,
        "deleted_item_uuids": deleted_items,
        "removed_no_connects_count": outcome.marker_uuids.len(),
        "removed_no_connect_uuids": outcome.marker_uuids,
        "junctions_added_count": outcome.added_junctions.len(),
        "junctions_added_uuids": outcome.added_junctions,
        "junctions_pruned_count": outcome.pruned_junctions.len(),
        "junctions_pruned_uuids": outcome.pruned_junctions,
        "errors": errors
    })))
}

async fn handle_connect_passthrough(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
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

    let (content, tree) = read_schematic(&sch_path)?;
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

/// The font attributes KiCad writes inside `(effects (font …))`, in its own
/// order: size, thickness, bold, italic, colour.
///
/// Measured against KiCad 10's bundled demos — of 949 `(text …)` blocks, 362
/// carry `(bold yes)`, 145 a `(thickness …)`, 77 a `(color …)` and 10
/// `(italic yes)`. All of them sit inside `(font …)`, not beside it.
fn schematic_text_font(args: &serde_json::Value, size: f64) -> Result<String, CallToolResult> {
    let mut font = format!("(size {size} {size})");

    if let Some(thickness) = args.get("thickness") {
        let thickness = thickness
            .as_f64()
            .ok_or_else(|| invalid_arg("thickness", "must be a number"))?;
        if !(thickness.is_finite() && thickness > 0.0) {
            return Err(invalid_arg(
                "thickness",
                &format!("must be a positive number, got {thickness}"),
            ));
        }
        font.push_str(&format!(" (thickness {thickness})"));
    }
    // KiCad writes the token only when it is on, and omits it otherwise.
    if args["bold"].as_bool().unwrap_or(false) {
        font.push_str(" (bold yes)");
    }
    if args["italic"].as_bool().unwrap_or(false) {
        font.push_str(" (italic yes)");
    }
    if let Some(color) = args.get("color") {
        let color = schematic_text_color(color).map_err(|reason| invalid_arg("color", &reason))?;
        font.push_str(&format!(" {color}"));
    }

    Ok(format!("(font {font})"))
}

/// Translate a caller's colour into KiCad's `(color R G B A)`.
///
/// Accepts `[r, g, b]` or `[r, g, b, a]`. The three channels are 0–255
/// integers as KiCad writes them; alpha is 0–1 and defaults to 1, because a
/// colour given without one is meant to be seen.
pub(super) fn schematic_text_color(value: &serde_json::Value) -> Result<String, String> {
    let parts = value
        .as_array()
        .ok_or_else(|| "color must be an array [r, g, b] or [r, g, b, a]".to_string())?;
    if parts.len() != 3 && parts.len() != 4 {
        return Err(format!(
            "color takes 3 or 4 values [r, g, b(, a)], got {}",
            parts.len()
        ));
    }

    let mut channels = [0u16; 3];
    for (channel, part) in channels.iter_mut().zip(parts) {
        let raw = part
            .as_f64()
            .ok_or_else(|| "color channels must be numbers".to_string())?;
        if !(0.0..=255.0).contains(&raw) || raw.fract() != 0.0 {
            return Err(format!(
                "color channels are whole numbers from 0 to 255, got {raw}"
            ));
        }
        *channel = raw as u16;
    }

    let alpha = match parts.get(3) {
        None => 1.0,
        Some(value) => {
            let alpha = value
                .as_f64()
                .ok_or_else(|| "color alpha must be a number".to_string())?;
            if !(0.0..=1.0).contains(&alpha) {
                return Err(format!("color alpha runs from 0 to 1, got {alpha}"));
            }
            alpha
        }
    };

    Ok(format!(
        "(color {} {} {} {})",
        channels[0], channels[1], channels[2], alpha
    ))
}

/// KiCad's default alignment for a placed text annotation.
///
/// Measured against KiCad 10's own demo projects: every text block in the
/// current file format carries `(justify left bottom)`.
const DEFAULT_TEXT_JUSTIFY: &str = "left bottom";

/// Translate a caller's alignment into the `(justify ...)` clause KiCad writes.
///
/// Alignment is per axis, and centring an axis means leaving its token out:
/// `left` is left-aligned and vertically centred, `bottom` is horizontally
/// centred and bottom-aligned. `"center"` centres both and so returns an empty
/// string. There is no token for it — `(justify center)` makes KiCad refuse the
/// whole file, the same way a misplaced item does.
fn schematic_text_justify(value: &str) -> Result<String, String> {
    fn claim(
        slot: &mut Option<&'static str>,
        value: &'static str,
        token: &str,
    ) -> Result<(), String> {
        if let Some(existing) = slot {
            return Err(format!(
                "justify names '{existing}' and '{token}' on the same axis - use at most one horizontal (left, right) and one vertical (top, bottom) token"
            ));
        }
        *slot = Some(value);
        Ok(())
    }

    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("center") {
        return Ok(String::new());
    }

    let mut horizontal: Option<&'static str> = None;
    let mut vertical: Option<&'static str> = None;
    for token in trimmed.split_whitespace() {
        match token.to_ascii_lowercase().as_str() {
            "left" => claim(&mut horizontal, "left", token)?,
            "right" => claim(&mut horizontal, "right", token)?,
            "top" => claim(&mut vertical, "top", token)?,
            "bottom" => claim(&mut vertical, "bottom", token)?,
            _ => {
                return Err(format!(
                    "unknown justify token '{token}' - use left, right, top, bottom, or center"
                ))
            }
        }
    }

    // KiCad writes the horizontal token first.
    let mut parts = Vec::with_capacity(2);
    parts.extend(horizontal);
    parts.extend(vertical);
    Ok(format!(" (justify {})", parts.join(" ")))
}

async fn handle_add_schematic_text(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let text = match require_str(args, "text") {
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
    let size = args["size"].as_f64().unwrap_or(1.27);
    let rotation = args["rotation"].as_f64().unwrap_or(0.0);
    let justify = args["justify"].as_str().unwrap_or(DEFAULT_TEXT_JUSTIFY);
    // Without a justify token KiCad centres the text on `x`, so a long line
    // crosses the page edge and is dropped from the PDF export while the
    // .kicad_sch still looks complete.
    let justify_sexp = match schematic_text_justify(justify) {
        Ok(v) => v,
        Err(reason) => return Ok(invalid_arg("justify", &reason)),
    };
    let font_sexp = match schematic_text_font(args, size) {
        Ok(v) => v,
        Err(error) => return Ok(error),
    };
    let uuid = new_uuid();
    let escaped = escaped_text(&text);

    // Rounded to the six decimals KiCad writes: a caller passing back a
    // coordinate an older response reported (54.60999999999999, #747) would
    // otherwise write that noise into the file (#828).
    let at = [round6(x), round6(y), round6(rotation)];
    // Rounding scales by 1e6, so a value near f64::MAX becomes `inf`, which
    // KiCad cannot load.
    for (field, value) in ["x", "y", "rotation"].into_iter().zip(at) {
        if !value.is_finite() {
            return Ok(invalid_arg(field, "must be a finite number of millimetres"));
        }
    }
    let [at_x, at_y, at_rotation] = at;
    let text_sexp = format!(
        "\n  (text \"{escaped}\"\n    (at {at_x} {at_y} {at_rotation})\n    \
         (effects {font_sexp}{justify_sexp})\n    (uuid \"{uuid}\")\n  )"
    );

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    // Before the first symbol instance, not at the end of the file: KiCad 10
    // requires symbol instances to come last and refuses to load a schematic
    // with a `(text …)` after them.
    let new_content = crate::tools::sch_wiring::insert_before_close(&content, &text_sexp);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    let landed = read_consistent(&sch_path)
        .map_err(|e| format!("the saved schematic could not be re-read: {e}"))
        .and_then(|content| text_landed(&content, &uuid, at));
    if let Err(reason) = landed {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            "add_schematic_text",
            reason,
        ));
    }

    Ok(CallToolResult::json(&json!({
        "added": text,
        "x": x, "y": y,
        "size": size,
        "rotation": rotation,
        "justify": justify,
        "font": font_sexp,
        "uuid": uuid
    })))
}

/// `text` escaped for a KiCad quoted string, without the quotes, as
/// `add_schematic_text` and `edit_schematic_text` write it. A newline must
/// become `\n`: KiCad's reader rejects a literal newline inside quotes, and it
/// fails at the *file* level — a multi-line annotation makes the whole
/// schematic unloadable with only "Failed to load schematic". A tab is written
/// `\t`, which KiCad's lexer reads back as a tab.
pub(super) fn escaped_text(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// Confirm `content` holds the text `uuid` at its own `(at x y rotation)`, or
/// say why not.
fn text_landed(content: &str, uuid: &str, at: [f64; 3]) -> Result<(), String> {
    let tree =
        parse_sexp(content).map_err(|e| format!("the saved schematic cannot be parsed: {e}"))?;
    let written = tree
        .find_all("text")
        .into_iter()
        .find(|text| text.find_str("uuid") == Some(uuid))
        .ok_or_else(|| format!("the saved schematic has no text {uuid}"))?;
    match parse_at(written) {
        Some((x, y, rotation)) if [x, y, rotation] == at => Ok(()),
        found => Err(format!(
            "text {uuid} is at {found:?} in the saved schematic, not at {at:?}"
        )),
    }
}

async fn handle_get_layout(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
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

async fn handle_validate_wire_connections(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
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

async fn handle_validate_component_connections(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext,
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

#[cfg(test)]
mod batch_delete_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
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
    async fn batch_delete_uuid_is_tab_indentation_safe_and_deduplicated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch-delete.kicad_sch");
        let uuid = "11111111-1111-1111-1111-111111111111";
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(wire\n\t\t(pts (xy 0 0) (xy 10 0))\n\t\t(uuid \"{uuid}\")\n\t)\n\t(text \"keep me\" (at 5 5 0) (uuid \"text\"))\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();

        let result = handle_batch_delete(
            &json!({
                "schematic": path.display().to_string(),
                "uuids": [uuid, "root", uuid]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains(uuid));
        assert!(after.contains("(uuid \"root\")"));
        assert!(after.contains("keep me"));
        assert!(after.contains("(sheet_instances"));
        assert!(copperpour_sexp::parse_sexp(&after).is_ok());
    }

    #[tokio::test]
    async fn batch_delete_uuid_removes_top_level_text_but_preserves_structure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch-delete-text.kicad_sch");
        let text_uuid = "22222222-2222-2222-2222-222222222222";
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n  (version 20260306)\n  (generator \"eeschema\")\n  (uuid \"root\")\n  (text \"obsolete caption\"\n    (at 5 5 0)\n    (effects (font (size 1.27 1.27)))\n    (uuid \"{text_uuid}\")\n  )\n  (sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();

        let result = handle_batch_delete(
            &json!({
                "schematic": path.display().to_string(),
                "uuids": [text_uuid]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains("obsolete caption"));
        assert!(after.contains("(uuid \"root\")"));
        assert!(after.contains("(sheet_instances"));
        assert!(copperpour_sexp::parse_sexp(&after).is_ok());
    }
}

#[cfg(test)]
mod connectivity_safe_batch_delete_tests {
    use super::*;
    use crate::mcp::{error::extract_error_kind, protocol::ToolContent};
    use crate::tools::{ServerConfig, ToolContext};
    use std::sync::Arc;

    const CONNECTIVITY: &str = include_str!("../../tests/fixtures/junction_reconcile.kicad_sch");
    const ECC83: &str = include_str!("../../tests/fixtures/ecc83_multiunit.kicad_sch");

    fn context() -> ToolContext {
        ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::new()),
        )
    }

    fn fixture(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("batch-delete.kicad_sch");
        std::fs::write(&path, content).unwrap();
        (directory, path)
    }

    fn body(result: &CallToolResult) -> serde_json::Value {
        assert!(!result.is_error, "{result:?}");
        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text result");
        };
        serde_json::from_str(text).unwrap()
    }

    fn has_junction(content: &str, x: f64, y: f64) -> bool {
        let tree = copperpour_sexp::parse_sexp(content).unwrap();
        copperpour_sexp::schematic::extract_junctions(&tree)
            .iter()
            .any(|&(jx, jy)| copperpour_sexp::geometry::points_coincident(x, y, jx, jy, 0.01))
    }

    #[test]
    fn schematic_skeleton_tags_are_never_uuid_delete_targets() {
        for tag in [
            "version",
            "generator",
            "generator_version",
            "uuid",
            "paper",
            "title_block",
            "lib_symbols",
            "sheet_instances",
            "symbol_instances",
            "embedded_fonts",
        ] {
            assert!(!is_deletable_schematic_tag(tag), "{tag}");
        }
        assert!(is_deletable_schematic_tag("text"));
        assert!(is_deletable_schematic_tag("wire"));
    }

    #[tokio::test]
    async fn both_aliases_dedupe_references_and_report_missing_without_partial_units() {
        for generic in [true, false] {
            let (_directory, path) = fixture(ECC83);
            let args = json!({
                "schematic": path,
                "references": ["U1", "MISSING", "U1"]
            });
            let result = if generic {
                handle_batch_delete(&args, &context()).await.unwrap()
            } else {
                handle_batch_delete_components(&args, &context())
                    .await
                    .unwrap()
            };
            let response = body(&result);

            assert_eq!(response["deleted_count"], 1);
            assert_eq!(response["deleted"], json!(["U1"]));
            assert_eq!(response["deleted_components"][0]["deleted_units"], 3);
            assert_eq!(response["errors"], json!(["Component 'MISSING' not found"]));
            let after = copperpour_sexp::schematic::read_schematic(&path).unwrap().1;
            let instances = extract_symbol_instances(&after);
            assert!(instances.iter().all(|instance| instance.reference != "U1"));
            assert!(instances.iter().any(|instance| instance.reference == "R1"));
        }
    }

    #[tokio::test]
    async fn overlapping_reference_and_unit_uuid_delete_one_whole_component() {
        let (_directory, path) = fixture(ECC83);
        let tree = copperpour_sexp::schematic::read_schematic(&path).unwrap().1;
        let uuid = extract_symbol_instances(&tree)
            .into_iter()
            .find(|instance| instance.reference == "U1")
            .and_then(|instance| instance.uuid)
            .unwrap();
        let result = handle_batch_delete(
            &json!({
                "schematic": path,
                "references": ["U1"],
                "uuids": [uuid, uuid]
            }),
            &context(),
        )
        .await
        .unwrap();
        let response = body(&result);

        assert_eq!(response["deleted"], json!(["U1"]));
        assert_eq!(response["deleted_components"][0]["deleted_units"], 3);
        assert_eq!(response["deleted_item_uuids"], json!([]));
    }

    #[tokio::test]
    async fn component_batch_reconciles_junctions_and_no_connects_once() {
        for generic in [true, false] {
            let (_directory, path) = fixture(CONNECTIVITY);
            let args = json!({ "schematic": path, "references": ["R1", "R3"] });
            let result = if generic {
                handle_batch_delete(&args, &context()).await.unwrap()
            } else {
                handle_batch_delete_components(&args, &context())
                    .await
                    .unwrap()
            };
            let response = body(&result);

            assert_eq!(response["deleted_count"], 2);
            assert_eq!(response["removed_no_connects_count"], 1);
            assert_eq!(response["junctions_pruned_count"], 1);
            let committed = std::fs::read_to_string(&path).unwrap();
            assert!(!has_junction(&committed, 120.65, 139.7));
            assert!(has_junction(&committed, 120.65, 170.18));
            assert!(!committed.contains("3f9dbc19-858e-4bf8-b937-b169159de4c8"));
        }
    }

    #[tokio::test]
    async fn total_missing_or_protected_selection_is_structured_stale_and_unchanged() {
        let cases = [
            json!({ "references": ["MISSING"] }),
            json!({ "uuids": ["5a1d3bbf-65fe-4cc0-9d9e-4ec47d238186"] }),
            json!({ "uuids": ["8026d02f-ff62-464a-9ce5-e55f42254b73"] }),
        ];
        for selection in cases {
            let (_directory, path) = fixture(CONNECTIVITY);
            let mut args = selection;
            args["schematic"] = json!(path);
            let result = handle_batch_delete(&args, &context()).await.unwrap();

            assert_eq!(extract_error_kind(&result).as_deref(), Some("stale_target"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), CONNECTIVITY);
        }
    }

    /// #954: a reference passed in `uuids` is not deleted as a component, and
    /// its error says where references go. R1 and the wire UUID are as eeschema
    /// wrote them in the fixture.
    #[tokio::test]
    async fn reference_in_uuids_names_the_references_argument() {
        let (_directory, path) = fixture(CONNECTIVITY);
        let result = handle_batch_delete(
            &json!({
                "schematic": path,
                "uuids": ["18704fbf-0b66-4864-a63f-39e3ac9f5a5c", "R1", "MISSING"]
            }),
            &context(),
        )
        .await
        .unwrap();
        let response = body(&result);

        assert_eq!(
            response["deleted_item_uuids"],
            json!(["18704fbf-0b66-4864-a63f-39e3ac9f5a5c"])
        );
        assert_eq!(
            response["errors"],
            json!([
                "UUID 'R1' not found; 'R1' is a component reference, pass it in references",
                "UUID 'MISSING' not found"
            ])
        );
        let after = copperpour_sexp::schematic::read_schematic(&path).unwrap().1;
        assert!(extract_symbol_instances(&after)
            .iter()
            .any(|instance| instance.reference == "R1"));
    }

    /// #954 through `tools/call`: references alone in `uuids` select nothing,
    /// so the refusal carries the hint and the file is unchanged. #PWR01 and
    /// U1 (three units) are eeschema's designators in the ECC83 fixture.
    /// A reference passed in both arguments is deleted, so the `uuids` miss
    /// keeps its plain error instead of advice the caller already followed.
    #[tokio::test]
    async fn reference_in_both_arguments_gets_no_hint() {
        let (_directory, path) = fixture(CONNECTIVITY);
        let result = handle_batch_delete(
            &json!({ "schematic": path, "references": ["R1"], "uuids": ["R1"] }),
            &context(),
        )
        .await
        .unwrap();
        let response = body(&result);

        assert_eq!(response["deleted"], json!(["R1"]));
        assert_eq!(response["errors"], json!(["UUID 'R1' not found"]));
    }

    #[tokio::test]
    async fn served_reference_only_uuids_refuse_with_the_hint() {
        let (_directory, path) = fixture(ECC83);
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            auto_load_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .expect("handler builds");

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 954,
                "method": "tools/call",
                "params": {
                    "name": "batch_delete",
                    "arguments": { "schematic": path, "uuids": ["#PWR01", "U1"] }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_eq!(result["isError"], json!(true), "{result}");
        let text = result["content"][0]["text"].as_str().unwrap();
        let error: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(error["error"]["kind"], "stale_target", "{error}");
        for reference in ["#PWR01", "U1"] {
            assert!(
                text.contains(&format!(
                    "'{reference}' is a component reference, pass it in references"
                )),
                "{text}"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
    }

    #[test]
    fn batch_delete_description_names_both_selection_arguments() {
        let tool = tools()
            .into_iter()
            .find(|tool| tool.name == "batch_delete")
            .unwrap();
        for argument in ["uuids", "references"] {
            assert!(
                tool.description.contains(argument),
                "{argument}: {}",
                tool.description
            );
        }
        let uuids = &tool.input_schema["properties"]["uuids"]["description"];
        assert!(uuids.as_str().unwrap().contains("references"), "{uuids}");
    }

    #[tokio::test]
    async fn duplicate_top_level_uuid_is_ambiguous_and_unchanged() {
        let closing = CONNECTIVITY.rfind("\n)").unwrap();
        let duplicate =
            "\t(junction\n\t\t(at 1 1)\n\t\t(uuid \"6f08a78f-7ec2-45e6-ba39-1d930be32b74\")\n\t)\n";
        let original = format!(
            "{}{}{}",
            &CONNECTIVITY[..closing + 1],
            duplicate,
            &CONNECTIVITY[closing + 1..]
        );
        let (_directory, path) = fixture(&original);
        let result = handle_batch_delete_components(
            &json!({ "schematic": path, "references": ["R1"] }),
            &context(),
        )
        .await
        .unwrap();

        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("ambiguous_target")
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn stale_revision_refuses_the_whole_batch_without_overwriting() {
        let (_directory, path) = fixture(CONNECTIVITY);
        let plan = plan_component_and_item_deletions(
            &path,
            CONNECTIVITY,
            &["R1".to_owned(), "R3".to_owned()],
            &[],
        )
        .unwrap();
        let newer = CONNECTIVITY.replace("(paper \"A4\")", "(paper \"A3\")");
        std::fs::write(&path, &newer).unwrap();

        let refusal = commit_component_deletion(&path, plan)
            .unwrap()
            .expect_err("stale batch must refuse");
        assert_eq!(
            extract_error_kind(&refusal).as_deref(),
            Some("stale_target")
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), newer);
    }
}

#[cfg(test)]
mod batch_place_and_connect_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
    use std::sync::Arc;

    /// A context whose `jlcpcb_db_path` setting names `db_path`, as a caller
    /// configures the catalog: the placement tools take no path argument.
    #[cfg(feature = "jlcpcb")]
    fn ctx_with_catalog(db_path: &std::path::Path) -> ToolContext {
        ToolContext::new(
            ServerConfig {
                jlcpcb_db_path: Some(db_path.to_path_buf()),
                ..Default::default()
            },
            Arc::new(ToolRouter::new()),
        )
    }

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

    // Pre-seed lib_symbols so ensure_lib_symbol short-circuits without KiCad
    // (precedent: sch_components.rs add_schematic_component_hides_power_reference).
    const DEVICE_R: &str = "    (symbol \"Device:R\"\n      (property \"Reference\" \"R\" (at 0 0 0))\n      (property \"Value\" \"R\" (at 0 0 0))\n    )\n";
    const DEVICE_WITH_DEFAULTS: &str = "    (symbol \"Device:WITH_DEFAULTS\"\n      (property \"Reference\" \"U\" (at 0 0 0))\n      (property \"Value\" \"Library Default\" (at 0 0 0))\n      (property \"Footprint\" \"Package_DIP:DIP-8_W7.62mm\" (at 0 0 0) hide)\n    )\n";

    fn seeded_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("place.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  (lib_symbols\n{DEVICE_R}{DEVICE_WITH_DEFAULTS}  )\n)\n"
            ),
        )
        .unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn batch_place_components_dedupes_lib_symbols() {
        let (_d, path) = seeded_schematic();
        let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1" },
                    { "lib_id": "Device:R", "x": 110.0, "y": 100.0, "reference": "R2" }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let sch = cse::Schematic::load(&path).unwrap();
        assert!(sch.symbols.by_reference("R1").is_some());
        assert!(sch.symbols.by_reference("R2").is_some());

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after.matches("(symbol \"Device:R\"").count(),
            1,
            "lib_symbols entry must not be duplicated: {after}"
        );
        assert!(
            !after
                .lines()
                .any(|line| line.ends_with(' ') || line.ends_with('\t')),
            "batch placement must not leave trailing whitespace: {after:?}"
        );
    }

    #[tokio::test]
    async fn batch_place_components_carries_custom_fields_and_enriches_lcsc() {
        let (_d, path) = seeded_schematic();
        let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    {
                        "lib_id": "Device:R",
                        "x": 100.0,
                        "y": 100.0,
                        "reference": "R1",
                        "lcsc_id": "C12345",
                        "fields": { "Manufacturer": "Yageo", "Tolerance": "1%" }
                    }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let sch = cse::Schematic::load(&path).unwrap();
        let r1 = sch.symbols.by_reference("R1").unwrap();
        assert_eq!(r1.property("LCSC"), Some("C12345"));
        assert_eq!(r1.property("Manufacturer"), Some("Yageo"));
        assert_eq!(r1.property("Tolerance"), Some("1%"));
    }

    /// Each placed entry with an LCSC number carries the catalog's report;
    /// one without has none (#209).
    #[tokio::test]
    #[cfg(feature = "jlcpcb")]
    async fn batch_place_components_reports_the_catalog_per_entry() {
        let (dir, path) = seeded_schematic();
        let db_path = dir.path().join("jlcpcb.db");
        std::fs::write(&db_path, "not a database").unwrap();
        let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1", "lcsc_id": "C12345" },
                    { "lib_id": "Device:R", "x": 110.0, "y": 100.0, "reference": "R2" }
                ]
            }),
            &ctx_with_catalog(&db_path),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let body: serde_json::Value = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        };
        let placed = body["placed"].as_array().expect("placed");
        assert_eq!(placed.len(), 2, "{body}");
        assert_eq!(placed[0]["lcsc_catalog"]["read"], false, "{body}");
        assert!(placed[0]["lcsc_catalog"]["reason"]
            .as_str()
            .unwrap()
            .starts_with("cannot read the catalog at "));
        assert!(placed[1].get("lcsc_catalog").is_none(), "{body}");
    }

    /// An entry without `reference` keeps the stock library prefix (#669).
    // Holds the env guard across awaits on purpose; see the note on
    // `sch_components::tests`.
    #[allow(clippy::await_holding_lock)]
    #[tokio::test]
    async fn batch_place_without_reference_keeps_library_prefix() {
        let (dir, _env) = crate::tools::stock_reference_prefix_libraries();
        let path = dir.path().join("prefix.kicad_sch");
        std::fs::write(&path, crate::tools::blank_schematic_template()).unwrap();
        let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:R", "x": 101.6, "y": 101.6 },
                    { "lib_id": "power:PWR_FLAG", "x": 127.0, "y": 101.6 }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        assert_eq!(
            crate::tools::placed_references(&path),
            vec![
                ("Device:R".into(), "R?".into(), vec!["R?".into()]),
                (
                    "power:PWR_FLAG".into(),
                    "#FLG?".into(),
                    vec!["#FLG?".into()]
                ),
            ]
        );
    }

    /// By default each placed part is a compact entry; `verbose` restores the
    /// full readback (#114).
    #[tokio::test]
    async fn batch_placement_is_compact_unless_verbose() {
        let place = |verbose: bool| {
            let (dir, path) = seeded_schematic();
            async move {
                let result = handle_batch_place_components(
                    &json!({
                        "schematic": path.display().to_string(),
                        "verbose": verbose,
                        "components": [
                            { "lib_id": "Device:WITH_DEFAULTS", "x": 100.0, "y": 100.0, "reference": "U1" }
                        ]
                    }),
                    &test_ctx(),
                )
                .await
                .unwrap();
                drop(dir);
                assert!(!result.is_error, "{result:?}");
                let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                    panic!("expected JSON text")
                };
                (
                    text.len(),
                    serde_json::from_str::<serde_json::Value>(text).unwrap(),
                )
            }
        };
        let (compact_len, compact) = place(false).await;
        let entry = &compact["placed"][0];
        assert_eq!(entry["reference"], "U1");
        assert_eq!(entry["lib_id"], "Device:WITH_DEFAULTS");
        assert_eq!(entry["value"], "Library Default");
        assert!(entry["uuid"].is_string());
        for absent in ["fields", "units", "instance_paths", "added", "schematic"] {
            assert!(entry.get(absent).is_none(), "{absent} in {entry}");
        }
        assert_eq!(compact["placed_count"], 1);

        let (verbose_len, verbose) = place(true).await;
        assert!(verbose["placed"][0]["units"].is_array());
        assert!(
            compact_len * 2 < verbose_len,
            "compact {compact_len} B vs verbose {verbose_len} B"
        );
    }

    #[tokio::test]
    async fn batch_placement_uses_library_fields_and_per_entry_overrides() {
        let (_d, path) = seeded_schematic();
        let result = handle_batch_place_components(
            &json!({
                "verbose": true,
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:WITH_DEFAULTS", "x": 100.0, "y": 100.0, "reference": "U1" },
                    { "lib_id": "Device:WITH_DEFAULTS", "x": 120.0, "y": 100.0, "reference": "U2",
                      "value": "Explicit Value", "footprint": "Package_DIP:DIP-14_W7.62mm" }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected JSON text")
        };
        let response: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(response["placed"][0]["fields"]["Value"], "Library Default");
        assert_eq!(
            response["placed"][0]["fields"]["Footprint"],
            "Package_DIP:DIP-8_W7.62mm"
        );
        assert_eq!(response["placed"][1]["fields"]["Value"], "Explicit Value");
        assert_eq!(
            response["placed"][1]["fields"]["Footprint"],
            "Package_DIP:DIP-14_W7.62mm"
        );
    }

    #[tokio::test]
    async fn batch_place_components_collects_per_item_errors() {
        let (_d, path) = seeded_schematic();
        let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1" },
                    { "lib_id": "Nonexistent_xyzzy:Foo", "x": 110.0, "y": 100.0, "reference": "R2" },
                    { "lib_id": "Device:R", "x": 120.0, "y": 100.0, "reference": "R3" }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text"),
        };
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["placed_count"], 2);
        assert_eq!(parsed["errors"].as_array().unwrap().len(), 1);
        assert_eq!(parsed["failures"][0]["index"], 1);
        assert_eq!(parsed["outcome"]["status"], "partial");
        assert_eq!(parsed["outcome"]["requested"], 3);
        assert_eq!(parsed["outcome"]["completed"], 2);
        assert_eq!(parsed["outcome"]["failed"], 1);
        assert_eq!(parsed["outcome"]["retry"]["scope"], "failed_items");
        assert_eq!(parsed["outcome"]["retry"]["item_indexes"], json!([1]));

        let sch = cse::Schematic::load(&path).unwrap();
        assert!(sch.symbols.by_reference("R1").is_some());
        assert!(sch.symbols.by_reference("R3").is_some());
        assert!(sch.symbols.by_reference("R2").is_none());
    }

    /// Per-component `mirror` reaches the file, and a misspelled axis refuses
    /// only its own entry — the batch's other placements still land, as they
    /// do for every other per-item problem here. Silently placing the third
    /// symbol unmirrored would be the failure the argument exists to end
    /// (#450).
    #[tokio::test]
    async fn batch_place_components_mirrors_per_component_and_refuses_a_bad_axis() {
        let (_d, path) = seeded_schematic();
        let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Device:R", "x": 100.0, "y": 100.0, "reference": "R1" },
                    { "lib_id": "Device:R", "x": 110.0, "y": 100.0, "reference": "R2", "mirror": "y" },
                    { "lib_id": "Device:R", "x": 120.0, "y": 100.0, "reference": "R3", "mirror": "Y" }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text"),
        };
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["placed_count"], 2);
        assert_eq!(parsed["errors"].as_array().unwrap().len(), 1);

        let sch = cse::Schematic::load(&path).unwrap();
        assert!(sch.symbols.by_reference("R3").is_none());
        assert_eq!(
            sch.symbols.by_reference("R1").unwrap().mirror.as_deref(),
            None
        );
        assert_eq!(
            sch.symbols.by_reference("R2").unwrap().mirror.as_deref(),
            Some("y")
        );
    }

    #[tokio::test]
    async fn batch_place_components_total_failure_sets_is_error() {
        let (_d, path) = seeded_schematic();
        let before = std::fs::read(&path).unwrap();
        let result = handle_batch_place_components(
            &json!({
                "schematic": path.display().to_string(),
                "components": [
                    { "lib_id": "Nonexistent_xyzzy:Foo", "x": 100.0, "y": 100.0, "reference": "R1" }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{result:?}");
        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text,
            _ => panic!("expected text"),
        };
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed["outcome"]["status"], "failed");
        assert_eq!(parsed["outcome"]["retry"]["scope"], "whole_request");
        assert_eq!(parsed["failures"][0]["kind"], "plan_blocked", "{parsed}");
        assert!(parsed.get("error").is_none(), "{parsed}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// Six single-pin instances of a synthetic part, positioned so that
    /// connecting them by pin pairs produces a T-junction on the second pair.
    /// R4's pin lies on the R1-R2 route, so a label `N` on R1 and R4 puts it on
    /// R1's net already: without it, that route would join R4 (#887).
    fn multi_point_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let pin_def = "\t\t\t(pin passive line (at 0 0 0) (length 0)\n\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t)\n";
        let lib_sym = format!("\t\t(symbol \"Test:PT\"\n{pin_def}\t\t)\n");
        let inst = |reference: &str, x: f64, y: f64, uuid: &str| {
            format!(
                "\t(symbol\n\t\t(lib_id \"Test:PT\")\n\t\t(at {x} {y} 0)\n\t\t(uuid \"{uuid}\")\n\t\t(property \"Reference\" \"{reference}\"\n\t\t\t(at {x} {y} 0)\n\t\t)\n\t)\n"
            )
        };
        let label = |x: f64, y: f64| format!("\t(label \"N\"\n\t\t(at {x} {y} 0)\n\t)\n");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20250610)\n\t(generator \"konnect\")\n\t(uuid \"3af69a4c-1faa-40bd-91dc-c4fc245c4cbd\")\n\t(lib_symbols\n{}\t)\n{}{}{}{}{}{}{}{})\n",
                lib_sym,
                label(100.0, 100.0),
                label(110.0, 100.0),
                inst("R1", 100.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000001"),
                inst("R2", 120.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000002"),
                inst("R3", 110.0, 80.0, "aaaaaaaa-0000-0000-0000-000000000003"),
                inst("R4", 110.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000004"),
                inst("R5", 200.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000005"),
                inst("R6", 220.0, 100.0, "aaaaaaaa-0000-0000-0000-000000000006"),
            ),
        )
        .unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn batch_connect_pins_dedupes_junction_and_collects_errors() {
        // R3-R4's wire T-lands on R1-R2's wire at (110, 100) -- without the
        // STEP 1 fix, processing the third connection re-detects that same
        // T-junction from the raw wire list and inserts a second dot.
        let (_d, path) = multi_point_schematic();
        let result = handle_batch_connect_pins(
            &json!({
                "schematic": path.display().to_string(),
                "connections": [
                    { "ref1": "R1", "pin1": "1", "ref2": "R2", "pin2": "1" },
                    { "ref1": "R3", "pin1": "1", "ref2": "R4", "pin2": "1" },
                    { "ref1": "R5", "pin1": "1", "ref2": "R6", "pin2": "1" },
                    { "ref1": "Rbad", "pin1": "1", "ref2": "R6", "pin2": "1" }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            after.matches("(junction").count(),
            1,
            "the T-junction at (110, 100) must not be re-inserted: {after}"
        );

        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text"),
        };
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["connected_count"], 3);
        assert_eq!(parsed["errors"].as_array().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod midwire_pin_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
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

    /// U1 has a single pin at (100,80), sitting strictly mid-segment on a wire
    /// from (90,80) to (110,80).
    fn midwire_schematic(with_junction: bool) -> (tempfile::TempDir, std::path::PathBuf) {
        let junction = if with_junction {
            "\t(junction (at 100 80) (diameter 0) (color 0 0 0 0) (uuid \"j1\"))\n"
        } else {
            ""
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("midwire.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Test:P1\"\n\t\t\t(symbol \"P1_1_1\"\n\t\t\t\t(pin passive line (at 0 0 0) (length 2.54)\n\t\t\t\t\t(name \"~\" (effects (font (size 1.27 1.27))))\n\t\t\t\t\t(number \"1\" (effects (font (size 1.27 1.27))))\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t)\n\t(wire\n\t\t(pts (xy 90 80) (xy 110 80))\n\t\t(uuid \"w1\")\n\t)\n{junction}\t(symbol\n\t\t(lib_id \"Test:P1\")\n\t\t(at 100 80 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\"\n\t\t\t(at 100 75 0)\n\t\t)\n\t)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n"
            ),
        )
        .unwrap();
        (dir, path)
    }

    /// KiCad connects a pin mid-wire only through a junction dot; the
    /// validator must mirror that instead of demanding a wire endpoint.
    #[tokio::test]
    async fn midwire_pin_connects_with_junction_only() {
        for (with_junction, expect_valid) in [(true, true), (false, false)] {
            let (_d, path) = midwire_schematic(with_junction);
            let result = handle_validate_component_connections(
                &json!({ "schematic": path.display().to_string() }),
                &test_ctx(),
            )
            .await
            .unwrap();
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("expected text content");
            };
            let body: serde_json::Value = serde_json::from_str(text).unwrap();
            assert_eq!(
                body["valid"].as_bool(),
                Some(expect_valid),
                "with_junction={with_junction}: {body}"
            );
        }
    }

    fn typed_pin_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("typed-pins.kicad_sch");
        std::fs::write(
            &path,
            r#"(kicad_sch
  (version 20260306)
  (generator "eeschema")
  (uuid "root")
  (lib_symbols
    (symbol "Test:Typed"
      (symbol "Typed_1_1"
        (pin no_connect line (at 0 0 0) (length 0)
          (name "NC" (effects (font (size 1.27 1.27))))
          (number "1" (effects (font (size 1.27 1.27)))))
        (pin power_in line (at 0 2.54 0) (length 2.54)
          (name "VDD" (effects (font (size 1.27 1.27))))
          (number "2" (effects (font (size 1.27 1.27)))))
        (pin output line (at 0 5.08 0) (length 2.54)
          (name "OUT" (effects (font (size 1.27 1.27))))
          (number "3" (effects (font (size 1.27 1.27))))))
      (symbol "Typed_2_1"
        (pin input line (at 0 7.62 0) (length 2.54)
          (name "OTHER_UNIT" (effects (font (size 1.27 1.27))))
          (number "4" (effects (font (size 1.27 1.27))))))))
  (symbol
    (lib_id "Test:Typed")
    (at 100 80 0)
    (unit 1)
    (uuid "u1")
    (property "Reference" "U1" (at 100 75 0))
    (property "Value" "Typed" (at 100 77 0)))
  (sheet_instances (path "/" (page "1"))))
"#,
        )
        .unwrap();
        (dir, path)
    }

    async fn validate_components_json(
        schematic: &std::path::Path,
        ignore_power_pins: bool,
    ) -> serde_json::Value {
        let result = handle_validate_component_connections(
            &json!({
                "schematic": schematic.display().to_string(),
                "ignore_power_pins": ignore_power_pins
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        serde_json::from_str(text).unwrap()
    }

    #[tokio::test]
    async fn declared_no_connect_and_other_unit_pins_are_not_reported() {
        let (_dir, path) = typed_pin_schematic();
        let body = validate_components_json(&path, false).await;
        let pins = body["unconnected_pins"].as_array().unwrap();

        assert_eq!(body["unconnected_count"], 2);
        assert_eq!(pins[0]["pin"], "2");
        assert_eq!(pins[0]["pin_type"], "power_in");
        assert_eq!(pins[1]["pin"], "3");
        assert_eq!(pins[1]["pin_type"], "output");
        assert!(pins.iter().all(|pin| pin["pin"] != "1"));
        assert!(pins.iter().all(|pin| pin["pin"] != "4"));
    }

    #[tokio::test]
    async fn ignore_power_pins_option_is_effective() {
        let (_dir, path) = typed_pin_schematic();
        let body = validate_components_json(&path, true).await;
        let pins = body["unconnected_pins"].as_array().unwrap();

        assert_eq!(body["unconnected_count"], 1);
        assert_eq!(pins[0]["pin"], "3");
        assert_eq!(pins[0]["pin_type"], "output");
    }
}

#[cfg(test)]
mod connect_to_net_orientation_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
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

    /// One pin per edge, plus two pins stacked on one endpoint. Placed at
    /// (100, 100): west tip (89.84, 100), east (110.16, 100), north
    /// (100, 89.84), south (100, 110.16), stack (89.84, 94.92).
    fn quad_schematic() -> (tempfile::TempDir, std::path::PathBuf) {
        let pin = |x: f64, y: f64, angle: f64, name: &str, number: &str| {
            format!(
                "        (pin passive line (at {x} {y} {angle}) (length 2.54)\n\
                 \x20         (name \"{name}\") (number \"{number}\"))\n"
            )
        };
        let body = format!(
            "{}{}{}{}{}{}",
            pin(-10.16, 0.0, 0.0, "WEST", "1"),
            pin(10.16, 0.0, 180.0, "EAST", "2"),
            pin(0.0, 10.16, 270.0, "NORTH", "3"),
            pin(0.0, -10.16, 90.0, "SOUTH", "4"),
            pin(-10.16, 5.08, 0.0, "GND", "5"),
            pin(-10.16, 5.08, 0.0, "GND", "6"),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quad.kicad_sch");
        std::fs::write(
            &path,
            format!(
                "(kicad_sch\n  (version 20250610)\n  (generator \"konnect\")\n  \
                 (uuid \"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee\")\n  (paper \"A4\")\n  \
                 (lib_symbols\n    (symbol \"Test:QUAD\"\n      (symbol \"QUAD_1_1\"\n\
                 {body}      )\n    )\n  )\n  (symbol\n    (lib_id \"Test:QUAD\")\n    \
                 (at 100 100 0)\n    (unit 1)\n    \
                 (property \"Reference\" \"U1\" (at 100 90 0))\n    \
                 (property \"Value\" \"QUAD\" (at 100 110 0))\n  )\n)\n"
            ),
        )
        .unwrap();
        (dir, path)
    }

    /// The `(at x y ROT)` and justify of the label for `net`.
    fn label_of(body: &str, net: &str) -> (String, String) {
        let start = body
            .find(&format!("(label \"{net}\""))
            .expect("label present");
        let block = &body[start..];
        let end = block.find("(uuid").unwrap_or(block.len());
        let block = &block[..end];
        let at = {
            let i = block.find("(at ").expect("at present") + 4;
            block[i..][..block[i..].find(')').unwrap()]
                .trim()
                .to_string()
        };
        let justify = match block.find("(justify ") {
            Some(j) => {
                let rest = &block[j + "(justify ".len()..];
                rest[..rest.find(')').unwrap()].trim().to_string()
            }
            None => "<none>".to_string(),
        };
        (at, justify)
    }

    async fn connect(path: &std::path::Path, net: &str, pin_number: &str) -> String {
        let result = handle_batch_connect_to_net(
            &json!({
                "schematic": path.display().to_string(),
                "net_name": net,
                "pins": [{ "reference": "U1", "pin_number": pin_number }]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        std::fs::read_to_string(path).unwrap()
    }

    /// The reported bug: a left-edge pin's label was written at rotation 0,
    /// so its text ran east across the body, over the pin names.
    #[tokio::test]
    async fn a_left_edge_pin_gets_a_label_reading_away_from_the_body() {
        let (_d, path) = quad_schematic();
        let after = connect(&path, "SWDIO", "1").await;
        assert_eq!(
            label_of(&after, "SWDIO"),
            ("89.84 100 180".into(), "right bottom".into())
        );
        assert!(copperpour_sexp::parse_sexp(&after).is_ok(), "{after}");
        assert!(
            !after
                .lines()
                .any(|line| line.ends_with(' ') || line.ends_with('\t')),
            "label insertion must not leave the symbol line's indent behind: {after:?}"
        );
    }

    #[tokio::test]
    async fn a_right_edge_pin_keeps_reading_east() {
        let (_d, path) = quad_schematic();
        let after = connect(&path, "XTAL", "2").await;
        assert_eq!(
            label_of(&after, "XTAL"),
            ("110.16 100 0".into(), "left bottom".into())
        );
    }

    /// eeschema never turns a pin-anchored label sideways, whichever way a
    /// vertical pin faces — see `pin_label_rotation`.
    #[tokio::test]
    async fn vertical_pins_keep_their_label_horizontal() {
        let (_d, path) = quad_schematic();
        let after = connect(&path, "TOP", "3").await;
        assert_eq!(label_of(&after, "TOP").0, "100 89.84 0");
        let after = connect(&path, "BOTTOM", "4").await;
        assert_eq!(label_of(&after, "BOTTOM").0, "100 110.16 0");
    }

    /// Pins on one endpoint are already connected, so one label serves them
    /// all; superimposed copies render as a smear.
    #[tokio::test]
    async fn stacked_pins_share_a_single_label() {
        let (_d, path) = quad_schematic();
        let result = handle_batch_connect_to_net(
            &json!({
                "schematic": path.display().to_string(),
                "net_name": "GND",
                "pins": [
                    { "reference": "U1", "pin_number": "5" },
                    { "reference": "U1", "pin_number": "6" }
                ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
        // Both pins are reported connected — the second is not an error.
        assert_eq!(parsed["added_count"], 2);
        assert_eq!(parsed["errors"].as_array().unwrap().len(), 0);
        assert_eq!(parsed["added"][1]["deduplicated"], json!(true));

        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(after.matches("(label \"GND\"").count(), 1, "{after}");
    }

    /// Re-running must not stack a second label on the first.
    #[tokio::test]
    async fn re_connecting_the_same_pin_adds_no_second_label() {
        let (_d, path) = quad_schematic();
        connect(&path, "SWDIO", "1").await;
        let after = connect(&path, "SWDIO", "1").await;
        assert_eq!(after.matches("(label \"SWDIO\"").count(), 1, "{after}");
    }
}

#[cfg(test)]
mod multi_unit_pin_tests {
    use crate::tools::sch_batch::tools;
    use copperpour_sexp::schematic::{
        extract_lib_pins_for_unit, extract_symbol_instances, pin_endpoint, read_schematic,
    };
    use std::io::Write;

    /// Two units of one symbol, placed 15.24mm apart. Unit 1 owns pin 1, unit 2
    /// owns pin 3; both sit at local x = -7.62 in their own unit's drawing.
    const SCH: &str = r#"(kicad_sch
	(version 20241209)
	(lib_symbols
		(symbol "74xx:74HC14"
			(symbol "74HC14_1_1"
				(pin input line (at -7.62 0 0) (length 2.54)
					(name "A" (effects (font (size 1.27 1.27))))
					(number "1" (effects (font (size 1.27 1.27))))
				)
			)
			(symbol "74HC14_2_1"
				(pin input line (at -7.62 0 0) (length 2.54)
					(name "A" (effects (font (size 1.27 1.27))))
					(number "3" (effects (font (size 1.27 1.27))))
				)
			)
		)
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 100 0)
		(unit 1)
		(property "Reference" "U1" (at 100 100 0))
		(property "Value" "74HC14" (at 100 100 0))
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 115.24 0)
		(unit 2)
		(property "Reference" "U1" (at 100 115.24 0))
		(property "Value" "74HC14" (at 100 115.24 0))
	)
)
"#;

    /// The regression: resolving a pin used the FIRST instance with a matching
    /// reference, so every pin of a multi-unit part was transformed by unit 1's
    /// placement. Two nets then landed on one coordinate and were silently
    /// shorted — no error, no warning.
    #[test]
    fn each_unit_resolves_its_own_pin_position() {
        let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        f.write_all(SCH.as_bytes()).unwrap();
        f.flush().unwrap();

        let (_c, tree) = read_schematic(f.path()).unwrap();
        let instances = extract_symbol_instances(&tree);
        let lib_syms = tree
            .find("lib_symbols")
            .map(|n| n.find_all("symbol"))
            .unwrap_or_default();

        let resolve = |number: &str| -> Option<(f64, f64)> {
            instances
                .iter()
                .filter(|i| i.reference == "U1")
                .find_map(|inst| {
                    let sym = lib_syms
                        .iter()
                        .find(|n| n.get(1).and_then(|c| c.as_str()) == Some(&inst.lib_id))?;
                    extract_lib_pins_for_unit(sym, inst.unit)
                        .into_iter()
                        .find(|p| p.number == number)
                        .map(|p| pin_endpoint(&p, inst.pin_transform()))
                })
        };

        let p1 = resolve("1").expect("unit 1 pin 1");
        let p3 = resolve("3").expect("unit 2 pin 3");

        assert!(
            (p1.1 - p3.1).abs() > 1.0,
            "unit 1 and unit 2 pins must not land on the same point \
             (got {p1:?} and {p3:?}) — that is the short this guards against"
        );
        assert!(
            (p1.1 - 100.0).abs() < 0.01,
            "unit 1 pin should sit at y=100, got {p1:?}"
        );
        assert!(
            (p3.1 - 115.24).abs() < 0.01,
            "unit 2 pin should sit at y=115.24, got {p3:?}"
        );
    }

    #[test]
    fn batch_connect_to_net_is_registered() {
        assert!(tools().iter().any(|t| t.name == "batch_connect_to_net"));
    }
}

#[cfg(test)]
mod multi_unit_field_tests {
    use super::{find_symbol_blocks, set_property_value};
    use copperpour_sexp::writer::{apply_edits, SexpEdit};

    /// A 3-unit part plus an unrelated single-unit part. Every unit repeats the
    /// reference and carries its own copy of the shared fields, which is how
    /// eeschema writes them.
    const SCH: &str = r#"(kicad_sch
	(version 20241209)
	(lib_symbols
		(symbol "74xx:74HC14"
			(property "Reference" "U")
			(property "Footprint" "")
		)
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 100 0)
		(unit 1)
		(property "Reference" "U6" (at 100 100 0))
		(property "Value" "74HC14" (at 100 100 0))
		(property "Footprint" "" (at 100 100 0))
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 115.24 0)
		(unit 2)
		(property "Reference" "U6" (at 100 115.24 0))
		(property "Value" "74HC14" (at 100 115.24 0))
		(property "Footprint" "" (at 100 115.24 0))
	)
	(symbol
		(lib_id "74xx:74HC14")
		(at 100 130.48 0)
		(unit 7)
		(property "Reference" "U6" (at 100 130.48 0))
		(property "Value" "74HC14" (at 100 130.48 0))
		(property "Footprint" "" (at 100 130.48 0))
	)
	(symbol
		(lib_id "Device:R")
		(at 200 100 0)
		(unit 1)
		(property "Reference" "R1" (at 200 100 0))
		(property "Value" "10k" (at 200 100 0))
		(property "Footprint" "" (at 200 100 0))
	)
)
"#;

    /// The regression: field lookup stopped at the first instance, so assigning
    /// a footprint to a multi-unit part left units 2..n blank. KiCad then had
    /// one part claiming two different footprints.
    #[test]
    fn field_edit_reaches_every_unit() {
        let (out, counts) =
            set_property_value(SCH, "U6", "Footprint", "Package_SO:SOIC-14", false).unwrap();
        assert_eq!(counts.updated, 3);
        assert_eq!(
            out.matches(r#"(property "Footprint" "Package_SO:SOIC-14""#)
                .count(),
            3
        );
        // The neighbouring single-unit part must be untouched.
        assert!(out.contains(r#"(property "Reference" "R1" (at 200 100 0))"#));
        assert_eq!(
            out.matches(r#"(property "Footprint" "" (at 200"#).count(),
            1
        );
    }

    #[test]
    fn single_unit_part_still_edits_once() {
        let (out, counts) = set_property_value(SCH, "R1", "Value", "15k", false).unwrap();
        assert_eq!(counts.updated, 1);
        assert_eq!(out, SCH.replacen(r#""Value" "10k""#, r#""Value" "15k""#, 1));
    }

    /// Deleting one unit's block used to leave the other six behind as orphans
    /// referencing a component the caller believes is gone.
    #[test]
    fn delete_removes_every_unit() {
        let blocks = find_symbol_blocks(SCH, "U6");
        assert_eq!(blocks.len(), 3, "expected one block per unit: {blocks:?}");

        let edits = blocks
            .iter()
            .map(|&(s, e)| SexpEdit::delete(s, e))
            .collect();
        let out = apply_edits(SCH.to_string(), edits);
        assert!(
            !out.contains(r#""Reference" "U6""#),
            "no U6 unit should survive:\n{out}"
        );
        assert!(out.contains(r#""Reference" "R1""#), "R1 must survive");
        // The lib_symbols definition is not an instance and must stay.
        assert!(out.contains(r#"(symbol "74xx:74HC14""#));
    }

    /// The blocks must not overlap, or apply_edits would splice the file wrong.
    #[test]
    fn unit_blocks_are_disjoint_and_ordered() {
        let blocks = find_symbol_blocks(SCH, "U6");
        for w in blocks.windows(2) {
            assert!(w[0].1 <= w[1].0, "blocks overlap: {:?} {:?}", w[0], w[1]);
        }
    }
}

#[cfg(test)]
mod multi_unit_handler_tests {
    use super::*;
    use crate::tools::{ServerConfig, ToolContext};
    use copperpour_sexp::schematic::{extract_symbol_instances, read_schematic, SymbolInstance};
    use std::io::Write;
    use std::sync::Arc;

    const ECC83: &str = include_str!("../../tests/fixtures/ecc83_multiunit.kicad_sch");

    fn fixture_file() -> tempfile::NamedTempFile {
        let mut schematic = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        schematic.write_all(ECC83.as_bytes()).unwrap();
        schematic.flush().unwrap();
        schematic
    }

    fn instances(path: &std::path::Path) -> Vec<SymbolInstance> {
        let (_, tree) = read_schematic(path).unwrap();
        extract_symbol_instances(&tree)
    }

    async fn call(
        path: &std::path::Path,
        tool: &str,
        mut args: serde_json::Value,
    ) -> serde_json::Value {
        args["schematic"] = json!(path.to_str().unwrap());
        let definition = tools()
            .into_iter()
            .find(|tool_def| tool_def.name == tool)
            .unwrap();
        let context = ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::new()),
        );
        let result = (definition.handler)(&args, Arc::new(context))
            .await
            .unwrap();
        assert!(!result.is_error, "{tool} failed: {result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        serde_json::from_str(text).unwrap()
    }

    #[tokio::test]
    async fn bulk_move_moves_every_ecc83_unit_and_no_neighbor() {
        let schematic = fixture_file();
        let before = instances(schematic.path());
        let result = call(
            schematic.path(),
            "bulk_move_schematic_components",
            json!({ "references": ["U1"], "dx": 12.7, "dy": 2.54 }),
        )
        .await;
        assert_eq!(result["moved_count"], 1);
        assert_eq!(result["moved"][0]["units"], 3);

        let after = instances(schematic.path());
        for old in before.iter().filter(|instance| instance.reference == "U1") {
            let new = after
                .iter()
                .find(|instance| instance.uuid == old.uuid)
                .expect("every ECC83 unit remains placed");
            assert!((new.x - old.x - 12.7).abs() < 1e-9, "unit {} x", old.unit);
            assert!((new.y - old.y - 2.54).abs() < 1e-9, "unit {} y", old.unit);
        }
        let old_r1 = before
            .iter()
            .find(|instance| instance.reference == "R1")
            .unwrap();
        let new_r1 = after
            .iter()
            .find(|instance| instance.reference == "R1")
            .unwrap();
        assert_eq!((new_r1.x, new_r1.y), (old_r1.x, old_r1.y));
    }

    #[tokio::test]
    async fn batch_edit_updates_every_ecc83_unit() {
        let schematic = fixture_file();
        let original_r1 = instances(schematic.path())
            .into_iter()
            .find(|instance| instance.reference == "R1")
            .unwrap()
            .value;
        let result = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "edits": [{
                    "reference": "U1",
                    "value": "ECC83-TEST",
                    "footprint": "Package_DIP:DIP-9_W7.62mm"
                }]
            }),
        )
        .await;
        assert_eq!(result["updated_count"], 1);

        let after = instances(schematic.path());
        let units: Vec<_> = after
            .iter()
            .filter(|instance| instance.reference == "U1")
            .collect();
        assert_eq!(units.len(), 3);
        assert!(units.iter().all(|instance| instance.value == "ECC83-TEST"));
        assert!(units
            .iter()
            .all(|instance| instance.footprint == "Package_DIP:DIP-9_W7.62mm"));
        assert_eq!(
            after
                .iter()
                .find(|instance| instance.reference == "R1")
                .unwrap()
                .value,
            original_r1
        );
        assert_eq!(result["updated_unit_copies"], 6);
        assert_eq!(result["created_unit_copies"], 0);
        assert_eq!(result["updated"][0]["fields"][0]["updated_units"], 3);
        assert_eq!(result["updated"][0]["fields"][1]["updated_units"], 3);
    }

    #[tokio::test]
    async fn batch_edit_updates_an_existing_private_field_without_create_missing() {
        let schematic = fixture_file();
        let fixture = include_str!("../../tests/fixtures/component_fields_kicad10.kicad_sch");
        let private = r#"(property private "MPN" "MPN-679-U1""#;
        let before = fixture
            .replace(r#"(property "MPN" "MPN-679-U1""#, private)
            .replacen(
                r#"(property "Reference" "U1""#,
                "(property \"Reference\"\n\t\t\t\"U1\"",
                1,
            );
        let (start, end) = find_all_symbol_instance_blocks(&before, "U1")[0];
        let block = &before[start..end];
        let malformed = block.replacen("(at ", "(at bad-", 1);
        assert_ne!(malformed, block);
        let before = apply_edits(before, vec![SexpEdit::replace(start, end, malformed)]);
        assert_eq!(before.matches(private).count(), 3);
        std::fs::write(schematic.path(), &before).unwrap();

        let result = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({"edits": [{"reference": "U1", "fields": {"MPN": "NEW-PART"}}]}),
        )
        .await;
        assert_eq!(result["updated_unit_copies"], 3, "{result}");
        assert_eq!(result["created_unit_copies"], 0, "{result}");
        assert_eq!(
            std::fs::read_to_string(schematic.path()).unwrap(),
            before.replace(private, r#"(property private "MPN" "NEW-PART""#)
        );
    }

    #[tokio::test]
    async fn batch_edit_missing_custom_field_is_opt_in_and_multi_unit_safe() {
        let schematic = fixture_file();
        let original = std::fs::read_to_string(schematic.path()).unwrap();
        let refused = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
            }),
        )
        .await;
        assert_eq!(refused["updated_count"], 0);
        assert_eq!(refused["created_unit_copies"], 0);
        assert_eq!(
            refused["errors"],
            json!(["Field 'Tolerance' not found on 'U1'"])
        );
        assert_eq!(std::fs::read_to_string(schematic.path()).unwrap(), original);

        let created = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "create_missing": true,
                "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
            }),
        )
        .await;
        assert_eq!(created["updated_count"], 1);
        assert_eq!(created["updated_unit_copies"], 0);
        assert_eq!(created["created_unit_copies"], 3);
        assert_eq!(
            created["updated"][0]["created_fields"],
            json!(["Tolerance"])
        );
        assert_eq!(created["updated"][0]["fields"][0]["created_units"], 3);
        let committed = std::fs::read_to_string(schematic.path()).unwrap();
        assert_eq!(
            committed.matches(r#"(property "Tolerance" "1%""#).count(),
            3
        );
        let units = instances(schematic.path())
            .into_iter()
            .filter(|instance| instance.reference == "U1")
            .collect::<Vec<_>>();
        let blocks = find_all_symbol_instance_blocks(&committed, "U1");
        for ((start, end), unit) in blocks.into_iter().zip(units) {
            let block = &committed[start..end];
            let property = &block[block.find(r#"(property "Tolerance""#).unwrap()..];
            assert!(
                property.contains(&format!("(at {} {} 0)", unit.x, unit.y)),
                "unit {} field was not anchored at its own placement",
                unit.unit
            );
        }

        let repeated = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "create_missing": true,
                "edits": [{"reference": "U1", "fields": {"Tolerance": "2%"}}]
            }),
        )
        .await;
        assert_eq!(repeated["updated_unit_copies"], 3);
        assert_eq!(repeated["created_unit_copies"], 0);
        let committed = std::fs::read_to_string(schematic.path()).unwrap();
        assert_eq!(
            committed.matches(r#"(property "Tolerance" "2%""#).count(),
            3
        );
        assert!(!committed.contains(r#"(property "Tolerance" "1%""#));
    }

    #[tokio::test]
    async fn batch_edit_creates_escaped_fields_for_multiple_components() {
        let schematic = fixture_file();
        let result = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "create_missing": true,
                "edits": [
                    {"reference": "U1", "fields": {
                        "Vendor Note": "line 1\n\"quoted\"\\path",
                        "Tolerance": "5%"
                    }},
                    {"reference": "R1", "fields": {"Tolerance": "1%"}}
                ]
            }),
        )
        .await;
        assert_eq!(result["updated_count"], 2);
        assert_eq!(result["created_unit_copies"], 7);
        assert_eq!(result["errors"], json!([]));
        let committed = std::fs::read_to_string(schematic.path()).unwrap();
        assert_eq!(
            committed.matches(r#"(property "Tolerance" "5%""#).count(),
            3
        );
        assert_eq!(
            committed.matches(r#"(property "Tolerance" "1%""#).count(),
            1
        );
        assert_eq!(
            committed
                .matches(r#"(property "Vendor Note" "line 1\n\"quoted\"\\path""#)
                .count(),
            3
        );
        read_schematic(schematic.path()).expect("escaped property remains valid KiCad syntax");
    }

    #[tokio::test]
    async fn batch_edit_rejects_non_string_reference_and_duplicate_assignments() {
        let schematic = fixture_file();
        let original = std::fs::read_to_string(schematic.path()).unwrap();
        let result = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "create_missing": true,
                "edits": [
                    {"reference": "U1", "fields": {
                        "Count": 3,
                        "Reference": "U99",
                        "Value": "first"
                    }},
                    {"reference": "U1", "value": "second"}
                ]
            }),
        )
        .await;
        assert_eq!(result["updated_count"], 1);
        assert_eq!(result["created_unit_copies"], 0);
        assert_eq!(result["updated_unit_copies"], 3);
        let errors = result["errors"].as_array().unwrap();
        assert!(errors
            .iter()
            .any(|error| error.as_str().unwrap().contains("must have a string value")));
        assert!(errors
            .iter()
            .any(|error| error.as_str().unwrap().contains("cannot be edited")));
        assert!(errors
            .iter()
            .any(|error| error.as_str().unwrap().contains("Duplicate assignment")));

        let committed = std::fs::read_to_string(schematic.path()).unwrap();
        assert_eq!(
            committed.matches(r#"(property "Reference" "U1""#).count(),
            3
        );
        assert_eq!(committed.matches(r#"(property "Value" "first""#).count(), 3);
        assert!(!committed.contains(r#"(property "Value" "second""#));
        assert_ne!(
            committed, original,
            "the valid first assignment still applies"
        );
    }

    #[tokio::test]
    async fn batch_edit_repairs_a_partially_populated_multi_unit_field() {
        let schematic = fixture_file();
        call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "create_missing": true,
                "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
            }),
        )
        .await;

        let content = std::fs::read_to_string(schematic.path()).unwrap();
        let first_unit = find_all_symbol_instance_blocks(&content, "U1")[0];
        let relative = content[first_unit.0..first_unit.1]
            .find(r#"(property "Tolerance" "1%""#)
            .unwrap();
        let property_start = first_unit.0 + relative;
        let (_, property_end) =
            copperpour_sexp::writer::find_balanced_block(&content, property_start)
                .expect("the inserted property is balanced");
        let partial = apply_edits(
            content,
            vec![SexpEdit::delete(property_start, property_end)],
        );
        std::fs::write(schematic.path(), partial).unwrap();

        let repaired = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "create_missing": true,
                "edits": [{"reference": "U1", "fields": {"Tolerance": "2%"}}]
            }),
        )
        .await;
        assert_eq!(repaired["updated_unit_copies"], 2);
        assert_eq!(repaired["created_unit_copies"], 1);
        assert_eq!(repaired["updated"][0]["fields"][0]["updated_units"], 2);
        assert_eq!(repaired["updated"][0]["fields"][0]["created_units"], 1);
        let committed = std::fs::read_to_string(schematic.path()).unwrap();
        assert_eq!(
            committed.matches(r#"(property "Tolerance" "2%""#).count(),
            3
        );
    }

    #[tokio::test]
    async fn batch_edit_preserves_crlf_when_creating_fields() {
        let mut schematic = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        let crlf = ECC83.replace('\n', "\r\n");
        schematic.write_all(crlf.as_bytes()).unwrap();
        schematic.flush().unwrap();

        let result = call(
            schematic.path(),
            "batch_edit_schematic_components",
            json!({
                "create_missing": true,
                "edits": [{"reference": "U1", "fields": {"Tolerance": "1%"}}]
            }),
        )
        .await;
        assert_eq!(result["created_unit_copies"], 3);
        let committed = std::fs::read_to_string(schematic.path()).unwrap();
        assert!(!committed.replace("\r\n", "").contains('\n'));
        assert_eq!(
            committed.matches("\r\n\t\t(property \"Tolerance\"").count(),
            3
        );
    }

    #[test]
    fn batch_edit_candidate_refuses_a_concurrent_revision() {
        let schematic = fixture_file();
        let expected = read_consistent(schematic.path()).unwrap();
        let (candidate, counts) =
            set_property_value(&expected, "U1", "Tolerance", "1%", true).unwrap();
        assert_eq!(counts.added, 3);

        let external = format!("{expected}\n; external edit\n");
        std::fs::write(schematic.path(), &external).unwrap();
        let error = write_atomic_if_unchanged(schematic.path(), &expected, &candidate).unwrap_err();
        assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
        assert_eq!(std::fs::read_to_string(schematic.path()).unwrap(), external);
    }

    #[tokio::test]
    async fn both_reference_delete_tools_remove_every_ecc83_unit() {
        for tool in ["batch_delete", "batch_delete_schematic_components"] {
            let schematic = fixture_file();
            let result = call(schematic.path(), tool, json!({ "references": ["U1"] })).await;
            assert_eq!(result["deleted_count"], 1, "{tool}: {result}");

            let after = instances(schematic.path());
            assert!(
                after.iter().all(|instance| instance.reference != "U1"),
                "{tool} left an ECC83 unit"
            );
            assert!(
                after.iter().any(|instance| instance.reference == "R1"),
                "{tool} removed a neighbor"
            );
            let content = std::fs::read_to_string(schematic.path()).unwrap();
            assert!(
                content.contains(r#"(symbol "ecc83-pp:ECC83""#),
                "{tool} removed the embedded library definition"
            );
        }
    }
}

#[cfg(test)]
mod add_text_placement_tests {
    use super::{schematic_text_justify, tools};
    use crate::mcp::protocol::CallToolResult;
    use crate::tools::ToolContext;
    use serde_json::json;
    use std::io::Write;
    use std::sync::Arc;

    const SCH: &str = "(kicad_sch\n\t(version 20260306)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Device:R\"\n\t\t\t(property \"Reference\" \"R\")\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(at 100 80 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"R1\"\n\t\t\t(at 100 75 0)\n\t\t)\n\t)\n\t(sheet_instances\n\t\t(path \"/\" (page \"1\"))\n\t)\n)\n";

    async fn add_text_inner(text: &str, justify: Option<&str>) -> (String, CallToolResult) {
        let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        f.write_all(SCH.as_bytes()).unwrap();
        f.flush().unwrap();

        let def = tools()
            .into_iter()
            .find(|t| t.name == "add_schematic_text")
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
        let router = Arc::new(crate::router::ToolRouter::new());
        let ctx = Arc::new(ToolContext::new(cfg, router));
        let mut args = json!({
            "schematic": f.path().to_str().unwrap(),
            "text": text, "x": 30.0, "y": 114.3
        });
        if let Some(j) = justify {
            args["justify"] = json!(j);
        }
        let result = (def.handler)(&args, ctx).await.unwrap();
        (std::fs::read_to_string(f.path()).unwrap(), result)
    }

    async fn add_text(text: &str) -> String {
        add_text_inner(text, None).await.0
    }

    async fn add_text_justified(text: &str, justify: &str) -> String {
        add_text_inner(text, Some(justify)).await.0
    }

    async fn add_text_result(text: &str, justify: &str) -> CallToolResult {
        add_text_inner(text, Some(justify)).await.1
    }

    /// The regression: the text was spliced in at the file's last `)`, which
    /// puts it *after* the symbol instances and `sheet_instances`. KiCad 10
    /// requires instances last and rejects the whole file — "Failed to load
    /// schematic", with no hint as to which element is misplaced.
    #[tokio::test]
    async fn text_goes_before_the_symbol_instances() {
        let out = add_text("hello").await;
        let text_at = out.find("(text \"hello\"").expect("text written");
        let sym_at = out.find("(symbol\n\t\t(lib_id").expect("instance present");
        let sheets_at = out
            .find("(sheet_instances")
            .expect("sheet_instances present");
        assert!(
            text_at < sym_at && text_at < sheets_at,
            "text must precede symbol instances (text {text_at}, symbol {sym_at})"
        );
        // and it must land after lib_symbols, not inside it
        assert!(text_at > out.find("(lib_symbols").unwrap());
    }

    /// The other half of the same incident: the content was written with the
    /// newline as a literal byte inside the quoted string. KiCad wants the
    /// two-character escape and refuses the file otherwise.
    #[tokio::test]
    async fn multiline_text_escapes_its_newlines() {
        let out = add_text("line one\nline two").await;
        let text_at = out
            .find(r#"(text "line one\nline two""#)
            .expect("newline must be written as an escape, not a raw byte");
        assert!(text_at < out.find("(symbol\n\t\t(lib_id").unwrap());
    }

    #[tokio::test]
    async fn quotes_backslashes_and_tabs_are_escaped() {
        let out = add_text("a \"b\" c\\d\te").await;
        assert!(out.contains(r#"(text "a \"b\" c\\d\te""#), "got:\n{out}");
    }

    async fn add_text_formatted(text: &str, extra: serde_json::Value) -> (String, CallToolResult) {
        let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        f.write_all(SCH.as_bytes()).unwrap();
        f.flush().unwrap();

        let def = tools()
            .into_iter()
            .find(|t| t.name == "add_schematic_text")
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
        let router = Arc::new(crate::router::ToolRouter::new());
        let ctx = Arc::new(ToolContext::new(cfg, router));
        let mut args = json!({
            "schematic": f.path().to_str().unwrap(),
            "text": text, "x": 30.0, "y": 114.3
        });
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        let result = (def.handler)(&args, ctx).await.unwrap();
        (std::fs::read_to_string(f.path()).unwrap(), result)
    }

    /// Nothing asked for, nothing written: a plain call keeps the font block it
    /// always had, so existing callers see no change.
    #[tokio::test]
    async fn an_unformatted_call_writes_only_the_size() {
        let out = add_text_formatted("plain", json!({})).await.0;
        assert!(
            out.contains("(effects (font (size 1.27 1.27)) (justify left bottom))"),
            "got:\n{out}"
        );
    }

    /// KiCad's own order inside `(font …)`: size, thickness, bold, italic,
    /// colour. Measured against its bundled demos.
    #[tokio::test]
    async fn the_font_tokens_are_written_in_kicads_order() {
        let out = add_text_formatted(
            "styled",
            json!({ "bold": true, "italic": true, "thickness": 0.4, "color": [0, 194, 194, 1] }),
        )
        .await
        .0;

        assert!(
            out.contains(
                "(font (size 1.27 1.27) (thickness 0.4) (bold yes) (italic yes) (color 0 194 194 1))"
            ),
            "got:\n{out}"
        );
    }

    /// KiCad writes the flag only when it is on, never `(bold no)`.
    #[tokio::test]
    async fn a_false_flag_writes_no_token() {
        let out = add_text_formatted("plain", json!({ "bold": false, "italic": false }))
            .await
            .0;
        assert!(!out.contains("bold"), "got:\n{out}");
        assert!(!out.contains("italic"), "got:\n{out}");
    }

    /// A colour without alpha is meant to be seen, so it defaults to opaque
    /// rather than to KiCad's transparent zero.
    #[tokio::test]
    async fn a_colour_without_alpha_is_opaque() {
        let out = add_text_formatted("red", json!({ "color": [255, 0, 0] }))
            .await
            .0;
        assert!(out.contains("(color 255 0 0 1)"), "got:\n{out}");
    }

    #[tokio::test]
    async fn a_malformed_colour_is_refused() {
        for bad in [
            json!({ "color": [255, 0] }),
            json!({ "color": [300, 0, 0] }),
            json!({ "color": [255, 0, 0, 4] }),
            json!({ "color": [1.5, 0, 0] }),
            json!({ "color": "red" }),
        ] {
            let (out, result) = add_text_formatted("bad", bad.clone()).await;
            assert!(result.is_error, "{bad} must be refused");
            assert!(
                !out.contains("(text \"bad\""),
                "a refused call must write nothing:\n{out}"
            );
        }
    }

    #[tokio::test]
    async fn a_non_positive_thickness_is_refused() {
        let (_, result) = add_text_formatted("bad", json!({ "thickness": 0.0 })).await;
        assert!(result.is_error);
    }

    /// The reported defect: with no `(justify ...)` KiCad centres the text on
    /// `x`, so a long line crosses the left page edge and vanishes from the PDF
    /// export while the .kicad_sch still reads as complete.
    #[tokio::test]
    async fn text_is_left_aligned_by_default() {
        let out = add_text("hello").await;
        assert!(
            out.contains("(effects (font (size 1.27 1.27)) (justify left bottom))"),
            "got:\n{out}"
        );
    }

    #[tokio::test]
    async fn justify_is_written_as_kicad_orders_it() {
        let out = add_text_justified("hello", "top right").await;
        assert!(
            out.contains("(justify right top)"),
            "horizontal token comes first, got:\n{out}"
        );
    }

    /// KiCad has no `center` token: centred text is text with no justify at
    /// all. This is the pre-change behaviour, still reachable on request.
    #[tokio::test]
    async fn center_writes_no_justify_token() {
        let out = add_text_justified("hello", "center").await;
        assert!(!out.contains("(justify"), "got:\n{out}");
        assert!(
            out.contains("(effects (font (size 1.27 1.27)))"),
            "got:\n{out}"
        );
    }

    #[tokio::test]
    async fn an_unknown_token_is_refused() {
        let result = add_text_result("hello", "middle").await;
        assert!(
            result.is_error,
            "an unknown alignment must not be guessed at"
        );
    }

    #[tokio::test]
    async fn two_tokens_on_one_axis_are_refused() {
        let result = add_text_result("hello", "left right").await;
        assert!(result.is_error);
    }

    #[test]
    fn justify_parsing_covers_the_shapes_kicad_writes() {
        // The five forms present in KiCad 10's own demo projects.
        for (input, expected) in [
            ("left bottom", " (justify left bottom)"),
            ("right bottom", " (justify right bottom)"),
            ("left", " (justify left)"),
            // One axis alone: the other is centred by omission.
            ("bottom", " (justify bottom)"),
            ("left top", " (justify left top)"),
            ("right", " (justify right)"),
        ] {
            assert_eq!(schematic_text_justify(input).unwrap(), expected, "{input}");
        }
        assert_eq!(schematic_text_justify("center").unwrap(), "");
        assert_eq!(
            schematic_text_justify("  BOTTOM  Left ").unwrap(),
            " (justify left bottom)"
        );
        assert!(schematic_text_justify("sideways").is_err());
        assert!(schematic_text_justify("top bottom").is_err());
    }

    /// KiCad's own serialization, from `batch_connect_kicad10.README.md`.
    const KICAD_SHEET: &str = include_str!("../../tests/fixtures/batch_connect_kicad10.kicad_sch");

    /// #828 through the served dispatch. The coordinates are the float noise
    /// older responses reported (#747); KiCad 10.0.6 resaves them, and a
    /// rotation of `90.00000000000001`, as `(at 54.61 27.94 90)` (see the
    /// README). Nothing else in KiCad's file changes.
    #[tokio::test]
    async fn the_served_dispatch_writes_the_coordinates_kicad_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sheet.kicad_sch");
        std::fs::write(&path, KICAD_SHEET).unwrap();
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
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
                "id": 828,
                "method": "tools/call",
                "params": {
                    "name": "add_schematic_text",
                    "arguments": {
                        "schematic": path.display().to_string(),
                        "text": "hi",
                        "x": 54.60999999999999,
                        "y": 27.939999999999998,
                        "rotation": 90.00000000000001
                    }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        // The response echoes the caller's values, as #807 left them.
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["x"], json!(54.60999999999999), "{body}");
        assert_eq!(body["rotation"], json!(90.00000000000001), "{body}");

        let after = std::fs::read_to_string(&path).unwrap();
        let start = after.find("(text \"hi\"").expect("text written");
        let (_, end) = copperpour_sexp::writer::find_balanced_block(&after, start).unwrap();
        assert!(
            after[start..end].contains("(at 54.61 27.94 90)"),
            "{}",
            &after[start..end]
        );
        // The splice adds a newline and indent before the block.
        let rest = format!("{}{}", &after[..start - "\n  ".len()], &after[end..]);
        assert_eq!(rest, KICAD_SHEET, "KiCad's own content is unchanged");
    }

    /// `1.8e303` is finite, but rounding scales it past `f64::MAX`, and the
    /// `inf` it becomes is not a number KiCad can load. Refused unwritten.
    #[tokio::test]
    async fn a_coordinate_rounding_cannot_represent_is_refused() {
        let (out, result) = add_text_formatted("hi", json!({ "x": 1.8e303 })).await;
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        assert_eq!(out, SCH, "nothing is written");
    }

    /// The readback against the file the bug wrote: the noisy `(at …)` is not
    /// the position requested, and KiCad's resave of it is.
    #[test]
    fn text_landed_reads_the_written_position() {
        let block = |at: &str| {
            format!("(kicad_sch (text \"hi\" (at {at}) (effects (font (size 1.27 1.27))) (uuid \"t1\")))")
        };
        let at = [54.61, 27.94, 0.0];
        let noisy = block("54.60999999999999 27.939999999999998 0");
        assert!(super::text_landed(&noisy, "t1", at).is_err());
        assert_eq!(
            super::text_landed(&block("54.61 27.94 0"), "t1", at),
            Ok(())
        );
        assert!(super::text_landed(&block("54.61 27.94 0"), "t2", at).is_err());
    }
}

/// `add_schematic_text` was not the only handler splicing at the file's last
/// `)`. `batch_connect_to_net` and `connect_to_net` did the same, and a label
/// or wire written after the symbol instances breaks the file exactly as #156
/// described — KiCad reports only "Failed to load schematic", and because the
/// file no longer loads, `kicad-cli erc` leaves a stale report in place.
#[cfg(test)]
mod insert_order_tests {
    use crate::tools::sch_wiring::insert_before_close;

    const SCH: &str = "(kicad_sch\n\t(lib_symbols\n\t\t(symbol \"Device:R\")\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(uuid \"u1\")\n\t)\n\t(sheet_instances\n\t\t(path \"/\" (page \"1\"))\n\t)\n)\n";

    #[test]
    fn labels_land_before_the_symbol_instances() {
        let out = insert_before_close(SCH, "\n  (label \"NET\" (at 10 10 0))");
        let label = out.find("(label \"NET\"").expect("label written");
        let inst = out.find("(symbol\n\t\t(lib_id").expect("instance present");
        assert!(
            label < inst,
            "a label after the instances makes the file unloadable:\n{out}"
        );
        assert!(
            !out.contains(")(symbol"),
            "elements must not be glued: {out}"
        );
        assert!(
            !out.lines()
                .any(|line| line.ends_with(' ') || line.ends_with('\t')),
            "insertion must consume the target line's indent: {out:?}"
        );
    }

    /// The old splice point, for contrast: the file's final `)` sits after
    /// everything, so anything inserted there lands last.
    #[test]
    fn the_old_final_paren_splice_would_land_after_the_instances() {
        let close = SCH.rfind(')').unwrap();
        let inst = SCH.find("(symbol\n\t\t(lib_id").unwrap();
        assert!(
            close > inst,
            "this test is meaningless if the last paren precedes the instances"
        );
    }
}

#[cfg(test)]
mod bulk_move_no_connect_tests {
    use super::*;
    use crate::mcp::{error::extract_error_kind, protocol::ToolContent};
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
    use std::sync::Arc;

    const CARRY: &str = include_str!("../../tests/fixtures/no_connect_carry_kicad10.kicad_sch");
    const R2_MARKER: &str = "1a251b9a-30be-43fa-bf5f-04706ed82788";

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

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("carry.kicad_sch");
        std::fs::write(&path, CARRY).unwrap();
        (directory, path)
    }

    fn text(result: &CallToolResult) -> serde_json::Value {
        let ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text result");
        };
        serde_json::from_str(text).unwrap()
    }

    /// A bulk shift reconciles junctions like the single-component move, so it
    /// owes the markers the same trip (#626).
    #[tokio::test]
    async fn a_bulk_shift_carries_the_marker_and_adds_no_dot() {
        let (_directory, path) = fixture();
        // R2 pin 1 goes from (158.75, 156.21) to (154.94, 160.02), mid-span on
        // the NETB wire — the same arrival the single-component move lands on.
        let result = handle_bulk_move(
            &json!({ "schematic": path, "references": ["R2"], "dx": -3.81, "dy": 3.81 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let response = text(&result);

        assert_eq!(response["no_connects_moved_count"], 1, "{response}");
        assert_eq!(
            response["no_connects_moved"][0]["uuid"], R2_MARKER,
            "{response}"
        );
        assert_eq!(
            response["no_connects_moved"][0]["to"],
            json!({ "x": 154.94, "y": 160.02 }),
            "{response}"
        );
        assert_eq!(response["junctions_added_count"], 0, "{response}");

        let committed = std::fs::read_to_string(&path).unwrap();
        assert!(committed.contains("(at 154.94 160.02)"), "{committed}");
    }

    #[tokio::test]
    async fn a_bulk_shift_that_cannot_follow_a_marker_writes_nothing() {
        let (_directory, path) = fixture();
        // R3 alone leaves R5 pin 1 behind under the marker they share.
        let result = handle_bulk_move(
            &json!({ "schematic": path, "references": ["R3"], "dx": -12.7, "dy": 0 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error, "{result:?}");
        assert_eq!(
            extract_error_kind(&result),
            Some("ambiguous_target".to_string()),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), CARRY);
    }
}

/// #202: `bulk_move` shifted only the symbol's own `(at …)`. Property `(at …)`
/// coordinates are absolute in `.kicad_sch`, so Reference and Value text
/// stayed at the old location while the symbol moved away. The typed path
/// (`move_schematic_component` → `Symbol::translate`) always translated the
/// properties too — this was the second, text-based implementation that never
/// got the fix.
#[cfg(test)]
mod bulk_move_field_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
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

    /// One symbol with Reference and Value at eeschema-style offsets beside
    /// it. Reference carries a rotation, which must survive the move.
    const SCH: &str = "(kicad_sch\n\t(version 20250610)\n\t(generator \"eeschema\")\n\t(uuid \"root\")\n\t(lib_symbols\n\t\t(symbol \"Device:R\"\n\t\t\t(property \"Reference\" \"R\" (at 0 0 0))\n\t\t)\n\t)\n\t(symbol\n\t\t(lib_id \"Device:R\")\n\t\t(at 101.6 101.6 0)\n\t\t(unit 1)\n\t\t(uuid \"sym-1\")\n\t\t(property \"Reference\" \"R1\"\n\t\t\t(at 105.232 100.33 90)\n\t\t\t(effects (font (size 1.27 1.27)))\n\t\t)\n\t\t(property \"Value\" \"10k\"\n\t\t\t(at 105.232 102.87 0)\n\t\t)\n\t\t(instances\n\t\t\t(project \"p\"\n\t\t\t\t(path \"/root\" (reference \"R1\") (unit 1))\n\t\t\t)\n\t\t)\n\t)\n\t(sheet_instances (path \"/\" (page \"1\")))\n)\n";

    /// The placed symbol's `(at …)` and each property's, read back from the
    /// written file. Numeric, so a float-formatting change can't break the
    /// test and a wrong coordinate can't hide behind one.
    fn positions(sch: &str) -> (Vec<f64>, Vec<(String, Vec<f64>)>) {
        let tree = copperpour_sexp::parse_sexp(sch).expect("parses");
        let symbol = tree
            .children()
            .unwrap()
            .iter()
            .find(|n| n.head() == Some("symbol") && n.find("lib_id").is_some())
            .expect("placed symbol");
        let at_of = |n: &copperpour_sexp::SexpNode| -> Vec<f64> {
            let at = n.find("at").expect("(at …)");
            (1..at.children().unwrap().len())
                .filter_map(|i| at.get_f64(i))
                .collect()
        };
        let props = symbol
            .find_all("property")
            .into_iter()
            .map(|p| {
                (
                    p.get(1).and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    at_of(p),
                )
            })
            .collect();
        (at_of(symbol), props)
    }

    async fn bulk_move(dx: f64, dy: f64) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("move.kicad_sch");
        std::fs::write(&path, SCH).unwrap();
        let result = handle_bulk_move(
            &json!({ "schematic": path.to_str().unwrap(),
                     "references": ["R1"], "dx": dx, "dy": dy }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        std::fs::read_to_string(&path).unwrap()
    }

    /// #120 end to end: a dot the pin vacates is pruned, and the response says
    /// so. #315's wire-carrying move is gated on exactly this judgement.
    ///
    /// Fixture is eeschema's own output (`kicad-cli sch upgrade`), not a
    /// hand-written sheet — R1's pin sits mid-span on a wire at
    /// (120.65, 139.7) and earns the dot there. Moving R1 away must strand it.
    #[tokio::test]
    async fn bulk_move_prunes_the_junction_its_pin_vacates() {
        const SHEET: &str = include_str!("../../tests/fixtures/junction_reconcile.kicad_sch");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("j.kicad_sch");
        std::fs::write(&path, SHEET).unwrap();
        let dots = |p: &std::path::Path| -> usize {
            std::fs::read_to_string(p)
                .unwrap()
                .matches("(junction")
                .count()
        };
        assert_eq!(dots(&path), 3, "fixture starts with three dots");

        let result = handle_bulk_move(
            &json!({ "schematic": path.to_str().unwrap(),
                     "references": ["R1"], "dx": 0.0, "dy": -20.32 }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(&path).unwrap();
        assert!(
            !after.contains("(at 120.65 139.7)"),
            "the dot R1's pin left must be pruned: {after}"
        );
        // The T and the bus tee are untouched — only R1's point was in scope.
        assert_eq!(dots(&path), 2, "exactly one dot removed");
        assert!(after.contains("(at 120.65 170.18)"), "the T survives");
        assert!(after.contains("(at 260.35 140)"), "the bus tee survives");

        let body = format!("{:?}", result.content);
        assert!(
            body.contains("junctions_pruned_count"),
            "the response must report what it did: {body}"
        );
    }

    /// Every property keeps its offset from the symbol — which is the same as
    /// saying it moved by whatever the symbol actually moved.
    async fn assert_fields_follow(dx: f64, dy: f64) {
        let (before_sym, before_props) = positions(SCH);
        let after_src = bulk_move(dx, dy).await;
        let (after_sym, after_props) = positions(&after_src);

        // The handler snaps to the 1.27 grid, so the effective delta is not
        // necessarily the requested one — the fields must follow the real one.
        let (mdx, mdy) = (after_sym[0] - before_sym[0], after_sym[1] - before_sym[1]);
        assert_eq!(before_props.len(), after_props.len());
        for ((name, before), (after_name, after)) in before_props.iter().zip(&after_props) {
            assert_eq!(name, after_name, "property order preserved");
            assert!(
                (after[0] - (before[0] + mdx)).abs() < 1e-6
                    && (after[1] - (before[1] + mdy)).abs() < 1e-6,
                "'{name}' must move with the symbol (delta {mdx}, {mdy}): \
                 {before:?} -> {after:?}\n{after_src}"
            );
            // A property's own rotation is independent of a translation.
            assert_eq!(
                before.get(2),
                after.get(2),
                "'{name}' rotation must not change"
            );
        }
        assert!(copperpour_sexp::parse_sexp(&after_src).is_ok());
    }

    #[tokio::test]
    async fn field_text_moves_with_the_symbol() {
        // On-grid delta: symbol lands exactly where asked.
        assert_fields_follow(12.7, 2.54).await;
    }

    #[tokio::test]
    async fn fields_follow_the_snapped_delta_not_the_requested_one() {
        // Off-grid delta: the symbol snaps, so the fields must move by the
        // snapped amount or they drift relative to the part.
        assert_fields_follow(1.0, 0.0).await;
    }

    /// A negative move exercises the same path in the other direction.
    #[tokio::test]
    async fn field_text_follows_a_negative_move() {
        assert_fields_follow(-25.4, -12.7).await;
    }
}

#[cfg(test)]
mod bulk_move_coordinate_text_tests {
    use super::*;
    use crate::tools::{ServerConfig, ToolContext};
    use std::sync::Arc;

    const SCH: &str = include_str!("../../tests/fixtures/single_pin_nets.kicad_sch");

    /// #744: the snapped grid point is written as KiCad writes it. 132 × 1.27
    /// is `167.64000000000001` in `f64`, 110 × 1.27 is exactly `139.7`, so
    /// `#PWR002` exposed the noise and `R8` is the control. Expected text is
    /// what `kicad-cli sch upgrade --force` writes for the moved sheet.
    #[tokio::test]
    async fn bulk_move_writes_kicad_coordinate_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("move.kicad_sch");
        std::fs::write(&path, SCH).unwrap();
        let context = ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::new()),
        );
        let result = handle_bulk_move(
            &json!({ "schematic": path.to_str().unwrap(),
                     "references": ["#PWR002", "R8"], "dx": -5.08, "dy": 0.0 }),
            &context,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");

        let after = std::fs::read_to_string(&path).unwrap();
        // The symbol's own (at …), the first in its block; its fields share
        // the same point and already went through `fmt_f64`.
        let symbol_at = |reference: &str| {
            let (start, end) = find_all_symbol_instance_blocks(&after, reference)[0];
            let block = &after[start..end];
            let at = block.find("(at ").unwrap();
            block[at..at + block[at..].find(')').unwrap() + 1].to_string()
        };
        assert_eq!(symbol_at("#PWR002"), "(at 45.72 167.64 0)");
        assert_eq!(symbol_at("R8"), "(at 54.61 139.7 90)");
        // KiCad never writes more than six decimals.
        let noisy = crate::tools::long_decimals(&after);
        assert!(noisy.is_empty(), "unrounded coordinates written: {noisy:?}");

        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        let placement = |reference: &str| {
            body["moved"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["reference"] == reference)
                .unwrap()["placements"][0]
                .clone()
        };
        assert_eq!(
            placement("#PWR002"),
            json!({ "old_x": 50.8, "old_y": 167.64, "new_x": 45.72, "new_y": 167.64 })
        );
        assert_eq!(
            placement("R8"),
            json!({ "old_x": 59.69, "old_y": 139.7, "new_x": 54.61, "new_y": 139.7 })
        );
    }
}

#[cfg(test)]
mod power_symbol_connection_tests {
    use super::*;
    use crate::tools::{ServerConfig, ToolContext};
    use std::io::Write;
    use std::sync::Arc;

    /// A `power:GND` symbol dropped straight onto R1's pin 2 — no wire between
    /// them, which is how KiCad itself draws a decoupling ground. Pin 1 is
    /// genuinely unconnected.
    const SCH: &str = include_str!("../../tests/fixtures/power_symbol_on_pin.kicad_sch");

    /// The regression: the graph knew only labels, so a pin whose entire
    /// connection is a power symbol was reported unconnected.
    #[tokio::test]
    async fn a_pin_under_a_power_symbol_is_connected() {
        let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        f.write_all(SCH.as_bytes()).unwrap();
        f.flush().unwrap();

        let ctx = ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::new()),
        );
        let result = handle_validate_component_connections(
            &json!({ "schematic": f.path().to_str().unwrap() }),
            &ctx,
        )
        .await
        .unwrap();
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let s: serde_json::Value = serde_json::from_str(text).unwrap();

        let unconnected: Vec<(&str, &str)> = s["unconnected_pins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| (p["reference"].as_str().unwrap(), p["pin"].as_str().unwrap()))
            .collect();
        assert_eq!(unconnected, vec![("R1", "1")], "only pin 1 floats: {s}");
    }
}

#[cfg(test)]
mod layout_bounds_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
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

    /// The retained nodes are from KiCad 10's stock Device:R definition; the
    /// surrounding schematic is reduced to what this read-only query needs.
    fn schematic() -> &'static str {
        r#"(kicad_sch
	(version 20260206)
	(generator "eeschema")
	(lib_symbols
		(symbol "Device:R"
			(symbol "R_0_1"
				(rectangle
					(start -1.016 -2.54)
					(end 1.016 2.54)
					(stroke (width 0.254) (type default))
					(fill (type none))
				)
			)
			(symbol "R_1_1"
				(pin passive line
					(at 0 3.81 270)
					(length 1.27)
					(name "" (effects (font (size 1.27 1.27))))
					(number "1" (effects (font (size 1.27 1.27))))
				)
				(pin passive line
					(at 0 -3.81 90)
					(length 1.27)
					(name "" (effects (font (size 1.27 1.27))))
					(number "2" (effects (font (size 1.27 1.27))))
				)
			)
		)
	)
	(symbol
		(lib_id "Device:R")
		(at 100 50 0)
		(unit 1)
		(uuid "r1")
		(property "Reference" "R1" (at 102 50 90))
		(property "Value" "10k" (at 100 50 90))
	)
)
"#
    }

    fn response_json(result: &CallToolResult) -> serde_json::Value {
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text result");
        };
        serde_json::from_str(text).unwrap()
    }

    #[tokio::test]
    async fn schematic_layout_bounds_enclose_graphics_and_pin_tips() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("layout.kicad_sch");
        std::fs::write(&path, schematic()).unwrap();

        let result = handle_get_layout(
            &json!({
                "schematic": path.to_string_lossy(),
                "include_wires": false,
                "include_labels": false
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let result = response_json(&result);

        assert_eq!(result["bounds_resolved"], 1);
        assert_eq!(result["bounds_unresolved"], json!([]));
        assert_eq!(result["bounding_box"]["x_min"], 98.984);
        assert_eq!(result["bounding_box"]["x_max"], 101.016);
        assert_eq!(result["bounding_box"]["y_min"], 46.19);
        assert_eq!(result["bounding_box"]["y_max"], 53.81);
        assert_eq!(result["components"][0]["bounds"], result["bounding_box"]);
        assert_ne!(
            result["bounding_box"]["x_min"], 100.0,
            "an origin-only box reproduces the old false result"
        );
    }

    /// A real eeschema save (KiCad's ecc83 demo): U1 is placed as three units
    /// of the embedded dual triode — two identical triode units and one
    /// heater unit with different library geometry. Every placement must get
    /// its own resolved bounds from its OWN unit's drawing, or a multi-unit
    /// component reports one unit's box three times.
    #[tokio::test]
    async fn every_placed_unit_gets_bounds_from_its_own_geometry() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ecc83.kicad_sch");
        std::fs::write(
            &path,
            include_str!("../../tests/fixtures/ecc83_multiunit.kicad_sch"),
        )
        .unwrap();

        let result =
            handle_get_layout(&json!({ "schematic": path.to_string_lossy() }), &test_ctx())
                .await
                .unwrap();
        let result = response_json(&result);

        assert_eq!(result["bounds_unresolved"], json!([]), "{result}");
        let u1_boxes: Vec<(f64, f64)> = result["components"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|component| component["reference"] == "U1")
            .map(|component| {
                let bounds = &component["bounds"];
                assert!(
                    !bounds.is_null(),
                    "every U1 placement resolves bounds: {component}"
                );
                (
                    bounds["width"].as_f64().unwrap(),
                    bounds["height"].as_f64().unwrap(),
                )
            })
            .collect();
        assert_eq!(u1_boxes.len(), 3, "three placed units of U1");
        let distinct: std::collections::BTreeSet<String> = u1_boxes
            .iter()
            .map(|(w, h)| format!("{w:.3}x{h:.3}"))
            .collect();
        assert!(
            distinct.len() >= 2,
            "the heater unit's geometry differs from the triodes', so one \
             shared box means unit selection is broken: {u1_boxes:?}"
        );
    }

    #[tokio::test]
    async fn unresolved_geometry_is_named_and_its_origin_remains_covered() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("unresolved.kicad_sch");
        let source = schematic().replace(
            "\n)\n",
            "\n\t(symbol\n\t\t(lib_id \"Missing:Part\")\n\t\t(at 120 60 0)\n\t\t(unit 1)\n\t\t(uuid \"u1\")\n\t\t(property \"Reference\" \"U1\")\n\t)\n)\n",
        );
        std::fs::write(&path, source).unwrap();

        let result = handle_get_layout(&json!({"schematic": path.to_string_lossy()}), &test_ctx())
            .await
            .unwrap();
        let result = response_json(&result);

        assert_eq!(result["bounds_resolved"], 1);
        assert_eq!(result["bounds_unresolved"], json!(["U1"]));
        assert_eq!(result["components"][1]["bounds"], serde_json::Value::Null);
        assert_eq!(result["bounding_box"]["x_max"], 120.0);
        assert_eq!(result["bounding_box"]["y_max"], 60.0);
    }
}

#[cfg(test)]
mod batch_connect_options_tests {
    //! `batch_connect_to_net`'s stub, direction and label options (#701),
    //! against a KiCad-resaved sheet. Expected positions are what `main`
    //! wrote before the change; see the fixture README.
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{ServerConfig, ToolContext};
    use copperpour_sexp::schematic::LabelKind;
    use std::sync::Arc;

    const PINS: [(&str, &str); 5] = [
        ("U1", "5"),
        ("U1", "8"),
        ("U1", "4"),
        ("U2", "5"),
        ("R1", "1"),
    ];

    fn ctx() -> ToolContext {
        ToolContext::new(ServerConfig::default(), Arc::new(ToolRouter::new()))
    }

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        fixture_named("batch_connect_kicad10.kicad_sch")
    }

    fn fixture_named(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sheet.kicad_sch");
        std::fs::copy(src, &path).unwrap();
        (dir, path)
    }

    fn pins() -> Value {
        json!(PINS
            .iter()
            .map(|(r, n)| json!({ "reference": r, "pin_number": n }))
            .collect::<Vec<_>>())
    }

    fn body(result: &CallToolResult) -> Value {
        serde_json::from_str(&error_text(result)).unwrap()
    }

    async fn batch(path: &std::path::Path, options: Value) -> CallToolResult {
        let mut args = json!({ "schematic": path.display().to_string(), "pins": pins() });
        for (k, v) in options.as_object().unwrap() {
            args[k] = v.clone();
        }
        handle_batch_connect_to_net(&args, &ctx()).await.unwrap()
    }

    /// Wires, labels (kind, position, rotation) and junctions, rounded and
    /// sorted, so two files compare by what they draw rather than by UUIDs.
    fn drawing(path: &std::path::Path) -> Vec<String> {
        let (_, tree) = read_schematic(path).unwrap();
        let r = |v: f64| format!("{:.3}", v);
        let mut out: Vec<String> = extract_wires(&tree)
            .iter()
            .map(|w| format!("wire {} {} {} {}", r(w.x1), r(w.y1), r(w.x2), r(w.y2)))
            .chain(extract_labels(&tree).iter().map(|l| {
                format!(
                    "{:?} {} {} {} {}",
                    l.kind,
                    l.net,
                    r(l.x),
                    r(l.y),
                    r(l.rotation)
                )
            }))
            .chain(
                copperpour_sexp::schematic::extract_junctions(&tree)
                    .iter()
                    .map(|j| format!("junction {} {}", r(j.0), r(j.1))),
            )
            .collect();
        out.sort();
        out
    }

    fn keys(v: &Value) -> BTreeSet<&str> {
        v.as_object().unwrap().keys().map(|k| k.as_str()).collect()
    }

    fn close(a: &Value, b: f64) -> bool {
        (a.as_f64().unwrap() - b).abs() < 1e-6
    }

    /// Omitting every new option, or passing its default, writes what `main`
    /// wrote: a local label on each pin endpoint, no wire, and the same
    /// response keys.
    #[tokio::test]
    async fn defaults_keep_the_legacy_output() {
        // (x, y, rotation) of each pin's label, as main wrote them.
        let promised = [
            (116.84, 93.98, 0.0),
            (101.6, 86.36, 0.0),
            (101.6, 116.84, 0.0),
            (162.56, 93.98, 180.0),
            (59.69, 63.5, 180.0),
        ];
        for options in [
            json!({ "net_name": "N" }),
            json!({ "net_name": "N", "stub_length": 0, "direction": "auto", "label_type": "net_label" }),
        ] {
            let (_d, path) = fixture();
            let result = batch(&path, options.clone()).await;
            assert!(!result.is_error, "{result:?}");
            let body = body(&result);
            assert_eq!(
                keys(&body),
                BTreeSet::from(["net", "added", "added_count", "errors"]),
                "{options}"
            );
            for (entry, (x, y, rot)) in body["added"].as_array().unwrap().iter().zip(promised) {
                assert_eq!(
                    keys(entry),
                    BTreeSet::from(["reference", "pin", "x", "y", "rotation"])
                );
                assert!(close(&entry["x"], x) && close(&entry["y"], y), "{entry}");
                assert!(close(&entry["rotation"], rot), "{entry}");
            }

            let (_, tree) = read_schematic(&path).unwrap();
            // Only the fixture's own wire: no stub by default.
            assert_eq!(extract_wires(&tree).len(), 1, "{options}");
            let labels = extract_labels(&tree);
            assert_eq!(labels.len(), 5);
            assert!(labels.iter().all(|l| l.kind == LabelKind::NetLabel));
            for (x, y, rot) in promised {
                assert!(
                    labels
                        .iter()
                        .any(|l| copperpour_sexp::geometry::points_coincident(
                            l.x, l.y, x, y, 1e-6
                        ) && l.rotation == rot),
                    "{options}: no label at ({x}, {y}) rot {rot}"
                );
            }
        }
    }

    /// Each explicit option set draws exactly what one `connect_to_net`
    /// call per pin draws, and the positions are the ones main's
    /// `connect_to_net` wrote.
    #[tokio::test]
    async fn explicit_options_draw_what_connect_to_net_draws() {
        let single = crate::tools::sch_wiring::tools()
            .into_iter()
            .find(|t| t.name == "connect_to_net")
            .unwrap();
        // (options, first pin's promised stub end, label kind, junctions).
        // U1.5's 2.54 mm stub ends mid-span on the fixture's wire, which
        // needs a junction; the upward stub misses it.
        let cases = [
            (
                json!({ "stub_length": 2.54 }),
                (119.38, 93.98),
                LabelKind::NetLabel,
                1,
            ),
            (
                json!({ "stub_length": 2.54, "label_type": "global_label" }),
                (119.38, 93.98),
                LabelKind::GlobalLabel,
                1,
            ),
            (
                json!({ "stub_length": 5.08, "direction": "up" }),
                (116.84, 88.9),
                LabelKind::NetLabel,
                0,
            ),
        ];
        for (options, (ex, ey), kind, junctions) in cases {
            let (_d, batch_path) = fixture();
            let mut args = options.clone();
            args["net"] = json!("N");
            let result = batch(&batch_path, args.clone()).await;
            assert!(!result.is_error, "{result:?}");
            let body = body(&result);
            let first = &body["added"][0];
            assert!(
                close(&first["label"]["x"], ex) && close(&first["label"]["y"], ey),
                "{first}"
            );
            assert!(
                close(&first["wire"]["x2"], ex) && close(&first["wire"]["y2"], ey),
                "{first}"
            );

            let (_d2, single_path) = fixture();
            for (reference, pin_number) in PINS {
                let mut one = args.clone();
                one["schematic"] = json!(single_path.display().to_string());
                one["reference"] = json!(reference);
                one["pin_number"] = json!(pin_number);
                let r = (single.handler)(&one, Arc::new(ctx())).await.unwrap();
                assert!(!r.is_error, "{r:?}");
            }

            let drawn = drawing(&batch_path);
            assert_eq!(drawn, drawing(&single_path), "{options}");
            // The fixture's own wire plus one stub per pin.
            assert_eq!(
                drawn.iter().filter(|l| l.starts_with("wire ")).count(),
                6,
                "{options}"
            );
            let dots: Vec<_> = drawn
                .iter()
                .filter(|l| l.starts_with("junction "))
                .collect();
            assert_eq!(dots.len(), junctions, "{options}: {dots:?}");
            if junctions == 1 {
                assert_eq!(dots[0], "junction 119.380 93.980");
            }
            let (_, tree) = read_schematic(&batch_path).unwrap();
            assert!(
                extract_labels(&tree).iter().all(|l| l.kind == kind),
                "{options}"
            );
        }
    }

    /// A stub's label marks the spot, so running the batch again adds
    /// neither a second wire nor a second label.
    #[tokio::test]
    async fn rerunning_a_stubbed_batch_adds_nothing() {
        let (_d, path) = fixture();
        let options = json!({ "net_name": "N", "stub_length": 2.54 });
        assert!(!batch(&path, options.clone()).await.is_error);
        let before = std::fs::read_to_string(&path).unwrap();
        let result = batch(&path, options).await;
        assert!(!result.is_error, "{result:?}");
        assert!(body(&result)["added"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["deduplicated"] == json!(true) && e.get("wire").is_none()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    /// Two stubs can end on one spot, and a label of the net can already sit
    /// at a stub's end. Each pin still gets its own wire; only the label is
    /// shared. The wires are the ones main's `connect_to_net` drew, one call
    /// per pin, and KiCad's netlist puts all three pins on the net.
    #[tokio::test]
    async fn stubs_ending_on_one_label_each_get_their_wire() {
        let (_d, path) = fixture_named("batch_connect_facing_kicad10.kicad_sch");
        let args = json!({
            "schematic": path.display().to_string(),
            "net": "N",
            "stub_length": 2.54,
            "pins": [
                { "reference": "R1", "pin_number": "2" },
                { "reference": "R2", "pin_number": "1" },
                { "reference": "R2", "pin_number": "2" }
            ]
        });
        let result = handle_batch_connect_to_net(&args, &ctx()).await.unwrap();
        assert!(!result.is_error, "{result:?}");
        for entry in body(&result)["added"].as_array().unwrap() {
            assert!(entry.get("wire").is_some(), "{entry}");
            assert!(entry.get("deduplicated").is_none(), "{entry}");
        }

        let drawn = drawing(&path);
        let wires: Vec<_> = drawn.iter().filter(|l| l.starts_with("wire ")).collect();
        assert_eq!(
            wires,
            [
                "wire 67.310 63.500 69.850 63.500",
                "wire 72.390 63.500 69.850 63.500",
                "wire 80.010 63.500 82.550 63.500",
            ]
        );
        // The fixture's own label at (82.55, 63.5), and one shared at the
        // meeting point.
        let labels: Vec<_> = drawn
            .iter()
            .filter(|l| l.starts_with("NetLabel "))
            .collect();
        assert_eq!(
            labels,
            [
                "NetLabel N 69.850 63.500 0.000",
                "NetLabel N 82.550 63.500 0.000"
            ]
        );
    }

    #[tokio::test]
    async fn net_is_an_alias_that_must_agree_with_net_name() {
        let (_d, path) = fixture();
        let original = std::fs::read_to_string(&path).unwrap();
        for (options, field) in [
            (json!({ "net_name": "A", "net": "B" }), "net"),
            (json!({}), "net_name"),
        ] {
            let result = batch(&path, options.clone()).await;
            assert!(result.is_error, "{options}");
            let body = body(&result);
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                original,
                "{options}"
            );
        }
        for options in [
            json!({ "net": "A" }),
            json!({ "net_name": "A", "net": "A" }),
        ] {
            let (_d, path) = fixture();
            let result = batch(&path, options.clone()).await;
            assert!(!result.is_error, "{options}: {result:?}");
            assert_eq!(body(&result)["net"], "A");
        }
    }

    #[test]
    fn schema_refuses_a_negative_stub() {
        let def = tools()
            .into_iter()
            .find(|t| t.name == "batch_connect_to_net")
            .unwrap();
        let args = |stub: f64| json!({ "schematic": "s.kicad_sch", "net": "N", "pins": [], "stub_length": stub });
        assert!(def.input_validator.is_valid(&args(0.0)));
        assert!(def.input_validator.is_valid(&args(2.54)));
        assert!(!def.input_validator.is_valid(&args(-1.0)));
    }

    /// #747: a symbol's size is the difference of its bounds, which `f64`
    /// gets wrong in the last digits even when the bounds are clean. On
    /// KiCad's `multichannel` demo sheet the old response said
    /// `7.6200000000000045` and `20.319999999999993`.
    #[tokio::test]
    async fn layout_sizes_carry_no_float_noise() {
        let (_d, path) = fixture_named("multichannel_channel_strip.kicad_sch");
        let result = handle_get_layout(&json!({ "schematic": path.display().to_string() }), &ctx())
            .await
            .unwrap();
        let layout = body(&result);
        let noisy = crate::tools::noisy_numbers(&layout);
        assert!(noisy.is_empty(), "reported {noisy:?}");

        let size = |reference: &str, unit: u64| {
            let component = layout["components"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["reference"] == reference && c["unit"] == unit)
                .unwrap_or_else(|| panic!("{reference} unit {unit} reported"));
            (
                component["bounds"]["width"].clone(),
                component["bounds"]["height"].clone(),
            )
        };
        assert_eq!(size("C12", 1), (json!(7.62), json!(4.064)));
        assert_eq!(size("IC2", 2), (json!(20.32), json!(20.32)));
    }

    /// #747 through the served dispatch: pin positions and stub ends come back
    /// as KiCad places them, not as `54.60999999999999`. The pin positions are
    /// KiCad's ERC answer for this file, restated as literals; see the README.
    #[tokio::test]
    async fn served_responses_report_kicads_coordinates() {
        let (_d, path) = fixture();
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .expect("handler builds");
        let call = |name: &'static str, arguments: Value| {
            let handler = &handler;
            async move {
                let response = handler
                    .handle_message(json!({
                        "jsonrpc": "2.0",
                        "id": 747,
                        "method": "tools/call",
                        "params": { "name": name, "arguments": arguments }
                    }))
                    .await
                    .expect("tools/call receives a response");
                let result = response.result.expect("successful JSON-RPC response");
                assert_ne!(result["isError"], json!(true), "{name}: {result}");
                let body: Value =
                    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
                let noisy = crate::tools::noisy_numbers(&body);
                assert!(noisy.is_empty(), "{name} reported {noisy:?}");
                body
            }
        };
        // (pin, ERC position in mm, stub end 2.54 mm outward).
        let promised = [
            ("U1", "5", (116.84, 93.98), (119.38, 93.98)),
            ("U1", "8", (101.6, 86.36), (101.6, 83.82)),
            ("U1", "4", (101.6, 116.84), (101.6, 119.38)),
            ("U2", "5", (162.56, 93.98), (160.02, 93.98)),
            ("R1", "1", (59.69, 63.5), (57.15, 63.5)),
        ];

        let located = call(
            "batch_get_schematic_pin_locations",
            json!({ "schematic": path.display().to_string(), "references": ["U1", "U2", "R1"] }),
        )
        .await;
        let reported: BTreeMap<(&str, &str), &Value> = located["components"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|c| {
                let reference = c["reference"].as_str().unwrap();
                c["pins"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(move |p| ((reference, p["number"].as_str().unwrap()), p))
            })
            .collect();
        for (reference, number, (x, y), _) in promised {
            let pin = reported[&(reference, number)];
            assert_eq!(
                (&pin["x"], &pin["y"]),
                (&json!(x), &json!(y)),
                "{reference}.{number}"
            );
        }

        let added = call(
            "batch_connect_to_net",
            json!({ "schematic": path.display().to_string(), "net_name": "N",
                    "stub_length": 2.54, "pins": pins() }),
        )
        .await;
        let added = added["added"].as_array().unwrap();
        assert_eq!(added.len(), promised.len(), "{added:?}");
        for (entry, (reference, number, (x, y), (lx, ly))) in added.iter().zip(promised) {
            assert_eq!(
                entry["wire"],
                json!({ "x1": x, "y1": y, "x2": lx, "y2": ly }),
                "{reference}.{number}"
            );
            assert_eq!(entry["label"]["x"], json!(lx), "{reference}.{number}");
            assert_eq!(entry["label"]["y"], json!(ly), "{reference}.{number}");
        }
    }
}

#[cfg(test)]
mod batch_field_placement_tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;
    use std::path::Path;

    const ECC83: &str = include_str!("../../tests/fixtures/ecc83_multiunit.kicad_sch");

    fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("batch.kicad_sch");
        std::fs::write(&path, ECC83).unwrap();
        (dir, path)
    }

    async fn handler() -> McpHandler {
        McpHandler::new(ServerConfig {
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap()
    }

    async fn served(
        handler: &McpHandler,
        path: &Path,
        name: &str,
        mut args: Value,
    ) -> (bool, Value) {
        args["schematic"] = json!(path);
        let result = handler.handle_message(json!({"jsonrpc":"2.0", "id":116, "method":"tools/call", "params":{"name":name,"arguments":args}})).await.unwrap().result.unwrap();
        let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        (result["isError"].as_bool().unwrap(), body)
    }

    async fn batch(handler: &McpHandler, path: &Path, edits: Value) -> Value {
        let (error, body) = served(
            handler,
            path,
            "batch_edit_schematic_components",
            json!({"edits":edits}),
        )
        .await;
        assert!(!error, "{body}");
        body
    }

    fn placement(source: &str, reference: &str, unit: u32, field: &str) -> Value {
        let root = parse_sexp(source).unwrap();
        let symbol = root
            .find_all("symbol")
            .into_iter()
            .find(|symbol| {
                symbol.find("lib_id").is_some()
                    && symbol.find_all("property").into_iter().any(|p| {
                        p.get(1).and_then(|n| n.as_str()) == Some("Reference")
                            && p.get(2).and_then(|n| n.as_str()) == Some(reference)
                    })
                    && symbol
                        .find("unit")
                        .and_then(|u| u.get(1))
                        .and_then(|n| n.as_str().and_then(|s| s.parse::<f64>().ok()))
                        .unwrap_or(1.0)
                        == f64::from(unit)
            })
            .unwrap();
        let property = symbol
            .find_all("property")
            .into_iter()
            .find(|p| p.get(1).and_then(|n| n.as_str()) == Some(field))
            .unwrap();
        let at = property.find("at").unwrap();
        let hidden = property
            .find("hide")
            .or_else(|| property.find("effects").and_then(|e| e.find("hide")))
            .and_then(|h| h.get(1))
            .and_then(|n| n.as_str())
            == Some("yes");
        json!({"x":at.get(1).unwrap().as_str().unwrap().parse::<f64>().unwrap(),"y":at.get(2).unwrap().as_str().unwrap().parse::<f64>().unwrap(),"rotation":at.get(3).and_then(|n| n.as_str().and_then(|s| s.parse::<f64>().ok())).unwrap_or(0.0),"hide":hidden})
    }

    #[tokio::test]
    async fn batch_field_placements_move_multiple_parts_and_preserve_geometry_and_fields() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let before = extract_symbol_instances(&parse_sexp(ECC83).unwrap());
        let body = batch(&handler, &path, json!([
            {"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90,"hide":true}}},
            {"reference":"U1","unit":2.0,"field_placements":{"Value":{"x":70,"y":80}}},
            {"reference":"U1","unit":1,"field_placements":{"Reference":{"rotation":90,"hide":true}}}
        ])).await;
        assert_eq!(body["errors"], json!([]));
        assert_eq!(body["updated_count"], 3);
        let after = std::fs::read_to_string(&path).unwrap();
        let seen = placement(&after, "R1", 1, "Value");
        assert_eq!(seen, json!({"x":12.5,"y":34.5,"rotation":90.0,"hide":true}));
        let reported = &body["updated"][0]["units"][0]["field_placements"]["Value"];
        for key in ["x", "y", "rotation", "hide"] {
            assert_eq!(reported[key], seen[key], "field_placements.Value.{key}");
        }
        assert_eq!(reported["drawn_orientation"], "vertical");
        let units = body["updated"][1]["units"].as_array().unwrap();
        assert_eq!(units.len(), 3);
        assert_eq!(
            units.iter().find(|u| u["unit"] == 2).unwrap()["field_placements"]["Value"]["x"],
            70.0
        );
        for unit in [1, 3] {
            assert_eq!(
                placement(&after, "U1", unit, "Value"),
                placement(ECC83, "U1", unit, "Value")
            );
        }
        let after_instances = extract_symbol_instances(&parse_sexp(&after).unwrap());
        assert_eq!(before.len(), after_instances.len());
        for original in before {
            let current = after_instances
                .iter()
                .find(|s| s.uuid == original.uuid)
                .unwrap();
            assert_eq!(
                (current.x, current.y, current.rotation, current.unit),
                (original.x, original.y, original.rotation, original.unit)
            );
            assert_eq!(
                (&current.reference, &current.value, &current.lib_id),
                (&original.reference, &original.value, &original.lib_id)
            );
        }
    }

    #[tokio::test]
    async fn batch_field_placements_allow_later_value_dnp_and_distinct_units_on_same_part() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let body = batch(
            &handler,
            &path,
            json!([
                {"reference":"U1","unit":1,"field_placements":{"Value":{"x":20}}},
                {"reference":"U1","unit":2,"field_placements":{"Value":{"y":30}}},
                {"reference":"U1","value":"Changed","dnp":true,"fields":{"Tolerance":"1%"}}
            ]),
        )
        .await;
        assert!(
            body["errors"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e.as_str().unwrap().contains("Tolerance")),
            "{body}"
        );
        assert_eq!(body["updated_count"], 3);
        for entry in body["updated"].as_array().unwrap().iter().take(2) {
            for unit in entry["units"].as_array().unwrap() {
                assert_eq!(unit["fields"]["Value"], "Changed");
                assert_eq!(unit["dnp"], true);
            }
        }
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(placement(&after, "U1", 1, "Value")["x"], 20.0);
        assert_eq!(placement(&after, "U1", 2, "Value")["y"], 30.0);
    }

    #[tokio::test]
    async fn batch_field_placements_report_local_refusals_and_keep_successful_siblings() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let body=batch(&handler,&path,json!([
            {"reference":"U1","field_placements":{"Value":{"x":10}}},
            {"reference":"U1","unit":99,"field_placements":{"Value":{"y":10}}},
            {"reference":"R1","field_placements":{"NoSuchField":{"hide":true},"Value":{"rotation":90}}},
            {"reference":"R1","field_placements":{"Reference":{}}},
            {"reference":"NoSuchPart","field_placements":{"Value":{"hide":true}}},
            {"reference":"U1","unit":0,"value":"Must not change","dnp":true,"field_placements":{"Value":{"hide":true}}}
        ])).await;
        assert_eq!(body["updated_count"], 1, "{body}");
        assert_eq!(body["errors"].as_array().unwrap().len(), 6, "{body}");
        let after = std::fs::read_to_string(&path).unwrap();
        for unit in [1, 2, 3] {
            assert_eq!(
                placement(&after, "U1", unit, "Value"),
                placement(ECC83, "U1", unit, "Value")
            );
        }
        assert_eq!(placement(&after, "R1", 1, "Value")["rotation"], 90.0);
        let components = extract_symbol_instances(&parse_sexp(&after).unwrap());
        assert!(components
            .iter()
            .filter(|s| s.reference == "U1")
            .all(|s| s.value != "Must not change"));
    }

    #[tokio::test]
    async fn batch_field_placements_rotate_hide_and_show_every_unit_without_selecting_one() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        for hide in [true, false] {
            let body=batch(&handler,&path,json!([{"reference":"U1","field_placements":{"Value":{"rotation":90,"hide":hide}}}])).await;
            assert_eq!(body["errors"], json!([]));
            let after = std::fs::read_to_string(&path).unwrap();
            for unit in [1, 2, 3] {
                let seen = placement(&after, "U1", unit, "Value");
                let old = placement(ECC83, "U1", unit, "Value");
                assert_eq!(seen["x"], old["x"]);
                assert_eq!(seen["y"], old["y"]);
                assert_eq!(seen["rotation"], 90.0);
                assert_eq!(seen["hide"], hide);
            }
        }
    }

    #[tokio::test]
    async fn batch_field_placements_refuse_overlapping_assignments_without_losing_first() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let body=batch(&handler,&path,json!([
            {"reference":"U1","field_placements":{"Value":{"hide":true}}},
            {"reference":"U1","unit":2,"field_placements":{"Value":{"x":100},"Reference":{"hide":true}}},
            {"reference":"R1","field_placements":{"Value":{"x":50}}}
        ])).await;
        assert_eq!(body["updated_count"], 2, "{body}");
        assert_eq!(body["errors"].as_array().unwrap().len(), 1);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            placement(&after, "U1", 2, "Value")["x"],
            placement(ECC83, "U1", 2, "Value")["x"]
        );
        assert_eq!(
            placement(&after, "U1", 2, "Reference"),
            placement(ECC83, "U1", 2, "Reference")
        );
        for unit in [1, 2, 3] {
            assert_eq!(placement(&after, "U1", unit, "Value")["hide"], true);
        }
    }

    #[tokio::test]
    async fn batch_field_placements_and_single_tool_share_schemas_and_saved_results() {
        let batch_definition = tools()
            .into_iter()
            .find(|t| t.name == "batch_edit_schematic_components")
            .unwrap();
        let single = super::super::sch_components::tools()
            .into_iter()
            .find(|t| t.name == "edit_schematic_component")
            .unwrap();
        for field in ["unit", "field_placements"] {
            assert_eq!(
                batch_definition.input_schema["properties"]["edits"]["items"]["properties"][field],
                single.input_schema["properties"][field]
            );
        }
        let (_a, first) = fixture();
        let (_b, second) = fixture();
        let handler = handler().await;
        let edit = json!({"reference":"R1","field_placements":{"Value":{"x":25,"rotation":90,"hide":true}}});
        batch(&handler, &first, json!([edit.clone()])).await;
        let (error, body) = served(&handler, &second, "edit_schematic_component", edit).await;
        assert!(!error, "{body}");
        assert_eq!(
            std::fs::read(first).unwrap(),
            std::fs::read(second).unwrap()
        );
    }

    #[tokio::test]
    async fn batch_field_placements_unit_selects_text_while_dnp_reaches_every_unit() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let body=batch(&handler,&path,json!([{"reference":"U1","unit":2,"dnp":true,"field_placements":{"Value":{"hide":true}}}])).await;
        assert_eq!(body["errors"], json!([]));
        assert_eq!(body["updated"][0]["dnp"], true);
        let after = std::fs::read_to_string(&path).unwrap();
        for unit in body["updated"][0]["units"].as_array().unwrap() {
            assert_eq!(unit["dnp"], true);
        }
        assert_eq!(placement(&after, "U1", 2, "Value")["hide"], true);
        for unit in [1, 3] {
            assert_eq!(
                placement(&after, "U1", unit, "Value"),
                placement(ECC83, "U1", unit, "Value")
            );
        }
    }

    #[tokio::test]
    async fn batch_field_placements_invalid_unit_refuses_its_whole_entry_before_values_change() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let body=batch(&handler,&path,json!([{"reference":"U1","unit":0,"value":"Must not land","dnp":true,"field_placements":{"Value":{"hide":true}}}])).await;
        assert_eq!(body["updated_count"], 0);
        assert_eq!(body["errors"].as_array().unwrap().len(), 1);
        assert_eq!(std::fs::read_to_string(path).unwrap(), ECC83);
    }

    #[tokio::test]
    async fn batch_field_placements_unit_does_not_scope_dnp_and_schema_refusals_do_not_write() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let body = batch(
            &handler,
            &path,
            json!([{"reference":"U1","unit":2,"dnp":true}]),
        )
        .await;
        assert_eq!(body["updated_count"], 0);
        assert_eq!(body["errors"].as_array().unwrap().len(), 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
        for edits in [
            json!([{"reference":"R1","field_placements":{"Value":{"x":"bad"}}}]),
            json!([{"reference":"R1","field_placements":{"Value":{"offest_x":10}}}]),
            json!([{"reference":"R1","unit":1.5,"field_placements":{"Value":{"hide":true}}}]),
        ] {
            let (error, body) = served(
                &handler,
                &path,
                "batch_edit_schematic_components",
                json!({"edits":edits}),
            )
            .await;
            assert!(error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
        }
    }

    #[tokio::test]
    async fn batch_field_placements_can_place_a_custom_field_created_in_the_same_entry() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let (error,body)=served(&handler,&path,"batch_edit_schematic_components",json!({
            "create_missing":true,"edits":[{"reference":"U1","fields":{"Note":"a quoted \"note\""},"field_placements":{"Note":{"rotation":90,"hide":true}}}]
        })).await;
        assert!(!error, "{body}");
        assert_eq!(body["errors"], json!([]));
        assert_eq!(body["created_unit_copies"], 3);
        let after = std::fs::read_to_string(&path).unwrap();
        for unit in body["updated"][0]["units"].as_array().unwrap() {
            assert_eq!(unit["fields"]["Note"], "a quoted \"note\"");
            assert_eq!(unit["field_placements"]["Note"]["rotation"], 90.0);
            assert_eq!(unit["field_placements"]["Note"]["hide"], true);
            let number = unit["unit"].as_u64().unwrap() as u32;
            assert_eq!(placement(&after, "U1", number, "Note")["rotation"], 90.0);
        }
    }

    #[tokio::test]
    async fn batch_field_placements_malformed_source_refuses_all_planned_siblings() {
        let (_dir, path) = fixture();
        // Deliberately corrupt one numeric token in a disposable native fixture
        // to exercise the existing malformed-placement refusal, not a new fixture.
        let (start, end) = find_all_symbol_instance_blocks(ECC83, "R1")[0];
        let value = start + ECC83[start..end].find("(property \"Value\"").unwrap();
        let at = value + ECC83[value..end].find("(at ").unwrap();
        let at_end = at + ECC83[at..end].find(')').unwrap() + 1;
        let broken = apply_edits(
            ECC83.to_owned(),
            vec![SexpEdit::replace(at, at_end, "(at bad 20 90)".to_owned())],
        );
        std::fs::write(&path, &broken).unwrap();
        let ctx = crate::tools::ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::new()),
        );
        let result = handle_batch_edit(
            &json!({"schematic":path,"edits":[
                {"reference":"U1","value":"Must not land"},
                {"reference":"R1","field_placements":{"Value":{"rotation":90}}}
            ]}),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error, "{result:?}");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("malformed_file"),
            "{result:?}"
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
    }

    #[tokio::test]
    async fn batch_field_placements_normalises_rotation_through_served_dispatch() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let body = batch(
            &handler,
            &path,
            json!([
                {"reference": "R1", "field_placements": {"Value": {"rotation": 450}}},
                {"reference": "U1", "unit": 2, "field_placements": {"Value": {"rotation": -90}}}
            ]),
        )
        .await;
        assert_eq!(
            body["updated"][0]["units"][0]["field_placements"]["Value"]["rotation"],
            90.0
        );
        let u2 = body["updated"][1]["units"]
            .as_array()
            .unwrap()
            .iter()
            .find(|u| u["unit"] == 2)
            .unwrap();
        assert_eq!(u2["field_placements"]["Value"]["rotation"], 270.0);
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(placement(&after, "R1", 1, "Value")["rotation"], 90.0);
        assert_eq!(placement(&after, "U1", 2, "Value")["rotation"], 270.0);
    }

    #[tokio::test]
    async fn batch_field_placements_refuse_a_bad_prospective_write_before_any_entry_lands() {
        let (_dir, path) = fixture();
        BATCH_PLACEMENT_PROSPECTIVE_FAULT.with(|fault| {
            *fault.borrow_mut() = Some(("(at 12.5 34.5 90)".into(), "(at 99 34.5 90)".into()))
        });
        let ctx = crate::tools::ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::new()),
        );
        let result = handle_batch_edit(
            &json!({"schematic":path,"edits":[
                {"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90}}},
                {"reference":"U1","value":"Must not land"}
            ]}),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error, "{result:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ECC83);
    }

    #[tokio::test]
    #[ignore = "requires kicad-cli; only exports a disposable native fixture copy"]
    async fn batch_field_placements_native_kicad_keeps_component_and_net_semantics() {
        let (_dir, path) = fixture();
        let handler = handler().await;
        let output = path.with_extension("net");
        let export = || {
            let result = std::process::Command::new(
                crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
            )
            .args(["sch", "export", "netlist", "--format", "kicadsexpr", "-o"])
            .arg(&output)
            .arg(&path)
            .output()
            .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            parse_sexp(&std::fs::read_to_string(&output).unwrap()).unwrap()
        };
        let before = export();
        let body=batch(&handler,&path,json!([
            {"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90,"hide":true}}},
            {"reference":"U1","unit":2,"field_placements":{"Reference":{"x":70,"y":80,"rotation":180}}},
            {"reference":"U1","field_placements":{"Value":{"hide":true}}}
        ])).await;
        assert_eq!(body["errors"], json!([]));
        let after = export();
        for section in ["components", "libparts", "libraries", "nets"] {
            let original = before
                .find(section)
                .expect("native netlist section is present");
            let observed = after
                .find(section)
                .expect("edited netlist section is present");
            assert_eq!(original, observed, "{section}");
        }
        let svg_dir = path.parent().unwrap().join("svg");
        let result = std::process::Command::new(
            crate::app_dirs::env_var("TEST_KICAD_CLI").unwrap_or_else(|| "kicad-cli".into()),
        )
        .args(["sch", "export", "svg", "-o"])
        .arg(&svg_dir)
        .arg(&path)
        .output()
        .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(std::fs::read_dir(svg_dir).unwrap().any(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|ext| ext == "svg")));
    }

    #[tokio::test]
    async fn batch_field_placements_uncertain_readback_names_the_entries_already_written() {
        let (_dir, path) = fixture();
        BATCH_WRITE_FAULT.with(|fault| {
            *fault.borrow_mut() = Some(("(at 12.5 34.5 90)".into(), "(at 99 34.5 90)".into()))
        });
        // Direct call keeps the existing thread-local fault on this test's thread.
        let ctx = crate::tools::ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::new()),
        );
        let result=handle_batch_edit(&json!({"schematic":path,"edits":[{"reference":"R1","field_placements":{"Value":{"x":12.5,"y":34.5,"rotation":90}}}]}),&ctx).await.unwrap();
        assert!(result.is_error, "{result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!()
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "mutation_outcome_uncertain");
        assert!(text.contains("R1"));
        assert!(text.contains("Entries in the write"));
        assert_eq!(
            placement(&std::fs::read_to_string(&path).unwrap(), "R1", 1, "Value")["x"],
            99.0
        );
    }
}

#[cfg(test)]
mod note_bounds_tests;

#[cfg(test)]
mod structured_refusal_tests {
    use super::*;
    use crate::mcp::{handler::McpHandler, protocol::ToolContent};
    use crate::tools::{ServerConfig, ToolContext};
    use serde_json::Value;
    use std::sync::Arc;

    fn assert_invalid_argument(text: &str, field: &str, reason: &str) {
        let body: Value = serde_json::from_str(text)
            .unwrap_or_else(|error| panic!("{field} returned unstructured text ({error}): {text}"));
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        assert!(
            body["error"]["reason"].as_str().unwrap().contains(reason),
            "{body}"
        );
    }

    #[tokio::test]
    async fn required_batch_arrays_report_structured_errors_from_handlers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.kicad_sch");
        let ctx = Arc::new(ToolContext::new(
            ServerConfig::default(),
            Arc::new(crate::router::ToolRouter::new()),
        ));
        let definitions = tools();
        for (tool, field) in [
            ("batch_connect_to_net", "pins"),
            ("batch_place_components", "components"),
            ("batch_connect_pins", "connections"),
            ("batch_edit_schematic_components", "edits"),
            ("batch_delete_schematic_components", "references"),
        ] {
            let definition = definitions.iter().find(|def| def.name == tool).unwrap();
            let mut args = json!({"schematic": path});
            if tool == "batch_connect_to_net" {
                args["net"] = json!("N");
            }
            for invalid in [None, Some(json!("not an array"))] {
                if let Some(value) = invalid {
                    args[field] = value;
                }
                let result = (definition.handler)(&args, ctx.clone()).await.unwrap();
                assert!(result.is_error, "{tool}: {result:?}");
                let ToolContent::Text { text } = &result.content[0] else {
                    panic!("{tool} returned non-text error content");
                };
                assert_invalid_argument(text, field, "missing or not an array");
            }
        }
        assert!(!path.exists());
    }

    #[test]
    fn non_numeric_text_thickness_reports_a_structured_error() {
        let error = schematic_text_font(&json!({"thickness": "wide"}), 1.27).unwrap_err();
        assert!(error.is_error);
        assert_invalid_argument(&error_text(&error), "thickness", "must be a number");
    }

    #[tokio::test]
    async fn served_text_style_refusals_name_the_invalid_field_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sheet.kicad_sch");
        let before = include_bytes!("../../tests/fixtures/batch_connect_kicad10.kicad_sch");
        std::fs::write(&path, before).unwrap();
        let handler = McpHandler::new(ServerConfig {
            auto_load_toolsets: true,
            ..ServerConfig::default()
        })
        .await
        .unwrap();
        for (field, value, reason) in [
            ("justify", json!("left right"), "same axis"),
            ("justify", json!("diagonal"), "unknown justify token"),
            ("thickness", json!(0), "must be a positive number"),
            ("color", json!([1.5, 0, 0]), "whole numbers"),
            ("color", json!([255, 0, 0, 2]), "alpha runs from 0 to 1"),
        ] {
            let mut args = json!({"schematic": path, "text": "note", "x": 30, "y": 114.3});
            args[field] = value;
            let result = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 741, "method": "tools/call",
                    "params": {"name": "add_schematic_text", "arguments": args}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            assert_eq!(result["isError"], true, "{result}");
            assert_invalid_argument(
                result["content"][0]["text"].as_str().unwrap(),
                field,
                reason,
            );
            assert_eq!(std::fs::read(&path).unwrap(), before);
        }
    }
}
