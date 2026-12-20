//! Shared helpers for the `sch_wiring` toolset.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::sch_connectivity::kicad_schematic_mm;
use copperpour_sexp::{
    geometry::round6,
    writer::{SexpEdit, apply_edits, find_direct_child_blocks},
};

// ─── Shared: insert wires/labels BEFORE symbol instances ─────────────────────
//
// KiCAD 10 requires this element order in .kicad_sch files:
//   1. lib_symbols
//   2. wire, bus, junction, no_connect, net_label, global_label, text, etc.
//   3. symbol (instances) — MUST come last
//
// So wires and labels must be inserted before the first (symbol block,
// NOT at the end of the file.

pub fn insert_before_close(content: &str, new_sexp: &str) -> String {
    // Find the first top-level (symbol block — insert before it
    let item_pos = find_first_symbol_instance(content)
        .unwrap_or_else(|| content.rfind(')').unwrap_or(content.len()));
    let line_start = content[..item_pos].rfind('\n').map_or(0, |pos| pos + 1);
    let insert_pos = if content[line_start..item_pos]
        .chars()
        .all(char::is_whitespace)
    {
        line_start
    } else {
        item_pos
    };
    // In the sheet's line ending: a CRLF sheet stays CRLF (#1513).
    let insertion = copperpour_sexp::writer::as_written_into(
        &format!("{}\n", new_sexp.trim_matches('\n')),
        content,
    );
    let edits = vec![SexpEdit::insert(insert_pos, insertion)];
    apply_edits(content.to_string(), edits)
}

/// Find the byte offset of the first top-level symbol instance in the schematic.
/// Top-level instances have `(lib_id` as a child, while lib_symbols definitions don't.
/// Returns the position where wires/labels should be inserted BEFORE.
pub(crate) fn find_first_symbol_instance(content: &str) -> Option<usize> {
    for (start, end) in find_direct_child_blocks(content, "kicad_sch") {
        let block = &content[start..end];
        if block.starts_with("(symbol") && block.contains("(lib_id ") {
            return Some(start);
        }
    }
    None
}

pub(super) fn saved_wire_point((x, y): (f64, f64)) -> (f64, f64) {
    (kicad_schematic_mm(round6(x)), kicad_schematic_mm(round6(y)))
}

/// A `stale_target` refusal: the schematic holds no item `target` names.
pub(crate) fn stale_item(target: impl Into<String>, message: impl Into<String>) -> CallToolResult {
    let message = message.into();
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: target.into(),
            reason: message.clone(),
        },
        message,
    )
}

/// An `invalid_argument` refusal on `field` that keeps its own `message`.
pub(super) fn invalid_field(
    field: &str,
    reason: &str,
    message: impl Into<String>,
) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: reason.to_string(),
        },
        message,
    )
}
