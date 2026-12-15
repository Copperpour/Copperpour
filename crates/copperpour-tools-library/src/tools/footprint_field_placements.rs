//! `field_placements` on `set_footprint_metadata` (#1080): move, turn, hide,
//! re-layer, resize and restyle a library footprint's fields in its
//! `.kicad_mod`, keeping everything not named.
//!
//! A field is written as KiCad 10.0.8 writes it (`PCB_IO_KICAD_SEXPR::format(
//! const PCB_TEXT* )` and `EDA_TEXT::Format`): `(at x y angle)` in the
//! footprint's own coordinates (y down), the angle in [0, 360) as KiCad's
//! parser normalises it, `(layer "F.SilkS")` or `(layer "F.SilkS" knockout)`,
//! `(hide yes)` after the layer when hidden, and in `(effects (font …))` the
//! size as height then width, the thickness, `(bold yes)` and `(italic yes)`.
//! Turning bold on or off changes a stroke font's thickness as
//! `EDA_TEXT::SetBold` does, unless the call sets the thickness too.

use super::footprint_kicad10::{g10, mm};
use super::footprint_metadata::{indent_before, quote_string};
use copperpour_ipc::builders::{mm_to_nm, nm_to_mm};
use copperpour_sexp::writer::{
    apply_edits, edits_as_written_into, find_block_with_leading_whitespace,
    find_direct_child_blocks, SexpEdit,
};
use copperpour_sexp::SexpNode;
use serde_json::json;

/// The parts of a field a placement may set; `None` leaves that part as the
/// file has it. `x`, `y`, `rotation` and `hide` are `set_symbol_properties`'
/// `field_placements` keys; the rest are what a footprint field adds.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct FieldPlacement {
    x: Option<f64>,
    y: Option<f64>,
    rotation: Option<f64>,
    layer: Option<String>,
    hide: Option<bool>,
    /// Glyph width and height in mm.
    size: Option<(f64, f64)>,
    thickness: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    knockout: Option<bool>,
    /// `mirrored`, or with `mirror: "auto"` the side of the layer the field
    /// ends on decides (`MirrorFromLayer`).
    mirrored: Option<bool>,
    mirror_auto: bool,
    horizontal_alignment: Option<&'static str>,
    vertical_alignment: Option<&'static str>,
}

/// The alignments KiCad writes in `(justify …)`, `center` being the default
/// it leaves out (`EDA_TEXT::Format`).
const HORIZONTAL: [&str; 3] = ["left", "center", "right"];
const VERTICAL: [&str; 3] = ["top", "center", "bottom"];

/// A field as KiCad reads it. Lengths are whole nanometres, as KiCad holds
/// them; `thickness` is `None` for KiCad's automatic thickness.
#[derive(Debug, Clone, PartialEq)]
struct FieldState {
    x: i64,
    y: i64,
    rotation: f64,
    layer: String,
    knockout: bool,
    visible: bool,
    size_x: i64,
    size_y: i64,
    thickness: Option<i64>,
    bold: bool,
    italic: bool,
    mirrored: bool,
    horizontal_alignment: &'static str,
    vertical_alignment: &'static str,
    /// The field uses an outline font (`(face …)`), whose boldness is not a
    /// stroke width.
    outline_font: bool,
}

impl FieldState {
    /// The field in `field_placements`' keys: `size` one number for square
    /// glyphs, else `{width, height}`.
    fn json(&self) -> serde_json::Value {
        let size = if self.size_x == self.size_y {
            json!(nm_to_mm(self.size_y))
        } else {
            json!({ "width": nm_to_mm(self.size_x), "height": nm_to_mm(self.size_y) })
        };
        json!({
            "x": nm_to_mm(self.x), "y": nm_to_mm(self.y), "rotation": self.rotation,
            "layer": self.layer, "hide": !self.visible, "size": size,
            "thickness": self.thickness.map(nm_to_mm), "bold": self.bold, "italic": self.italic,
            "knockout": self.knockout, "mirrored": self.mirrored,
            "horizontal_alignment": self.horizontal_alignment,
            "vertical_alignment": self.vertical_alignment
        })
    }

