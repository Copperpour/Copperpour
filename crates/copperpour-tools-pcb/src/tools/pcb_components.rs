//! `pcb_components` toolset — place, move, rotate, query, and array footprints on the PCB.
//!
//! Most operations use the KiCAD IPC API so they integrate with KiCAD's undo/redo
//! system and don't require a separate file-sync step. `get_board_2d_view` uses
//! kicad-cli to render a PNG.

use crate::tool;
use crate::tools::ToolDef;
use crate::tools::pcb_copper_check;
use serde_json::json;

macro_rules! ipc {
    ($ctx:expr, $args:expr, |$c:ident| $body:expr) => {
        ipc!($ctx, $args, |$c, _| $body)
    };
    // The closure also receives the document KiCad resolved for the board.
    ($ctx:expr, $args:expr, |$c:ident, $doc:pat_param| $body:expr) => {
        ipc!($ctx, $args, crate::tools::ipc_failure_result, |$c, $doc| {
            $body
        })
    };
    // `$failed` makes the result of a failed call.
    ($ctx:expr, $args:expr, $failed:expr, |$c:ident, $doc:pat_param| $body:expr) => {{
        let requested_board = get_path($args, "board")?;
        match with_bound_board_ipc_classified($ctx, &requested_board, move |$c, $doc| $body).await?
        {
            Ok(BoardBinding::Bound(v)) => v,
            Ok(BoardBinding::Unserved { absence, message }) => {
                return Ok(crate::tools::ipc_unserved_result(absence, &message));
            }
            Err(failure) => return Ok($failed(failure)),
        }
    }};
}

mod closed_board;
mod edit;
mod footprint_data;
mod locks;
pub(super) use locks::FootprintLocks;
mod placement;
mod query;
mod repair;

#[cfg(test)]
mod edit_component_tests;
#[cfg(test)]
mod geometry_tests;
#[cfg(test)]
mod nanometre_rounding_tests;
#[cfg(test)]
mod structured_error_kind_tests;
#[cfg(test)]
mod tests;

pub(crate) use closed_board::{
    ClosedBoardError, board_read_refusal, check_single_board_form, persist_board_replacement,
    read_closed_board, update_closed_board_footprints,
};
pub(super) use closed_board::{carried_footprint, place_closed_board_footprints};
pub(crate) use footprint_data::{
    PreparedFootprintPlacement, escape_sexp_string, normalize_root_angle, replace_reference,
};
pub use footprint_data::{
    extract_field_placement, extract_graphic_definitions,
    extract_graphic_definitions_without_properties, extract_pad_definitions,
    resolve_footprint_file,
};

use edit::handle_edit_component;
pub(super) use edit::optional_kiid;
pub(super) use placement::typed_failure_result;
use placement::{
    handle_align_components, handle_delete_component, handle_duplicate_component,
    handle_edit_board_footprint_graphic, handle_flip_component,
    handle_list_board_footprint_graphics, handle_move_component, handle_place_array,
    handle_place_component, handle_rotate_component, handle_set_component_placements,
};
use query::{
    PAD_FIELDS, handle_find_component, handle_get_board_2d_view, handle_get_component_list,
    handle_get_component_pads, handle_get_pad_position,
};
use repair::handle_repair_corrupted_footprints;

