//! `save_pcb_design_block` and `apply_pcb_design_block`: a circuit of a saved
//! board as a KiCad PCB design block, and that block on a board as a group
//! linked to it.
//!
//! KiCad keeps a block's layout as an ordinary board,
//! `<library>.kicad_blocks/<block>.kicad_block/<block>.kicad_pcb`, and a
//! group's link to it as `(lib_id "library:block")` (since board file version
//! 20250513). A block is placed and applied behind KiCad's design-block pane
//! only, so both tools work on saved files.
//!
//! Applying follows KiCad's Apply Design Block Layout
//! (`PCB_CONTROL::ApplyDesignBlockLayout`, `pcb_control.cpp`, and
//! `MULTICHANNEL_TOOL::copyRuleAreaContents`, `multichannel_tool.cpp`, at
//! 10.0.9): one matched footprint of the group stays where it is and sets where
//! the block goes, and copper takes the nets of the matched footprints'
//! pads. Three things differ. A footprint only takes its place, not the
//! block's fields and pad settings, as `repeat_layout` does it. Only the
//! group's own routing is replaced, where KiCad also removes loose routing in
//! the group's area. And no net keeps its name for want of a match, as copper
//! KiCad places does: the call is refused until the caller names one.

mod board;
mod plan;

use super::repeat_layout::file_footprints;
use crate::hex::sha256_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::library::{
    create_design_block_library, design_block_library, new_design_block_library,
};
use crate::tools::pcb_board::{FILE_ONLY_EDIT_WARNING, block_tag, refuse_if_board_open_in_kicad};
use crate::tools::pcb_board_outline::{beyond_board_limit, board_coordinate_nm};
use crate::tools::pcb_components::{ClosedBoardError, read_closed_board};
use crate::tools::{
    BoardAccess, ContextFlavor, ToolContext, ToolDef, get_path, invalid_arg, opt_bool_flag,
    opt_f64, opt_str_list, opt_string, replace_if_unchanged, require_str, stale_plan_result,
    write_if_unchanged,
};
use board::{Board, nets_of};
use copperpour_sexp::writer::{find_direct_child_blocks, line_ending, parent_directory};
use plan::{Boards, Request, Target, plan};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const SAVE: &str = "save_pcb_design_block";
const APPLY: &str = "apply_pcb_design_block";

pub(super) fn save_tool<F: ContextFlavor>() -> ToolDef<F> {
    tool!(
        "save_pcb_design_block",
        "Save part of a saved board, a group or a list of items, as the layout of a KiCad PCB \
         design block. The block goes to a library of the board's or KiCad's global \
         design-block-lib-table. A block that has a layout is replaced only with overwrite; its \
         schematic and description stay. The board is not changed: to link the group itself to \
         the block, apply the block to it with apply_pcb_design_block. A selection without a \
         footprint, or with a nested group, dimension, table, image, text box or tuning pattern, \
         is refused. Reads the saved file, not unsaved edits in KiCad.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string" },
                "library": { "type": "string", "description": "Nickname of the design-block library" },
                "name": { "type": "string", "description": "Name of the block in the library" },
                "group": { "type": "string", "description": "Name or UUID of the group to save. Give this or items." },
                "items": {
                    "type": "array",
                    "items": { "type": "string" },
                    "minItems": 1,
                    "description": "UUIDs of the footprints, tracks, vias, zones and graphics to save"
                },
                "overwrite": { "type": "boolean", "default": false, "description": "Replace the layout the block has" },
                "create_library": {
                    "type": "boolean",
                    "default": false,
                    "description": "When no table names the library, create <library>.kicad_blocks beside the board and add it to the design-block-lib-table there"
                }
            },
            "required": ["board", "library", "name"]
        }),
        |args, ctx| async move { handle_save(args, ctx).await }
    )
    // The board and the library table; `SavedSnapshot` is for tools that write
    // nothing.
    .with_board_access(BoardAccess::MixedSource)
}