    /// The state once `placement` is applied: size first, then boldness (a
    /// stroke font's thickness follows it, `EDA_TEXT::SetBold`), then an
    /// explicit thickness.
    fn placed(&self, placement: &FieldPlacement) -> Self {
        let mut next = self.clone();
        if let Some(x) = placement.x {
            next.x = mm_to_nm(x);
        }
        if let Some(y) = placement.y {
            next.y = mm_to_nm(y);
        }
        if let Some(rotation) = placement.rotation {
            // As KiCad reads the written angle back: `{:.10g}`, then normalised.
            next.rotation = normalized(g10(normalized(rotation)).parse().unwrap_or(0.0));
        }
        if let Some(layer) = &placement.layer {
            next.layer = layer.clone();
        }
        if let Some(knockout) = placement.knockout {
            next.knockout = knockout;
        }
        if let Some(hide) = placement.hide {
            next.visible = !hide;
        }
        if let Some((width, height)) = placement.size {
            next.size_x = mm_to_nm(width);
            next.size_y = mm_to_nm(height);
        }
        if let Some(bold) = placement.bold {
            if bold != next.bold && !next.outline_font {
                // `GetPenSizeForBold` / `GetPenSizeForNormal` of the smaller side.
                let size = next.size_x.min(next.size_y) as f64;
                next.thickness = Some((size / if bold { 5.0 } else { 8.0 }).round() as i64);
            }
            next.bold = bold;
        }
        if let Some(thickness) = placement.thickness {
            next.thickness = Some(mm_to_nm(thickness));
        }
        if let Some(italic) = placement.italic {
            next.italic = italic;
        }
        if let Some(mirrored) = placement.mirrored {
            next.mirrored = mirrored;
        } else if placement.mirror_auto {
            // From the side of the layer the field ends on; a layer with no
            // side leaves it as it is, as `edit_footprint_field` does.
            if next.layer.starts_with("B.") {
                next.mirrored = true;
            } else if next.layer.starts_with("F.") {
                next.mirrored = false;
            }
        }
        if let Some(alignment) = placement.horizontal_alignment {
            next.horizontal_alignment = alignment;
        }
        if let Some(alignment) = placement.vertical_alignment {
            next.vertical_alignment = alignment;
        }
        next
    }

    /// The `(justify …)` KiCad writes for the field, or `None` when it writes
    /// none: centred both ways and not mirrored (`EDA_TEXT::Format`).
    fn justify(&self) -> Option<String> {
        let mut parts = Vec::new();
        if self.horizontal_alignment != "center" {
            parts.push(self.horizontal_alignment);
        }
        if self.vertical_alignment != "center" {
            parts.push(self.vertical_alignment);
        }
        if self.mirrored {
            parts.push("mirror");
        }
        (!parts.is_empty()).then(|| format!("(justify {})", parts.join(" ")))
    }
}

/// An angle as KiCad's parser leaves a footprint text's: in [0, 360).
fn normalized(degrees: f64) -> f64 {
    let turned = degrees.rem_euclid(360.0);
    if turned == 360.0 {
        0.0
    } else {
        turned
    }
}

