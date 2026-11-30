//! `sch_hierarchy` toolset — sheet files, sheet object lifecycle (PR-A) plus
//! sheet pin lifecycle (PR-B): create a schematic file and set its page size;
//! add, edit, move, delete, duplicate a sheet; recursive hierarchy/page-numbering
//! queries; import/add/edit/delete sheet pins and a read-only pin/label sync
//! check.
//!
//! Every handler here is file-editing only — KiCAD's own IPC API has no
//! schematic-editing commands upstream (`schematic_commands.proto` is empty),
//! so there's no dual IPC/file path to maintain, unlike the PCB toolsets.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::title_block_args::{self, TitleBlockUpdate};
use crate::tools::{
    get_path, invalid_arg, opt_bool_flag, opt_f64, opt_positive_f64, opt_str, project_name_for,
    require_f64, require_str, ToolContext, ToolDef,
};
use copperpour_schematic_editor as cse;
use copperpour_sexp::schematic::{format_hierarchical_sheet, sheet_files, HierarchicalSheetSpec};
use copperpour_sexp::title_block::TitleBlock;
use copperpour_sexp::writer::{write_atomic_if_unchanged, write_new_atomic};
use copperpour_sexp::{
    commit_command, commit_file_transaction, parse_sexp, prepare_command, read_consistent,
    FileTransition, ItemAnchor, ItemId, SchematicCommand, SexpNode,
};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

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
                    "project_name": { "type": "string", "description": PLACED_PROJECT_NAME_DESC }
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
                    "project_name": { "type": "string", "description": PLACED_PROJECT_NAME_DESC }
                },
                "required": ["schematic"]
            }),
            |args, ctx| async move { handle_renumber_sheet_pages(args, ctx).await }
        ),
        super::sch_instance_repair::tool(),
        super::sch_transfer::tool(),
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

pub(crate) async fn handle_create_schematic(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "path")?;
    let size = opt_str(args, "size").unwrap_or("A4").to_string();
    let portrait = args["portrait"].as_bool().unwrap_or(false);
    let (w, h) = match paper_dimensions(&size) {
        Ok(dims) => dims,
        Err(e) => return Ok(e),
    };
    let (width_mm, height_mm) = if portrait { (h, w) } else { (w, h) };

    // Build a minimal valid schematic and save via cse's atomic writer.
    let template = crate::tools::blank_schematic_template_with_paper(&size, portrait);
    // Write the template then immediately load/save through cse so the file
    // is normalised to cse's writer output format.
    write_new_atomic(&path, &template)?;
    // The file exists now, so a failure from here on is not a refusal.
    if let Err(error) = cse::Schematic::load(&path).and_then(|sch| sch.overwrite()) {
        let error = anyhow::Error::from(error);
        if crate::tools::readback_mismatch_path(&error).is_some() {
            return Err(error);
        }
        return Ok(crate::tools::mutation_outcome_uncertain(
            &path,
            "create_schematic",
            format!("the created schematic could not be rewritten: {error}"),
        ));
    }
    let ownership = ownership_report(crate::tools::resolve_schematic_ownership(&path));
    Ok(CallToolResult::json(&json!({
        "created": path.display().to_string(),
        "size": size,
        "portrait": portrait,
        "width_mm": width_mm,
        "height_mm": height_mm,
        "ownership": ownership
    })))
}

fn ownership_report(
    resolved: Result<Option<crate::tools::SchematicOwnership>, crate::tools::SchematicTargetError>,
) -> Value {
    match resolved {
        Ok(None) => json!({ "status": "standalone" }),
        Ok(Some(owner)) => json!({
            "status": "owned",
            "project_file": owner.project_file.display().to_string(),
            "root_schematic": owner.root_schematic.display().to_string(),
        }),
        Err(crate::tools::SchematicTargetError::ProjectConflict {
            target,
            roots,
            reason: crate::tools::ProjectConflictReason::Unlinked,
        }) => {
            let candidate_roots: Vec<String> =
                roots.iter().map(|r| r.display().to_string()).collect();
            let next_calls = crate::tools::unlinked_schematic_next_calls(&target, &roots);
            json!({
                "status": "unlinked",
                "candidate_roots": candidate_roots,
                "next_calls": next_calls,
                "note": "This schematic is not linked from any candidate project root. Writes to it will be refused with an ownership conflict until it is linked with add_hierarchical_sheet (or moved outside unrelated projects if it is a standalone schematic)."
            })
        }
        Err(
            ref error @ crate::tools::SchematicTargetError::ProjectConflict {
                ref roots, reason, ..
            },
        ) => {
            let candidate_roots: Vec<String> =
                roots.iter().map(|r| r.display().to_string()).collect();
            let reason_str = match reason {
                crate::tools::ProjectConflictReason::MultipleOwners => "multiple_owners",
                crate::tools::ProjectConflictReason::IncompleteHierarchy => "incomplete_hierarchy",
                crate::tools::ProjectConflictReason::Unlinked => "unlinked",
            };
            json!({
                "status": "conflict",
                "reason": reason_str,
                "candidate_roots": candidate_roots,
                "note": error.to_string(),
            })
        }
        Err(error) => json!({
            "status": "unknown",
            "reason": error.to_string(),
        }),
    }
}

/// Paper sizes KiCad accepts in a `(paper …)` node, with their landscape
/// dimensions in mm — reported back so the caller can sanity-check the layout
/// against the frame instead of discovering the overflow at print time.
pub(crate) const PAPER_SIZES: &[(&str, f64, f64)] = &[
    ("A0", 1189.0, 841.0),
    ("A1", 841.0, 594.0),
    ("A2", 594.0, 420.0),
    ("A3", 420.0, 297.0),
    ("A4", 297.0, 210.0),
    ("A5", 210.0, 148.0),
    ("A", 279.4, 215.9),
    ("B", 431.8, 279.4),
    ("C", 558.8, 431.8),
    ("D", 863.6, 558.8),
    ("E", 1117.6, 863.6),
    ("USLetter", 279.4, 215.9),
    ("USLegal", 355.6, 215.9),
    ("USLedger", 431.8, 279.4),
];

/// Landscape width and height of a named paper size, or the `invalid_argument`
/// refusal naming every size that would have worked.
pub(crate) fn paper_dimensions(size: &str) -> Result<(f64, f64), CallToolResult> {
    match PAPER_SIZES.iter().find(|(n, _, _)| *n == size) {
        Some(&(_, w, h)) => Ok((w, h)),
        None => {
            let valid = PAPER_SIZES
                .iter()
                .map(|(n, _, _)| *n)
                .collect::<Vec<_>>()
                .join(", ");
            Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "size".into(),
                    reason: format!("unknown paper size '{size}'; valid: {valid}"),
                },
                format!("Argument 'size' is invalid: unknown paper size '{size}'; valid: {valid}"),
            ))
        }
    }
}

async fn handle_set_page(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let size = match require_str(args, "size") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let portrait = args["portrait"].as_bool().unwrap_or(false);

    let dims = match paper_dimensions(&size) {
        Ok(dims) => dims,
        Err(e) => return Ok(e),
    };
    let (w, h) = if portrait { (dims.1, dims.0) } else { dims };

    let node = if portrait {
        format!("(paper \"{size}\" portrait)")
    } else {
        format!("(paper \"{size}\")")
    };

    let mut content = read_consistent(&sch_path)?;
    let expected = content.clone();
    match content.find("(paper ") {
        Some(start) => {
            let end = start
                + content[start..]
                    .find(')')
                    .map(|p| p + 1)
                    .unwrap_or(content.len() - start);
            content.replace_range(start..end, &node);
        }
        None => {
            // A freshly created blank sheet has no paper node; it belongs in
            // the header, right after the uuid.
            let anchor = content
                .find("(uuid ")
                .and_then(|p| content[p..].find(')').map(|q| p + q + 1))
                .unwrap_or_else(|| content.find('\n').map(|p| p + 1).unwrap_or(0));
            content.insert_str(anchor, &format!("\n  {node}"));
        }
    }
    write_atomic_if_unchanged(&sch_path, &expected, &content)?;

    Ok(CallToolResult::json(&json!({
        "size": size,
        "portrait": portrait,
        "width_mm": w,
        "height_mm": h
    })))
}

/// One sheet file `set_schematic_title_block` edits: the exact source it was
/// read as, and the title block in it.
struct TitleBlockTarget {
    path: PathBuf,
    source: String,
    block: TitleBlock,
}

/// `schematic` alone, or for `hierarchy` it and every sheet file below it,
/// each once, in the order a depth-first walk first reaches them. Refuses a
/// missing sheet file, or a title block the model cannot hold, before
/// anything is written.
fn title_block_targets(
    schematic: &Path,
    hierarchy: bool,
) -> anyhow::Result<Result<Vec<TitleBlockTarget>, CallToolResult>> {
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    let mut pending = vec![(schematic.to_path_buf(), 0usize)];
    while let Some((path, depth)) = pending.pop() {
        if !seen.insert(path.canonicalize().unwrap_or_else(|_| path.clone())) {
            continue;
        }
        if depth > MAX_HIERARCHY_DEPTH {
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::UnsupportedCapability {
                    capability: "sheet_hierarchy_deeper_than_limit".to_string(),
                    kicad_version: None,
                },
                format!(
                    "The hierarchy below '{}' is deeper than {MAX_HIERARCHY_DEPTH} sheets. No \
                     sheet was modified.",
                    schematic.display()
                ),
            )));
        }
        let source = read_consistent(&path)?;
        let tree = parse_sexp(&source)?;
        let block = match copperpour_sexp::title_block::read(&tree) {
            Ok(block) => block,
            Err(error) => return Ok(Err(title_block_args::unrepresentable(&path, &error))),
        };
        if hierarchy {
            let dir = parent_dir(&path);
            // Reversed so the stack visits sheets in file order.
            for file in sheet_files(&tree).into_iter().rev() {
                let child = dir.join(file);
                if !child.is_file() {
                    return Ok(Err(CallToolResult::error_kind(
                        ToolErrorKind::file_not_found(&child),
                        format!(
                            "Sheet file '{}', placed by '{}', does not exist. No sheet was \
                             modified; restore it, or use scope 'sheet'.",
                            child.display(),
                            path.display()
                        ),
                    )));
                }
                pending.push((child, depth + 1));
            }
        }
        targets.push(TitleBlockTarget {
            path,
            source,
            block,
        });
    }
    Ok(Ok(targets))
}

/// Write `transitions` as one transaction, journaled beside `root`, the
/// project's root schematic or a loose sheet, where recovery looks. `sheets`
/// are the sheets the edit was planned for, written or not. Refused with
/// nothing written when one lies outside that directory, while KiCad holds
/// `root` or one of them open, or when a sheet changed after it was read.
pub(super) fn commit_sheets(
    root: &Path,
    sheets: &[&Path],
    transitions: Vec<FileTransition>,
) -> anyhow::Result<Result<(), CallToolResult>> {
    let journal_dir = parent_dir(root);
    let journal_root = journal_dir.canonicalize()?;
    if let Some(outside) = sheets.iter().find(|path| {
        !path
            .canonicalize()
            .is_ok_and(|path| path.starts_with(&journal_root))
    }) {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::UnsupportedCapability {
                capability: "sheet_outside_project_directory".to_string(),
                kicad_version: None,
            },
            format!(
                "Sheet file '{}' lies outside the project directory '{}', where the \
                 transaction journal is kept. No sheet was modified.",
                outside.display(),
                journal_dir.display()
            ),
        )));
    }
    // Eeschema locks only the root schematic and saves every sheet from
    // memory, so the root's lock guards sheets the transaction never names;
    // the transaction checks its own targets again as it writes them. An
    // unchanged sheet is checked too: the editor may hold a newer one.
    for path in std::iter::once(root).chain(sheets.iter().copied()) {
        copperpour_sexp::writer::ensure_kicad_design_document_is_closed(path)?;
    }
    if !transitions.is_empty() {
        if let Err(error) = commit_file_transaction(&journal_dir, transitions) {
            return match stale_sheet_refusal(&error) {
                Some(refusal) => Ok(Err(refusal)),
                None => Err(error.into()),
            };
        }
    }
    Ok(Ok(()))
}

/// A commit refused because a sheet changed after it was read. That check
/// runs before the journal is written, so a before-image conflict changed
/// nothing. Any other failure (a stuck older journal, or a write that did not
/// stay durable) is returned as it is for dispatch to classify.
pub(super) fn stale_sheet_refusal(error: &copperpour_sexp::SexpError) -> Option<CallToolResult> {
    let copperpour_sexp::SexpError::TransactionConflict {
        path,
        kind: copperpour_sexp::TransactionConflictKind::BeforeImage,
        ..
    } = error
    else {
        return None;
    };
    Some(CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![path.display().to_string()],
        },
        format!(
            "'{}' changed after it was read, so no sheet was modified. Reload and retry.",
            path.display()
        ),
    ))
}

async fn handle_set_schematic_title_block(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "set_schematic_title_block";
    let schematic = get_path(args, "schematic")?;
    let scope = opt_str(args, "scope").unwrap_or("sheet");
    if !matches!(scope, "sheet" | "hierarchy") {
        return Ok(invalid_arg(
            "scope",
            &format!("must be 'sheet' or 'hierarchy', got '{scope}'"),
        ));
    }
    let update = match TitleBlockUpdate::from_arguments(args) {
        Ok(update) => update,
        Err(error) => return Ok(error),
    };
    if !schematic.is_file() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&schematic),
            format!("Schematic '{}' not found", schematic.display()),
        ));
    }

    let root = match crate::tools::resolve_schematic_ownership(&schematic) {
        Ok(ownership) => ownership.map(|ownership| ownership.editor_schematic()),
        Err(error) => return Ok(error.into_tool_result()),
    };
    let targets = match title_block_targets(&schematic, scope == "hierarchy")? {
        Ok(targets) => targets,
        Err(refusal) => return Ok(refusal),
    };
    let mut sheets = Vec::new();
    let mut transitions = Vec::new();
    for TitleBlockTarget {
        path,
        source,
        block,
    } in targets
    {
        let intended = update.applied_to(&block);
        let changed = intended != block;
        if changed {
            let replacement = copperpour_sexp::title_block::replace(&source, &intended)?;
            transitions.push(FileTransition::replace(&path, source, replacement));
        }
        sheets.push((path, block, intended, changed));
    }
    let paths: Vec<&Path> = sheets.iter().map(|(path, ..)| path.as_path()).collect();
    if let Err(refusal) = commit_sheets(root.as_deref().unwrap_or(&schematic), &paths, transitions)?
    {
        return Ok(refusal);
    }

    let committed: Vec<String> = sheets
        .iter()
        .filter(|(.., changed)| *changed)
        .map(|(path, ..)| path.display().to_string())
        .collect();
    let mut results = Vec::new();
    let mut unproven = Vec::new();
    for (path, before, intended, changed) in sheets {
        let after = if changed {
            match title_block_args::read_back(&path, &intended) {
                Ok(after) => after,
                Err(reason) => {
                    unproven.push((path, reason));
                    continue;
                }
            }
        } else {
            intended
        };
        results.push(json!({
            "file": path.display().to_string(),
            "title_block": title_block_args::to_json(&after),
            "changed": after.changed_from(&before),
        }));
    }

    if let Some((path, _)) = unproven.first() {
        let reasons: Vec<String> = unproven
            .iter()
            .map(|(path, reason)| format!("{}: {reason}", path.display()))
            .collect();
        return Ok(crate::tools::mutation_outcome_uncertain(
            path,
            OPERATION,
            format!(
                "{}. The transaction replaced {}.",
                reasons.join("; "),
                committed.join(", ")
            ),
        ));
    }

    Ok(CallToolResult::json(&json!({
        "schematic": schematic.display().to_string(),
        "scope": scope,
        "sheets": results,
        "source": "file",
        "saved": true
    })))
}

// ─── Shared helpers ─────────────────────────────────────────────────────────

pub(crate) const MAX_HIERARCHY_DEPTH: usize = 20;
/// A sheet pin's shapes, and the hierarchical and global label's.
pub(crate) const ALLOWED_PIN_TYPES: &[&str] =
    &["input", "output", "bidirectional", "tri_state", "passive"];
const SHEET_PIN_SPACING_MM: f64 = 2.54;

/// Slack for turning a coordinate into a slot index.
///
/// Both directions of the conversion divide by the spacing, and neither the
/// spacing nor a span subtraction is exact in binary. A thousandth of the
/// nanometre KiCad stores a coordinate in is far below anything a file can
/// express and far above the error the division introduces.
const SLOT_EPSILON: f64 = 1e-9;
const SHEET_PIN_SIDE_DESC: &str =
    "Which edge of the sheet box the pin sits on. This is what KiCad reads the pin's \
     orientation from (right 0°, top 90°, left 180°, bottom 270°); it is not \
     inferred from the position. When given, the position must already be on that edge or \
     the call is refused, because KiCad would otherwise move the pin to the named edge on \
     load. Default: 'right', which is what these tools have always written.";

const EDIT_SHEET_PIN_SIDE_DESC: &str =
    "Which edge of the sheet box the pin sits on. This is what KiCad reads the pin's \
     orientation from (right 0°, top 90°, left 180°, bottom 270°). When given, the position \
     the pin ends up with must be on that edge or the call is refused, because KiCad would \
     otherwise move the pin to the named edge on load. When omitted with x+y, the side follows \
     the new position: on another edge, the pin takes that edge; on its own edge or a corner \
     of it, the pin keeps its side; on a corner of two other edges, it takes the first of \
     right, left, top, bottom; on no edge, the side is left unchanged. Omitted without x+y, \
     the side is left unchanged.";

const QUERY_PROJECT_NAME_DESC: &str = "Project name key for instance entries. Default: the \
     project that owns the schematic, or the schematic file's stem when none does";
const PLACED_PROJECT_NAME_DESC: &str = "Project name key for instance entries. Default: the \
     project that owns the schematic, or the schematic file's stem when none does. A name \
     other than the owning project's is refused";

fn validate_pin_type(pin_type: &str) -> Result<(), CallToolResult> {
    if ALLOWED_PIN_TYPES.contains(&pin_type) {
        Ok(())
    } else {
        Err(argument_refusal(
            "pin_type",
            format!(
                "Invalid pin_type '{}' — must be one of: {}",
                pin_type,
                ALLOWED_PIN_TYPES.join(", ")
            ),
        ))
    }
}

/// The four sheet-box edges a pin may sit on, in the order the schema lists them.
const SHEET_PIN_SIDES: &[&str] = &["right", "left", "top", "bottom"];

/// One nanometre in millimetres — KiCad's own schematic resolution, and so the
/// most a pin position may differ from an edge before it is a different point.
const SHEET_PIN_EDGE_TOLERANCE_MM: f64 = 1e-6;

/// The rotation KiCad reads as "this pin is on that edge".
///
/// KiCad does not derive a sheet pin's edge from its position: the rotation in
/// the pin's `at` selects the edge, and a pin whose position sits on a
/// different one is *relocated* on load. So the rotation is the side, and
/// writing the wrong one produces a file that stops describing what the editor
/// shows.
fn rotation_for_sheet_pin_side(side: &str) -> Option<f64> {
    match side {
        "right" => Some(0.0),
        "top" => Some(90.0),
        "left" => Some(180.0),
        "bottom" => Some(270.0),
        _ => None,
    }
}

/// Inverse of [`rotation_for_sheet_pin_side`], so a response can name the side
/// the written pin actually carries instead of echoing the requested one.
/// `None` for a rotation KiCad does not map to an edge.
fn sheet_pin_side_for_rotation(rotation: Option<f64>) -> Option<&'static str> {
    let rotation = rotation?;
    SHEET_PIN_SIDES
        .iter()
        .copied()
        .find(|side| rotation_for_sheet_pin_side(side) == Some(rotation))
}

/// Accept a `side` argument, returning the rotation it selects.
fn sheet_pin_rotation_for(side: &str) -> Result<f64, CallToolResult> {
    rotation_for_sheet_pin_side(side).ok_or_else(|| {
        invalid_arg(
            "side",
            &format!(
                "'{}' is not a sheet edge — must be one of: {}",
                side,
                SHEET_PIN_SIDES.join(", ")
            ),
        )
    })
}

/// A sheet block's box: top-left corner plus size, in schematic millimetres.
#[derive(Clone, Copy)]
struct SheetBox {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl SheetBox {
    fn of(sheet: &cse::Sheet) -> Self {
        let (x, y) = sheet.position();
        SheetBox {
            x,
            y,
            width: sheet.width,
            height: sheet.height,
        }
    }

    /// The edge `side` names, or `None` for a name that is not one.
    fn edge(&self, side: &str) -> Option<SheetEdge> {
        let (axis, coordinate) = match side {
            "right" => ("x", self.x + self.width),
            "left" => ("x", self.x),
            "top" => ("y", self.y),
            "bottom" => ("y", self.y + self.height),
            _ => return None,
        };
        let (span_axis, span_start, span_end) = if axis == "x" {
            ("y", self.y, self.y + self.height)
        } else {
            ("x", self.x, self.x + self.width)
        };
        Some(SheetEdge {
            axis,
            coordinate,
            span_axis,
            span_start,
            span_end,
        })
    }
}

/// The rotation of the edge a moved pin now sits on, or `None` to leave it alone.
///
/// A pin moved to another edge without a `side` keeps the rotation of the old
/// one, and KiCad would then relocate it on load. A position on the edge it
/// already names, including a corner it shares, stays as it is, and a position
/// on no edge is left for the existing `side`-less behaviour. A corner of two
/// edges the pin is not on takes the first of them in [`SHEET_PIN_SIDES`]
/// (right, left, top, bottom).
fn rotation_for_moved_pin(
    sheet_box: SheetBox,
    x: f64,
    y: f64,
    current: Option<f64>,
) -> Option<f64> {
    let on_edge = |side: &str| {
        let Some(edge) = sheet_box.edge(side) else {
            return false;
        };
        let (fixed, along) = if edge.axis == "x" { (x, y) } else { (y, x) };
        (fixed - edge.coordinate).abs() <= SHEET_PIN_EDGE_TOLERANCE_MM
            && along >= edge.span_start - SHEET_PIN_EDGE_TOLERANCE_MM
            && along <= edge.span_end + SHEET_PIN_EDGE_TOLERANCE_MM
    };
    let sides: Vec<&str> = SHEET_PIN_SIDES
        .iter()
        .copied()
        .filter(|side| on_edge(side))
        .collect();
    if sides
        .iter()
        .any(|side| rotation_for_sheet_pin_side(side) == current)
    {
        return None;
    }
    sides
        .first()
        .and_then(|side| rotation_for_sheet_pin_side(side))
}

/// One edge of a sheet box: the axis a pin on it is pinned to and the
/// coordinate it must hold there, plus how far the edge runs along the other
/// axis. KiCad constrains a pin on both — a position past a corner is clamped
/// to that corner, corners themselves included.
struct SheetEdge {
    axis: &'static str,
    coordinate: f64,
    span_axis: &'static str,
    span_start: f64,
    span_end: f64,
}

/// Refuse a position that is not on the edge the caller named.
///
/// KiCad would accept the write and then move the pin to the edge the rotation
/// selects, leaving the tool reporting a position the editor does not use. A
/// refusal at Copperpour's boundary is the only point at which the caller still
/// learns that the request cannot be carried out.
fn ensure_pin_is_on_sheet_edge(
    sheet_box: SheetBox,
    sheet_name: &str,
    side: &str,
    x: f64,
    y: f64,
) -> Result<(), CallToolResult> {
    let Some(edge) = sheet_box.edge(side) else {
        return Ok(());
    };
    let coordinate_on = |axis: &str| if axis == "x" { x } else { y };

    let axis = edge.axis;
    let actual = coordinate_on(axis);
    let expected = edge.coordinate;
    if (actual - expected).abs() > SHEET_PIN_EDGE_TOLERANCE_MM {
        return Err(invalid_arg(
            axis,
            &format!(
                "{axis} = {actual} is not on the '{side}' edge of sheet '{sheet_name}', which is \
                 {axis} = {expected}. KiCad relocates a sheet pin whose position and side \
                 disagree, so the pin would not stay where this call puts it"
            ),
        ));
    }

    // On the right line but past the end of it: KiCad pulls the pin back to the
    // corner, which is the same failure one axis over.
    let span_axis = edge.span_axis;
    let along = coordinate_on(span_axis);
    let (start, end) = (edge.span_start, edge.span_end);
    if along < start - SHEET_PIN_EDGE_TOLERANCE_MM || along > end + SHEET_PIN_EDGE_TOLERANCE_MM {
        return Err(invalid_arg(
            span_axis,
            &format!(
                "{span_axis} = {along} is past the end of the '{side}' edge of sheet \
                 '{sheet_name}', which runs from {span_axis} = {start} to {end}. KiCad clamps a \
                 sheet pin to the nearest corner rather than leaving it off the box, so the pin \
                 would not stay where this call puts it"
            ),
        ));
    }
    Ok(())
}

/// Refuse a whole import that would run an edge past its corner.
///
/// `import_sheet_pins` derives every position itself, so the caller cannot see
/// the overflow in its own arguments the way `add_sheet_pin`'s caller can. The
/// message therefore has to say how many pins the edge holds and how far down it
/// is already filled, and that nothing was written — the import is refused entire.
///
/// `filled_through` is a slot, not a pin count: an edge holding two pins in slots
/// 1 and 3 is filled through slot 3, and saying it "carries 2" would leave the
/// reader unable to work out why the import ran out of room.
/// How many 2.54 mm slots an edge has room for, counting from the corner.
///
/// Both the refusal below and `import_sheet_pins` need this number, and they
/// have to agree: the import decides a pin is off the edge by it, and the
/// refusal tells the caller how many the edge holds. Two copies of the
/// expression could drift into saying different things about the same edge.
fn sheet_pin_edge_capacity(sheet_box: SheetBox, side: &str) -> usize {
    sheet_box
        .edge(side)
        .map(|edge| {
            // The span is a subtraction, so an edge that is an exact number of
            // slots long rarely divides to an exact integer: a 5.08 mm edge at
            // y = 50 measures 5.079999999999998, and an untoleranced floor()
            // calls it one slot instead of two. That undercount is not cosmetic
            // — it decides which pins count as being on the edge at all, so it
            // strands a valid last-slot pin and lets an import write over it.
            (((edge.span_end - edge.span_start) / SHEET_PIN_SPACING_MM) + SLOT_EPSILON).floor()
                as usize
        })
        .unwrap_or(0)
}

fn sheet_pin_edge_is_full(
    sheet_box: SheetBox,
    sheet_name: &str,
    side: &str,
    filled_through: usize,
    free_below: usize,
    first_that_did_not_fit: &str,
) -> CallToolResult {
    let capacity = sheet_pin_edge_capacity(sheet_box, side);
    // One pin parked at the far end fills the edge "through" its slot while
    // leaving the slots before it empty. Telling that caller to enlarge the
    // sheet sends them to the wrong remedy, so the gap is named instead.
    let gaps = if free_below > 0 {
        format!(
            " {free_below} slot(s) before it are empty, but an import continues after the \
             furthest pin rather than filling gaps, so moving or deleting the outlying pin is \
             the smaller fix here."
        )
    } else {
        String::new()
    };
    // An edge with nothing on it is not "filled through slot 0".
    let filled = if filled_through == 0 {
        "is empty".to_string()
    } else {
        format!("is already filled through slot {filled_through}")
    };
    let message = format!(
        "The '{side}' edge of sheet '{sheet_name}' holds {capacity} sheet pins at \
         {SHEET_PIN_SPACING_MM} mm apart and {filled}, \
         so '{first_that_did_not_fit}' \
         and everything after it would be placed past a corner. KiCad clamps such a pin back onto \
         the box, piling the overflow on the corner instead of leaving it where it was written, \
         so the import is refused entire and nothing was written.{gaps} Enlarge the sheet with \
         edit_sheet, or import onto more than one side."
    );
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "import_sheet_pins".to_string(),
            reasons: vec![format!(
                "the '{side}' edge of sheet '{sheet_name}' has no slot for \
                 '{first_that_did_not_fit}'"
            )],
        },
        message,
    )
}

fn parent_dir(sch_path: &Path) -> PathBuf {
    copperpour_sexp::writer::parent_directory(sch_path).to_path_buf()
}

#[cfg(test)]
fn create_blank_schematic(path: &Path) -> anyhow::Result<()> {
    let template = crate::tools::blank_schematic_template();
    copperpour_sexp::writer::write_new_atomic(path, &template)?;
    // Round-trip through cse so the file is normalised to its writer's format,
    // matching the existing `create_schematic` tool's behavior.
    let sch = cse::Schematic::load(path)?;
    sch.overwrite()?;
    Ok(())
}

fn record_root_sheet_instance_page(sch: &cse::Schematic, used: &mut HashSet<u32>) {
    for node in &sch.raw_other {
        if node.tag() != Some("sheet_instances") {
            continue;
        }
        for path in node.find_all("path") {
            if path.value() != Some("/") {
                continue;
            }
            if let Some(n) = path
                .get_value("page")
                .and_then(|p| p.trim().parse::<u32>().ok())
            {
                if n > 0 {
                    used.insert(n);
                }
            }
        }
    }
}

fn record_sheet_pages(
    sheet: &cse::Sheet,
    project_name: &str,
    hier_prefix: &str,
    is_root: bool,
    used: &mut HashSet<u32>,
) {
    let page = sheet
        .page_at(project_name, hier_prefix)
        .or_else(|| {
            // eeschema matches a sheet's page by parent instance path alone
            // (and older files may store an empty project name or "/").
            sheet
                .instances
                .iter()
                .find(|inst| inst.path == hier_prefix)
                .map(|inst| inst.page.as_str())
        })
        .or_else(|| sheet.page(project_name))
        .or_else(|| {
            is_root
                .then(|| {
                    sheet
                        .instances
                        .iter()
                        .find(|inst| inst.project_name.is_empty() && inst.path == "/")
                        .map(|inst| inst.page.as_str())
                })
                .flatten()
        });
    if let Some(n) = page.and_then(|p| p.trim().parse::<u32>().ok()) {
        if n > 0 {
            used.insert(n);
        }
    }
}

/// An `invalid_argument` refusal on `field` whose message is the reason, so
/// the text callers already read is unchanged.
fn argument_refusal(field: &str, message: impl Into<String>) -> CallToolResult {
    let message = message.into();
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: message.clone(),
        },
        message,
    )
}

/// The schematic holds no sheet named `name`.
fn sheet_not_found(field: &str, name: &str) -> CallToolResult {
    argument_refusal(field, format!("Sheet '{name}' not found"))
}

/// A hierarchy the page walk or relink walk cannot finish (a cycle, or a sheet
/// it cannot read) is a `conflict` on that file: nothing was written.
fn page_allocation_conflict(path: &Path, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![path.display().to_string()],
        },
        message,
    )
}

fn collect_used_pages(
    path: &Path,
    hier_prefix: &str,
    project_name: &str,
    parent_override: (&Path, &cse::Schematic),
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    used: &mut HashSet<u32>,
) -> Result<(), CallToolResult> {
    if depth > MAX_HIERARCHY_DEPTH {
        return Err(page_allocation_conflict(
            path,
            format!(
                "Schematic hierarchy exceeds maximum depth ({MAX_HIERARCHY_DEPTH}) at '{}' — \
                 possible reference cycle; nothing was written",
                path.display()
            ),
        ));
    }
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon.clone()) {
        return Err(page_allocation_conflict(
            path,
            format!(
                "Schematic hierarchy contains a cycle through '{}'; nothing was written",
                path.display()
            ),
        ));
    }

    let loaded;
    let sch = if super::same_schematic_document(path, parent_override.0) {
        parent_override.1
    } else {
        loaded = match cse::Schematic::load(path) {
            Ok(sch) => sch,
            Err(_) if depth > 0 => {
                // An unreadable descendant cannot be walked, but its own sheet
                // block in its parent was already recorded. Nested targets have
                // already been refused by `resolve_schematic_ownership`.
                visited.remove(&canon);
                return Ok(());
            }
            Err(error) => {
                visited.remove(&canon);
                return Err(page_allocation_conflict(
                    path,
                    format!(
                        "Cannot read '{}' while allocating a sheet page number: {error}; \
                         nothing was written",
                        path.display()
                    ),
                ));
            }
        };
        &loaded
    };

    if depth == 0 {
        record_root_sheet_instance_page(sch, used);
    }
    let dir = parent_dir(path);
    for sheet in sch.sheets.iter() {
        record_sheet_pages(sheet, project_name, hier_prefix, depth == 0, used);
        if sheet.file().is_empty() {
            continue;
        }
        let child_path = dir.join(sheet.file());
        if child_path.is_file() {
            let child_prefix = format!("{hier_prefix}/{}", sheet.uuid);
            if let Err(error) = collect_used_pages(
                &child_path,
                &child_prefix,
                project_name,
                parent_override,
                depth + 1,
                visited,
                used,
            ) {
                visited.remove(&canon);
                return Err(error);
            }
        }
    }
    visited.remove(&canon);
    Ok(())
}

/// Allocate the lowest positive page number >= 2 not already used by any sheet
/// placement in the owning project's hierarchy (page 1 is reserved for the root).
fn next_free_page(
    located: &SheetParent,
    parent_path: &Path,
    parent: &cse::Schematic,
    project_name: &str,
) -> Result<u32, CallToolResult> {
    let Some(top_level_sheets) = located.top_level_sheets.as_deref() else {
        return Err(page_allocation_conflict(
            parent_path,
            "Cannot determine free page numbers because another top-level sheet in this project \
             could not be read; nothing was written"
                .to_string(),
        ));
    };
    let mut used = HashSet::new();
    let mut visited = HashSet::new();
    for top_level in top_level_sheets {
        let root_prefix = format!("/{}", top_level.uuid);
        collect_used_pages(
            &top_level.schematic,
            &root_prefix,
            project_name,
            (parent_path, parent),
            0,
            &mut visited,
            &mut used,
        )?;
    }
    (2u32..).find(|page| !used.contains(page)).ok_or_else(|| {
        page_allocation_conflict(
            parent_path,
            "No free page numbers remain in this schematic hierarchy".to_string(),
        )
    })
}

/// Read the committed parent back and verify the newly inserted sheet records
/// `expected_page` at `parent_instance_path`. Returns `mutation_outcome_uncertain`
/// if the committed file does not hold it.
fn verify_committed_sheet(
    parent_path: &Path,
    sheet_uuid: &str,
    project_name: &str,
    parent_instance_path: &str,
    expected_page: &str,
    operation: &str,
) -> Result<Value, CallToolResult> {
    let committed = cse::Schematic::load(parent_path).map_err(|error| {
        super::mutation_outcome_uncertain(
            parent_path,
            operation,
            format!("the parent schematic could not be read back: {error}"),
        )
    })?;
    let Some(sheet_ref) = committed.sheets.by_uuid(sheet_uuid) else {
        return Err(super::mutation_outcome_uncertain(
            parent_path,
            operation,
            format!("the committed sheet '{sheet_uuid}' was not found on readback"),
        ));
    };
    let observed_page = sheet_ref.page_at(project_name, parent_instance_path);
    if observed_page != Some(expected_page) {
        return Err(super::mutation_outcome_uncertain(
            parent_path,
            operation,
            format!(
                "the committed sheet recorded page {observed_page:?} at '{parent_instance_path}' \
                 for project '{project_name}', expected '{expected_page}'"
            ),
        ));
    }
    Ok(sheet_json(sheet_ref, project_name))
}

fn sheet_json(sheet: &cse::Sheet, project_name: &str) -> Value {
    let (x, y) = sheet.position();
    json!({
        "name": sheet.name(),
        "file": sheet.file(),
        "uuid": sheet.uuid,
        "x": x,
        "y": y,
        "width": sheet.width,
        "height": sheet.height,
        "page": sheet.page(project_name),
        "hide_name": sheet.property_hidden("Sheetname"),
        "hide_file": sheet.property_hidden("Sheetfile"),
        "pins": sheet.pins.iter().map(|p| {
            let (px, py) = p.position();
            json!({ "name": p.name, "pin_type": p.pin_type, "x": px, "y": py })
        }).collect::<Vec<_>>()
    })
}

