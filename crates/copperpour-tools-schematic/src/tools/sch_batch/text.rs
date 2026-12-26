//! `add_schematic_text`: place free text on a schematic, with the justify,
//! font and color translation KiCad's writer expects.

use crate::mcp::protocol::CallToolResult;
use crate::tools::get_path;
use crate::tools::invalid_arg;
use crate::tools::require_f64;
use crate::tools::require_str;
use copperpour_sexp::geometry::round6;
use copperpour_sexp::parser::parse_sexp;
use copperpour_sexp::schematic::parse_at;
use copperpour_sexp::writer::new_uuid;
use copperpour_sexp::writer::read_consistent;
use copperpour_sexp::writer::write_atomic_if_unchanged;
use serde_json::json;

/// The font attributes KiCad writes inside `(effects (font …))`, in its own
/// order: size, thickness, bold, italic, colour.
///
/// Measured against KiCad 10's bundled demos — of 949 `(text …)` blocks, 362
/// carry `(bold yes)`, 145 a `(thickness …)`, 77 a `(color …)` and 10
/// `(italic yes)`. All of them sit inside `(font …)`, not beside it.
pub(super) fn schematic_text_font(
    args: &serde_json::Value,
    size: f64,
) -> Result<String, CallToolResult> {
    let mut font = format!("(size {size} {size})");

    if let Some(thickness) = args.get("thickness") {
        let thickness = thickness
            .as_f64()
            .ok_or_else(|| invalid_arg("thickness", "must be a number"))?;
        if thickness <= 0.0 {
            return Err(invalid_arg(
                "thickness",
                format!("must be a positive number, got {thickness}"),
            ));
        }
        font.push_str(&format!(" (thickness {thickness})"));
    }
    // KiCad writes the token only when it is on, and omits it otherwise.
    if args["bold"].as_bool().unwrap_or(false) {
        font.push_str(" (bold yes)");
    }
    if args["italic"].as_bool().unwrap_or(false) {
        font.push_str(" (italic yes)");
    }
    if let Some(color) = args.get("color") {
        let color = schematic_text_color(color).map_err(|reason| invalid_arg("color", &reason))?;
        font.push_str(&format!(" {color}"));
    }

    Ok(format!("(font {font})"))
}

/// Translate a caller's colour into KiCad's `(color R G B A)`.
///
/// Accepts `[r, g, b]` or `[r, g, b, a]`. The three channels are 0–255
/// integers as KiCad writes them; alpha is 0–1 and defaults to 1, because a
/// colour given without one is meant to be seen.
pub(crate) fn schematic_text_color(value: &serde_json::Value) -> Result<String, String> {
    let parts = value
        .as_array()
        .ok_or_else(|| "color must be an array [r, g, b] or [r, g, b, a]".to_string())?;
    if parts.len() != 3 && parts.len() != 4 {
        return Err(format!(
            "color takes 3 or 4 values [r, g, b(, a)], got {}",
            parts.len()
        ));
    }

    let mut channels = [0u16; 3];
    for (channel, part) in channels.iter_mut().zip(parts) {
        let raw = part
            .as_f64()
            .ok_or_else(|| "color channels must be numbers".to_string())?;
        if !(0.0..=255.0).contains(&raw) || raw.fract() != 0.0 {
            return Err(format!(
                "color channels are whole numbers from 0 to 255, got {raw}"
            ));
        }
        *channel = raw as u16;
    }

    let alpha = match parts.get(3) {
        None => 1.0,
        Some(value) => {
            let alpha = value
                .as_f64()
                .ok_or_else(|| "color alpha must be a number".to_string())?;
            if !(0.0..=1.0).contains(&alpha) {
                return Err(format!("color alpha runs from 0 to 1, got {alpha}"));
            }
            alpha
        }
    };

    Ok(format!(
        "(color {} {} {} {})",
        channels[0], channels[1], channels[2], alpha
    ))
}

/// KiCad's default alignment for a placed text annotation.
///
/// Measured against KiCad 10's own demo projects: every text block in the
/// current file format carries `(justify left bottom)`.
const DEFAULT_TEXT_JUSTIFY: &str = "left bottom";