/// The schema of `field_placements`.
pub(super) fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "minProperties": 1,
        "description": "Move, turn, hide, re-layer, resize or restyle a footprint field's text, keyed by field name (Reference, Value, Datasheet, Description, or a user field) as get_footprint_info lists them. Each entry may set x, y, rotation and hide, as set_symbol_properties' field_placements does, and layer, size, thickness, bold, italic, knockout, mirrored (or mirror 'auto') and the horizontal and vertical alignment; an omitted part is left as the file has it. Coordinates are millimetres in the footprint's own frame, as the .kicad_mod stores them: from the footprint origin, y down. Written as KiCad writes a footprint field: lengths rounded to the nanometre, the angle kept in [0, 360). Turning bold on or off sets a stroke font's thickness as KiCad's bold toggle does (a fifth, or an eighth, of the smaller glyph side), unless thickness is given too. A field the footprint does not have is refused before writing.",
        "additionalProperties": {
            "type": "object",
            "properties": {
                "x": { "type": "number" },
                "y": { "type": "number", "description": "Down is positive, as the footprint file stores it." },
                "rotation": { "type": "number", "description": "Text angle in degrees." },
                "layer": { "type": "string", "description": "A KiCad layer name such as F.SilkS, F.Fab, B.Fab or User.1." },
                "hide": { "type": "boolean", "description": "true hides the field's text; false shows it." },
                "size": {
                    "description": "Glyph size in mm: one number for square glyphs, or width and height.",
                    "oneOf": [
                        { "type": "number", "exclusiveMinimum": 0 },
                        {
                            "type": "object",
                            "properties": {
                                "width": { "type": "number", "exclusiveMinimum": 0 },
                                "height": { "type": "number", "exclusiveMinimum": 0 }
                            },
                            "required": ["width", "height"],
                            "additionalProperties": false
                        }
                    ]
                },
                "thickness": { "type": "number", "exclusiveMinimum": 0, "description": "Stroke thickness in mm." },
                "bold": { "type": "boolean" },
                "italic": { "type": "boolean" },
                "knockout": { "type": "boolean", "description": "Knock the text out of a filled box on its layer." },
                "mirrored": { "type": "boolean", "description": "Draw the glyphs mirrored. Text on a back layer (B.SilkS, B.Fab) reads correctly from the back of the board only mirrored; changing the layer alone does not mirror it, as in KiCad." },
                "mirror": { "type": "string", "enum": ["keep", "auto"], "description": "'auto' sets mirrored from the side of the layer the field ends on: true on a back layer (B.*), false on a front layer (F.*), unchanged on a layer with no side, as edit_footprint_field does. Cannot be combined with mirrored." },
                "horizontal_alignment": { "type": "string", "enum": HORIZONTAL, "description": "Which side of the text its position anchors." },
                "vertical_alignment": { "type": "string", "enum": VERTICAL }
            },
            "additionalProperties": false
        }
    })
}

/// Whether `name` is a layer KiCad 10 can put footprint text on
/// (`LSET::Name`, `include/layer_ids.h`).
fn is_layer(name: &str) -> bool {
    const NAMED: &[&str] = &[
        "F.Cu",
        "B.Cu",
        "F.Adhes",
        "B.Adhes",
        "F.Paste",
        "B.Paste",
        "F.SilkS",
        "B.SilkS",
        "F.Mask",
        "B.Mask",
        "Dwgs.User",
        "Cmts.User",
        "Eco1.User",
        "Eco2.User",
        "Edge.Cuts",
        "Margin",
        "F.CrtYd",
        "B.CrtYd",
        "F.Fab",
        "B.Fab",
    ];
    let numbered = |prefix: &str, suffix: &str, max: u32| {
        name.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
            .filter(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|number| number.parse::<u32>().ok())
            .is_some_and(|number| (1..=max).contains(&number))
    };
    NAMED.contains(&name) || numbered("In", ".Cu", 30) || numbered("User.", "", 45)
}