fn ensure_source_root_uuid(source: &str) -> anyhow::Result<(String, String)> {
    let tree = parse_sexp(source)?;
    if let Some(uuid) = tree.find_str("uuid") {
        return Ok((source.to_owned(), uuid.to_owned()));
    }
    let uuid = copperpour_sexp::writer::new_uuid();
    let children = copperpour_sexp::writer::find_direct_child_blocks(source, "kicad_sch");
    let anchor = children
        .iter()
        .find_map(|(start, end)| {
            let node = parse_sexp(&source[*start..*end]).ok()?;
            (!matches!(
                node.head(),
                Some("version" | "generator" | "generator_version")
            ))
            .then_some(*start)
        })
        .ok_or_else(|| anyhow::anyhow!("parent schematic has no UUID insertion anchor"))?;
    let line_start = source[..anchor]
        .rfind('\n')
        .map_or(anchor, |newline| newline + 1);
    let indent = &source[line_start..anchor];
    if !indent.chars().all(char::is_whitespace) {
        anyhow::bail!("parent schematic metadata is not line-oriented");
    }
    let replacement = format!("{indent}(uuid \"{uuid}\")\n");
    let updated = copperpour_sexp::writer::apply_edits(
        source.to_owned(),
        vec![copperpour_sexp::writer::SexpEdit::insert(
            line_start,
            replacement,
        )],
    );
    Ok((updated, uuid))
}

/// Ensure the root schematic carries the canonical hierarchy footer KiCad
/// writes for a page-one root.  Without these records Eeschema repairs the
/// file on open, even when every hierarchical sheet block is otherwise valid.
fn ensure_hierarchy_root_footer(source: &str) -> anyhow::Result<String> {
    fn direct_child(source: &str, wanted: &str) -> Option<(usize, usize)> {
        copperpour_sexp::writer::find_direct_child_blocks(source, "kicad_sch")
            .into_iter()
            .find(|(start, end)| {
                parse_sexp(&source[*start..*end])
                    .ok()
                    .and_then(|node| node.head().map(str::to_owned))
                    .as_deref()
                    == Some(wanted)
            })
    }

    fn line_start(source: &str, offset: usize) -> usize {
        source[..offset]
            .rfind('\n')
            .map_or(offset, |newline| newline + 1)
    }

    fn root_close_line(source: &str) -> anyhow::Result<usize> {
        let root_start = copperpour_sexp::writer::find_block_starts(source, "kicad_sch")
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("schematic has no kicad_sch root"))?;
        let (_, root_end) = copperpour_sexp::writer::find_balanced_block(source, root_start)
            .ok_or_else(|| anyhow::anyhow!("schematic root is not balanced"))?;
        Ok(line_start(source, root_end - 1))
    }

    let mut updated = source.to_owned();
    if direct_child(&updated, "sheet_instances").is_none() {
        let anchor = direct_child(&updated, "embedded_fonts")
            .map(|(start, _)| line_start(&updated, start))
            .map(Ok)
            .unwrap_or_else(|| root_close_line(&updated))?;
        updated.insert_str(
            anchor,
            "  (sheet_instances\n    (path \"/\"\n      (page \"1\")\n    )\n  )\n",
        );
    }
    if direct_child(&updated, "embedded_fonts").is_none() {
        let anchor = root_close_line(&updated)?;
        updated.insert_str(anchor, "  (embedded_fonts no)\n");
    }
    Ok(updated)
}

/// Give every item in a duplicated document its own UUID.
///
/// `duplicate_sheet` rewrote only the root `(uuid ...)`. Every nested item —
/// text, symbols, wires, labels, sheet pins — arrived in the copy still
/// carrying the source's UUID, so two sheets claimed the same identities and
/// anything resolving by UUID picks one of them arbitrarily.
///
/// Replacements are applied per quoted string rather than by substring, and a
/// string is remapped segment by segment, so an instance `(path "/a/b")` that
/// names a renamed item follows it instead of dangling. Matching whole segments
/// also keeps short non-UUID identifiers, which fixtures and project names use,
/// from being rewritten where they merely occur inside another word.
fn regenerate_item_uuids(source: &str) -> String {
    const DECLARATION: &str = "(uuid \"";

    let mut mapping: HashMap<&str, String> = HashMap::new();
    let mut rest = source;
    while let Some(at) = rest.find(DECLARATION) {
        let body = &rest[at + DECLARATION.len()..];
        let Some(end) = body.find('"') else { break };
        let declared = &body[..end];
        if !declared.is_empty() {
            mapping
                .entry(declared)
                .or_insert_with(|| uuid::Uuid::new_v4().to_string());
        }
        rest = &body[end..];
    }
    if mapping.is_empty() {
        return source.to_owned();
    }

    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('"') {
        out.push_str(&rest[..=at]);
        let body = &rest[at + 1..];
        let mut end = None;
        let mut escaped = false;
        for (index, ch) in body.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            match ch {
                '\\' => escaped = true,
                '"' => {
                    end = Some(index);
                    break;
                }
                _ => {}
            }
        }
        let Some(end) = end else {
            rest = body;
            break;
        };
        out.push_str(&remap_uuid_string(&body[..end], &mapping));
        out.push('"');
        rest = &body[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Remap a quoted string: either the whole value, or each `/`-separated segment
/// of an instance path.
fn remap_uuid_string(value: &str, mapping: &HashMap<&str, String>) -> String {
    if let Some(replacement) = mapping.get(value) {
        return replacement.clone();
    }
    if !value.contains('/') {
        return value.to_owned();
    }
    value
        .split('/')
        .map(|segment| {
            mapping
                .get(segment)
                .map_or(segment, |replacement| replacement.as_str())
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn replace_source_root_uuid(source: &str, uuid: &str) -> anyhow::Result<String> {
    let children = copperpour_sexp::writer::find_direct_child_blocks(source, "kicad_sch");
    let range = children.iter().find_map(|(start, end)| {
        parse_sexp(&source[*start..*end])
            .ok()
            .is_some_and(|node| node.head() == Some("uuid"))
            .then_some((*start, *end))
    });
    if let Some((start, end)) = range {
        return Ok(copperpour_sexp::writer::apply_edits(
            source.to_owned(),
            vec![copperpour_sexp::writer::SexpEdit::replace(
                start,
                end,
                format!("(uuid \"{uuid}\")"),
            )],
        ));
    }
    let (with_uuid, generated) = ensure_source_root_uuid(source)?;
    replace_source_root_uuid(&with_uuid, uuid)
        .or_else(|_| anyhow::bail!("could not replace newly inserted schematic UUID {generated}"))
}

#[derive(Debug)]
enum SheetMutationIntent {
    Present {
        uuid: String,
        expected: cse::sexp::SexpNode,
    },
    Absent {
        uuid: String,
    },
}

fn verify_sheet_mutation(
    schematic: &cse::Schematic,
    intent: &SheetMutationIntent,
    phase: &str,
) -> Result<(), String> {
    let uuid = match intent {
        SheetMutationIntent::Present { uuid, .. } | SheetMutationIntent::Absent { uuid } => uuid,
    };
    let matching: Vec<_> = schematic
        .sheets
        .iter()
        .filter(|sheet| sheet.uuid == *uuid)
        .collect();
    match intent {
        SheetMutationIntent::Present { expected, .. } => {
            if matching.len() != 1 {
                return Err(format!(
                    "{phase} result contains {} sheet items with UUID {uuid}; expected exactly one",
                    matching.len()
                ));
            }
            if &matching[0].to_sexp() != expected {
                return Err(format!(
                    "{phase} sheet UUID {uuid} differs from the edited intent"
                ));
            }
        }
        SheetMutationIntent::Absent { .. } if !matching.is_empty() => {
            return Err(format!(
                "{phase} result still contains {} sheet items with deleted UUID {uuid}",
                matching.len()
            ));
        }
        SheetMutationIntent::Absent { .. } => {}
    }
    Ok(())
}

fn sheet_precommit_refusal(path: &Path, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: path.display().to_string(),
            reason: reason.clone(),
        },
        format!("Prospective hierarchy validation failed; nothing was written. {reason}"),
    )
}

#[cfg(test)]
enum HierarchyProspectiveFault {
    Replace { from: String, to: String },
    RestoreDeletedSheet(String),
}

#[cfg(test)]
thread_local! {
    /// One-shot corruption of a prospective hierarchy result. Tests use it to
    /// reproduce the wrong-bytes writer failure through a real handler.
    static HIERARCHY_PROSPECTIVE_FAULT: std::cell::RefCell<Option<HierarchyProspectiveFault>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn apply_hierarchy_prospective_fault(source: String) -> String {
    HIERARCHY_PROSPECTIVE_FAULT.with(|fault| {
        let Some(fault) = fault.borrow_mut().take() else {
            return source;
        };
        match fault {
            HierarchyProspectiveFault::Replace { from, to } => {
                assert!(
                    source.contains(&from),
                    "prospective hierarchy fault anchor was not present: {from}"
                );
                source.replacen(&from, &to, 1)
            }
            HierarchyProspectiveFault::RestoreDeletedSheet(sheet) => {
                let closing = source
                    .rfind("\n)")
                    .expect("prospective schematic has a root closing line");
                let mut corrupted = source;
                corrupted.insert_str(closing, &format!("\n{sheet}"));
                corrupted
            }
        }
    })
}

/// Commit `command`, together with the `children` transitions, after
/// validating the exact prospective text, then independently verify the saved
/// document.
fn commit_verified_sheet_mutation(
    path: &Path,
    before: &str,
    command: &SchematicCommand,
    intent: &SheetMutationIntent,
    operation: &str,
    children: Vec<FileTransition>,
) -> anyhow::Result<Option<CallToolResult>> {
    commit_verified_sheet_mutation_from_base(
        path, before, before, command, intent, operation, children,
    )
}

fn commit_verified_sheet_mutation_from_base(
    path: &Path,
    before: &str,
    base: &str,
    command: &SchematicCommand,
    intent: &SheetMutationIntent,
    operation: &str,
    children: Vec<FileTransition>,
) -> anyhow::Result<Option<CallToolResult>> {
    let (prepared, _) = prepare_command(path, base, command)?;
    let prospective_source = prepared.clone();
    #[cfg(test)]
    let prospective_source = apply_hierarchy_prospective_fault(prospective_source);
    let prospective = match cse::Schematic::from_source(path, prospective_source) {
        Ok(schematic) => schematic,
        Err(error) => {
            return Ok(Some(sheet_precommit_refusal(
                path,
                format!("prospective schematic is not readable: {error}"),
            )))
        }
    };
    if let Err(reason) = verify_sheet_mutation(&prospective, intent, "prospective") {
        return Ok(Some(sheet_precommit_refusal(path, reason)));
    }

    if children.is_empty() && base == before {
        commit_command(path, command)?;
    } else {
        let mut transitions = vec![FileTransition::replace(path, before.to_owned(), prepared)];
        transitions.extend(children);
        commit_file_transaction(parent_dir(path), transitions)?;
    }
    let committed = match cse::Schematic::load(path) {
        Ok(schematic) => schematic,
        Err(error) => {
            return Ok(Some(super::mutation_outcome_uncertain(
                path,
                operation,
                format!("The committed schematic could not be loaded: {error}"),
            )))
        }
    };
    if let Err(reason) = verify_sheet_mutation(&committed, intent, "post-commit") {
        return Ok(Some(super::mutation_outcome_uncertain(
            path, operation, reason,
        )));
    }
    Ok(None)
}

/// Commit one edited sheet item after validating the exact prospective text,
/// then independently verify the saved document.
fn commit_edited_sheet_item(
    path: &Path,
    before: &str,
    edited: &cse::Schematic,
    uuid: &str,
    label: &str,
) -> anyhow::Result<Option<CallToolResult>> {
    commit_edited_sheet_item_with_children(path, before, before, edited, uuid, label, Vec::new())
}

fn commit_edited_sheet_item_with_children(
    path: &Path,
    before: &str,
    base: &str,
    edited: &cse::Schematic,
    uuid: &str,
    label: &str,
    children: Vec<FileTransition>,
) -> anyhow::Result<Option<CallToolResult>> {
    let command = SchematicCommand::replace_item_from_document(
        base,
        &edited.to_source(),
        ItemId::new(uuid)?,
        label,
    )?;
    let intended = edited
        .sheets
        .by_uuid(uuid)
        .ok_or_else(|| anyhow::anyhow!("edited {label} result has no sheet UUID {uuid}"))?;
    let intent = SheetMutationIntent::Present {
        uuid: uuid.to_owned(),
        expected: intended.to_sexp(),
    };
    commit_verified_sheet_mutation_from_base(path, before, base, &command, &intent, label, children)
}

/// Read one sheet pin back off the file a write has just committed, so a
/// response can describe the pin that was *saved* rather than the request that
/// produced it.
///
/// The two are not interchangeable. The schematic writer holds six decimal
/// places, so a finer position reaches the file rounded and a response that
/// restated its arguments would name a position no reader will ever see. More
/// to the point, `side` exists precisely because a sheet pin does not always
/// end up where the caller put it — a response that echoes the request cannot
/// report that, which would leave the argument unable to prevent the failure it
/// was added for.
fn read_back_sheet_pin(
    path: &Path,
    sheet_name: &str,
    pin_name: &str,
) -> anyhow::Result<cse::SheetPin> {
    let saved = cse::Schematic::load(path)?;
    let sheet = saved.sheets.by_name(sheet_name).ok_or_else(|| {
        anyhow::anyhow!("sheet '{sheet_name}' is not in the schematic that was just written")
    })?;
    sheet.pin_by_name(pin_name).cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "pin '{pin_name}' is not on sheet '{sheet_name}' in the schematic that was just \
             written"
        )
    })
}

/// Where a sheet added to, or deleted from, a parent file sits in its project.
struct SheetParent {
    project_name: String,
    /// The project's top-level sheets, or `None` when one cannot be read.
    top_level_sheets: Option<Vec<super::TopLevelSheet>>,
    /// The parent's hierarchy paths, which the sheets inside it key to.
    instance_paths: Vec<String>,
    /// Whether the parent is the root, which alone carries `sheet_instances`.
    is_root: bool,
}

impl SheetParent {
    /// The one path a new sheet keys to. A parent placed more than once would
    /// need a page and an instance per placement, which nothing writes yet.
    fn single_instance_path(
        &self,
        parent_path: &Path,
        operation: &str,
    ) -> Result<String, CallToolResult> {
        match self.instance_paths.as_slice() {
            [path] => Ok(path.clone()),
            paths => Err(invalid_arg(
                "schematic",
                &format!(
                    "'{}' is placed {} times in its hierarchy; {operation} on a reused \
                     sheet is not supported",
                    parent_path.display(),
                    paths.len()
                ),
            )),
        }
    }

    /// Every hierarchy path at which a top-level sheet instantiates `file`, or
    /// `None` when a sheet on the way cannot be read.
    fn live_paths_of(&self, file: &Path) -> Option<Vec<String>> {
        self.live_paths_of_with_override(file, None)
    }

    fn live_paths_of_with_override(
        &self,
        file: &Path,
        override_schematic: Option<(&Path, &cse::Schematic)>,
    ) -> Option<Vec<String>> {
        super::top_level_instance_paths(self.top_level_sheets.as_deref()?, file, override_schematic)
    }
}

fn is_valid_relative_sheet_file(file: &str) -> bool {
    let relative = Path::new(file);
    !relative.is_absolute()
        && relative
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
        && relative
            .extension()
            .is_some_and(|extension| extension == "kicad_sch")
}

fn check_project_name(
    parent_path: &Path,
    owner_name: String,
    requested: Option<&str>,
) -> Result<String, CallToolResult> {
    if requested.is_some_and(|name| name != owner_name) {
        return Err(invalid_arg(
            "project_name",
            &format!(
                "'{}' belongs to project '{owner_name}'; omit project_name or pass that name",
                parent_path.display()
            ),
        ));
    }
    Ok(owner_name)
}

/// The owning project's name for `path`, when determinable without failing on
/// an incomplete hierarchy.
fn owner_project_name(path: &Path) -> Option<String> {
    let project_file = path.with_extension("kicad_pro");
    if project_file.is_file()
        && super::listed_top_level_sheets(&project_file)
            .iter()
            .any(|(sheet, _)| super::same_schematic_document(sheet, path))
    {
        return Some(project_name_for(path));
    }
    match super::resolve_schematic_ownership(path) {
        Ok(Some(owner)) => Some(project_name_for(&owner.project_file)),
        Ok(None) | Err(_) => None,
    }
}

/// Resolve the project name for `edit_sheet` when `Sheetfile` does not change.
/// When `path` has a proven owning project, a disagreeing `project_name` is
/// refused; when ownership cannot be proven, falls back to the caller's value
/// or `path`'s stem so edits that do not relink still succeed on broken trees.
fn resolve_edit_sheet_project_name(
    path: &Path,
    requested: Option<&str>,
) -> Result<String, CallToolResult> {
    match owner_project_name(path) {
        Some(owner) => check_project_name(path, owner, requested),
        None => Ok(requested
            .map(str::to_owned)
            .unwrap_or_else(|| project_name_for(path))),
    }
}

/// Place `parent_path` in its project, as `validate_sheet_instance_state`
/// will: keyed from the owning project's root and named after it, so a sheet
/// nested in a child sheet is keyed through that sheet (#478). A project root
/// or a loose file is its own root. A `project_name` other than the owning
/// project's is refused, since symbols keyed to it would fail every later
/// write.
fn locate_sheet_parent(
    parent_path: &Path,
    parent_uuid: &str,
    project_name: Option<&str>,
) -> Result<SheetParent, CallToolResult> {
    let alone = || {
        Some(vec![super::TopLevelSheet {
            schematic: parent_path.to_path_buf(),
            uuid: parent_uuid.to_owned(),
        }])
    };
    let own_root =
        |project_name: String,
         root_uuid: &str,
         top_level_sheets: Option<Vec<super::TopLevelSheet>>| SheetParent {
            project_name,
            top_level_sheets,
            instance_paths: vec![format!("/{root_uuid}")],
            is_root: true,
        };
    // A root needs no hierarchy walk, which would refuse one that predates
    // root UUIDs before this write could add it. Its project may key it to
    // another uuid and list other top-level sheets beside it; a file its
    // project does not list is no root, and is resolved as any other sheet.
    let project_file = parent_path.with_extension("kicad_pro");
    if project_file.is_file() {
        let listed = super::listed_top_level_sheets(&project_file);
        let root_uuid = listed
            .iter()
            .find(|(sheet, _)| super::same_schematic_document(sheet, parent_path))
            .map(|(_, uuid)| uuid.clone().unwrap_or_else(|| parent_uuid.to_owned()));
        if let Some(root_uuid) = root_uuid {
            let name =
                check_project_name(parent_path, project_name_for(parent_path), project_name)?;
            let sheets = super::key_top_level_sheets(listed, Some((parent_path, parent_uuid)));
            return Ok(own_root(name, &root_uuid, sheets));
        }
    }
    let owner = super::resolve_schematic_ownership(parent_path)
        .map_err(|error| error.into_tool_result())?;
    let Some(owner) = owner else {
        return Ok(own_root(
            project_name
                .map(str::to_owned)
                .unwrap_or_else(|| project_name_for(parent_path)),
            parent_uuid,
            alone(),
        ));
    };
    Ok(SheetParent {
        project_name: check_project_name(
            parent_path,
            project_name_for(&owner.project_file),
            project_name,
        )?,
        is_root: super::same_schematic_document(&owner.root_schematic, parent_path),
        top_level_sheets: Some(owner.top_level_sheets),
        instance_paths: owner.instance_paths,
    })
}

/// What a file's symbols must record for one project once a sheet naming it,
/// or one above it, is added or removed.
enum ChildLink {
    /// Exactly these paths: the hierarchy was read in full, so any other path
    /// names a sheet that is gone.
    Exact(Vec<String>),
    /// These paths besides the recorded ones, which cannot be proven stale.
    Added(Vec<String>),
}

impl ChildLink {
    fn command(
        &self,
        source: &str,
        project_name: &str,
        label: &str,
    ) -> Result<Option<SchematicCommand>, copperpour_sexp::SexpError> {
        match self {
            Self::Exact(paths) => {
                SchematicCommand::set_symbol_instance_paths(source, project_name, paths, label)
            }
            Self::Added(paths) => {
                SchematicCommand::ensure_symbol_instance_paths(source, project_name, paths, label)
            }
        }
    }

    /// The child's replacement source and how many symbols it changes, or
    /// `None` when every symbol already records the wanted paths.
    fn prepare(
        &self,
        child_path: &Path,
        child_before: &str,
        project_name: &str,
        label: &str,
    ) -> anyhow::Result<Option<(String, usize)>> {
        let Some(command) = self.command(child_before, project_name, label)? else {
            return Ok(None);
        };
        let (after, _) = prepare_command(child_path, child_before, &command)?;
        Ok(Some((after, command.changes.len())))
    }

    /// `mutation_outcome_uncertain` when the committed child does not hold
    /// this link. An exact set must also be the one the project's hierarchy
    /// now gives the file, which is what later writes check.
    fn verify(
        &self,
        child_path: &Path,
        project_name: &str,
        operation: &str,
    ) -> Option<CallToolResult> {
        let reason = match read_consistent(child_path) {
            Err(error) => format!("the child file could not be read back: {error}"),
            Ok(committed) => match self.command(&committed, project_name, "readback") {
                Err(error) => format!("the child file's instances could not be read: {error}"),
                Ok(Some(_)) => format!(
                    "the child file's symbols do not record the expected instance paths for \
                     project '{project_name}'"
                ),
                Ok(None) => {
                    let Self::Exact(paths) = self else {
                        return None;
                    };
                    let mut wanted = paths.clone();
                    wanted.sort();
                    wanted.dedup();
                    match super::resolve_schematic_ownership(child_path) {
                        Ok(Some(owner)) if owner.instance_paths != wanted => format!(
                            "the project's hierarchy places the child at [{}], not at the \
                             recorded [{}]",
                            owner.instance_paths.join(", "),
                            wanted.join(", ")
                        ),
                        _ => return None,
                    }
                }
            },
        };
        Some(super::mutation_outcome_uncertain(
            child_path, operation, reason,
        ))
    }
}

/// What `files_below` found under a sheet's file.
struct FilesBelow {
    /// Each file reached, that file first, with the hierarchy paths from the
    /// file down to it: `""` for the file itself, `/<sheet uuid>` for a sheet
    /// placed in it, and so on, one per placement.
    found: Vec<(PathBuf, Vec<String>)>,
    /// Each file the walk could not take in, with why: one that cannot be
    /// read, or one deeper than [`MAX_HIERARCHY_DEPTH`] sheets below.
    left_out: Vec<(PathBuf, String)>,
}

/// The files a sheet's file places below it. A file not yet on disk is left
/// out, as is a file already on the way down to it; what a file in `left_out`
/// places is not reached.
fn files_below(file: &Path) -> FilesBelow {
    fn collect(
        file: &Path,
        suffix: String,
        stack: &mut HashSet<PathBuf>,
        depth: usize,
        found: &mut Vec<(PathBuf, Vec<String>)>,
        left_out: &mut Vec<(PathBuf, String)>,
    ) {
        let canonical = file.canonicalize().unwrap_or_else(|_| file.to_path_buf());
        if !file.is_file() || stack.contains(&canonical) {
            return;
        }
        if depth > MAX_HIERARCHY_DEPTH {
            left_out.push((
                file.to_path_buf(),
                format!("lies deeper than {MAX_HIERARCHY_DEPTH} sheets below the placed file"),
            ));
            return;
        }
        let schematic = match cse::Schematic::load(file) {
            Ok(schematic) => schematic,
            Err(error) => {
                left_out.push((file.to_path_buf(), format!("could not be read: {error}")));
                return;
            }
        };
        match found
            .iter_mut()
            .find(|(known, _)| super::same_schematic_document(known, file))
        {
            Some((_, suffixes)) => suffixes.push(suffix.clone()),
            None => found.push((file.to_path_buf(), vec![suffix.clone()])),
        }
        stack.insert(canonical.clone());
        let dir = parent_dir(file);
        for sheet in schematic.sheets.iter() {
            collect(
                &dir.join(sheet.file()),
                format!("{suffix}/{}", sheet.uuid),
                stack,
                depth + 1,
                found,
                left_out,
            );
        }
        stack.remove(&canonical);
    }
    let (mut found, mut left_out) = (Vec::new(), Vec::new());
    collect(
        file,
        String::new(),
        &mut HashSet::new(),
        0,
        &mut found,
        &mut left_out,
    );
    FilesBelow { found, left_out }
}

/// The edit that drops a deleted sheet's paths from the symbols of one file
/// below it.
struct ChildUnlink {
    file: PathBuf,
    project_name: String,
    link: ChildLink,
    transition: FileTransition,
    changed: usize,
}

/// Unlink a deleted sheet's file, and every file below it, where other sheets
/// still place them. A file is left out when nothing changes, nothing else
/// places it, the hierarchy cannot be read in full to prove which of its paths
/// are gone, it cannot be read or patched, or it lies past the depth limit;
/// none of these stops the sheet itself being deleted. An unplaced file keeps
/// its paths, so adding the sheet back reconciles them.
fn remaining_child_links(
    parent_path: &Path,
    parent_uuid: &str,
    child_path: &Path,
    sheet_uuid: &str,
) -> Vec<ChildUnlink> {
    let Ok(located) = locate_sheet_parent(parent_path, parent_uuid, None) else {
        return Vec::new();
    };
    let deleted: Vec<String> = located
        .instance_paths
        .iter()
        .map(|path| format!("{path}/{sheet_uuid}"))
        .collect();
    let below_deleted = |path: &String| {
        deleted
            .iter()
            .any(|gone| path == gone || path.starts_with(&format!("{gone}/")))
    };
    files_below(child_path)
        .found
        .into_iter()
        .filter_map(|(file, _)| {
            let remaining: Vec<String> = located
                .live_paths_of(&file)?
                .into_iter()
                .filter(|path| !below_deleted(path))
                .collect();
            if remaining.is_empty() {
                return None;
            }
            let link = ChildLink::Exact(remaining);
            let before = read_consistent(&file).ok()?;
            let (after, changed) = link
                .prepare(
                    &file,
                    &before,
                    &located.project_name,
                    "Unlink deleted sheet's symbols",
                )
                .ok()??;
            Some(ChildUnlink {
                transition: FileTransition::replace(&file, before, after),
                file,
                project_name: located.project_name.clone(),
                link,
                changed,
            })
        })
        .collect()
}

// ─── Saved hierarchy, in eeschema's order ─────────────────────────────────────

/// The oldest root format whose sheet blocks carry their own page records
/// (`(sheet (instances …))`); before it eeschema read pages from the root's
/// `(sheet_instances …)` alone.
const SHEET_INSTANCES_IN_SHEETS: u64 = 20221110;

/// One schematic file of a saved hierarchy, read once however often it is
/// instanced.
pub(crate) struct SavedSheetFile {
    /// The path as the walk reached it: the root as given, then each parent's
    /// directory joined with its `Sheetfile`.
    pub path: PathBuf,
    pub canonical: PathBuf,
    pub content: String,
    pub tree: SexpNode,
}

/// One sheet instance: the `(path …)` a placed symbol of its file records.
pub(crate) struct SavedSheetInstance {
    pub path: String,
    /// Index into [`SavedHierarchy::files`].
    pub file: usize,
    /// The page the parent's sheet block records for this instance, as
    /// eeschema's parser reads it; `None` when it records none.
    pub page_in_file: Option<String>,
    /// The page eeschema uses once it has repaired empty and repeated pages.
    pub page: String,
    /// eeschema's sheet number, the second annotation sort key: the page as an
    /// integer, else the virtual page.
    pub sheet_number: i64,
}

/// Every sheet instance under a root, in eeschema's `Hierarchy()` order.
pub(crate) struct SavedHierarchy {
    pub root_uuid: String,
    /// `files[0]` is the root.
    pub files: Vec<SavedSheetFile>,
    pub instances: Vec<SavedSheetInstance>,
}

#[derive(Debug)]
pub(crate) enum SavedHierarchyError {
    /// A sheet file the hierarchy names does not exist.
    Missing { path: PathBuf },
    /// A file that cannot be read, parsed or walked as a hierarchy.
    Invalid { path: PathBuf, reason: String },
}

impl SavedHierarchyError {
    pub(crate) fn into_tool_result(self) -> CallToolResult {
        match self {
            Self::Missing { path } => CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Sheet file not found: {}", path.display()),
            ),
            Self::Invalid { path, reason } => {
                let reason = format!("{}: {reason}", path.display());
                CallToolResult::error_kind(
                    ToolErrorKind::HandlerError {
                        reason: reason.clone(),
                    },
                    format!("Cannot walk the schematic hierarchy: {reason}"),
                )
            }
        }
    }
}

/// Walk the saved hierarchy under `root` the way eeschema 10 builds it: one
/// instance per sheet placement, children in sheet-position order, pages
/// repaired and sorted as it does on load. Fails closed: a missing, unreadable
/// or unparsable file, a sheet block without a uuid, `Sheetfile` or position,
/// a repeated sheet uuid, a cycle, or more than [`MAX_HIERARCHY_DEPTH`] levels
/// is an error, never a skipped subtree.
pub(crate) fn load_saved_hierarchy(root: &Path) -> Result<SavedHierarchy, SavedHierarchyError> {
    let mut files = Vec::new();
    let mut by_canonical = HashMap::new();
    let root_file = load_saved_sheet_file(root, &mut files, &mut by_canonical)?;
    let invalid = |reason: String| SavedHierarchyError::Invalid {
        path: root.to_path_buf(),
        reason,
    };
    let tree = &files[root_file].tree;
    let version = tree.find_f64("version").map(|v| v as u64);
    if version.is_none_or(|v| v < SHEET_INSTANCES_IN_SHEETS) {
        return Err(invalid(format!(
            "its format ({}) predates per-sheet instance records ({SHEET_INSTANCES_IN_SHEETS}); \
             open and save it in KiCad 7 or later first",
            version.map_or_else(|| "no version".to_string(), |v| v.to_string())
        )));
    }
    let root_uuid = tree
        .find_str("uuid")
        .ok_or_else(|| invalid("the root has no (uuid …)".to_string()))?
        .to_string();
    let root_page = tree
        .find("sheet_instances")
        .and_then(|instances| {
            instances
                .find_all("path")
                .into_iter()
                .find(|path| path.get(1).and_then(SexpNode::as_str) == Some("/"))
        })
        .and_then(|path| path.find_str("page"))
        .map(read_page_number);

    let mut visits = Vec::new();
    walk_saved_sheet(
        root_file,
        format!("/{root_uuid}"),
        root_page,
        &mut vec![root_file],
        &mut files,
        &mut by_canonical,
        &mut visits,
    )?;

    Ok(SavedHierarchy {
        root_uuid,
        files,
        instances: saved_sheet_instances(visits),
    })
}

/// The instances of `visits` (walk order) with their pages repaired and in
/// page order, as eeschema does on load. In page order, the first instance to
/// carry a page keeps it; an empty or repeated one is given the lowest positive
/// integer no instance records and none has been given.
fn saved_sheet_instances(visits: Vec<(String, usize, Option<String>)>) -> Vec<SavedSheetInstance> {
    let recorded: Vec<&str> = visits
        .iter()
        .map(|(_, _, page)| page.as_deref().unwrap_or(""))
        .collect();
    let mut page_order: Vec<usize> = (0..visits.len()).collect();
    page_order.sort_by(|&a, &b| compare_page_numbers(recorded[a], recorded[b]));

    let reserved: HashSet<&str> = recorded
        .iter()
        .copied()
        .filter(|page| !page.is_empty())
        .collect();
    let mut kept = HashSet::new();
    let mut last_given = 0u64;
    let mut pages = vec![String::new(); visits.len()];
    for &visit in &page_order {
        let page = recorded[visit];
        pages[visit] = if !page.is_empty() && kept.insert(page) {
            page.to_string()
        } else {
            // A given page is never reserved, so it repeats neither a kept page
            // nor an earlier given one.
            loop {
                last_given += 1;
                let given = last_given.to_string();
                if !reserved.contains(given.as_str()) {
                    break given;
                }
            }
        };
    }

    let mut repaired: Vec<_> = visits.into_iter().zip(pages).collect();
    repaired.sort_by(|(_, a), (_, b)| compare_page_numbers(a, b));
    (1..)
        .zip(repaired)
        .map(|(position, ((path, file, page_in_file), page))| {
            // An integer page is the sheet number, wrapped to 32 bits.
            let sheet_number =
                page_as_integer(&page).map_or(position, |number| i64::from(number as i32));
            SavedSheetInstance {
                path,
                file,
                page_in_file,
                page,
                sheet_number,
            }
        })
        .collect()
}

fn load_saved_sheet_file(
    path: &Path,
    files: &mut Vec<SavedSheetFile>,
    by_canonical: &mut HashMap<PathBuf, usize>,
) -> Result<usize, SavedHierarchyError> {
    let invalid = |reason: String| SavedHierarchyError::Invalid {
        path: path.to_path_buf(),
        reason,
    };
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(SavedHierarchyError::Missing {
                path: path.to_path_buf(),
            })
        }
        Err(error) => return Err(invalid(error.to_string())),
    };
    if let Some(&index) = by_canonical.get(&canonical) {
        return Ok(index);
    }
    let content = read_consistent(path).map_err(|error| invalid(error.to_string()))?;
    let tree = parse_sexp(&content).map_err(|error| invalid(error.to_string()))?;
    files.push(SavedSheetFile {
        path: path.to_path_buf(),
        canonical: canonical.clone(),
        content,
        tree,
    });
    by_canonical.insert(canonical, files.len() - 1);
    Ok(files.len() - 1)
}

/// Depth-first, parent before children, children in eeschema's
/// `SCH_SCREEN::GetSheets` order (x, then y, then uuid). Each visit is
/// (instance path, file index, page as written).
fn walk_saved_sheet(
    file: usize,
    path: String,
    page: Option<String>,
    ancestors: &mut Vec<usize>,
    files: &mut Vec<SavedSheetFile>,
    by_canonical: &mut HashMap<PathBuf, usize>,
    visits: &mut Vec<(String, usize, Option<String>)>,
) -> Result<(), SavedHierarchyError> {
    visits.push((path.clone(), file, page));
    let parent = files[file].path.clone();
    let invalid = |reason: String| SavedHierarchyError::Invalid {
        path: parent.clone(),
        reason,
    };
    let mut children = Vec::new();
    for sheet in files[file].tree.find_all("sheet") {
        let uuid = sheet
            .find_str("uuid")
            .ok_or_else(|| invalid("a sheet block has no uuid".to_string()))?;
        let sheetfile = sheet
            .find_all("property")
            .into_iter()
            .find(|p| p.get(1).and_then(SexpNode::as_str) == Some("Sheetfile"))
            .and_then(|p| p.get(2))
            .and_then(SexpNode::as_str)
            .ok_or_else(|| invalid(format!("sheet {uuid} has no Sheetfile")))?;
        let at = sheet.find("at");
        let (Some(x), Some(y)) = (
            at.and_then(|at| at.get_f64(1)),
            at.and_then(|at| at.get_f64(2)),
        ) else {
            return Err(invalid(format!("sheet {uuid} has no position")));
        };
        // eeschema reads a sheet's page by its parent's path alone.
        let page = sheet
            .find("instances")
            .into_iter()
            .flat_map(|instances| instances.find_all("project"))
            .flat_map(|project| project.find_all("path"))
            .find(|p| p.get(1).and_then(SexpNode::as_str) == Some(path.as_str()))
            .and_then(|p| p.find_str("page"))
            .map(read_page_number);
        children.push((x, y, uuid.to_string(), sheetfile.to_string(), page));
    }
    children.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.cmp(&b.2))
    });
    let mut uuids = HashSet::new();
    if let Some(repeated) = children
        .iter()
        .find(|child| !uuids.insert(child.2.as_str()))
    {
        return Err(invalid(format!("sheet uuid {} appears twice", repeated.2)));
    }
    if !children.is_empty() && ancestors.len() > MAX_HIERARCHY_DEPTH {
        return Err(invalid(format!(
            "the hierarchy is deeper than {MAX_HIERARCHY_DEPTH} levels"
        )));
    }
    let directory = parent
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_path_buf();
    for (_, _, uuid, sheetfile, page) in children {
        let child = load_saved_sheet_file(&directory.join(&sheetfile), files, by_canonical)?;
        if ancestors.contains(&child) {
            return Err(invalid(format!(
                "sheet {uuid} places {sheetfile}, which contains this sheet"
            )));
        }
        ancestors.push(child);
        walk_saved_sheet(
            child,
            format!("{path}/{uuid}"),
            page,
            ancestors,
            files,
            by_canonical,
            visits,
        )?;
        ancestors.pop();
    }
    Ok(())
}

