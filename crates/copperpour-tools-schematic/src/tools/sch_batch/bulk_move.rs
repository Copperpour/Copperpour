//! `bulk_move_schematic_components`: shift many symbols at once, including
//! their property/field text translations.

use crate::mcp::protocol::CallToolResult;
use crate::tools::find_all_symbol_instance_blocks;
use crate::tools::get_path;
use crate::tools::require_array;
use crate::tools::require_f64;
use copperpour_schematic_editor as cse;
use copperpour_sexp::geometry::snap_point;
use copperpour_sexp::writer::apply_edits;
use copperpour_sexp::writer::read_consistent;
use copperpour_sexp::writer::write_atomic_if_unchanged;
use copperpour_sexp::writer::SexpEdit;
use serde_json::json;

/// Edits translating every `(property …)` anchor inside the symbol block at
/// `sym_start..sym_end` by `(ddx, ddy)`.
///
/// A property's own rotation is left untouched: a translation does not turn
/// text. Each property is a direct child of the symbol, and its anchor the
/// direct `(at …)` child of the property, so a name or value containing
/// `(property` or `(at ` is never taken for one (#94).
fn property_translation_edits(
    content: &str,
    sym_start: usize,
    sym_end: usize,
    ddx: f64,
    ddy: f64,
) -> Vec<SexpEdit> {
    use copperpour_sexp::writer::direct_children_with_tag;
    if ddx == 0.0 && ddy == 0.0 {
        return Vec::new();
    }
    let symbol = &content[sym_start..sym_end];
    let mut edits = Vec::new();
    for (prop_start, prop_end) in direct_children_with_tag(symbol, "symbol", "property") {
        let prop = &symbol[prop_start..prop_end];
        let Some((at_start, at_end)) = direct_children_with_tag(prop, "property", "at")
            .into_iter()
            .next()
        else {
            continue;
        };
        // Between the `(at` head and the closing parenthesis.
        let at_abs = sym_start + prop_start + at_start + "(at".len();
        let at_end = sym_start + prop_start + at_end - 1;
        let parts: Vec<&str> = content[at_abs..at_end].split_whitespace().collect();
        let (Some(px), Some(py)) = (
            parts.first().and_then(|s| s.parse::<f64>().ok()),
            parts.get(1).and_then(|s| s.parse::<f64>().ok()),
        ) else {
            continue;
        };
        let rot = parts.get(2).copied().unwrap_or("0");
        edits.push(SexpEdit::replace(
            at_abs,
            at_end,
            format!(
                " {} {} {rot}",
                cse::types::fmt_f64(px + ddx),
                cse::types::fmt_f64(py + ddy)
            ),
        ));
    }
    edits
}

pub(super) async fn handle_bulk_move(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
    let refs = match require_array(args, "references") {
        Ok(a) => a.clone(),
        Err(e) => return Ok(e),
    };
    let dx = match require_f64(args, "dx") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let dy = match require_f64(args, "dy") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    let mut edits: Vec<SexpEdit> = Vec::new();
    let mut moved: Vec<serde_json::Value> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for ref_val in &refs {
        let reference = match ref_val.as_str() {
            Some(r) => r,
            None => continue,
        };

        // Every placement of this reference — a multi-unit part has one block
        // per unit, and shifting only the first would tear the part apart.
        let blocks = find_all_symbol_instance_blocks(&content, reference);
        if blocks.is_empty() {
            errors.push(format!("'{}' not found", reference));
            continue;
        }

        let mut placements: Vec<serde_json::Value> = Vec::new();
        for (sym_start, sym_end) in blocks {
            // The symbol's own (at X Y [ROT]): its direct child, not the
            // first `(at ` in the text, which a lib_id can hold (#94).
            let sym_block = &content[sym_start..sym_end];
            let Some((at_rel, at_close)) =
                copperpour_sexp::writer::direct_children_with_tag(sym_block, "symbol", "at")
                    .into_iter()
                    .next()
            else {
                errors.push(format!("No (at) in symbol '{}'", reference));
                continue;
            };
            let at_abs = sym_start + at_rel + "(at".len();
            let at_end = sym_start + at_close - 1;

            let at_str = &content[at_abs..at_end];
            let parts: Vec<&str> = at_str.split_whitespace().collect();
            let x = parts
                .first()
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let y = parts
                .get(1)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let rot = parts
                .get(2)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);

            let (new_x, new_y) = snap_point(x + dx, y + dy, 1.27);
            edits.push(SexpEdit::replace(
                at_abs,
                at_end,
                format!(" {new_x} {new_y} {rot}"),
            ));
            // Property coordinates are ABSOLUTE in .kicad_sch, so the field
            // text does not follow the symbol on its own — moving only the
            // symbol's own (at …) strands Reference and Value at the old
            // location (#202). Shift them by the delta the symbol *actually*
            // moved, which is the snapped one, or they drift relative to the
            // part. `Symbol::translate` does the same on the typed path.
            edits.extend(property_translation_edits(
                &content,
                sym_start,
                sym_end,
                new_x - x,
                new_y - y,
            ));
            placements.push(json!({
                "old_x": x, "old_y": y,
                "new_x": new_x, "new_y": new_y
            }));
        }

        if !placements.is_empty() {
            moved.push(json!({
                "reference": reference,
                "units": placements.len(),
                "placements": placements
            }));
        }
    }

    // No-connect carry needs the symbols behind its markers (#626). Junction
    // reconciliation owns the content-to-content pin diff below (#624), so a
    // sheet without markers skips this separate planning parse entirely.
    let needs_trees = expected.contains("(no_connect");
    let tree_of = |src: &str| -> Option<copperpour_sexp::SexpNode> {
        needs_trees
            .then(|| copperpour_sexp::parse_sexp(src).ok())
            .flatten()
    };
    let before_tree = tree_of(&expected);

    let new_content = apply_edits(content, edits);
    let after_tree = tree_of(&new_content);

    // A no-connect belongs to the pin, not to the coordinate it was dropped
    // on, so it travels in this same write — and the reconciliation below then
    // sees it at the arrival point and adds no dot (#626).
    let carried = if expected.contains("(no_connect") {
        let (Some(before), Some(after)) = (&before_tree, &after_tree) else {
            return Ok(crate::tools::sch_wiring::no_connect_carry_unreadable(
                &sch_path,
            ));
        };
        match crate::tools::sch_wiring::plan_no_connect_carry(before, after) {
            Ok(carried) => carried,
            Err(error) => return Ok(error.into_result(&sch_path)),
        }
    } else {
        Vec::new()
    };
    let Some(new_content) =
        crate::tools::sch_wiring::apply_no_connect_carries(new_content, &carried)
    else {
        return Ok(crate::tools::sch_wiring::no_connect_carry_unwritable(
            &sch_path,
        ));
    };

    let (new_content, junctions_added, junctions_pruned) =
        crate::tools::sch_wiring::reconcile_junctions_for_placement(&expected, new_content);

    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    let moved_markers = match crate::tools::sch_wiring::observed_no_connect_moves(
        &sch_path,
        "bulk_move_schematic_components",
        &carried,
    )? {
        Ok(moved) => moved,
        Err(error) => return Ok(error),
    };

    Ok(CallToolResult::json(&json!({
        "moved_count": moved.len(),
        "moved": moved,
        "dx": dx, "dy": dy,
        "junctions_added_count": junctions_added,
        "junctions_pruned_count": junctions_pruned,
        "no_connects_moved_count": moved_markers.len(),
        "no_connects_moved": moved_markers,
        "errors": errors
    })))
}