/// `field_placements` as the call gives it, in name order, or the argument
/// and reason it is refused for.
pub(super) fn parse(
    args: &serde_json::Value,
) -> Result<Vec<(String, FieldPlacement)>, (String, String)> {
    let Some(value) = args.get("field_placements") else {
        return Ok(Vec::new());
    };
    let refuse = |field: &str, reason: &str| (field.to_string(), reason.to_string());
    let map = value.as_object().ok_or_else(|| {
        refuse(
            "field_placements",
            "must be an object of field name: placement",
        )
    })?;
    if map.is_empty() {
        return Err(refuse("field_placements", "must name at least one field"));
    }
    let mut placements = Vec::new();
    for (name, entry) in map {
        let argument = format!("field_placements.{name}");
        let entry = entry
            .as_object()
            .ok_or_else(|| refuse(&argument, "must be an object"))?;
        if entry.is_empty() {
            return Err(refuse(&argument, "must set at least one part"));
        }
        let mut placement = FieldPlacement::default();
        for (key, value) in entry {
            let part = format!("{argument}.{key}");
            let number = || {
                value
                    .as_f64()
                    .ok_or_else(|| refuse(&part, "must be a number"))
            };
            let positive = || {
                number().and_then(|number| {
                    (number > 0.0)
                        .then_some(number)
                        .ok_or_else(|| refuse(&part, "must be greater than 0"))
                })
            };
            let flag = || {
                value
                    .as_bool()
                    .ok_or_else(|| refuse(&part, "must be true or false"))
            };
            match key.as_str() {
                "x" => placement.x = Some(number()?),
                "y" => placement.y = Some(number()?),
                "rotation" => placement.rotation = Some(number()?),
                "size" => {
                    placement.size = Some(match value.as_object() {
                        Some(size) => {
                            let side = |name: &str| {
                                size.get(name)
                                    .and_then(serde_json::Value::as_f64)
                                    .filter(|side| *side > 0.0)
                                    .ok_or_else(|| {
                                        refuse(
                                            &format!("{part}.{name}"),
                                            "must be a number greater than 0",
                                        )
                                    })
                            };
                            if let Some(other) = size
                                .keys()
                                .find(|key| !matches!(key.as_str(), "width" | "height"))
                            {
                                return Err(refuse(
                                    &format!("{part}.{other}"),
                                    "is not width or height",
                                ));
                            }
                            (side("width")?, side("height")?)
                        }
                        None => {
                            let side = positive()?;
                            (side, side)
                        }
                    })
                }
                "thickness" => placement.thickness = Some(positive()?),
                "hide" => placement.hide = Some(flag()?),
                "bold" => placement.bold = Some(flag()?),
                "italic" => placement.italic = Some(flag()?),
                "knockout" => placement.knockout = Some(flag()?),
                "mirrored" => placement.mirrored = Some(flag()?),
                "mirror" => {
                    placement.mirror_auto = match value.as_str() {
                        Some("auto") => true,
                        Some("keep") => false,
                        _ => return Err(refuse(&part, "must be 'keep' or 'auto'")),
                    }
                }
                "horizontal_alignment" | "vertical_alignment" => {
                    let allowed: &[&'static str] = if key == "horizontal_alignment" {
                        &HORIZONTAL
                    } else {
                        &VERTICAL
                    };
                    let alignment = value
                        .as_str()
                        .and_then(|value| allowed.iter().find(|allowed| **allowed == value))
                        .ok_or_else(|| {
                            refuse(&part, &format!("must be one of {}", allowed.join(", ")))
                        })?;
                    if key == "horizontal_alignment" {
                        placement.horizontal_alignment = Some(alignment);
                    } else {
                        placement.vertical_alignment = Some(alignment);
                    }
                }
                "layer" => {
                    let layer = value
                        .as_str()
                        .ok_or_else(|| refuse(&part, "must be a layer name"))?;
                    if !is_layer(layer) {
                        return Err(refuse(
                            &part,
                            &format!(
                                "'{layer}' is not a KiCad layer name (such as F.SilkS or F.Fab)"
                            ),
                        ));
                    }
                    placement.layer = Some(layer.to_string());
                }
                _ => return Err(refuse(&part, "is not a part a placement sets")),
            }
        }
        if placement.mirror_auto && placement.mirrored.is_some() {
            return Err(refuse(
                &format!("{argument}.mirror"),
                "cannot be combined with mirrored",
            ));
        }
        placements.push((name.clone(), placement));
    }
    placements.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(placements)
}

/// The head of the list at `start`.
fn head(text: &str, start: usize) -> &str {
    let rest = &text[start + 1..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .unwrap_or(rest.len());
    &rest[..end]
}

/// The direct children of the list at `block` (absolute spans), with heads.
fn children<'a>(
    text: &'a str,
    block: (usize, usize),
    list: &str,
) -> Vec<(&'a str, (usize, usize))> {
    find_direct_child_blocks(&text[block.0..block.1], list)
        .into_iter()
        .map(|(start, end)| {
            (
                head(&text[block.0..block.1], start),
                (block.0 + start, block.0 + end),
            )
        })
        .collect()
}

