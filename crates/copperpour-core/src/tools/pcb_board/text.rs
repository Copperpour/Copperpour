//! Board text (gr_text): formatting, the add_board_text tool, and its
//! readback check.

use super::common::{optional_bool_arg, optional_positive_mm};
use super::write_gate::{attempt_ipc_write, write_board_edits, BoardWrite};
use crate::mcp::protocol::CallToolResult;
use crate::tools::{get_path, invalid_arg, require_f64, require_str, ToolContext};
use copperpour_ipc::builders;
use copperpour_sexp::{
    geometry::round6,
    parser::parse_sexp,
    schematic::parse_at,
    writer::{new_uuid, read_consistent, SexpEdit},
};
use serde_json::json;

use super::layers::board_layer_arg;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct GrTextEffects {
    pub(super) size: f64,
    pub(super) thickness: f64,
    pub(super) mirror: bool,
    pub(super) bold: bool,
    pub(super) italic: bool,
}

pub(super) fn format_gr_text(
    text: &str,
    [x, y, rot]: [f64; 3],
    layer: &str,
    effects: GrTextEffects,
    uuid: &str,
) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    let size = effects.size;
    let thickness = effects.thickness;
    let bold = if effects.bold { " (bold yes)" } else { "" };
    let italic = if effects.italic { " (italic yes)" } else { "" };
    let justify = if effects.mirror {
        " (justify mirror)"
    } else {
        ""
    };
    format!(
        "\n  (gr_text \"{escaped}\"\n    (at {x} {y} {rot})\n    (layer \"{layer}\")\n    \
         (effects (font (size {size} {size}) (thickness {thickness}){bold}{italic}){justify})\n    \
         (uuid \"{uuid}\")\n  )"
    )
}

