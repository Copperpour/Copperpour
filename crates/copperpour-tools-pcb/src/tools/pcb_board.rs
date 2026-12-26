//! `pcb_board` toolset — board setup, layers, outlines and board-level items.
//! `add_board_text` and `add_zone` are served in `pcb_text` and `pcb_zones`.
//!
//! Most operations use S-expression file manipulation so they work without a running
//! KiCad instance. `get_board_info`, `get_layer_list` and `get_board_extents`
//! read through the board-source seam (`board_source`), which preserves bound
//! live query failures. Each reports which source it used —
//! the file is the last save, so it disagrees with the IPC-backed writers here
//! whenever KiCad holds unsaved edits.

#[cfg(test)]
pub(crate) mod board_mock;
mod common;
mod graphics;
mod info;
pub(super) mod layers;
mod mounting_hole;
mod outline;
mod page;
pub(super) mod page_fit;
mod svg_logo;
#[cfg(test)]
mod tests;
mod text;
mod write_gate;
mod zones;

pub(crate) use common::block_tag;
pub(in crate::tools) use common::{block_origin, entry_indent};
pub(in crate::tools) use graphics::{
    format_gr_arc, format_gr_line, graphic_json, graphic_kind, read_saved_board_for,
};
pub use info::unavailable_item_class;
pub(in crate::tools) use layers::{board_layer_arg, canonical_copper_layer, copper_layer_arg};
pub use write_gate::{
    BoardWrite, UNREADY_STATUSES, attempt_ipc_write, attempt_ipc_write_naming,
    preflight_refusal_kind, refuse_if_board_open_in_kicad, unready, write_project_if_unchanged,
};
pub(crate) use write_gate::{
    FILE_ONLY_EDIT_WARNING, NoLiveBoard, attempt_ipc_write_in, preflight_refusal_result,
    refuse_if_project_locked_by_kicad, refused_commit_result, refused_update_result,
    write_board_edits,
};
pub(crate) use zones::{
    IslandRemoval, MAX_MIN_ISLAND_AREA_MM2, PadConnection, add_zone_impl, zone_schema,
};

use graphics::{GRAPHIC_KINDS, handle_delete_graphics};
use info::{handle_get_board_extents, handle_get_board_info};
use layers::{handle_add_layer, handle_get_layer_list, handle_set_active_layer};
use mounting_hole::handle_add_mounting_hole;
use outline::{handle_add_board_outline, handle_set_board_size};
use page::{handle_set_board_page, handle_set_board_title_block};
use svg_logo::handle_import_svg_logo;
use text::handle_add_board_text;
use zones::handle_add_zone;