/// The `(property "NAME" …)` blocks of the footprint at the root, by name.
fn field_blocks(source: &str) -> Vec<(String, (usize, usize))> {
    let root = source.len() - source.trim_start().len();
    let Some(end) = copperpour_sexp::writer::find_balanced_block(source, root) else {
        return Vec::new();
    };
    children(source, (root, end.1), "footprint")
        .into_iter()
        .filter(|(head, _)| *head == "property")
        .filter_map(|(_, span)| {
            let node = copperpour_sexp::parse_sexp(&source[span.0..span.1]).ok()?;
            Some((node.get(1)?.as_str()?.to_string(), span))
        })
        .collect()
}

fn read_state(block: &str) -> Result<FieldState, String> {
    let node = copperpour_sexp::parse_sexp(block).map_err(|_| "it does not parse".to_string())?;
    let number = |node: Option<&SexpNode>| {
        node.and_then(SexpNode::as_str)
            .and_then(|value| value.parse::<f64>().ok())
    };
    let at = node.find("at").ok_or("it has no (at …)")?;
    let layer = node.find("layer").ok_or("it has no (layer …)")?;
    let font = node
        .find("effects")
        .and_then(|effects| effects.find("font"))
        .ok_or("it has no (effects (font …))")?;
    let size = font.find("size").ok_or("its font has no size")?;
    // `(justify left|right top|bottom mirror)`, any part left out.
    let justify: Vec<&str> = node
        .find("effects")
        .and_then(|effects| effects.find("justify"))
        .and_then(SexpNode::children)
        .map(|parts| parts[1..].iter().filter_map(SexpNode::as_str).collect())
        .unwrap_or_default();
    let has = |part: &str| justify.contains(&part);
    let yes = |name: &str, within: &SexpNode| {
        within
            .find(name)
            .is_some_and(|flag| flag.get(1).and_then(SexpNode::as_str) != Some("no"))
    };
    Ok(FieldState {
        x: mm_to_nm(number(at.get(1)).ok_or("its (at …) has no x")?),
        y: mm_to_nm(number(at.get(2)).ok_or("its (at …) has no y")?),
        rotation: number(at.get(3)).unwrap_or(0.0),
        layer: layer
            .get(1)
            .and_then(SexpNode::as_str)
            .ok_or("its (layer …) has no name")?
            .to_string(),
        knockout: layer.get(2).and_then(SexpNode::as_str) == Some("knockout"),
        visible: !yes("hide", &node),
        // `(size height width)`.
        size_y: mm_to_nm(number(size.get(1)).ok_or("its font size has no height")?),
        size_x: mm_to_nm(number(size.get(2)).ok_or("its font size has no width")?),
        thickness: font
            .find("thickness")
            .and_then(|thickness| number(thickness.get(1)))
            .map(mm_to_nm),
        bold: yes("bold", font),
        italic: yes("italic", font),
        mirrored: has("mirror"),
        horizontal_alignment: if has("left") {
            "left"
        } else if has("right") {
            "right"
        } else {
            "center"
        },
        vertical_alignment: if has("top") {
            "top"
        } else if has("bottom") {
            "bottom"
        } else {
            "center"
        },
        outline_font: font.find("face").is_some(),
    })
}

/// `font` (the `(font …)` block at `span` of `text`) rewritten for `state`:
/// its face, line spacing, color and anything else kept as written, size,
/// thickness, bold and italic in KiCad's order (`EDA_TEXT::Format`).
fn font_block(text: &str, span: (usize, usize), state: &FieldState) -> String {
    let indent = indent_before(text, span.0).unwrap_or_default();
    let unit = if indent.contains('\t') || indent.is_empty() {
        "\t"
    } else {
        "  "
    };
    let inner = format!("{indent}{unit}");
    let kept = children(text, span, "font");
    let verbatim = |name: &str| {
        kept.iter()
            .filter(|(head, _)| *head == name)
            .map(|(_, child)| text[child.0..child.1].to_string())
            .collect::<Vec<_>>()
    };
    let mut lines = verbatim("face");
    lines.push(format!(
        "(size {} {})",
        mm_nm(state.size_y),
        mm_nm(state.size_x)
    ));
    lines.extend(verbatim("line_spacing"));
    if let Some(thickness) = state.thickness {
        lines.push(format!("(thickness {})", mm_nm(thickness)));
    }
    if state.bold {
        lines.push("(bold yes)".to_string());
    }
    if state.italic {
        lines.push("(italic yes)".to_string());
    }
    for (head, child) in &kept {
        if !matches!(
            *head,
            "face" | "size" | "line_spacing" | "thickness" | "bold" | "italic"
        ) {
            lines.push(text[child.0..child.1].to_string());
        }
    }
    let mut out = String::from("(font");
    for line in lines {
        out.push_str(&format!("\n{inner}{line}"));
    }
    out.push_str(&format!("\n{indent})"));
    out
}