/// A saved page record as eeschema keeps it: carriage returns, line feeds,
/// tabs and spaces removed, and an empty record read as `#`.
fn read_page_number(page: &str) -> String {
    if page.is_empty() {
        return "#".to_string();
    }
    page.chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '\t' | ' '))
        .collect()
}

/// The page as an `i64` when the whole text is a decimal integer, optionally
/// signed.
fn page_as_integer(page: &str) -> Option<i64> {
    page.parse().ok()
}

/// Orders sheet page numbers as eeschema does: integer pages first, by value,
/// then every other page in natural order.
fn compare_page_numbers(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering::{Greater, Less};
    match (page_as_integer(a), page_as_integer(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Less,
        (None, Some(_)) => Greater,
        (None, None) => natural_compare(a, b),
    }
}

/// Case-sensitive natural order: ASCII digit runs met in both strings compare
/// by value, everything else by code point, and a prefix sorts first.
pub(crate) fn natural_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (mut a, mut b) = (a, b);
    loop {
        let (x, y) = match (a.chars().next(), b.chars().next()) {
            (Some(x), Some(y)) => (x, y),
            (x, y) => return x.is_some().cmp(&y.is_some()),
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (run_a, rest_a) = a.split_at(digits(a));
            let (run_b, rest_b) = b.split_at(digits(b));
            let (run_a, run_b) = (run_a.trim_start_matches('0'), run_b.trim_start_matches('0'));
            let order = run_a.len().cmp(&run_b.len()).then_with(|| run_a.cmp(run_b));
            if order.is_ne() {
                return order;
            }
            (a, b) = (rest_a, rest_b);
        } else if x != y {
            return x.cmp(&y);
        } else {
            (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]);
        }
    }
}

// ─── Handlers ───────────────────────────────────────────────────────────────

async fn handle_add_hierarchical_sheet(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let parent_path = get_path(args, "schematic")?;
    let sheet_file = match require_str(args, "sheet_file") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let sheet_name = opt_str(args, "sheet_name").unwrap_or("Sheet").to_string();
    let x = opt_f64(args, "x").unwrap_or(50.0);
    let y = opt_f64(args, "y").unwrap_or(50.0);
    let width = match opt_positive_f64(args, "width") {
        Ok(width) => width.unwrap_or(80.0),
        Err(error) => return Ok(error),
    };
    let height = match opt_positive_f64(args, "height") {
        Ok(height) => height.unwrap_or(50.0),
        Err(error) => return Ok(error),
    };
    let dir = parent_dir(&parent_path);
    let child_path = dir.join(&sheet_file);

    if !is_valid_relative_sheet_file(&sheet_file) {
        return Ok(argument_refusal(
            "sheet_file",
            "sheet_file must be a relative .kicad_sch path without parent traversal",
        ));
    }
    if !child_path.parent().is_some_and(Path::is_dir) {
        return Ok(argument_refusal(
            "sheet_file",
            "The child sheet directory does not exist",
        ));
    }
    if super::same_schematic_document(&child_path, &parent_path) {
        return Ok(argument_refusal(
            "sheet_file",
            "A hierarchical sheet cannot reference its parent file",
        ));
    }

    let parent_before = read_consistent(&parent_path)?;
    let parent = cse::Schematic::load(&parent_path)?;

    if parent.sheets.by_name(&sheet_name).is_some() {
        return Ok(argument_refusal(
            "sheet_name",
            format!(
                "Sheet named '{sheet_name}' already exists in this schematic — use edit_sheet \
                 to modify it or pick a different name"
            ),
        ));
    }

    let child_existed = child_path.is_file();
    if child_path.exists() && !child_existed {
        return Ok(argument_refusal(
            "sheet_file",
            "The child schematic path exists but is not a regular file",
        ));
    }
    let (parent_base, parent_uuid) = ensure_source_root_uuid(&parent_before)?;
    let located =
        match locate_sheet_parent(&parent_path, &parent_uuid, opt_str(args, "project_name")) {
            Ok(located) => located,
            Err(error) => return Ok(error),
        };
    let parent_instance_path = match located.single_instance_path(&parent_path, "adding a sheet") {
        Ok(path) => path,
        Err(error) => return Ok(error),
    };
    let project_name = located.project_name.clone();
    let page = match next_free_page(&located, &parent_path, &parent, &project_name) {
        Ok(page) => page.to_string(),
        Err(error) => return Ok(error),
    };
    let parent_base = if located.is_root {
        ensure_hierarchy_root_footer(&parent_base)?
    } else {
        parent_base
    };
    let block = format_hierarchical_sheet(HierarchicalSheetSpec {
        name: &sheet_name,
        file: &sheet_file,
        x,
        y,
        width,
        height,
        project_name: &project_name,
        parent_instance_path: &parent_instance_path,
        page: &page,
    });
    let parent_command = SchematicCommand::insert_item(
        &parent_base,
        block,
        ItemAnchor::BeforeFooter,
        "Add hierarchical sheet",
    )?
    .requiring_unchanged_document();
    let sheet_uuid = parent_command
        .changes
        .first()
        .map(|change| change.id.to_string())
        .ok_or_else(|| anyhow::anyhow!("sheet insertion produced no item change"))?;
    let (parent_after, _) = prepare_command(&parent_path, &parent_base, &parent_command)?;

    let child_before = child_path
        .is_file()
        .then(|| read_consistent(&child_path))
        .transpose()?;
    let mut transitions = vec![FileTransition::replace(
        &parent_path,
        parent_before,
        parent_after,
    )];
    let mut patched = 0usize;
    let mut links = Vec::new();
    if let Some(child_before) = child_before {
        // The child, and every file the sheets in it place, keeps the paths
        // other sheets still give it and gains the new ones, one per placement
        // below the new sheet, since the sheets inside a file keep their own
        // paths (#126). Paths naming a deleted sheet are dropped, but only when
        // the whole hierarchy could be read to prove they are gone.
        let FilesBelow {
            found: below,
            left_out,
        } = files_below(&child_path);
        if let Some((file, why)) = left_out.first() {
            return Ok(page_allocation_conflict(
                file,
                format!(
                    "'{}' {why}, so the files below '{sheet_file}' cannot be relinked; nothing \
                     was written.",
                    file.display()
                ),
            ));
        }
        if below
            .iter()
            .any(|(file, _)| super::same_schematic_document(file, &parent_path))
        {
            return Ok(argument_refusal(
                "sheet_file",
                format!(
                    "'{sheet_file}' places '{}' through its sheets, so the new sheet would place \
                     its own parent; nothing was written.",
                    parent_path.display()
                ),
            ));
        }
        for (file, suffixes) in below {
            let added: Vec<String> = suffixes
                .iter()
                .map(|suffix| format!("{parent_instance_path}/{sheet_uuid}{suffix}"))
                .collect();
            let link = match located.live_paths_of(&file) {
                Some(mut live) => {
                    live.extend(added);
                    ChildLink::Exact(live)
                }
                None => ChildLink::Added(added),
            };
            let before = if super::same_schematic_document(&file, &child_path) {
                child_before.clone()
            } else {
                read_consistent(&file)?
            };
            if let Some((after, changed)) = link.prepare(
                &file,
                &before,
                &project_name,
                "Link hierarchical child symbols",
            )? {
                patched += changed;
                transitions.push(FileTransition::replace(&file, before, after));
                links.push((file, link));
            }
        }
    } else {
        transitions.push(FileTransition::create(
            &child_path,
            copperpour_sexp::schematic::format_blank_schematic(),
        ));
    }
    commit_file_transaction(&dir, transitions)?;

    for (file, link) in &links {
        if let Some(error) = link.verify(file, &project_name, "add_hierarchical_sheet") {
            return Ok(error);
        }
    }
    let sheet = match verify_committed_sheet(
        &parent_path,
        &sheet_uuid,
        &project_name,
        &parent_instance_path,
        &page,
        "add_hierarchical_sheet",
    ) {
        Ok(sheet) => sheet,
        Err(error) => return Ok(error),
    };
    Ok(CallToolResult::json(&json!({
        "added": sheet_name,
        "sheet": sheet,
        "child_file": child_path.display().to_string(),
        "reused_existing_file": child_existed,
        "patched_symbol_instances": patched
    })))
}

struct RepointedSheetRelinks {
    project_name: String,
    parent_base: String,
    transitions: Vec<FileTransition>,
    links: Vec<(PathBuf, ChildLink)>,
    /// Symbol instance records the relinked files change.
    changed: usize,
}

fn plan_repointed_sheet_relinks(
    sch_path: &Path,
    before: &str,
    edited_sch: &cse::Schematic,
    sheet_uuid: &str,
    old_file: &str,
    new_file: &str,
    requested_project_name: Option<&str>,
) -> anyhow::Result<Result<RepointedSheetRelinks, CallToolResult>> {
    if !is_valid_relative_sheet_file(new_file) {
        return Ok(Err(invalid_arg(
            "new_file",
            "must be a relative .kicad_sch path without parent traversal",
        )));
    }
    let dir = parent_dir(sch_path);
    let new_child_path = dir.join(new_file);
    if !new_child_path.parent().is_some_and(Path::is_dir) {
        return Ok(Err(invalid_arg(
            "new_file",
            "the child sheet directory does not exist",
        )));
    }
    if super::same_schematic_document(&new_child_path, sch_path) {
        return Ok(Err(invalid_arg(
            "new_file",
            "a hierarchical sheet cannot reference its parent file",
        )));
    }
    if !new_child_path.exists() {
        return Ok(Err(invalid_arg(
            "new_file",
            &format!("'{new_file}' does not exist; edit_sheet only repoints to an existing file"),
        )));
    }
    if !new_child_path.is_file() {
        return Ok(Err(invalid_arg(
            "new_file",
            &format!("'{new_file}' is not a regular file"),
        )));
    }

    let FilesBelow {
        found: new_below,
        left_out,
    } = files_below(&new_child_path);
    if let Some((file, why)) = left_out.first() {
        return Ok(Err(page_allocation_conflict(
            file,
            format!(
                "'{}' {why}, so the files below '{new_file}' cannot be relinked; nothing was \
                 written.",
                file.display()
            ),
        )));
    }
    if new_below
        .iter()
        .any(|(file, _)| super::same_schematic_document(file, sch_path))
    {
        return Ok(Err(argument_refusal(
            "new_file",
            format!(
                "'{new_file}' places '{}' through its sheets, so the edited sheet would place its \
                 own parent; nothing was written.",
                sch_path.display()
            ),
        )));
    }

    let (parent_base, parent_uuid) = ensure_source_root_uuid(before)?;
    let located = match locate_sheet_parent(sch_path, &parent_uuid, requested_project_name) {
        Ok(located) => located,
        Err(error) => return Ok(Err(error)),
    };

    struct Entry {
        file: PathBuf,
        new_suffixes: Vec<String>,
    }

    let mut entries: Vec<Entry> = Vec::new();
    for (file, _) in files_below(&dir.join(old_file)).found {
        if super::same_schematic_document(&file, sch_path) {
            continue;
        }
        entries.push(Entry {
            file,
            new_suffixes: Vec::new(),
        });
    }
    for (file, suffixes) in new_below {
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| super::same_schematic_document(&entry.file, &file))
        {
            entry.new_suffixes.extend(suffixes);
        } else {
            entries.push(Entry {
                file,
                new_suffixes: suffixes,
            });
        }
    }

    let mut transitions = Vec::new();
    let mut links = Vec::new();
    let mut changed = 0;
    for entry in entries {
        let added: Vec<String> = located
            .instance_paths
            .iter()
            .flat_map(|parent| {
                entry
                    .new_suffixes
                    .iter()
                    .map(move |suffix| format!("{parent}/{sheet_uuid}{suffix}"))
            })
            .collect();
        let is_new_target = !added.is_empty();
        let link =
            match located.live_paths_of_with_override(&entry.file, Some((sch_path, edited_sch))) {
                Some(wanted) => (!wanted.is_empty()).then_some(ChildLink::Exact(wanted)),
                None => (!added.is_empty()).then_some(ChildLink::Added(added)),
            };
        let Some(link) = link else {
            continue;
        };
        let before_child = if is_new_target {
            read_consistent(&entry.file)?
        } else {
            match read_consistent(&entry.file) {
                Ok(content) => content,
                Err(_) => continue,
            }
        };
        let label = if is_new_target {
            "Relink edited sheet's symbols"
        } else {
            "Unlink edited sheet's symbols"
        };
        let prepared = if is_new_target {
            link.prepare(&entry.file, &before_child, &located.project_name, label)?
        } else {
            match link.prepare(&entry.file, &before_child, &located.project_name, label) {
                Ok(prepared) => prepared,
                Err(_) => continue,
            }
        };
        let Some((after_child, count)) = prepared else {
            continue;
        };
        changed += count;
        transitions.push(FileTransition::replace(
            &entry.file,
            before_child,
            after_child,
        ));
        links.push((entry.file, link));
    }

    Ok(Ok(RepointedSheetRelinks {
        project_name: located.project_name,
        parent_base,
        transitions,
        links,
        changed,
    }))
}

async fn handle_edit_sheet(args: &Value, _ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let requested_project_name = opt_str(args, "project_name");
    let requested_width = match opt_positive_f64(args, "width") {
        Ok(width) => width,
        Err(error) => return Ok(error),
    };
    let requested_height = match opt_positive_f64(args, "height") {
        Ok(height) => height,
        Err(error) => return Ok(error),
    };

    let hide_name = match opt_bool_flag(args, "hide_name") {
        Ok(hide) => hide,
        Err(error) => return Ok(error),
    };
    let hide_file = match opt_bool_flag(args, "hide_file") {
        Ok(hide) => hide,
        Err(error) => return Ok(error),
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();
    let old_file = sheet.file().to_string();

    // `requested` is what the caller asked to set, `changed` is what actually
    // differs. They diverge when a caller re-asserts the state that is already
    // there, which is a request the sheet can honor.
    let mut requested = Vec::new();
    let mut changed = Vec::new();
    if let Some(new_name) = opt_str(args, "new_name") {
        requested.push("name");
        if sheet.name() != new_name {
            sheet.set_name(new_name);
            changed.push("name");
        }
    }
    let mut repointed_file = None;
    if let Some(new_file) = opt_str(args, "new_file") {
        requested.push("file");
        if sheet.file() != new_file {
            sheet.set_file(new_file);
            changed.push("file");
            repointed_file = Some(new_file.to_string());
        }
    }
    if let (Some(x), Some(y)) = (opt_f64(args, "x"), opt_f64(args, "y")) {
        requested.push("position");
        if sheet.at.x != x || sheet.at.y != y {
            sheet.move_to(x, y);
            changed.push("position");
        }
    }
    if let (Some(w), Some(h)) = (requested_width, requested_height) {
        requested.push("size");
        if sheet.width != w || sheet.height != h {
            sheet.set_size(w, h);
            changed.push("size");
        }
    }
    for (hide, field, label) in [
        (hide_name, "Sheetname", "hide_name"),
        (hide_file, "Sheetfile", "hide_file"),
    ] {
        let Some(hide) = hide else { continue };
        requested.push(label);
        match sheet.set_property_hidden(field, hide) {
            Some(true) => changed.push(label),
            Some(false) => {}
            None => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile {
                        path: sch_path.display().to_string(),
                        reason: format!("sheet '{sheet_name}' has no {field} property"),
                    },
                    format!("Sheet '{sheet_name}' has no {field} field"),
                ))
            }
        }
    }

    if requested.is_empty() {
        return Ok(argument_refusal(
            "fields",
            "No fields to change — provide at least one of: new_name, new_file, hide_name, \
             hide_file, x+y, width+height",
        ));
    }

    let (project_name, relinks) = if let Some(new_file) = repointed_file.as_deref() {
        let relinks = match plan_repointed_sheet_relinks(
            &sch_path,
            &before,
            &sch,
            &sheet_uuid,
            &old_file,
            new_file,
            requested_project_name,
        )? {
            Ok(relinks) => relinks,
            Err(error) => return Ok(error),
        };
        (relinks.project_name.clone(), Some(relinks))
    } else {
        let project_name = match resolve_edit_sheet_project_name(&sch_path, requested_project_name)
        {
            Ok(name) => name,
            Err(error) => return Ok(error),
        };
        (project_name, None)
    };

    let relinked = relinks.as_ref().map_or(0, |relinks| relinks.changed);
    let summary = {
        let sheet = sch
            .sheets
            .by_uuid(&sheet_uuid)
            .ok_or_else(|| anyhow::anyhow!("edited sheet UUID {sheet_uuid} missing"))?;
        sheet_json(sheet, &project_name)
    };
    // Skip the commit outright when nothing differs. Writing would reserialise
    // the whole sheet (#210) and produce a diff for a request that asked for
    // the state already on disk.
    if !changed.is_empty() {
        let (base, transitions, links) = match relinks {
            Some(relinks) => (relinks.parent_base, relinks.transitions, relinks.links),
            None => (before.clone(), Vec::new(), Vec::new()),
        };
        if let Some(error) = commit_edited_sheet_item_with_children(
            &sch_path,
            &before,
            &base,
            &sch,
            &sheet_uuid,
            "edit_sheet",
            transitions,
        )? {
            return Ok(error);
        }
        for (file, link) in &links {
            if let Some(error) = link.verify(file, &project_name, "edit_sheet") {
                return Ok(error);
            }
        }
    }
    Ok(CallToolResult::json(&json!({
        "edited": sheet_name,
        "changed": !changed.is_empty(),
        "changed_fields": changed,
        "requested_fields": requested,
        "sheet": summary,
        "relinked_symbol_instances": relinked
    })))
}

async fn handle_move_sheet(args: &Value, _ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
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

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    match sch.sheets.by_name_mut(&sheet_name) {
        Some(sheet) => {
            let sheet_uuid = sheet.uuid.clone();
            let changed = sheet.at.x != x || sheet.at.y != y;
            if changed {
                sheet.move_to(x, y);
                if let Some(error) =
                    commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "move_sheet")?
                {
                    return Ok(error);
                }
            }
            Ok(CallToolResult::json(
                &json!({ "moved": sheet_name, "x": x, "y": y, "changed": changed }),
            ))
        }
        None => Ok(sheet_not_found("sheet_name", &sheet_name)),
    }
}

async fn handle_delete_sheet(args: &Value, _ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let sch = cse::Schematic::load(&sch_path)?;
    match sch.sheets.by_name(&sheet_name) {
        Some(removed) => {
            let child_file = removed.file().to_owned();
            let uuid = removed.uuid.clone();
            let command =
                SchematicCommand::delete_item(&before, ItemId::new(uuid.clone())?, "Delete sheet")?;
            let intent = SheetMutationIntent::Absent { uuid: uuid.clone() };
            let child_path = parent_dir(&sch_path).join(&child_file);
            let unlinks = sch.uuid.as_deref().map_or_else(Vec::new, |parent_uuid| {
                remaining_child_links(&sch_path, parent_uuid, &child_path, &uuid)
            });
            let (transitions, unlinked): (Vec<_>, Vec<_>) = unlinks
                .into_iter()
                .map(|unlink| {
                    (
                        unlink.transition,
                        (
                            unlink.file,
                            unlink.link,
                            unlink.project_name,
                            unlink.changed,
                        ),
                    )
                })
                .unzip();
            if let Some(error) = commit_verified_sheet_mutation(
                &sch_path,
                &before,
                &command,
                &intent,
                "delete_sheet",
                transitions,
            )? {
                return Ok(error);
            }
            for (file, link, project_name, _) in &unlinked {
                if let Some(error) = link.verify(file, project_name, "delete_sheet") {
                    return Ok(error);
                }
            }
            let unlinked: usize = unlinked.iter().map(|(_, _, _, changed)| changed).sum();
            Ok(CallToolResult::json(&json!({
                "deleted": sheet_name,
                "child_file_preserved": child_file,
                "unlinked_symbol_instances": unlinked,
                "note": "The child schematic file was not deleted. Remaining sheets' page \
                         numbers may now have a gap — call renumber_sheet_pages if needed."
            })))
        }
        None => Ok(sheet_not_found("sheet_name", &sheet_name)),
    }
}

async fn handle_duplicate_sheet(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let source_name = match require_str(args, "source_sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let new_name = match require_str(args, "new_sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let new_file = match require_str(args, "new_file") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let parent_before = read_consistent(&sch_path)?;
    let parent = cse::Schematic::load(&sch_path)?;

    if parent.sheets.by_name(&new_name).is_some() {
        return Ok(argument_refusal(
            "new_sheet_name",
            format!("Sheet named '{new_name}' already exists"),
        ));
    }

    let (src_x, src_y, src_w, src_h, src_file) = match parent.sheets.by_name(&source_name) {
        Some(s) => {
            let (x, y) = s.position();
            (x, y, s.width, s.height, s.file().to_string())
        }
        None => return Ok(sheet_not_found("source_sheet_name", &source_name)),
    };

    let dir = parent_dir(&sch_path);
    let source_child = dir.join(&src_file);
    let new_child = dir.join(&new_file);

    if !is_valid_relative_sheet_file(&new_file) || !new_child.parent().is_some_and(Path::is_dir) {
        return Ok(argument_refusal(
            "new_file",
            "new_file must be a relative .kicad_sch path in an existing project directory",
        ));
    }

    if new_child.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![new_child.display().to_string()],
            },
            format!(
                "'{new_file}' already exists — pick a different file name, or use \
                 add_hierarchical_sheet to link the existing file instead of duplicating"
            ),
        ));
    }
    if !source_child.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&source_child),
            format!("Source sheet's file '{src_file}' was not found on disk — cannot duplicate"),
        ));
    }

    const DUPLICATE_OFFSET_MM: f64 = 20.0;
    let (parent_base, parent_uuid) = ensure_source_root_uuid(&parent_before)?;
    let located = match locate_sheet_parent(&sch_path, &parent_uuid, opt_str(args, "project_name"))
    {
        Ok(located) => located,
        Err(error) => return Ok(error),
    };
    let parent_instance_path = match located.single_instance_path(&sch_path, "duplicating a sheet")
    {
        Ok(path) => path,
        Err(error) => return Ok(error),
    };
    let project_name = located.project_name.clone();
    let page = match next_free_page(&located, &sch_path, &parent, &project_name) {
        Ok(page) => page.to_string(),
        Err(error) => return Ok(error),
    };
    let parent_base = if located.is_root {
        ensure_hierarchy_root_footer(&parent_base)?
    } else {
        parent_base
    };
    let block = format_hierarchical_sheet(HierarchicalSheetSpec {
        name: &new_name,
        file: &new_file,
        x: src_x + DUPLICATE_OFFSET_MM,
        y: src_y + DUPLICATE_OFFSET_MM,
        width: src_w,
        height: src_h,
        project_name: &project_name,
        parent_instance_path: &parent_instance_path,
        page: &page,
    });
    let parent_command = SchematicCommand::insert_item(
        &parent_base,
        block,
        ItemAnchor::BeforeFooter,
        "Duplicate hierarchical sheet",
    )?
    .requiring_unchanged_document();
    let sheet_uuid = parent_command
        .changes
        .first()
        .map(|change| change.id.to_string())
        .ok_or_else(|| anyhow::anyhow!("sheet duplication produced no item change"))?;
    let (parent_after, _) = prepare_command(&sch_path, &parent_base, &parent_command)?;

    let source_child_content = read_consistent(&source_child)?;
    // Fresh identities for the copy's own items before the root is renamed;
    // otherwise the duplicate shares every nested UUID with its source.
    let refreshed_child = regenerate_item_uuids(&source_child_content);
    let duplicated_uuid = uuid::Uuid::new_v4().to_string();
    let duplicated_base = replace_source_root_uuid(&refreshed_child, &duplicated_uuid)?;
    // The copy is placed once, so it drops the source's paths in this project.
    let link = ChildLink::Exact(vec![format!("{parent_instance_path}/{sheet_uuid}")]);
    let (duplicated_after, patched) = match link.prepare(
        &new_child,
        &duplicated_base,
        &project_name,
        "Link duplicated child symbols",
    )? {
        Some(prepared) => prepared,
        None => (duplicated_base, 0),
    };
    commit_file_transaction(
        &dir,
        vec![
            FileTransition::replace(&sch_path, parent_before, parent_after),
            FileTransition::create(&new_child, duplicated_after),
        ],
    )?;
    if let Some(error) = link.verify(&new_child, &project_name, "duplicate_sheet") {
        return Ok(error);
    }

    let sheet = match verify_committed_sheet(
        &sch_path,
        &sheet_uuid,
        &project_name,
        &parent_instance_path,
        &page,
        "duplicate_sheet",
    ) {
        Ok(sheet) => sheet,
        Err(error) => return Ok(error),
    };
    Ok(CallToolResult::json(&json!({
        "duplicated_from": source_name,
        "sheet": sheet,
        "child_file": new_child.display().to_string(),
        "patched_symbol_instances": patched
    })))
}

async fn handle_get_sheet_hierarchy(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let root_path = get_path(args, "schematic")?;
    if !root_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&root_path),
            format!("Schematic '{}' not found", root_path.display()),
        ));
    }
    let project_name = opt_str(args, "project_name")
        .map(str::to_string)
        .unwrap_or_else(|| {
            owner_project_name(&root_path).unwrap_or_else(|| project_name_for(&root_path))
        });

    let mut visited = HashSet::new();
    let tree = build_hierarchy_node(&root_path, &project_name, 0, &mut visited)?;
    Ok(CallToolResult::json(&tree))
}

pub(crate) fn build_hierarchy_node(
    path: &Path,
    project_name: &str,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
) -> anyhow::Result<Value> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());

    if depth > MAX_HIERARCHY_DEPTH {
        return Ok(json!({
            "file": path.display().to_string(),
            "error": "max hierarchy depth exceeded — possible reference cycle",
            "children": []
        }));
    }
    if !visited.insert(canon.clone()) {
        return Ok(json!({
            "file": path.display().to_string(),
            "error": "cycle detected — this file is already an ancestor in this tree",
            "children": []
        }));
    }

    let sch = match cse::Schematic::load(path) {
        Ok(s) => s,
        Err(e) => {
            visited.remove(&canon);
            return Ok(json!({
                "file": path.display().to_string(),
                "error": format!("failed to load: {}", e),
                "children": []
            }));
        }
    };

    let dir = parent_dir(path);
    let mut children = Vec::new();
    for sheet in sch.sheets.iter() {
        let child_path = dir.join(sheet.file());
        let mut node = sheet_json(sheet, project_name);
        if child_path.exists() {
            let sub = build_hierarchy_node(&child_path, project_name, depth + 1, visited)?;
            node["children"] = sub["children"].clone();
            if let Some(err) = sub.get("error") {
                node["error"] = err.clone();
            }
        } else {
            node["children"] = json!([]);
            node["error"] = json!("child file not found on disk");
        }
        children.push(node);
    }
    visited.remove(&canon);

    Ok(json!({
        "file": path.display().to_string(),
        "children": children
    }))
}

async fn handle_renumber_sheet_pages(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let root_path = get_path(args, "schematic")?;
    if !root_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&root_path),
            format!("Schematic '{}' not found", root_path.display()),
        ));
    }

    // Page paths are hierarchical instance paths rooted at the root sheet's
    // UUID ("/<root-uuid>", then "/<root-uuid>/<sheet-uuid>" one level down),
    // matching what eeschema writes.
    let root_before = read_consistent(&root_path)?;
    let (root_base, root_uuid) = ensure_source_root_uuid(&root_before)?;
    let located = match locate_sheet_parent(&root_path, &root_uuid, opt_str(args, "project_name")) {
        Ok(located) => located,
        Err(error) => return Ok(error),
    };
    let project_name = located.project_name.clone();
    let root_prefix = match located.single_instance_path(&root_path, "renumbering sheet pages") {
        Ok(path) => path,
        Err(error) => return Ok(error),
    };

    let mut next_page = 2u32; // page 1 is always the root, left untouched
    let mut renumbered = Vec::new();
    let mut files = Vec::new();
    collect_renumbered_pages(
        &root_path,
        &root_prefix,
        &mut next_page,
        &mut renumbered,
        &mut HashSet::new(),
        &mut files,
    )?;
    // One transition per file. A file placed more than once is walked once
    // per placement and takes every placement's page in one write; a second
    // transition on the same file would be refused as a duplicate target.
    let mut transitions = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let root =
            (index == 0).then_some((root_before.as_str(), root_base.as_str(), root_uuid.as_str()));
        transitions.extend(renumber_file_transition(file, &project_name, root)?);
    }
    if !transitions.is_empty() {
        commit_file_transaction(parent_dir(&root_path), transitions)?;
    }

    Ok(CallToolResult::json(&json!({
        "renumbered_count": renumbered.len(),
        "pages": renumbered
    })))
}

/// The pages a renumbering gives the sheets of one file: one per placement of
/// the file, each at the instance path of that placement.
struct RenumberedPages {
    path: PathBuf,
    canonical: PathBuf,
    /// The sheet's uuid, the file's instance path, the page.
    pages: Vec<(String, String, String)>,
}

/// Walk the hierarchy depth-first in file order, numbering every sheet
/// instance from `next_page`, and gather each file's pages. A file placed
/// more than once is walked once per placement, so each placement's sheets
/// get pages of their own.
fn collect_renumbered_pages(
    path: &Path,
    hier_prefix: &str,
    next_page: &mut u32,
    renumbered: &mut Vec<Value>,
    visited: &mut HashSet<PathBuf>,
    files: &mut Vec<RenumberedPages>,
) -> anyhow::Result<()> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canon.clone()) {
        return Ok(()); // cycle guard — already on this DFS path, skip
    }
    let sch = cse::Schematic::load(path)?;
    let dir = parent_dir(path);
    let index = match files.iter().position(|file| file.canonical == canon) {
        Some(index) => index,
        None => {
            files.push(RenumberedPages {
                path: path.to_path_buf(),
                canonical: canon.clone(),
                pages: Vec::new(),
            });
            files.len() - 1
        }
    };

    for sheet in sch.sheets.iter() {
        let page = next_page.to_string();
        *next_page += 1;
        let child_prefix = format!("{}/{}", hier_prefix, sheet.uuid);
        files[index]
            .pages
            .push((sheet.uuid.clone(), hier_prefix.to_owned(), page.clone()));
        renumbered.push(json!({
            "sheet_name": sheet.name(),
            "file": sheet.file(),
            "path": child_prefix,
            "page": page
        }));

        let child_path = dir.join(sheet.file());
        if child_path.exists() {
            collect_renumbered_pages(
                &child_path,
                &child_prefix,
                next_page,
                renumbered,
                visited,
                files,
            )?;
        }
    }
    visited.remove(&canon);
    Ok(())
}

/// The transition that writes `file`'s pages, or `None` when every sheet in
/// it records them already. The root's `source_override` is the text read
/// before the walk, that text with its uuid ensured, and the uuid.
fn renumber_file_transition(
    file: &RenumberedPages,
    project_name: &str,
    source_override: Option<(&str, &str, &str)>,
) -> anyhow::Result<Option<FileTransition>> {
    let loaded_before = source_override
        .map(|(before, _, _)| before.to_owned())
        .unwrap_or(read_consistent(&file.path)?);
    let command_source = source_override
        .map(|(_, base, _)| base)
        .unwrap_or(loaded_before.as_str());
    let mut sch = cse::Schematic::load(&file.path)?;
    if let Some((_, _, root_uuid)) = source_override {
        sch.uuid = Some(root_uuid.to_owned());
    }
    let mut changed_ids = Vec::new();
    for (sheet_uuid, hier_prefix, page) in &file.pages {
        let Some(sheet) = sch.sheets.by_uuid_mut(sheet_uuid) else {
            continue;
        };
        if sheet.page_at(project_name, hier_prefix) == Some(page.as_str()) {
            continue;
        }
        sheet.set_page(project_name, hier_prefix, page);
        let id = ItemId::new(sheet_uuid.clone())?;
        if !changed_ids.contains(&id) {
            changed_ids.push(id);
        }
    }

    let replacement = if changed_ids.is_empty() {
        command_source.to_owned()
    } else {
        let command = SchematicCommand::replace_items_from_document(
            command_source,
            &sch.to_source(),
            changed_ids,
            "Renumber hierarchical sheets",
        )?;
        prepare_command(&file.path, command_source, &command)?.0
    };
    Ok((replacement != loaded_before)
        .then(|| FileTransition::replace(&file.path, loaded_before, replacement)))
}

