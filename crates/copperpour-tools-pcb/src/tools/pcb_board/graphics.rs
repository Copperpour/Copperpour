//! Scanning, filtering, and formatting of board graphics, and the
//! delete_graphics tool.

use super::common::{block_origin, block_tag};
use super::write_gate::{BoardWrite, NoLiveBoard, attempt_ipc_write, write_board_edits};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{ToolContext, get_path, opt_str_list};
use copperpour_sexp::{
    parser::parse_sexp,
    writer::{SexpEdit, find_block_with_leading_whitespace, find_direct_child_blocks, new_uuid},
};
use serde_json::json;

// ─── Board graphics ───────────────────────────────────────────────────────────

/// The graphic kinds `delete_graphics` names, in the vocabulary both the live
/// and the file reader answer in.
///
/// `shape` is the live path's fallback for a shape KiCad sends with no
/// geometry it knows (`copperpour_ipc::client::shape_kind_and_origin`), as it
/// reads KiCad 11's ellipses; the file reader names those the same. It is in the
/// list so that everything the tool can *report* is also something a `types` filter
/// can *select* — otherwise such an item would be undeletable by kind.
pub(super) const GRAPHIC_KINDS: [&str; 10] = [
    "line",
    "rect",
    "arc",
    "circle",
    "poly",
    "curve",
    "shape",
    "text",
    "textbox",
    "dimension",
];

/// The kind name for a board file's top-level graphic block, or `None` for
/// anything that is not a graphic — footprints, zones, tracks, the setup
/// block. `(image …)` is deliberately absent: KiCad 10's `ReferenceImage`
/// message is an empty placeholder, so the live path cannot see one and
/// deleting it from the file only would make the two paths disagree.
pub(in crate::tools) fn graphic_kind(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "gr_line" => "line",
        "gr_rect" => "rect",
        "gr_arc" => "arc",
        "gr_circle" => "circle",
        "gr_poly" => "poly",
        "gr_curve" => "curve",
        "gr_ellipse" | "gr_ellipse_arc" => "shape",
        "gr_text" => "text",
        "gr_text_box" => "textbox",
        "dimension" => "dimension",
        _ => return None,
    })
}

/// A graphic read out of a board file, with the byte range to cut to delete it.
pub(super) struct FileGraphic {
    uuid: String,
    kind: &'static str,
    pub(super) layer: String,
    pub(super) origin: Option<(f64, f64)>,
    /// Byte range of the block including its leading whitespace, so deleting
    /// it leaves no blank line behind.
    span: (usize, usize),
}

/// Every top-level graphic in a board file, in file order.
///
/// Only direct children of `(kicad_pcb …)` count: a `gr_line` inside a
/// footprint belongs to that footprint, and this tool must never cut one out.
pub(super) fn read_file_graphics(content: &str) -> Vec<FileGraphic> {
    find_direct_child_blocks(content, "kicad_pcb")
        .into_iter()
        .filter_map(|(start, end)| {
            // Read the head tag out of the slice before parsing: a board's
            // top-level blocks are overwhelmingly footprints, segments, vias,
            // and zones, and building an AST for each of those just to throw
            // it away parses most of the file for nothing.
            let kind = graphic_kind(block_tag(&content[start..end])?)?;
            let node = parse_sexp(&content[start..end]).ok()?;
            Some(FileGraphic {
                uuid: node.find_str("uuid").unwrap_or_default().to_string(),
                kind,
                layer: node.find_str("layer").unwrap_or_default().to_string(),
                origin: block_origin(&node),
                span: find_block_with_leading_whitespace(content, start).unwrap_or((start, end)),
            })
        })
        .collect()
}

/// The `delete_graphics` filter: a graphic matches when it satisfies every
/// filter given (unset filters match everything).
#[derive(Clone)]
struct GraphicFilter {
    uuids: Option<Vec<String>>,
    kinds: Option<Vec<String>>,
    layer: Option<String>,
}

impl GraphicFilter {
    fn matches(&self, uuid: &str, kind: &str, layer: &str) -> bool {
        self.uuids
            .as_ref()
            .is_none_or(|wanted| wanted.iter().any(|w| w == uuid))
            && self
                .kinds
                .as_ref()
                .is_none_or(|wanted| wanted.iter().any(|w| w == kind))
            && self.layer.as_ref().is_none_or(|wanted| wanted == layer)
    }

    fn is_empty(&self) -> bool {
        self.uuids.is_none() && self.kinds.is_none() && self.layer.is_none()
    }
}