fn mm_nm(nm: i64) -> String {
    mm(nm_to_mm(nm))
}

/// The edits that turn the field block at `span` from `before` into `after`.
fn field_edits(
    source: &str,
    span: (usize, usize),
    before: &FieldState,
    after: &FieldState,
) -> Result<Vec<SexpEdit>, String> {
    let mut edits = Vec::new();
    let kids = children(source, span, "property");
    let find = |name: &str| {
        kids.iter()
            .find(|(head, _)| *head == name)
            .map(|(_, child)| *child)
    };
    let at = find("at").ok_or("it has no (at …)")?;
    let layer = find("layer").ok_or("it has no (layer …)")?;
    if (before.x, before.y, before.rotation) != (after.x, after.y, after.rotation) {
        edits.push(SexpEdit::replace(
            at.0,
            at.1,
            format!(
                "(at {} {} {})",
                mm_nm(after.x),
                mm_nm(after.y),
                g10(after.rotation)
            ),
        ));
    }
    if (&before.layer, before.knockout) != (&after.layer, after.knockout) {
        let knockout = if after.knockout { " knockout" } else { "" };
        edits.push(SexpEdit::replace(
            layer.0,
            layer.1,
            format!("(layer {}{knockout})", quote_string(&after.layer)),
        ));
    }
    if before.visible != after.visible {
        match find("hide") {
            Some(hide) if after.visible => {
                let range = find_block_with_leading_whitespace(source, hide.0)
                    .ok_or("its (hide …) is unbalanced")?;
                edits.push(SexpEdit::delete(range.0, range.1));
            }
            Some(hide) => edits.push(SexpEdit::replace(hide.0, hide.1, "(hide yes)".to_string())),
            None => {
                // After the layer, as KiCad writes it.
                let indent = indent_before(source, layer.0).unwrap_or_default();
                edits.push(SexpEdit::insert(layer.1, format!("\n{indent}(hide yes)")));
            }
        }
    }
    let font_changed = (
        before.size_x,
        before.size_y,
        before.thickness,
        before.bold,
        before.italic,
    ) != (
        after.size_x,
        after.size_y,
        after.thickness,
        after.bold,
        after.italic,
    );
    if font_changed {
        let effects = find("effects").ok_or("it has no (effects …)")?;
        let font = children(source, effects, "effects")
            .into_iter()
            .find(|(head, _)| *head == "font")
            .map(|(_, child)| child)
            .ok_or("it has no (effects (font …))")?;
        edits.push(SexpEdit::replace(
            font.0,
            font.1,
            font_block(source, font, after),
        ));
    }
    if before.justify() != after.justify() {
        let effects = find("effects").ok_or("it has no (effects …)")?;
        let parts = children(source, effects, "effects");
        let justify = parts
            .iter()
            .find(|(head, _)| *head == "justify")
            .map(|(_, child)| *child);
        match (justify, after.justify()) {
            (Some(old), Some(new)) => edits.push(SexpEdit::replace(old.0, old.1, new)),
            (Some(old), None) => {
                let range = find_block_with_leading_whitespace(source, old.0)
                    .ok_or("its (justify …) is unbalanced")?;
                edits.push(SexpEdit::delete(range.0, range.1));
            }
            (None, Some(new)) => {
                // After the font, as KiCad writes it.
                let font = parts
                    .iter()
                    .find(|(head, _)| *head == "font")
                    .map(|(_, child)| *child)
                    .ok_or("it has no (effects (font …))")?;
                let indent = indent_before(source, font.0).unwrap_or_default();
                edits.push(SexpEdit::insert(font.1, format!("\n{indent}{new}")));
            }
            (None, None) => {}
        }
    }
    Ok(edits)
}