async fn handle_import_sheet_pins(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let side = opt_str(args, "side").unwrap_or("right").to_string();
    let rotation = match sheet_pin_rotation_for(&side) {
        Ok(r) => r,
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let mut parent = cse::Schematic::load(&sch_path)?;
    let dir = parent_dir(&sch_path);

    let (child_path, sheet_x, sheet_y, sheet_w, sheet_h) = match parent.sheets.by_name(&sheet_name)
    {
        Some(s) => {
            let (x, y) = s.position();
            (dir.join(s.file()), x, y, s.width, s.height)
        }
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };

    if !child_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&child_path),
            format!(
                "Child file '{}' not found on disk — cannot read its hierarchical labels",
                child_path.display()
            ),
        ));
    }
    let child = cse::Schematic::load(&child_path)?;
    let label_names: Vec<(String, String)> = child
        .hierarchical_labels
        .iter()
        .map(|l| {
            (
                l.text.clone(),
                l.shape.clone().unwrap_or_else(|| "passive".to_string()),
            )
        })
        .collect();

    let sheet = parent
        .sheets
        .by_name_mut(&sheet_name)
        .expect("looked up above");
    let sheet_uuid = sheet.uuid.clone();
    let sheet_box = SheetBox::of(sheet);

    // A left/right edge runs down the box, so pins stack in y along it; a
    // top/bottom edge runs across, so they stack in x. Either way the pinned
    // coordinate is the edge's own, and the rotation says which edge that is.
    let stacks_in_y = side == "right" || side == "left";
    let edge_x = if side == "right" {
        sheet_x + sheet_w
    } else {
        sheet_x
    };
    let edge_y = if side == "bottom" {
        sheet_y + sheet_h
    } else {
        sheet_y
    };

    // The stack continues after the pin that reaches furthest down *this* edge.
    // How many pins are on the edge does not say where they are: an edge holding
    // pins in slots 1 and 3 holds two, and starting at slot 3 puts the import on
    // top of the second one. Only the coordinate can answer where the stack ends,
    // so the slot each pin occupies is derived from it and the largest is taken.
    // The rotation is what says which edge a pin is on, so it is what selects
    // the pins to measure.
    //
    // A coordinate that is not on a slot rounds outward, so the next slot clears
    // it, and one before the edge's origin cannot drag the stack backwards. The
    // tolerance absorbs the division's own error — 7.62 / 2.54 is 3.0000000000000004
    // and must be slot 3, not 4 — while staying a thousand times finer than the
    // nanometre KiCad stores a coordinate in.
    let slot_origin = if stacks_in_y { sheet_y } else { sheet_x };
    let slot_of = |coord: f64| -> usize {
        (((coord - slot_origin) / SHEET_PIN_SPACING_MM) - SLOT_EPSILON)
            .ceil()
            .max(0.0) as usize
    };
    //
    // Two kinds of pin cannot say where the stack ends, and neither may be
    // measured. A pin whose rotation names no edge — absent, or an angle KiCad
    // does not map — belongs to no edge, and one sitting on the opposite edge
    // would measure as this edge's far corner. A pin that names this edge but
    // lies past the end of it is the same problem from the other direction:
    // `edit_sheet` resizes a sheet without moving its pins, so shrinking one
    // strands them beyond the new corner, and measuring such a pin refuses
    // every later import onto an edge that holds no valid pin at all — a call
    // that used to work, turned into an error by the precision.
    //
    // Both reserve a slot instead. That pushes the stack outward, which is
    // always safe, without ever inventing an overflow. A well-formed file has
    // neither kind, so this changes nothing for one.
    let capacity = sheet_pin_edge_capacity(sheet_box, &side);
    let (span_start, span_end) = sheet_box
        .edge(&side)
        .map(|e| (e.span_start, e.span_end))
        .unwrap_or((slot_origin, slot_origin));

    // Two questions, and they are not the same one. *Where does the stack end?*
    // is answered only by the pins that are genuinely on this edge. *Which slots
    // must an imported pin avoid?* is answered by every pin that could occupy
    // one — and a bare count cannot answer it, because a count says how many
    // pins to step over, not which coordinates they are sitting on. An import of
    // several labels steps past the count and then writes straight onto the pin.
    // That was this tool's original defect and it survived one round of fixing it
    // for the pins that could be measured.
    //
    // A pin that cannot be attributed to this edge still contributes its
    // coordinate, and so does the point KiCad would clamp it to: a pin past the
    // end of the edge does not stay there, it is pulled back to the corner, and
    // on an edge whose length is an exact number of slots that corner *is* a
    // slot an import would otherwise use.
    let mut furthest = 0usize;
    let mut taken: BTreeSet<usize> = BTreeSet::new();
    // `f64::clamp` asserts `min <= max` and panics otherwise, and the span is
    // built as `origin` and `origin + size` — so a sheet with a negative size
    // inverts it. `edit_sheet` writes any size it is given, so that box is
    // reachable through this crate's own API, and a panic there takes the server
    // down instead of returning an error. Order the bounds and use min/max.
    let (span_lo, span_hi) = if span_start <= span_end {
        (span_start, span_end)
    } else {
        (span_end, span_start)
    };
    let block = |coord: f64, taken: &mut BTreeSet<usize>| {
        taken.insert(slot_of(coord));
        taken.insert(slot_of(coord.max(span_lo).min(span_hi)));
    };
    for pin in &sheet.pins {
        let coord = if stacks_in_y { pin.at.y } else { pin.at.x };
        match sheet_pin_side_for_rotation(pin.at.rotation) {
            Some(pin_side) if pin_side == side.as_str() => {
                let slot = slot_of(coord);
                if slot <= capacity {
                    furthest = furthest.max(slot);
                }
                block(coord, &mut taken);
            }
            // A pin the rotation puts on another edge shares no coordinate with
            // this one, so projecting it here would block a slot for nothing.
            Some(_) => {}
            None => block(coord, &mut taken),
        }
    }
    let filled_through = taken
        .iter()
        .copied()
        .filter(|s| *s <= capacity)
        .max()
        .unwrap_or(0)
        .max(furthest);
    let free_below = filled_through.saturating_sub(
        taken
            .iter()
            .filter(|s| **s >= 1 && **s <= filled_through)
            .count(),
    );

    // Plan the whole import before any of it is written. These positions are
    // generated here rather than supplied, so an overflow is not something the
    // caller can see coming — and a loop that wrote as it went would already
    // have committed the pins before the one that did not fit. Every generated
    // point goes through the same edge guard `add_sheet_pin` uses.
    let mut planned: Vec<(String, String, f64, f64)> = Vec::new();
    let mut planned_names: HashSet<String> = HashSet::new();
    let mut skipped_existing = Vec::new();
    let mut slot = furthest;
    for (name, shape) in label_names {
        if sheet.pin_by_name(&name).is_some() || planned_names.contains(&name) {
            skipped_existing.push(name);
            continue;
        }
        let pin_type = if ALLOWED_PIN_TYPES.contains(&shape.as_str()) {
            shape
        } else {
            "passive".to_string()
        };
        // Step over any slot something already stands on. The stack still
        // continues after the furthest pin on the edge rather than filling gaps
        // below it; this only refuses to write on top of what is there.
        slot += 1;
        while taken.contains(&slot) {
            slot += 1;
        }
        let offset = SHEET_PIN_SPACING_MM * slot as f64;
        let (pin_x, pin_y) = if stacks_in_y {
            (edge_x, sheet_y + offset)
        } else {
            (sheet_x + offset, edge_y)
        };
        if ensure_pin_is_on_sheet_edge(sheet_box, &sheet_name, &side, pin_x, pin_y).is_err() {
            return Ok(sheet_pin_edge_is_full(
                sheet_box,
                &sheet_name,
                &side,
                filled_through,
                free_below,
                &name,
            ));
        }
        planned_names.insert(name.clone());
        planned.push((name, pin_type, pin_x, pin_y));
    }

    let mut imported = Vec::new();
    for (name, pin_type, pin_x, pin_y) in planned {
        let mut pin = cse::SheetPin::new(name.as_str(), pin_type.as_str(), pin_x, pin_y);
        pin.at.rotation = Some(rotation);
        imported.push(pin.name.clone());
        sheet.add_pin(pin);
    }

    if !imported.is_empty() {
        if let Some(error) = commit_edited_sheet_item(
            &sch_path,
            &before,
            &parent,
            &sheet_uuid,
            "import_sheet_pins",
        )? {
            return Ok(error);
        }
    }

    // Read the side back off a pin that was actually saved, rather than echoing
    // the argument. An import that wrote nothing has no pin to read and reports
    // no side rather than asserting one.
    let written_side = match imported.first() {
        Some(name) => {
            let saved = read_back_sheet_pin(&sch_path, &sheet_name, name)?;
            sheet_pin_side_for_rotation(saved.at.rotation)
        }
        None => None,
    };

    Ok(CallToolResult::json(&json!({
        "sheet": sheet_name,
        "side": written_side,
        "imported_pins": imported,
        "skipped_existing": skipped_existing
    })))
}

async fn handle_add_sheet_pin(args: &Value, _ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_name = match require_str(args, "pin_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_type = match require_str(args, "pin_type") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if let Err(e) = validate_pin_type(&pin_type) {
        return Ok(e);
    }
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    // Absent `side` keeps the behaviour every existing caller has: rotation 0,
    // and no opinion about where the position sits. The edge check below rides
    // on the argument, so nothing that used to be accepted starts being refused.
    let requested_side = opt_str(args, "side");
    let side = requested_side.unwrap_or("right").to_string();
    let rotation = match sheet_pin_rotation_for(&side) {
        Ok(r) => r,
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();
    let sheet_box = SheetBox::of(sheet);

    if sheet.pin_by_name(&pin_name).is_some() {
        return Ok(argument_refusal(
            "pin_name",
            format!("Sheet '{sheet_name}' already has a pin named '{pin_name}'"),
        ));
    }

    if requested_side.is_some() {
        if let Err(e) = ensure_pin_is_on_sheet_edge(sheet_box, &sheet_name, &side, x, y) {
            return Ok(e);
        }
    }

    let mut pin = cse::SheetPin::new(pin_name.as_str(), pin_type.as_str(), x, y);
    pin.at.rotation = Some(rotation);
    sheet.add_pin(pin);
    if let Some(error) =
        commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "add_sheet_pin")?
    {
        return Ok(error);
    }

    // Position and side come off the saved pin, not out of the arguments.
    let saved = read_back_sheet_pin(&sch_path, &sheet_name, &pin_name)?;
    Ok(CallToolResult::json(&json!({
        "added_pin": pin_name,
        "sheet": sheet_name,
        "pin_type": pin_type,
        "x": saved.at.x,
        "y": saved.at.y,
        "side": sheet_pin_side_for_rotation(saved.at.rotation)
    })))
}

async fn handle_edit_sheet_pin(args: &Value, _ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_name = match require_str(args, "pin_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if let Some(pt) = opt_str(args, "pin_type") {
        if let Err(e) = validate_pin_type(pt) {
            return Ok(e);
        }
    }
    let requested_side = opt_str(args, "side").map(str::to_string);
    let requested_rotation = match requested_side.as_deref().map(sheet_pin_rotation_for) {
        Some(Ok(r)) => Some(r),
        Some(Err(e)) => return Ok(e),
        None => None,
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();
    let sheet_box = SheetBox::of(sheet);
    let pin = match sheet.pin_by_name_mut(&pin_name) {
        Some(p) => p,
        None => {
            return Ok(argument_refusal(
                "pin_name",
                format!("Pin '{pin_name}' not found on sheet '{sheet_name}'"),
            ))
        }
    };

    // `requested` is what the caller asked to set, `changed` what actually
    // differs — the same split `edit_sheet` makes, and for the same reason: a
    // caller that re-asserts the state already there has made a legal request
    // that changed nothing, and the response has to be able to say so.
    let mut requested = Vec::new();
    let mut changed = Vec::new();
    if let Some(new_name) = opt_str(args, "new_name") {
        requested.push("name");
        pin.name = new_name.to_string();
        changed.push("name");
    }
    if let Some(pt) = opt_str(args, "pin_type") {
        requested.push("pin_type");
        pin.pin_type = pt.to_string();
        changed.push("pin_type");
    }
    if let (Some(x), Some(y)) = (opt_f64(args, "x"), opt_f64(args, "y")) {
        requested.push("position");
        pin.at.x = x;
        pin.at.y = y;
        changed.push("position");
        if requested_side.is_none() {
            if let Some(rotation) = rotation_for_moved_pin(sheet_box, x, y, pin.at.rotation) {
                pin.at.rotation = Some(rotation);
                changed.push("side");
            }
        }
    }
    // Checked against where the pin ends up, so `side` and `x`+`y` in one call
    // are judged together rather than against the position being replaced. The
    // edge still has to be a legal one for the pin's position even when the pin
    // is already on it, so the guard runs before the delta is taken.
    if let (Some(side), Some(rotation)) = (requested_side.as_deref(), requested_rotation) {
        requested.push("side");
        if let Err(e) =
            ensure_pin_is_on_sheet_edge(sheet_box, &sheet_name, side, pin.at.x, pin.at.y)
        {
            return Ok(e);
        }
        if pin.at.rotation != Some(rotation) {
            pin.at.rotation = Some(rotation);
            changed.push("side");
        }
    }

    // `new_name` may have just renamed it, so the read-back below has to look
    // for the name the pin carries now.
    let saved_name = pin.name.clone();

    if requested.is_empty() {
        return Ok(argument_refusal(
            "fields",
            "No fields to change — provide at least one of: new_name, pin_type, side, x+y",
        ));
    }

    // Nothing differs, so nothing is written: a commit here would reserialise
    // the sheet (#210) for a request that asked for the state already on disk.
    if !changed.is_empty() {
        if let Some(error) =
            commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "edit_sheet_pin")?
        {
            return Ok(error);
        }
    }

    // Reported off the saved pin rather than the in-memory one, for the same
    // reason as `add_sheet_pin`: the response has to describe the file.
    let saved = read_back_sheet_pin(&sch_path, &sheet_name, &saved_name)?;
    let summary = json!({
        "name": saved.name,
        "pin_type": saved.pin_type,
        "x": saved.at.x,
        "y": saved.at.y,
        "side": sheet_pin_side_for_rotation(saved.at.rotation)
    });

    Ok(CallToolResult::json(&json!({
        "edited_pin": pin_name,
        "sheet": sheet_name,
        "changed": !changed.is_empty(),
        "changed_fields": changed,
        "requested_fields": requested,
        "pin": summary
    })))
}

async fn handle_delete_sheet_pin(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let sheet_name = match require_str(args, "sheet_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pin_name = match require_str(args, "pin_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let before = read_consistent(&sch_path)?;
    let mut sch = cse::Schematic::load(&sch_path)?;
    let sheet = match sch.sheets.by_name_mut(&sheet_name) {
        Some(s) => s,
        None => return Ok(sheet_not_found("sheet_name", &sheet_name)),
    };
    let sheet_uuid = sheet.uuid.clone();

    if !sheet.remove_pin(&pin_name) {
        return Ok(argument_refusal(
            "pin_name",
            format!("Pin '{pin_name}' not found on sheet '{sheet_name}'"),
        ));
    }
    if let Some(error) =
        commit_edited_sheet_item(&sch_path, &before, &sch, &sheet_uuid, "delete_sheet_pin")?
    {
        return Ok(error);
    }

    Ok(CallToolResult::json(&json!({
        "deleted_pin": pin_name,
        "sheet": sheet_name
    })))
}

async fn handle_validate_sheet_pins(
    args: &Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let root_path = get_path(args, "schematic")?;

    if !root_path.exists() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&root_path),
            format!("Schematic '{}' not found", root_path.display()),
        ));
    }

    let mut issues = Vec::new();
    let mut visited = HashSet::new();
    collect_pin_mismatches(&root_path, 0, &mut visited, &mut issues)?;

    Ok(CallToolResult::json(&json!({
        "issue_count": issues.len(),
        "issues": issues
    })))
}