pub(super) fn apply_tool<F: ContextFlavor>() -> ToolDef<F> {
    tool!(
        "apply_pcb_design_block",
        "Place a KiCad PCB design block on a closed board as a new linked group, or apply its \
         layout again to a group, which keeps its position, orientation and nets. A dry run by \
         default: it lists the footprints matched and added, the board net each block net \
         becomes, and the outside tracks, vias and pads the group would gain or lose a \
         connection to; its plan_revision applies that plan. A net comes from the pads of the \
         matched footprints, otherwise from net_map, never from its name, and one unresolved \
         net or footprint blocks the plan and changes nothing. Only the group's own routing, \
         zones and graphics are replaced. Zones come unfilled. Refused while KiCad has the \
         board open.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string" },
                "block": { "type": "string", "description": "library:block. Omit to use the block the group is linked to." },
                "group": { "type": "string", "description": "Name or UUID of the group to apply the block to. Omit to place a new group." },
                "group_name": { "type": "string", "description": "Name of a new group; the block's name when omitted" },
                "x": { "type": "number", "description": "Position in mm of the anchor in a new group" },
                "y": { "type": "number" },
                "rotation": { "type": "number", "default": 0, "description": "Degrees to turn the block in a new group" },
                "anchor_reference": { "type": "string", "description": "Block reference of the footprint x and y place in a new group, or that stays where it is in a group on the board; when omitted the lowest reference, in a group the lowest one already in it. Name one the block's new layout did not move." },
                "net_map": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Board net for each block net no matched pad gives one, e.g. {\"IN\": \"/ADC1\"}; an empty string for no net"
                },
                "footprint_map": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Board reference for a footprint of the block. One on the board is moved into place; a new one is added as a copy with no schematic symbol."
                },
                "dry_run": { "type": "boolean", "default": true },
                "expected_plan_revision": { "type": "string", "description": "plan_revision of the dry run; required to apply" }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_apply(args, ctx).await }
    )
    .with_board_access(BoardAccess::ClosedBoardOnly)
}

fn blocked(operation: &str, reasons: Vec<String>, untouched: &str) -> CallToolResult {
    let message = format!("{}. {untouched}", reasons.join("; "));
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons,
        },
        message,
    )
}

/// The board at `path`, or the refusal for one that cannot be read.
fn read_board(path: &Path) -> anyhow::Result<Result<Board, CallToolResult>> {
    match read_closed_board(path) {
        Ok(text) => Ok(match Board::read(text) {
            Ok(board) => Ok(board),
            Err(reason) => Err(ClosedBoardError::Unusable(reason).into_result(path)?),
        }),
        Err(error) => Ok(Err(error.into_result(path)?)),
    }
}

/// The uuid of the one group `name` names.
fn one_group<'a>(board: &'a Board, name: &str) -> Result<&'a board::Group, CallToolResult> {
    match board.group(name).as_slice() {
        [group] => Ok(group),
        [] => Err(invalid_arg(
            "group",
            format!("no group '{name}' on the board"),
        )),
        several => Err(CallToolResult::error_kind(
            ToolErrorKind::AmbiguousTarget {
                target: name.to_string(),
                candidates: several.iter().map(|group| group.id.clone()).collect(),
            },
            format!("Several groups are named '{name}'; give one's UUID."),
        )),
    }
}

/// A library's or block's name as KiCad can read it back: it splits a block's
/// link at the colon and its folder's name at the first period.
fn name_arg<'a>(field: &str, name: &'a str) -> Result<&'a str, CallToolResult> {
    let unusable = |c: char| c.is_control() || r#"\/:*?"<>|."#.contains(c);
    if name.trim().is_empty() || name.contains(unusable) {
        return Err(invalid_arg(
            field,
            r#"must be a name without a period or any of \ / : * ? " < > |"#,
        ));
    }
    Ok(name)
}

fn layout_path(library: &Path, name: &str) -> PathBuf {
    library
        .join(format!("{name}.kicad_block"))
        .join(format!("{name}.kicad_pcb"))
}

// ─── Save ─────────────────────────────────────────────────────────────────────

async fn handle_save(
    args: &Value,
    _ctx: &ToolContext<impl ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    match save(args).await? {
        Ok(result) | Err(result) => Ok(result),
    }
}