use crate::tool;
use crate::tools::PAPER_SIZES;
use crate::tools::ToolDef;
use crate::tools::board_source;
use crate::tools::title_block_args;
use serde_json::json;

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![
        tool!(
            "set_board_size",
            "Set a rectangular board outline of the given dimensions on the Edge.Cuts layer. \
             Every board-level line segment on Edge.Cuts is replaced, line-drawn cut-outs and \
             notches included, so one call resizes the board; 'replaced_segments' in the result \
             says how many segments went. If Edge.Cuts holds any other shape (an arc, circle, \
             rectangle, polygon or curve), or on a saved file text or a text box, the call is \
             refused before anything is written: change the outline with replace_board_outline, \
             or call delete_graphics(layer='Edge.Cuts') first if the rectangle is really wanted.",
            json!({
                "type": "object",
                "properties": {
                    "board":    { "type": "string", "description": "Path to .kicad_pcb file" },
                    "width":    { "type": "number", "description": "Board width in mm" },
                    "height":   { "type": "number", "description": "Board height in mm" },
                    "origin_x": { "type": "number", "description": "Left edge X coordinate", "default": 0 },
                    "origin_y": { "type": "number", "description": "Top edge Y coordinate", "default": 0 }
                },
                "required": ["board", "width", "height"]
            }),
            |args, ctx| async move { handle_set_board_size(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "get_board_info",
            "Return metadata about the PCB: title, revision, company, layer count, paper size, \
             and the number of distinct nets (excluding the unconnected pseudo-net). \
             Prefers the exact board open in KiCad; a failed live query is returned, \
             never replaced with saved state. board_source selects auto, live or saved. \
             'source', 'sources' and 'source_evidence' disclose the observation. \
             On an open board the page ('paper', 'paper_size_mm', 'portrait') comes from \
             KiCad 11, and from the saved file on KiCad 10, whose API has no page \
             settings; 'sources.paper' says which, and all three are null when that \
             file cannot be read. 'paper_size_mm' gives a custom (User) size's \
             dimensions in millimetres and is null for a named one.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_board_info(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
        tool!(
            "set_board_title_block",
            "Set fields of the board's title block, which ${TITLE}, ${ISSUE_DATE}, \
             ${REVISION}, ${COMPANY} and ${COMMENT1}..${COMMENT9} resolve from. An \
             omitted field keeps its value, an empty string clears it, and values are \
             stored verbatim. Writes the board KiCad holds open (KiCad 10.0.1 or newer; \
             older answers unsupported_capability), where the change is unsaved and has \
             no undo step, else the saved file. Returns the title block read back after \
             the write, the fields that changed, and 'source'.",
            title_block_args::schema("board", "Path to .kicad_pcb file", serde_json::Map::new()),
            |args, ctx| async move { handle_set_board_title_block(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "set_board_page",
            "Set the paper size (A0-A5, A-E, USLetter, USLegal, USLedger) and orientation \
             of a board KiCad does not hold open, in its saved file; nothing on the board \
             moves. KiCad 10 has no command that sets a live board's page, so a board KiCad \
             holds open is refused with unsupported_capability: change it in the PCB \
             Editor's File > Page Settings, or close the board and retry. Returns 'paper' \
             and 'paper_size_mm' read back from the file, as get_board_info reports them, \
             with 'portrait', and 'changed', false when the file already said so and was \
             left alone.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "size": {
                        "type": "string",
                        "description": "Paper size, e.g. 'A4', 'A3', 'A2', 'USLetter'",
                        "enum": PAPER_SIZES.iter().map(|(name, _, _)| *name).collect::<Vec<_>>()
                    },
                    "portrait": {
                        "type": "boolean",
                        "description": "Portrait instead of the default landscape",
                        "default": false
                    }
                },
                "required": ["board", "size"]
            }),
            |args, ctx| async move { handle_set_board_page(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "get_board_extents",
            "Return the box enclosing the board's items: footprints (without their \
             text), graphics, tracks, vias and zones, plus board text and dimensions \
             when KiCad measures them. Reads the board KiCad holds open where it can, \
             so unsaved edits count; 'board_source' selects that. An answer from the \
             saved file names, in 'unmeasured_item_counts', what it could not measure. \
             A live answer names, in 'unavailable_item_classes', each item class KiCad \
             would not list, with KiCad's answer: KiCad 10 refuses generators, and \
             releases before 10.0.7 also refuse tables.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_board_extents(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "get_layer_list",
            "Return the board's enabled layers with their names and types. Reads the \
             board KiCad holds open where it can, so an unsaved stackup change is \
              visible; 'board_source' selects that. A layer's id, type, and user_name \
              are file-backed. 'display_name_source' identifies a live or saved name \
              or a canonical fallback.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_layer_list(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
        tool!(
            "add_layer",
            "Add a new inner copper or technical layer to the board layer stack, under the \
             id KiCad gives its name. Refuses a layer the board already has, and \
             `Rescue`, which KiCad drops at its next save. Inner copper comes in pairs: \
             a call that would leave an odd copper count, which KiCad saves into a file it \
             cannot open again, or inner copper other than In1.Cu..In<N-2>.Cu, is refused; \
             add the pair in one call with layer_names. New copper goes into the leading \
             copper run before B.Cu, where KiCad writes it.",
            json!({
                "type": "object",
                "properties": {
                    "board":       { "type": "string" },
                    "layer_name":  { "type": "string", "description": "KiCAD layer name (e.g. 'User.1'). Give this or layer_names" },
                    "layer_names": { "type": "array", "items": { "type": "string" }, "description": "Several KiCAD layer names, written in one write or not at all, e.g. ['In1.Cu', 'In2.Cu'] to go from two copper layers to four. Give this or layer_name" },
                    "layer_type":  { "type": "string", "description": "Copper: 'signal' (default), 'power', 'mixed', 'jumper'. User.1..User.45: 'user' (default), 'front', 'back'. Other layers: 'user'. With layer_names it applies to each" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_add_layer(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "set_active_layer",
            "Request an editor active-layer change. The bundled stable KiCad IPC protocol does not expose this editor-session operation, so this tool currently returns unsupported_capability without modifying the board file. It never writes an (active_layer ...) token because KiCad 10 board files do not support one.",
            json!({
                "type": "object",
                "properties": {
                    "board":  { "type": "string" },
                    "layer":  { "type": "string", "description": "KiCAD layer name (e.g. 'F.Cu')" }
                },
                "required": ["board", "layer"]
            }),
            |args, ctx| async move { handle_set_active_layer(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::Unsupported),
        tool!(
            "add_board_outline",
            "Add a rectangular board outline on Edge.Cuts, optionally using circular rounded \
             corners. This appends: on a board that already has an outline it leaves two \
             overlapping rectangles and a DRC failure, so replacing one means calling \
             delete_graphics(layer='Edge.Cuts') first.",
            json!({
                "type": "object",
                "properties": {
                    "board":          { "type": "string" },
                    "x1":             { "type": "number", "description": "Top-left X in mm" },
                    "y1":             { "type": "number", "description": "Top-left Y in mm" },
                    "x2":             { "type": "number", "description": "Bottom-right X in mm" },
                    "y2":             { "type": "number", "description": "Bottom-right Y in mm" },
                    "corner_radius":  { "type": "number", "minimum": 0, "description": "Circular corner radius in mm; must not exceed half the shorter side (0 = sharp)", "default": 0 }
                },
                "required": ["board", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_add_board_outline(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        super::pcb_board_outline::tool(),
        tool!(
            "delete_graphics",
            "Delete board graphics — lines, rectangles, arcs, circles, polygons, curves, text, \
             text boxes, and dimensions — that match every filter given. At least one of \
             'uuids', 'layer', or 'types' is required; 'dry_run' lists what would go without \
             deleting anything, and the UUIDs it reports can be passed straight back as 'uuids'. \
             Footprints, zones, tracks, vias, and graphics belonging to a footprint are never \
             touched, and neither are reference images (KiCad's API cannot identify one). \
             This clears an outline before add_board_outline, which appends: calling it twice \
             without deleting the old Edge.Cuts graphics first leaves two overlapping \
             outlines. set_board_size replaces every Edge.Cuts line segment itself, \
             line-drawn cut-outs included, and refuses when Edge.Cuts holds other shapes. \
             Acts on the board open in KiCad when it is \
             reachable, else on the file — 'source' says which.",
            json!({
                "type": "object",
                "properties": {
                    "board":   { "type": "string", "description": "Path to .kicad_pcb file" },
                    "layer":   { "type": "string", "description": "Only graphics on this layer (e.g. 'Edge.Cuts')" },
                    "uuids": {
                        "type": "array",
                        "description": "Only graphics with these UUIDs",
                        "items": { "type": "string" }
                    },
                    "types": {
                        "type": "array",
                        "description": "Only graphics of these kinds; 'shape' is a KiCad 11 ellipse or elliptical arc",
                        "items": { "type": "string", "enum": GRAPHIC_KINDS }
                    },
                    "dry_run": {
                        "type": "boolean",
                        "description": "List the matches without deleting them",
                        "default": false
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_delete_graphics(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "add_mounting_hole",
            "Add an NPTH mounting hole footprint at the specified position, under the \
             MountingHole library name stock KiCad 10 ships for that drill (3.2 → \
             MountingHole_3.2mm_M3, 3 → MountingHole_3mm). A drill KiCad ships no \
             footprint for is refused. Places KiCad's own library footprint when the \
             library resolves; otherwise an equivalent unplated hole under the same name.",
            json!({
                "type": "object",
                "properties": {
                    "board":          { "type": "string" },
                    "x":              { "type": "number", "description": "X position in mm" },
                    "y":              { "type": "number", "description": "Y position in mm" },
                    "drill_diameter": { "type": "number", "description": "Drill diameter in mm. Must be one KiCad 10 ships a MountingHole footprint for: 2, 2.1, 2.2, 2.5, 2.7, 3, 3.2, 3.5, 3.7, 4, 4.3, 4.5, 5, 5.3, 5.5, 6, 6.4, 6.5 or 8.4.", "default": 3.2 },
                    "reference":      { "type": "string", "description": "Designator for the hole (e.g. 'H1')", "default": "H1" }
                },
                "required": ["board", "x", "y"]
            }),
            |args, ctx| async move { handle_add_mounting_hole(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "import_svg_logo",
            "Import an SVG file as filled silkscreen or copper artwork (a logo, icon, or other \
             graphic). Curved paths are flattened into polygon outlines since KiCAD's board \
             format doesn't support Bezier curves in filled shapes. Each path paints by its \
             fill-rule, with holes cut into their outline. A path is refused if a contour \
             crosses itself or has touching lobes that do not form an outline and an \
             opposite-winding hole, or if its contours cross, overlap or coincide and it \
             is not nonzero with one winding. \
             Tries KiCAD IPC first, \
             falls back to a direct file edit if KiCAD isn't running.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string", "description": "Path to .kicad_pcb file" },
                    "svg":       { "type": "string", "description": "Path to the .svg file to import" },
                    "width_mm":  { "type": "number", "description": "Target width in mm of the SVG's viewport (aspect ratio preserved)" },
                    "x":         { "type": "number", "description": "X position of the SVG viewport's top-left corner in mm", "default": 0 },
                    "y":         { "type": "number", "description": "Y position of the SVG viewport's top-left corner in mm", "default": 0 },
                    "layer":     { "type": "string", "description": "Target layer", "default": "F.SilkS" }
                },
                "required": ["board", "svg", "width_mm"]
            }),
            |args, ctx| async move { handle_import_svg_logo(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        super::board_stackup::tool(),
        super::board_stackup_set::tool(),
        layers::set_board_layer_name_tool(),
    ]
}

/// `add_board_text`, served in the `pcb_text` toolset.
pub(super) fn add_board_text_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "add_board_text",
        "Add a silkscreen or fabrication text string to the board.",
        json!({
            "type": "object",
            "properties": {
                "board":     { "type": "string" },
                "text":      { "type": "string" },
                "x":         { "type": "number" },
                "y":         { "type": "number" },
                "layer":     { "type": "string", "description": "Layer name", "default": "F.SilkS" },
                "size":      { "type": "number", "exclusiveMinimum": 0, "description": "Font size in mm", "default": 1.0 },
                "rotation":  { "type": "number", "description": "Rotation in degrees", "default": 0 },
                "thickness": { "type": "number", "exclusiveMinimum": 0, "description": "Stroke thickness in mm (default: size * 0.15)" },
                "mirror":    { "type": "boolean", "description": "Mirror the glyphs; set true on back layers (e.g. B.SilkS) so text reads correctly from the back", "default": false },
                "bold":      { "type": "boolean", "description": "Render text bold", "default": false },
                "italic":    { "type": "boolean", "description": "Render text italic", "default": false }
            },
            "required": ["board", "text", "x", "y"]
        }),
        |args, ctx| async move { handle_add_board_text(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback)
}

/// `add_zone`, served in the `pcb_zones` toolset.
pub(super) fn add_zone_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "add_zone",
        "Add a copper fill zone polygon on a specified layer and net. Tries KiCAD IPC \
         first — with KiCAD live on this board the zone is created through the API and \
         refilled, so it shows up at once and is undoable there. Only when no live KiCAD \
         answers does it fall back to inserting the (zone …) S-expression into the file, \
         and that result carries a warning, because a file-only edit is invisible to an \
         open pcbnew and is lost on its next save. Refuses a net the board does not \
         declare rather than binding copper to net 0, and a layer the live board has not \
         enabled. A KiCad too busy to create the zone refuses as plan_blocked, nothing \
         created; if KiCad creates the zone but is too busy to refill it, the result has \
         zones_refilled: false and a warning: run refill_zones later rather than adding the \
         zone again.",
        zone_schema(),
        |args, ctx| async move { handle_add_zone(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback)
}