fn collect_pin_mismatches(
    path: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    issues: &mut Vec<Value>,
) -> anyhow::Result<()> {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if depth > MAX_HIERARCHY_DEPTH || !visited.insert(canon.clone()) {
        return Ok(());
    }

    let sch = match cse::Schematic::load(path) {
        Ok(s) => s,
        Err(_) => {
            visited.remove(&canon);
            return Ok(());
        }
    };
    let dir = parent_dir(path);

    for sheet in sch.sheets.iter() {
        let child_path = dir.join(sheet.file());
        // Check the parent geometry even if its child is unavailable. KiCad
        // relocates inconsistent pins on load and can silently join their nets.
        for pin in &sheet.pins {
            let (x, y) = pin.position();
            let side = sheet_pin_side_for_rotation(pin.at.rotation);
            let invalid = match side {
                Some(side) => {
                    ensure_pin_is_on_sheet_edge(SheetBox::of(sheet), sheet.name(), side, x, y)
                        .is_err()
                }
                None => true,
            };
            if invalid {
                let expected_edge = side.and_then(|side| SheetBox::of(sheet).edge(side));
                issues.push(json!({
                    "schematic": path.display().to_string(),
                    "sheet": sheet.name(),
                    "file": sheet.file(),
                    "pin": pin.name,
                    "kind": if side.is_some() { "pin_position_mismatch" } else { "invalid_pin_rotation" },
                    "stored_position": { "x": x, "y": y, "rotation": pin.at.rotation },
                    "expected_edge": expected_edge.map(|edge| json!({
                        "side": side,
                        "axis": edge.axis,
                        "coordinate": edge.coordinate,
                        "span_axis": edge.span_axis,
                        "span_start": edge.span_start,
                        "span_end": edge.span_end
                    })),
                    "error": "Stored sheet-pin position/rotation does not identify a valid point on its sheet edge; KiCad may relocate the pin and merge nets",
                    "recovery": "Choose the intended side and an on-edge position with edit_sheet_pin, then inspect the KiCad netlist before continuing; this validator does not repair pins"
                }));
            }
        }
        if !child_path.exists() {
            issues.push(json!({
                "sheet": sheet.name(),
                "file": sheet.file(),
                "error": "child file not found on disk"
            }));
            continue;
        }
        let child = cse::Schematic::load(&child_path)?;
        let label_names: HashSet<String> = child
            .hierarchical_labels
            .iter()
            .map(|l| l.text.clone())
            .collect();
        let pin_names: HashSet<String> = sheet.pins.iter().map(|p| p.name.clone()).collect();

        let labels_without_pins: Vec<&String> = label_names.difference(&pin_names).collect();
        let pins_without_labels: Vec<&String> = pin_names.difference(&label_names).collect();

        if !labels_without_pins.is_empty() || !pins_without_labels.is_empty() {
            issues.push(json!({
                "sheet": sheet.name(),
                "file": sheet.file(),
                "labels_without_pins": labels_without_pins,
                "pins_without_labels": pins_without_labels
            }));
        }

        collect_pin_mismatches(&child_path, depth + 1, visited, issues)?;
    }
    visited.remove(&canon);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;
    use crate::tools::{ServerConfig, ToolContext};
    use std::sync::Arc;
    use tempfile::TempDir;

    fn test_ctx() -> ToolContext {
        let config = ServerConfig {
            kicad_cli: "kicad-cli".into(),
            kicad_binary: "kicad".into(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        };
        ToolContext::new(config, Arc::new(crate::router::ToolRouter::new()))
    }

    fn blank_schematic(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        create_blank_schematic(&path).unwrap();
        path
    }

    #[tokio::test]
    async fn create_schematic_writes_root_uuid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fresh.kicad_sch");
        let ctx = test_ctx();

        let result = handle_create_schematic(&json!({ "path": path.display().to_string() }), &ctx)
            .await
            .unwrap();
        assert!(!result.is_error);

        let sch = cse::Schematic::load(&path).unwrap();
        assert!(
            sch.uuid.is_some(),
            "root (uuid ...) is required for KiCAD's netlister to resolve instance paths"
        );
    }

    #[tokio::test]
    async fn create_schematic_defaults_to_a4() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fresh.kicad_sch");
        handle_create_schematic(&json!({ "path": path.display().to_string() }), &test_ctx())
            .await
            .unwrap();
        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains("(paper \"A4\")"), "got {out}");
    }

    #[tokio::test]
    async fn create_schematic_honours_size_and_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.kicad_sch");
        let result = handle_create_schematic(
            &json!({ "path": path.display().to_string(), "size": "A3", "portrait": true }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text")
        };
        // The dimensions are reported swapped for portrait, matching
        // set_schematic_page.
        assert!(text.contains("\"width_mm\":297"), "got {text}");
        assert!(text.contains("\"height_mm\":420"), "got {text}");

        let out = std::fs::read_to_string(&path).unwrap();
        assert!(out.contains("(paper \"A3\" portrait)"), "got {out}");
        // The orientation token has to survive cse's normalising rewrite:
        // KiCad rejects a `(paper …)` it cannot parse.
        assert_eq!(
            cse::Schematic::load(&path).unwrap().paper.as_deref(),
            Some("A3")
        );
    }

    #[tokio::test]
    async fn create_schematic_refuses_an_unknown_size_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nope.kicad_sch");
        let result = handle_create_schematic(
            &json!({ "path": path.display().to_string(), "size": "A9" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert!(!path.exists(), "a rejected size must leave no file behind");
    }

    #[tokio::test]
    async fn add_hierarchical_sheet_creates_child_file_and_links_it() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();

        let args = json!({
            "schematic": root.display().to_string(),
            "sheet_file": "power.kicad_sch",
            "sheet_name": "Power Supply",
            "x": 20.0, "y": 20.0
        });
        let result = handle_add_hierarchical_sheet(&args, &ctx).await.unwrap();
        assert!(!result.is_error);

        assert!(tmp.path().join("power.kicad_sch").exists());
        let parent = cse::Schematic::load(&root).unwrap();
        assert_eq!(parent.sheets.len(), 1);
        assert_eq!(
            parent.sheets.by_name("Power Supply").unwrap().file(),
            "power.kicad_sch"
        );
        // Pages are stored under the default project name (the file stem) at
        // the parent's "/<root-uuid>" instance path.
        assert_eq!(
            parent.sheets.by_name("Power Supply").unwrap().page("root"),
            Some("2")
        );
        let source = std::fs::read_to_string(&root).unwrap();
        let tree = parse_sexp(&source).unwrap();
        let root_instance = tree
            .find("sheet_instances")
            .and_then(|instances| instances.find("path"))
            .expect("a hierarchical root needs its canonical page-1 instance");
        assert_eq!(
            root_instance.get(1).and_then(|value| value.as_str()),
            Some("/")
        );
        assert_eq!(
            root_instance
                .find("page")
                .and_then(|page| page.get(1))
                .and_then(|value| value.as_str()),
            Some("1")
        );
        assert_eq!(tree.find_str("embedded_fonts"), Some("no"));
    }

    #[test]
    fn hierarchy_root_footer_is_idempotent() {
        let source = crate::tools::blank_schematic_template();
        let once = ensure_hierarchy_root_footer(&source).unwrap();
        let twice = ensure_hierarchy_root_footer(&once).unwrap();

        assert_eq!(twice, once, "existing footer records must be preserved");
        assert_eq!(once.matches("(sheet_instances").count(), 1);
        assert_eq!(once.matches("(embedded_fonts no)").count(), 1);
    }

    fn result_json(result: &CallToolResult) -> Value {
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        serde_json::from_str(&text).unwrap()
    }

    async fn sheet_at(tmp: &TempDir, ctx: &ToolContext, x: f64, y: f64) -> PathBuf {
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let args = json!({
            "schematic": root.display().to_string(),
            "sheet_file": "power.kicad_sch",
            "sheet_name": "Power",
            "x": x, "y": y
        });
        handle_add_hierarchical_sheet(&args, ctx).await.unwrap();
        root
    }

    #[tokio::test]
    async fn edit_sheet_accepts_the_position_the_sheet_already_has() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
        let before = std::fs::read_to_string(&root).unwrap();

        let args = json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power",
            "x": 20.0, "y": 20.0
        });
        let result = handle_edit_sheet(&args, &ctx).await.unwrap();

        assert!(!result.is_error, "an idempotent edit is not an error");
        let body = result_json(&result);
        assert_eq!(body["changed"], json!(false));
        assert_eq!(body["changed_fields"], json!([]));
        assert_eq!(body["requested_fields"], json!(["position"]));
        assert_eq!(
            std::fs::read_to_string(&root).unwrap(),
            before,
            "a no-op edit leaves the file alone"
        );
    }

    #[tokio::test]
    async fn direct_sheet_handlers_refuse_non_positive_sizes_without_writing() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
        let before = std::fs::read_to_string(&root).unwrap();

        let edited = handle_edit_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "sheet_name": "Power",
                "width": 80.0,
                "height": -20.0
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(edited.is_error);
        let body = result_json(&edited);
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "height");
        assert_eq!(std::fs::read_to_string(&root).unwrap(), before);

        let child = tmp.path().join("invalid-size.kicad_sch");
        let added = handle_add_hierarchical_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "sheet_file": "invalid-size.kicad_sch",
                "width": 0.0,
                "height": 50.0
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(added.is_error);
        let body = result_json(&added);
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "width");
        assert_eq!(std::fs::read_to_string(&root).unwrap(), before);
        assert!(!child.exists());
    }

    /// `tests/fixtures/sheet_fields_kicad10`: one sheet file placed four
    /// times, as KiCad's multichannel pattern places it. `CH1` hides its file
    /// field, `CH2` both fields, `CH3` and `CH4` hide none. Copied beside no
    /// project file.
    fn fields_fixture(tmp: &TempDir) -> (PathBuf, String) {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sheet_fields_kicad10");
        for name in ["sheet_fields.kicad_sch", "channel.kicad_sch"] {
            std::fs::copy(dir.join(name), tmp.path().join(name)).unwrap();
        }
        let root = tmp.path().join("sheet_fields.kicad_sch");
        let text = std::fs::read_to_string(&root).unwrap();
        (root, text)
    }

    /// The lines KiCad writes for a field it hides, between its `(at …)` and
    /// its `(show_name …)`.
    const HIDDEN_FILE_FIELD: &str = "(at 150 55.635 0)\n\t\t\t(hide yes)\n\t\t\t(show_name no)";

    /// The text of each `(sheet …)` block of a root sheet, with the file's
    /// head first and the tail on the last.
    fn blocks(text: &str) -> Vec<&str> {
        text.split("\n\t(sheet\n").collect()
    }

    /// The sheet named `sheet`'s block of `after`, once every other block of it
    /// is found to be as it was in `before`. `edit_sheet` writes back the one
    /// sheet it edits, so that block alone may differ.
    fn only_block_changed<'a>(before: &str, after: &'a str, sheet: &str) -> &'a str {
        let marker = format!("(property \"Sheetname\" \"{sheet}\"");
        let (before, after_blocks) = (blocks(before), blocks(after));
        assert_eq!(before.len(), after_blocks.len());
        let mut edited = None;
        for (was, now) in before.iter().zip(&after_blocks) {
            if now.contains(&marker) {
                edited = Some(*now);
            } else {
                assert_eq!(was, now, "a block other than {sheet}'s changed");
            }
        }
        edited.expect("the edited sheet is still in the file")
    }

    async fn edit_fields(root: &Path, sheet: &str, extra: Value) -> CallToolResult {
        let mut args = json!({
            "schematic": root.display().to_string(),
            "sheet_name": sheet,
        });
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        handle_edit_sheet(&args, &test_ctx()).await.unwrap()
    }

    #[tokio::test]
    async fn edit_sheet_hides_a_field_and_no_other_sheet_changes() {
        let tmp = TempDir::new().unwrap();
        let (root, fixture) = fields_fixture(&tmp);

        let result = edit_fields(&root, "CH3", json!({ "hide_file": true })).await;

        assert!(!result.is_error, "{:?}", result_json(&result));
        let body = result_json(&result);
        assert_eq!(body["changed"], json!(true));
        assert_eq!(body["changed_fields"], json!(["hide_file"]));
        assert_eq!(body["requested_fields"], json!(["hide_file"]));
        assert_eq!(body["sheet"]["hide_file"], json!(true));
        assert_eq!(body["sheet"]["hide_name"], json!(false));
        let saved = std::fs::read_to_string(&root).unwrap();
        let edited = only_block_changed(&fixture, &saved, "CH3");
        assert!(edited.contains(HIDDEN_FILE_FIELD), "{edited}");
        assert_eq!(edited.matches("(hide yes)").count(), 1, "{edited}");
    }

    #[tokio::test]
    async fn edit_sheet_shows_a_hidden_field() {
        let tmp = TempDir::new().unwrap();
        let (root, fixture) = fields_fixture(&tmp);

        let result = edit_fields(
            &root,
            "CH2",
            json!({ "hide_name": false, "hide_file": false }),
        )
        .await;

        assert!(!result.is_error, "{:?}", result_json(&result));
        let body = result_json(&result);
        assert_eq!(body["changed_fields"], json!(["hide_name", "hide_file"]));
        assert_eq!(body["sheet"]["hide_name"], json!(false));
        assert_eq!(body["sheet"]["hide_file"], json!(false));
        let saved = std::fs::read_to_string(&root).unwrap();
        let edited = only_block_changed(&fixture, &saved, "CH2");
        assert!(!edited.contains("hide"), "{edited}");
    }

    #[tokio::test]
    async fn edit_sheet_leaves_the_placements_that_share_a_file_as_they_are() {
        let tmp = TempDir::new().unwrap();
        let (root, fixture) = fields_fixture(&tmp);

        let result = edit_fields(
            &root,
            "CH4",
            json!({ "hide_name": true, "hide_file": true }),
        )
        .await;

        let body = result_json(&result);
        assert_eq!(body["sheet"]["hide_name"], json!(true));
        assert_eq!(body["sheet"]["hide_file"], json!(true));
        let saved = cse::Schematic::load(&root).unwrap();
        let hidden = |name: &str| {
            let sheet = saved.sheets.by_name(name).unwrap();
            (
                sheet.property_hidden("Sheetname").unwrap(),
                sheet.property_hidden("Sheetfile").unwrap(),
            )
        };
        assert_eq!(hidden("CH1"), (false, true));
        assert_eq!(hidden("CH2"), (true, true));
        assert_eq!(hidden("CH3"), (false, false));
        assert_eq!(hidden("CH4"), (true, true));
        // The other placements, read as bytes rather than through the flag.
        only_block_changed(&fixture, &std::fs::read_to_string(&root).unwrap(), "CH4");
    }

    /// Through the served dispatch: the arguments as the schema declares them,
    /// and an explicit `null`, which the schema check refuses before the
    /// handler runs.
    #[tokio::test]
    async fn served_edit_sheet_hides_a_field_and_refuses_a_null() {
        let tmp = TempDir::new().unwrap();
        let (root, fixture) = fields_fixture(&tmp);
        let call = |extra: Value| {
            let mut args = json!({ "schematic": root.display().to_string(), "sheet_name": "CH3" });
            for (key, value) in extra.as_object().unwrap() {
                args[key] = value.clone();
            }
            super::instance_path_lifecycle_tests::served("edit_sheet", args)
        };

        let (refused, body) = call(json!({ "hide_file": null })).await;
        assert!(refused, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(std::fs::read_to_string(&root).unwrap(), fixture);

        let (refused, body) = call(json!({ "hide_file": true })).await;
        assert!(!refused, "{body}");
        assert_eq!(body["changed_fields"], json!(["hide_file"]));
        assert_eq!(body["sheet"]["hide_file"], json!(true));
        let saved = std::fs::read_to_string(&root).unwrap();
        assert!(only_block_changed(&fixture, &saved, "CH3").contains(HIDDEN_FILE_FIELD));
    }

    #[tokio::test]
    async fn edit_sheet_restating_a_field_visibility_writes_nothing() {
        let tmp = TempDir::new().unwrap();
        let (root, fixture) = fields_fixture(&tmp);

        let hidden = edit_fields(&root, "CH1", json!({ "hide_file": true })).await;
        let shown = edit_fields(&root, "CH1", json!({ "hide_name": false })).await;

        for result in [&hidden, &shown] {
            assert!(!result.is_error);
            let body = result_json(result);
            assert_eq!(body["changed"], json!(false));
            assert_eq!(body["changed_fields"], json!([]));
        }
        assert_eq!(
            result_json(&hidden)["requested_fields"],
            json!(["hide_file"])
        );
        assert_eq!(
            result_json(&shown)["requested_fields"],
            json!(["hide_name"])
        );
        assert_eq!(std::fs::read_to_string(&root).unwrap(), fixture);
    }

    #[tokio::test]
    async fn edit_sheet_refuses_a_visibility_that_is_not_a_boolean() {
        let tmp = TempDir::new().unwrap();
        let (root, fixture) = fields_fixture(&tmp);

        for (field, value) in [("hide_name", json!("yes")), ("hide_file", json!(1))] {
            let result = edit_fields(&root, "CH3", json!({ field: value })).await;
            assert!(result.is_error);
            let body = result_json(&result);
            assert_eq!(body["error"]["kind"], "invalid_argument");
            assert_eq!(body["error"]["field"], field);
        }
        assert_eq!(std::fs::read_to_string(&root).unwrap(), fixture);
    }

    /// KiCad never writes a sheet without its `Sheetfile` field, so this sheet
    /// is the fixture's with that one property cut out.
    #[tokio::test]
    async fn edit_sheet_refuses_to_hide_a_field_the_sheet_lacks() {
        let tmp = TempDir::new().unwrap();
        let (root, fixture) = fields_fixture(&tmp);
        let start = fixture.find("\t\t(property \"Sheetfile\"").unwrap();
        let end = start + fixture[start..].find("\t\t(instances").unwrap();
        let cut = format!("{}{}", &fixture[..start], &fixture[end..]);
        std::fs::write(&root, &cut).unwrap();

        // The first sheet left without its file field is `CH3`.
        let result = edit_fields(&root, "CH3", json!({ "hide_file": true })).await;

        assert!(result.is_error);
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert_eq!(body["error"]["path"], root.display().to_string(), "{body}");
        assert_eq!(body["message"], "Sheet 'CH3' has no Sheetfile field");
        assert_eq!(std::fs::read_to_string(&root).unwrap(), cut);
    }

    #[tokio::test]
    async fn edit_sheet_reports_only_the_fields_that_differ() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;

        // Position is restated, the name is genuinely new.
        let args = json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power",
            "new_name": "Power Supply",
            "x": 20.0, "y": 20.0
        });
        let result = handle_edit_sheet(&args, &ctx).await.unwrap();

        assert!(!result.is_error);
        let body = result_json(&result);
        assert_eq!(body["changed"], json!(true));
        assert_eq!(body["changed_fields"], json!(["name"]));
        assert_eq!(body["requested_fields"], json!(["name", "position"]));
    }

    #[tokio::test]
    async fn move_sheet_accepts_the_position_the_sheet_already_has() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;

        let args = json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power",
            "x": 20.0, "y": 20.0
        });
        let result = handle_move_sheet(&args, &ctx).await.unwrap();

        assert!(!result.is_error, "an idempotent move is not an error");
        assert_eq!(result_json(&result)["changed"], json!(false));
    }

    #[tokio::test]
    async fn edit_sheet_is_idempotent_on_a_sheet_konnect_already_wrote() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
        let move_it = json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power",
            "x": 30.0, "y": 30.0
        });

        // The first edit rewrites the sheet in Copperpour's own serialisation, so
        // the block round-trips byte-for-byte from here on. That is the state
        // in which the reported error appeared.
        let first = handle_edit_sheet(&move_it, &ctx).await.unwrap();
        assert!(!first.is_error);
        assert_eq!(result_json(&first)["changed"], json!(true));
        let settled = std::fs::read_to_string(&root).unwrap();

        let second = handle_edit_sheet(&move_it, &ctx).await.unwrap();

        assert!(
            !second.is_error,
            "re-asserting the current position must not error"
        );
        assert_eq!(result_json(&second)["changed"], json!(false));
        assert_eq!(std::fs::read_to_string(&root).unwrap(), settled);
    }

    #[tokio::test]
    async fn edit_sheet_pin_accepts_the_position_the_pin_already_has() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;
        let add = json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power",
            "pin_name": "VCC",
            "pin_type": "input",
            "x": 20.0, "y": 25.0
        });
        handle_add_sheet_pin(&add, &ctx).await.unwrap();

        let restate = json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power",
            "pin_name": "VCC",
            "x": 20.0, "y": 25.0
        });
        handle_edit_sheet_pin(&restate, &ctx).await.unwrap();
        let result = handle_edit_sheet_pin(&restate, &ctx).await.unwrap();

        // This handler does no field pre-comparison; it reaches the command
        // layer with an identical block and relies on the no-op being legal.
        assert!(
            !result.is_error,
            "the relaxed command layer covers callers that do not pre-compare"
        );
    }

    #[tokio::test]
    async fn edit_sheet_still_rejects_a_call_with_no_fields() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_at(&tmp, &ctx, 20.0, 20.0).await;

        let args = json!({
            "schematic": root.display().to_string(),
            "sheet_name": "Power"
        });
        let result = handle_edit_sheet(&args, &ctx).await.unwrap();

        assert!(result.is_error, "asking for nothing is still an error");
    }

    #[tokio::test]
    async fn add_hierarchical_sheet_rejects_duplicate_name() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();

        let args = json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" });
        handle_add_hierarchical_sheet(&args, &ctx).await.unwrap();

        let args2 = json!({ "schematic": root.display().to_string(), "sheet_file": "b.kicad_sch", "sheet_name": "A" });
        let result = handle_add_hierarchical_sheet(&args2, &ctx).await.unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn second_sheet_gets_next_free_page() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();

        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "b.kicad_sch", "sheet_name": "B" }),
            &ctx,
        )
        .await
        .unwrap();

        let parent = cse::Schematic::load(&root).unwrap();
        assert_eq!(parent.sheets.by_name("A").unwrap().page("root"), Some("2"));
        assert_eq!(parent.sheets.by_name("B").unwrap().page("root"), Some("3"));
    }

    #[tokio::test]
    async fn edit_sheet_renames_and_resizes() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "new_name": "Renamed", "width": 100.0, "height": 60.0 }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let parent = cse::Schematic::load(&root).unwrap();
        assert!(parent.sheets.by_name("A").is_none());
        let renamed = parent.sheets.by_name("Renamed").unwrap();
        assert_eq!(renamed.width, 100.0);
        assert_eq!(renamed.height, 60.0);
    }

    #[tokio::test]
    async fn edit_sheet_with_no_fields_errors() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn move_sheet_updates_position_only() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A", "x": 10.0, "y": 10.0 }),
            &ctx,
        )
        .await
        .unwrap();

        handle_move_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "x": 99.0, "y": 88.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        assert_eq!(sheet.position(), (99.0, 88.0));
    }

    #[tokio::test]
    async fn delete_sheet_removes_reference_but_keeps_child_file() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_delete_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let parent = cse::Schematic::load(&root).unwrap();
        assert!(parent.sheets.is_empty());
        assert!(tmp.path().join("a.kicad_sch").exists());
    }

    #[tokio::test]
    async fn delete_sheet_not_found_errors() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        let result = handle_delete_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "Nope" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn duplicate_sheet_copies_file_independently() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "amp.kicad_sch", "sheet_name": "Amp1", "x": 10.0, "y": 10.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_duplicate_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "source_sheet_name": "Amp1",
                "new_sheet_name": "Amp2",
                "new_file": "amp2.kicad_sch"
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);
        assert!(tmp.path().join("amp2.kicad_sch").exists());

        let parent = cse::Schematic::load(&root).unwrap();
        assert_eq!(parent.sheets.len(), 2);
        let amp2 = parent.sheets.by_name("Amp2").unwrap();
        assert_eq!(amp2.file(), "amp2.kicad_sch");
        assert_eq!(amp2.position(), (30.0, 30.0)); // offset from source (10,10)

        // Independent files: the two schematics have different internal UUIDs.
        let sch1 = cse::Schematic::load(tmp.path().join("amp.kicad_sch")).unwrap();
        let sch2 = cse::Schematic::load(tmp.path().join("amp2.kicad_sch")).unwrap();
        assert_ne!(sch1.uuid, sch2.uuid);
    }

    fn declared_uuids(source: &str) -> HashSet<String> {
        const DECLARATION: &str = "(uuid \"";
        let mut found = HashSet::new();
        let mut rest = source;
        while let Some(at) = rest.find(DECLARATION) {
            let body = &rest[at + DECLARATION.len()..];
            let Some(end) = body.find('"') else { break };
            found.insert(body[..end].to_owned());
            rest = &body[end + 1..];
        }
        found
    }

    #[test]
    fn regenerating_uuids_replaces_declarations_and_the_paths_that_name_them() {
        let source = r#"(kicad_sch
  (symbol (lib_id "Device:R") (uuid "sym-a")
    (instances (project "demo" (path "/root-a/sym-a" (reference "R1"))))
  )
  (text "see sym-a in the notes" (uuid "text-a"))
  (sheet_instances (path "/root-a" (page "2")))
)
"#;

        let out = regenerate_item_uuids(source);

        let before = declared_uuids(source);
        let after = declared_uuids(&out);
        assert_eq!(before.len(), 2, "fixture declares two UUIDs");
        assert_eq!(after.len(), 2, "the copy declares two UUIDs");
        assert!(
            before.is_disjoint(&after),
            "every declaration must change: {before:?} vs {after:?}"
        );

        // The instance path naming the renamed symbol follows it.
        let new_symbol = out
            .split_once("(uuid \"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(id, _)| id.to_owned())
            .expect("symbol uuid present");
        assert!(
            out.contains(&format!("(path \"/root-a/{new_symbol}\"")),
            "the path must follow the renamed item:\n{out}"
        );

        // Strings that are not declared UUIDs are left alone — including a
        // sentence that merely contains one, and "root-a", which is a path
        // segment but was never declared here.
        assert!(out.contains("(project \"demo\""), "{out}");
        assert!(out.contains("(reference \"R1\")"), "{out}");
        assert!(out.contains("(lib_id \"Device:R\")"), "{out}");
        assert!(
            out.contains("\"see sym-a in the notes\""),
            "text content must survive verbatim:\n{out}"
        );
        assert!(out.contains("(path \"/root-a\" (page \"2\"))"), "{out}");
    }

    #[test]
    fn regenerating_uuids_leaves_a_document_without_any_alone() {
        let source = "(kicad_sch\n  (lib_symbols)\n)\n";
        assert_eq!(regenerate_item_uuids(source), source);
    }

    /// The scan walks every quoted string in the file, so an escaped quote
    /// inside text content must not shift it out of step — a bug there
    /// corrupts the whole document, not just the annotation.
    #[test]
    fn regenerating_uuids_survives_escaped_quotes_in_text() {
        let source = r#"(kicad_sch
  (text "a \"b\" c" (uuid "text-a"))
  (generator "konnect")
)
"#;

        let out = regenerate_item_uuids(source);

        assert!(
            out.contains("(generator \"konnect\")"),
            "a later string was corrupted by the escape:\n{out}"
        );
        assert!(out.contains(r#""a \"b\" c""#), "{out}");
        assert!(!out.contains("text-a"), "{out}");
    }

    /// The report: `add_schematic_text` then `duplicate_sheet` leaves both
    /// sheets carrying the same text UUID.
    #[tokio::test]
    async fn duplicate_sheet_gives_the_copy_its_own_item_uuids() {
        const SOURCE_TEXT_UUID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "sheet_file": "amp.kicad_sch",
                "sheet_name": "Amp1",
                "x": 10.0, "y": 10.0
            }),
            &ctx,
        )
        .await
        .unwrap();

        // An annotation in the child, shaped as add_schematic_text writes one.
        let child = tmp.path().join("amp.kicad_sch");
        let content = std::fs::read_to_string(&child).unwrap();
        let cut = content.rfind(')').unwrap();
        let block = format!(
            "\n  (text \"NOTE\"\n    (at 10 10 0)\n    \
             (effects (font (size 1.27 1.27)) (justify left bottom))\n    \
             (uuid \"{SOURCE_TEXT_UUID}\")\n  )\n"
        );
        std::fs::write(
            &child,
            format!("{}{}{}", &content[..cut], block, &content[cut..]),
        )
        .unwrap();

        let result = handle_duplicate_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "source_sheet_name": "Amp1",
                "new_sheet_name": "Amp2",
                "new_file": "amp2.kicad_sch"
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let source_ids = declared_uuids(&std::fs::read_to_string(&child).unwrap());
        let copy_ids =
            declared_uuids(&std::fs::read_to_string(tmp.path().join("amp2.kicad_sch")).unwrap());

        assert!(
            source_ids.contains(SOURCE_TEXT_UUID),
            "the source keeps its own annotation"
        );
        assert!(
            !copy_ids.contains(SOURCE_TEXT_UUID),
            "the copy kept the source's text UUID"
        );
        assert!(
            source_ids.is_disjoint(&copy_ids),
            "no UUID may be shared between a sheet and its copy:\n{source_ids:?}\n{copy_ids:?}"
        );
        assert_eq!(
            source_ids.len(),
            copy_ids.len(),
            "same items, new identities"
        );
    }

    #[tokio::test]
    async fn duplicate_sheet_refuses_to_overwrite_existing_file() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
        // A second, unrelated sheet already occupies "b.kicad_sch".
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "b.kicad_sch", "sheet_name": "B" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_duplicate_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "source_sheet_name": "A",
                "new_sheet_name": "A-copy",
                "new_file": "b.kicad_sch"
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn get_sheet_hierarchy_returns_nested_tree() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "mid.kicad_sch", "sheet_name": "Mid" }),
            &ctx,
        )
        .await
        .unwrap();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": tmp.path().join("mid.kicad_sch").display().to_string(), "sheet_file": "leaf.kicad_sch", "sheet_name": "Leaf" }),
            &ctx,
        )
        .await
        .unwrap();

        let result =
            handle_get_sheet_hierarchy(&json!({ "schematic": root.display().to_string() }), &ctx)
                .await
                .unwrap();
        assert!(!result.is_error);

        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let tree: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(tree["children"][0]["name"], "Mid");
        assert_eq!(tree["children"][0]["children"][0]["name"], "Leaf");
    }

    #[tokio::test]
    async fn get_sheet_hierarchy_reports_missing_child_file() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "gone.kicad_sch", "sheet_name": "Gone" }),
            &ctx,
        )
        .await
        .unwrap();
        std::fs::remove_file(tmp.path().join("gone.kicad_sch")).unwrap();

        let result =
            handle_get_sheet_hierarchy(&json!({ "schematic": root.display().to_string() }), &ctx)
                .await
                .unwrap();
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let tree: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(tree["children"][0]["error"], "child file not found on disk");
    }

    #[tokio::test]
    async fn renumber_sheet_pages_closes_gap_after_delete() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        for (file, name) in [
            ("a.kicad_sch", "A"),
            ("b.kicad_sch", "B"),
            ("c.kicad_sch", "C"),
        ] {
            handle_add_hierarchical_sheet(
                &json!({ "schematic": root.display().to_string(), "sheet_file": file, "sheet_name": name }),
                &ctx,
            )
            .await
            .unwrap();
        }
        // A=2, B=3, C=4. Delete B, leaving a gap at page 3.
        handle_delete_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "B" }),
            &ctx,
        )
        .await
        .unwrap();

        let result =
            handle_renumber_sheet_pages(&json!({ "schematic": root.display().to_string() }), &ctx)
                .await
                .unwrap();
        assert!(!result.is_error);

        let parent = cse::Schematic::load(&root).unwrap();
        assert_eq!(parent.sheets.by_name("A").unwrap().page("root"), Some("2"));
        assert_eq!(parent.sheets.by_name("C").unwrap().page("root"), Some("3"));
    }

    /// The eeschema-saved nested fixture in a directory of its own: the root
    /// places `bank.kicad_sch` as `north` and `south`, and that file places
    /// `cell.kicad_sch` as `east` and `west`; see its README for the pages.
    fn nested_hierarchy_copy() -> TempDir {
        let tmp = TempDir::new().unwrap();
        for (name, content) in [
            (
                "nested_pages.kicad_pro",
                include_str!(
                    "../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_pro"
                ),
            ),
            (
                "nested_pages.kicad_sch",
                include_str!(
                    "../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
                ),
            ),
            (
                "bank.kicad_sch",
                include_str!("../../tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"),
            ),
            (
                "cell.kicad_sch",
                include_str!("../../tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"),
            ),
        ] {
            std::fs::write(tmp.path().join(name), content).unwrap();
        }
        tmp
    }

    #[tokio::test]
    async fn renumber_sheet_pages_gives_each_placement_of_a_reused_sheet_its_own_page() {
        let tmp = nested_hierarchy_copy();
        let root = tmp.path().join("nested_pages.kicad_sch");
        let bank = tmp.path().join("bank.kicad_sch");
        let cell = tmp.path().join("cell.kicad_sch");
        let symbol_records = |path: &Path| -> Vec<Vec<(String, String)>> {
            cse::Schematic::load(path)
                .unwrap()
                .symbols
                .iter()
                .map(|symbol| symbol.instance_paths())
                .collect()
        };
        let bank_symbols_before = symbol_records(&bank);
        let cell_before = std::fs::read_to_string(&cell).unwrap();
        let ctx = test_ctx();

        let result =
            handle_renumber_sheet_pages(&json!({ "schematic": root.display().to_string() }), &ctx)
                .await
                .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        let body = result_json(&result);
        assert_eq!(body["renumbered_count"], 6, "{body}");

        // Depth-first in file order: north is first in the root's file and
        // east first in bank's, so eeschema's 10, 12, 11, 2, 3, 4 become 2..7,
        // each placement of bank numbering its two sheets again.
        let root_path = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c";
        let north = format!("{root_path}/8cca053b-d9dc-44e3-a2d7-e24a663aa548");
        let south = format!("{root_path}/ed5b7508-65bd-450d-b053-99de75ca07ff");
        let east = "380650f1-fcab-4acf-8bbe-d7c7771fd834";
        let west = "69a89bb1-464e-4f4e-948b-24cc8540975b";
        let pages: Vec<(String, String, String, String)> = body["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|page| {
                let field = |name: &str| page[name].as_str().unwrap().to_owned();
                (
                    field("sheet_name"),
                    field("file"),
                    field("path"),
                    field("page"),
                )
            })
            .collect();
        let entry = |name: &str, file: &str, path: String, page: &str| {
            (name.to_owned(), file.to_owned(), path, page.to_owned())
        };
        assert_eq!(
            pages,
            [
                entry("north", "bank.kicad_sch", north.clone(), "2"),
                entry("east", "cell.kicad_sch", format!("{north}/{east}"), "3"),
                entry("west", "cell.kicad_sch", format!("{north}/{west}"), "4"),
                entry("south", "bank.kicad_sch", south.clone(), "5"),
                entry("east", "cell.kicad_sch", format!("{south}/{east}"), "6"),
                entry("west", "cell.kicad_sch", format!("{south}/{west}"), "7"),
            ]
        );

        let saved_root = cse::Schematic::load(&root).unwrap();
        let page_at = |sheets: &cse::Schematic, name: &str, path: &str| {
            sheets
                .sheets
                .by_name(name)
                .unwrap()
                .page_at("nested_pages", path)
                .map(str::to_owned)
        };
        assert_eq!(
            page_at(&saved_root, "north", root_path).as_deref(),
            Some("2")
        );
        assert_eq!(
            page_at(&saved_root, "south", root_path).as_deref(),
            Some("5")
        );
        let saved_bank = cse::Schematic::load(&bank).unwrap();
        assert_eq!(page_at(&saved_bank, "east", &north).as_deref(), Some("3"));
        assert_eq!(page_at(&saved_bank, "east", &south).as_deref(), Some("6"));
        assert_eq!(page_at(&saved_bank, "west", &north).as_deref(), Some("4"));
        assert_eq!(page_at(&saved_bank, "west", &south).as_deref(), Some("7"));
        for name in ["east", "west"] {
            assert_eq!(
                saved_bank.sheets.by_name(name).unwrap().instances.len(),
                2,
                "one record per placement of bank, nothing else"
            );
        }
        // Only the pages moved: the symbols' records are as eeschema wrote
        // them, and cell.kicad_sch, which places no sheet, is untouched.
        assert_eq!(symbol_records(&bank), bank_symbols_before);
        assert_eq!(std::fs::read_to_string(&cell).unwrap(), cell_before);

        // Numbered already, so a second call reports the pages and writes nothing.
        let root_after = std::fs::read_to_string(&root).unwrap();
        let bank_after = std::fs::read_to_string(&bank).unwrap();
        let again =
            handle_renumber_sheet_pages(&json!({ "schematic": root.display().to_string() }), &ctx)
                .await
                .unwrap();
        assert!(!again.is_error, "{:?}", again.content);
        assert_eq!(result_json(&again)["renumbered_count"], 6);
        assert_eq!(std::fs::read_to_string(&root).unwrap(), root_after);
        assert_eq!(std::fs::read_to_string(&bank).unwrap(), bank_after);
    }

    #[tokio::test]
    async fn renumber_sheet_pages_judges_each_record_by_its_path() {
        let tmp = nested_hierarchy_copy();
        let root = tmp.path().join("nested_pages.kicad_sch");
        let bank = tmp.path().join("bank.kicad_sch");
        // east's two records swapped in eeschema's text, so south's page 3 is
        // listed before north's 12. The walk gives north's instance page 3: a
        // reader of the first record would take it as numbered already and
        // leave north at 12.
        let north_record = "\t\t\t\t(path \"/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548\"\n\t\t\t\t\t(page \"12\")\n\t\t\t\t)\n";
        let south_record = "\t\t\t\t(path \"/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff\"\n\t\t\t\t\t(page \"3\")\n\t\t\t\t)\n";
        let saved = std::fs::read_to_string(&bank).unwrap();
        let pair = format!("{north_record}{south_record}");
        assert_eq!(saved.matches(&pair).count(), 1, "east's two records");
        std::fs::write(
            &bank,
            saved.replacen(&pair, &format!("{south_record}{north_record}"), 1),
        )
        .unwrap();
        let north = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/8cca053b-d9dc-44e3-a2d7-e24a663aa548";
        let south = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c/ed5b7508-65bd-450d-b053-99de75ca07ff";
        let east = cse::Schematic::load(&bank).unwrap();
        let east = east.sheets.by_name("east").unwrap();
        assert_eq!(east.page("nested_pages"), Some("3"), "south's record first");
        assert_eq!(east.page_at("nested_pages", north), Some("12"));

        let result = handle_renumber_sheet_pages(
            &json!({ "schematic": root.display().to_string() }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let saved = cse::Schematic::load(&bank).unwrap();
        let east = saved.sheets.by_name("east").unwrap();
        assert_eq!(east.page_at("nested_pages", north), Some("3"));
        assert_eq!(east.page_at("nested_pages", south), Some("6"));
        assert_eq!(east.instances.len(), 2);
    }

    #[tokio::test]
    async fn linking_existing_file_with_symbols_patches_instance_paths() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let child_path = tmp.path().join("reused.kicad_sch");
        create_blank_schematic(&child_path).unwrap();

        // Put a symbol in the child file before it's ever linked.
        {
            let mut child = cse::Schematic::load(&child_path).unwrap();
            let mut sym = cse::Symbol::new("Device:R", 10.0, 10.0);
            sym.set_reference("R1");
            child.add_symbol(sym);
            child.overwrite().unwrap();
        }

        let ctx = test_ctx();
        let result = handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "reused.kicad_sch", "sheet_name": "Reused" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let child = cse::Schematic::load(&child_path).unwrap();
        let sym = child.symbols.by_reference("R1").unwrap();
        // eeschema path format: "/<root-uuid>/<sheet-symbol-uuid>", keyed
        // under the default project name (the parent file's stem).
        let parent = cse::Schematic::load(&root).unwrap();
        let hier_path = format!(
            "/{}/{}",
            parent.uuid.as_deref().expect("root uuid must exist"),
            parent.sheets.by_name("Reused").unwrap().uuid
        );
        assert!(sym.has_instance_path("root", &hier_path));
    }

    // ─── PR-B: sheet pin lifecycle ─────────────────────────────────────────

    fn add_label(sch_path: &Path, text: &str, shape: &str, x: f64, y: f64) {
        let mut sch = cse::Schematic::load(sch_path).unwrap();
        sch.add_hierarchical_label(text, shape, x, y);
        sch.overwrite().unwrap();
    }

    #[tokio::test]
    async fn import_sheet_pins_creates_matching_pins_from_labels() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
        let child_path = tmp.path().join("power.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        add_label(&child_path, "GND", "passive", 5.0, 10.0);

        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("Power").unwrap();
        assert_eq!(sheet.pins.len(), 2);
        assert_eq!(sheet.pin_by_name("VIN").unwrap().pin_type, "input");
        assert_eq!(sheet.pin_by_name("GND").unwrap().pin_type, "passive");
    }

    #[tokio::test]
    async fn import_sheet_pins_skips_already_imported_names() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
        let child_path = tmp.path().join("power.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);

        handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let parent = cse::Schematic::load(&root).unwrap();
        assert_eq!(parent.sheets.by_name("Power").unwrap().pins.len(), 1); // not duplicated
    }

    #[tokio::test]
    async fn add_sheet_pin_writes_a_rotation_kicad_can_load() {
        // Regression for #303: the pin used to be written as `(at x y)` with no
        // rotation, and KiCAD then refused to load the whole schematic.
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "TESTNET", "pin_type": "input", "x": 100.0, "y": 105.0 }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let written = std::fs::read_to_string(&root).unwrap();
        assert!(
            written.contains("(at 100 105 0)"),
            "sheet pin must be written with a rotation, got: {}",
            written
                .lines()
                .skip_while(|l| !l.contains("(pin \"TESTNET\""))
                .take(3)
                .collect::<Vec<_>>()
                .join("\n")
        );

        // And it must survive a reload through the same parser.
        let parent = cse::Schematic::load(&root).unwrap();
        let pin_rotation = parent.sheets.by_name("A").unwrap().pins[0].at.rotation;
        assert_eq!(pin_rotation, Some(0.0));
    }

    #[tokio::test]
    async fn add_sheet_pin_rejects_duplicate_name() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

        let args = json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 });
        let result = handle_add_sheet_pin(&args, &ctx).await.unwrap();
        assert!(!result.is_error);

        let result2 = handle_add_sheet_pin(&args, &ctx).await.unwrap();
        assert!(result2.is_error);
    }

    // ─── sheet pin sides ───────────────────────────────────────────────────
    //
    // The default sheet `handle_add_hierarchical_sheet` writes is 80 × 50 at
    // (50, 50), so its edges are x = 50 (left), x = 130 (right), y = 50 (top)
    // and y = 100 (bottom).

    /// A sheet with the default box, plus the paths to work on it.
    async fn sheet_for_pins(tmp: &TempDir, ctx: &ToolContext) -> PathBuf {
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            ctx,
        )
        .await
        .unwrap();
        root
    }

    fn pin_rotation(root: &Path, pin_name: &str) -> Option<f64> {
        cse::Schematic::load(root)
            .unwrap()
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name(pin_name)
            .unwrap()
            .at
            .rotation
    }

    #[tokio::test]
    async fn add_sheet_pin_writes_the_rotation_each_side_selects() {
        // KiCad reads a sheet pin's edge from its rotation, so `side` has to
        // reach the file as an angle. 90 and 270 were unreachable from any tool.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        // name, side, position on that edge, the angle KiCad reads it back as
        let cases = [
            ("R_PIN", "right", 130.0, 55.0, 0.0),
            ("T_PIN", "top", 60.0, 50.0, 90.0),
            ("L_PIN", "left", 50.0, 60.0, 180.0),
            ("B_PIN", "bottom", 70.0, 100.0, 270.0),
        ];
        for (name, side, x, y, expected_rotation) in cases {
            let result = handle_add_sheet_pin(
                &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": x, "y": y, "side": side }),
                &ctx,
            )
            .await
            .unwrap();
            assert!(!result.is_error, "{side} pin refused: {:?}", result.content);
            assert_eq!(
                result_json(&result)["side"],
                json!(side),
                "the reported side must be read back off the written pin"
            );
            assert_eq!(
                pin_rotation(&root, name),
                Some(expected_rotation),
                "'{side}' must reach the file as {expected_rotation}"
            );
        }
    }

    #[tokio::test]
    async fn add_sheet_pin_refuses_a_position_off_the_named_edge() {
        // The whole point of the parameter: KiCad would accept this write and
        // then move the pin to the top edge, so the file would stop describing
        // what the editor shows.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "STRAY", "pin_type": "input",
                     "x": 60.0, "y": 75.0, "side": "top" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error, "a position off the named edge must refuse");
        let message = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        assert!(
            message.contains("'top' edge") && message.contains("y = 50"),
            "the refusal must name the edge and where it is, got: {message}"
        );
        let sheet_pins = cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("A")
            .unwrap()
            .pins
            .len();
        assert_eq!(sheet_pins, 0, "a refused call must write nothing");
    }

    #[tokio::test]
    async fn add_sheet_pin_without_a_side_still_accepts_any_position() {
        // Scope test, not coverage: it survives neutering every new guard. It
        // is here because the change has to be purely additive — the position
        // check rides on `side`, so a caller that never passed one keeps the
        // behaviour it had, off-edge position and all.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "LEGACY", "pin_type": "input", "x": 100.0, "y": 105.0 }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(!result.is_error, "an old-style call must keep working");
        assert_eq!(pin_rotation(&root, "LEGACY"), Some(0.0));
    }

    #[tokio::test]
    async fn add_sheet_pin_refuses_a_position_past_the_end_of_the_named_edge() {
        // Measured against KiCad 10.0.6: a pin on the right edge's x but below
        // the box was rewritten from `(at 130 140 0)` to `(at 130 100 0)` — the
        // edge constrains the pin along its length as well as across it.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "PAST_END", "pin_type": "input",
                     "x": 130.0, "y": 140.0, "side": "right" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error, "a position past the corner must refuse");
        let message = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        assert!(
            message.contains("past the end of the 'right' edge") && message.contains("to 100"),
            "the refusal must say the edge ran out and where, got: {message}"
        );
    }

    #[tokio::test]
    async fn add_sheet_pin_accepts_a_pin_on_a_corner() {
        // Both corners of an edge are on it: KiCad left `(at 130 50 0)` and
        // `(at 130 100 0)` untouched, so the span check has to be inclusive.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        for (name, y) in [("TOP_CORNER", 50.0), ("BOTTOM_CORNER", 100.0)] {
            let result = handle_add_sheet_pin(
                &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 130.0, "y": y, "side": "right" }),
                &ctx,
            )
            .await
            .unwrap();
            assert!(!result.is_error, "{name} refused: {:?}", result.content);
        }
    }

    #[tokio::test]
    async fn add_sheet_pin_refuses_a_side_that_is_not_an_edge() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "VCC", "pin_type": "input",
                     "x": 130.0, "y": 55.0, "side": "north" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error, "'north' is not a sheet edge");
    }

    /// The pin the file holds, read back the long way round rather than through
    /// the handler that is under test.
    fn saved_pin(root: &Path, pin_name: &str) -> cse::SheetPin {
        cse::Schematic::load(root)
            .unwrap()
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name(pin_name)
            .unwrap()
            .clone()
    }

    #[tokio::test]
    async fn add_sheet_pin_takes_the_rotation_from_the_side_not_the_position() {
        // Negative control for the rotation write. Every other side case sits on
        // exactly one edge, so an implementation that inferred the side from the
        // position — never mind the argument — would pass all of them. A corner
        // belongs to two edges at once, so the same point has to produce a
        // different rotation depending on which edge the caller named, and only
        // an implementation that reads the argument can do that.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        // (130, 50) is the top-right corner of the default box: the right
        // edge's x and the top edge's y, both exactly.
        for (name, side, expected_rotation) in
            [("CORNER_R", "right", 0.0), ("CORNER_T", "top", 90.0)]
        {
            let result = handle_add_sheet_pin(
                &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 130.0, "y": 50.0, "side": side }),
                &ctx,
            )
            .await
            .unwrap();
            assert!(!result.is_error, "{name} refused: {:?}", result.content);
            assert_eq!(
                pin_rotation(&root, name),
                Some(expected_rotation),
                "'{side}' at the shared corner must reach the file as {expected_rotation}"
            );
            assert_eq!(
                result_json(&result)["side"],
                json!(side),
                "the reported side must follow the written rotation"
            );
        }
    }

    #[tokio::test]
    async fn add_sheet_pin_reports_the_saved_position_not_the_requested_one() {
        // The schematic writer holds six decimal places, so a finer position
        // cannot reach the file intact. That is the one place where the saved
        // pin and the request differ observably, and it is what tells a response
        // derived from the file apart from one that restates its arguments.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        // Inside SHEET_PIN_EDGE_TOLERANCE_MM, so the edge guard accepts it —
        // the subject here is the response, not a refusal.
        let requested_x = 130.000_000_4_f64;
        let requested_y = 55.000_000_4_f64;
        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "FINE", "pin_type": "input",
                     "x": requested_x, "y": requested_y, "side": "right" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let saved = saved_pin(&root, "FINE");
        assert_ne!(
            saved.at.x, requested_x,
            "the fixture proves nothing unless the file really does round the request"
        );
        assert_ne!(saved.at.y, requested_y);

        let body = result_json(&result);
        assert_eq!(
            body["x"],
            json!(saved.at.x),
            "x must be read back off the saved pin, got {body}"
        );
        assert_eq!(
            body["y"],
            json!(saved.at.y),
            "y must be read back off the saved pin, got {body}"
        );
        assert_ne!(body["x"], json!(requested_x), "x must not echo the request");
        assert_ne!(body["y"], json!(requested_y), "y must not echo the request");
    }

    #[tokio::test]
    async fn edit_sheet_pin_reports_the_saved_position_not_the_requested_one() {
        // Same control, one tool over: `edit_sheet_pin` built its summary from
        // the in-memory pin before the commit, which is the request by another
        // name.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input",
                     "x": 130.0, "y": 55.0, "side": "right" }),
            &ctx,
        )
        .await
        .unwrap();

        let requested_x = 130.000_000_4_f64;
        let requested_y = 60.000_000_4_f64;
        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": requested_x, "y": requested_y,
                     "side": "right" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let saved = saved_pin(&root, "CLK");
        assert_ne!(
            saved.at.x, requested_x,
            "the fixture proves nothing unless the file really does round the request"
        );
        assert_ne!(saved.at.y, requested_y);

        let pin = &result_json(&result)["pin"];
        assert_eq!(pin["x"], json!(saved.at.x), "x must come off the saved pin");
        assert_eq!(pin["y"], json!(saved.at.y), "y must come off the saved pin");
        assert_ne!(pin["x"], json!(requested_x), "x must not echo the request");
        assert_ne!(pin["y"], json!(requested_y), "y must not echo the request");
        assert_eq!(pin["side"], json!("right"));
    }

    #[tokio::test]
    async fn edit_sheet_pin_reports_the_name_it_saved_under() {
        // A rename moves the pin the response describes, so the read-back has to
        // follow it. Reporting the old name would either fail to find the pin or
        // find a different one.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "OLD", "pin_type": "input",
                     "x": 130.0, "y": 55.0, "side": "right" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "OLD", "new_name": "NEW", "pin_type": "output" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let pin = &result_json(&result)["pin"];
        assert_eq!(pin["name"], json!("NEW"));
        assert_eq!(pin["pin_type"], json!("output"));
        assert_eq!(saved_pin(&root, "NEW").pin_type, "output");
    }

    #[tokio::test]
    async fn edit_sheet_pin_moves_a_pin_to_another_edge() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 130.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": 65.0, "y": 100.0, "side": "bottom" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let body = result_json(&result);
        assert_eq!(body["changed_fields"], json!(["position", "side"]));
        assert_eq!(body["pin"]["side"], json!("bottom"));
        assert_eq!(pin_rotation(&root, "CLK"), Some(270.0));
    }

    #[tokio::test]
    async fn edit_sheet_pin_judges_the_side_against_the_position_it_is_given() {
        // `side` and `x`+`y` in one call describe the pin's end state, so the
        // check has to run after the move, not against the position replaced.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 130.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

        // The pin is on the right edge; the new position is on the top edge.
        // Judged against the old position this would refuse, and it must not.
        let ok = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": 65.0, "y": 50.0, "side": "top" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!ok.is_error, "{:?}", ok.content);
        assert_eq!(pin_rotation(&root, "CLK"), Some(90.0));

        // And the reverse: a move that lands off the named edge is refused.
        let refused = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "x": 65.0, "y": 60.0, "side": "top" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(refused.is_error, "a move off the named edge must refuse");
        assert_eq!(
            pin_rotation(&root, "CLK"),
            Some(90.0),
            "a refused edit leaves the pin as it was"
        );
    }

    #[tokio::test]
    async fn edit_sheet_pin_refuses_a_side_the_pin_is_not_already_on() {
        // `side` with no position: the pin does not move, so it has to already
        // be on that edge.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 130.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "side": "bottom" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error);
        assert_eq!(pin_rotation(&root, "CLK"), Some(0.0), "nothing was written");
    }

    #[tokio::test]
    async fn edit_sheet_pin_counts_side_on_its_own_as_a_change() {
        // `side` on its own is a legal one-field edit, not the "no fields to
        // change" refusal — and here it is a real one, moving the pin from the
        // right edge it defaulted to onto the left.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input", "x": 50.0, "y": 60.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let body = result_json(&result);
        assert_eq!(body["changed_fields"], json!(["side"]));
        assert_eq!(body["requested_fields"], json!(["side"]));
        assert_eq!(body["changed"], json!(true));
        assert_eq!(pin_rotation(&root, "CLK"), Some(180.0));
    }

    #[tokio::test]
    async fn edit_sheet_pin_does_not_count_a_restated_side_as_a_change() {
        // `changed_fields` describes the delta that was saved, not the
        // arguments that were sent. A caller that sets `side` unconditionally
        // restates the edge the pin is already on, and reporting that as a
        // change would make the response say the file moved when it did not.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "pin_type": "input",
                     "x": 60.0, "y": 100.0, "side": "bottom" }),
            &ctx,
        )
        .await
        .unwrap();
        let before = std::fs::read(&root).unwrap();

        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "CLK", "side": "bottom" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let body = result_json(&result);
        assert_eq!(
            body["changed_fields"],
            json!([]),
            "nothing differed, so nothing may be reported as changed"
        );
        assert_eq!(body["changed"], json!(false));
        assert_eq!(
            body["requested_fields"],
            json!(["side"]),
            "the request is still reported — it was made, it just changed nothing"
        );
        assert_eq!(body["pin"]["side"], json!("bottom"));
        assert!(
            std::fs::read(&root).unwrap() == before,
            "a no-op edit must not rewrite the file"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_stacks_along_a_top_or_bottom_edge() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        add_label(&child_path, "GND", "passive", 5.0, 10.0);

        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "top" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(result_json(&result)["side"], json!("top"));

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        for name in ["VIN", "GND"] {
            let pin = sheet.pin_by_name(name).unwrap();
            assert_eq!(pin.at.rotation, Some(90.0), "{name} must face the top edge");
            assert_eq!(pin.at.y, 50.0, "{name} must sit on the top edge itself");
        }
        // Stacked along the edge rather than piled on one point.
        assert_ne!(
            sheet.pin_by_name("VIN").unwrap().at.x,
            sheet.pin_by_name("GND").unwrap().at.x
        );
        assert!(
            sheet.pins.iter().all(|p| p.at.x >= 50.0),
            "a top-edge stack runs across the box from its left corner"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_keeps_placing_a_left_or_right_stack_down_the_edge() {
        // Scope test: it survives neutering the new guards, and exists because
        // the two old sides must land exactly where they always did.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        add_label(&child_path, "GND", "passive", 5.0, 10.0);

        handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        assert_eq!(sheet.pin_by_name("VIN").unwrap().at.x, 50.0);
        assert_eq!(sheet.pin_by_name("VIN").unwrap().at.y, 52.54);
        assert_eq!(sheet.pin_by_name("GND").unwrap().at.y, 55.08);
        assert_eq!(sheet.pin_by_name("GND").unwrap().at.rotation, Some(180.0));
    }

    #[tokio::test]
    async fn import_sheet_pins_reports_no_side_when_it_saved_no_pin() {
        // The reported side is read off a pin the import actually wrote. An
        // import that wrote nothing has none to read, and has to say so rather
        // than assert the side it was asked for — the only case in which a
        // derived answer and an echoed one differ.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);

        handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "top" }),
            &ctx,
        )
        .await
        .unwrap();

        // Second pass: the only label already has a pin, so nothing is saved —
        // and a different side is asked for, so an echo would be visibly wrong.
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "bottom" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        let body = result_json(&result);
        assert_eq!(body["imported_pins"], json!([]));
        assert_eq!(body["skipped_existing"], json!(["VIN"]));
        assert_eq!(
            body["side"],
            serde_json::Value::Null,
            "an import that saved no pin has no side to report"
        );
    }

    /// Give a pin a rotation that names no edge — the shape a file written by
    /// something other than these tools can carry.
    fn set_pin_rotation(root: &Path, pin_name: &str, rotation: Option<f64>) {
        let mut sch = cse::Schematic::load(root).unwrap();
        sch.sheets
            .by_name_mut("A")
            .unwrap()
            .pin_by_name_mut(pin_name)
            .unwrap()
            .at
            .rotation = rotation;
        sch.overwrite().unwrap();
    }

    #[tokio::test]
    async fn import_sheet_pins_counts_a_pin_whose_rotation_names_no_edge() {
        // Counting only the pins on the selected edge is more precise than
        // counting every pin on the sheet, and precision cost a safety margin
        // the blunt count had by accident: a pin whose rotation names no edge
        // belongs to no edge under that filter, so the stack walks over it.
        // If we cannot tell which edge a pin is on, we have to assume it could
        // be this one — stacking further out is safe, stacking over it is not.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "ODD", "pin_type": "passive",
                     "x": 50.0, "y": 52.54, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        // Exactly where the first imported left-edge pin would otherwise land.
        set_pin_rotation(&root, "ODD", None);

        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        let vin = sheet.pin_by_name("VIN").unwrap();
        let odd = sheet.pin_by_name("ODD").unwrap();
        assert_ne!(
            (vin.at.x, vin.at.y),
            (odd.at.x, odd.at.y),
            "an import must not stack over a pin whose edge it cannot determine"
        );
        assert_eq!(
            vin.at.y, 55.08,
            "the unattributable pin has to occupy a slot, so the import starts at the next one"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_refuses_a_left_edge_import_that_runs_past_the_corner() {
        // The sheet box is 80 x 50 mm, so its left edge holds 19 pins at
        // 2.54 mm. The nineteenth is the last that fits; the twentieth lands at
        // y = 100.8, past the corner at y = 100, and KiCad would pull it back
        // onto the corner. The import has to refuse before writing any of it.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        let child_path = tmp.path().join("a.kicad_sch");
        for n in 0..19 {
            add_label(
                &child_path,
                &format!("NET{n}"),
                "passive",
                5.0,
                5.0 + n as f64,
            );
        }

        // A full edge is not an overflowing one: all nineteen must land.
        let filled = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!filled.is_error, "{:?}", filled.content);
        let parent = cse::Schematic::load(&root).unwrap();
        assert_eq!(parent.sheets.by_name("A").unwrap().pins.len(), 19);
        assert_eq!(
            parent
                .sheets
                .by_name("A")
                .unwrap()
                .pin_by_name("NET18")
                .unwrap()
                .at
                .y,
            98.26,
            "the last pin that fits sits 2.54 mm short of the corner"
        );

        // One more label, and the edge is out of room.
        add_label(&child_path, "ONE_TOO_MANY", "passive", 5.0, 30.0);
        let before = std::fs::read(&root).unwrap();

        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error, "an import past the corner must refuse");
        let message = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        assert!(
            message.contains("'left' edge")
                && message.contains("19 sheet pins")
                && message.contains("ONE_TOO_MANY"),
            "the refusal must name the edge, its capacity and the pin that did not fit, got: \
             {message}"
        );
        assert!(
            std::fs::read(&root).unwrap() == before,
            "a refused import must leave the file byte-identical"
        );
        let after = cse::Schematic::load(&root).unwrap();
        let sheet = after.sheets.by_name("A").unwrap();
        assert_eq!(sheet.pins.len(), 19, "no pin was written");
        assert!(
            sheet.pin_by_name("ONE_TOO_MANY").is_none(),
            "the overflowing pin must not be on the sheet"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_refuses_a_top_edge_import_that_runs_past_the_corner() {
        // Same failure one axis over: the 80 mm top edge holds 31 pins, so the
        // thirty-second lands at x = 131.28 against a corner at x = 130. This
        // one overflows from an empty sheet, so a loop that wrote as it went
        // would leave thirty-one pins behind — the assertion below is that the
        // file is untouched, not merely that an error came back.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        let child_path = tmp.path().join("a.kicad_sch");
        for n in 0..32 {
            add_label(
                &child_path,
                &format!("BUS{n}"),
                "passive",
                5.0,
                5.0 + n as f64,
            );
        }
        let before = std::fs::read(&root).unwrap();

        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "top" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error, "an import past the corner must refuse");
        let message = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        assert!(
            message.contains("'top' edge")
                && message.contains("31 sheet pins")
                && message.contains("is empty"),
            "the refusal must name the edge and its capacity, got: {message}"
        );
        assert!(
            std::fs::read(&root).unwrap() == before,
            "a refused import must leave the file byte-identical"
        );
        assert_eq!(
            cse::Schematic::load(&root)
                .unwrap()
                .sheets
                .by_name("A")
                .unwrap()
                .pins
                .len(),
            0,
            "not one of the thirty-two pins was written"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_stacks_below_the_pins_already_on_that_edge() {
        // The stack used to start below *every* pin on the sheet, so pins on
        // one edge pushed the next import down another edge and eventually off
        // the end of it. Only the pins carrying this edge's rotation count.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        for (name, y) in [("R0", 60.0), ("R1", 70.0), ("R2", 80.0)] {
            handle_add_sheet_pin(
                &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 130.0, "y": y, "side": "right" }),
                &ctx,
            )
            .await
            .unwrap();
        }
        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);

        handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        let parent = cse::Schematic::load(&root).unwrap();
        let vin = parent
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name("VIN")
            .unwrap()
            .clone();
        assert_eq!(vin.at.x, 50.0);
        assert_eq!(
            vin.at.y, 52.54,
            "the left edge is empty, so the first imported pin takes its first slot"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_starts_after_the_furthest_pin_on_a_sparse_edge() {
        // The next slot came from the *count* of pins on the edge, not from how
        // far down the edge they actually reach. Two pins in slots 1 and 3 count
        // as two, so the import took slot 3 and landed on top of the second one.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        for (name, y) in [("A1", 52.54), ("A3", 57.62)] {
            handle_add_sheet_pin(
                &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                         "pin_name": name, "pin_type": "input",
                         "x": 50.0, "y": y, "side": "left" }),
                &ctx,
            )
            .await
            .unwrap();
        }
        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);

        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        let vin = sheet.pin_by_name("VIN").unwrap();
        let a3 = sheet.pin_by_name("A3").unwrap();
        assert_ne!(
            (vin.at.x, vin.at.y),
            (a3.at.x, a3.at.y),
            "an import must not stack over a pin already on the selected edge"
        );
        assert_eq!(
            vin.at.y, 60.16,
            "the stack continues after the furthest pin on the edge, not after the count of them"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_reads_a_slot_the_division_cannot_represent_exactly() {
        // Deriving a slot from a coordinate is a division, and the spacing does
        // not divide cleanly in binary: (62.7 - 50.0) / 2.54 is 5.000000000000001,
        // so rounding outward without a tolerance reads slot 5 as slot 6 and the
        // import skips a slot. It goes wrong at slots 5, 10, 12, 13, 17, 24, 26
        // and 31 within one sheet; the other tests here sit on 1, 3 and 19, where
        // the error happens to fall the harmless way, so none of them can see it.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "FIFTH", "pin_type": "input",
                     "x": 50.0, "y": 62.7, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let parent = cse::Schematic::load(&root).unwrap();
        let vin = parent
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name("VIN")
            .unwrap()
            .clone();
        assert_eq!(
            vin.at.y, 65.24,
            "a pin on slot 5 must be read as slot 5, so the import takes slot 6"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_ignores_a_pin_the_sheet_shrank_away_from() {
        // `edit_sheet` resizes a sheet without moving its pins, so shrinking one
        // strands them past the new corner. Such a pin names the edge but is not
        // on it, and measuring it would report the edge filled through a slot it
        // no longer has — refusing an import onto an edge that holds no valid pin
        // at all. Its coordinate still blocks a slot, and so does the corner
        // KiCad would clamp it to; here both are off the shortened edge, so the
        // import correctly starts at the first slot.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "DEEP", "pin_type": "input",
                     "x": 50.0, "y": 98.26, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        // The 50 mm left edge becomes a 20 mm one; DEEP is now off the box.
        handle_edit_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 20.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(
            !result.is_error,
            "a pin the sheet shrank away from must not refuse the import: {:?}",
            result.content
        );

        let parent = cse::Schematic::load(&root).unwrap();
        let vin = parent
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name("VIN")
            .unwrap()
            .clone();
        assert_eq!(
            vin.at.y, 52.54,
            "the stranded pin cannot say where the stack ends, and the slots it and its clamp \
             point occupy are both off the shortened edge, so the first slot is genuinely free"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_names_the_free_slots_when_one_outlying_pin_fills_the_edge() {
        // Continuing after the furthest pin is what #514's review asked for, and
        // it has a consequence worth stating: one pin parked on the last slot
        // fills the edge "through" that slot while every slot before it is free,
        // so the import refuses where it used to place pins into the gap. The
        // behaviour is intended; sending that caller to `edit_sheet` would not be.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "LAST", "pin_type": "input",
                     "x": 50.0, "y": 98.26, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error, "the edge is filled through its last slot");
        let body = result_json(&result);
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], "import_sheet_pins", "{body}");
        assert_eq!(
            body["error"]["reasons"],
            json!(["the 'left' edge of sheet 'A' has no slot for 'VIN'"]),
            "{body}"
        );

        let message = format!("{:?}", result.content);
        assert!(
            message.contains("18 slot(s) before it are empty"),
            "the refusal must say the slots below the outlying pin are free: {message}"
        );
        assert!(
            message.contains("moving or deleting the outlying pin"),
            "and must name the remedy that actually applies: {message}"
        );

        let parent = cse::Schematic::load(&root).unwrap();
        assert_eq!(
            parent.sheets.by_name("A").unwrap().pins.len(),
            1,
            "no pin was written"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_does_not_walk_onto_a_pin_whose_rotation_names_no_edge() {
        // The reserve used to be a COUNT. It stepped the stack past one slot per
        // unattributable pin, wherever that pin actually sat, so a single-label
        // import cleared it and a multi-label import walked straight over it.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "ODD", "pin_type": "passive",
                     "x": 50.0, "y": 62.7, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        set_pin_rotation(&root, "ODD", None);

        let child_path = tmp.path().join("a.kicad_sch");
        for n in ["N1", "N2", "N3", "N4", "N5"] {
            add_label(&child_path, n, "input", 5.0, 5.0);
        }
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{:?}", result.content);

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        assert_eq!(sheet.pins.len(), 6, "all five labels were imported");
        let odd = sheet.pin_by_name("ODD").unwrap().clone();
        let on_top: Vec<_> = sheet
            .pins
            .iter()
            .filter(|p| p.name != "ODD" && (p.at.x, p.at.y) == (odd.at.x, odd.at.y))
            .map(|p| p.name.clone())
            .collect();
        assert!(
            on_top.is_empty(),
            "an import must step over the pin at ({}, {}), not onto it: {:?}",
            odd.at.x,
            odd.at.y,
            on_top
        );
    }

    #[tokio::test]
    async fn sheet_pin_edge_capacity_counts_an_exact_multiple_span() {
        // (50.0 + 5.08) - 50.0 is 5.079999999999998, so an untoleranced floor()
        // reads a two-slot edge as one. The undercount decides which pins count
        // as being on the edge, so it stranded a valid pin and let an import
        // write over it.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_edit_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 5.08 }),
            &ctx,
        )
        .await
        .unwrap();
        let parent = cse::Schematic::load(&root).unwrap();
        let sheet_box = SheetBox::of(parent.sheets.by_name("A").unwrap());
        assert_eq!(
            sheet_pin_edge_capacity(sheet_box, "left"),
            2,
            "a 5.08 mm edge is exactly two slots"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_does_not_overwrite_a_pin_on_an_exact_multiple_edge() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_edit_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 5.08 }),
            &ctx,
        )
        .await
        .unwrap();
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "LAST", "pin_type": "input",
                     "x": 50.0, "y": 55.08, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        let before = std::fs::read(&root).unwrap();
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        let last = sheet.pin_by_name("LAST").unwrap().clone();
        if let Some(vin) = sheet.pin_by_name("VIN") {
            assert_ne!(
                (vin.at.x, vin.at.y),
                (last.at.x, last.at.y),
                "the last slot is occupied, so the import must not take it"
            );
        } else {
            assert!(result.is_error, "an import that wrote nothing must say why");
            assert_eq!(
                std::fs::read(&root).unwrap(),
                before,
                "a refused import must leave the file byte-identical"
            );
        }
    }

    #[tokio::test]
    async fn import_sheet_pins_blocks_the_slot_a_stranded_pin_will_be_clamped_onto() {
        // A pin past the end of an edge does not stay there — KiCad pulls it back
        // to the corner. On an edge whose length is an exact number of slots that
        // corner IS a slot, so the stranded pin's own coordinate is not the only
        // one an import has to avoid. Here the edge becomes 5.08 mm (two slots)
        // with a pin at y = 60 left outside it, which clamps onto slot 2.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "STRANDED", "pin_type": "input",
                     "x": 50.0, "y": 60.0, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        handle_edit_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "width": 80.0, "height": 5.08 }),
            &ctx,
        )
        .await
        .unwrap();

        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "ONE", "input", 5.0, 5.0);
        add_label(&child_path, "TWO", "input", 5.0, 5.0);
        let before = std::fs::read(&root).unwrap();
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();

        // Only slot 1 is free: slot 2 is where the stranded pin will be clamped.
        // Two labels therefore cannot both fit, and the import refuses entire.
        assert!(
            result.is_error,
            "slot 2 belongs to the pin KiCad will clamp back onto the corner"
        );
        assert_eq!(
            std::fs::read(&root).unwrap(),
            before,
            "a refused import must leave the file byte-identical"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_survives_a_sheet_with_a_negative_size() {
        // A backwards span is no longer reachable through `edit_sheet` — it
        // refuses a non-positive size — but a file written by an older Konnect,
        // by hand, or by another tool can still carry one, so the guard still
        // has a job. Turning a coordinate into a slot must not assert on the
        // bound order: a panic here takes the server down, where an error or a
        // placement does not.
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;
        let added = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A",
                     "pin_name": "P", "pin_type": "input",
                     "x": 50.0, "y": 60.0, "side": "left" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!added.is_error, "the pin must exist before the resize");
        // Invert the span in the file itself, and prove the inversion landed.
        // The previous version of this test asked `edit_sheet` to do it and
        // discarded the result; once that call began refusing, the sheet stayed
        // rectangular and this test passed while exercising nothing.
        let written = std::fs::read_to_string(&root).unwrap();
        let inverted = written.replace("(size 80 50)", "(size 80 -20)");
        assert_ne!(
            inverted, written,
            "fixture: the sheet's size literal was not found, so the span was never inverted"
        );
        std::fs::write(&root, &inverted).unwrap();
        assert_eq!(
            cse::Schematic::load(&root)
                .unwrap()
                .sheets
                .by_name("A")
                .unwrap()
                .height,
            -20.0,
            "fixture: the sheet must read back with a backwards span"
        );

        let child_path = tmp.path().join("a.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "left" }),
            &ctx,
        )
        .await;
        assert!(
            result.is_ok(),
            "a backwards span must not panic — it is a malformed box, not a crash"
        );
    }

    #[tokio::test]
    async fn import_sheet_pins_refuses_a_side_that_is_not_an_edge() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx();
        let root = sheet_for_pins(&tmp, &ctx).await;

        let result = handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "side": "middle" }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error);
    }

    #[tokio::test]
    async fn add_sheet_pin_rejects_invalid_pin_type() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "not_a_type", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn edit_sheet_pin_renames_and_retypes() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "new_name": "VDD", "pin_type": "output" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let parent = cse::Schematic::load(&root).unwrap();
        let sheet = parent.sheets.by_name("A").unwrap();
        assert!(sheet.pin_by_name("VCC").is_none());
        let renamed = sheet.pin_by_name("VDD").unwrap();
        assert_eq!(renamed.pin_type, "output");
    }

    #[tokio::test]
    async fn edit_sheet_pin_with_no_fields_errors() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_edit_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn delete_sheet_pin_removes_it() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC", "pin_type": "input", "x": 90.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_delete_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "VCC" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!result.is_error);

        let parent = cse::Schematic::load(&root).unwrap();
        assert!(parent
            .sheets
            .by_name("A")
            .unwrap()
            .pin_by_name("VCC")
            .is_none());
    }

    #[tokio::test]
    async fn delete_sheet_pin_not_found_errors() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "a.kicad_sch", "sheet_name": "A" }),
            &ctx,
        )
        .await
        .unwrap();

        let result = handle_delete_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "A", "pin_name": "Nope" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn validate_sheet_pins_reports_mismatches() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
        let child_path = tmp.path().join("power.kicad_sch");
        // Label with no pin, and (below) a pin with no label — deliberate mismatch.
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        handle_add_sheet_pin(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "Power", "pin_name": "GND", "pin_type": "passive", "x": 130.0, "y": 55.0 }),
            &ctx,
        )
        .await
        .unwrap();

        let result =
            handle_validate_sheet_pins(&json!({ "schematic": root.display().to_string() }), &ctx)
                .await
                .unwrap();
        assert!(!result.is_error);

        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let report: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["issue_count"], 1);
        let issue = &report["issues"][0];
        assert_eq!(issue["sheet"], "Power");
        assert!(issue["labels_without_pins"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "VIN"));
        assert!(issue["pins_without_labels"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "GND"));
    }

    #[tokio::test]
    async fn validate_sheet_pins_reports_no_issues_when_synced() {
        let tmp = TempDir::new().unwrap();
        let root = blank_schematic(tmp.path(), "root.kicad_sch");
        let ctx = test_ctx();
        handle_add_hierarchical_sheet(
            &json!({ "schematic": root.display().to_string(), "sheet_file": "power.kicad_sch", "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();
        let child_path = tmp.path().join("power.kicad_sch");
        add_label(&child_path, "VIN", "input", 5.0, 5.0);
        handle_import_sheet_pins(
            &json!({ "schematic": root.display().to_string(), "sheet_name": "Power" }),
            &ctx,
        )
        .await
        .unwrap();

        let result =
            handle_validate_sheet_pins(&json!({ "schematic": root.display().to_string() }), &ctx)
                .await
                .unwrap();
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let report: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["issue_count"], 0);
    }

    fn real_hierarchy_fixture(dir: &Path) -> PathBuf {
        let path = dir.join("probe.kicad_sch");
        std::fs::write(
            &path,
            include_str!("../../tests/fixtures/junction_sheet_pin.kicad_sch"),
        )
        .unwrap();
        path
    }

    #[tokio::test(flavor = "current_thread")]
    async fn hierarchy_handlers_refuse_bad_prospective_results_without_writing() {
        let tmp = TempDir::new().unwrap();
        let root = real_hierarchy_fixture(tmp.path());
        let ctx = test_ctx();
        let before = std::fs::read_to_string(&root).unwrap();
        HIERARCHY_PROSPECTIVE_FAULT.with(|fault| {
            *fault.borrow_mut() = Some(HierarchyProspectiveFault::Replace {
                from: "(at 75 80)".to_owned(),
                to: "(at 76 80)".to_owned(),
            });
        });
        let refusal = handle_move_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "sheet_name": "test",
                "x": 75.0,
                "y": 80.0,
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(
            extract_error_kind(&refusal).as_deref(),
            Some("stale_target")
        );
        assert_eq!(
            std::fs::read_to_string(&root).unwrap(),
            before,
            "move_sheet must leave the real KiCad file byte-identical"
        );

        let deleted_sheet = cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("test")
            .unwrap()
            .to_sexp();
        HIERARCHY_PROSPECTIVE_FAULT.with(|fault| {
            *fault.borrow_mut() = Some(HierarchyProspectiveFault::RestoreDeletedSheet(
                cse::sexp::writer::write(&deleted_sheet),
            ));
        });
        let refusal = handle_delete_sheet(
            &json!({
                "schematic": root.display().to_string(),
                "sheet_name": "test",
            }),
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(
            extract_error_kind(&refusal).as_deref(),
            Some("stale_target")
        );
        assert_eq!(
            std::fs::read_to_string(&root).unwrap(),
            before,
            "delete_sheet must leave the real KiCad file byte-identical"
        );
    }
}

#[cfg(test)]
mod page_tests {
    use super::{tools, PAPER_SIZES};
    use crate::tools::ToolContext;
    use serde_json::json;
    use std::io::Write;
    use std::sync::Arc;

    async fn set_page(body: &str, size: &str, portrait: bool) -> String {
        let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
        f.write_all(body.as_bytes()).unwrap();
        f.flush().unwrap();
        let def = tools()
            .into_iter()
            .find(|t| t.name == "set_schematic_page")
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
        let args = json!({
            "schematic": f.path().to_str().unwrap(),
            "size": size, "portrait": portrait
        });
        (def.handler)(&args, ctx).await.unwrap();
        std::fs::read_to_string(f.path()).unwrap()
    }

    const WITH_PAPER: &str =
        "(kicad_sch\n  (version 20260306)\n  (uuid \"root\")\n  (paper \"A4\")\n  (symbol)\n)\n";
    const NO_PAPER: &str = "(kicad_sch\n  (version 20260306)\n  (uuid \"root\")\n  (symbol)\n)\n";

    #[tokio::test]
    async fn replaces_an_existing_paper_node() {
        let out = set_page(WITH_PAPER, "A2", false).await;
        assert!(out.contains("(paper \"A2\")"), "got {out}");
        assert!(!out.contains("A4"), "old size must be gone: {out}");
        assert_eq!(out.matches("(paper").count(), 1);
    }

    /// A sheet written without a paper node — KiCad treats it as A4 — takes the
    /// new one in the header, before any element.
    #[tokio::test]
    async fn inserts_when_absent_and_stays_in_the_header() {
        let out = set_page(NO_PAPER, "A3", false).await;
        assert!(out.contains("(paper \"A3\")"), "got {out}");
        assert!(out.find("(paper").unwrap() < out.find("(symbol").unwrap());
    }

    #[tokio::test]
    async fn portrait_is_marked_on_the_node() {
        let out = set_page(WITH_PAPER, "A3", true).await;
        assert!(out.contains("(paper \"A3\" portrait)"), "got {out}");
    }

    #[tokio::test]
    async fn unknown_size_leaves_the_file_alone() {
        let out = set_page(WITH_PAPER, "A9", false).await;
        assert!(
            out.contains("(paper \"A4\")"),
            "must not have written: {out}"
        );
    }

    #[test]
    fn paper_table_is_landscape_and_unique() {
        let mut names: Vec<_> = PAPER_SIZES.iter().map(|(n, _, _)| *n).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count, "duplicate paper size name");
        for (n, w, h) in PAPER_SIZES {
            assert!(w > h, "{n} is listed portrait; the table is landscape");
        }
    }
}

/// Sheet add, delete and duplicate keep each symbol's instance paths to the
/// sheets that place it (#478). The fixture and its KiCad netlist oracle are
/// described in `tests/fixtures/sheet_instance_paths/README.md`.
#[cfg(test)]
mod instance_path_lifecycle_tests {
    use crate::tools::{sheet_instance_context, validate_sheet_instance_state, ServerConfig};
    use copperpour_schematic_editor as cse;
    use copperpour_sexp::schematic::{format_hierarchical_sheet, HierarchicalSheetSpec};
    use copperpour_sexp::{
        commit_command, parse_sexp, ItemAnchor, ItemId, SchematicCommand, SexpNode,
    };
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use tempfile::TempDir;

    // Identities from the fixture, as KiCad 10.0.6's netlist reports them.
    const ROOT: &str = "d0dc0cde-fd00-4536-b512-b225e546d529";
    const SHARED_B: &str = "960dfe25-e6b4-4474-bf97-e779fae4b5e1";
    const MID: &str = "5c0eb261-ed77-46f8-b89a-8b0c68833e04";
    /// Sheets the fixture deleted; paths naming them are stale.
    const DELETED_CHILD: &str = "8cfbc41c-1769-4f0e-a76a-3a88df1bb62b";
    const DELETED_LEAF: &str = "824b7475-7b88-4c1b-8c63-e9c488733098";

    pub(super) fn project() -> (TempDir, PathBuf) {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sheet_instance_paths");
        let tmp = TempDir::new().unwrap();
        for entry in std::fs::read_dir(&source).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name.to_string_lossy().ends_with(".md") {
                continue;
            }
            std::fs::copy(entry.path(), tmp.path().join(name)).unwrap();
        }
        let root = tmp.path().join("demo.kicad_sch");
        (tmp, root)
    }

    pub(super) async fn served(tool: &str, arguments: Value) -> (bool, Value) {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        let result = handler
            .handle_message(json!({"jsonrpc": "2.0", "id": 478, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}}))
            .await
            .unwrap()
            .result
            .unwrap();
        let text = result["content"][0]["text"].as_str().unwrap();
        let body = serde_json::from_str(text).unwrap_or_else(|_| json!(text));
        (result["isError"] == json!(true), body)
    }

    #[tokio::test]
    async fn edit_sheet_rename_keeps_kicad_fields_autoplaced() {
        let (_tmp, root) = project();
        let before = std::fs::read_to_string(&root).unwrap();
        let (error, body) = served(
            "edit_sheet",
            json!({"schematic": root, "sheet_name": "Shared A", "new_name": "Shared X"}),
        )
        .await;
        assert!(!error, "{body}");
        assert_eq!(body["changed_fields"], json!(["name"]), "{body}");
        // KiCad's forced resave keeps the rest of the file byte-for-byte.
        let expected = before.replace(
            r#"(property "Sheetname" "Shared A""#,
            r#"(property "Sheetname" "Shared X""#,
        );
        let written = std::fs::read_to_string(&root).unwrap();
        let first_difference = written
            .lines()
            .zip(expected.lines())
            .find(|(written, expected)| written != expected);
        assert!(
            written == expected,
            "rename must preserve KiCad serialization; first differing lines (written, expected): {first_difference:?}"
        );
    }

    /// Every `(project, path)` each placed symbol records, sorted, by
    /// reference. Read from the raw file rather than the editor model the
    /// code under test uses.
    fn recorded(file: &Path) -> Vec<(String, Vec<(String, String)>)> {
        let tree = parse_sexp(&std::fs::read_to_string(file).unwrap()).unwrap();
        tree.find_all("symbol")
            .into_iter()
            .filter(|symbol| symbol.find("lib_id").is_some())
            .map(|symbol| {
                let reference = symbol
                    .find_all("property")
                    .into_iter()
                    .find(|property| {
                        property.get(1).and_then(SexpNode::as_str) == Some("Reference")
                    })
                    .and_then(|property| property.get(2).and_then(SexpNode::as_str))
                    .unwrap()
                    .to_owned();
                let mut paths = Vec::new();
                for project in symbol.find("instances").unwrap().find_all("project") {
                    let name = project.get(1).and_then(SexpNode::as_str).unwrap();
                    for path in project.find_all("path") {
                        let path = path.get(1).and_then(SexpNode::as_str).unwrap();
                        paths.push((name.to_owned(), path.to_owned()));
                    }
                }
                paths.sort();
                (reference, paths)
            })
            .collect()
    }

    fn demo(paths: &[String]) -> Vec<(String, String)> {
        let mut paths: Vec<_> = paths
            .iter()
            .map(|path| ("demo".to_owned(), path.clone()))
            .collect();
        paths.sort();
        paths
    }

    fn sheet_uuid(file: &Path, name: &str) -> String {
        cse::Schematic::load(file)
            .unwrap()
            .sheets
            .by_name(name)
            .unwrap()
            .uuid
            .clone()
    }

    /// The precondition every later Copperpour write to `file` checks.
    fn writable(file: &Path) -> Result<(), String> {
        let mut schematic = cse::Schematic::load(file).unwrap();
        let context = sheet_instance_context(file, &mut schematic).map_err(|e| e.to_string())?;
        validate_sheet_instance_state(file, &schematic, &context).map_err(|e| e.to_string())
    }

    #[test]
    fn the_fixture_starts_stale_where_the_readme_says() {
        let (tmp, _root) = project();
        let child = tmp.path().join("child.kicad_sch");
        let paths = &recorded(&child)[0].1;
        assert_eq!(paths.len(), 2);
        assert!(paths.iter().any(|(_, path)| path.ends_with(DELETED_CHILD)));
        assert!(writable(&child).unwrap_err().contains("stale"));
        assert!(writable(&tmp.path().join("shared.kicad_sch")).is_ok());
    }

    /// The readback a relink ends with, run against the file #478 wrote.
    #[test]
    fn readback_flags_a_child_the_hierarchy_does_not_place_as_recorded() {
        let (tmp, _root) = project();
        let child = tmp.path().join("child.kicad_sch");
        let live = format!("/{ROOT}/a92b6a1a-7166-40e6-b18f-7a9e05809f8e");
        let stale = format!("/{ROOT}/{DELETED_CHILD}");
        let verify = |link: super::ChildLink| {
            link.verify(&child, "demo", "add_hierarchical_sheet")
                .map(|error| match &error.content[0] {
                    crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
                    _ => panic!("expected text content"),
                })
        };

        // The file records exactly this set, but the hierarchy gives it only `live`.
        let error = verify(super::ChildLink::Exact(vec![live.clone(), stale])).unwrap();
        assert!(error.contains("mutation_outcome_uncertain"), "{error}");
        assert!(error.contains("hierarchy places the child"), "{error}");
        // The file does not record exactly the live set.
        let error = verify(super::ChildLink::Exact(vec![live.clone()])).unwrap();
        assert!(error.contains("do not record the expected"), "{error}");
        // Added paths only have to be present.
        assert!(verify(super::ChildLink::Added(vec![live])).is_none());
    }

    #[tokio::test]
    async fn re_adding_a_sheet_keys_its_symbols_to_the_new_sheet_only() {
        let (tmp, root) = project();
        let child = tmp.path().join("child.kicad_sch");
        let schematic = root.display().to_string();

        let (failed, _) = served(
            "delete_sheet",
            json!({"schematic": schematic, "sheet_name": "Child"}),
        )
        .await;
        assert!(!failed);
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": schematic, "sheet_file": "child.kicad_sch", "sheet_name": "Child"}),
        )
        .await;
        assert!(!failed, "{body}");

        let live = format!("/{ROOT}/{}", sheet_uuid(&root, "Child"));
        assert_eq!(recorded(&child), vec![("R1".to_owned(), demo(&[live]))]);
        assert_eq!(body["patched_symbol_instances"], json!(1));
        writable(&child).unwrap();
    }

    #[tokio::test]
    async fn linking_a_file_drops_the_path_of_its_deleted_sheet() {
        let (tmp, root) = project();
        let leaf = tmp.path().join("leaf.kicad_sch");

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
        )
        .await;
        assert!(!failed, "{body}");

        let live = format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf"));
        assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&[live]))]);
        assert!(!std::fs::read_to_string(&leaf)
            .unwrap()
            .contains(DELETED_LEAF));
        writable(&leaf).unwrap();
    }

    #[tokio::test]
    async fn a_second_placement_keeps_the_first() {
        let (tmp, root) = project();
        let leaf = tmp.path().join("leaf.kicad_sch");
        let schematic = root.display().to_string();
        for name in ["Leaf A", "Leaf B"] {
            let (failed, body) = served(
                "add_hierarchical_sheet",
                json!({"schematic": schematic, "sheet_file": "leaf.kicad_sch", "sheet_name": name}),
            )
            .await;
            assert!(!failed, "{body}");
        }

        let live = [
            format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf A")),
            format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf B")),
        ];
        assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&live))]);
        writable(&leaf).unwrap();
    }

    #[tokio::test]
    async fn deleting_one_placement_of_a_shared_file_unlinks_only_that_one() {
        let (tmp, root) = project();
        let shared = tmp.path().join("shared.kicad_sch");

        let (failed, body) = served(
            "delete_sheet",
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A"}),
        )
        .await;
        assert!(!failed, "{body}");

        let live = format!("/{ROOT}/{SHARED_B}");
        assert_eq!(recorded(&shared), vec![("R2".to_owned(), demo(&[live]))]);
        assert_eq!(body["unlinked_symbol_instances"], json!(1));
        writable(&shared).unwrap();
    }

    #[tokio::test]
    async fn deleting_the_only_placement_leaves_the_file_untouched() {
        let (tmp, root) = project();
        let child = tmp.path().join("child.kicad_sch");
        let before = std::fs::read(&child).unwrap();

        let (failed, body) = served(
            "delete_sheet",
            json!({"schematic": root.display().to_string(), "sheet_name": "Child"}),
        )
        .await;
        assert!(!failed, "{body}");

        assert_eq!(std::fs::read(&child).unwrap(), before);
        assert_eq!(body["unlinked_symbol_instances"], json!(0));
    }

    #[tokio::test]
    async fn a_nested_sheet_is_keyed_from_the_root_through_its_parent() {
        let (tmp, _root) = project();
        let mid = tmp.path().join("mid.kicad_sch");
        let leaf = tmp.path().join("leaf.kicad_sch");

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": mid.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
        )
        .await;
        assert!(!failed, "{body}");

        let nested = sheet_uuid(&mid, "Leaf");
        let live = format!("/{ROOT}/{MID}/{nested}");
        assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&[live]))]);
        // The sheet itself is keyed to its parent's place, in the project.
        let sheet = cse::Schematic::load(&mid).unwrap();
        let sheet = sheet.sheets.by_name("Leaf").unwrap();
        assert_eq!(sheet.page("demo"), body["sheet"]["page"].as_str());
        let mid_source = std::fs::read_to_string(&mid).unwrap();
        assert!(mid_source.contains(&format!("(path \"/{ROOT}/{MID}\"")));
        assert!(!mid_source.contains("(project \"mid\""));
        // Only the root carries the hierarchy's page-1 footer.
        assert!(!mid_source.contains("(sheet_instances"));
        writable(&leaf).unwrap();
    }

    #[tokio::test]
    async fn a_sheet_inside_a_reused_sheet_is_refused_before_writing() {
        let (tmp, _root) = project();
        let before: Vec<_> = ["demo", "shared", "leaf"]
            .iter()
            .map(|stem| std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap())
            .collect();

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": tmp.path().join("shared.kicad_sch").display().to_string(),
                   "sheet_file": "leaf.kicad_sch", "sheet_name": "Leaf"}),
        )
        .await;

        assert!(failed);
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert!(body.to_string().contains("placed 2 times"), "{body}");
        for (stem, bytes) in ["demo", "shared", "leaf"].iter().zip(before) {
            assert_eq!(
                std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap(),
                bytes
            );
        }
    }

    #[tokio::test]
    async fn a_project_root_without_a_uuid_still_takes_a_sheet() {
        let (tmp, root) = project();
        let source = std::fs::read_to_string(&root).unwrap();
        let line = format!("\t(uuid \"{ROOT}\")\n");
        assert!(source.contains(&line));
        std::fs::write(&root, source.replacen(&line, "", 1)).unwrap();

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
        )
        .await;
        assert!(!failed, "{body}");

        let added = cse::Schematic::load(&root).unwrap().uuid.unwrap();
        let live = format!("/{added}/{}", sheet_uuid(&root, "Leaf"));
        let leaf = tmp.path().join("leaf.kicad_sch");
        assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&[live]))]);
    }

    #[tokio::test]
    async fn a_child_that_cannot_be_unlinked_does_not_block_the_delete() {
        let (tmp, root) = project();
        let shared = tmp.path().join("shared.kicad_sch");
        // A placed symbol without a UUID cannot be patched as an item.
        let source = std::fs::read_to_string(&shared).unwrap();
        let line = "\t\t(uuid \"8c85d931-4026-450e-8014-055842798091\")\n";
        assert!(source.contains(line));
        std::fs::write(&shared, source.replacen(line, "", 1)).unwrap();
        let before = std::fs::read(&shared).unwrap();

        let (failed, body) = served(
            "delete_sheet",
            json!({"schematic": root.display().to_string(), "sheet_name": "Shared A"}),
        )
        .await;
        assert!(!failed, "{body}");

        assert!(cse::Schematic::load(&root)
            .unwrap()
            .sheets
            .by_name("Shared A")
            .is_none());
        assert_eq!(std::fs::read(&shared).unwrap(), before);
        assert_eq!(body["unlinked_symbol_instances"], json!(0));
    }

    #[tokio::test]
    async fn a_project_name_naming_another_project_is_refused_before_writing() {
        let (tmp, root) = project();
        let before: Vec<_> = ["demo", "leaf"]
            .iter()
            .map(|stem| std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap())
            .collect();

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf", "project_name": "other"}),
        )
        .await;

        assert!(failed);
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!("project_name"));
        for (stem, bytes) in ["demo", "leaf"].iter().zip(before) {
            assert_eq!(
                std::fs::read(tmp.path().join(format!("{stem}.kicad_sch"))).unwrap(),
                bytes
            );
        }
    }

    #[tokio::test]
    async fn an_unreadable_sheet_keeps_paths_that_cannot_be_proven_stale() {
        let (tmp, root) = project();
        std::fs::remove_file(tmp.path().join("mid.kicad_sch")).unwrap();
        let leaf = tmp.path().join("leaf.kicad_sch");

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": root.display().to_string(), "sheet_file": "leaf.kicad_sch",
                   "sheet_name": "Leaf"}),
        )
        .await;
        assert!(!failed, "{body}");

        let kept = [
            format!("/{ROOT}/{DELETED_LEAF}"),
            format!("/{ROOT}/{}", sheet_uuid(&root, "Leaf")),
        ];
        assert_eq!(recorded(&leaf), vec![("R3".to_owned(), demo(&kept))]);
    }

    #[tokio::test]
    async fn a_duplicate_is_keyed_to_its_own_sheet_only() {
        let (tmp, root) = project();

        let (failed, body) = served(
            "duplicate_sheet",
            json!({"schematic": root.display().to_string(), "source_sheet_name": "Child",
                   "new_sheet_name": "Copy", "new_file": "copy.kicad_sch"}),
        )
        .await;
        assert!(!failed, "{body}");

        let copy = tmp.path().join("copy.kicad_sch");
        let live = format!("/{ROOT}/{}", sheet_uuid(&root, "Copy"));
        assert_eq!(recorded(&copy), vec![("R1".to_owned(), demo(&[live]))]);
        writable(&copy).unwrap();
    }

    // ─── The files below a placed or deleted sheet (#126) ──────────────────

    /// The nested fixture (`tests/fixtures/annotate_nested_hierarchy/README.md`):
    /// the root places `bank.kicad_sch` as north and south, and that file
    /// places `cell.kicad_sch` as east and west, so each bank symbol records
    /// two paths and each cell symbol four, under the project `nested_pages`.
    fn nested_project() -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let source =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/annotate_nested_hierarchy");
        let tmp = TempDir::new().unwrap();
        for entry in std::fs::read_dir(&source).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name.to_string_lossy().ends_with(".md") {
                continue;
            }
            std::fs::copy(entry.path(), tmp.path().join(name)).unwrap();
        }
        let root = tmp.path().join("nested_pages.kicad_sch");
        let bank = tmp.path().join("bank.kicad_sch");
        let cell = tmp.path().join("cell.kicad_sch");
        (tmp, root, bank, cell)
    }

    const NESTED_ROOT: &str = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c";
    const NORTH: &str = "8cca053b-d9dc-44e3-a2d7-e24a663aa548";
    const SOUTH: &str = "ed5b7508-65bd-450d-b053-99de75ca07ff";
    const EAST: &str = "380650f1-fcab-4acf-8bbe-d7c7771fd834";
    const WEST: &str = "69a89bb1-464e-4f4e-948b-24cc8540975b";
    const BANK_SYMBOLS: usize = 7;
    const CELL_SYMBOLS: usize = 8;

    fn text_of(file: &Path) -> String {
        std::fs::read_to_string(file).unwrap()
    }

    /// Every `placement/leaf`.
    fn under(placements: &[String], leaves: &[&str]) -> Vec<String> {
        placements
            .iter()
            .flat_map(|placement| leaves.iter().map(move |leaf| format!("{placement}/{leaf}")))
            .collect()
    }

    /// Each of `file`'s `count` symbols records exactly `paths` under the
    /// nested project.
    fn each_records(file: &Path, count: usize, paths: &[String]) {
        let mut wanted: Vec<_> = paths
            .iter()
            .map(|path| ("nested_pages".to_owned(), path.clone()))
            .collect();
        wanted.sort();
        let recorded = recorded(file);
        assert_eq!(recorded.len(), count, "{}", file.display());
        for (reference, paths) in recorded {
            assert_eq!(paths, wanted, "{reference} in {}", file.display());
        }
    }

    /// Place `bank.kicad_sch` once more on the root, as `name`.
    async fn place_bank(root: &Path, name: &str) -> (bool, Value) {
        served(
            "add_hierarchical_sheet",
            json!({"schematic": root.display().to_string(), "sheet_file": "bank.kicad_sch",
                   "sheet_name": name, "x": 100.0, "y": 100.0}),
        )
        .await
    }

    /// `junk.kicad_sch` in `tmp`: a file cut off after its first line, which
    /// KiCad never writes, so no fixture can hold one.
    fn junk_file(tmp: &Path) -> &'static str {
        std::fs::write(tmp.join("junk.kicad_sch"), "(kicad_sch (version 20260306)").unwrap();
        "junk.kicad_sch"
    }

    /// Point bank's east at the junk file; west still places cell. Returns
    /// bank's text.
    fn break_east(tmp: &Path, bank: &Path) -> String {
        let junk = junk_file(tmp);
        let text = text_of(bank).replacen("\"cell.kicad_sch\"", &format!("\"{junk}\""), 1);
        std::fs::write(bank, &text).unwrap();
        text
    }

    #[tokio::test]
    async fn placing_a_file_that_holds_sheets_records_every_file_below_it() {
        let (_tmp, root, bank, cell) = nested_project();
        let (failed, body) = place_bank(&root, "middle").await;
        assert!(!failed, "{body}");
        assert_eq!(
            body["patched_symbol_instances"],
            BANK_SYMBOLS + CELL_SYMBOLS,
            "{body}"
        );
        let placements = [
            format!("{NESTED_ROOT}/{NORTH}"),
            format!("{NESTED_ROOT}/{SOUTH}"),
            format!("{NESTED_ROOT}/{}", sheet_uuid(&root, "middle")),
        ];
        each_records(&bank, BANK_SYMBOLS, &placements);
        each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST, WEST]));
        writable(&bank).unwrap();
        writable(&cell).unwrap();
    }

    #[tokio::test]
    async fn re_adding_a_sheet_keys_every_file_below_it_to_the_new_sheet() {
        let (_tmp, root, bank, cell) = nested_project();
        // south removed from the root alone, as an editor that knows nothing
        // of the records removes it: bank's and cell's symbols keep its paths.
        let command = SchematicCommand::delete_item(
            &text_of(&root),
            ItemId::new(SOUTH).unwrap(),
            "Delete south",
        )
        .unwrap();
        commit_command(&root, &command).unwrap();
        assert!(
            recorded(&cell)
                .iter()
                .all(|(_, paths)| paths.iter().any(|(_, path)| path.contains(SOUTH))),
            "the stale paths the add has to drop"
        );

        let (failed, body) = place_bank(&root, "south").await;
        assert!(!failed, "{body}");
        let south = sheet_uuid(&root, "south");
        assert_ne!(south, SOUTH, "a re-added sheet has a uuid of its own");
        let placements = [
            format!("{NESTED_ROOT}/{NORTH}"),
            format!("{NESTED_ROOT}/{south}"),
        ];
        each_records(&bank, BANK_SYMBOLS, &placements);
        each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST, WEST]));
        writable(&bank).unwrap();
        writable(&cell).unwrap();
    }

    #[tokio::test]
    async fn deleting_a_sheet_unlinks_every_file_below_it() {
        let (_tmp, root, bank, cell) = nested_project();
        // north, not south: each Reference property shows south's designator,
        // eeschema's first instance in page order, and a record has to keep
        // naming it for the file to stay writable.
        let (failed, body) = served(
            "delete_sheet",
            json!({"schematic": root.display().to_string(), "sheet_name": "north"}),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(
            body["unlinked_symbol_instances"],
            BANK_SYMBOLS + CELL_SYMBOLS,
            "{body}"
        );
        let placements = [format!("{NESTED_ROOT}/{SOUTH}")];
        each_records(&bank, BANK_SYMBOLS, &placements);
        each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST, WEST]));
        writable(&bank).unwrap();
        writable(&cell).unwrap();
    }

    #[tokio::test]
    async fn a_file_below_the_placed_sheet_that_cannot_be_read_refuses_the_placement() {
        let (tmp, root, bank, cell) = nested_project();
        let bank_text = break_east(tmp.path(), &bank);
        let (root_before, cell_before) = (text_of(&root), text_of(&cell));

        let (failed, body) = place_bank(&root, "middle").await;
        assert!(failed, "{body}");
        assert!(body.to_string().contains("junk.kicad_sch"), "{body}");
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        let paths = body["error"]["paths"].as_array().unwrap();
        assert!(
            paths.len() == 1 && paths[0].as_str().unwrap().ends_with("junk.kicad_sch"),
            "{body}"
        );
        assert_eq!(text_of(&root), root_before, "nothing was written");
        assert_eq!(text_of(&bank), bank_text);
        assert_eq!(text_of(&cell), cell_before);
    }

    #[tokio::test]
    async fn deleting_a_sheet_unlinks_the_files_below_it_that_can_be_read() {
        let (tmp, root, bank, cell) = nested_project();
        break_east(tmp.path(), &bank);
        let cell_before = text_of(&cell);

        let (failed, body) = served(
            "delete_sheet",
            json!({"schematic": root.display().to_string(), "sheet_name": "south"}),
        )
        .await;
        assert!(!failed, "{body}");
        // bank's live paths are known, since the root's walk stops at bank;
        // cell's are not, since that walk meets the unreadable file, so cell
        // keeps its paths, as any file whose hierarchy cannot be read in full.
        assert_eq!(body["unlinked_symbol_instances"], BANK_SYMBOLS, "{body}");
        each_records(&bank, BANK_SYMBOLS, &[format!("{NESTED_ROOT}/{NORTH}")]);
        assert_eq!(text_of(&cell), cell_before);
    }

    #[tokio::test]
    async fn a_sheet_that_would_place_its_parent_is_refused() {
        let (tmp, root) = project();
        let mid = tmp.path().join("mid.kicad_sch");
        let (root_before, mid_before) = (text_of(&root), text_of(&mid));

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": mid.display().to_string(), "sheet_file": "demo.kicad_sch",
                   "sheet_name": "Loop"}),
        )
        .await;
        assert!(failed, "{body}");
        assert!(body.to_string().contains("its own parent"), "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "sheet_file", "{body}");
        assert_eq!(text_of(&root), root_before);
        assert_eq!(text_of(&mid), mid_before);
    }

    #[tokio::test]
    async fn a_repoint_onto_the_parents_ancestor_is_typed_and_writes_nothing() {
        let (_tmp, root, bank, _cell) = nested_project();
        let (root_before, bank_before) = (text_of(&root), text_of(&bank));

        let (failed, body) = served(
            "edit_sheet",
            json!({"schematic": bank, "sheet_name": "east",
                   "new_file": "nested_pages.kicad_sch"}),
        )
        .await;
        assert!(failed, "{body}");
        assert!(body.to_string().contains("its own parent"), "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "new_file", "{body}");
        assert_eq!(text_of(&root), root_before);
        assert_eq!(text_of(&bank), bank_before);
    }

    #[tokio::test]
    async fn a_repoint_onto_an_unreadable_hierarchy_is_typed_and_writes_nothing() {
        let (tmp, root, bank, _cell) = nested_project();
        let spare = tmp.path().join("spare.kicad_sch");
        std::fs::copy(&bank, &spare).unwrap();
        break_east(tmp.path(), &spare);
        let root_before = text_of(&root);

        let (failed, body) = served(
            "edit_sheet",
            json!({"schematic": root, "sheet_name": "south", "new_file": "spare.kicad_sch"}),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        let paths = body["error"]["paths"].as_array().unwrap();
        assert!(
            paths.len() == 1 && paths[0].as_str().unwrap().ends_with("junk.kicad_sch"),
            "{body}"
        );
        assert_eq!(text_of(&root), root_before);
    }

    #[tokio::test]
    async fn a_directory_as_the_child_sheet_is_an_invalid_argument() {
        let (tmp, root) = project();
        std::fs::create_dir(tmp.path().join("folder.kicad_sch")).unwrap();
        let root_before = text_of(&root);

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": root, "sheet_file": "folder.kicad_sch", "sheet_name": "Folder"}),
        )
        .await;
        assert!(failed, "{body}");
        assert!(body.to_string().contains("not a regular file"), "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "sheet_file", "{body}");
        assert_eq!(text_of(&root), root_before);
    }

    #[tokio::test]
    async fn a_missing_child_file_is_file_not_found() {
        let (tmp, root) = project();
        std::fs::remove_file(tmp.path().join("mid.kicad_sch")).unwrap();
        let root_before = text_of(&root);

        for (tool, arguments) in [
            (
                "duplicate_sheet",
                json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Copy", "new_file": "copy.kicad_sch"}),
            ),
            (
                "import_sheet_pins",
                json!({"schematic": root, "sheet_name": "Mid"}),
            ),
        ] {
            let (failed, body) = served(tool, arguments).await;
            assert!(failed, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
            assert!(
                body["error"]["path"]
                    .as_str()
                    .unwrap()
                    .ends_with("mid.kicad_sch"),
                "{tool}: {body}"
            );
            assert_eq!(text_of(&root), root_before, "{tool}");
        }
        assert!(!tmp.path().join("copy.kicad_sch").exists());
    }

    /// No tool builds a chain this deep, since `add_hierarchical_sheet`
    /// refuses a parent past the limit; the files are the blank template with
    /// the sheet block the tool writes, from `format_hierarchical_sheet`.
    #[tokio::test]
    async fn a_hierarchy_past_the_depth_limit_below_the_placed_sheet_is_refused() {
        let (tmp, root) = project();
        let last = super::MAX_HIERARCHY_DEPTH + 1;
        for index in 0..=last {
            let mut text = crate::tools::blank_schematic_template();
            if index < last {
                let block = format_hierarchical_sheet(HierarchicalSheetSpec {
                    name: "next",
                    file: &format!("chain{}.kicad_sch", index + 1),
                    x: 50.0,
                    y: 50.0,
                    width: 80.0,
                    height: 50.0,
                    project_name: "demo",
                    parent_instance_path: "/",
                    page: "2",
                });
                let closing = text.rfind("\n)").unwrap();
                text.insert_str(closing, &format!("\n{block}"));
            }
            std::fs::write(tmp.path().join(format!("chain{index}.kicad_sch")), text).unwrap();
        }
        let root_before = text_of(&root);

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({"schematic": root.display().to_string(), "sheet_file": "chain0.kicad_sch",
                   "sheet_name": "Chain"}),
        )
        .await;
        assert!(failed, "{body}");
        assert!(body.to_string().contains("deeper"), "{body}");
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(text_of(&root), root_before);
    }

    /// Where the root's walk cannot read the whole hierarchy, nothing proves a
    /// path stale, so each file below keeps what it records and gains the new
    /// paths, one per placement below the new sheet.
    #[tokio::test]
    async fn placing_a_file_adds_paths_where_the_hierarchy_cannot_be_read_in_full() {
        let (tmp, root, bank, cell) = nested_project();
        // south removed from the root alone, so bank and cell keep its paths;
        // then a sheet on the root naming the junk file, which the root's walk
        // cannot read.
        let without_south = SchematicCommand::delete_item(
            &text_of(&root),
            ItemId::new(SOUTH).unwrap(),
            "Delete south",
        )
        .unwrap();
        commit_command(&root, &without_south).unwrap();
        let junk = format_hierarchical_sheet(HierarchicalSheetSpec {
            name: "junk",
            file: junk_file(tmp.path()),
            x: 150.0,
            y: 150.0,
            width: 80.0,
            height: 50.0,
            project_name: "nested_pages",
            parent_instance_path: NESTED_ROOT,
            page: "9",
        });
        let with_junk =
            SchematicCommand::insert_item(&text_of(&root), junk, ItemAnchor::BeforeFooter, "Junk")
                .unwrap();
        commit_command(&root, &with_junk).unwrap();

        let (failed, body) = place_bank(&root, "middle").await;
        assert!(!failed, "{body}");
        assert_eq!(
            body["patched_symbol_instances"],
            BANK_SYMBOLS + CELL_SYMBOLS,
            "{body}"
        );
        let middle = [format!("{NESTED_ROOT}/{}", sheet_uuid(&root, "middle"))];
        let kept = [
            format!("{NESTED_ROOT}/{NORTH}"),
            format!("{NESTED_ROOT}/{SOUTH}"),
        ];
        each_records(&bank, BANK_SYMBOLS, &[kept.as_slice(), &middle].concat());
        each_records(
            &cell,
            CELL_SYMBOLS,
            &[under(&kept, &[EAST, WEST]), under(&middle, &[EAST, WEST])].concat(),
        );
    }

    #[tokio::test]
    async fn edit_sheet_new_file_relinks_both_old_and_new_files() {
        let (tmp, root) = project();
        let shared = tmp.path().join("shared.kicad_sch");
        let leaf = tmp.path().join("leaf.kicad_sch");
        let shared_a = sheet_uuid(&root, "Shared A");

        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_name": "Shared A",
                "new_file": "leaf.kicad_sch"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["changed"], json!(true), "{body}");
        assert_eq!(body["sheet"]["file"], json!("leaf.kicad_sch"), "{body}");
        // R2 loses its Shared A path and R3 takes it in place of the deleted sheet.
        assert_eq!(body["relinked_symbol_instances"], json!(2), "{body}");

        assert_eq!(
            recorded(&shared),
            vec![("R2".to_owned(), demo(&[format!("/{ROOT}/{SHARED_B}")]))]
        );
        assert_eq!(
            recorded(&leaf),
            vec![("R3".to_owned(), demo(&[format!("/{ROOT}/{shared_a}")]))]
        );
        assert!(!text_of(&leaf).contains(DELETED_LEAF));
        writable(&shared).unwrap();
        writable(&leaf).unwrap();

        for file in [&shared, &leaf] {
            let (failed, body) = served(
                "add_schematic_net_label",
                json!({
                    "schematic": file.display().to_string(),
                    "net": "SIG",
                    "x": 50.8,
                    "y": 50.8
                }),
            )
            .await;
            assert!(!failed, "{}: {body}", file.display());
        }
    }

    #[tokio::test]
    async fn nested_parent_defaults_project_name_across_edit_hierarchy_and_renumber() {
        let (tmp, _root) = project();
        let mid = tmp.path().join("mid.kicad_sch");
        let (failed, added) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": mid.display().to_string(),
                "sheet_file": "leaf.kicad_sch",
                "sheet_name": "Leaf"
            }),
        )
        .await;
        assert!(!failed, "{added}");
        let expected_page = added["sheet"]["page"].clone();
        assert!(expected_page.is_string(), "{added}");

        let (failed, edited) = served(
            "edit_sheet",
            json!({
                "schematic": mid.display().to_string(),
                "sheet_name": "Leaf",
                "new_name": "Leaf Renamed"
            }),
        )
        .await;
        assert!(!failed, "{edited}");
        assert_eq!(edited["sheet"]["page"], expected_page, "{edited}");

        let (failed, tree) = served(
            "get_sheet_hierarchy",
            json!({ "schematic": mid.display().to_string() }),
        )
        .await;
        assert!(!failed, "{tree}");
        assert_eq!(tree["children"][0]["page"], expected_page, "{tree}");

        let (failed, renumbered) = served(
            "renumber_sheet_pages",
            json!({ "schematic": mid.display().to_string() }),
        )
        .await;
        assert!(!failed, "{renumbered}");
        let written = std::fs::read_to_string(&mid).unwrap();
        assert!(
            written.contains("(dnp no)\n\t\t(fields_autoplaced yes)"),
            "renumber_sheet_pages must keep the KiCad sheet flag after dnp"
        );
        let leaf_uuid = sheet_uuid(&mid, "Leaf Renamed");
        assert_eq!(
            renumbered["pages"][0]["path"],
            json!(format!("/{ROOT}/{MID}/{leaf_uuid}")),
            "{renumbered}"
        );
        let saved_mid = cse::Schematic::load(&mid).unwrap();
        let leaf_sheet = saved_mid.sheets.by_name("Leaf Renamed").unwrap();
        assert_eq!(
            leaf_sheet.page_at("demo", &format!("/{ROOT}/{MID}")),
            Some("2")
        );
        assert_eq!(leaf_sheet.page("mid"), None);
    }

    #[tokio::test]
    async fn edit_sheet_new_file_relinks_every_file_below_both_targets_including_shared_descendant()
    {
        let (tmp, root, bank, cell) = nested_project();
        // `alt.kicad_sch` also places `cell.kicad_sch` as `east` and `west`.
        let alt = tmp.path().join("alt.kicad_sch");
        std::fs::write(&alt, text_of(&bank)).unwrap();
        let alt_east = sheet_uuid(&alt, "east");
        let alt_west = sheet_uuid(&alt, "west");

        // Repoint `north` (not `south`: each `Reference` in `bank` and `cell`
        // shows `south`'s designator, so `south` must stay for `writable` to pass)
        // from `bank.kicad_sch` to `alt.kicad_sch`.
        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_name": "north",
                "new_file": "alt.kicad_sch"
            }),
        )
        .await;
        assert!(!failed, "{body}");

        each_records(&bank, BANK_SYMBOLS, &[format!("{NESTED_ROOT}/{SOUTH}")]);
        each_records(&alt, BANK_SYMBOLS, &[format!("{NESTED_ROOT}/{NORTH}")]);
        each_records(
            &cell,
            CELL_SYMBOLS,
            &[
                under(&[format!("{NESTED_ROOT}/{SOUTH}")], &[EAST, WEST]),
                under(&[format!("{NESTED_ROOT}/{NORTH}")], &[&alt_east, &alt_west]),
            ]
            .concat(),
        );
        writable(&bank).unwrap();
        writable(&cell).unwrap();
    }

    #[tokio::test]
    async fn edit_sheet_new_file_leaves_unplaced_old_file_untouched() {
        let (tmp, root) = project();
        let child = tmp.path().join("child.kicad_sch");
        let leaf = tmp.path().join("leaf.kicad_sch");
        let child_before = std::fs::read(&child).unwrap();
        let child_uuid = sheet_uuid(&root, "Child");

        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_name": "Child",
                "new_file": "leaf.kicad_sch"
            }),
        )
        .await;
        assert!(!failed, "{body}");

        assert_eq!(std::fs::read(&child).unwrap(), child_before);
        assert_eq!(body["relinked_symbol_instances"], json!(1), "{body}");
        assert_eq!(
            recorded(&leaf),
            vec![("R3".to_owned(), demo(&[format!("/{ROOT}/{child_uuid}")]))]
        );
        writable(&leaf).unwrap();
    }

    #[tokio::test]
    async fn edit_sheet_new_file_inside_reused_parent_updates_all_placements() {
        let (tmp, _root, bank, cell) = nested_project();
        let spare = tmp.path().join("spare.kicad_sch");
        std::fs::write(&spare, text_of(&cell)).unwrap();

        // Repoint `west` (keeping `east`, whose `south/east` designators match
        // `cell.kicad_sch`'s `Reference` properties) to `spare.kicad_sch`.
        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": bank.display().to_string(),
                "sheet_name": "west",
                "new_file": "spare.kicad_sch"
            }),
        )
        .await;
        assert!(!failed, "{body}");

        let placements = [
            format!("{NESTED_ROOT}/{NORTH}"),
            format!("{NESTED_ROOT}/{SOUTH}"),
        ];
        each_records(&cell, CELL_SYMBOLS, &under(&placements, &[EAST]));
        each_records(&spare, CELL_SYMBOLS, &under(&placements, &[WEST]));
        writable(&cell).unwrap();
    }

    #[tokio::test]
    async fn edit_sheet_new_file_refuses_invalid_missing_cyclic_unreadable_or_wrong_project_without_writing(
    ) {
        let (tmp, root) = project();
        let mid = tmp.path().join("mid.kicad_sch");
        let shared = tmp.path().join("shared.kicad_sch");
        let leaf = tmp.path().join("leaf.kicad_sch");

        // Create a sub-sheet that places `demo.kicad_sch` to test multi-hop cycle.
        let loop_sub = tmp.path().join("loop_sub.kicad_sch");
        let mut loop_text = crate::tools::blank_schematic_template();
        let block = format_hierarchical_sheet(HierarchicalSheetSpec {
            name: "back",
            file: "demo.kicad_sch",
            x: 50.0,
            y: 50.0,
            width: 80.0,
            height: 50.0,
            project_name: "demo",
            parent_instance_path: "/",
            page: "2",
        });
        let closing = loop_text.rfind("\n)").unwrap();
        loop_text.insert_str(closing, &format!("\n{block}"));
        std::fs::write(&loop_sub, loop_text).unwrap();

        // Create a sub-sheet that points to an unreadable junk file.
        let bad_parent = tmp.path().join("bad_parent.kicad_sch");
        let mut bad_text = crate::tools::blank_schematic_template();
        let bad_block = format_hierarchical_sheet(HierarchicalSheetSpec {
            name: "broken",
            file: junk_file(tmp.path()),
            x: 50.0,
            y: 50.0,
            width: 80.0,
            height: 50.0,
            project_name: "demo",
            parent_instance_path: "/",
            page: "2",
        });
        let closing = bad_text.rfind("\n)").unwrap();
        bad_text.insert_str(closing, &format!("\n{bad_block}"));
        std::fs::write(&bad_parent, bad_text).unwrap();

        // Create a directory named like a schematic to test non-regular file refusal.
        std::fs::create_dir(tmp.path().join("dir.kicad_sch")).unwrap();

        let snapshot = || {
            [&root, &mid, &shared, &leaf, &loop_sub, &bad_parent]
                .into_iter()
                .map(|p| std::fs::read(p).unwrap())
                .collect::<Vec<_>>()
        };
        let before = snapshot();

        for (args, expected_kind, expected_field, expected_msg) in [
            (
                json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "missing.kicad_sch", "new_name": "ShouldNotWrite"}),
                Some("invalid_argument"),
                Some("new_file"),
                Some("does not exist"),
            ),
            (
                json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "../escape.kicad_sch"}),
                Some("invalid_argument"),
                Some("new_file"),
                None,
            ),
            (
                json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "demo.kicad_sch"}),
                Some("invalid_argument"),
                Some("new_file"),
                None,
            ),
            (
                json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "dir.kicad_sch"}),
                Some("invalid_argument"),
                Some("new_file"),
                Some("not a regular file"),
            ),
            (
                json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "loop_sub.kicad_sch"}),
                None,
                None,
                None,
            ),
            (
                json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "bad_parent.kicad_sch"}),
                None,
                None,
                None,
            ),
            (
                json!({"schematic": root.display().to_string(), "sheet_name": "Shared A",
                       "new_file": "leaf.kicad_sch", "project_name": "other"}),
                Some("invalid_argument"),
                Some("project_name"),
                None,
            ),
        ] {
            let (failed, body) = served("edit_sheet", args.clone()).await;
            assert!(failed, "{args}: {body}");
            if let Some(kind) = expected_kind {
                assert_eq!(body["error"]["kind"], json!(kind), "{args}: {body}");
            }
            if let Some(field) = expected_field {
                assert_eq!(body["error"]["field"], json!(field), "{args}: {body}");
            }
            if let Some(msg) = expected_msg {
                assert!(body.to_string().contains(msg), "{args}: {body}");
            }
            assert_eq!(snapshot(), before, "nothing written for {args}");
        }
    }

    #[tokio::test]
    async fn edit_sheet_new_file_refuses_kicad_editor_lock_without_writing() {
        let (tmp, root) = project();
        let shared = tmp.path().join("shared.kicad_sch");
        let leaf = tmp.path().join("leaf.kicad_sch");
        let before: Vec<_> = [&root, &shared, &leaf]
            .into_iter()
            .map(|p| std::fs::read(p).unwrap())
            .collect();
        std::fs::write(tmp.path().join("~demo.kicad_sch.lck"), "").unwrap();

        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_name": "Shared A",
                "new_file": "leaf.kicad_sch"
            }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
        let after: Vec<_> = [&root, &shared, &leaf]
            .into_iter()
            .map(|p| std::fs::read(p).unwrap())
            .collect();
        assert_eq!(after, before);
    }

    #[tokio::test]
    async fn edit_sheet_new_file_succeeds_when_old_file_is_missing_on_disk() {
        let (tmp, root) = project();
        let child = tmp.path().join("child.kicad_sch");
        let leaf = tmp.path().join("leaf.kicad_sch");
        std::fs::remove_file(&child).unwrap();
        let child_uuid = sheet_uuid(&root, "Child");

        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_name": "Child",
                "new_file": "leaf.kicad_sch"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(
            recorded(&leaf),
            vec![("R3".to_owned(), demo(&[format!("/{ROOT}/{child_uuid}")]))]
        );
        writable(&leaf).unwrap();
    }

    #[tokio::test]
    async fn edit_sheet_new_file_adds_paths_when_sibling_hierarchy_is_unreadable() {
        let (tmp, root) = project();
        std::fs::remove_file(tmp.path().join("mid.kicad_sch")).unwrap();
        let leaf = tmp.path().join("leaf.kicad_sch");
        let shared = tmp.path().join("shared.kicad_sch");
        let shared_before = std::fs::read(&shared).unwrap();
        let shared_a = sheet_uuid(&root, "Shared A");

        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_name": "Shared A",
                "new_file": "leaf.kicad_sch"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        // Because `mid.kicad_sch` is missing, `live_paths_of` is `None`:
        // `leaf` keeps its existing path and gains `Shared A`, while `shared`
        // keeps its paths until the hierarchy is readable in full.
        assert_eq!(
            recorded(&leaf),
            vec![(
                "R3".to_owned(),
                demo(&[
                    format!("/{ROOT}/{DELETED_LEAF}"),
                    format!("/{ROOT}/{shared_a}"),
                ])
            )]
        );
        assert_eq!(std::fs::read(&shared).unwrap(), shared_before);
    }

    #[tokio::test]
    async fn edit_sheet_and_renumber_refuse_wrong_project_name_and_reused_renumber() {
        let (tmp, root) = project();
        let mid = tmp.path().join("mid.kicad_sch");
        let (failed, _) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": mid.display().to_string(),
                "sheet_file": "leaf.kicad_sch",
                "sheet_name": "Leaf"
            }),
        )
        .await;
        assert!(!failed);
        let mid_before = std::fs::read(&mid).unwrap();

        let (failed, body) = served(
            "edit_sheet",
            json!({
                "schematic": mid.display().to_string(),
                "sheet_name": "Leaf",
                "new_name": "Other",
                "project_name": "wrong"
            }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!("project_name"), "{body}");
        assert_eq!(std::fs::read(&mid).unwrap(), mid_before);

        let (failed, body) = served(
            "renumber_sheet_pages",
            json!({
                "schematic": mid.display().to_string(),
                "project_name": "wrong"
            }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert_eq!(body["error"]["field"], json!("project_name"), "{body}");
        assert_eq!(std::fs::read(&mid).unwrap(), mid_before);

        // Removing an unrelated sibling does not break `edit_sheet` without `new_file`
        // or `get_sheet_hierarchy` on the root.
        std::fs::remove_file(tmp.path().join("child.kicad_sch")).unwrap();
        let (failed, edited) = served(
            "edit_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_name": "Mid",
                "new_name": "Mid Renamed"
            }),
        )
        .await;
        assert!(!failed, "{edited}");
        assert_eq!(edited["sheet"]["page"], json!("5"), "{edited}");

        let (failed, tree) = served(
            "get_sheet_hierarchy",
            json!({ "schematic": root.display().to_string() }),
        )
        .await;
        assert!(!failed, "{tree}");
        assert_eq!(tree["children"][2]["error"], "child file not found on disk");
        assert_eq!(tree["children"][0]["page"], json!("5"), "{tree}");
        assert_eq!(
            tree["children"][0]["children"][0]["page"],
            json!("6"),
            "{tree}"
        );

        // Calling `renumber_sheet_pages` on a reused child sheet is refused.
        let (_tmp2, _root2, bank, _cell) = nested_project();
        let bank_before = std::fs::read(&bank).unwrap();
        let (failed, body) = served(
            "renumber_sheet_pages",
            json!({ "schematic": bank.display().to_string() }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
        assert!(body.to_string().contains("placed 2 times"), "{body}");
        assert_eq!(std::fs::read(&bank).unwrap(), bank_before);
    }

    #[tokio::test]
    async fn add_and_duplicate_nested_sheets_allocate_project_wide_free_pages() {
        let (tmp, root) = project();
        let mid = tmp.path().join("mid.kicad_sch");

        // `demo.kicad_sch` already uses pages 2 (Child), 3 (Shared A),
        // 4 (Shared B) and 5 (Mid). Adding Leaf inside `mid.kicad_sch` must
        // get page 6, not collide with page 2.
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": mid.display().to_string(),
                "sheet_file": "leaf.kicad_sch",
                "sheet_name": "Leaf"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!("6"), "{body}");
        let mid_sch = cse::Schematic::load(&mid).unwrap();
        assert_eq!(
            mid_sch
                .sheets
                .by_name("Leaf")
                .unwrap()
                .page_at("demo", &format!("/{ROOT}/{MID}")),
            Some("6")
        );

        // Adding a sibling sheet to the root must skip page 6 used inside `mid`.
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_file": "extra.kicad_sch",
                "sheet_name": "Extra"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!("7"), "{body}");

        // Duplicating `Leaf` inside `mid.kicad_sch` must skip page 7 used on the root.
        let (failed, body) = served(
            "duplicate_sheet",
            json!({
                "schematic": mid.display().to_string(),
                "source_sheet_name": "Leaf",
                "new_sheet_name": "Leaf Copy",
                "new_file": "leaf_copy.kicad_sch"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!("8"), "{body}");
        let mid_sch = cse::Schematic::load(&mid).unwrap();
        assert_eq!(
            mid_sch
                .sheets
                .by_name("Leaf Copy")
                .unwrap()
                .page_at("demo", &format!("/{ROOT}/{MID}")),
            Some("8")
        );
    }

    #[tokio::test]
    async fn add_hierarchical_sheet_fills_gaps_and_skips_reused_child_and_duplicate_pages() {
        // `annotate_nested_hierarchy` has pages:
        //   root: south=2, north=10
        //   bank (reused): east={3, 12}, west={4, 11}
        // First free positive page >= 2 is 5 (not 11, which collides with west under north).
        let (_tmp, root, _bank, _cell) = nested_project();
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_file": "aux_a.kicad_sch",
                "sheet_name": "Aux A"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!("5"), "{body}");

        // Fill the rest of the gap (6, 7, 8, 9), then verify the next page skips
        // north=10 AND bank's reused-child pages west=11, east=12 -> gets 13.
        for (idx, expected) in ["6", "7", "8", "9", "13"].into_iter().enumerate() {
            let (failed, body) = served(
                "add_hierarchical_sheet",
                json!({
                    "schematic": root.display().to_string(),
                    "sheet_file": format!("aux_{idx}.kicad_sch"),
                    "sheet_name": format!("Aux {idx}")
                }),
            )
            .await;
            assert!(!failed, "{body}");
            assert_eq!(body["sheet"]["page"], json!(expected), "{body}");
        }

        // Duplicate existing pages: if a hierarchy already has two sheets claiming page 2,
        // a newly added nested sheet still skips 2..=4 and picks the first free page (5).
        let (tmp2, root2) = project();
        let mid2 = tmp2.path().join("mid.kicad_sch");
        let root_text = std::fs::read_to_string(&root2).unwrap();
        // Change Mid's page from "5" to "2" to create a pre-existing duplicate page "2".
        let dup_text = root_text.replacen("(page \"5\")", "(page \"2\")", 1);
        assert_ne!(root_text, dup_text);
        std::fs::write(&root2, dup_text).unwrap();

        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": mid2.display().to_string(),
                "sheet_file": "leaf.kicad_sch",
                "sheet_name": "Leaf"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!("5"), "{body}");
    }

    #[tokio::test]
    async fn add_hierarchical_sheet_refuses_cyclic_missing_and_ambiguous_hierarchies() {
        // 1. Cyclic hierarchy (`demo -> mid -> demo`) must be refused before writing.
        {
            let (tmp, root) = project();
            let mid = tmp.path().join("mid.kicad_sch");
            let mid_text = std::fs::read_to_string(&mid).unwrap();
            let cycle_block = format_hierarchical_sheet(HierarchicalSheetSpec {
                name: "BackToRoot",
                file: "demo.kicad_sch",
                x: 25.4,
                y: 25.4,
                width: 25.4,
                height: 12.7,
                project_name: "demo",
                parent_instance_path: &format!("/{ROOT}/{MID}"),
                page: "6",
            });
            let cmd = SchematicCommand::insert_item(
                &mid_text,
                cycle_block,
                ItemAnchor::BeforeFooter,
                "Insert cycle for test",
            )
            .unwrap();
            let (cyclic_mid, _) = super::prepare_command(&mid, &mid_text, &cmd).unwrap();
            std::fs::write(&mid, &cyclic_mid).unwrap();
            let root_before = std::fs::read(&root).unwrap();

            let (failed, body) = served(
                "add_hierarchical_sheet",
                json!({
                    "schematic": root.display().to_string(),
                    "sheet_file": "new_sheet.kicad_sch",
                    "sheet_name": "NewSheet"
                }),
            )
            .await;
            assert!(failed, "{body}");
            assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
            assert!(
                body.to_string().to_lowercase().contains("cycle"),
                "expected cycle error, got: {body}"
            );
            assert_eq!(std::fs::read(&root).unwrap(), root_before);
            assert!(!tmp.path().join("new_sheet.kicad_sch").exists());
        }

        // 2. Missing sibling sheet when adding to a nested parent is refused with conflict.
        {
            let (tmp, _root) = project();
            let mid = tmp.path().join("mid.kicad_sch");
            std::fs::remove_file(tmp.path().join("child.kicad_sch")).unwrap();
            let mid_before = std::fs::read(&mid).unwrap();

            let (failed, body) = served(
                "add_hierarchical_sheet",
                json!({
                    "schematic": mid.display().to_string(),
                    "sheet_file": "leaf.kicad_sch",
                    "sheet_name": "Leaf"
                }),
            )
            .await;
            assert!(failed, "{body}");
            assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
            assert_eq!(std::fs::read(&mid).unwrap(), mid_before);
        }

        // 3. Ambiguous ownership (two projects placing `mid.kicad_sch`) is refused with conflict.
        {
            let (tmp, root) = project();
            let mid = tmp.path().join("mid.kicad_sch");
            std::fs::copy(
                tmp.path().join("demo.kicad_pro"),
                tmp.path().join("other.kicad_pro"),
            )
            .unwrap();
            std::fs::copy(&root, tmp.path().join("other.kicad_sch")).unwrap();
            let mid_before = std::fs::read(&mid).unwrap();

            let (failed, body) = served(
                "add_hierarchical_sheet",
                json!({
                    "schematic": mid.display().to_string(),
                    "sheet_file": "leaf.kicad_sch",
                    "sheet_name": "Leaf"
                }),
            )
            .await;
            assert!(failed, "{body}");
            assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
            assert_eq!(std::fs::read(&mid).unwrap(), mid_before);
        }

        // 4. Reused child parent (`bank.kicad_sch` placed twice) is refused with invalid_argument.
        {
            let (_tmp, _root, bank, _cell) = nested_project();
            let bank_before = std::fs::read(&bank).unwrap();

            let (failed, body) = served(
                "add_hierarchical_sheet",
                json!({
                    "schematic": bank.display().to_string(),
                    "sheet_file": "extra.kicad_sch",
                    "sheet_name": "Extra"
                }),
            )
            .await;
            assert!(failed, "{body}");
            assert_eq!(body["error"]["kind"], json!("invalid_argument"), "{body}");
            assert_eq!(std::fs::read(&bank).unwrap(), bank_before);
        }
    }

    #[test]
    fn verify_committed_sheet_reports_uncertain_on_wrong_page_or_missing_sheet() {
        let (_tmp, root) = project();
        let child_uuid = sheet_uuid(&root, "Child");
        let root_path = format!("/{ROOT}");

        // Child records page "2"; expecting "2" succeeds and returns its committed JSON.
        let ok = super::verify_committed_sheet(
            &root,
            &child_uuid,
            "demo",
            &root_path,
            "2",
            "add_hierarchical_sheet",
        )
        .unwrap();
        assert_eq!(ok["page"], json!("2"));

        // If the committed file recorded page "2" (what `main` wrote) when "6" was expected,
        // readback reports `mutation_outcome_uncertain`.
        let err = super::verify_committed_sheet(
            &root,
            &child_uuid,
            "demo",
            &root_path,
            "6",
            "add_hierarchical_sheet",
        )
        .unwrap_err();
        let raw = serde_json::to_value(&err).unwrap();
        let body: Value =
            serde_json::from_str(raw["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            body["error"]["kind"],
            json!("mutation_outcome_uncertain"),
            "{body}"
        );

        // Missing sheet UUID on readback also reports `mutation_outcome_uncertain`.
        let missing = super::verify_committed_sheet(
            &root,
            "00000000-0000-0000-0000-000000000000",
            "demo",
            &root_path,
            "6",
            "add_hierarchical_sheet",
        )
        .unwrap_err();
        let raw = serde_json::to_value(&missing).unwrap();
        let body: Value =
            serde_json::from_str(raw["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(
            body["error"]["kind"],
            json!("mutation_outcome_uncertain"),
            "{body}"
        );
    }

    #[tokio::test]
    async fn page_allocation_handles_multi_top_level_sheets_legacy_records_and_non_numeric_pages() {
        // 1. Multi-top-level-sheet project: pages used by a second top-level sheet
        //    (including its own `sheet_instances` page) are skipped, and an unreadable
        //    second top-level sheet refuses the write.
        let (tmp, root) = project();
        let second = tmp.path().join("second.kicad_sch");
        let second_text = super::ensure_hierarchy_root_footer(
            &copperpour_sexp::schematic::format_blank_schematic(),
        )
        .unwrap()
        .replacen("(page \"1\")", "(page \"6\")", 1);
        assert!(second_text.contains("(page \"6\")"), "{second_text}");
        std::fs::write(&second, &second_text).unwrap();
        let second_uuid = cse::Schematic::load(&second).unwrap().uuid.unwrap();
        let pro_path = tmp.path().join("demo.kicad_pro");
        let mut settings: Value =
            serde_json::from_str(&std::fs::read_to_string(&pro_path).unwrap()).unwrap();
        settings["schematic"]["top_level_sheets"] = json!([
            { "uuid": ROOT, "name": "demo", "filename": "demo.kicad_sch" },
            { "uuid": second_uuid, "name": "second", "filename": "second.kicad_sch" }
        ]);
        std::fs::write(&pro_path, serde_json::to_string_pretty(&settings).unwrap()).unwrap();

        // demo uses 2..=5, second's own sheet_instances claims 6 -> new sheet gets 7.
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_file": "extra.kicad_sch",
                "sheet_name": "Extra"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!("7"), "{body}");

        // Making the second top-level sheet unreadable refuses adding to root without writing.
        std::fs::write(&second, "(kicad_sch broken").unwrap();
        let root_before = std::fs::read(&root).unwrap();
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": root.display().to_string(),
                "sheet_file": "extra2.kicad_sch",
                "sheet_name": "Extra2"
            }),
        )
        .await;
        assert!(failed, "{body}");
        assert_eq!(body["error"]["kind"], json!("conflict"), "{body}");
        assert_eq!(std::fs::read(&root).unwrap(), root_before);

        // 2. Legacy `(project "" (path "/" (page "2")))` and non-numeric/zero pages:
        //    legacy page "2" is respected, while "2a" and "0" are safely ignored.
        let (tmp2, root2) = project();
        let root2_text = std::fs::read_to_string(&root2)
            .unwrap()
            .replacen(
                &format!("(project \"demo\"\n\t\t\t\t(path \"/{ROOT}\"\n\t\t\t\t\t(page \"2\")"),
                "(project \"\"\n\t\t\t\t(path \"/\"\n\t\t\t\t\t(page \"2\")",
                1,
            )
            .replacen("(page \"3\")", "(page \"2a\")", 1)
            .replacen("(page \"4\")", "(page \"0\")", 1);
        std::fs::write(&root2, &root2_text).unwrap();
        let mid2 = tmp2.path().join("mid.kicad_sch");

        // Used positive pages are now {2 (legacy), 5 (Mid)}, so first free is 3.
        let (failed, body) = served(
            "add_hierarchical_sheet",
            json!({
                "schematic": mid2.display().to_string(),
                "sheet_file": "leaf.kicad_sch",
                "sheet_name": "Leaf"
            }),
        )
        .await;
        assert!(!failed, "{body}");
        assert_eq!(body["sheet"]["page"], json!("3"), "{body}");
    }
}

