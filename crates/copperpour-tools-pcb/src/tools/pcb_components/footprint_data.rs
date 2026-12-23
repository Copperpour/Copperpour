//! Footprint library resolution and S-expression / IPC data extraction.

use super::closed_board::{
    board_version, board_zone_frame, check_single_board_form, flip_footprint_block,
    footprint_references, indent_block, move_board_frame_children, persist_board_replacement,
};
use crate::mcp::protocol::CallToolResult;
use crate::tools::library::{
    footprint_lib_nickname_for_dir, is_lib_id, resolve_footprint_path, state_spoke_angles,
};
use crate::tools::library_footprint::CUSTOM_PAD_DEFAULTS_TO_90;
use anyhow::Context;
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::transform::readable_text_angle;
use copperpour_sexp::SexpEdit;
use copperpour_sexp::layers::CopperStack;
use copperpour_sexp::writer::read_consistent_with_stage;
use copperpour_sexp::writer::{apply_edits, find_balanced_block, find_block_starts, new_uuid};
use prost::Message;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

// ─── Footprint-library resolution ───────────────────────────────────────────

/// Read the library source of `lib_id` (`Library:Footprint`), resolving it
/// through the project's fp-lib-table (the board's directory), then the global
/// table, then the conventional KiCad library directories — the lookup that
/// `library::resolve_footprint_path` owns.
pub(crate) fn resolve_footprint_source(lib_id: &str, board: &Path) -> anyhow::Result<String> {
    let path = resolve_footprint_file(lib_id, board)?;
    std::fs::read_to_string(&path)
        .map(|source| crate::tools::footprint_text(&source).into_owned())
        .map_err(|error| anyhow::anyhow!("failed to read {}: {error}", path.display()))
}

/// The resolution half of [`resolve_footprint_source`], for a caller that
/// reports "does not resolve" and "cannot be read" as different failures.
pub fn resolve_footprint_file(lib_id: &str, board_path: &Path) -> anyhow::Result<PathBuf> {
    let (nickname, entry) = lib_id.split_once(':').ok_or_else(|| {
        anyhow::anyhow!("footprint must use Library:Footprint syntax, got '{lib_id}'")
    })?;
    if nickname.is_empty() || entry.is_empty() {
        anyhow::bail!("footprint must use a non-empty Library:Footprint identifier");
    }
    crate::tools::library::resolve_footprint_path(lib_id, board_path.parent())
        .map_err(|message| anyhow::anyhow!(message))
}

/// Resolve and read a library footprint for a tool handler, keeping the
/// existing refusal text. A bad id is `InvalidArgument` on `field` when the
/// caller supplied it; with `field` `None` the id came from the board (KiCad
/// saves footprints without a library nickname), so it is `FileNotFound` like
/// any other id that resolves to no library file.
pub(super) fn read_footprint_source_or_error(
    lib_id: &str,
    board_path: &Path,
    field: Option<&str>,
) -> Result<(PathBuf, String), CallToolResult> {
    let path = match resolve_footprint_file(lib_id, board_path) {
        Ok(path) => path,
        Err(error) => {
            let message = error.to_string();
            let is_bad_syntax = lib_id
                .split_once(':')
                .is_none_or(|(nickname, entry)| nickname.is_empty() || entry.is_empty());
            let kind = match field {
                Some(field) if is_bad_syntax => crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: field.to_string(),
                    reason: message.clone(),
                },
                _ => crate::mcp::error::ToolErrorKind::FileNotFound {
                    path: lib_id.to_string(),
                    absolute_path: String::new(),
                },
            };
            return Err(CallToolResult::error_kind(kind, message));
        }
    };
    let source = std::fs::read_to_string(&path).map_err(|error| {
        CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::file_not_found(&path),
            format!("failed to read {}: {error}", path.display()),
        )
    })?;
    Ok((path, source))
}

pub(crate) fn escape_sexp_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn replace_quoted_after(source: &mut String, marker: &str, value: &str) -> anyhow::Result<()> {
    let start = source
        .find(marker)
        .map(|offset| offset + marker.len())
        .ok_or_else(|| anyhow::anyhow!("footprint library data is missing {marker}"))?;
    let bytes = source.as_bytes();
    let mut escaped = false;
    let end = (start..bytes.len())
        .find(|index| {
            let byte = bytes[*index];
            if escaped {
                escaped = false;
                false
            } else if byte == b'\\' {
                escaped = true;
                false
            } else {
                byte == b'"'
            }
        })
        .ok_or_else(|| anyhow::anyhow!("unterminated quoted value after {marker}"))?;
    source.replace_range(start..end, &escape_sexp_string(value));
    Ok(())
}