/// Translate a caller's alignment into the `(justify ...)` clause KiCad writes.
///
/// Alignment is per axis, and centring an axis means leaving its token out:
/// `left` is left-aligned and vertically centred, `bottom` is horizontally
/// centred and bottom-aligned. `"center"` centres both and so returns an empty
/// string. There is no token for it — `(justify center)` makes KiCad refuse the
/// whole file, the same way a misplaced item does.
pub(super) fn schematic_text_justify(value: &str) -> Result<String, String> {
    fn claim(
        slot: &mut Option<&'static str>,
        value: &'static str,
        token: &str,
    ) -> Result<(), String> {
        if let Some(existing) = slot {
            return Err(format!(
                "justify names '{existing}' and '{token}' on the same axis - use at most one horizontal (left, right) and one vertical (top, bottom) token"
            ));
        }
        *slot = Some(value);
        Ok(())
    }

    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("center") {
        return Ok(String::new());
    }

    let mut horizontal: Option<&'static str> = None;
    let mut vertical: Option<&'static str> = None;
    for token in trimmed.split_whitespace() {
        match token.to_ascii_lowercase().as_str() {
            "left" => claim(&mut horizontal, "left", token)?,
            "right" => claim(&mut horizontal, "right", token)?,
            "top" => claim(&mut vertical, "top", token)?,
            "bottom" => claim(&mut vertical, "bottom", token)?,
            _ => {
                return Err(format!(
                    "unknown justify token '{token}' - use left, right, top, bottom, or center"
                ));
            }
        }
    }

    // KiCad writes the horizontal token first.
    let mut parts = Vec::with_capacity(2);
    parts.extend(horizontal);
    parts.extend(vertical);
    Ok(format!(" (justify {})", parts.join(" ")))
}

pub(super) async fn handle_add_schematic_text(
    args: &serde_json::Value,
    _ctx: &crate::tools::ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let sch_path = get_path(args, "schematic")?;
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
    let size = args["size"].as_f64().unwrap_or(1.27);
    let rotation = args["rotation"].as_f64().unwrap_or(0.0);
    let justify = args["justify"].as_str().unwrap_or(DEFAULT_TEXT_JUSTIFY);
    // Without a justify token KiCad centres the text on `x`, so a long line
    // crosses the page edge and is dropped from the PDF export while the
    // .kicad_sch still looks complete.
    let justify_sexp = match schematic_text_justify(justify) {
        Ok(v) => v,
        Err(reason) => return Ok(invalid_arg("justify", &reason)),
    };
    let font_sexp = match schematic_text_font(args, size) {
        Ok(v) => v,
        Err(error) => return Ok(error),
    };
    let uuid = new_uuid();
    let escaped = escaped_text(&text);

    // Rounded to the six decimals KiCad writes: a caller passing back a
    // coordinate an older response reported (54.60999999999999, #747) would
    // otherwise write that noise into the file (#828).
    let at = [round6(x), round6(y), round6(rotation)];
    // Rounding scales by 1e6, so a value near f64::MAX becomes `inf`, which
    // KiCad cannot load.
    for (field, value) in ["x", "y", "rotation"].into_iter().zip(at) {
        if !value.is_finite() {
            return Ok(invalid_arg(field, "must be a finite number of millimetres"));
        }
    }
    let [at_x, at_y, at_rotation] = at;
    let text_sexp = copperpour_sexp::schematic::sheet_item(&format!(
        "(text \"{escaped}\" (exclude_from_sim no) (at {at_x} {at_y} {at_rotation}) \
         (effects {font_sexp}{justify_sexp}) (uuid \"{uuid}\"))"
    ));

    let content = read_consistent(&sch_path)?;
    let expected = content.clone();
    // Before the first symbol instance, not at the end of the file: KiCad 10
    // requires symbol instances to come last and refuses to load a schematic
    // with a `(text …)` after them.
    let new_content = crate::tools::sch_wiring::insert_before_close(&content, &text_sexp);
    write_atomic_if_unchanged(&sch_path, &expected, &new_content)?;

    let landed = read_consistent(&sch_path)
        .map_err(|e| format!("the saved schematic could not be re-read: {e}"))
        .and_then(|content| text_landed(&content, &uuid, at));
    if let Err(reason) = landed {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &sch_path,
            "add_schematic_text",
            reason,
        ));
    }

    Ok(CallToolResult::json(&json!({
        "added": text,
        "x": x, "y": y,
        "size": size,
        "rotation": rotation,
        "justify": justify,
        "font": font_sexp,
        "uuid": uuid
    })))
}

/// `text` escaped for a KiCad quoted string, without the quotes, as
/// `add_schematic_text` and `edit_schematic_text` write it. A newline must
/// become `\n`: KiCad's reader rejects a literal newline inside quotes, and it
/// fails at the *file* level — a multi-line annotation makes the whole
/// schematic unloadable with only "Failed to load schematic". A tab is written
/// `\t`, which KiCad's lexer reads back as a tab.
pub(crate) fn escaped_text(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\r', "")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// Confirm `content` holds the text `uuid` at its own `(at x y rotation)`, or
/// say why not.
pub(super) fn text_landed(content: &str, uuid: &str, at: [f64; 3]) -> Result<(), String> {
    let tree =
        parse_sexp(content).map_err(|e| format!("the saved schematic cannot be parsed: {e}"))?;
    let written = tree
        .find_all("text")
        .into_iter()
        .find(|text| text.find_str("uuid") == Some(uuid))
        .ok_or_else(|| format!("the saved schematic has no text {uuid}"))?;
    match parse_at(written) {
        Some((x, y, rotation)) if [x, y, rotation] == at => Ok(()),
        found => Err(format!(
            "text {uuid} is at {found:?} in the saved schematic, not at {at:?}"
        )),
    }
}