// ─── S-expression format helpers ──────────────────────────────────────────────

pub(in crate::tools) fn format_gr_line(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    layer: &str,
    width: f64,
) -> String {
    let uuid = new_uuid();
    format!(
        "\n  (gr_line\n    (start {x1} {y1})\n    (end {x2} {y2})\n    \
         (stroke (width {width}) (type solid))\n    (layer \"{layer}\")\n    (uuid \"{uuid}\")\n  )"
    )
}

pub(in crate::tools) fn format_gr_arc(
    start: (f64, f64),
    mid: (f64, f64),
    end: (f64, f64),
    layer: &str,
    width: f64,
) -> String {
    let uuid = new_uuid();
    format!(
        "\n  (gr_arc\n    (start {} {})\n    (mid {} {})\n    (end {} {})\n    \
         (stroke (width {width}) (type solid))\n    (layer \"{layer}\")\n    (uuid \"{uuid}\")\n  )",
        start.0, start.1, mid.0, mid.1, end.0, end.1
    )
}

/// A standalone filled polygon graphic (`gr_poly`), not tied to a net or zone
/// fill — used for imported artwork rather than copper pours.
pub(super) fn format_gr_poly(points: &[(f64, f64)], layer: &str) -> String {
    let uuid = new_uuid();
    let pts: String = points
        .iter()
        .map(|(x, y)| format!("\n      (xy {x} {y})"))
        .collect();
    format!(
        "\n  (gr_poly\n    (pts{pts}\n    )\n    \
         (stroke (width 0) (type solid))\n    (fill solid)\n    \
         (layer \"{layer}\")\n    (uuid \"{uuid}\")\n  )"
    )
}

pub(in crate::tools) fn graphic_json(
    uuid: &str,
    kind: &str,
    layer: &str,
    origin: Option<(f64, f64)>,
) -> serde_json::Value {
    json!({
        "uuid": uuid,
        "type": kind,
        "layer": layer,
        "x": origin.map(|(x, _)| x),
        "y": origin.map(|(_, y)| y),
    })
}

/// The saved board's text, or the refusal for a board path that cannot be
/// read as one. Only the document read is classified: a failure to take
/// Copperpour's own lock propagates, as in `read_file_or_refusal`.
fn read_saved_board(board: &std::path::Path) -> anyhow::Result<Result<String, CallToolResult>> {
    read_saved_board_for(board, "deleted")
}

/// As [`read_saved_board`], naming `action` in the refusal message.
pub(in crate::tools) fn read_saved_board_for(
    board: &std::path::Path,
    action: &str,
) -> anyhow::Result<Result<String, CallToolResult>> {
    use copperpour_sexp::{DocumentReadError, SexpError};
    let error = match copperpour_sexp::read_consistent_with_stage(board) {
        Ok(content) => return Ok(Ok(content)),
        Err(DocumentReadError::Lock(error)) => return Err(error.into()),
        Err(DocumentReadError::Document(error)) => error,
    };
    let shown = board.display();
    let not_a_file = if board.is_dir() {
        Some(format!(
            "expected a .kicad_pcb file, got a directory: '{shown}'"
        ))
    } else if board.as_os_str().is_empty() {
        Some("expected a .kicad_pcb file, got an empty path".to_string())
    } else {
        None
    };
    let (kind, cause, recovery) = match (&error, not_a_file) {
        (_, Some(reason)) => (
            ToolErrorKind::InvalidArgument {
                field: "board".to_string(),
                reason: reason.clone(),
            },
            reason,
            "Pass the board file and retry.",
        ),
        (SexpError::Io(io), None) if io.kind() == std::io::ErrorKind::NotFound => (
            ToolErrorKind::file_not_found(board),
            format!("board file not found: '{shown}'"),
            "Check the path and retry.",
        ),
        (SexpError::Io(io), None) if io.kind() == std::io::ErrorKind::InvalidData => (
            ToolErrorKind::MalformedFile {
                path: shown.to_string(),
                reason: io.to_string(),
            },
            format!("cannot read board '{shown}': {io}"),
            "Restore a good copy of the board and retry.",
        ),
        _ => return Err(error.into()),
    };
    Ok(Err(CallToolResult::error_kind(
        kind,
        format!("Nothing was {action}: {cause}. {recovery}"),
    )))
}