#[cfg(test)]
use crate::mcp::protocol::CallToolResult;
#[cfg(test)]
use crate::tools::ToolContext;
#[cfg(test)]
use closed_board::{
    FootprintPlacementUpdate, closed_board_dry_run, direct_children_with_tags,
    flip_footprint_block, indent_block, prepare_closed_board_footprint_side,
    prepare_closed_board_footprint_update, update_footprint_placement,
};
#[cfg(test)]
use copperpour_sexp::layers::CopperStack;
#[cfg(test)]
use footprint_data::{
    apply_rotation_to_children, board_lib_id, footprint_name_span, format_at,
    is_legacy_module_footprint, prepare_footprint_source, pretty_dir_nickname, quote_sexp_string,
    read_footprint_source_or_error, rotate_at_block,
};
#[cfg(test)]
use placement::{flip_outcome_result, parse_points};
#[cfg(test)]
use prost::Message;
#[cfg(test)]
use repair::{
    footprint_instance_reference, issue_244_counts, kiid_resolution_refusal,
    kiids_carried_by_other_sent_footprints, merge_clean_footprint_children,
    merge_corrupted_footprint_candidate,
};
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::path::Path;

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    let mut tools = vec![
        tool!(
            "place_component",
            "Place a footprint on the PCB. Uses live KiCAD IPC when reachable; otherwise safely \
             edits a closed board file with revision checks.",
            json!({
                "type": "object",
                "properties": {
                    "board":      { "type": "string" },
                    "footprint":  { "type": "string", "description": "Library:Footprint (e.g. 'Resistor_SMD:R_0402')" },
                    "reference":  { "type": "string", "description": "Reference designator" },
                    "x":          { "type": "number" },
                    "y":          { "type": "number" },
                    "rotation":   { "type": "number", "default": 0 },
                    "layer":      { "type": "string", "default": "F.Cu" }
                },
                "required": ["board", "footprint", "reference", "x", "y"]
            }),
            |args, ctx| async move { handle_place_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "move_component",
            "Move a placed footprint to a new X/Y position. Uses live KiCad IPC when reachable; \
             otherwise safely edits a closed board file with revision checks. Refuses a locked \
             footprint as plan_blocked without moving it unless include_locked is true (which keeps \
             the lock). On a live board it first checks that no moved pad would overlap a via, \
             track or arc of another net (overlap only, not clearance; zones and other footprints' \
             pads are not checked) and refuses as plan_blocked, moving nothing, if one would. \
             allow_copper_conflicts applies anyway; dry_run only reports copper conflicts and \
             enforces the same lock policy. The closed-file path cannot run the check and reports \
             copper_check.status not_run.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string" },
                    "x":         { "type": "number" },
                    "y":         { "type": "number" },
                    "dry_run": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::DRY_RUN_DESCRIPTION
                    },
                    "allow_copper_conflicts": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::ALLOW_COPPER_CONFLICTS_DESCRIPTION
                    },
                    "include_locked": {
                        "type": "boolean",
                        "default": false,
                        "description": locks::INCLUDE_LOCKED_DESCRIPTION
                    }
                },
                "required": ["board", "reference", "x", "y"]
            }),
            |args, ctx| async move { handle_move_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "rotate_component",
            "Set the rotation angle of a placed footprint. Uses live KiCad IPC when reachable; \
             otherwise safely edits a closed board file with revision checks. Refuses a locked \
             footprint as plan_blocked without rotating it unless include_locked is true (which \
             keeps the lock). On a live board it first checks that no rotated pad would overlap a \
             via, track or arc of another net (overlap only, not clearance; zones and other \
             footprints' pads are not checked) and refuses as plan_blocked, moving nothing, if one \
             would. allow_copper_conflicts applies anyway; dry_run only reports copper conflicts \
             and enforces the same lock policy. The closed-file path cannot run the check and \
             reports copper_check.status not_run.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string" },
                    "rotation":  { "type": "number", "description": "Rotation angle in degrees" },
                    "dry_run": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::DRY_RUN_DESCRIPTION
                    },
                    "allow_copper_conflicts": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::ALLOW_COPPER_CONFLICTS_DESCRIPTION
                    },
                    "include_locked": {
                        "type": "boolean",
                        "default": false,
                        "description": locks::INCLUDE_LOCKED_DESCRIPTION
                    }
                },
                "required": ["board", "reference", "rotation"]
            }),
            |args, ctx| async move { handle_rotate_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "set_component_placements",
            "Set X/Y positions and rotations for multiple existing footprints atomically. Uses one \
             live KiCad IPC update and one undo step when reachable; otherwise safely edits a \
             closed board file once with revision checks. Refuses the whole batch as plan_blocked, \
             moving nothing, if any targeted footprint is locked unless include_locked is true \
             (which keeps the lock on moved footprints). On a live board it first checks that no \
             moved pad would overlap a via, track or arc of another net (overlap only, not \
             clearance; zones and other footprints' pads, including others in the batch, are not \
             checked) and refuses the whole batch as plan_blocked, moving nothing, if one would. \
             allow_copper_conflicts applies anyway; dry_run only reports copper conflicts and \
             enforces the same lock policy. The closed-file path cannot run the check and reports \
             copper_check.status not_run.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "placements": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "type": "object",
                            "properties": {
                                "reference": { "type": "string" },
                                "x": { "type": "number", "description": "Target X coordinate in millimetres" },
                                "y": { "type": "number", "description": "Target Y coordinate in millimetres" },
                                "rotation": { "type": "number", "description": "Target absolute rotation in degrees" }
                            },
                            "required": ["reference", "x", "y", "rotation"]
                        }
                    },
                    "dry_run": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::DRY_RUN_DESCRIPTION
                    },
                    "allow_copper_conflicts": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::ALLOW_COPPER_CONFLICTS_DESCRIPTION
                    },
                    "include_locked": {
                        "type": "boolean",
                        "default": false,
                        "description": locks::INCLUDE_LOCKED_DESCRIPTION
                    }
                },
                "required": ["board", "placements"]
            }),
            |args, ctx| async move { handle_set_component_placements(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "flip_component",
            "Set a placed footprint to F.Cu or B.Cu. When the board is open in KiCad 10.0.6 or \
             newer, this uses KiCad's own native FlipItems IPC command — the same transform the \
             GUI's F key performs, including 3D-model offset/rotation — inside one KiCad undo step. \
             Older or unsupported KiCad reachable over IPC returns an explicit \
             unsupported_capability error when it comes to apply the flip, after the copper check \
             below, rather than falling back to the file. Only when no live KiCad holds this board \
             does it fall back to a guarded closed-board file edit, which flips supported geometry \
             with revision checks and refuses any footprint whose 3D model would need a transform \
             the file path cannot perform. Optional kiid pins one footprint: without it, a \
             reference several footprints share (such as 'REF**') is refused as ambiguous_target \
             naming each KIID. Refuses a locked footprint as plan_blocked without flipping it \
             unless include_locked is true (which keeps the lock). On a live board it first checks \
             that no flipped pad, mirrored onto the other side, would overlap a via, track or arc \
             of another net (overlap only, not clearance; zones and other footprints' pads are not \
             checked) and refuses as plan_blocked, flipping nothing, if one would. \
             allow_copper_conflicts applies anyway; dry_run only reports copper conflicts and \
             enforces the same lock policy. When KiCad still answers a pad as before an earlier \
             flip (its padstack presence contradicts its layers, or its outline misses a centred \
             pad), until the board is reopened, the flip cannot be checked and is refused as \
             plan_blocked. The closed-file path cannot run the check and reports \
             copper_check.status not_run; its dry run reports whether the flip would change the \
             file and writes nothing.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string" },
                    "layer":     { "type": "string", "enum": ["F.Cu", "B.Cu"] },
                    "kiid":      { "type": "string", "description": "Exact footprint KIID (UUID) to pin one instance or disambiguate duplicate references (optional)" },
                    "dry_run": {
                        "type": "boolean",
                        "default": false,
                        "description": "Report the copper check and the footprint's current and flipped pose without flipping it. With no live KiCad holding the board, report whether the flip would change the file and that the check did not run; nothing is written. Default false."
                    },
                    "allow_copper_conflicts": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::ALLOW_COPPER_CONFLICTS_DESCRIPTION
                    },
                    "include_locked": {
                        "type": "boolean",
                        "default": false,
                        "description": locks::INCLUDE_LOCKED_DESCRIPTION
                    }
                },
                "required": ["board", "reference", "layer"]
            }),
            |args, ctx| async move { handle_flip_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "delete_component",
            "Remove a footprint from the board via KiCad IPC. Refuses a locked footprint as \
             plan_blocked without deleting it unless include_locked is true.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string" },
                    "include_locked": {
                        "type": "boolean",
                        "default": false,
                        "description": "Allow deleting a locked footprint. Default false."
                    }
                },
                "required": ["board", "reference"]
            }),
            |args, ctx| async move { handle_delete_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "edit_component",
            "Change a placed footprint's reference (new_reference, board-owned footprints only), \
             value, lock (locked) and assembly flags: dnp (do not populate), exclude_from_bom and \
             exclude_from_pos_files. Direct board-side rename is permitted only for footprints not \
             linked to a schematic symbol; schematic-owned references must be renamed with \
             edit_schematic_component and propagated with update_pcb_from_schematic. Renaming to a \
             reference already used by another footprint on the board is refused. Optional kiid \
             pins one exact footprint instance (and disambiguates duplicate references such as \
             'REF**': without it, a shared reference is refused as ambiguous_target naming each \
             KIID). A renamed footprint with no symbol link that takes a reference the \
             schematic uses is adopted by the next update_pcb_from_schematic, which matches it by \
             reference, as KiCad's Update PCB does. locked false is refused (plan_blocked) for a \
             footprint in a locked group: unlock the group in KiCad first. Every property not named is kept. One KiCad undo step; the result is a \
             fresh readback by KIID of what the board holds, and a readback that does not match \
             the request is reported as an error rather than success. This edit sends the whole \
             footprint over IPC and can drop symbol-unit mappings on KiCad 10.0–10.0.7. Rule areas \
             inside footprints can also change. Readback verifies neither. See 'Footprint unit \
             metadata disappears after a live PCB edit' in Troubleshooting. \
             update_pcb_from_schematic sets dnp, exclude_from_bom and exclude_from_pos_files \
             from a linked footprint's symbol again. With no property named, reports the \
             footprint without changing it. Does not save. Requires KiCad running with the board \
             open.",
            json!({
                "type": "object",
                "properties": {
                    "board":         { "type": "string" },
                    "reference":     { "type": "string" },
                    "kiid":          { "type": "string", "description": "Exact footprint KIID (UUID) to pin one instance or disambiguate duplicate references (optional)" },
                    "new_reference": { "type": "string", "description": "New reference designator for a board-owned footprint not linked to a schematic symbol (optional)" },
                    "value":         { "type": "string", "description": "New value string (optional)" },
                    "dnp":           { "type": "boolean", "description": "Do not populate (optional)" },
                    "exclude_from_bom":       { "type": "boolean", "description": "Exclude from the bill of materials (optional)" },
                    "exclude_from_pos_files": { "type": "boolean", "description": "Exclude from position (pick-and-place) files (optional)" },
                    "locked":        { "type": "boolean", "description": "Lock (true) or unlock (false) the footprint (optional)" }
                },
                "required": ["board", "reference"]
            }),
            |args, ctx| async move { handle_edit_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "repair_corrupted_footprints",
            "Repair the exact legacy corruption from Konnect issue #244: footprint drawing \
             shapes rewritten as anonymous pads with empty layer sets. Resolves each affected \
             footprint from its library, restores its pads and drawing shapes while preserving \
             placement, identity and pad nets, and applies every requested repair in one KiCad \
             undo commit. Back-side footprints mirror library pads and drawing shapes onto back \
             layers using the board's copper layer stack inside the same commit. Defaults to a \
             non-mutating dry run; apply requires the exact returned plan revision. Requires \
             KiCAD running with the requested board open.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "references": {
                        "type": "array",
                        "description": "Optional reference-designator allowlist. Omit to scan every footprint.",
                        "items": { "type": "string" }
                    },
                    "dry_run": {
                        "type": "boolean",
                        "default": true,
                        "description": "Report the repair plan without changing the board."
                    },
                    "expected_plan_revision": {
                        "type": "string",
                        "description": "Exact plan_revision returned by a current dry run; required for apply."
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_repair_corrupted_footprints(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "find_component",
            "Find a footprint on the board by reference designator and return its position and \
             KIID. Optional kiid pins one footprint: without it, a reference several footprints \
             share (such as 'REF**') is refused as ambiguous_target naming each KIID.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string" },
                    "kiid":      { "type": "string", "description": "Exact footprint KIID (UUID) to pin one instance or disambiguate duplicate references (optional)" }
                },
                "required": ["board", "reference"]
            }),
            |args, ctx| async move { handle_find_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        super::pcb_footprint_update::tool(),
        tool!(
            "list_board_footprint_graphics",
            "List the graphic items inside a footprint placed on the board — silkscreen, fabrication, and courtyard artwork — with the UUID needed to edit one. Points are footprint-local millimetres, as the .kicad_mod shows them; coordinates 'board' gives them as KiCad holds them, in board-absolute millimetres, which edit_board_footprint_graphic does not take. Each item reports 'editable', plus 'outlines' and 'holes' for polygons: 'points' covers the first outline only, so an item with more than one outline or any holes is reported but cannot be edited here. Copper on F.Cu or B.Cu whose solder mask is open over it reports 'solder_mask': true, and 'solder_mask_margin_mm' when it sets its own margin (KiCad opens no mask over other layers); KiCad reports the mask from 10.0.7, so an older KiCad lists such copper without it. Requires KiCAD running with the board open.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string", "description": "Reference designator, e.g. 'J2'" },
                    "layer":     { "type": "string", "description": "Only list items on this layer, e.g. 'F.SilkS' (optional)" },
                    "coordinates": { "type": "string", "enum": ["footprint", "board"], "default": "footprint", "description": "Frame of the returned points: footprint-local or board-absolute (optional)" }
                },
                "required": ["board", "reference"]
            }),
            |args, ctx| async move { handle_list_board_footprint_graphics(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "edit_board_footprint_graphic",
            "Replace the vertices of a polygon inside a footprint placed on the board, selected by UUID. Points are footprint-local millimetres, as the .kicad_mod shows them. Use this to bring one placed instance in line with a library change without re-placing the part. Only a single-outline polygon with no holes can be replaced; anything else is refused by name rather than flattened. A last point that repeats the first is kept. The reply reports the number of points KiCad holds after the edit; if that readback fails, the result is mutation_outcome_uncertain. Requires KiCAD running with the board open.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string", "description": "Reference designator, e.g. 'J2'" },
                    "uuid":      { "type": "string", "description": "UUID of the graphic item, from list_board_footprint_graphics" },
                    "points": {
                        "type": "array",
                        "description": "Replacement vertices in footprint-local millimetres; at least 3.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "x": { "type": "number" },
                                "y": { "type": "number" }
                            },
                            "required": ["x", "y"]
                        }
                    }
                },
                "required": ["board", "reference", "uuid", "points"]
            }),
            |args, ctx| async move { handle_edit_board_footprint_graphic(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "get_component_pads",
            "Return live board-space pad positions, effective rotations, physical geometry, drills, \
             copper-layer shapes, layers and net assignments for a footprint. \
             Reads the board open in KiCad when it is reachable and falls back to the file only \
             when no live KiCad holds this board — IPC unreachable, or that board not open \
             ('board_source' selects auto, live, or saved) — \
             'source', 'sources' and 'source_evidence' say which, so unsaved placements are visible without a save. \
             A pad's 'net' is its net name, \"\" if the pad carries no net \
             (unconnected), or — reading the file — null if the net node is present \
             but unreadable; treat null as an error, not as an unconnected pad. \
             'pad_numbers' and 'nets' list only those pads, given both a pad must meet both, and \
             a number or net no pad of the footprint has is refused; 'pad_count' counts the pads \
             listed. 'fields' lists only those keys of each pad.",
            json!({
                "type": "object",
                "properties": {
                    "board":        { "type": "string" },
                    "reference":    { "type": "string" },
                    "pad_numbers": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "minItems": 1,
                        "uniqueItems": true,
                        "description": "Only the pads with these numbers, e.g. [\"1\", \"2\"]. A number several pads share lists each of them."
                    },
                    "nets": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "minItems": 1,
                        "uniqueItems": true,
                        "description": "Only the pads on these nets, e.g. [\"GND\", \"VCC\"]"
                    },
                    "fields": {
                        "type": "array",
                        "items": { "type": "string", "enum": PAD_FIELDS },
                        "minItems": 1,
                        "uniqueItems": true,
                        "description": "Only these keys of each pad; all when left out"
                    },
                    "board_source": crate::tools::board_source::board_source_schema()
                },
                "required": ["board", "reference"]
            }),
            |args, ctx| async move { handle_get_component_pads(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "get_pad_position",
            "Return the live board-space position, effective rotation, physical geometry, drill, \
             layers and net of a specific pad number on a footprint ('board_source' selects auto, \
             live, or saved).",
            json!({
                "type": "object",
                "properties": {
                    "board":        { "type": "string" },
                    "reference":    { "type": "string" },
                    "pad_number":   { "type": "string" },
                    "board_source": crate::tools::board_source::board_source_schema()
                },
                "required": ["board", "reference", "pad_number"]
            }),
            |args, ctx| async move { handle_get_pad_position(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "get_component_list",
            "List the footprints on the board, in board order, with their positions, layers \
             and values, and the sheet each one's symbol is on ('sheet_name', its path as \
             update_pcb_from_schematic gives it, '/' or '/child/grandchild/'; null for a \
             footprint with no symbol, which no 'sheet_name' filter lists). 'references' and \
             'sheet_name' narrow the list, together when both are given; a reference not on \
             the board, or a sheet no footprint is on, is refused.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "references": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "minItems": 1,
                        "uniqueItems": true,
                        "description": "Only these footprints, e.g. [\"U1\", \"C3\"]. A reference several footprints share lists each of them."
                    },
                    "sheet_name": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Only the footprints whose symbols are on this sheet or a sheet below it, by its path, e.g. \"/Channel 1/\""
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_component_list(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "place_component_array",
            "Place multiple copies of a footprint in a grid or line array via KiCAD IPC.",
            json!({
                "type": "object",
                "properties": {
                    "board":        { "type": "string" },
                    "footprint":    { "type": "string" },
                    "start_x":      { "type": "number" },
                    "start_y":      { "type": "number" },
                    "count_x":      { "type": "integer", "description": "Number of columns" },
                    "count_y":      { "type": "integer", "description": "Number of rows", "default": 1 },
                    "spacing_x":    { "type": "number", "description": "Column spacing in mm" },
                    "spacing_y":    { "type": "number", "description": "Row spacing in mm", "default": 0 },
                    "ref_prefix":   { "type": "string", "description": "Reference prefix (e.g. 'R')", "default": "U" },
                    "ref_start":    { "type": "integer", "description": "Starting reference number", "default": 1 }
                },
                "required": ["board", "footprint", "start_x", "start_y", "count_x", "spacing_x"]
            }),
            |args, ctx| async move { handle_place_array(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "align_components",
            "Align multiple footprints along a common X or Y axis via KiCad IPC. Refuses the whole \
             batch as plan_blocked, moving nothing, if any targeted footprint is locked unless \
             include_locked is true (which keeps the lock on moved footprints). It first checks \
             that no moved pad would overlap a via, track or arc of another net (overlap only, not \
             clearance; zones and other footprints' pads, including others it aligns, are not \
             checked) and refuses as plan_blocked, moving nothing, if one would. \
             allow_copper_conflicts applies anyway; dry_run only reports copper conflicts and \
             enforces the same lock policy.",
            json!({
                "type": "object",
                "properties": {
                    "board":       { "type": "string" },
                    "references":  { "type": "array", "items": { "type": "string" } },
                    "axis":        { "type": "string", "description": "'x' or 'y'", "default": "x" },
                    "value":       { "type": "number", "description": "Target coordinate to align to" },
                    "dry_run": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::DRY_RUN_DESCRIPTION
                    },
                    "allow_copper_conflicts": {
                        "type": "boolean",
                        "default": false,
                        "description": pcb_copper_check::ALLOW_COPPER_CONFLICTS_DESCRIPTION
                    },
                    "include_locked": {
                        "type": "boolean",
                        "default": false,
                        "description": locks::INCLUDE_LOCKED_DESCRIPTION
                    }
                },
                "required": ["board", "references", "value"]
            }),
            |args, ctx| async move { handle_align_components(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "duplicate_component",
            "Duplicate an existing footprint at a new position via KiCAD IPC.",
            json!({
                "type": "object",
                "properties": {
                    "board":         { "type": "string" },
                    "reference":     { "type": "string", "description": "Reference to duplicate" },
                    "new_reference": { "type": "string", "description": "New reference designator" },
                    "x":             { "type": "number" },
                    "y":             { "type": "number" }
                },
                "required": ["board", "reference", "new_reference", "x", "y"]
            }),
            |args, ctx| async move { handle_duplicate_component(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LiveOnly),
        tool!(
            "get_board_2d_view",
            "Render the saved .kicad_pcb file on disk (unsaved KiCad editor changes are excluded) \
             with kicad-cli and return provenance metadata alongside a base64 PNG. Note this is \
             kicad-cli's 3-D board render viewed from the top, not a layer plot -- there is \
             no layer selection. Use render_board_png for layer-aware 2-D output.",
            json!({
                "type": "object",
                "properties": {
                    "board":  { "type": "string" },
                    "width":  { "type": "integer", "default": 800, "description": "Render width in pixels, clamped to 100-4000 (kept small since the image lands in LLM context, raise it when detail matters)" },
                    "height": { "type": "integer", "default": 600, "description": "Render height in pixels, clamped to 100-4000" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_board_2d_view(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::CliSaved),
    ];
    tools.push(super::placed_footprint_models::tool());
    tools
}