/// `Err` holds a refusal.
async fn save(args: &Value) -> anyhow::Result<Result<CallToolResult, CallToolResult>> {
    macro_rules! ok {
        ($result:expr) => {
            match $result {
                Ok(value) => value,
                Err(refusal) => return Ok(Err(refusal)),
            }
        };
    }
    let path = get_path(args, "board")?;
    let library = ok!(require_str(args, "library").and_then(|name| name_arg("library", name)));
    let name = ok!(require_str(args, "name").and_then(|name| name_arg("name", name)));
    let overwrite = ok!(opt_bool_flag(args, "overwrite")).unwrap_or(false);
    let create = ok!(opt_bool_flag(args, "create_library")).unwrap_or(false);
    let group = ok!(opt_string(args, "group"));
    let items = ok!(opt_str_list(args, "items"));
    let board = ok!(read_board(&path)?);
    let ids = match (group, items) {
        (Some(group), None) => ok!(one_group(&board, &group)).members.clone(),
        (None, Some(items)) => items,
        _ => return Ok(Err(invalid_arg("items", "give either items or group"))),
    };
    let untouched = "No block was saved.";
    let selected = match board.carried_items(&ids) {
        Ok(selected) => selected,
        Err(reasons) => return Ok(Err(blocked(SAVE, reasons, untouched))),
    };
    let footprints: Vec<_> = selected
        .iter()
        .filter(|item| item.kind == "footprint")
        .filter_map(|item| copperpour_sexp::board::footprint_reference(&item.node))
        .collect();
    if footprints.is_empty() {
        let reason = "the selection has no footprint to place the block by".to_string();
        return Ok(Err(blocked(SAVE, vec![reason], untouched)));
    }

    let project = parent_directory(&path);
    let known = ok!(design_block_library(project, library, "library"));
    let new_library = known.is_none();
    if new_library && !create {
        return Ok(Err(invalid_arg(
            "library",
            format!(
                "no design-block-lib-table has '{library}' enabled; create_library makes a new \
                 library beside the board"
            ),
        )));
    }
    let folder = known.unwrap_or_else(|| new_design_block_library(project, library));
    let layout = layout_path(&folder, name);
    let had = match layout.exists() {
        true => Some(match read_closed_board(&layout) {
            Ok(text) => text,
            Err(error) => return Ok(Err(error.into_result(&layout)?)),
        }),
        false => None,
    };
    if had.is_some() && !overwrite {
        return Ok(Err(CallToolResult::error_kind(
            ToolErrorKind::Conflict {
                paths: vec![layout.display().to_string()],
            },
            format!("{library}:{name} has a layout; overwrite replaces it. {untouched}"),
        )));
    }

    // The board's own settings, then the items, as KiCad saves a selection
    // (`PCB_EDIT_FRAME::saveSelectionAsDesignBlock`).
    let eol = line_ending(&board.text).unwrap_or("\n");
    let mut text = "(kicad_pcb".to_string();
    let settings = find_direct_child_blocks(&board.text, "kicad_pcb")
        .into_iter()
        .map(|(start, end)| &board.text[start..end])
        .filter(|block| {
            matches!(
                block_tag(block),
                Some(
                    "version"
                        | "generator"
                        | "generator_version"
                        | "general"
                        | "paper"
                        | "layers"
                        | "setup"
                )
            )
        });
    for block in settings.chain(selected.iter().map(|item| board.text_of(item))) {
        text.push_str(&format!("{eol}\t{block}"));
    }
    text.push_str(&format!("{eol}){eol}"));
    if new_library {
        ok!(create_design_block_library(project, library).await?);
    }
    std::fs::create_dir_all(parent_directory(&layout))?;
    if let Some(refusal) = write_if_unchanged(&layout, "block layout", SAVE, had.as_deref(), text)?
    {
        return Ok(Err(refusal));
    }
    let nets: BTreeSet<String> = selected
        .iter()
        .flat_map(|item| nets_of(board.text_of(item)))
        .collect();
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for item in &selected {
        *kinds.entry(&item.kind).or_default() += 1;
    }
    Ok(Ok(CallToolResult::json(&json!({
        "block": format!("{library}:{name}"),
        "path": layout.display().to_string(),
        "replaced": had.is_some(),
        "library_created": new_library,
        "items": kinds,
        "footprints": footprints,
        "nets": nets,
        "source": "file",
    }))))
}

// ─── Apply ────────────────────────────────────────────────────────────────────

async fn handle_apply(
    args: &Value,
    ctx: &ToolContext<impl ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "board")?;
    if let Some(refusal) = refuse_if_board_open_in_kicad(ctx, &path, "design block").await? {
        return Ok(refusal);
    }
    match apply(args, &path)? {
        Ok(result) | Err(result) => Ok(result),
    }
}

/// A `{"from": "to"}` argument.
fn map_arg(args: &Value, field: &str) -> Result<BTreeMap<String, String>, CallToolResult> {
    match &args[field] {
        Value::Null => Ok(BTreeMap::new()),
        map => serde_json::from_value(map.clone())
            .map_err(|_| invalid_arg(field, "must be an object with string values")),
    }
}

