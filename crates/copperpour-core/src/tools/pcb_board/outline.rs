//! Edge.Cuts outline geometry and the set_board_size / add_board_outline
//! tools.

use super::graphics::{format_gr_arc, format_gr_line};
use super::write_gate::{attempt_ipc_write, write_board_edits, BoardWrite};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{get_path, require_f64, ToolContext};
use copperpour_ipc::builders;
use copperpour_sexp::writer::{
    find_block_with_leading_whitespace, find_direct_child_blocks, read_consistent, SexpEdit,
};
use serde_json::json;

// Build the 4 Edge.Cuts segments forming a rectangle, packed as Any for create_items.
fn rect_outline_items(x1: f64, y1: f64, x2: f64, y2: f64, w: f64) -> Vec<prost_types::Any> {
    let sides = [
        (x1, y1, x2, y1),
        (x2, y1, x2, y2),
        (x2, y2, x1, y2),
        (x1, y2, x1, y1),
    ];
    sides
        .iter()
        .map(|&(a, b, c, d)| {
            builders::pack_any(
                &builders::board_segment("Edge.Cuts", w, a, b, c, d),
                "kiapi.board.types.BoardGraphicShape",
            )
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum OutlinePrimitive {
    Line {
        start: (f64, f64),
        end: (f64, f64),
    },
    Arc {
        start: (f64, f64),
        mid: (f64, f64),
        end: (f64, f64),
    },
}

pub(super) fn push_outline_line(
    primitives: &mut Vec<OutlinePrimitive>,
    start: (f64, f64),
    end: (f64, f64),
) {
    if (start.0 - end.0).abs() > f64::EPSILON || (start.1 - end.1).abs() > f64::EPSILON {
        primitives.push(OutlinePrimitive::Line { start, end });
    }
}

pub(super) fn rounded_rectangle_outline(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    radius: f64,
) -> Result<Vec<OutlinePrimitive>, (&'static str, String)> {
    if ![x1, y1, x2, y2, radius].into_iter().all(f64::is_finite) {
        return Err((
            "corner_radius",
            "coordinates and corner_radius must be finite".to_string(),
        ));
    }
    let (left, right) = (x1.min(x2), x1.max(x2));
    let (top, bottom) = (y1.min(y2), y1.max(y2));
    let width = right - left;
    let height = bottom - top;
    if width <= 0.0 {
        return Err(("x2", "must differ from x1".to_string()));
    }
    if height <= 0.0 {
        return Err(("y2", "must differ from y1".to_string()));
    }
    if radius < 0.0 {
        return Err(("corner_radius", "must be zero or greater".to_string()));
    }
    let maximum = width.min(height) / 2.0;
    if radius > maximum {
        return Err((
            "corner_radius",
            format!("{radius} mm exceeds half the shorter side ({maximum} mm)"),
        ));
    }

    if radius == 0.0 {
        return Ok(vec![
            OutlinePrimitive::Line {
                start: (left, top),
                end: (right, top),
            },
            OutlinePrimitive::Line {
                start: (right, top),
                end: (right, bottom),
            },
            OutlinePrimitive::Line {
                start: (right, bottom),
                end: (left, bottom),
            },
            OutlinePrimitive::Line {
                start: (left, bottom),
                end: (left, top),
            },
        ]);
    }

    let diagonal_offset = radius * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
    let mut primitives = Vec::with_capacity(8);

    push_outline_line(&mut primitives, (left + radius, top), (right - radius, top));
    primitives.push(OutlinePrimitive::Arc {
        start: (right - radius, top),
        mid: (right - diagonal_offset, top + diagonal_offset),
        end: (right, top + radius),
    });
    push_outline_line(
        &mut primitives,
        (right, top + radius),
        (right, bottom - radius),
    );
    primitives.push(OutlinePrimitive::Arc {
        start: (right, bottom - radius),
        mid: (right - diagonal_offset, bottom - diagonal_offset),
        end: (right - radius, bottom),
    });
    push_outline_line(
        &mut primitives,
        (right - radius, bottom),
        (left + radius, bottom),
    );
    primitives.push(OutlinePrimitive::Arc {
        start: (left + radius, bottom),
        mid: (left + diagonal_offset, bottom - diagonal_offset),
        end: (left, bottom - radius),
    });
    push_outline_line(
        &mut primitives,
        (left, bottom - radius),
        (left, top + radius),
    );
    primitives.push(OutlinePrimitive::Arc {
        start: (left, top + radius),
        mid: (left + diagonal_offset, top + diagonal_offset),
        end: (left + radius, top),
    });
    Ok(primitives)
}

pub(super) fn outline_items(primitives: &[OutlinePrimitive], width: f64) -> Vec<prost_types::Any> {
    primitives
        .iter()
        .map(|primitive| {
            let shape = match primitive {
                OutlinePrimitive::Line { start, end } => {
                    builders::board_segment("Edge.Cuts", width, start.0, start.1, end.0, end.1)
                }
                OutlinePrimitive::Arc { start, mid, end } => builders::board_arc(
                    "Edge.Cuts",
                    width,
                    start.0,
                    start.1,
                    mid.0,
                    mid.1,
                    end.0,
                    end.1,
                ),
            };
            builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
        })
        .collect()
}

fn format_outline(primitives: &[OutlinePrimitive], layer: &str, width: f64) -> String {
    primitives
        .iter()
        .map(|primitive| match primitive {
            OutlinePrimitive::Line { start, end } => {
                format_gr_line(start.0, start.1, end.0, end.1, layer, width)
            }
            OutlinePrimitive::Arc { start, mid, end } => {
                format_gr_arc(*start, *mid, *end, layer, width)
            }
        })
        .collect::<Vec<_>>()
        .join("")
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

/// What replacing the board outline over IPC found and did.
enum OutlineIpcOutcome {
    /// Outline replaced; carries how many old Edge.Cuts segments were removed.
    Replaced(usize),
    /// The existing outline holds something a rectangle cannot honestly
    /// replace (an arc, polygon, rounded rect…). Nothing was written.
    NotPlainSegments(String),
}

/// Partition a live board's `KotPcbShape` items into Edge.Cuts segment KIIDs
/// and the kinds of any non-segment Edge.Cuts shapes.
///
/// Pure so it can be tested without a live KiCAD; the decode is guarded by the
/// type URL per the #244 rule — a pad-shaped `Any` must not be mistaken for a
/// shape.
pub(super) fn partition_edge_cuts_shapes(
    items: &[prost_types::Any],
) -> (Vec<String>, Vec<&'static str>) {
    use copperpour_ipc::gen::kiapi;
    use prost::Message;

    let mut segment_ids = Vec::new();
    let mut other_kinds = Vec::new();
    for item in items {
        if !builders::any_is(item, "kiapi.board.types.BoardGraphicShape") {
            continue;
        }
        let Ok(shape) = kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
        else {
            continue;
        };
        if shape.layer != kiapi::board::types::BoardLayer::BlEdgeCuts as i32 {
            continue;
        }
        use kiapi::common::types::graphic_shape::Geometry;
        match shape.shape.as_ref().and_then(|s| s.geometry.as_ref()) {
            Some(Geometry::Segment(_)) => {
                if let Some(id) = shape.id.as_ref().filter(|id| !id.value.is_empty()) {
                    segment_ids.push(id.value.clone());
                }
            }
            Some(Geometry::Rectangle(_)) => other_kinds.push("rectangle"),
            Some(Geometry::Arc(_)) => other_kinds.push("arc"),
            Some(Geometry::Circle(_)) => other_kinds.push("circle"),
            Some(Geometry::Polygon(_)) => other_kinds.push("polygon"),
            Some(Geometry::Bezier(_)) => other_kinds.push("bezier"),
            None => other_kinds.push("unknown shape"),
        }
    }
    (segment_ids, other_kinds)
}

/// The refusal both write paths share when the outline is not plain segments.
fn outline_not_replaceable(kinds: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "set_board_size".to_string(),
            reasons: vec![format!(
                "existing board outline includes {kinds} on Edge.Cuts"
            )],
        },
        format!(
            "The existing board outline includes {kinds} on Edge.Cuts, which a plain \
             rectangle cannot honestly replace — Copperpour refused before writing \
             anything. Edit the outline in pcbnew, or delete the old outline first \
             if the rectangle is really what you want."
        ),
    )
}

pub(super) async fn handle_set_board_size(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let width = match require_f64(args, "width") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let height = match require_f64(args, "height") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let ox = args["origin_x"].as_f64().unwrap_or(0.0);
    let oy = args["origin_y"].as_f64().unwrap_or(0.0);

    let x2 = ox + width;
    let y2 = oy + height;
    let w = 0.05_f64;

    // Try IPC first (live board in KiCAD, undo-aware); fall through to file
    // edit. Both paths REPLACE the existing outline: since the first release
    // this tool only ever appended, so every resize added a second rectangle
    // to Edge.Cuts and the board failed DRC with a self-intersecting outline
    // while the tool reported success (#314).
    let items = rect_outline_items(ox, oy, x2, y2, w);
    let fallback_reason = match attempt_ipc_write(ctx, &board_path, "board size", move |c| {
        let existing =
            c.get_items(copperpour_ipc::gen::kiapi::common::types::KiCadObjectType::KotPcbShape)?;
        let (segment_ids, other_kinds) = partition_edge_cuts_shapes(&existing);
        if !other_kinds.is_empty() {
            return Ok(OutlineIpcOutcome::NotPlainSegments(other_kinds.join(", ")));
        }
        let removed = segment_ids.len();
        c.run_commit("Set board size", |c| {
            c.delete_items(segment_ids.clone())?;
            c.create_items(items.clone()).map(|_| ())
        })?;
        Ok(OutlineIpcOutcome::Replaced(removed))
    })
    .await?
    {
        BoardWrite::Ipc(OutlineIpcOutcome::Replaced(removed)) => {
            return Ok(CallToolResult::json(&json!({
                "width": width, "height": height,
                "x1": ox, "y1": oy, "x2": x2, "y2": y2,
                "replaced_segments": removed,
                "source": "ipc"
            })))
        }
        // The refusal is Copperpour's, not KiCAD's — do not route it through the
        // Refused arm, whose wording attributes the rejection to KiCAD (#230).
        BoardWrite::Ipc(OutlineIpcOutcome::NotPlainSegments(kinds)) => {
            return Ok(outline_not_replaceable(&kinds))
        }
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::File(reason) => reason,
    };

    let content = read_consistent(&board_path)?;

    // Locate every existing top-level Edge.Cuts graphic. Plain `gr_line`s are
    // replaced; anything else refuses, because silently deleting an arc or
    // polygon outline would be guessing at design intent.
    let mut edits = Vec::new();
    let mut removed = 0usize;
    let mut other_kinds: Vec<String> = Vec::new();
    for (start, end) in find_direct_child_blocks(&content, "kicad_pcb") {
        let block = &content[start..end];
        let tag = block
            .trim_start_matches('(')
            .split_whitespace()
            .next()
            .unwrap_or("");
        if !tag.starts_with("gr_") || !block.contains("\"Edge.Cuts\"") {
            continue;
        }
        if tag == "gr_line" {
            let (ws_start, _) =
                find_block_with_leading_whitespace(&content, start).unwrap_or((start, end));
            edits.push(SexpEdit::replace(ws_start, end, String::new()));
            removed += 1;
        } else {
            other_kinds.push(tag.trim_start_matches("gr_").to_string());
        }
    }
    if !other_kinds.is_empty() {
        return Ok(outline_not_replaceable(&other_kinds.join(", ")));
    }

    let lines = format!(
        "{}{}{}{}",
        format_gr_line(ox, oy, x2, oy, "Edge.Cuts", w),
        format_gr_line(x2, oy, x2, y2, "Edge.Cuts", w),
        format_gr_line(x2, y2, ox, y2, "Edge.Cuts", w),
        format_gr_line(ox, y2, ox, oy, "Edge.Cuts", w),
    );
    let close_pos = content.rfind(')').unwrap_or(content.len());
    edits.push(SexpEdit::insert(close_pos, lines));
    if let Some(conflict) = write_board_edits(&board_path, "set_board_size", content, edits)? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "width": width, "height": height,
        "x1": ox, "y1": oy, "x2": x2, "y2": y2,
        "replaced_segments": removed,
        "source": "file",
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

pub(super) async fn handle_add_board_outline(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let corner_radius = match args.get("corner_radius") {
        None | Some(serde_json::Value::Null) => 0.0,
        Some(value) => match value.as_f64() {
            Some(radius) => radius,
            None => {
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "corner_radius".to_string(),
                        reason: "must be a number".to_string(),
                    },
                    "Argument 'corner_radius' must be a number",
                ));
            }
        },
    };
    let primitives = match rounded_rectangle_outline(x1, y1, x2, y2, corner_radius) {
        Ok(primitives) => primitives,
        Err((field, reason)) => {
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: field.to_string(),
                    reason: reason.clone(),
                },
                format!("Argument '{field}' is invalid: {reason}"),
            ));
        }
    };
    let w = 0.05_f64;
    let line_count = primitives
        .iter()
        .filter(|primitive| matches!(primitive, OutlinePrimitive::Line { .. }))
        .count();
    let arc_count = primitives.len() - line_count;

    let items = outline_items(&primitives, w);
    let fallback_reason = match attempt_ipc_write(ctx, &board_path, "board outline", move |c| {
        c.create_items(items).map(|_| ())
    })
    .await?
    {
        BoardWrite::Ipc(()) => {
            return Ok(CallToolResult::json(&json!({
                "x1": x1, "y1": y1, "x2": x2, "y2": y2,
                "width": (x2-x1).abs(), "height": (y2-y1).abs(),
                "corner_radius": corner_radius,
                "line_count": line_count, "arc_count": arc_count,
                "source": "ipc"
            })))
        }
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::File(reason) => reason,
    };

    let outline = format_outline(&primitives, "Edge.Cuts", w);

    let content = read_consistent(&board_path)?;
    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_board_outline",
        content,
        vec![SexpEdit::insert(close_pos, outline)],
    )? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "x1": x1, "y1": y1, "x2": x2, "y2": y2,
        "width": (x2-x1).abs(), "height": (y2-y1).abs(),
        "corner_radius": corner_radius,
        "line_count": line_count, "arc_count": arc_count,
        "source": "file",
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}
