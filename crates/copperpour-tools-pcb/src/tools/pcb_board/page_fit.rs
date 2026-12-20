//! Drawing-sheet clearance for a single saved PCB, including overhanging items.

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    BoardAccess, ContextFlavor, ToolContext, ToolDef, board_source, canonical_or_raw, get_path,
    invalid_arg, malformed_file_refusal, paper_dimensions, read_file_or_refusal,
};
use copperpour_sexp::{
    SexpNode,
    board::board_edges_bbox,
    bounds::{Bbox, BoardItemBounds, board_page_bounds},
    drawing_sheet::{DrawingArea, plotted_size},
    geometry::round6,
    parse_sexp,
    writer::{parent_directory, read_consistent},
};
use serde_json::{Map, Value, json};
use std::path::Path;

#[cfg(test)]
mod tests;

const READ_FAILED: &str = "Cannot check page fit for board";
const CLEARANCE_MM: f64 = 5.0;
type Size = (f64, f64);

pub(in crate::tools) fn tool<F: ContextFlavor>() -> ToolDef<F> {
    tool!(
        "check_board_page_fit",
        "Check the saved board's Edge.Cuts and item boxes against its drawing frame and \
         title block in mm. Excludes unsaved changes. Unmeasured text or unknown geometry \
         makes fits null unless a measured box already conflicts. For a complete non-fit, \
         look for the smallest landscape ISO A paper no smaller on either axis and a \
         whole-mm move centring the items with at least 5 mm clearance. Changes nothing.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to the saved .kicad_pcb file" }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_check_board_page_fit(args, ctx) }
    )
    .with_board_access(BoardAccess::SavedSnapshot)
}

fn handle_check_board_page_fit(
    args: &Value,
    ctx: &ToolContext<impl ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = canonical_or_raw(&get_path(args, "board")?);
    if board_path.as_os_str().is_empty() || board_path.metadata().is_ok_and(|m| !m.is_file()) {
        return Ok(invalid_arg("board", "expected a .kicad_pcb file path"));
    }
    let text = match read_file_or_refusal(&board_path, "Board file", READ_FAILED)? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let tree = match parse_sexp(&text) {
        Ok(tree) => tree,
        Err(e) => {
            return Ok(malformed_file_refusal(
                &board_path,
                READ_FAILED,
                e.to_string(),
            ));
        }
    };
    if tree.head() != Some("kicad_pcb") {
        return Ok(malformed_file_refusal(
            &board_path,
            READ_FAILED,
            "expected a kicad_pcb document".into(),
        ));
    }

    let mut body = saved_report(&tree, &board_path);
    board_source::provenance(
        &mut body,
        json!({
            "paper": board_source::FROM_SAVED_BOARD,
            "outline": board_source::FROM_SAVED_BOARD,
            "bounds": board_source::FROM_SAVED_BOARD,
        }),
        board_source::saved_snapshot_evidence(ctx, &board_path),
    );
    Ok(CallToolResult::json(&body))
}

fn saved_report(tree: &SexpNode, board_path: &Path) -> Value {
    let mut source = json!({"kind":"unresolved"});
    // KiCad 5's page can belong to a legacy .pro with its own drawing sheet.
    let sheet = match tree.find("page") {
        Some(_) => Err("legacy_page"),
        None => worksheet(&board_path.with_extension("kicad_pro"), &mut source),
    };
    let mut body = report(
        tree,
        sheet.as_ref().map(Option::as_ref).map_err(|e| *e),
        &board_page_bounds(tree),
    );
    body["board"] = json!(board_path);
    body["drawing_sheet"] = source;
    body
}

fn worksheet(project: &Path, source: &mut Value) -> Result<Option<SexpNode>, &'static str> {
    if project
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        source["kind"] = json!("builtin");
        return Ok(None);
    }
    source["project"] = json!(project);
    if !project.is_file() {
        return Err("unresolved_project_path");
    }
    let text = read_consistent(project).map_err(|_| "unreadable_project")?;
    let settings: Map<String, Value> =
        serde_json::from_str(&text).map_err(|_| "unreadable_project")?;
    let configured = match settings.get("pcbnew") {
        None => None,
        Some(Value::Object(pcb)) => pcb.get("page_layout_descr_file"),
        _ => return Err("invalid_worksheet_setting"),
    };
    let name = match configured {
        None => "",
        Some(Value::String(name)) => name,
        _ => return Err("invalid_worksheet_setting"),
    };
    if name.is_empty() {
        source["kind"] = json!("builtin");
        return Ok(None);
    }
    source["configured_path"] = json!(name);
    let path = worksheet_path(project, name)?;
    let text = read_consistent(&path).map_err(|_| "unreadable_worksheet")?;
    let tree = parse_sexp(&text).map_err(|_| "invalid_worksheet")?;
    source["kind"] = json!("custom");
    Ok(Some(tree))
}

fn worksheet_path(project: &Path, name: &str) -> Result<std::path::PathBuf, &'static str> {
    let relative = name
        .strip_prefix("${KIPRJMOD}/")
        .or_else(|| name.strip_prefix("${KIPRJMOD}\\"))
        .unwrap_or(name);
    let path = parent_directory(project).join(relative);
    if relative.contains('$') || !path.is_file() {
        return Err("unresolved_worksheet_path");
    }
    Ok(path)
}