/// Where the block goes: the group named, or a new one at a position.
fn target_arg(args: &Value, board: &Board, block: Option<&str>) -> Result<Target, CallToolResult> {
    let placement = ["x", "y", "rotation", "group_name"];
    if let Some(name) = opt_string(args, "group")? {
        if let Some(field) = placement.iter().find(|field| !args[**field].is_null()) {
            return Err(invalid_arg(
                field,
                "a group on the board keeps its name, position and orientation",
            ));
        }
        return Ok(Target::Group(one_group(board, &name)?.id.clone()));
    }
    let (Some(x), Some(y)) = (opt_f64(args, "x"), opt_f64(args, "y")) else {
        let missing = if opt_f64(args, "x").is_none() {
            "x"
        } else {
            "y"
        };
        return Err(invalid_arg(missing, "a new group needs x and y"));
    };
    let nm = |field, mm| {
        board_coordinate_nm(mm).ok_or_else(|| invalid_arg(field, beyond_board_limit(mm)))
    };
    let rotation = match &args["rotation"] {
        Value::Null => 0.0,
        value => value
            .as_f64()
            .ok_or_else(|| invalid_arg("rotation", "must be a number"))?,
    };
    let name = opt_string(args, "group_name")?;
    let block_name = block
        .and_then(|block| block.split_once(':'))
        .map(|(_, name)| name);
    Ok(Target::New {
        name: name.unwrap_or_else(|| block_name.unwrap_or_default().to_string()),
        x_nm: nm("x", x)?,
        y_nm: nm("y", y)?,
        rotation,
    })
}

/// `Err` holds a refusal.
fn apply(args: &Value, path: &Path) -> anyhow::Result<Result<CallToolResult, CallToolResult>> {
    macro_rules! ok {
        ($result:expr) => {
            match $result {
                Ok(value) => value,
                Err(refusal) => return Ok(Err(refusal)),
            }
        };
    }
    let dry_run = ok!(opt_bool_flag(args, "dry_run")).unwrap_or(true);
    let expected = ok!(opt_string(args, "expected_plan_revision"));
    let board = ok!(read_board(path)?);
    let given = ok!(opt_string(args, "block"));
    let target = ok!(target_arg(args, &board, given.as_deref()));
    let linked = match &target {
        Target::Group(id) => board
            .group(id)
            .first()
            .and_then(|group| group.block.clone()),
        Target::New { .. } => None,
    };
    let Some(block) = given.or(linked) else {
        return Ok(Err(invalid_arg("block", "name the block as library:block")));
    };
    let Some((library, name)) = block.split_once(':') else {
        return Ok(Err(invalid_arg("block", "must be library:block")));
    };
    let library = ok!(name_arg("block", library));
    let name = ok!(name_arg("block", name));
    let Some(folder) = ok!(design_block_library(
        parent_directory(path),
        library,
        "block"
    )) else {
        return Ok(Err(invalid_arg(
            "block",
            format!("no design-block-lib-table has '{library}' enabled"),
        )));
    };
    let layout = layout_path(&folder, name);
    let block_board = ok!(read_board(&layout)?);
    let request = Request {
        block: block.clone(),
        target,
        anchor: ok!(opt_string(args, "anchor_reference")),
        net_map: ok!(map_arg(args, "net_map")),
        footprint_map: ok!(map_arg(args, "footprint_map")),
    };
    let parts = |board: &Board, path: &Path| match file_footprints(&board.text) {
        Ok(parts) => Ok(Ok(parts)),
        Err(reason) => ClosedBoardError::Unusable(reason)
            .into_result(path)
            .map(Err),
    };
    let boards = Boards {
        block_parts: ok!(parts(&block_board, &layout)?),
        board_parts: ok!(parts(&board, path)?),
        block: block_board,
        board,
    };
    let revision = {
        let parts = (&boards.board.text, &boards.block.text, &request);
        format!("sha256:{}", sha256_hex(format!("{parts:?}").as_bytes()))
    };
    let plan = plan(&boards, &request);
    let mut body = plan.report;
    body["dry_run"] = json!(dry_run);
    body["path"] = json!(layout.display().to_string());
    body["source"] = json!("file");
    let Some(updated) = plan.updated else {
        if !dry_run {
            let untouched = "The board file was not modified.";
            return Ok(Err(blocked(APPLY, plan.reasons, untouched)));
        }
        body["status"] = json!("blocked");
        body["reasons"] = json!(plan.reasons);
        return Ok(Ok(CallToolResult::json(&body)));
    };
    if dry_run {
        body["status"] = json!("ready");
        body["plan_revision"] = json!(revision);
        return Ok(Ok(CallToolResult::json(&body)));
    }
    match expected {
        None => {
            return Ok(Err(invalid_arg(
                "expected_plan_revision",
                "applying needs the plan_revision of a dry run",
            )));
        }
        Some(expected) if expected != revision => {
            return Ok(Err(stale_plan_result(
                path,
                "The board, the block or the arguments changed since the dry run. Nothing was \
                 written; run it again.",
            )));
        }
        Some(_) => {}
    }
    if let Some(refusal) = replace_if_unchanged(path, "board", APPLY, &boards.board.text, updated)?
    {
        return Ok(Err(refusal));
    }
    body["status"] = json!("applied");
    body["warning"] = json!(FILE_ONLY_EDIT_WARNING);
    Ok(Ok(CallToolResult::json(&body)))
}
