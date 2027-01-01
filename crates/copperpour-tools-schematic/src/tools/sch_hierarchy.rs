//! `sch_hierarchy` toolset — sheet files, sheet object lifecycle (PR-A) plus
//! sheet pin lifecycle (PR-B): create a schematic file and set its page size;
//! add, edit, move, delete, duplicate a sheet; recursive hierarchy/page-numbering
//! queries; import/add/edit/delete sheet pins and a read-only pin/label sync
//! check.
//!
//! Every handler here is file-editing only — KiCAD's own IPC API has no
//! schematic-editing commands upstream (`schematic_commands.proto` is empty),
//! so there's no dual IPC/file path to maintain, unlike the PCB toolsets.

mod create;
mod hierarchy_query;
mod page;
mod renumber;
mod sheet_crud;
mod sheet_files;
mod sheet_pins;

#[cfg(test)]
mod create_schematic_ownership_tests;
#[cfg(test)]
mod error_kind_tests;
#[cfg(test)]
mod instance_path_lifecycle_tests;
#[cfg(test)]
mod page_tests;
#[cfg(test)]
mod saved_hierarchy_tests;
#[cfg(test)]
mod sheet_pin_resize_tests;
#[cfg(test)]
mod tests;

pub(crate) use copperpour_tool_api::tools::saved_hierarchy::{
    SavedHierarchy, SavedHierarchyError, load_saved_hierarchy, natural_compare,
};
pub(crate) use create::{handle_create_schematic, paper_dimensions};
pub use hierarchy_query::build_hierarchy_node;
#[cfg(test)]
pub(super) use page::stale_sheet_refusal;
pub(super) use page::{commit_sheet_edit, commit_sheets};
pub(crate) use sheet_files::MAX_HIERARCHY_DEPTH;
pub(crate) use sheet_pins::ALLOWED_PIN_TYPES;
pub(super) use sheet_pins::checked_pin_rotation;

use hierarchy_query::handle_get_sheet_hierarchy;
use page::{handle_set_page, handle_set_schematic_title_block};
use renumber::handle_renumber_sheet_pages;
use sheet_crud::{
    handle_add_hierarchical_sheet, handle_delete_sheet, handle_duplicate_sheet, handle_edit_sheet,
    handle_move_sheet,
};
use sheet_pins::{
    EDIT_SHEET_PIN_SIDE_DESC, SHEET_PIN_SIDE_DESC, handle_add_sheet_pin, handle_delete_sheet_pin,
    handle_edit_sheet_pin, handle_import_sheet_pins, handle_validate_sheet_pins,
};

#[cfg(test)]
use copperpour_sexp::prepare_command;
#[cfg(test)]
use copperpour_tool_api::tools::saved_hierarchy::{
    compare_page_numbers, page_as_integer, read_page_number, saved_sheet_instances,
};
#[cfg(test)]
use sheet_files::{
    ChildLink, HIERARCHY_PROSPECTIVE_FAULT, HierarchyProspectiveFault, create_blank_schematic,
    ensure_hierarchy_root_footer, regenerate_item_uuids, verify_committed_sheet,
};
#[cfg(test)]
use sheet_pins::{SheetBox, sheet_pin_edge_capacity, validate_pin_type};