pub(crate) fn replace_reference(source: &mut String, reference: &str) -> anyhow::Result<()> {
    for marker in ["(property \"Reference\" \"", "(fp_text reference \""] {
        if source.contains(marker) {
            return replace_quoted_after(source, marker, reference);
        }
    }
    anyhow::bail!("footprint library data has no Reference property or fp_text")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_footprint_source(
    source: &str,
    lib_id: &str,
    reference: &str,
    value: Option<&str>,
    x: f64,
    y: f64,
    rotation: f64,
    layer: &str,
) -> anyhow::Result<String> {
    // No back-side placement: a correct F.Cu→B.Cu flip mirrors the geometry
    // (pad X positions negate, layers swap per item) the way KiCAD's own flip
    // does. A textual layer swap produces wrong copper, so it is refused
    // outright — see back_side_layer_error.
    if layer != "F.Cu" {
        anyhow::bail!(
            "footprints can only be placed on F.Cu (back-side placement is not yet \
             supported because a correct flip must mirror the geometry), got '{layer}'"
        );
    }
    let mut prepared = source.to_string();
    replace_quoted_after(&mut prepared, "(footprint \"", lib_id)?;
    replace_reference(&mut prepared, reference)?;
    if let Some(value) = value {
        replace_quoted_after(&mut prepared, "(property \"Value\" \"", value)?;
    }
    replace_quoted_after(&mut prepared, "(layer \"", layer)?;
    let layer_start = prepared
        .find("(layer \"")
        .context("footprint library data has no root layer")?;
    let layer_end = prepared[layer_start..]
        .find(')')
        .map(|offset| layer_start + offset + 1)
        .context("footprint root layer is unterminated")?;
    prepared.insert_str(layer_end, &format!("\n\t(at {x} {y} {rotation})"));
    copperpour_sexp::parse_sexp(&prepared)
        .context("prepared footprint is not valid S-expression")?;
    Ok(prepared)
}

pub fn extract_pad_definitions(
    source: &str,
) -> anyhow::Result<Vec<copperpour_ipc::IpcPadDefinition>> {
    let footprint = copperpour_sexp::parse_sexp(source)?;
    let file_version = crate::tools::solder_margins::file_version(&footprint);
    footprint
        .find_all("pad")
        .into_iter()
        .map(|pad| {
            let required = |index: usize, label: &str| {
                pad.get(index)
                    .and_then(copperpour_sexp::SexpNode::as_str)
                    .ok_or_else(|| anyhow::anyhow!("footprint pad is missing {label}"))
            };
            let number = required(1, "number")?;
            let pad_type = required(2, "type")?;
            let shape = required(3, "shape")?.to_string();
            // A custom pad's anchor and primitives through the shared model
            // (#679); what KiCad's pad message cannot carry is refused with
            // the pad named.
            let custom = if shape == "custom" {
                let custom = crate::tools::pad_primitives::CustomPadShape::from_pad(pad)
                    .and_then(|custom| custom.to_ipc())
                    .map_err(|reason| anyhow::anyhow!("custom pad '{number}': {reason}"))?;
                Some(custom)
            } else {
                None
            };
            let at = pad
                .find("at")
                .context("footprint pad is missing its position")?;
            let size = pad
                .find("size")
                .context("footprint pad is missing its size")?;
            let layers = pad
                .find("layers")
                .context("footprint pad is missing its layer set")?
                .children()
                .unwrap_or_default()
                .iter()
                .skip(1)
                .filter_map(copperpour_sexp::SexpNode::as_str)
                .map(str::to_string)
                .collect();
            let (drill_x, drill_y, drill_oval) = match pad.find("drill") {
                // KiCad files the copper offset under drill, even on pads
                // for which its native parser discards the drill dimensions.
                Some(drill)
                    if matches!(pad_type, "smd" | "connect") && drill.find("offset").is_some() =>
                {
                    (None, None, false)
                }
                Some(drill)
                    if drill.get(1).and_then(copperpour_sexp::SexpNode::as_str) == Some("oval") =>
                {
                    (
                        drill.get_f64(2),
                        drill.get_f64(3).or_else(|| drill.get_f64(2)),
                        true,
                    )
                }
                Some(drill) => (
                    drill.get_f64(1),
                    drill.get_f64(2).or_else(|| drill.get_f64(1)),
                    false,
                ),
                None => (None, None, false),
            };
            let metadata = crate::tools::library_footprint::pad_metadata(pad, &shape, file_version)
                .map_err(|error| anyhow::anyhow!("pad '{number}': {error:#}"))?;
            let mut definition = copperpour_ipc::IpcPadDefinition {
                number: number.to_string(),
                pad_type: pad_type.to_string(),
                shape,
                x: at
                    .get_f64(1)
                    .context("footprint pad has an invalid X position")?,
                y: at
                    .get_f64(2)
                    .context("footprint pad has an invalid Y position")?,
                rotation: at.get_f64(3).unwrap_or(0.0),
                size_x: size
                    .get_f64(1)
                    .context("footprint pad has an invalid width")?,
                size_y: size
                    .get_f64(2)
                    .context("footprint pad has an invalid height")?,
                drill_x,
                drill_y,
                drill_oval,
                custom,
                metadata,
                layers,
                roundrect_ratio: pad.find_f64("roundrect_rratio").unwrap_or(0.0),
            };
            fill_custom_stack(&mut definition);
            Ok(definition)
        })
        .collect()
}

/// Give a custom pad stack the pad's own copper on each copper layer it does
/// not name, as KiCad reads such a layer (`PADSTACK::CopperLayer` falls back
/// to the F_Cu copper). A footprint saved from a board names that board's
/// layers alone (`PCB_IO_KICAD_SEXPR::format( const PAD* )`), and may be
/// placed on a board with more.
fn fill_custom_stack(pad: &mut copperpour_ipc::IpcPadDefinition) {
    let Some(mut custom) = pad.metadata.custom_stack.take() else {
        return;
    };
    let own = KiCadIpcClient::pad_copper(pad);
    use copperpour_ipc::proto::kiapi::board::types::{BoardLayer, PadStackLayer};
    for layer in BoardLayer::BlIn1Cu as i32..=BoardLayer::BlBCu as i32 {
        if !custom.layers.iter().any(|named| named.layer == layer) {
            custom.layers.push(PadStackLayer {
                layer,
                ..own.clone()
            });
        }
    }
    pad.metadata.custom_stack = Some(custom);
}

// ─── Footprint graphics extraction ───────────────────────────────────────────

/// `(start x y)`-style point child of a graphic node.
fn graphic_point(
    node: &copperpour_sexp::SexpNode,
    tag: &str,
    kind: &str,
) -> anyhow::Result<(f64, f64)> {
    let point = node
        .find(tag)
        .ok_or_else(|| anyhow::anyhow!("footprint {kind} is missing its ({tag} …)"))?;
    Ok((
        point
            .get_f64(1)
            .ok_or_else(|| anyhow::anyhow!("footprint {kind} has an invalid {tag} X"))?,
        point
            .get_f64(2)
            .ok_or_else(|| anyhow::anyhow!("footprint {kind} has an invalid {tag} Y"))?,
    ))
}

fn graphic_layer(node: &copperpour_sexp::SexpNode, kind: &str) -> anyhow::Result<String> {
    node.find_str("layer")
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("footprint {kind} is missing its layer"))
}

/// A shape's layer and the solder mask it opens over copper: `(layers
/// "F.Cu" "F.Mask")` with its own `(solder_mask_margin …)`, read as the
/// library tools read it (#1187).
fn shape_layer(
    node: &copperpour_sexp::SexpNode,
    kind: &str,
) -> anyhow::Result<(String, Option<copperpour_ipc::IpcSolderMask>)> {
    crate::tools::footprint_graphics::shape_layer_and_mask(node)
        .map_err(|reason| anyhow::anyhow!("footprint {kind}: {reason}"))
}

/// Stroke width in mm: modern `(stroke (width w) …)`, legacy bare `(width w)`.
/// KiCad's default silkscreen line width stands in when neither is present.
fn graphic_stroke_width(node: &copperpour_sexp::SexpNode) -> f64 {
    node.find("stroke")
        .and_then(|stroke| stroke.find_f64("width"))
        .or_else(|| node.find_f64("width"))
        .unwrap_or(0.12)
}

/// Line style from `(stroke (type …))`. KiCad 10 loads a stroke without a
/// type, and the legacy bare `(width w)`, as solid.
fn graphic_line_style(node: &copperpour_sexp::SexpNode) -> copperpour_ipc::IpcLineStyle {
    node.find("stroke")
        .and_then(|stroke| stroke.find_str("type"))
        .and_then(copperpour_ipc::IpcLineStyle::from_kicad_name)
        .unwrap_or(copperpour_ipc::IpcLineStyle::Solid)
}

/// `(fill yes)` (KiCad 8+) or legacy `(fill solid)`.
fn graphic_filled(node: &copperpour_sexp::SexpNode) -> bool {
    matches!(node.find_str("fill"), Some("yes") | Some("solid"))
}

/// KiCad keeps footprint text upright unless it is `(unlocked yes)`, or, as
/// KiCad 7 and earlier wrote it, `(at x y [angle] unlocked)`.
fn text_keeps_upright(node: &copperpour_sexp::SexpNode) -> bool {
    let legacy = node.find("at").is_some_and(|at| {
        at.children()
            .unwrap_or_default()
            .iter()
            .any(|atom| atom.as_str() == Some("unlocked"))
    });
    !legacy && node.find_str("unlocked") != Some("yes")
}

/// `(hide yes)` (modern) or a bare `hide` atom (legacy).
fn text_hidden(node: &copperpour_sexp::SexpNode) -> bool {
    node.find_str("hide") == Some("yes")
        || node
            .children()
            .unwrap_or_default()
            .iter()
            .any(|child| child.as_str() == Some("hide"))
}

