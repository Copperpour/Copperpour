//! Import an SVG logo onto the board.

use super::write_gate::{attempt_ipc_write, write_board_edits, BoardWrite, FILE_ONLY_EDIT_WARNING};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{get_path, require_f64, ToolContext};
use copperpour_ipc::builders;
use copperpour_sexp::writer::{read_consistent, SexpEdit};
use serde_json::json;

use super::graphics::format_gr_poly;
use super::layers::board_layer_arg;

pub(super) async fn handle_import_svg_logo(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let svg_path = get_path(args, "svg")?;
    let width_mm = match require_f64(args, "width_mm") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x = args["x"].as_f64().unwrap_or(0.0);
    let y = args["y"].as_f64().unwrap_or(0.0);
    let layer = match board_layer_arg(args, Some("F.SilkS")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let svg_content = std::fs::read_to_string(&svg_path)?;
    let logo = crate::tools::svg_import::extract_polygons(&svg_content)?;
    let mut polygons = Vec::new();
    for (index, path) in logo.paths.iter().enumerate() {
        match crate::tools::svg_import::painted_outlines(path) {
            Ok(painted) => polygons.extend(painted),
            Err(problem) => {
                let id = if path.id.is_empty() {
                    String::new()
                } else {
                    format!(" (id \"{}\")", path.id)
                };
                let reason = format!(
                    "SVG path {}{id} {problem}, so its filled area cannot be imported; \
                     nothing was written.",
                    index + 1
                );
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::InvalidArgument {
                        field: "svg".to_string(),
                        reason: reason.clone(),
                    },
                    reason,
                ));
            }
        }
    }
    if polygons.is_empty() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "svg".to_string(),
                reason: "No fillable paths found in the SVG: only <path> elements that enclose an area are imported."
                    .to_string(),
            },
            "No fillable paths found in the SVG: only <path> elements that enclose an area are imported.".to_string(),
        ));
    }

    let placed = crate::tools::svg_import::scale_and_place(&polygons, logo.width, width_mm, x, y);

    let layer_ipc = layer.clone();
    let placed_ipc = placed.clone();
    let ipc_attempt = attempt_ipc_write(ctx, &board_path, "SVG logo", move |c| {
        // KiCad's `PCB_SHAPE` only keeps the first outline of a `PolySet`, so
        // each SVG polygon must be its own `BoardGraphicShape` (#988), matching
        // the file fallback's one `gr_poly` per polygon. The batch runs inside
        // one commit, so a rejected polygon drops every polygon from this
        // import instead of leaving the accepted ones on the live board.
        let items: Vec<prost_types::Any> = placed_ipc
            .iter()
            .map(|polygon| {
                let shape =
                    builders::board_polygon(&layer_ipc, 0.0, true, std::slice::from_ref(polygon));
                builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
            })
            .collect();
        c.run_commit("Import SVG logo", |c| c.create_items(items))
    })
    .await?;
    if let BoardWrite::Refused(err) = ipc_attempt {
        return Ok(err);
    }
    if matches!(ipc_attempt, BoardWrite::Ipc(())) {
        return Ok(CallToolResult::json(&json!({
            "polygon_count": placed.len(),
            "layer": layer,
            "width_mm": width_mm,
            "source": "ipc"
        })));
    }

    let mut sexp = String::new();
    for polygon in &placed {
        sexp.push_str(&format_gr_poly(polygon, &layer));
    }
    let content = read_consistent(&board_path)?;
    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "import_svg_logo",
        content,
        vec![SexpEdit::insert(close_pos, sexp)],
    )? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "polygon_count": placed.len(),
        "layer": layer,
        "width_mm": width_mm,
        "source": "file",
        "warning": FILE_ONLY_EDIT_WARNING
    })))
}
