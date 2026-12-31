//! `sch_batch` toolset — bulk/batch operations on schematic elements.
//! The layout summary and connection checks here are served in `sch_analysis`.
//!
//! **Critical invariant**: plan mutations in memory against one document
//! revision, then commit exactly once. Saved-file readbacks verify the write.
//! This fixes the Python bug where `batch_connect_to_net` did N separate
//! read/write cycles.

mod bulk_move;
mod connect_pins;
mod connect_to_net;
mod delete;
mod edit;
mod layout;
mod place;
mod text;

#[cfg(test)]
mod add_text_placement_tests;
#[cfg(test)]
mod batch_connect_options_tests;
#[cfg(test)]
mod batch_delete_tests;
#[cfg(test)]
mod batch_field_placement_tests;
#[cfg(test)]
mod batch_place_and_connect_tests;
#[cfg(test)]
mod bulk_move_coordinate_text_tests;
#[cfg(test)]
mod bulk_move_field_tests;
#[cfg(test)]
mod bulk_move_no_connect_tests;
#[cfg(test)]
mod connect_to_net_orientation_tests;
#[cfg(test)]
mod connectivity_safe_batch_delete_tests;
#[cfg(test)]
mod insert_order_tests;
#[cfg(test)]
mod layout_bounds_tests;
#[cfg(test)]
mod midwire_pin_tests;
#[cfg(test)]
mod multi_unit_field_tests;
#[cfg(test)]
mod multi_unit_handler_tests;
#[cfg(test)]
mod multi_unit_pin_tests;
#[cfg(test)]
mod note_bounds_tests;
#[cfg(test)]
mod place_anchor_repeat_tests;
#[cfg(test)]
mod power_symbol_connection_tests;
#[cfg(test)]
mod structured_refusal_tests;

pub use connect_to_net::handle_batch_connect_to_net;
#[cfg(test)]
pub(crate) use edit::{BATCH_WRITE_FAULT, observed_dnp};
pub use place::error_text;
pub(crate) use text::{escaped_text, schematic_text_color};

use crate::tool;
use crate::tools::ToolDef;
use crate::tools::sch_components::{
    field_placement_unit_schema, field_placements_schema, style_from_schema,
};
use serde_json::json;

use bulk_move::handle_bulk_move;
use connect_pins::{handle_batch_connect_pins, handle_connect_passthrough};
use delete::{handle_batch_delete, handle_batch_delete_components};
use edit::handle_batch_edit;
use layout::{
    handle_get_layout, handle_validate_component_connections, handle_validate_wire_connections,
};
pub use place::handle_batch_place_components;
use text::handle_add_schematic_text;

#[cfg(test)]
use super::sch_components::{
    commit_component_deletion, plan_component_and_item_deletions, set_property_value,
};
#[cfg(test)]
use crate::mcp::protocol::CallToolResult;
#[cfg(test)]
use crate::tools::find_all_symbol_instance_blocks;
#[cfg(test)]
use copperpour_schematic_editor as cse;
#[cfg(test)]
use copperpour_sexp::{
    parser::parse_sexp,
    schematic::{extract_labels, extract_symbol_instances, extract_wires, read_schematic},
    writer::{SexpEdit, apply_edits, read_consistent, write_atomic_if_unchanged},
};
#[cfg(test)]
use delete::is_deletable_schematic_tag;
#[cfg(test)]
use edit::BATCH_PLACEMENT_PROSPECTIVE_FAULT;
#[cfg(test)]
use serde_json::Value;
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use text::{schematic_text_font, schematic_text_justify, text_landed};

// ─── Tool definitions ─────────────────────────────────────────────────────────

/// The toolset of a host without a parts catalog.
pub fn tools() -> Vec<ToolDef> {
    tools_for_host(false)
}

