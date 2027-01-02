//! Visual baselines of a saved board, as `sch_export` keeps them of a sheet.

use super::board_render::{
    CANVAS, Part, View, json_with_png, plot, region_mm, render_refusal, side_arg, side_name,
    view_of_board, width_arg,
};
use super::board_source;
use super::pcb_export::{layers_of_board, optional_string_array};
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::cli_refusal::{CliInput, output_folder_refusal};
use crate::tools::visual_baseline::{MAX_VISUAL_WIDTH, VisualBaseline, visual_plan_blocked};
use crate::tools::{BoardAccess, ToolContext, ToolDef, get_path, opt_bool};
use copperpour_render::{BoardPicture, Frame, Region, RegionRefusal, Rendered, svg_board_to_png};
use copperpour_sexp::board::Side;
use serde_json::{Value, json};
use std::path::Path;

#[cfg(test)]
#[path = "board_baseline_tests.rs"]
mod tests;

const SET: &str = "set_board_visual_baseline";
const COMPARE: &str = "compare_board_visual_baseline";

pub(super) fn set_tool() -> ToolDef {
    tool!(
        "set_board_visual_baseline",
        "Capture the current render of one side of a saved .kicad_pcb file (unsaved KiCad editor \
         changes are excluded) as its visual baseline, stored under the project's \
         .copperpour/baselines/ keyed by board file name and side. Draws the whole board as \
         render_board_png does, and records the layers, the region, the source file's hash and \
         the renderer identity for compare_board_visual_baseline.",
        json!({
            "type": "object",
            "properties": {
                "board":  { "type": "string", "description": "Path to .kicad_pcb file" },
                "side": { "type": "string", "enum": ["front", "back"], "description": "The side the board is seen from; each has its own baseline", "default": "front" },
                "layers": {
                    "type": "array",
                    "description": "Exact layer names, drawn in this order, the last on top. Omit or pass an empty array for the copper, mask and silkscreen of 'side' and Edge.Cuts.",
                    "items": { "type": "string" }
                },
                "width_px":  { "type": "integer", "description": "Baseline render width in pixels", "default": 1600, "minimum": 1, "maximum": MAX_VISUAL_WIDTH }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_set_board_visual_baseline(args, ctx).await }
    )
    .with_board_access(BoardAccess::CliSaved)
}

pub(super) fn compare_tool() -> ToolDef {
    tool!(
        "compare_board_visual_baseline",
        "Re-render a saved .kicad_pcb file (unsaved KiCad editor changes are excluded) with the \
         layers, region and width of its stored baseline and report pixel drift: changed-pixel \
         percentage against a 2% threshold, the changed area's pixel bounding box, whether the \
         board now reaches outside the baseline's region, which is drift too, and whether the \
         source file changed. 'No baseline stored' is an explicit result, not an error; a \
         baseline made by a different renderer version is flagged, never silently trusted.",
        json!({
            "type": "object",
            "properties": {
                "board":  { "type": "string", "description": "Path to .kicad_pcb file" },
                "side": { "type": "string", "enum": ["front", "back"], "description": "The side whose baseline to compare with", "default": "front" },
                "inline_diff": { "type": "boolean", "description": "Also return the current render as an image content block for inspection", "default": false }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_compare_board_visual_baseline(args, ctx).await }
    )
    .with_board_access(BoardAccess::CliSaved)
}

/// The board's file name keeps its extension here: `amp.png` is the baseline of
/// `amp.kicad_sch`.
fn side_baseline(board: &Path, side: Side) -> anyhow::Result<VisualBaseline> {
    let name = board.file_name().unwrap_or_default().to_string_lossy();
    VisualBaseline::new(board, &format!("{name}.{}", side_name(side)))
}

/// `frame` of a view, in KiCad's built-in colours. `refused` explains a plot
/// that gives no picture.
async fn render(
    input: &CliInput<'_>,
    view: &View,
    frame: Frame,
    width_px: u32,
    ctx: &ToolContext,
    refused: impl FnOnce(anyhow::Error) -> CallToolResult,
) -> anyhow::Result<Result<Rendered, CallToolResult>> {
    let svg = match plot(input, view, false, &ctx.config.kicad_cli).await? {
        Ok(svg) => svg,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let picture = BoardPicture {
        outline: view.outline,
        frame,
        mirrored: view.side == Side::Back,
        ground: CANVAS,
    };
    Ok(svg_board_to_png(&svg, width_px, &picture).map_err(refused))
}

async fn handle_set_board_visual_baseline(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let arguments = || {
        let side = side_arg(args)?.unwrap_or(Side::Front);
        let layers = optional_string_array(args, "layers")?;
        Ok((side, layers, width_arg(args)?))
    };
    let (side, layers, width_px) = match arguments() {
        Ok(arguments) => arguments,
        Err(refusal) => return Ok(refusal),
    };
    let input = CliInput {
        path: &board,
        field: "board",
        operation: SET,
    };
    let view = match view_of_board(&input, Some(side), layers, &Part::Whole).await? {
        Ok(view) => view,
        Err(refusal) => return Ok(refusal),
    };
    let baseline = side_baseline(&board, side)?;
    let nothing_done = "A baseline is kept beside its board. Nothing was stored.";
    if let Some(refusal) = output_folder_refusal("board", &baseline.png, nothing_done)? {
        return Ok(refusal);
    }
    let refused = |error| render_refusal(&Part::Whole, &error, SET);
    let rendered = match render(&input, &view, Frame::Board, width_px, ctx, refused).await? {
        Ok(rendered) => rendered,
        Err(refusal) => return Ok(refusal),
    };

    let facts = json!({
        "board": board.display().to_string(),
        "side": side_name(side),
        "layers": view.layers.names,
        "region": rendered.region.map(|region| {
            [region.x_min, region.y_min, region.x_max, region.y_max]
        }),
    });
    let mut response = baseline
        .store(view.source.as_bytes(), &rendered, facts)
        .await?;
    response["side"] = json!(side_name(side));
    response["layers"] = json!(view.layers.names);
    response["region"] = json!(rendered.region.map(region_mm));
    board_source::provenance(
        &mut response,
        json!({
            "board": board_source::FROM_SAVED_BOARD,
            "layers": view.layers.source,
            "render": board_source::FROM_KICAD_CLI,
        }),
        board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(CallToolResult::json(&response))
}

async fn handle_compare_board_visual_baseline(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let (side, inline_diff) = match (side_arg(args), opt_bool(args, "inline_diff")) {
        (Ok(side), Ok(inline_diff)) => (side.unwrap_or(Side::Front), inline_diff),
        (Err(refusal), _) | (_, Err(refusal)) => return Ok(refusal),
    };
    let input = CliInput {
        path: &board,
        field: "board",
        operation: COMPARE,
    };
    if let Some(refusal) = input.open_refusal()? {
        return Ok(refusal);
    }
    let baseline = side_baseline(&board, side)?;
    let facts = match baseline.facts()? {
        Some(Ok(facts)) => facts,
        Some(Err(refusal)) => return Ok(refusal),
        None => {
            return Ok(CallToolResult::json(&json!({
                "status": "no_baseline",
                "detail": format!(
                    "No stored baseline for the {} of this board; call {SET} first.",
                    side_name(side)
                ),
            })));
        }
    };
    let layers = serde_json::from_value::<Vec<String>>(facts.meta["layers"].clone())
        .ok()
        .filter(|layers| !layers.is_empty());
    let region = serde_json::from_value::<[f64; 4]>(facts.meta["region"].clone())
        .ok()
        .filter(|[x_min, y_min, x_max, y_max]| x_min < x_max && y_min < y_max);
    let (Some(layers), Some([x_min, y_min, x_max, y_max])) = (layers, region) else {
        return Ok(baseline.unusable_facts(
            "expected layers as a list of names and region as [x_min, y_min, x_max, y_max]".into(),
        ));
    };
    let region = Region {
        x_min,
        y_min,
        x_max,
        y_max,
    };

    let mut view = match view_of_board(&input, Some(side), Vec::new(), &Part::Whole).await? {
        Ok(view) => view,
        Err(refusal) => return Ok(refusal),
    };
    let names = layers.join(", ");
    view.layers = match layers_of_board(layers, &board, &view.source, None) {
        Ok(layers) => layers,
        Err(_) => {
            return Ok(visual_plan_blocked(
                COMPARE,
                format!(
                    "The baseline draws {names}, and the board no longer has all of them. \
                     Re-set the baseline."
                ),
            ));
        }
    };
    let (frame, width_px) = (Frame::Exact(region), facts.width_px);
    let refused = |error: anyhow::Error| match error.downcast_ref() {
        Some(RegionRefusal::TooTall { .. }) => baseline.unusable_facts(error.to_string()),
        _ => render_refusal(&Part::Whole, &error, COMPARE),
    };
    let rendered = match render(&input, &view, frame, width_px, ctx, refused).await? {
        Ok(rendered) => rendered,
        Err(refusal) => return Ok(refusal),
    };
    let compared = baseline.compare(&facts, view.source.as_bytes(), &rendered.png, COMPARE)?;
    let mut response = match compared {
        Ok(response) => response,
        Err(refusal) => return Ok(refusal),
    };

    // What lies outside the region is in neither picture.
    let outside = rendered.board.is_some_and(|board| !region.contains(board));
    if outside {
        response["status"] = json!("DRIFT");
    }
    response["outside_region"] = json!(outside);
    response["side"] = json!(side_name(side));
    response["layers"] = json!(view.layers.names);
    response["region"] = region_mm(region);
    response["width_px"] = json!(rendered.width_px);
    board_source::provenance(
        &mut response,
        json!({
            "board": board_source::FROM_SAVED_BOARD,
            "render": board_source::FROM_KICAD_CLI,
        }),
        board_source::saved_snapshot_evidence(ctx, &board),
    );
    Ok(json_with_png(
        &response,
        inline_diff.then_some(&rendered.png[..]),
    ))
}
