//! Small S-expression and argument helpers shared across the board submodules.

use crate::mcp::protocol::CallToolResult;
use crate::tools::invalid_arg;
use copperpour_sexp::{geometry::round6, parser::SexpNode};

/// The head tag of a `(tag …)` block, without parsing it.
pub(crate) fn block_tag(block: &str) -> Option<&str> {
    let after_paren = block.strip_prefix('(')?;
    let end = after_paren
        .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .unwrap_or(after_paren.len());
    Some(&after_paren[..end])
}

/// The first defining point of a graphic block: a segment's `start`, a
/// circle's `center`, a text's `at`, or a polygon's first vertex.
pub(in crate::tools) fn block_origin(node: &SexpNode) -> Option<(f64, f64)> {
    for tag in ["start", "center", "at"] {
        if let Some(point) = node.find(tag) {
            if let (Some(x), Some(y)) = (point.get_f64(1), point.get_f64(2)) {
                return Some((x, y));
            }
        }
    }
    let xy = node.find("pts")?.find("xy")?;
    Some((xy.get_f64(1)?, xy.get_f64(2)?))
}

/// Byte offset of the `)` that closes the block opening at `open_pos`.
///
/// Balances parens while skipping quoted strings, so it is independent of how
/// the file is indented — KiCad 9 writes two spaces, KiCad 10 writes tabs, and
/// a probe for either is wrong on the other.
pub(super) fn close_of_block(content: &str, open_pos: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in content[open_pos..].char_indices() {
        if in_str {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open_pos + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The leading whitespace of the first entry inside the block at `open_pos`,
/// so an inserted sibling matches the file it is written into.
pub(super) fn entry_indent(content: &str, open_pos: usize) -> Option<String> {
    let after = &content[open_pos..];
    let nl = after.find('\n')?;
    let line = &after[nl + 1..];
    let indent: String = line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    (!indent.is_empty() && line[indent.len()..].starts_with('(')).then_some(indent)
}

pub(super) fn optional_positive_mm(
    args: &serde_json::Value,
    field: &str,
) -> Result<Option<f64>, CallToolResult> {
    match &args[field] {
        serde_json::Value::Null => Ok(None),
        value => {
            let Some(v) = value.as_f64().filter(|v| v.is_finite()) else {
                return Err(invalid_arg(field, "must be a finite number of millimetres"));
            };
            if v <= 0.0 {
                return Err(invalid_arg(field, "must be greater than zero"));
            }
            let nm = (v * 1_000_000.0).round();
            if !nm.is_finite() || nm > f64::from(i32::MAX) {
                return Err(invalid_arg(
                    field,
                    "is outside KiCad's board coordinate range (about ±2147 mm)",
                ));
            }
            let rounded = round6(v);
            if rounded <= 0.0 {
                return Err(invalid_arg(field, "rounds to zero millimetres"));
            }
            Ok(Some(v))
        }
    }
}

pub(super) fn optional_bool_arg(
    args: &serde_json::Value,
    field: &str,
) -> Result<bool, CallToolResult> {
    match &args[field] {
        serde_json::Value::Null => Ok(false),
        serde_json::Value::Bool(v) => Ok(*v),
        _ => Err(invalid_arg(field, "must be true or false")),
    }
}