/// The toolset, offering `lcsc_id` when the host's services read a parts catalog.
pub fn tools_for_host(has_lcsc_catalog: bool) -> Vec<ToolDef> {
    let placement_schema = |schema| super::placement_schema(has_lcsc_catalog, schema);
    vec![
        super::sch_cleanup::apply::definition(),
        tool!(
            "batch_connect_to_net",
            "Connect multiple component pins to a named net. By default it adds a net label \
             at each pin endpoint with no wire. Pass stub_length, direction and label_type \
             for connect_to_net's placement, applied to every pin in the call. \
             Skips and reports a pin if KiCad would read the wire or label anchor away \
             from its tip. If every pin fails, the call is refused as plan_blocked with \
              one reason per pin and writes nothing; a missing schematic is \
              file_not_found, a directory given as the schematic is \
              invalid_argument, and a non-UTF-8, unparseable or \
              non-`kicad_sch` file is malformed_file. \
              Labels and wires are deduplicated at their saved positions. \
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
             none. `added` is read back from the written file, with each label's uuid. \
             Reports merged_nets when the added labels join differently named nets.",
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
             For a pin whose net is already wired, message points to add_power_symbol with \
             x + y at a free point on that wire. \
             Unresolvable pins refuse the whole call. Each symbol takes the library symbol's reference \
             prefix (#PWR, or #FLG for PWR_FLAG; each prefix its own series) and the lowest \
             number free in it in the whole hierarchy, after the previous symbol's (one per \
             instance of a sheet placed more than once; a sheet no project owns is numbered \
             against itself alone; a \
             sheet file that cannot be read is named in other_sheets_unreadable, its numbers \
             unseen). One \
             file write with committed-file readback. Reports merged_nets when the placed \
             symbols join differently named nets.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "power_net": { "type": "string", "minLength": 1, "description": "Net name (e.g. 'GND', '+3V3'), written as each symbol's Value" },
                    "lib_id": { "type": "string", "description": "Power symbol to place, as in add_power_symbol. Default: reuse a power symbol on this sheet with this Value and the same pin role (power output for PWR_FLAG, power input for rails), else power:<power_net>; lib_id_source reports which" },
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
             Reports joined_pins per placed part and merged_nets, as add_schematic_component does. \
             There is no auto-numbering: an omitted reference becomes the library prefix \
             plus '?' (e.g. 'R?', '#FLG?'), like an eeschema-unannotated symbol, same as \
             add_schematic_component; annotate_schematic numbers it. An entry under a \
             numbered reference already held, by an earlier entry too, is refused as \
             add_schematic_component refuses it. Line pins up in a row or column by giving \
             entries the same y or x with anchor_pin, and place an array of one part with \
             repeat. An entry whose fields object holds a reserved \
             name or a non-string value is refused too; valid entries can still be placed. \
             If every entry is refused as an invalid argument, the call returns invalid_argument.",
            placement_schema(json!({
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
                                "anchor_pin": { "type": "string", "minLength": 1, "description": "Pin number, on this entry's unit, whose tip goes at x/y (snapped to the 1.27 mm grid) instead of the symbol origin. Entries with the same y put their anchor pins in one row, the same x in one column, whatever each symbol's size, rotation or mirror. The reply's anchor_pin is the tip's position read back from the saved file." },
                                "repeat": {
                                    "type": "object",
                                    "description": "Place count copies of this entry, each dx/dy mm from the one before. A numbered reference counts up (R1, R2, R3); any other is used for every copy as given. If one copy is refused, none of the entry's copies is placed.",
                                    "properties": {
                                        "count": { "type": "integer", "minimum": 2, "maximum": 100, "description": "Copies in total, the first at x/y" },
                                        "dx": { "type": "number", "default": 0, "description": "Step in mm, snapped once to a multiple of 1.27 so the pitch is even" },
                                        "dy": { "type": "number", "default": 0, "description": "Step in mm, snapped as dx is. dx and dy cannot both snap to 0" }
                                    },
                                    "required": ["count"]
                                },
                                "rotation": { "type": "number", "description": "Symbol rotation in degrees, an exact multiple of 90. An invalid angle refuses only this entry.", "default": 0 },
                                "autoplace_fields": super::sch_field_autoplace::opt_in_schema(),
                                "mirror": { "type": "string", "enum": ["x", "y", "none"], "description": "Reflect the placed symbol about an axis, using eeschema's own vocabulary: 'x' negates screen-Y, 'y' negates screen-X. Omit (or 'none') for an unmirrored symbol. Mirroring is applied after rotation, and is not interchangeable with rotation 180 for a symbol whose pins are not symmetric. The stored orientation is normalized to the rotation and mirror pair eeschema writes (for example, 180° with 'x' is stored and reported as 0° with 'y')." },
                                "reference": { "type": "string" },
                                "value": { "type": "string" },
                                "footprint": { "type": "string" },
                                "unit": { "type": "integer", "minimum": 1, "default": 1 },
                                "lcsc_id": { "type": "string", "description": "Optional LCSC part number (e.g. 'C2856837'). Fills MPN, Manufacturer, Datasheet and Description from the local JLCPCB catalog (the jlcpcb_db_path setting, else its default path) at placement time; the response's lcsc_catalog says what the catalog gave." },
                                "fields": { "type": "object", "additionalProperties": true, "description": "String-valued properties (e.g. {\"LCSC\": \"C123\", \"MPN\": \"...\"}). Reference, Value, Footprint and DNP are reserved and refused for this entry in any case. A new name wrapped in double quotes is refused. Datasheet or Description in any case overrides that field." }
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
            "Connect multiple component pin pairs by reference and pin number, in a single file \
             read/write cycle. Routes as connect_pins does; a pair whose route would join \
             another net, miss a pin or draw a zero-length segment is skipped and listed in \
             errors. Repeated position records on any placed symbol block routes. Verified \
             contacts on the saved sheet, including hidden pins, are listed in \
             already_connected, not counted as drawn routes. detour applies to every pair, as in \
             connect_pins; hint names it when a pair was blocked without it. Each drawn route is \
             listed in routes with its pair, path (which can start or end on an existing wire), \
             wires, junctions_added, and symbols_crossed. If every pair fails, the call is \
             refused as plan_blocked with one reason per pair and writes nothing; a missing \
             schematic is file_not_found, a directory given as the schematic is \
             invalid_argument, and a non-UTF-8, unparseable or non-`kicad_sch` file is \
             malformed_file.",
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
                    },
                    "detour": {
                        "type": "boolean", "default": false,
                        "description": "For each pair, also rank three-leg routes alongside the elbows to route around symbols and blocked paths"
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
             create_missing is true. Field text placements use absolute schematic coordinates; unit selects their placed unit only. Copy field positions and style with style_from from the original sheet; a missing or ambiguous source aborts the batch. Placement entries include saved-file units readback.",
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
                        "description": "List of {reference, value?, footprint?, dnp?, fields?, field_placements?, style_from?, unit?} edit objects",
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
                                "style_from": style_from_schema(),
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
             a region without drawing a full wire path. Direction controls stub orientation. \
             A missing schematic is file_not_found, a directory given as the schematic is \
             invalid_argument, and a non-UTF-8, unparseable or non-`kicad_sch` file is \
             malformed_file.",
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
    ]
}

/// Read-only layout and connection checks, served in the `sch_analysis` toolset.
pub(super) fn layout_check_tools() -> Vec<ToolDef> {
    vec![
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