#[cfg(test)]
mod saved_hierarchy_tests {
    use super::{
        compare_page_numbers, load_saved_hierarchy, natural_compare, page_as_integer,
        read_page_number, saved_sheet_instances,
    };
    use std::cmp::Ordering::{Equal, Greater, Less};

    /// One visit per recorded page, in walk order; visit `i` has file `i`.
    fn visits(recorded: &[Option<&str>]) -> Vec<(String, usize, Option<String>)> {
        recorded
            .iter()
            .enumerate()
            .map(|(i, page)| (format!("/{i}"), i, page.map(str::to_string)))
            .collect()
    }

    /// The instances built from `recorded`, as (file, page, sheet number).
    #[track_caller]
    fn assert_repaired(recorded: &[Option<&str>], expected: &[(usize, &str, i64)]) {
        let instances = saved_sheet_instances(visits(recorded));
        let got: Vec<(usize, &str, i64)> = instances
            .iter()
            .map(|i| (i.file, i.page.as_str(), i.sheet_number))
            .collect();
        assert_eq!(got, expected);
    }

    #[test]
    fn a_page_record_is_read_without_whitespace() {
        assert_eq!(read_page_number(""), "#");
        assert_eq!(read_page_number(" 1\r\n\t2 "), "12");
        assert_eq!(read_page_number(" "), "", "only an empty record is #");
        assert_eq!(read_page_number("A.1"), "A.1");
    }