/// `(effects (font (size h w)))` glyph size, defaulting to KiCad's 1 mm.
fn text_size(node: &copperpour_sexp::SexpNode) -> f64 {
    node.find("effects")
        .and_then(|effects| effects.find("font"))
        .and_then(|font| font.find("size"))
        .and_then(|size| size.get_f64(1))
        .unwrap_or(1.0)
}

/// The rest of a text's `(effects …)`: glyph width, bold, italic, line
/// spacing and `(justify …)`. KiCad writes the font size as `(size height
/// width)`. A flag is `(bold yes)` from KiCad 8, a bare `bold` before.
fn text_style(node: &copperpour_sexp::SexpNode) -> copperpour_ipc::IpcTextStyle {
    use copperpour_ipc::{IpcTextHorizontal, IpcTextStyle, IpcTextVertical};

    let mut style = IpcTextStyle::default();
    let Some(effects) = node.find("effects") else {
        return style;
    };
    if let Some(font) = effects.find("font") {
        let flag = |name: &str| {
            font.find_str(name) == Some("yes")
                || font
                    .children()
                    .unwrap_or_default()
                    .iter()
                    .any(|child| child.as_str() == Some(name))
        };
        style.bold = flag("bold");
        style.italic = flag("italic");
        if let Some(spacing) = font.find_f64("line_spacing") {
            style.line_spacing = spacing;
        }
        if let Some(size) = font.find("size")
            && let (Some(height), Some(width)) = (size.get_f64(1), size.get_f64(2))
        {
            style.width = (width != height).then_some(width);
        }
    }
    if let Some(justify) = effects.find("justify") {
        for value in justify.children().unwrap_or_default().iter().skip(1) {
            match value.as_str() {
                Some("left") => style.horizontal = IpcTextHorizontal::Left,
                Some("right") => style.horizontal = IpcTextHorizontal::Right,
                Some("top") => style.vertical = IpcTextVertical::Top,
                Some("bottom") => style.vertical = IpcTextVertical::Bottom,
                Some("mirror") => style.mirrored = true,
                _ => {}
            }
        }
    }
    style
}

/// Explicit font stroke width, falling back to KiCad's 15%-of-size default.
fn text_stroke_width(node: &copperpour_sexp::SexpNode) -> f64 {
    node.find("effects")
        .and_then(|effects| effects.find("font"))
        .and_then(|font| font.find_f64("thickness"))
        .unwrap_or_else(|| text_size(node) * 0.15)
}

/// Text position and angle from `(at x y [rot])`.
fn text_at(node: &copperpour_sexp::SexpNode, kind: &str) -> anyhow::Result<((f64, f64), f64)> {
    let at = node
        .find("at")
        .ok_or_else(|| anyhow::anyhow!("footprint {kind} is missing its position"))?;
    Ok((
        (
            at.get_f64(1)
                .ok_or_else(|| anyhow::anyhow!("footprint {kind} has an invalid X position"))?,
            at.get_f64(2)
                .ok_or_else(|| anyhow::anyhow!("footprint {kind} has an invalid Y position"))?,
        ),
        at.get_f64(3).unwrap_or(0.0),
    ))
}

/// Parse a footprint's drawable children — `fp_line`, `fp_rect`, `fp_circle`,
/// `fp_arc`, `fp_poly` and visible `fp_text`/`property` texts — into
/// footprint-local [`copperpour_ipc::IpcGraphicDefinition`]s.
///
/// The typed placement path previously shipped pads only, so a placed part had
/// no courtyard, silkscreen, or fab drawing: courtyard DRC had nothing to
/// check and KiCad's `lib_footprint_mismatch` flagged every placement.
///
/// `Reference` and `Value` properties are excluded — `build_footprint_item`
/// already carries those as first-class fields.
/// Footprint-local Reference/Value text anchors from the library source, so
/// placed parts keep the library's text layout (a synthesized offset put the
/// Reference on the part's own silkscreen — silk_overlap in live DRC).
pub fn extract_field_placement(source: &str) -> copperpour_ipc::IpcFieldPlacement {
    let mut placement = copperpour_ipc::IpcFieldPlacement::default();
    let Ok(footprint) = copperpour_sexp::parse_sexp(source) else {
        return placement;
    };
    for prop in footprint.find_all("property") {
        let Some(name) = prop.get(1).and_then(|n| n.as_str()) else {
            continue;
        };
        let Some(at) = prop.find("at") else {
            continue;
        };
        let num = |i: usize| {
            at.get(i)
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok())
        };
        let (x, y) = (num(1), num(2));
        let rot = num(3).unwrap_or(0.0);
        if let (Some(x), Some(y)) = (x, y) {
            match name {
                "Reference" => placement.reference_at = Some((x, y, rot)),
                "Value" => placement.value_at = Some((x, y, rot)),
                _ => {}
            }
        }
    }
    placement
}

pub fn extract_graphic_definitions(
    source: &str,
) -> anyhow::Result<Vec<copperpour_ipc::IpcGraphicDefinition>> {
    extract_graphic_definitions_with_properties(source, true)
}

pub fn extract_graphic_definitions_without_properties(
    source: &str,
) -> anyhow::Result<Vec<copperpour_ipc::IpcGraphicDefinition>> {
    extract_graphic_definitions_with_properties(source, false)
}