pub(super) async fn handle_add_board_text(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let text = match require_str(args, "text") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let layer = match board_layer_arg(args, Some("F.SilkS")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let size = match optional_positive_mm(args, "size") {
        Ok(v) => v.unwrap_or(1.0),
        Err(e) => return Ok(e),
    };
    let rotation = match &args["rotation"] {
        serde_json::Value::Null => 0.0,
        value => match value.as_f64().filter(|v| v.is_finite()) {
            Some(v) => v,
            None => return Ok(invalid_arg("rotation", "must be a finite number")),
        },
    };
    let size_written = round6(size);
    let thickness = match optional_positive_mm(args, "thickness") {
        Ok(Some(v)) => v,
        Ok(None) => {
            let derived = round6(size_written * 0.15);
            if !derived.is_finite() || derived <= 0.0 {
                return Ok(invalid_arg(
                    "size",
                    "is too small to derive a positive stroke thickness",
                ));
            }
            derived
        }
        Err(e) => return Ok(e),
    };
    let thickness_written = round6(thickness);
    let mirror = match optional_bool_arg(args, "mirror") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let bold = match optional_bool_arg(args, "bold") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let italic = match optional_bool_arg(args, "italic") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    // Rounded to the six decimals KiCad writes: a caller passing back a
    // coordinate an older response reported (54.60999999999999, #747) would
    // otherwise write that noise into the board (#838).
    let at = [round6(x), round6(y), round6(rotation)];
    // Rounding scales by 1e6, so a value near f64::MAX becomes `inf`, which
    // KiCad cannot load.
    for (field, value) in ["x", "y", "rotation"].into_iter().zip(at) {
        if !value.is_finite() {
            return Ok(invalid_arg(field, "must be a finite number of millimetres"));
        }
    }

    let text_ipc = text.clone();
    let layer_ipc = layer.clone();
    let style = builders::BoardTextStyle {
        stroke_width_mm: thickness_written,
        mirror,
        bold,
        italic,
    };
    let fallback_reason = match attempt_ipc_write(ctx, &board_path, "board text", move |c| {
        let bt = builders::board_text_with_style(
            &layer_ipc,
            &text_ipc,
            x,
            y,
            size_written,
            rotation,
            style,
        );
        let any = builders::pack_any(&bt, "kiapi.board.types.BoardText");
        c.create_items(vec![any]).map(|_| ())
    })
    .await?
    {
        BoardWrite::Ipc(()) => {
            return Ok(CallToolResult::json(&json!({
                "text": text, "x": x, "y": y, "layer": layer, "size": size,
                "thickness": thickness, "mirror": mirror, "bold": bold, "italic": italic,
                "source": "ipc"
            })))
        }
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::File(reason) => reason,
    };

    let effects = GrTextEffects {
        size: size_written,
        thickness: thickness_written,
        mirror,
        bold,
        italic,
    };
    let uuid = new_uuid();
    let gr_text = format_gr_text(&text, at, &layer, effects, &uuid);
    let content = read_consistent(&board_path)?;
    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_board_text",
        content,
        vec![SexpEdit::insert(close_pos, gr_text)],
    )? {
        return Ok(conflict);
    }

    let landed = std::fs::read_to_string(&board_path)
        .map_err(|e| format!("the saved board could not be re-read: {e}"))
        .and_then(|content| gr_text_landed(&content, &uuid, at, effects));
    if let Err(reason) = landed {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &board_path,
            "add_board_text",
            reason,
        ));
    }

    Ok(CallToolResult::json(&json!({
        "text": text, "x": x, "y": y, "layer": layer, "size": size,
        "thickness": thickness, "mirror": mirror, "bold": bold, "italic": italic,
        "source": "file",
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

/// Confirm `content` holds the board text `uuid` at its own `(at x y rotation)`
/// with the requested font size, stroke thickness and style flags, or say why not.
pub(super) fn gr_text_landed(
    content: &str,
    uuid: &str,
    at: [f64; 3],
    expected: GrTextEffects,
) -> Result<(), String> {
    let tree = parse_sexp(content).map_err(|e| format!("the saved board cannot be parsed: {e}"))?;
    let written = tree
        .find_all("gr_text")
        .into_iter()
        .find(|text| text.find_str("uuid") == Some(uuid))
        .ok_or_else(|| format!("the saved board has no text {uuid}"))?;
    match parse_at(written) {
        Some((x, y, rotation)) if [x, y, rotation] == at => {}
        found => {
            return Err(format!(
                "text {uuid} is at {found:?} in the saved board, not at {at:?}"
            ));
        }
    }
    let effects = written
        .find("effects")
        .ok_or_else(|| format!("text {uuid} has no (effects ...) block in the saved board"))?;
    let font = effects
        .find("font")
        .ok_or_else(|| format!("text {uuid} has no (font ...) block in the saved board"))?;
    let size = font
        .find("size")
        .and_then(|s| Some((s.get_f64(1)?, s.get_f64(2)?)));
    if size != Some((expected.size, expected.size)) {
        return Err(format!(
            "text {uuid} has font size {size:?} in the saved board, not ({}, {})",
            expected.size, expected.size
        ));
    }
    let thickness = font.find_f64("thickness");
    if thickness != Some(expected.thickness) {
        return Err(format!(
            "text {uuid} has thickness {thickness:?} in the saved board, not {}",
            expected.thickness
        ));
    }
    let font_flag = |name: &str| {
        font.find(name)
            .and_then(|n| n.get(1).and_then(|v| v.as_str()))
            == Some("yes")
    };
    let bold = font_flag("bold");
    if bold != expected.bold {
        return Err(format!(
            "text {uuid} has bold={bold} in the saved board, not {}",
            expected.bold
        ));
    }
    let italic = font_flag("italic");
    if italic != expected.italic {
        return Err(format!(
            "text {uuid} has italic={italic} in the saved board, not {}",
            expected.italic
        ));
    }
    let mirrored = effects.find("justify").is_some_and(|j| {
        j.children()
            .unwrap_or(&[])
            .iter()
            .skip(1)
            .any(|c| c.as_str() == Some("mirror"))
    });
    if mirrored != expected.mirror {
        return Err(format!(
            "text {uuid} has mirror={mirrored} in the saved board, not {}",
            expected.mirror
        ));
    }
    Ok(())
}