use crate::tool;
use crate::tools::ToolDef;
use crate::tools::title_block_args;
use serde_json::json;

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "create_schematic",
            "Create a new blank .kicad_sch schematic file, on A4 unless another paper \
             size is given. Use set_schematic_page to change it later. A child sheet \
             inside a project must be linked from its owning root schematic with \
             add_hierarchical_sheet before it accepts writes (or create and link it \
             directly with add_hierarchical_sheet).",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Full path for the new .kicad_sch file" },
                    "size": {
                        "type": "string",
                        "description": "Paper size, e.g. 'A4', 'A3', 'USLetter' (default 'A4')",
                        "enum": ["A0", "A1", "A2", "A3", "A4", "A5",
                                 "A", "B", "C", "D", "E",
                                 "USLetter", "USLegal", "USLedger"],
                        "default": "A4"
                    },
                    "portrait": {
                        "type": "boolean",
                        "description": "Portrait instead of the default landscape",
                        "default": false
                    }
                },
                "required": ["path"]
            }),
            |args, ctx| async move { handle_create_schematic(args, ctx).await }
        ),
        tool!(
            "set_schematic_page",
            "Set the sheet's paper size (A0-A5, A-E, USLetter, USLegal, USLedger) and \
             orientation. Content outside the frame still exports and still nets up, so a \
             too-small page is a silent defect — check the layout extents against the size.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                    "size": {
                        "type": "string",
                        "description": "Paper size, e.g. 'A4', 'A3', 'A2', 'USLetter'",
                        "enum": ["A0", "A1", "A2", "A3", "A4", "A5",
                                 "A", "B", "C", "D", "E",
                                 "USLetter", "USLegal", "USLedger"]
                    },
                    "portrait": {
                        "type": "boolean",
                        "description": "Portrait instead of the default landscape",
                        "default": false
                    }
                },
                "required": ["schematic", "size"]
            }),
            |args, ctx| async move { handle_set_page(args, ctx).await }
        ),
        tool!(
            "set_schematic_title_block",
            "Set fields of a schematic sheet's title block, which ${TITLE}, ${ISSUE_DATE}, \
             ${REVISION}, ${COMPANY} and ${COMMENT1}..${COMMENT9} resolve from on that sheet. \
             scope 'hierarchy' sets the same fields on the file and every sheet file below \
             it, each shared file once, in one transaction. An omitted field keeps its \
             value, an empty string clears it, and values are stored verbatim. Edits the \
             saved files: refused while KiCad holds a target or the project's root \
             schematic open. Returns each sheet's title block read back after the write, \
             with the fields that changed.",
            title_block_args::schema(
                "schematic",
                "Path to .kicad_sch file",
                serde_json::Map::from_iter([(
                    "scope".to_string(),
                    json!({
                        "type": "string",
                        "enum": ["sheet", "hierarchy"],
                        "default": "sheet",
                        "description": "'sheet' edits this file only; 'hierarchy' also \
                                        edits every sheet file below it"
                    }),
                )]),
            ),
            |args, ctx| async move { handle_set_schematic_title_block(args, ctx).await }
        ),
        tool!(
            "add_hierarchical_sheet",
            "Insert a hierarchical sheet into a parent schematic, linking it to a child \
             .kicad_sch file. Creates the child file (blank) if it doesn't exist yet, or \
             links to it as-is if it does — reusing an existing file places the *same* \
             sub-circuit at a second location (KiCAD's multi-instance sheet pattern) rather \
             than duplicating it. If the linked file, or any file below it, already has \
             symbols, their hierarchical instance paths are patched immediately so ERC \
             resolves them, and paths naming a sheet that no longer exists are dropped. A \
             sheet added inside a child sheet is keyed from the project root through that \
             sheet; a child sheet placed more than once cannot take a new sheet.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to the parent .kicad_sch file" },
                    "sheet_file": { "type": "string", "description": "Filename of the child .kicad_sch, resolved relative to the parent's directory" },
                    "sheet_name": { "type": "string", "description": "Display name (Sheetname property). Default: 'Sheet'" },
                    "x": { "type": "number", "description": "Top-left X in mm. Default: 50" },
                    "y": { "type": "number", "description": "Top-left Y in mm. Default: 50" },
                    "width": { "type": "number", "exclusiveMinimum": 0, "description": "Sheet box width in mm. Default: 80" },
                    "height": { "type": "number", "exclusiveMinimum": 0, "description": "Sheet box height in mm. Default: 50" },
                    "project_name": { "type": "string", "description": PLACED_PROJECT_NAME_DESC }
                },
                "required": ["schematic", "sheet_file"]
            }),
            |args, ctx| async move { handle_add_hierarchical_sheet(args, ctx).await }
        ),
        tool!(
            "edit_sheet",
            "Rename, resize, reposition, repoint (Sheetfile), or show or hide the name and \
             file fields of an existing sheet. Provide at least one of: new_name, new_file, \
             hide_name, hide_file, or both x+y, or both width+height. Does NOT rename the \
             child file on disk when new_file is given — it only repoints the reference; \
             the file itself must already exist at that path.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "sheet_name": { "type": "string", "description": "Current Sheetname to look up" },
                    "new_name": { "type": "string" },
                    "new_file": { "type": "string" },
                    "hide_name": { "type": "boolean", "description": "true hides the sheet's name text on the sheet; false shows it. Omit to leave it as it is." },
                    "hide_file": { "type": "boolean", "description": "true hides the sheet's file name text on the sheet; false shows it. Omit to leave it as it is." },
                    "x": { "type": "number" }, "y": { "type": "number" },
                    "width": { "type": "number", "exclusiveMinimum": 0 }, "height": { "type": "number", "exclusiveMinimum": 0 },
                    "project_name": { "type": "string", "description": EDITED_PROJECT_NAME_DESC }
                },
                "required": ["schematic", "sheet_name"]
            }),
            |args, ctx| async move { handle_edit_sheet(args, ctx).await }
        ),
        tool!(
            "move_sheet",
            "Reposition a sheet on the parent canvas without touching any other field.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "sheet_name": { "type": "string" },
                    "x": { "type": "number" }, "y": { "type": "number" }
                },
                "required": ["schematic", "sheet_name", "x", "y"]
            }),
            |args, ctx| async move { handle_move_sheet(args, ctx).await }
        ),
        tool!(
            "delete_sheet",
            "Remove a sheet reference from the parent schematic. Does NOT delete the child \
             .kicad_sch file on disk. When other sheets still place that file, or a file \
             below it, its symbols drop the deleted sheet's instance paths. Remaining sheets' \
             page numbers may now have a gap — call renumber_sheet_pages afterward if that \
             matters.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "sheet_name": { "type": "string" }
                },
                "required": ["schematic", "sheet_name"]
            }),
            |args, ctx| async move { handle_delete_sheet(args, ctx).await }
        ),
        tool!(
            "duplicate_sheet",
            "Copy an existing sheet and its child .kicad_sch file under a new name/file, \
             offset slightly so the new sheet box doesn't overlap the source. The copy gets \
             its own internal schematic UUID and its symbols' hierarchical instance paths \
             are patched for the new sheet — it is a fully independent sub-circuit, not a \
             live-linked reuse (for that, use add_hierarchical_sheet pointed at the existing file).",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "source_sheet_name": { "type": "string" },
                    "new_sheet_name": { "type": "string" },
                    "new_file": { "type": "string", "description": "Filename for the copy, resolved relative to the parent's directory. Must not already exist." },
                    "project_name": { "type": "string", "description": PLACED_PROJECT_NAME_DESC }
                },
                "required": ["schematic", "source_sheet_name", "new_sheet_name", "new_file"]
            }),
            |args, ctx| async move { handle_duplicate_sheet(args, ctx).await }
        ),
        tool!(
            "get_sheet_hierarchy",
            "Recursively walk the sheet tree starting from a schematic file, returning \
             nested JSON: each sheet's name/file/uuid/position/size/page/pins plus its own \
             children. Handles missing child files and reference cycles gracefully instead \
             of failing.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Root schematic to start from" },
                    "project_name": { "type": "string", "description": QUERY_PROJECT_NAME_DESC }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_get_sheet_hierarchy(args, ctx).await }
        ),
        tool!(
            "renumber_sheet_pages",
            "Walk the whole sheet tree from a root schematic and reassign sequential page \
             numbers (2, 3, 4, ... — page 1 is always the root and is left untouched) in \
             depth-first order; the sheets inside a sheet file placed more than once get a \
             page per placement. Fixes gaps left by delete_sheet/duplicate_sheet. Only \
             touches files whose page numbers actually changed.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Root schematic to start from" },
                    "project_name": { "type": "string", "description": RENUMBERED_PROJECT_NAME_DESC }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_renumber_sheet_pages(args, ctx).await }
        ),
        super::sch_instance_repair::tool(),
        super::sch_transfer::tool(),
        super::sch_transfer::split_tool(),
        tool!(
            "import_sheet_pins",
            "Scan the child sheet's hierarchical_labels and auto-generate matching pins on \
             the parent sheet block, skipping names that already have a pin. This is the \
             primary, expected way sheet pins get created — mirrors KiCAD's own 'Import Sheet \
             Pins' command rather than pairing every pin to a label by hand. New pins are \
             placed along one edge of the sheet box, stacked below any existing pins.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to the parent .kicad_sch file" },
                    "sheet_name": { "type": "string" },
                    "side": { "type": "string", "enum": ["right", "left", "top", "bottom"], "description": "Which edge to place new pins on; new pins stack down a left/right edge and along a top/bottom one, below the pins already on that edge. Sets each pin's rotation, which is what KiCad reads the edge from. An import that would not fit on the named edge is refused entire and writes nothing, because KiCad clamps a pin placed past a corner back onto the box. Default: 'right'" }
                },
                "required": ["schematic", "sheet_name"]
            }),
            |args, ctx| async move { handle_import_sheet_pins(args, ctx).await }
        ),
        tool!(
            "add_sheet_pin",
            "Manually add a single pin to an existing sheet block. Prefer import_sheet_pins \
             for the common case; use this when a hierarchical_label hasn't been written yet \
             or a pin needs to exist ahead of the label. Pass 'side' to put the pin on the \
             top or bottom edge; without it the pin is written on the right edge as before.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "sheet_name": { "type": "string" },
                    "pin_name": { "type": "string" },
                    "pin_type": { "type": "string", "enum": ALLOWED_PIN_TYPES },
                    "x": { "type": "number" }, "y": { "type": "number" },
                    "side": { "type": "string", "enum": ["right", "left", "top", "bottom"], "description": SHEET_PIN_SIDE_DESC }
                },
                "required": ["schematic", "sheet_name", "pin_name", "pin_type", "x", "y"]
            }),
            |args, ctx| async move { handle_add_sheet_pin(args, ctx).await }
        ),
        tool!(
            "edit_sheet_pin",
            "Rename a sheet pin, change its electrical type, move it, or move it to a \
             different edge of the sheet box. Provide at least one of: new_name, pin_type, \
             side, or both x+y.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "sheet_name": { "type": "string" },
                    "pin_name": { "type": "string", "description": "Current pin name to look up" },
                    "new_name": { "type": "string" },
                    "pin_type": { "type": "string", "enum": ALLOWED_PIN_TYPES },
                    "x": { "type": "number" }, "y": { "type": "number" },
                    "side": { "type": "string", "enum": ["right", "left", "top", "bottom"], "description": EDIT_SHEET_PIN_SIDE_DESC }
                },
                "required": ["schematic", "sheet_name", "pin_name"]
            }),
            |args, ctx| async move { handle_edit_sheet_pin(args, ctx).await }
        ),
        super::sch_label_rename::tool(),
        tool!(
            "move_schematic_label",
            "Move one saved KiCad label by UUID to an absolute position in mm, carrying its \
             fields without moving wires or changing the label's settings.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Path to the saved .kicad_sch file" },
                    "uuid": { "type": "string", "description": "Label UUID from list_schematic_labels" },
                    "x": { "type": "number", "description": "Destination X in mm, rounded to KiCad's 0.0001 mm unit" },
                    "y": { "type": "number", "description": "Destination Y in mm, rounded to KiCad's 0.0001 mm unit" }
                },
                "required": ["schematic", "uuid", "x", "y"]
            }),
            |args, ctx| async move { super::sch_wiring::handle_move_schematic_label(args, ctx).await }
        ),
        tool!(
            "delete_sheet_pin",
            "Remove a single pin from a sheet without touching the rest of the sheet.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string" },
                    "sheet_name": { "type": "string" },
                    "pin_name": { "type": "string" }
                },
                "required": ["schematic", "sheet_name", "pin_name"]
            }),
            |args, ctx| async move { handle_delete_sheet_pin(args, ctx).await }
        ),
        tool!(
            "validate_sheet_pins",
            "Read-only. Walk the whole sheet tree from a root schematic and report \
             hierarchical_labels with no matching parent sheet pin, and sheet pins with no \
             matching child hierarchical_label. Also reports stored pin positions that disagree \
             with their rotation-selected sheet edge, including positions past a corner. \
             Does not modify anything — use as a pre-ERC \
             sanity check or to catch drift after manual edits.",
            json!({
                "type": "object",
                "properties": {
                    "schematic": { "type": "string", "description": "Root schematic to start from" }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_validate_sheet_pins(args, ctx).await }
        ),
    ]
}

const QUERY_PROJECT_NAME_DESC: &str = "Project name key for instance entries. Default: the \
     first project that owns the schematic, or the schematic file's stem when none does";
const PLACED_PROJECT_NAME_DESC: &str = "Project name key for instance entries; defaults to the \
     schematic file's stem when no project owns it. The edit applies to every project that places \
     the schematic whatever name is given, and the reply's sheet field reports the first owning \
     project's page and lists the others in shared_with. A name other than an owning project's is \
     refused";
const EDITED_PROJECT_NAME_DESC: &str = "Project name whose page the reply reports; the edit \
     itself applies to every owning project. Default: the first owning project, or the schematic \
     file's stem when no project owns it. A name other than an owning project's is refused";
const RENUMBERED_PROJECT_NAME_DESC: &str = "Project name key for instance entries. Default: the \
     first project that owns the schematic, or the schematic file's stem when none does. A \
     name other than an owning project's is refused";