pub(super) async fn handle_delete_graphics(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let uuids = match opt_str_list(args, "uuids") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let kinds = match opt_str_list(args, "types") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let layer = args["layer"].as_str().map(str::to_string);
    let dry_run = args["dry_run"].as_bool().unwrap_or(false);

    if let Some(unknown) = kinds
        .iter()
        .flatten()
        .find(|kind| !GRAPHIC_KINDS.contains(&kind.as_str()))
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "types".to_string(),
                reason: format!("unknown graphic type '{unknown}'"),
            },
            format!(
                "Unknown graphic type '{unknown}'. Valid types: {}.",
                GRAPHIC_KINDS.join(", ")
            ),
        ));
    }

    let filter = GraphicFilter {
        uuids,
        kinds,
        layer,
    };
    // An unfiltered call would wipe every graphic on the board. That is never
    // what a caller means by omitting the arguments, so it has to be spelled
    // out — layer by layer, or by UUID.
    if filter.is_empty() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "filter".to_string(),
                reason: "at least one of 'uuids', 'layer', or 'types' is required".to_string(),
            },
            "delete_graphics needs a filter: pass 'layer' (e.g. 'Edge.Cuts'), 'uuids', \
             or 'types'. Run it with dry_run to see what a filter would match."
                .to_string(),
        ));
    }

    // The board KiCad holds first. The fallback gate is the typed transport
    // classification plus session memory: file mode is available only when
    // this server has never observed the requested board live.
    let ipc_board = board_path.clone();
    let ipc_filter = filter.clone();
    let attempt = attempt_ipc_write(ctx, &board_path, "graphic deletion", move |c| {
        let document = c.find_open_board(&ipc_board)?;
        let matched: Vec<copperpour_ipc::IpcGraphic> = c
            .get_board_graphics_in(document.clone())?
            .into_iter()
            .filter(|g| ipc_filter.matches(&g.uuid, &g.kind, &g.layer))
            .collect();
        if !dry_run {
            if let Some(anonymous) = matched.iter().find(|g| g.uuid.is_empty()) {
                return Err(copperpour_ipc::PreflightRefusal::check_failed(format!(
                    "KiCad returned a {} on {} with no identifier, so it cannot be deleted; \
                     nothing was deleted. Delete it in KiCad, or narrow the filter so it \
                     does not match",
                    anonymous.kind, anonymous.layer
                ))
                .into());
            }
            // An empty match skips DeleteItems, but rollback can restore a match.
            c.check_staged_read("delete_graphics")?;
            c.delete_items_in(document, matched.iter().map(|g| g.uuid.clone()).collect())?;
        }
        Ok(matched)
    })
    .await?;

    let (graphics, source, fallback_reason) = match attempt {
        BoardWrite::Ipc(matched) => (
            matched
                .iter()
                .map(|g| {
                    graphic_json(
                        &g.uuid,
                        &g.kind,
                        &g.layer,
                        g.origin.as_ref().map(|p| (p.x, p.y)),
                    )
                })
                .collect::<Vec<_>>(),
            "ipc",
            None,
        ),
        BoardWrite::Refused(result) => return Ok(result),
        BoardWrite::File(reason) => {
            let content = match read_saved_board(&board_path)? {
                Ok(content) => content,
                Err(refusal) => return Ok(refusal),
            };
            let matched: Vec<FileGraphic> = read_file_graphics(&content)
                .into_iter()
                .filter(|g| filter.matches(&g.uuid, g.kind, &g.layer))
                .collect();
            let graphics = matched
                .iter()
                .map(|g| graphic_json(&g.uuid, g.kind, &g.layer, g.origin))
                .collect::<Vec<_>>();

            if !dry_run && !matched.is_empty() {
                let edits = matched
                    .iter()
                    .map(|g| SexpEdit::delete(g.span.0, g.span.1))
                    .collect();
                if let Some(conflict) =
                    write_board_edits(&board_path, "delete_graphics", content, edits)?
                {
                    return Ok(conflict);
                }
            }
            (graphics, "file", Some(reason))
        }
    };

    Ok(CallToolResult::json(&json!({
        "count": graphics.len(),
        "deleted": if dry_run { 0 } else { graphics.len() },
        "dry_run": dry_run,
        "graphics": graphics,
        "source": source,
        "fallback_reason": fallback_reason.as_ref().map(NoLiveBoard::evidence),
        "warning": if source == "file" && !dry_run {
            fallback_reason.as_ref().map(NoLiveBoard::warning)
        } else {
            None
        }
    })))
}
