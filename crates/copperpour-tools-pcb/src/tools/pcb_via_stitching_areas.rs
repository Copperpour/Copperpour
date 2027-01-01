//! `list_via_stitching_areas`: the areas in which KiCad 11 generates stitching
//! or guard vias itself (#1897). Both the live and the saved board are read as
//! KiCad's board text, which holds every setting.

use super::board_source::{self, BoardRead, BoardSource};
use super::pcb_board_zones::{canonical_board, outline_path_json};
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{BoardAccess, ToolContext, ToolDef, opt_bool_flag};
use copperpour_ipc::client::{stitching_area_vias, via_stitching_areas};
use copperpour_sexp::SexpNode;
use copperpour_sexp::writer::read_consistent;
use serde_json::{Value, json};

pub(super) fn tool() -> ToolDef {
    tool!(
        "list_via_stitching_areas",
        "List the via stitching and guard areas of the exact live or saved board. In such an \
         area KiCad 11 generates the vias itself and makes them again when it refills all zones; \
         KiCad 10 has none. Gives each area's UUID, name, net, mode ('stitch' fills the outline, \
         'guard' follows guarded_net), layout, grid origin and seed, pitch, the size, drill and \
         layers of its vias, the places it leaves out, its outline in mm in list_zones' form, and \
         how many vias it holds. The via tools refuse to move, re-net or delete a generated via.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "include_vias": { "type": "boolean", "description": "Also give the UUIDs of each area's vias", "default": false },
                "board_source": board_source::board_source_schema()
            },
            "required": ["board"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_list_via_stitching_areas(args, ctx).await }
    )
    .with_board_access(BoardAccess::LivePreferredWithFallback)
}

/// The numbers of an `(xy …)` or `(ij …)` list below `block`, under the names
/// `keys` gives them.
fn pairs(block: Option<&SexpNode>, tag: &str, keys: [&str; 2]) -> Vec<Value> {
    block
        .map(|block| block.find_all(tag))
        .unwrap_or_default()
        .into_iter()
        .map(|pair| {
            let number = |index| {
                pair.get(index)?
                    .as_str()?
                    .parse::<serde_json::Number>()
                    .ok()
            };
            json!({ keys[0]: number(1), keys[1]: number(2) })
        })
        .collect()
}

/// KiCad 11.0.0-rc1 saves mode and layout as the numbers of its enums
/// (`pcbnew/generators/pcb_via_stitch.h:42-54`). One it adds later is null.
fn area_json(area: &SexpNode, include_vias: bool) -> Value {
    let named = |tag: &str, names: &[&'static str]| {
        let index: usize = area.find_str(tag)?.parse().ok()?;
        names.get(index).copied()
    };
    let mode = named("mode", &["stitch", "guard"]);
    let guard = mode == Some("guard");
    let via = area
        .find("templates")
        .and_then(|templates| templates.find("template")?.find("via"));
    let via_layer = |index| via?.find("layers")?.get(index)?.as_str();
    let within = |outer: &str, inner: &str| area.find(outer).and_then(|node| node.find(inner));
    let vias = stitching_area_vias(area);
    let (points, polygons) = outline_path_json(within("outline", "pts"));
    let mut row = json!({
        "uuid": area.find_str("uuid"),
        "name": area.find_str("name"),
        "locked": area.find_str("locked") == Some("yes"),
        "net": area.find_str("net_name"),
        "mode": mode,
        "pitch": area.find_f64("pitch"),
        "via": {
            "size": via.and_then(|via| via.find_f64("size")),
            "drill": via.and_then(|via| via.find_f64("drill")),
            "start_layer": via_layer(1),
            "end_layer": via_layer(2),
        },
        "excluded_cells": pairs(within("excluded_grid_cells", "cells"), "ij", ["column", "row"]),
        "excluded_positions": pairs(within("excluded_positions", "pts"), "xy", ["x", "y"]),
        "points": points,
        "polygons": polygons,
        "via_count": vias.len(),
    });
    if guard {
        row["guarded_net"] = json!(area.find_str("guarded_net_name"));
    } else {
        row["layout"] = json!(named("layout", &["grid", "staggered", "poisson"]));
        row["origin"] = json!({
            "x": area.find_f64("origin_offset_x"),
            "y": area.find_f64("origin_offset_y"),
        });
        row["seed"] = json!(
            area.find_str("seed")
                .and_then(|seed| seed.parse::<u64>().ok())
        );
    }
    if include_vias {
        row["via_uuids"] = json!(vias);
    }
    row
}

async fn handle_list_via_stitching_areas(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = match canonical_board(args) {
        Ok(path) => path,
        Err(result) => return Ok(result),
    };
    let include_vias = match opt_bool_flag(args, "include_vias") {
        Ok(include) => include.unwrap_or(false),
        Err(result) => return Ok(result),
    };
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(result) => return Ok(result),
    };
    let read = board_source::read_board(
        ctx,
        &board_path,
        source,
        "via stitching areas",
        |client, document| client.save_document_to_string_in(document),
    )
    .await?;
    let (text, name, evidence) = match read {
        BoardRead::Live(text) => (text, board_source::FROM_IPC, board_source::live_evidence()),
        BoardRead::Saved(saved) => (
            read_consistent(&board_path)?,
            board_source::FROM_SAVED_BOARD,
            saved.evidence(),
        ),
        BoardRead::Refused(result) => return Ok(result),
    };
    let board = copperpour_sexp::parse_sexp(&text)
        .ok()
        .filter(|board| board.head() == Some("kicad_pcb"))
        .ok_or_else(|| anyhow::anyhow!("the board text is not a readable kicad_pcb document"))?;
    let areas: Vec<_> = via_stitching_areas(&board)
        .into_iter()
        .map(|area| area_json(area, include_vias))
        .collect();
    let mut body = json!({ "count": areas.len(), "areas": areas });
    board_source::provenance(&mut body, json!({ "areas": name }), evidence);
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "pcb_via_stitching_areas_tests.rs"]
mod tests;