    #[test]
    fn a_page_is_an_integer_only_when_all_of_it_is() {
        assert_eq!(page_as_integer("+3"), Some(3));
        assert_eq!(page_as_integer("-1"), Some(-1));
        assert_eq!(page_as_integer("007"), Some(7));
        assert_eq!(page_as_integer("9223372036854775807"), Some(i64::MAX));
        for page in ["", " 3", "3 ", "3a", "+", "-", "#", "9223372036854775808"] {
            assert_eq!(page_as_integer(page), None, "{page:?}");
        }
    }

    #[test]
    fn natural_order_compares_digit_runs_by_value() {
        assert_eq!(natural_compare("A9", "A10"), Less);
        assert_eq!(natural_compare("a01", "a1"), Equal, "leading zeros");
        assert_eq!(natural_compare("x", "1"), Greater);
        assert_eq!(
            natural_compare("99999999999999999999", "100000000000000000000"),
            Less,
            "runs longer than any integer"
        );
        assert_eq!(natural_compare("a!", "a1"), Less, "! is below 1");
        assert_eq!(natural_compare("", ""), Equal);
        assert_eq!(natural_compare("", "A"), Less);
        assert_eq!(natural_compare("é", "z"), Greater, "by code point");
    }

    #[test]
    fn integer_pages_come_before_every_other_page() {
        assert_eq!(compare_page_numbers("A", "A"), Equal);
        assert_eq!(compare_page_numbers("99", ""), Less);
        assert_eq!(compare_page_numbers("", "1"), Greater);
        assert_eq!(compare_page_numbers("+3", "3"), Equal);
        assert_eq!(
            compare_page_numbers("", "A"),
            Less,
            "the empty page is a name"
        );
        assert_eq!(compare_page_numbers("a1", "a01"), Equal);
    }