/// The footprint's fields as `get_footprint_info` lists them: name, text, and
/// the keys `field_placements` takes, in file order. A field this module
/// cannot read (a KiCad 7 `(fp_text …)` is not a field) lists its name and
/// text only.
pub(crate) fn listed_fields(source: &str) -> Vec<serde_json::Value> {
    field_blocks(source)
        .into_iter()
        .map(|(name, span)| {
            let block = &source[span.0..span.1];
            let text = copperpour_sexp::parse_sexp(block)
                .ok()
                .and_then(|node| node.get(2).and_then(SexpNode::as_str).map(str::to_string))
                .unwrap_or_default();
            let mut entry = json!({ "name": name, "text": text });
            if let Ok(state) = read_state(block)
                && let (Some(entry), serde_json::Value::Object(parts)) =
                    (entry.as_object_mut(), state.json())
            {
                entry.extend(parts);
            }
            entry
        })
        .collect()
}

/// `source` with `placements` applied, and `{field: {"previous", "current"}}`
/// for each field named, changed or not; or the argument and reason a field
/// is refused for. The result is read back, so a field that does not come out
/// as asked is refused rather than written.
pub(super) fn apply(
    source: &str,
    placements: &[(String, FieldPlacement)],
) -> Result<(String, serde_json::Map<String, serde_json::Value>), (String, String)> {
    let mut report = serde_json::Map::new();
    if placements.is_empty() {
        return Ok((source.to_string(), report));
    }
    let fields = field_blocks(source);
    let mut edits = Vec::new();
    let mut expected = Vec::new();
    for (name, placement) in placements {
        let argument = format!("field_placements.{name}");
        let refuse = |reason: String| (argument.clone(), reason);
        let spans: Vec<_> = fields.iter().filter(|(field, _)| field == name).collect();
        let span = match spans.as_slice() {
            [(_, span)] => *span,
            [] => {
                let old =
                    source.contains("(fp_text reference") || source.contains("(fp_text value");
                return Err(refuse(if old {
                    format!(
                        "the footprint has no field '{name}' in KiCad 8's (property …) form; \
                         upgrade the library to KiCad 10's format (upgrade_library) and retry"
                    )
                } else {
                    format!("the footprint has no field '{name}'")
                }));
            }
            _ => {
                return Err(refuse(format!(
                    "the footprint has two fields named '{name}'"
                )))
            }
        };
        let before = read_state(&source[span.0..span.1])
            .map_err(|reason| refuse(format!("field '{name}' cannot be read: {reason}")))?;
        let after = before.placed(placement);
        edits.extend(
            field_edits(source, span, &before, &after)
                .map_err(|reason| refuse(format!("field '{name}': {reason}")))?,
        );
        report.insert(
            name.clone(),
            json!({ "previous": before.json(), "current": after.json() }),
        );
        expected.push((name, argument, after));
    }
    // A new flag or font block in the footprint's line ending (#1513).
    let replacement = apply_edits(source.to_string(), edits_as_written_into(edits, source));
    #[cfg(test)]
    let replacement = PLACEMENT_FAULT.with(|fault| match fault.borrow_mut().take() {
        Some((from, to)) => replacement.replacen(&from, &to, 1),
        None => replacement,
    });
    let written = field_blocks(&replacement);
    for (name, argument, after) in expected {
        let state = written
            .iter()
            .find(|(field, _)| field == name)
            .and_then(|(_, span)| read_state(&replacement[span.0..span.1]).ok());
        if state.as_ref() != Some(&after) {
            return Err((
                argument,
                format!("field '{name}' would not read back as placed: {state:?}"),
            ));
        }
    }
    Ok((replacement, report))
}

#[cfg(test)]
thread_local! {
    /// One-shot corruption of the edited text before its readback, so a test
    /// can drive the readback refusal.
    static PLACEMENT_FAULT: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
#[path = "footprint_field_placements_tests.rs"]
mod tests;