fn extract_graphic_definitions_with_properties(
    source: &str,
    include_properties: bool,
) -> anyhow::Result<Vec<copperpour_ipc::IpcGraphicDefinition>> {
    use copperpour_ipc::IpcGraphicDefinition as Graphic;
    let footprint = copperpour_sexp::parse_sexp(source)?;
    let mut graphics = Vec::new();

    for line in footprint.find_all("fp_line") {
        let (layer, solder_mask) = shape_layer(line, "fp_line")?;
        graphics.push(Graphic::Line {
            start: graphic_point(line, "start", "fp_line")?,
            end: graphic_point(line, "end", "fp_line")?,
            layer,
            width: graphic_stroke_width(line),
            line_style: graphic_line_style(line),
            solder_mask,
        });
    }
    for rect in footprint.find_all("fp_rect") {
        let (layer, solder_mask) = shape_layer(rect, "fp_rect")?;
        graphics.push(Graphic::Rect {
            start: graphic_point(rect, "start", "fp_rect")?,
            end: graphic_point(rect, "end", "fp_rect")?,
            layer,
            width: graphic_stroke_width(rect),
            line_style: graphic_line_style(rect),
            filled: graphic_filled(rect),
            solder_mask,
        });
    }
    for circle in footprint.find_all("fp_circle") {
        let (layer, solder_mask) = shape_layer(circle, "fp_circle")?;
        graphics.push(Graphic::Circle {
            center: graphic_point(circle, "center", "fp_circle")?,
            end: graphic_point(circle, "end", "fp_circle")?,
            layer,
            width: graphic_stroke_width(circle),
            line_style: graphic_line_style(circle),
            filled: graphic_filled(circle),
            solder_mask,
        });
    }
    for arc in footprint.find_all("fp_arc") {
        let (layer, solder_mask) = shape_layer(arc, "fp_arc")?;
        graphics.push(Graphic::Arc {
            start: graphic_point(arc, "start", "fp_arc")?,
            mid: graphic_point(arc, "mid", "fp_arc")?,
            end: graphic_point(arc, "end", "fp_arc")?,
            layer,
            width: graphic_stroke_width(arc),
            line_style: graphic_line_style(arc),
            solder_mask,
        });
    }
    for poly in footprint.find_all("fp_poly") {
        let (layer, solder_mask) = shape_layer(poly, "fp_poly")?;
        let pts = poly
            .find("pts")
            .ok_or_else(|| anyhow::anyhow!("footprint fp_poly is missing its (pts …)"))?;
        let points = pts
            .children()
            .unwrap_or_default()
            .iter()
            .filter(|node| node.head() == Some("xy"))
            .map(|node| {
                Ok((
                    node.get_f64(1)
                        .ok_or_else(|| anyhow::anyhow!("footprint fp_poly has an invalid X"))?,
                    node.get_f64(2)
                        .ok_or_else(|| anyhow::anyhow!("footprint fp_poly has an invalid Y"))?,
                ))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        graphics.push(Graphic::Poly {
            points,
            layer,
            width: graphic_stroke_width(poly),
            line_style: graphic_line_style(poly),
            filled: graphic_filled(poly),
            solder_mask,
        });
    }
    for text in footprint.find_all("fp_text") {
        let kind = text.get(1).and_then(copperpour_sexp::SexpNode::as_str);
        if matches!(kind, Some("reference" | "value")) || text_hidden(text) {
            continue;
        }
        let content = text
            .get(2)
            .and_then(copperpour_sexp::SexpNode::as_str)
            .ok_or_else(|| anyhow::anyhow!("footprint fp_text is missing its text"))?;
        let (position, rotation) = text_at(text, "fp_text")?;
        graphics.push(Graphic::Text {
            text: content.to_string(),
            position,
            rotation,
            layer: graphic_layer(text, "fp_text")?,
            size: text_size(text),
            stroke_width_mm: text_stroke_width(text),
            keep_upright: text_keeps_upright(text),
            style: text_style(text),
        });
    }
    let properties = if include_properties {
        footprint.find_all("property")
    } else {
        Vec::new()
    };
    for property in properties {
        let name = property.get(1).and_then(copperpour_sexp::SexpNode::as_str);
        // Reference and Value travel as first-class fields; hidden built-ins
        // (Footprint, Datasheet, …) are not drawn.
        if matches!(name, Some("Reference") | Some("Value")) || text_hidden(property) {
            continue;
        }
        let Some(content) = property.get(2).and_then(copperpour_sexp::SexpNode::as_str) else {
            continue;
        };
        let Ok((position, rotation)) = text_at(property, "property") else {
            continue;
        };
        let Ok(layer) = graphic_layer(property, "property") else {
            continue;
        };
        graphics.push(Graphic::Text {
            text: content.to_string(),
            position,
            rotation,
            layer,
            size: text_size(property),
            stroke_width_mm: text_stroke_width(property),
            keep_upright: text_keeps_upright(property),
            style: text_style(property),
        });
    }
    Ok(graphics)
}

// ─── Library footprint → board footprint (file-editing fallback) ─────────────
//
// Used ONLY when the IPC transport is unreachable (unconfigured socket or
// failed dial/send): a live KiCad must never have the board file edited
// behind its back. Ported from emolitor's PR #66.

/// Build a board-ready `(footprint …)` block for `lib_id`.
///
/// A library `.kicad_mod` is a complete footprint definition sitting at the
/// origin with a `REF**` placeholder reference. Placing it on a board means
/// renaming it to the full `Library:Footprint` id, stamping in a position,
/// rotation and fresh UUID, and substituting the real reference designator.
///
/// KiCAD's own parser then handles the pads and graphics, which is why the
/// whole definition is forwarded rather than reconstructed.
///
/// `content` is the library text the caller already prepared — for a pre-6.0
/// file, the copy `kicad-cli fp upgrade` has just modernised, which must not
/// be read from disk again in its original form. `path` is where the text
/// came from, used only to name the placed part's library.
#[allow(clippy::too_many_arguments)]
pub(super) fn board_footprint_sexp(
    content: &str,
    path: &Path,
    lib_id: &str,
    x: f64,
    y: f64,
    rotation: f64,
    layer: &str,
    reference: Option<&str>,
) -> Result<String, String> {
    let name_span = footprint_name_span(content).ok_or_else(|| {
        format!(
            "{} does not start with a (footprint \"NAME\" …) block",
            path.display()
        )
    })?;

    // Board footprints carry the full library id, not the bare footprint name.
    // The declared name is the span without its surrounding quotes.
    let declared = &content[name_span.start + 1..name_span.end - 1];
    let mut out = String::with_capacity(content.len() + 128);
    out.push_str(&content[..name_span.start]);
    out.push_str(&quote_sexp_string(&board_lib_id(lib_id, path, declared)));
    out.push_str(&format!(
        "\n\t(at {x} {y} {rotation})\n\t(uuid \"{}\")",
        new_uuid()
    ));
    out.push_str(&content[name_span.end..]);

    if rotation != 0.0 {
        out = apply_rotation_to_children(&out, rotation);
    }
    if let Some(reference) = reference {
        replace_reference(&mut out, reference).map_err(|error| error.to_string())?;
    }
    if layer != "F.Cu" {
        out = replace_footprint_layer(&out, layer);
    }

    Ok(out)
}

/// The name a board entry should carry for a footprint read from `path`.
///
/// `resolve_footprint_path` also accepts a bare filesystem path, which is
/// convenient for a caller holding a `.kicad_mod` directly. That path must not
/// reach the board file: `(footprint "C:\…\R_0805_2012Metric.kicad_mod")` is
/// not a library identifier, and KiCad reports the placed part as a broken
/// library link. This function is therefore total — every branch returns
/// something that is not a path.
///
/// Preference order, most authoritative first:
///
/// 1. The caller already gave a `Library:Footprint` id — use it verbatim.
/// 2. The fp-lib-table maps a nickname to the containing directory. Only the
///    table can answer this: KiCad lets any nickname point at any path, so
///    `MyParts` may well live in `vendor.pretty`, and guessing from the
///    directory would silently mislink the part.
/// 3. The conventional `<nickname>.pretty/` layout. The library is not
///    registered, so the link will be broken either way, but this is the
///    nickname the user gets when they do register it.
/// 4. Neither — fall back to a bare footprint name, which links to nothing but
///    is at least a valid name. The library file's own is used when it is not
///    itself path-like; otherwise the file stem, which cannot contain a
///    separator.
pub(super) fn board_lib_id(reference: &str, path: &Path, declared: &str) -> String {
    if is_lib_id(reference) {
        return reference.to_string();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    if let Some(dir) = path.parent() {
        if let Some(nick) = footprint_lib_nickname_for_dir(dir) {
            return format!("{nick}:{stem}");
        }
        if let Some(nick) = pretty_dir_nickname(dir) {
            return format!("{nick}:{stem}");
        }
    }

    if declared.is_empty() || declared.contains('/') || declared.contains('\\') {
        stem
    } else {
        declared.to_string()
    }
}

/// The nickname a conventional `<nickname>.pretty` directory implies.
///
/// Matched case-insensitively: KiCad's own libraries are lowercase `.pretty`,
/// but Windows and macOS filesystems are case-insensitive, so a `.Pretty` on
/// disk is the same directory to KiCad and should not change the answer.
pub(super) fn pretty_dir_nickname(dir: &Path) -> Option<String> {
    let name = dir.file_name()?.to_string_lossy().into_owned();
    let cut = name.len().checked_sub(".pretty".len())?;
    name[cut..]
        .eq_ignore_ascii_case(".pretty")
        .then(|| name[..cut].to_string())
        .filter(|nick| !nick.is_empty())
}

/// Fold the footprint's placement rotation into its pads and text items.
///
/// KiCad stores each pad's and text item's *absolute* orientation while their
/// positions stay in unrotated footprint-local coordinates — a `C_0603` placed
/// at -90° keeps `(at -0.775 0 270)` on pad 1. Omitting this leaves the pad
/// shapes unrotated relative to the body and makes KiCad's
/// `lib_footprint_mismatch` check fire.
///
/// Text is additionally kept readable: KiCad flips an angle that would leave a
/// label upside down by 180°, so a -90° footprint carries `90` on its reference.
pub(super) fn apply_rotation_to_children(content: &str, rotation: f64) -> String {
    let mut out = content.to_string();

    for tag in ["pad", "property", "fp_text"] {
        let readable = tag != "pad";
        // Rewrite back-to-front so earlier byte offsets stay valid.
        let starts: Vec<usize> = find_block_starts(&out, tag);
        for start in starts.into_iter().rev() {
            let Some((bstart, bend)) = find_balanced_block(&out, start) else {
                continue;
            };
            // The block's own `(at …)` is its first — nested ones (a pad's
            // `(primitives …)`, for instance) come later.
            let Some(at_start) = find_block_starts(&out[bstart..bend], "at")
                .first()
                .map(|i| bstart + i)
            else {
                continue;
            };
            let Some((astart, aend)) = find_balanced_block(&out, at_start) else {
                continue;
            };
            let Some(rewritten) = rotate_at_block(&out[astart..aend], rotation, readable) else {
                continue;
            };
            out.replace_range(astart..aend, &rewritten);
        }
    }
    out
}

/// Rewrite `(at x y [angle])`, adding `rotation` to the angle.
///
/// Returns `None` when the block does not look like a positional `at`.
pub(super) fn rotate_at_block(block: &str, rotation: f64, readable: bool) -> Option<String> {
    let inner = block.strip_prefix('(')?.strip_suffix(')')?;
    let mut parts = inner.split_whitespace();
    if parts.next()? != "at" {
        return None;
    }
    let x: f64 = parts.next()?.parse().ok()?;
    let y: f64 = parts.next()?.parse().ok()?;
    let existing: f64 = parts.next().and_then(|a| a.parse().ok()).unwrap_or(0.0);
    if parts.next().is_some() {
        return None; // `(at …)` with unexpected extra tokens — leave alone.
    }

    let angle = if readable {
        readable_text_angle(existing + rotation)
    } else {
        (existing + rotation).rem_euclid(360.0)
    };
    Some(format_at(x, y, angle))
}

/// Normalise a footprint's *root* orientation the way KiCad's writer does,
/// to (-180, 180].
///
/// Measured, not assumed: rotating `R1` to 247.5° through the closed-board
/// path and then letting KiCad re-save the board, KiCad wrote `-112.5` for the
/// root `(at …)` and left both pad angles at `247.5` untouched. Same angle,
/// different spelling — but writing the un-normalised form means the user's
/// next save in KiCad produces a diff on a footprint nobody touched, and it
/// makes the file path disagree with the IPC path, which ends up normalised
/// because KiCad itself does it.
///
/// Deliberately not applied to children: KiCad does not normalise those.
pub(crate) fn normalize_root_angle(degrees: f64) -> f64 {
    let wrapped = degrees.rem_euclid(360.0);
    if wrapped > 180.0 {
        wrapped - 360.0
    } else {
        wrapped
    }
}

/// Render `(at x y angle)`, dropping a zero angle as KiCad's writer does and
/// trimming trailing zeros from the decimals.
fn format_number(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    if s == "-0" { "0".to_string() } else { s }
}

/// KiCad 10.99's root placement form, written as its pcbnew writes it.
pub(super) fn format_transform(x: f64, y: f64, angle: f64) -> String {
    let n = format_number;
    format!(
        "(transform\n\t\t\t(translate {} {})\n\t\t\t(rotate {})\n\t\t\t(scale 1 1)\n\t\t)",
        n(x),
        n(y),
        n(angle)
    )
}

pub(super) fn format_at(x: f64, y: f64, angle: f64) -> String {
    let n = format_number;
    if angle == 0.0 {
        format!("(at {} {})", n(x), n(y))
    } else {
        format!("(at {} {} {})", n(x), n(y), n(angle))
    }
}

/// Byte range of the quoted name in the leading `(footprint "NAME"` header,
/// including the surrounding quotes.
pub(super) fn footprint_name_span(content: &str) -> Option<std::ops::Range<usize>> {
    let block = *find_block_starts(content, "footprint").first()?;
    let after_tag = block + "(footprint".len();
    let rel = content[after_tag..].find('"')?;
    let start = after_tag + rel;
    let end = start + 1 + content[start + 1..].find('"')?;
    Some(start..end + 1)
}

/// Quote and escape `value` as an S-expression string literal.
pub(super) fn quote_sexp_string(value: &str) -> String {
    format!("\"{}\"", escape_sexp_string(value))
}

/// Replace the footprint's own `(layer "…")` — the first `layer` block that is a
/// direct child of the footprint, not one belonging to a pad or graphic.
///
/// Note this only retargets the footprint; a true F.Cu↔B.Cu flip would also
/// have to mirror every child item, which is why back-side placement is
/// rejected before this code can run (see `back_side_layer_error`).
pub(super) fn replace_footprint_layer(content: &str, layer: &str) -> String {
    let Some(name) = footprint_name_span(content) else {
        return content.to_string();
    };
    let Some(start) = find_block_starts(content, "layer")
        .into_iter()
        .find(|&i| i > name.end)
    else {
        return content.to_string();
    };
    let Some((bstart, bend)) = find_balanced_block(content, start) else {
        return content.to_string();
    };

    let mut out = String::with_capacity(content.len());
    out.push_str(&content[..bstart]);
    out.push_str(&format!("(layer {})", quote_sexp_string(layer)));
    out.push_str(&content[bend..]);
    out
}

/// Insert `blocks` just inside the board's closing paren and write it back,
/// refusing to write anything that is not one complete `(kicad_pcb …)` form.
///
/// The insert point is `rfind(')')`, which is only the right place if the file
/// really is a single closed form. Checking the result before committing it
/// means a board that was already truncated — or a footprint block that was —
/// fails loudly instead of being written back over the user's file in a state
/// KiCad can no longer open.
///
/// Like the rest of `copperpour-sexp`, this treats parens as syntax everywhere: a
/// `#`-commented paren would be miscounted. KiCad does not write comments into
/// `.kicad_pcb`, and no reader in this workspace understands them either, so
/// the assumption is at least consistent.
///
/// `blocks` makes the footprints for this board, given its text.
pub(super) fn insert_into_board(
    board_path: &Path,
    blocks: impl FnOnce(&str) -> anyhow::Result<Vec<String>>,
) -> anyhow::Result<()> {
    let content = read_consistent_with_stage(board_path)?;
    let blocks = blocks(&content)?;
    let existing_references = footprint_references(&content)?;
    let mut inserted_references = HashSet::new();
    for block in &blocks {
        for reference in footprint_references(block)? {
            if existing_references.contains(&reference)
                || !inserted_references.insert(reference.clone())
            {
                anyhow::bail!(
                    "Footprint reference '{}' already exists on the board",
                    reference
                );
            }
        }
    }
    // KiCad writes these files CRLF on Windows — its bundled .kicad_mod
    // libraries are CRLF throughout — so an inserted block joined with bare LF
    // would leave the board with two conventions in it.
    let eol = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let close_pos = content.rfind(')').unwrap_or(content.len());
    let joined: String = blocks
        .iter()
        .map(|b| format!("{eol}{}", indent_block(b.trim_end(), "\t", eol)))
        .collect();
    let new_content = apply_edits(content.clone(), vec![SexpEdit::insert(close_pos, joined)]);

    if let Err(why) = check_single_board_form(&new_content) {
        anyhow::bail!(
            "Refusing to write {}: {}. The board file was left untouched.",
            board_path.display(),
            why
        );
    }

    persist_board_replacement(board_path, &content, &new_content)?;
    Ok(())
}

/// One prepared footprint placement shared by the IPC and guarded file paths.
///
/// Callers choose whether the definition came from a KiCad library or from
/// deliberately supplied inline geometry, but they do not orchestrate the
/// parser, IPC extraction, board serialization, and duplicate-safe insertion
/// helpers independently.
#[derive(Clone)]
pub(crate) struct PreparedFootprintPlacement {
    pub(crate) value: String,
    pub(crate) pads: Vec<copperpour_ipc::IpcPadDefinition>,
    pub(crate) graphics: Vec<copperpour_ipc::IpcGraphicDefinition>,
    pub(crate) fields: copperpour_ipc::IpcFieldPlacement,
    /// What the library carries besides pads, drawings and fields — 3D
    /// models, mounting attributes, description and keywords. `None` for
    /// inline geometry, which has no library behind it.
    library: Option<LibraryFootprintData>,
    /// The orientation the footprint is built with on F.Cu. For a back-side
    /// placement it is the negation of the requested orientation, because
    /// KiCad's top-bottom flip negates it again.
    front_rotation: f64,
    /// Whether the part belongs on B.Cu: flipped by KiCad over IPC, mirrored
    /// by [`Self::file_block`] for the closed board.
    on_back: bool,
    /// The F.Cu board block for the closed-board path, if prepared with a
    /// project directory.
    board_sexp: Option<String>,
}

/// The library data `update_pcb_from_schematic` already puts on the footprints
/// it places (#789), read with the same readers so that `place_component`
/// gives a part the same 3D models, attributes and description.
#[derive(Clone)]
struct LibraryFootprintData {
    attributes: copperpour_ipc::proto::kiapi::board::types::FootprintAttributes,
    description_and_keywords: copperpour_ipc::proto::kiapi::board::types::FootprintAttributes,
    models: Vec<copperpour_ipc::proto::kiapi::board::types::Footprint3DModel>,
    /// The library's properties, whose Reference and Value give the placed
    /// fields their layer, visibility and text style. When they cannot be
    /// read, the part keeps the fields every footprint gets, and the response
    /// says so rather than refusing the part over its text. A field the
    /// library writes without a position, layer or effects keeps its default
    /// too, as in the sync.
    properties: Result<crate::tools::library_footprint::LibraryProperties, String>,
    pad_properties: Vec<crate::tools::library::PadFabricationProperty>,
    pad_zones: Vec<crate::tools::library_footprint::PadZoneSettings>,
    pad_margins: Vec<crate::tools::library_footprint::SolderMargins>,
    margins: crate::tools::library_footprint::SolderMargins,
    copper_clearance: Option<copperpour_ipc::proto::kiapi::common::types::Distance>,
    zone_connection: Option<copperpour_ipc::proto::kiapi::board::types::ZoneConnectionStyle>,
    private_layers: Vec<i32>,
    points: Vec<crate::tools::library_footprint::LibraryPoint>,
    /// The library's net-tie pad groups, which KiCad's API keeps from
    /// 10.0.1 (#85).
    net_ties: Vec<copperpour_ipc::proto::kiapi::board::types::NetTieDefinition>,
    /// The library's rule areas (#1047).
    rule_areas: Vec<crate::tools::library_footprint::LibraryRuleArea>,
    unsupported: Vec<String>,
}

impl PreparedFootprintPlacement {
    /// Prepare `source` for placement on `layer`, which must be F.Cu or B.Cu.
    ///
    /// A back-side footprint is prepared on F.Cu at the negated rotation and
    /// then flipped: over IPC by KiCad's own `FlipItems`, and in the closed
    /// file by the same mirror `flip_component` uses. Neither path invents
    /// its own back-side geometry. The file mirror is only attempted when the
    /// file path runs, so geometry it refuses — a 3D model a flip would have
    /// to move — never stops the live path, where KiCad flips it natively.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_library(
        source: &str,
        lib_id: &str,
        reference: &str,
        value: Option<&str>,
        x: f64,
        y: f64,
        rotation: f64,
        layer: &str,
        project_dir: Option<&Path>,
    ) -> anyhow::Result<Self> {
        let on_back = match layer {
            "F.Cu" => false,
            "B.Cu" => true,
            other => anyhow::bail!("footprints are placed on F.Cu or B.Cu, got '{other}'"),
        };
        let front_rotation = if on_back {
            normalize_root_angle(-rotation)
        } else {
            rotation
        };
        // A board's footprint has no version of its own: KiCad would read the
        // rest of the board by a newer one, so the file block is built without
        // the version the readers get.
        let (start, end) =
            crate::tools::footprint_span(source).context("invalid footprint S-expression")?;
        let file_block = &source[start..end];
        let source = &*crate::tools::footprint_text(source);
        let prepared = prepare_footprint_source(
            source,
            lib_id,
            reference,
            value,
            x,
            y,
            front_rotation,
            "F.Cu",
        )?;
        let pads = extract_pad_definitions(&prepared)?;
        let graphics = extract_graphic_definitions(&prepared)?;
        let fields = extract_field_placement(&prepared);
        let root = copperpour_sexp::parse_sexp(source).context("invalid footprint S-expression")?;
        let pad_nodes = root.find_all("pad");
        let library = LibraryFootprintData {
            attributes: crate::tools::library_footprint::attributes(&root)?,
            description_and_keywords: crate::tools::library_footprint::description_and_keywords(
                &root,
            ),
            models: crate::tools::library_footprint::models(&root)?,
            properties: crate::tools::library_footprint::properties(&root)
                .map_err(|error| format!("{error:#}")),
            pad_properties: crate::tools::library_footprint::pad_properties(
                &pad_nodes,
                pads.len(),
            )?,
            pad_zones: crate::tools::library_footprint::pad_zones(&root, &pad_nodes)?,
            pad_margins: crate::tools::library_footprint::pad_margins(&root, &pad_nodes)?,
            margins: crate::tools::library_footprint::SolderMargins::of_footprint(&root)?,
            copper_clearance: crate::tools::library_footprint::footprint_clearance(&root)?,
            zone_connection: crate::tools::library_footprint::footprint_zone_connection(&root)?,
            private_layers: crate::tools::library_footprint::footprint_private_layers(&root)?,
            points: crate::tools::library_footprint::points(&root)?,
            net_ties: crate::tools::library_footprint::net_ties(&root)?,
            rule_areas: crate::tools::library_footprint::rule_areas(&root)?,
            unsupported: crate::tools::library_footprint::unsupported_features(&root)?,
        };
        let board_sexp = if let Some(dir) = project_dir {
            let library_path =
                resolve_footprint_path(lib_id, Some(dir)).map_err(anyhow::Error::msg)?;
            Some(
                board_footprint_sexp(
                    file_block,
                    &library_path,
                    lib_id,
                    x,
                    y,
                    front_rotation,
                    "F.Cu",
                    Some(reference),
                )
                .map_err(anyhow::Error::msg)?,
            )
        } else {
            None
        };
        let value = value.map(str::to_string).unwrap_or_else(|| {
            lib_id
                .split_once(':')
                .map_or(lib_id, |(_, entry)| entry)
                .to_string()
        });
        Ok(Self {
            value,
            pads,
            graphics,
            fields,
            library: Some(library),
            front_rotation,
            on_back,
            board_sexp,
        })
    }

    /// Prepare `source` for live IPC placement without building a closed-board
    /// file block.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_library_for_ipc(
        source: &str,
        lib_id: &str,
        reference: &str,
        value: Option<&str>,
        x: f64,
        y: f64,
        rotation: f64,
        layer: &str,
    ) -> anyhow::Result<Self> {
        Self::from_library(
            source, lib_id, reference, value, x, y, rotation, layer, None,
        )
    }

    pub(crate) fn from_inline(
        value: String,
        pads: Vec<copperpour_ipc::IpcPadDefinition>,
        graphics: Vec<copperpour_ipc::IpcGraphicDefinition>,
        fields: copperpour_ipc::IpcFieldPlacement,
        board_sexp: String,
    ) -> Self {
        Self {
            value,
            pads,
            graphics,
            fields,
            library: None,
            front_rotation: 0.0,
            on_back: false,
            board_sexp: Some(board_sexp),
        }
    }

    /// Whether a pad has a custom pad stack, whose copper a back-side
    /// placement keeps on the board's layers alone ([`Self::keep_board_copper`]).
    pub(crate) fn has_custom_padstack(&self) -> bool {
        self.pads
            .iter()
            .any(|pad| pad.metadata.custom_stack.is_some())
    }

    /// Keep each custom pad stack's copper on the board's layers alone, as
    /// the refresh does, before KiCad flips the footprint: its flip folds the
    /// others onto In1.Cu in no set order
    /// ([`crate::tools::library_footprint::on_board`]).
    pub(crate) fn keep_board_copper(&mut self, stack: CopperStack) {
        for custom in self
            .pads
            .iter_mut()
            .filter_map(|pad| pad.metadata.custom_stack.as_mut())
        {
            custom
                .layers
                .retain(|layer| crate::tools::library_footprint::on_board(layer, stack));
        }
    }

    /// Whether this footprint carries pad fabrication properties, reference
    /// points or copper with its solder mask open, which require KiCad 10.0.7+.
    pub(crate) fn needs_kicad_10_0_7(&self) -> bool {
        let (pad_properties, points) = self.library.as_ref().map_or((&[][..], &[][..]), |lib| {
            (&lib.pad_properties[..], &lib.points[..])
        });
        crate::tools::library_footprint::needs_kicad_10_0_7(pad_properties, points, &self.graphics)
    }

    /// Whether this footprint has net-tie pad groups, which KiCad's API keeps
    /// only from 10.0.1.
    fn has_net_ties(&self) -> bool {
        self.library
            .as_ref()
            .is_some_and(|lib| !lib.net_ties.is_empty())
    }

    /// Whether this footprint has a rule area, whose outline KiCad 10 and 11
    /// take in different frames.
    fn has_rule_areas(&self) -> bool {
        self.library
            .as_ref()
            .is_some_and(|lib| !lib.rule_areas.is_empty())
    }

    /// Ask the connected KiCad's version only when this footprint has what
    /// not every KiCad 10 release carries: pad fabrication properties,
    /// reference points or copper graphics with their solder mask open
    /// (10.0.7+), or net-tie pad groups (10.0.1+), or a rule area. Returns
    /// what to send, and the KiCad when it is too old for some of what the
    /// footprint has.
    pub(crate) fn resolve_kicad_carried(
        &self,
        client: &KiCadIpcClient,
    ) -> anyhow::Result<(
        crate::tools::library_footprint::CarriedByKiCad,
        Option<copperpour_ipc::IpcKiCadVersion>,
    )> {
        let (needs_10_0_7, has_net_ties) = (self.needs_kicad_10_0_7(), self.has_net_ties());
        if !needs_10_0_7 && !has_net_ties && !self.has_rule_areas() {
            return Ok((Default::default(), None));
        }
        let kicad = client.get_kicad_version()?;
        // Only a footprint that has them sends the 10.0.7 fields, as before.
        let carried = crate::tools::library_footprint::CarriedByKiCad {
            fields_10_0_7: needs_10_0_7
                && crate::tools::library_footprint::carries_kicad_10_0_7_fields(&kicad),
            net_ties: crate::tools::library_footprint::carries_net_ties(&kicad),
            zone_frame: Some(copperpour_ipc::transform::FootprintZoneFrame::of(&kicad)),
        };
        let left_out =
            (needs_10_0_7 && !carried.fields_10_0_7) || (has_net_ties && !carried.net_ties);
        Ok((carried, left_out.then_some(kicad)))
    }

    /// Features of the library footprint that the typed IPC path left out.
    /// `older_kicad` is the connected KiCad when it is too old for some of
    /// them ([`Self::resolve_kicad_carried`]).
    pub(crate) fn not_carried(
        &self,
        older_kicad: Option<&copperpour_ipc::IpcKiCadVersion>,
    ) -> Vec<String> {
        let Some(library) = &self.library else {
            return Vec::new();
        };
        let mut items = library.unsupported.clone();
        if let Err(reason) = &library.properties {
            items.push(format!(
                "library properties (Reference and Value placed with defaults; Datasheet, \
                 Description and custom properties left out): {reason}"
            ));
        }
        if let Some(kicad) = older_kicad {
            items.extend(crate::tools::library_footprint::not_carried_10_0_7_reasons(
                &library.pad_properties,
                &self.pads,
                &library.points,
                &self.graphics,
                kicad,
            ));
            items.extend(
                crate::tools::library_footprint::net_ties_not_carried_reason(
                    &library.net_ties,
                    kicad,
                ),
            );
        }
        items
    }

    /// The F.Cu `FootprintInstance` the IPC path creates, with the library's
    /// 3D models, attributes, description and keywords, pad zone settings,
    /// pad and footprint solder mask and paste margins, the footprint's zone
    /// connection, fields (Reference, Value, Datasheet, Description and
    /// custom properties), and, as
    /// `carried` says, pad fabrication properties, reference points, the
    /// solder mask of copper graphics, and net-tie pad groups on it.
    pub(crate) fn ipc_item(
        &self,
        lib_id: &str,
        reference: &str,
        x: f64,
        y: f64,
        carried: crate::tools::library_footprint::CarriedByKiCad,
    ) -> anyhow::Result<prost_types::Any> {
        let item = KiCadIpcClient::build_footprint_item(
            lib_id,
            reference,
            &self.value,
            &self.pads,
            &crate::tools::library_footprint::graphics_carried(
                &self.graphics,
                carried.fields_10_0_7,
            ),
            &self.fields,
            x,
            y,
            self.front_rotation,
            "F.Cu",
        )?;
        let Some(library) = &self.library else {
            return Ok(item);
        };
        let mut footprint = copperpour_ipc::proto::kiapi::board::types::FootprintInstance::decode(
            item.value.as_slice(),
        )?;
        footprint.attributes = Some(library.attributes.clone());
        crate::tools::library_footprint::apply_footprint_overrides(
            &mut footprint,
            &library.margins,
            library.copper_clearance,
            library.zone_connection,
        );
        let position = footprint
            .position
            .context("built footprint has no position")?;
        let definition = footprint
            .definition
            .as_mut()
            .context("built footprint has no definition")?;
        definition.attributes = Some(library.description_and_keywords.clone());
        definition.private_layers = library.private_layers.clone();
        definition.items.extend(library.models.iter().map(|model| {
            copperpour_ipc::builders::pack_any(model, "kiapi.board.types.Footprint3DModel")
        }));
        crate::tools::library_footprint::apply_pad_settings(
            definition,
            &library.pad_properties,
            &library.pad_zones,
            &library.pad_margins,
            carried.fields_10_0_7,
        )?;
        if carried.fields_10_0_7 {
            crate::tools::library_footprint::apply_reference_points(
                definition,
                &library.points,
                &position,
                self.front_rotation,
                None,
            )?;
        }
        if carried.net_ties {
            definition.net_ties = library.net_ties.clone();
        }
        // On the front, with every layer the library names: KiCad keeps them
        // all until it saves the board, as for a footprint it placed itself.
        crate::tools::library_footprint::apply_rule_areas(
            definition,
            &library.rule_areas,
            &position,
            self.front_rotation,
            None,
            false,
            carried.zone_frame,
        )?;
        if let Ok(properties) = &library.properties {
            apply_library_properties(&mut footprint, properties, reference, &self.value)?;
        }
        Ok(copperpour_ipc::builders::pack_any(
            &footprint,
            "kiapi.board.types.FootprintInstance",
        ))
    }

    /// Why [`Self::ipc_item`] gave the part default Reference and Value
    /// fields and none of the library's other properties, if it did.
    pub(super) fn library_fields_not_carried(
        &self,
        lib_id: &str,
        reference: &str,
    ) -> Option<String> {
        let reason = self.library.as_ref()?.properties.as_ref().err()?;
        Some(format!(
            "{lib_id}'s library properties could not be read, so {reference} was placed with \
             default Reference and Value fields, not the library's, and without its Datasheet, \
             Description and custom properties: {reason}"
        ))
    }

    /// The block the closed-board path inserts: the prepared F.Cu block, or
    /// that block mirrored to B.Cu by the closed-board flip. The library's
    /// rule areas and points are written in the frame of `board`, the board
    /// file's text, and a custom pad's older default spoke angle is stated
    /// where that board's version would give another. KiCad 6 cannot read a
    /// stated one.
    pub(super) fn file_block(&self, board: &str) -> anyhow::Result<String> {
        let frame = board_zone_frame(board);
        let board_sexp = self
            .board_sexp
            .as_deref()
            .context("closed-board placement requires a board file block")?;
        // The library draws the footprint at 0/0, not turned.
        let (x, y, rotation) =
            copperpour_sexp::board::footprint_placement(&copperpour_sexp::parse_sexp(board_sexp)?)?;
        let mut board_sexp =
            move_board_frame_children(board_sexp, (0.0, 0.0), (x, y), rotation, frame)?;
        if let Some(library) = &self.library
            && board_version(board) > CUSTOM_PAD_DEFAULTS_TO_90
        {
            board_sexp = state_spoke_angles(board_sexp, &library.pad_zones);
        }
        if !self.on_back {
            return Ok(board_sexp);
        }
        flip_footprint_block(&board_sexp, CopperStack::new(2).unwrap(), frame).context(
            "the footprint cannot be mirrored to B.Cu in the closed board file; place it while \
             the board is open in KiCad 10.0.6 or newer, which flips it natively",
        )
    }

    /// Insert exactly this footprint through the same atomic, duplicate-safe
    /// path used by ordinary library placement.
    pub(crate) fn insert_into_board(&self, board_path: &Path) -> anyhow::Result<()> {
        insert_into_board(board_path, |board| Ok(vec![self.file_block(board)?]))
    }
}

/// Give a built footprint the library's fields, as the sync gives the
/// footprints it adds (`pcb_footprint_update::apply_library_fields`, #789): Reference and
/// Value with the library's layer, visibility, font and keep-upright (#157),
/// Datasheet and Description where the library has them, and every custom
/// property, such as `KiLib_Generator`. They are placed with the library
/// refresh's own transform. The Reference and Value text is the placement's.
pub(super) fn apply_library_properties(
    footprint: &mut copperpour_ipc::proto::kiapi::board::types::FootprintInstance,
    properties: &crate::tools::library_footprint::LibraryProperties,
    reference: &str,
    value: &str,
) -> anyhow::Result<()> {
    crate::tools::pcb_footprint_update::apply_library_fields(footprint, properties)?;
    let definition = footprint
        .definition
        .as_mut()
        .context("built footprint has no definition")?;
    if properties.reference.is_some() {
        set_shown_text(&mut footprint.reference_field, reference);
        set_shown_text(&mut definition.reference_field, reference);
    }
    if properties.value.is_some() {
        set_shown_text(&mut footprint.value_field, value);
        set_shown_text(&mut definition.value_field, value);
    }
    Ok(())
}

pub(super) fn set_shown_text(
    field: &mut Option<copperpour_ipc::proto::kiapi::board::types::Field>,
    text: &str,
) {
    if let Some(shown) = field
        .as_mut()
        .and_then(|field| field.text.as_mut())
        .and_then(|text| text.text.as_mut())
    {
        shown.text = text.to_string();
    }
}

/// Whether `source` is a pre-6.0 `(module …)` footprint. KiCad 6 renamed the
/// root to `footprint` and began quoting every string; generators such as
/// easyeda2kicad still write the old form.
pub(super) fn is_legacy_module_footprint(source: &str) -> bool {
    copperpour_sexp::parse_sexp(source)
        .ok()
        .is_some_and(|root| root.head() == Some("module"))
}