    #[test]
    fn empty_pages_are_numbered_in_walk_order() {
        assert_repaired(
            &[None, None, None],
            &[(0, "1", 1), (1, "2", 2), (2, "3", 3)],
        );
    }

    #[test]
    fn a_repeated_page_stays_with_the_first_in_page_order() {
        let instances = saved_sheet_instances(visits(&[Some("2"), Some("2"), Some("1")]));
        let got: Vec<(&str, usize, Option<&str>, &str, i64)> = instances
            .iter()
            .map(|i| {
                (
                    i.path.as_str(),
                    i.file,
                    i.page_in_file.as_deref(),
                    i.page.as_str(),
                    i.sheet_number,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("/2", 2, Some("1"), "1", 1),
                ("/0", 0, Some("2"), "2", 2),
                ("/1", 1, Some("2"), "3", 3),
            ]
        );
    }

    #[test]
    fn a_given_page_skips_every_recorded_page() {
        assert_repaired(
            &[None, Some("1"), None, Some("3")],
            &[(1, "1", 1), (0, "2", 2), (3, "3", 3), (2, "4", 4)],
        );
        // "#" is a page like any other: kept once, sorted after the integers.
        assert_repaired(
            &[Some("#"), Some("1"), Some("#")],
            &[(1, "1", 1), (2, "2", 2), (0, "#", 3)],
        );
    }

    #[test]
    fn pages_repeat_only_as_identical_text() {
        assert_repaired(&[Some("2"), Some("02")], &[(0, "2", 2), (1, "02", 2)]);
        // "1" is not reserved by "01", so the empty page is given it; the
        // result ties go by walk order, not by the page order before repair.
        assert_repaired(&[Some("01"), None], &[(0, "01", 1), (1, "1", 1)]);
        assert_repaired(&[None, Some("01")], &[(0, "1", 1), (1, "01", 1)]);
    }

    #[test]
    fn a_page_that_is_no_integer_is_numbered_by_its_position() {
        assert_repaired(
            &[Some("10"), Some("A"), Some("5"), Some("A2")],
            &[(2, "5", 5), (0, "10", 10), (1, "A", 3), (3, "A2", 4)],
        );
        assert_repaired(
            &[Some("4294967297"), Some("2147483648"), Some("-7")],
            &[
                (2, "-7", -7),
                (1, "2147483648", -2147483648),
                (0, "4294967297", 1),
            ],
        );
    }

    #[test]
    fn pages_compare_as_eeschema_compares_them() {
        assert_eq!(compare_page_numbers("2", "10"), Less);
        assert_eq!(
            compare_page_numbers("10", "A"),
            Less,
            "numbers before names"
        );
        assert_eq!(compare_page_numbers("-1", "1"), Less, "a sign is a number");
        assert_eq!(compare_page_numbers("02", "2"), Equal);
        assert_eq!(
            compare_page_numbers("A9", "A10"),
            Less,
            "digit runs by value"
        );
        assert_eq!(
            natural_compare("B", "a"),
            Less,
            "case-sensitive, by code point"
        );
        assert_eq!(natural_compare("1.2", "1.10"), Less);
        assert_eq!(natural_compare("A", "A1"), Less, "a prefix sorts first");
        assert_eq!(natural_compare("A1b", "A1"), Greater);
    }

    #[test]
    fn a_nested_hierarchy_is_walked_in_eeschemas_page_order() {
        // The nested fixture: the root on page 1; bank as south (2) and north
        // (10); cell as east (3) and west (4) under south, west (11) and east
        // (12) under north. Each file is read once, in walk order. Every
        // instance's page is the one its parent's sheet block records for
        // that parent's own path: east's block lists north's page 12 first.
        let dir = tempfile::tempdir().unwrap();
        for (name, content) in [
            (
                "nested_pages.kicad_sch",
                include_str!(
                    "../../tests/fixtures/annotate_nested_hierarchy/nested_pages.kicad_sch"
                ),
            ),
            (
                "bank.kicad_sch",
                include_str!("../../tests/fixtures/annotate_nested_hierarchy/bank.kicad_sch"),
            ),
            (
                "cell.kicad_sch",
                include_str!("../../tests/fixtures/annotate_nested_hierarchy/cell.kicad_sch"),
            ),
        ] {
            std::fs::write(dir.path().join(name), content).unwrap();
        }
        let saved = load_saved_hierarchy(&dir.path().join("nested_pages.kicad_sch")).unwrap();
        let files: Vec<&str> = saved
            .files
            .iter()
            .map(|file| file.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            files,
            ["nested_pages.kicad_sch", "bank.kicad_sch", "cell.kicad_sch"]
        );
        let root = "/970f1adb-65bd-4ca9-bbaf-b939cab8549c";
        let north = format!("{root}/8cca053b-d9dc-44e3-a2d7-e24a663aa548");
        let south = format!("{root}/ed5b7508-65bd-450d-b053-99de75ca07ff");
        let (east, west) = (
            "/380650f1-fcab-4acf-8bbe-d7c7771fd834",
            "/69a89bb1-464e-4f4e-948b-24cc8540975b",
        );
        let (south_east, south_west) = (format!("{south}{east}"), format!("{south}{west}"));
        let (north_west, north_east) = (format!("{north}{west}"), format!("{north}{east}"));
        let got: Vec<(&str, Option<&str>, &str, usize, i64)> = saved
            .instances
            .iter()
            .map(|i| {
                (
                    i.path.as_str(),
                    i.page_in_file.as_deref(),
                    i.page.as_str(),
                    i.file,
                    i.sheet_number,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (root, Some("1"), "1", 0, 1),
                (south.as_str(), Some("2"), "2", 1, 2),
                (south_east.as_str(), Some("3"), "3", 2, 3),
                (south_west.as_str(), Some("4"), "4", 2, 4),
                (north.as_str(), Some("10"), "10", 1, 10),
                (north_west.as_str(), Some("11"), "11", 2, 11),
                (north_east.as_str(), Some("12"), "12", 2, 12),
            ]
        );
    }
}

/// `edit_sheet` and `edit_sheet_pin` on a KiCad-saved sheet with a pin on each
/// edge, through the served dispatch. Every expected coordinate is the one
/// KiCad 10.0.7 keeps when it resaves the tool's output (see the fixture's
/// README), not one computed by the code under test.
#[cfg(test)]
mod sheet_pin_resize_tests {
    use crate::mcp::handler::McpHandler;
    use crate::tools::project_file_writer_tests::{served_call, text_of};
    use crate::tools::ServerConfig;
    use copperpour_sexp::schematic::parse_at;
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};

    /// eeschema-saved; sheet `child` at (50.8, 50.8), 81.28 × 50.8, with `R`,
    /// `L`, `T` and `B` on its right, left, top and bottom edges.
    const ROOT: &str =
        include_str!("../../tests/fixtures/sheet_pin_resize/sheet_pin_resize.kicad_sch");
    const CHILD: &str = include_str!("../../tests/fixtures/sheet_pin_resize/child.kicad_sch");

    fn sheet() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sheet_pin_resize.kicad_sch");
        std::fs::write(&root, ROOT).unwrap();
        std::fs::write(dir.path().join("child.kicad_sch"), CHILD).unwrap();
        (dir, root)
    }

    async fn call(tool: &str, arguments: Value) -> Value {
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let result = served_call(&handler, tool, arguments).await;
        assert!(!result.is_error, "{:?}", result.content);
        serde_json::from_str(text_of(&result)).unwrap()
    }

    /// The `(at x y rotation)` the file holds for pin `name`, or for the
    /// `Sheetfile` caption when `name` is that.
    fn at_in_file(path: &Path, name: &str) -> (f64, f64, f64) {
        let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(path).unwrap()).unwrap();
        let sheet = tree.find("sheet").expect("one sheet");
        sheet
            .find_all("pin")
            .into_iter()
            .chain(sheet.find_all("property"))
            .find(|node| node.get(1).and_then(|n| n.as_str()) == Some(name))
            .and_then(parse_at)
            .unwrap_or_else(|| panic!("{name} not in the sheet"))
    }

    async fn resize(path: &Path, width: f64, height: f64) -> Value {
        let out = call(
            "edit_sheet",
            json!({ "schematic": path.display().to_string(), "sheet_name": "child",
                    "width": width, "height": height }),
        )
        .await;
        assert_eq!(out["changed_fields"], json!(["size"]), "{out}");
        out
    }

    /// The response's `sheet.pins`, as `[name, x, y]` in file order.
    fn reported_pins(out: &Value) -> Value {
        Value::Array(
            out["sheet"]["pins"]
                .as_array()
                .unwrap_or_else(|| panic!("no sheet.pins in {out}"))
                .iter()
                .map(|pin| json!([pin["name"], pin["x"], pin["y"]]))
                .collect(),
        )
    }

    async fn move_pin(path: &Path, pin: &str, x: f64, y: f64) -> Value {
        call(
            "edit_sheet_pin",
            json!({ "schematic": path.display().to_string(), "sheet_name": "child",
                    "pin_name": pin, "x": x, "y": y }),
        )
        .await
    }

    #[tokio::test]
    async fn editing_a_sheet_pin_keeps_kicads_pin_field_order() {
        let (_d, path) = sheet();
        move_pin(&path, "L", 132.08, 81.28).await;

        let original = copperpour_sexp::parse_sexp(ROOT).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        let saved = copperpour_sexp::parse_sexp(&written).unwrap();
        let original_pins = original.find("sheet").unwrap().find_all("pin");
        let saved_pins = saved.find("sheet").unwrap().find_all("pin");
        assert_eq!(saved_pins.len(), original_pins.len());

        for (before, after) in original_pins.into_iter().zip(saved_pins) {
            let name = before.get(1).unwrap().as_str().unwrap();
            assert_eq!(before.get(4).and_then(|node| node.head()), Some("uuid"));
            assert_eq!(before.get(5).and_then(|node| node.head()), Some("effects"));
            if name == "L" {
                let before = before.children().unwrap();
                let after = after.children().unwrap();
                assert_eq!(&after[..3], &before[..3], "{name}: pin header");
                assert_eq!(&after[4..], &before[4..], "{name}: UUID and effects");
            } else {
                assert_eq!(after, before, "{name}: untouched pin");
            }
        }
        assert_eq!(at_in_file(&path, "L"), (132.08, 81.28, 0.0));
    }

    /// The right and bottom edges move out, and their pins and the file
    /// caption with them; the left and top pins stay.
    #[tokio::test]
    async fn growing_a_sheet_carries_the_right_and_bottom_pins() {
        let (_d, path) = sheet();
        let out = resize(&path, 101.6, 63.5).await;

        assert_eq!(
            reported_pins(&out),
            json!([
                ["R", 152.4, 71.12],
                ["L", 50.8, 71.12],
                ["T", 71.12, 50.8],
                ["B", 91.44, 114.3]
            ])
        );

        assert_eq!(at_in_file(&path, "R"), (152.4, 71.12, 0.0));
        assert_eq!(at_in_file(&path, "B"), (91.44, 114.3, 270.0));
        assert_eq!(at_in_file(&path, "L"), (50.8, 71.12, 180.0));
        assert_eq!(at_in_file(&path, "T"), (71.12, 50.8, 90.0));
        assert_eq!(at_in_file(&path, "Sheetfile"), (50.8, 114.935, 0.0));
    }

    /// A pin left past the end of a shrunken edge lands on its corner, where
    /// KiCad would otherwise put it on load.
    #[tokio::test]
    async fn shrinking_a_sheet_pulls_its_pins_back_onto_the_edges() {
        let (_d, path) = sheet();
        let out = resize(&path, 30.48, 17.78).await;

        assert_eq!(
            reported_pins(&out),
            json!([
                ["R", 81.28, 68.58],
                ["L", 50.8, 68.58],
                ["T", 71.12, 50.8],
                ["B", 81.28, 68.58]
            ])
        );

        assert_eq!(at_in_file(&path, "R"), (81.28, 68.58, 0.0));
        assert_eq!(at_in_file(&path, "L"), (50.8, 68.58, 180.0));
        assert_eq!(at_in_file(&path, "B"), (81.28, 68.58, 270.0));
        assert_eq!(at_in_file(&path, "T"), (71.12, 50.8, 90.0));
        assert_eq!(at_in_file(&path, "Sheetfile"), (50.8, 69.215, 0.0));
    }

    /// Moved onto the right edge without `side`, the left pin is turned to it.
    #[tokio::test]
    async fn a_pin_moved_to_another_edge_takes_that_edge() {
        let (_d, path) = sheet();
        let out = move_pin(&path, "L", 132.08, 81.28).await;

        assert_eq!(out["changed_fields"], json!(["position", "side"]), "{out}");
        assert_eq!(out["pin"]["side"], "right", "{out}");
        assert_eq!(at_in_file(&path, "L"), (132.08, 81.28, 0.0));

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("(dnp no)\n\t\t(fields_autoplaced yes)"),
            "edit_sheet_pin must keep the KiCad sheet flag after dnp"
        );
    }

    /// Sliding along its own edge moves the pin and nothing else.
    #[tokio::test]
    async fn a_pin_moved_along_its_own_edge_keeps_its_side() {
        let (_d, path) = sheet();
        let out = move_pin(&path, "R", 132.08, 86.36).await;

        assert_eq!(out["changed_fields"], json!(["position"]), "{out}");
        assert_eq!(out["pin"]["side"], "right", "{out}");
        assert_eq!(at_in_file(&path, "R"), (132.08, 86.36, 0.0));
    }

    /// A corner is on two edges. The pin keeps the one it already names
    /// rather than taking whichever edge is listed first.
    #[tokio::test]
    async fn a_pin_moved_to_a_corner_of_its_edge_keeps_its_side() {
        let (_d, path) = sheet();
        let out = move_pin(&path, "T", 132.08, 50.8).await;

        assert_eq!(out["changed_fields"], json!(["position"]), "{out}");
        assert_eq!(out["pin"]["side"], "top", "{out}");
        assert_eq!(at_in_file(&path, "T"), (132.08, 50.8, 90.0));

        let out = move_pin(&path, "B", 50.8, 101.6).await;
        assert_eq!(out["changed_fields"], json!(["position"]), "{out}");
        assert_eq!(out["pin"]["side"], "bottom", "{out}");
        assert_eq!(at_in_file(&path, "B"), (50.8, 101.6, 270.0));
    }

    /// A corner of two edges the pin is not on takes the first of them in
    /// `right, left, top, bottom`: the left pin at the top-right corner is a
    /// right pin.
    #[tokio::test]
    async fn a_pin_moved_to_a_corner_of_two_other_edges_takes_the_first() {
        let (_d, path) = sheet();
        let out = move_pin(&path, "L", 132.08, 50.8).await;

        assert_eq!(out["changed_fields"], json!(["position", "side"]), "{out}");
        assert_eq!(out["pin"]["side"], "right", "{out}");
        assert_eq!(at_in_file(&path, "L"), (132.08, 50.8, 0.0));
    }
}

#[cfg(test)]
mod create_schematic_ownership_tests {
    use super::instance_path_lifecycle_tests::{project, served};
    use super::tools;
    use serde_json::json;

    #[tokio::test]
    async fn create_schematic_in_empty_dir_reports_standalone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("standalone.kicad_sch");

        let (is_error, body) = served(
            "create_schematic",
            json!({ "path": path.display().to_string() }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(
            body["ownership"],
            json!({ "status": "standalone" }),
            "{body}"
        );
    }

    #[tokio::test]
    async fn create_schematic_for_listed_project_root_reports_owned() {
        let dir = tempfile::tempdir().unwrap();
        let pro = dir.path().join("solo.kicad_pro");
        std::fs::write(&pro, "{}").unwrap();
        let root = dir.path().join("solo.kicad_sch");

        let (is_error, body) = served(
            "create_schematic",
            json!({ "path": root.display().to_string() }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(
            body["ownership"],
            json!({
                "status": "owned",
                "project_file": pro.display().to_string(),
                "root_schematic": root.display().to_string(),
            }),
            "{body}"
        );
    }

    #[tokio::test]
    async fn create_schematic_inside_project_reports_unlinked_and_next_write_carries_remedy() {
        let (tmp, root) = project();
        let child = tmp.path().join("node1.kicad_sch");

        let (is_error, created) = served(
            "create_schematic",
            json!({ "path": child.display().to_string() }),
        )
        .await;
        assert!(!is_error, "{created}");
        assert_eq!(created["ownership"]["status"], "unlinked", "{created}");
        assert_eq!(
            created["ownership"]["candidate_roots"],
            json!([root.display().to_string()]),
            "{created}"
        );
        let expected_call = json!({
            "tool": "add_hierarchical_sheet",
            "arguments": {
                "schematic": root.display().to_string(),
                "sheet_file": "node1.kicad_sch",
            }
        });
        assert_eq!(
            created["ownership"]["next_calls"],
            json!([expected_call]),
            "{created}"
        );

        // Nested subdirectory sheet reports the relative sheet_file from root.
        let nested_dir = tmp.path().join("sub");
        std::fs::create_dir_all(&nested_dir).unwrap();
        let nested = nested_dir.join("node2.kicad_sch");
        let (is_error, nested_created) = served(
            "create_schematic",
            json!({ "path": nested.display().to_string() }),
        )
        .await;
        assert!(!is_error, "{nested_created}");
        assert_eq!(
            nested_created["ownership"]["status"], "unlinked",
            "{nested_created}"
        );
        assert_eq!(
            nested_created["ownership"]["next_calls"],
            json!([{
                "tool": "add_hierarchical_sheet",
                "arguments": {
                    "schematic": root.display().to_string(),
                    "sheet_file": "sub/node2.kicad_sch",
                }
            }]),
            "{nested_created}"
        );

        // The very next write through batch_place_components fails with conflict + structured remedy.
        let (is_error, batch_err) = served(
            "batch_place_components",
            json!({
                "schematic": child.display().to_string(),
                "components": [{
                    "lib_id": "Device:R",
                    "reference": "R1",
                    "value": "10k",
                    "x": 50.0,
                    "y": 50.0
                }]
            }),
        )
        .await;
        assert!(is_error, "{batch_err}");
        assert_eq!(batch_err["error"]["kind"], "conflict", "{batch_err}");
        assert_eq!(
            batch_err["error"]["paths"],
            json!([tmp.path().display().to_string(), root.display().to_string(),]),
            "{batch_err}"
        );
        assert!(
            batch_err["message"]
                .as_str()
                .unwrap_or_default()
                .contains("add_hierarchical_sheet"),
            "{batch_err}"
        );
        assert_eq!(
            batch_err["recovery"]["cause"], "unlinked_schematic",
            "{batch_err}"
        );
        assert_eq!(
            batch_err["recovery"]["mutation_outcome"], "none",
            "{batch_err}"
        );
        assert_eq!(batch_err["recovery"]["retry_safe"], false, "{batch_err}");
        assert_eq!(
            batch_err["recovery"]["evidence"]["next_calls"],
            json!([expected_call]),
            "{batch_err}"
        );
        assert_eq!(
            batch_err["recovery"]["next_steps"][0]["tool"], "add_hierarchical_sheet",
            "{batch_err}"
        );

        // Sibling writers (unlisted in the issue) carry the same conflict kind and remedy.
        let (is_error, comp_err) = served(
            "add_schematic_component",
            json!({
                "schematic": child.display().to_string(),
                "lib_id": "Device:R",
                "reference": "R1",
                "value": "10k",
                "x": 50.0,
                "y": 50.0
            }),
        )
        .await;
        assert!(is_error, "{comp_err}");
        assert_eq!(comp_err["error"]["kind"], "conflict", "{comp_err}");
        assert_eq!(
            comp_err["recovery"]["cause"], "unlinked_schematic",
            "{comp_err}"
        );
        assert_eq!(comp_err["outcome"]["status"], "failed", "{comp_err}");

        let (is_error, title_err) = served(
            "set_schematic_title_block",
            json!({
                "schematic": child.display().to_string(),
                "title": "Node 1"
            }),
        )
        .await;
        assert!(is_error, "{title_err}");
        assert_eq!(title_err["error"]["kind"], "conflict", "{title_err}");
        assert_eq!(
            title_err["recovery"]["cause"], "unlinked_schematic",
            "{title_err}"
        );

        // Executing the exact suggested next_call links the sheet so writes succeed.
        let next_call = &created["ownership"]["next_calls"][0];
        let (is_error, linked) = served(
            next_call["tool"].as_str().unwrap(),
            next_call["arguments"].clone(),
        )
        .await;
        assert!(!is_error, "{linked}");

        let (is_error, title_ok) = served(
            "set_schematic_title_block",
            json!({
                "schematic": child.display().to_string(),
                "title": "Node 1"
            }),
        )
        .await;
        assert!(!is_error, "{title_ok}");
    }

    #[tokio::test]
    async fn create_schematic_beside_broken_project_root_reports_conflict_not_unlinked() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("broken.kicad_pro"), "{}").unwrap();
        std::fs::write(dir.path().join("broken.kicad_sch"), "not a schematic").unwrap();
        let child = dir.path().join("fresh.kicad_sch");

        let (is_error, body) = served(
            "create_schematic",
            json!({ "path": child.display().to_string() }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["ownership"]["status"], "conflict", "{body}");
        assert_eq!(
            body["ownership"]["reason"], "incomplete_hierarchy",
            "{body}"
        );
        assert!(
            body["ownership"].get("next_calls").is_none(),
            "incomplete hierarchy must not suggest add_hierarchical_sheet: {body}"
        );
    }

    #[test]
    fn create_schematic_description_mentions_linking_child_sheets() {
        let def = tools()
            .into_iter()
            .find(|tool| tool.name == "create_schematic")
            .expect("create_schematic tool definition");
        assert!(
            def.description.contains("add_hierarchical_sheet"),
            "description must name add_hierarchical_sheet: {}",
            def.description
        );
    }
}

/// The hierarchy tools' refusals carry a typed `error.kind` (#741), with the
/// message callers already read kept as it was.
#[cfg(test)]
mod error_kind_tests {
    use super::instance_path_lifecycle_tests::{project, served};
    use serde_json::{json, Value};
    use std::path::Path;

    /// Every file in the fixture project, by name, so a refusal can be shown
    /// to have written nothing anywhere in it.
    fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    std::fs::read(entry.path()).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    enum Detail {
        Field(&'static str),
        /// The path the error names ends with this file name.
        Path(&'static str),
        /// `conflict`'s only path ends with this file name.
        Paths(&'static str),
    }

    #[tokio::test]
    async fn hierarchy_refusals_are_typed_through_served_dispatch() {
        let (tmp, root) = project();
        let dir = tmp.path();
        let missing = dir.join("absent.kicad_sch");
        // One pin on Mid, so edit_sheet_pin reaches its no-fields check.
        let (failed, body) = served(
            "add_sheet_pin",
            json!({"schematic": root, "sheet_name": "Mid", "pin_name": "IN",
                   "pin_type": "input", "x": 10.0, "y": 10.0}),
        )
        .await;
        assert!(!failed, "{body}");
        let before = snapshot(dir);

        let cases: Vec<(&str, Value, &str, Detail, &str)> = vec![
            (
                "edit_sheet",
                json!({"schematic": root, "sheet_name": "Nope", "new_name": "X"}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "move_sheet",
                json!({"schematic": root, "sheet_name": "Nope", "x": 1.0, "y": 1.0}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "delete_sheet",
                json!({"schematic": root, "sheet_name": "Nope"}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "duplicate_sheet",
                json!({"schematic": root, "source_sheet_name": "Nope",
                       "new_sheet_name": "Copy", "new_file": "copy.kicad_sch"}),
                "invalid_argument",
                Detail::Field("source_sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "duplicate_sheet",
                json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Child", "new_file": "copy.kicad_sch"}),
                "invalid_argument",
                Detail::Field("new_sheet_name"),
                "Sheet named 'Child' already exists",
            ),
            (
                "duplicate_sheet",
                json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Copy", "new_file": "shared.kicad_sch"}),
                "conflict",
                Detail::Paths("shared.kicad_sch"),
                "'shared.kicad_sch' already exists",
            ),
            (
                "add_hierarchical_sheet",
                json!({"schematic": root, "sheet_file": "../up.kicad_sch",
                       "sheet_name": "Up"}),
                "invalid_argument",
                Detail::Field("sheet_file"),
                "sheet_file must be a relative .kicad_sch path without parent traversal",
            ),
            (
                "add_hierarchical_sheet",
                json!({"schematic": root, "sheet_file": "new.kicad_sch",
                       "sheet_name": "Mid"}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet named 'Mid' already exists in this schematic",
            ),
            (
                "edit_sheet",
                json!({"schematic": root, "sheet_name": "Mid"}),
                "invalid_argument",
                Detail::Field("fields"),
                "No fields to change",
            ),
            (
                "add_hierarchical_sheet",
                json!({"schematic": root, "sheet_file": "demo.kicad_sch",
                       "sheet_name": "Self"}),
                "invalid_argument",
                Detail::Field("sheet_file"),
                "A hierarchical sheet cannot reference its parent file",
            ),
            (
                "add_hierarchical_sheet",
                json!({"schematic": root, "sheet_file": "missing_dir/child.kicad_sch",
                       "sheet_name": "Sub"}),
                "invalid_argument",
                Detail::Field("sheet_file"),
                "The child sheet directory does not exist",
            ),
            (
                "duplicate_sheet",
                json!({"schematic": root, "source_sheet_name": "Mid",
                       "new_sheet_name": "Copy", "new_file": "../escape.kicad_sch"}),
                "invalid_argument",
                Detail::Field("new_file"),
                "new_file must be a relative .kicad_sch path in an existing project directory",
            ),
            (
                "delete_sheet_pin",
                json!({"schematic": root, "sheet_name": "Mid", "pin_name": "NOPE"}),
                "invalid_argument",
                Detail::Field("pin_name"),
                "Pin 'NOPE' not found on sheet 'Mid'",
            ),
            (
                "import_sheet_pins",
                json!({"schematic": root, "sheet_name": "Nope"}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "add_sheet_pin",
                json!({"schematic": root, "sheet_name": "Nope", "pin_name": "IN2",
                       "pin_type": "input", "x": 10.0, "y": 10.0}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "edit_sheet_pin",
                json!({"schematic": root, "sheet_name": "Nope", "pin_name": "IN",
                       "new_name": "X"}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "add_sheet_pin",
                json!({"schematic": root, "sheet_name": "Mid", "pin_name": "IN",
                       "pin_type": "input", "x": 10.0, "y": 10.0}),
                "invalid_argument",
                Detail::Field("pin_name"),
                "Sheet 'Mid' already has a pin named 'IN'",
            ),
            (
                "edit_sheet_pin",
                json!({"schematic": root, "sheet_name": "Mid", "pin_name": "NOPE",
                       "new_name": "X"}),
                "invalid_argument",
                Detail::Field("pin_name"),
                "Pin 'NOPE' not found on sheet 'Mid'",
            ),
            (
                "edit_sheet_pin",
                json!({"schematic": root, "sheet_name": "Mid", "pin_name": "IN"}),
                "invalid_argument",
                Detail::Field("fields"),
                "No fields to change",
            ),
            (
                "delete_sheet_pin",
                json!({"schematic": root, "sheet_name": "Nope", "pin_name": "IN"}),
                "invalid_argument",
                Detail::Field("sheet_name"),
                "Sheet 'Nope' not found",
            ),
            (
                "get_sheet_hierarchy",
                json!({"schematic": missing}),
                "file_not_found",
                Detail::Path("absent.kicad_sch"),
                "not found",
            ),
            (
                "renumber_sheet_pages",
                json!({"schematic": missing}),
                "file_not_found",
                Detail::Path("absent.kicad_sch"),
                "not found",
            ),
            (
                "validate_sheet_pins",
                json!({"schematic": missing}),
                "file_not_found",
                Detail::Path("absent.kicad_sch"),
                "not found",
            ),
        ];

        for (tool, arguments, kind, detail, message) in cases {
            let (failed, body) = served(tool, arguments.clone()).await;
            let case = format!("{tool} {arguments}: {body}");
            assert!(failed, "{case}");
            assert_eq!(body["error"]["kind"], kind, "{case}");
            let shown = body["message"].as_str().unwrap_or_default();
            assert!(shown.contains(message), "{case}");
            match detail {
                Detail::Field(field) => {
                    assert_eq!(body["error"]["field"], field, "{case}");
                    assert_eq!(body["error"]["reason"], shown, "{case}");
                }
                Detail::Path(name) => {
                    let path = body["error"]["path"].as_str().unwrap_or_default();
                    assert!(path.ends_with(name), "{case}");
                }
                Detail::Paths(name) => {
                    let paths = body["error"]["paths"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    assert_eq!(paths.len(), 1, "{case}");
                    assert!(paths[0].as_str().unwrap().ends_with(name), "{case}");
                }
            }
            assert!(snapshot(dir) == before, "{case} must write nothing");
        }

        // Direct handler check for validate_pin_type (bypassing served enum schema validation)
        let res = super::validate_pin_type("sideways").unwrap_err();
        assert!(res.is_error);
        let text = match &res.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text,
            _ => panic!("expected text"),
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "pin_type", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("Invalid pin_type 'sideways'"),
            "{body}"
        );
    }
}