fn paper_size(tree: &SexpNode) -> Result<Size, &'static str> {
    let Some(paper) = tree.find("paper") else {
        return plotted_size((297.0, 210.0));
    };
    let invalid = "invalid_paper_size";
    let name = paper.get(1).and_then(SexpNode::as_str).ok_or(invalid)?;
    let size = match &paper.children().ok_or(invalid)?[2..] {
        [_, _] if name == "User" => super::info::paper_size_mm(tree).ok_or(invalid)?,
        [] => paper_dimensions(name).map_err(|_| invalid)?,
        [orientation] if orientation.as_str() == Some("portrait") => {
            let (w, h) = paper_dimensions(name).map_err(|_| invalid)?;
            (h, w)
        }
        _ => return Err(invalid),
    };
    plotted_size(size)
}

fn area(sheet: Option<&SexpNode>, paper: Size) -> Result<DrawingArea, &'static str> {
    match sheet {
        Some(custom) => DrawingArea::custom(paper, custom),
        None => DrawingArea::builtin(paper),
    }
}

fn report(
    tree: &SexpNode,
    sheet: Result<Option<&SexpNode>, &'static str>,
    bounds: &BoardItemBounds,
) -> Value {
    let (name, paper) = match tree.find_str("page") {
        Some(legacy) => (legacy.to_owned(), Err("legacy_page")),
        None => (super::info::paper_name(tree), paper_size(tree)),
    };
    let drawing = sheet.and_then(|s| area(s, paper?));
    let (frame, title) = match (drawing, paper, sheet) {
        (Ok(a), _, _) => (Some(a.frame), Some(a.title_block)),
        (Err(_), Ok(size), Ok(Some(custom))) => DrawingArea::custom_rectangles(size, custom),
        _ => (None, None),
    };
    let outline = board_edges_bbox(tree);
    let items = bounds.union();
    let findings = conflicts(outline, bounds, frame, title);
    let complete = drawing.is_ok()
        && outline.is_some()
        && bounds.skipped == 0
        && bounds.not_measured.is_empty();
    let fits = if findings.is_empty() {
        complete.then_some(true)
    } else {
        Some(false)
    };
    let suggestion = match (complete, fits, paper, sheet, items) {
        (true, Some(false), Ok(size), Ok(sheet), Some(items)) => {
            suggest(size, |size| area(sheet, size), items)
        }
        _ => None,
    };
    json!({
        "paper": name,
        "plotted_paper_mm": paper.ok().map(|(w,h)| json!({"width": round6(w), "height": round6(h)})),
        "drawing_area": {"frame_mm": frame.map(coords), "title_block_mm": title.map(coords)},
        "drawing_area_unavailable": drawing.err(),
        "outline_bbox_mm": outline.map(coords),
        "measured_items_bbox_mm": items.map(coords),
        "measured_item_counts": bounds.measured(),
        "unmeasured_item_counts": bounds.not_measured,
        "skipped_item_count": bounds.skipped,
        "coverage_complete": complete,
        "fits": fits, "findings": findings, "suggestion": suggestion,
    })
}

fn conflicts(
    outline: Option<Bbox>,
    bounds: &BoardItemBounds,
    frame: Option<Bbox>,
    title: Option<Bbox>,
) -> Vec<Value> {
    let mut findings = Vec::new();
    let boxes = outline.into_iter().map(|b| ("Edge.Cuts", None, b)).chain(
        bounds
            .items
            .iter()
            .map(|i| (i.class.key(), i.uuid.as_deref(), i.bbox)),
    );
    for (kind, uuid, bbox) in boxes {
        let outside = frame.map(|f| !inside(bbox, f));
        let intrusion = title.map(|t| overlaps(bbox, t));
        if outside == Some(true) || intrusion == Some(true) {
            findings.push(json!({
                "kind": kind, "uuid": uuid, "bbox_mm": coords(bbox),
                "outside_frame": outside, "intrudes_title_block": intrusion,
            }));
        }
    }
    findings
}

fn coords((l, t, r, b): Bbox) -> [f64; 4] {
    [l, t, r, b].map(round6)
}

// Compare at KiCad's nm resolution: whole mils converted to mm can land just
// short of a boundary (e.g. 198.00719999999998 instead of 198.0072).
fn inside(bbox: Bbox, frame: Bbox) -> bool {
    let [l, t, r, b] = coords(bbox);
    let [x0, y0, x1, y1] = coords(frame);
    l >= x0 && t >= y0 && r <= x1 && b <= y1
}

fn overlaps(bbox: Bbox, title: Bbox) -> bool {
    let [l, t, r, b] = coords(bbox);
    let [x0, y0, x1, y1] = coords(title);
    l < x1 && t < y1 && r > x0 && b > y0
}

fn suggest(
    (width, height): Size,
    drawing_area: impl Fn(Size) -> Result<DrawingArea, &'static str>,
    (l, t, r, b): Bbox,
) -> Option<Value> {
    for paper in ["A5", "A4", "A3", "A2", "A1", "A0"] {
        let size = plotted_size(paper_dimensions(paper).ok()?).ok()?;
        if size.0 < width.max(height) || size.1 < width.min(height) {
            continue;
        }
        // A portrait title block can be too tall for the landscape equivalent.
        let Ok(drawing) = drawing_area(size) else {
            continue;
        };
        // Check the whole-mm Move Exactly offset, including all overhangs.
        let dx = ((size.0 - l - r) / 2.0).round();
        let dy = ((size.1 - t - b) / 2.0).round();
        let m = CLEARANCE_MM;
        let moved = (l + dx - m, t + dy - m, r + dx + m, b + dy + m);
        if inside(moved, drawing.frame) && !overlaps(moved, drawing.title_block) {
            return Some(json!({
                "paper": paper, "portrait": false, "clearance_mm": m,
                "translation_mm": {"x": dx, "y": dy}
            }));
        }
    }
    None
}
