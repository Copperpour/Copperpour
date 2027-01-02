//! Live reads and in-place edits of placed text: a footprint's reference and
//! value fields, and board-level text items.
//!
//! These exist for silkscreen clean-up. A DRC `silk_over_copper` finding is
//! fixed by moving, rotating, shrinking, or hiding the offending text, and
//! before these tools the only route for board text was delete-and-recreate,
//! which loses the font face, a non-square glyph size, and anything else
//! `add_board_text` does not model.
//!
//! The four tools in this file are live-IPC only. Positions are
//! board-absolute millimetres: KiCad carries a footprint's fields in board
//! coordinates, not relative to the footprint anchor (see
//! `copperpour_ipc::transform`). Angles are the text's own absolute angle as
//! KiCad holds it, which for a field already includes the footprint's
//! orientation. `set_footprint_field_style`, in `field_style`, is the one
//! tool here that can also edit the saved file.

// A sibling file, not a subdirectory: the schema-usage contract test reads
// handlers from the top level of this directory only.
#[path = "pcb_text_field_style.rs"]
mod field_style;

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    BoardAccess, BoardBinding, ToolContext, ToolDef, get_path, invalid_arg, ipc_recovered_result,
    ipc_target_error_result, ipc_uncertain_result,
    pcb_item_transform::refuse_unlock_in_locked_group, require_str,
    with_bound_board_ipc_classified,
};
use copperpour_ipc::builders::nm_to_mm;
use copperpour_ipc::client::{FootprintTargetError, KiCadIpcClient, TextTargetError};
use copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier;
use copperpour_ipc::{
    IpcBoardTextItem, IpcBox2, IpcFootprintField, IpcFootprintFieldSlot, IpcHorizontalAlignment,
    IpcTextEdit, IpcTextEditOutcome, IpcTextState, IpcVerticalAlignment,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

/// KiCad's largest text glyph (`TEXT_MAX_SIZE_MM`). A larger request would be
/// clamped on the way in and then fail its own readback.
const MAX_TEXT_SIZE_MM: f64 = 250.0;

const EDITABLE_FIELD_PROPERTIES: &str = "x and y, rotation, size_x, size_y, thickness, visible, layer, mirrored (or mirror 'auto'), \
     horizontal_alignment, vertical_alignment, bold, italic, keep_upright, knockout, locked, font";
const EDITABLE_TEXT_PROPERTIES: &str = "x and y, rotation, size_x, size_y, thickness, layer, text, mirrored (or mirror 'auto'), \
     horizontal_alignment, vertical_alignment, bold, italic, keep_upright, knockout, locked, font";

/// The style properties `edit_board_text` and `edit_footprint_field` share,
/// added to each tool's own schema properties.
fn with_style_properties(mut schema: Value) -> Value {
    let style = json!({
        "mirrored":             { "type": "boolean", "description": "Draw the glyphs mirrored. Text on a back layer (B.SilkS, B.Fab, B.Cu) must be mirrored to read correctly from the back of the board" },
        "mirror":               { "type": "string", "enum": ["keep", "auto"], "default": "keep", "description": "'auto' sets 'mirrored' from the side of the layer the text ends on: true on a back layer (B.*), false on a front layer (F.*), unchanged on a layer with no side. That layer is 'layer' when given, otherwise the text's current layer. Position and angle are not changed. Cannot be combined with 'mirrored'" },
        "horizontal_alignment": { "type": "string", "enum": ["left", "center", "right"], "description": "Which side of the text its position anchors" },
        "vertical_alignment":   { "type": "string", "enum": ["top", "center", "bottom"] },
        "bold":                 { "type": "boolean", "description": "Sets the bold flag only; the stroke is changed with 'thickness'" },
        "italic":               { "type": "boolean" },
        "keep_upright":         { "type": "boolean", "description": "Let KiCad draw the text within 90 degrees of upright whatever its angle" },
        "knockout":             { "type": "boolean", "description": "Draw the text as a cut-out in a filled box" },
        "locked":               { "type": "boolean" },
        "font":                 { "type": "string", "description": "Font face name, e.g. 'Arial'; the empty string selects KiCad's stroke font" }
    });
    let properties = schema["properties"]
        .as_object_mut()
        .expect("a text edit schema has properties");
    for (key, value) in style.as_object().expect("an object literal") {
        properties.insert(key.clone(), value.clone());
    }
    schema
}

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "list_footprint_fields",
            "List the fields of one placed footprint (by 'reference') or of every footprint: \
             reference, value, datasheet, description and any user fields, each with its text, \
             board-absolute position in mm, absolute angle in degrees (a field's angle already \
             includes its footprint's rotation), glyph size, stroke thickness, layer, visibility, \
             alignment, keep_upright/mirrored, the field's KIID, and the axis-aligned bounding \
             box KiCad measures for it in board mm. Use it to place silkscreen text clear of \
             pads, then edit with edit_footprint_field. Requires KiCad running with the board \
             open.",
            json!({
                "type": "object",
                "properties": {
                    "board":        { "type": "string" },
                    "reference":    { "type": "string", "description": "Only this footprint, e.g. 'R12'. Omit for every footprint on the board." },
                    "layer":        { "type": "string", "description": "Only fields on this layer, e.g. 'F.SilkS' (optional)" },
                    "visible_only": { "type": "boolean", "default": false, "description": "Leave out hidden fields" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_list_footprint_fields(args, ctx).await }
        )
        .with_board_access(BoardAccess::LiveOnly),
        tool!(
            "edit_footprint_field",
            "Move, rotate, resize, hide/show, restyle (mirrored, alignment, bold, italic, \
             keep_upright, knockout, locked, font), or change the layer of a placed footprint's \
             reference or value field in place. Name at least one property; every property not \
             named is sent back exactly as KiCad holds it. This edit sends the whole footprint \
             over IPC and can drop symbol-unit mappings on KiCad 10.0–10.0.7. Rule areas \
             inside footprints can also change. Readback verifies neither. See 'Footprint \
             unit metadata disappears after a live PCB edit' in Troubleshooting. \
             x/y are board-absolute mm (both or \
             neither); rotation is the field's absolute angle in degrees, the same frame \
             list_footprint_fields reports. Changing the layer alone does not mirror the text: \
             pass mirror 'auto' with it to mirror on a back layer and unmirror on a front one, \
             or set 'mirrored' yourself. One KiCad undo step; the result is a fresh \
             readback of what the board holds, and a readback that does not match the request \
             (for example a KiCad that ignores one of the properties) is reported as an error \
             rather than success. Does not save. Requires KiCad running with the board open.",
            with_style_properties(json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "reference": { "type": "string", "description": "Reference designator of the footprint, e.g. 'R12'" },
                    "field":     { "type": "string", "enum": ["reference", "value"], "default": "reference" },
                    "x":         { "type": "number", "description": "Board-absolute X in mm; requires y" },
                    "y":         { "type": "number", "description": "Board-absolute Y in mm; requires x" },
                    "rotation":  { "type": "number", "description": "Absolute text angle in degrees" },
                    "size_x":    { "type": "number", "exclusiveMinimum": 0, "maximum": MAX_TEXT_SIZE_MM, "description": "Glyph width in mm" },
                    "size_y":    { "type": "number", "exclusiveMinimum": 0, "maximum": MAX_TEXT_SIZE_MM, "description": "Glyph height in mm" },
                    "thickness": { "type": "number", "exclusiveMinimum": 0, "description": "Stroke thickness in mm" },
                    "visible":   { "type": "boolean" },
                    "layer":     { "type": "string", "description": "Target layer, e.g. 'F.Fab'" }
                },
                "required": ["board", "reference"]
            })),
            |args, ctx| async move { handle_edit_footprint_field(args, ctx).await }
        )
        .with_board_access(BoardAccess::LiveOnly),
        tool!(
            "list_board_texts",
            "List the board-level text items (not footprint fields, not text boxes) with the \
             UUID edit_board_text needs, the raw text including any ${VARIABLE}, board-absolute \
             position in mm, angle, glyph size (x and y can differ), stroke thickness, font face \
             (empty for KiCad's stroke font), layer, alignment, mirrored/knockout/locked, and the \
             axis-aligned bounding box KiCad measures in board mm. Requires KiCad running with \
             the board open.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "layer": { "type": "string", "description": "Only text on this layer, e.g. 'F.SilkS' (optional)" }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_list_board_texts(args, ctx).await }
        )
        .with_board_access(BoardAccess::LiveOnly),
        tool!(
            "edit_board_text",
            "Move, rotate, resize, re-layer, re-word, or restyle (mirrored, alignment, bold, \
             italic, keep_upright, knockout, locked, font) one board-level text item in place, \
             selected by UUID (from list_board_texts). Name at least one property; everything \
             not named — font face, non-square size, alignment, the raw text with any \
             ${VARIABLE} — is sent back exactly as KiCad holds it. Changing the layer alone \
             does not mirror the text: pass mirror 'auto' with it to mirror on a back layer and \
             unmirror on a front one, or set 'mirrored' yourself. When 'text' is omitted \
             the live text is checked against the saved board, and the edit is refused if a text \
             variable the saved file holds is missing from it; pass 'text' with the exact raw \
             string to write it verbatim. 'locked' false is refused (plan_blocked) for a text in a \
             locked group: unlock the group in KiCad first. One KiCad undo step; the result is a \
             fresh readback, and a mismatch (for example a KiCad that ignores one of the properties) is reported \
             as an error. Does not save. Requires KiCad running with the board open.",
            with_style_properties(json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "uuid":      { "type": "string", "description": "KIID of the board text, from list_board_texts" },
                    "x":         { "type": "number", "description": "Board-absolute X in mm; requires y" },
                    "y":         { "type": "number", "description": "Board-absolute Y in mm; requires x" },
                    "rotation":  { "type": "number", "description": "Text angle in degrees" },
                    "size_x":    { "type": "number", "exclusiveMinimum": 0, "maximum": MAX_TEXT_SIZE_MM, "description": "Glyph width in mm" },
                    "size_y":    { "type": "number", "exclusiveMinimum": 0, "maximum": MAX_TEXT_SIZE_MM, "description": "Glyph height in mm" },
                    "thickness": { "type": "number", "exclusiveMinimum": 0, "description": "Stroke thickness in mm" },
                    "layer":     { "type": "string", "description": "Target layer, e.g. 'B.SilkS'" },
                    "text":      { "type": "string", "description": "Replacement raw text, written verbatim (variables are not expanded)" }
                },
                "required": ["board", "uuid"]
            })),
            |args, ctx| async move { handle_edit_board_text(args, ctx).await }
        )
        .with_board_access(BoardAccess::LiveOnly),
        tool!(
            "set_footprint_field_style",
            "Set the glyph size, stroke thickness, layer, visibility or mirror flag of the \
             reference or value field on placed footprints: the ones named in 'references', or \
             every footprint when it is omitted, as KiCad's Edit Text and Graphic Properties \
             does. Use it to repair fields below a fabricator's minimum text thickness (DRC \
             text_thickness), for example Reference fields placed without their library's \
             thickness, or to move or hide every Reference or Value at once. Name at least one \
             of size_x, size_y, thickness, layer, visible, mirror 'auto'; position, angle and \
             font are not touched. 'layer' is named as on a front-side footprint: a footprint \
             on the back gets the flipped layer (F.Fab becomes B.Fab), as KiCad's Flip moves a \
             footprint's own texts. Changing the layer alone keeps the mirror flag; mirror \
             'auto' sets it from the side of the layer each field ends on. 'layer', 'visible' \
             and 'mirror' need KiCad running with the board open and are refused otherwise. \
             With KiCad running on the board the edit is \
             live, in one undo step, and sends each changed footprint whole over IPC. This \
             can drop symbol-unit mappings on KiCad 10.0–10.0.7. Rule areas inside footprints \
             can also change. Readback verifies neither. See 'Footprint unit metadata \
             disappears after a live PCB edit' in Troubleshooting. The live \
             'warning' repeats these caveats whenever a footprint was sent. With no live KiCad \
             holding the board the saved file is edited instead, which has no such side effect. \
             Both paths answer with the same fields: 'source' says which ran (ipc or file), and \
             'fallback_reason' is null on the live path. The response lists every field with \
             its values before and after, read back from the board or the file, and 'skipped' \
             the fields a whole-board run could not edit; a result that does not hold the \
             request is an error. On the file path 'thickness_mm' is null where the file stores \
             none and KiCad derives it from the size, and 'layer' where it stores no layer. \
             Does not save a live board.",
            field_style::input_schema(),
            |args, ctx| async move {
                field_style::handle_set_footprint_field_style(args, ctx).await
            }
        )
        .with_board_access(BoardAccess::LivePreferredWithFallback),
        super::pcb_board::add_board_text_tool(),
        super::footprint_fields::tool(),
        // Each cell of the table is a PCB_TEXTBOX.
        super::board_stackup_table::tool(),
    ]
}

// ─── Argument parsing ─────────────────────────────────────────────────────────

/// An optional number: absent or `null` is `None`; anything else that is not
/// a number is refused rather than treated as absent.
fn opt_number(args: &Value, key: &str) -> Result<Option<f64>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        value => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| invalid_arg(key, "must be a finite number")),
    }
}

fn opt_bool(args: &Value, key: &str) -> Result<Option<bool>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::Bool(value) => Ok(Some(*value)),
        _ => Err(invalid_arg(key, "must be true or false")),
    }
}

fn opt_string<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        Value::String(value) => Ok(Some(value.as_str())),
        _ => Err(invalid_arg(key, "must be a string")),
    }
}

/// Millimetres to KiCad's integer nanometres, rounded rather than truncated
/// (`1.2 * 1e6` is `1199999.999…`), and range-checked before narrowing: KiCad
/// board coordinates are 32-bit nanometres.
fn mm_to_nm(key: &str, mm: f64) -> Result<i64, CallToolResult> {
    let nm = (mm * 1_000_000.0).round();
    if !nm.is_finite() || nm.abs() > f64::from(i32::MAX) {
        return Err(invalid_arg(
            key,
            "is outside KiCad's board coordinate range (about ±2147 mm)",
        ));
    }
    Ok(nm as i64)
}

/// A strictly positive length in mm, as whole nanometres.
fn positive_length_nm(
    args: &Value,
    key: &str,
    max_mm: Option<f64>,
) -> Result<Option<i64>, CallToolResult> {
    let Some(mm) = opt_number(args, key)? else {
        return Ok(None);
    };
    if mm <= 0.0 {
        return Err(invalid_arg(key, "must be greater than zero"));
    }
    if let Some(max_mm) = max_mm
        && mm > max_mm
    {
        return Err(invalid_arg(
            key,
            format!("must not exceed {max_mm} mm, KiCad's largest text size"),
        ));
    }
    let nm = mm_to_nm(key, mm)?;
    if nm < 1 {
        return Err(invalid_arg(key, "rounds to zero nanometres"));
    }
    Ok(Some(nm))
}

/// Read the editable properties of a text item. `visible` is accepted only
/// for footprint fields and `text` only for board text; the schema gate
/// refuses the other already, and this keeps a direct call honest too.
fn parse_text_edit(
    args: &Value,
    allow_visible: bool,
    allow_text: bool,
) -> Result<IpcTextEdit, CallToolResult> {
    let x = opt_number(args, "x")?;
    let y = opt_number(args, "y")?;
    let position_nm = match (x, y) {
        (Some(x), Some(y)) => Some((mm_to_nm("x", x)?, mm_to_nm("y", y)?)),
        (None, None) => None,
        (Some(_), None) => {
            return Err(invalid_arg(
                "y",
                "is required with x: a position needs both coordinates",
            ));
        }
        (None, Some(_)) => {
            return Err(invalid_arg(
                "x",
                "is required with y: a position needs both coordinates",
            ));
        }
    };
    let angle_degrees = opt_number(args, "rotation")?;
    let size_x_nm = positive_length_nm(args, "size_x", Some(MAX_TEXT_SIZE_MM))?;
    let size_y_nm = positive_length_nm(args, "size_y", Some(MAX_TEXT_SIZE_MM))?;
    let stroke_width_nm = positive_length_nm(args, "thickness", None)?;
    let visible = opt_bool(args, "visible")?;
    if visible.is_some() && !allow_visible {
        return Err(invalid_arg(
            "visible",
            "board text cannot be hidden; only footprint fields have a visibility flag",
        ));
    }
    let layer = match opt_string(args, "layer")? {
        None => None,
        Some(layer) => {
            if let Err(error) = copperpour_ipc::builders::try_layer_from_name(layer) {
                return Err(invalid_arg("layer", format!("{error:#}")));
            }
            Some(layer.to_string())
        }
    };
    let text = match opt_string(args, "text")? {
        None => None,
        Some(_) if !allow_text => {
            return Err(invalid_arg(
                "text",
                "a field's text is not edited here; use edit_component for the value",
            ));
        }
        Some("") => return Err(invalid_arg("text", "must not be empty")),
        Some(text) if text.contains('\0') => {
            return Err(invalid_arg("text", "must not contain NUL"));
        }
        Some(text) => Some(text.to_string()),
    };
    let horizontal_alignment = match opt_string(args, "horizontal_alignment")? {
        None => None,
        Some(name) => Some(IpcHorizontalAlignment::from_name(name).ok_or_else(|| {
            invalid_arg(
                "horizontal_alignment",
                "must be 'left', 'center' or 'right'",
            )
        })?),
    };
    let vertical_alignment = match opt_string(args, "vertical_alignment")? {
        None => None,
        Some(name) => Some(IpcVerticalAlignment::from_name(name).ok_or_else(|| {
            invalid_arg("vertical_alignment", "must be 'top', 'center' or 'bottom'")
        })?),
    };
    let font_name = match opt_string(args, "font")? {
        None => None,
        // A face name is one line of printable text. KiCad stores whatever
        // it is given, so anything else would come back intact and "prove"
        // an edit that names no font at all.
        Some(font) if font.chars().any(char::is_control) => {
            return Err(invalid_arg("font", "must not contain control characters"));
        }
        Some(font) if font != font.trim() => {
            return Err(invalid_arg("font", "must not start or end with whitespace"));
        }
        Some(font) => Some(font.to_string()),
    };
    let mirrored = opt_bool(args, "mirrored")?;
    let mirror_to_match_layer = match opt_string(args, "mirror")? {
        None | Some("keep") => false,
        Some("auto") if mirrored.is_some() => {
            return Err(invalid_arg(
                "mirror",
                "'auto' cannot be combined with 'mirrored': one of them decides the flag",
            ));
        }
        Some("auto") => true,
        Some(_) => return Err(invalid_arg("mirror", "must be 'keep' or 'auto'")),
    };
    let edit = IpcTextEdit {
        position_nm,
        angle_degrees,
        size_x_nm,
        size_y_nm,
        stroke_width_nm,
        layer,
        text,
        visible,
        mirrored,
        mirror_to_match_layer,
        horizontal_alignment,
        vertical_alignment,
        bold: opt_bool(args, "bold")?,
        italic: opt_bool(args, "italic")?,
        keep_upright: opt_bool(args, "keep_upright")?,
        knockout: opt_bool(args, "knockout")?,
        locked: opt_bool(args, "locked")?,
        font_name,
    };
    if edit.is_empty() {
        let properties = if allow_visible {
            EDITABLE_FIELD_PROPERTIES
        } else {
            EDITABLE_TEXT_PROPERTIES
        };
        return Err(invalid_arg(
            "edit",
            format!("name at least one property to change: {properties}"),
        ));
    }
    Ok(edit)
}

fn parse_field_slot(args: &Value) -> Result<IpcFootprintFieldSlot, CallToolResult> {
    match opt_string(args, "field")? {
        None | Some("reference") => Ok(IpcFootprintFieldSlot::Reference),
        Some("value") => Ok(IpcFootprintFieldSlot::Value),
        Some(_) => Err(invalid_arg("field", "must be 'reference' or 'value'")),
    }
}

fn non_empty_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, CallToolResult> {
    let value = require_str(args, key)?;
    if value.trim().is_empty() {
        return Err(invalid_arg(key, "must not be empty"));
    }
    Ok(value)
}

// ─── Output ───────────────────────────────────────────────────────────────────

fn box_json(bounds: Option<IpcBox2>) -> Value {
    match bounds {
        Some(bounds) => json!({
            "min_x_mm": nm_to_mm(bounds.min_x_nm),
            "min_y_mm": nm_to_mm(bounds.min_y_nm),
            "max_x_mm": nm_to_mm(bounds.max_x_nm),
            "max_y_mm": nm_to_mm(bounds.max_y_nm),
        }),
        None => Value::Null,
    }
}

fn state_fields(state: &IpcTextState, out: &mut Map<String, Value>) {
    let entries = [
        ("text", json!(state.text)),
        ("x_mm", json!(nm_to_mm(state.x_nm))),
        ("y_mm", json!(nm_to_mm(state.y_nm))),
        ("angle_degrees", json!(state.angle_degrees)),
        ("size_x_mm", json!(nm_to_mm(state.size_x_nm))),
        ("size_y_mm", json!(nm_to_mm(state.size_y_nm))),
        ("thickness_mm", json!(nm_to_mm(state.stroke_width_nm))),
        ("layer", json!(state.layer)),
        ("font_name", json!(state.font_name)),
        ("horizontal_alignment", json!(state.horizontal_alignment)),
        ("vertical_alignment", json!(state.vertical_alignment)),
        ("keep_upright", json!(state.keep_upright)),
        ("mirrored", json!(state.mirrored)),
        ("italic", json!(state.italic)),
        ("bold", json!(state.bold)),
        ("knockout", json!(state.knockout)),
        ("locked", json!(state.locked)),
    ];
    for (key, value) in entries {
        out.insert(key.to_string(), value);
    }
}

fn field_json(field: &IpcFootprintField) -> Value {
    let mut out = Map::new();
    out.insert("footprint".into(), json!(field.footprint_reference));
    out.insert("footprint_kiid".into(), json!(field.footprint_kiid));
    out.insert("field".into(), json!(field.slot));
    out.insert("name".into(), json!(field.name));
    out.insert("kiid".into(), json!(field.kiid));
    out.insert("visible".into(), json!(field.visible));
    match &field.state {
        Some(state) => state_fields(state, &mut out),
        None => {
            out.insert("unreadable_reason".into(), json!(field.unreadable_reason));
        }
    }
    out.insert("bounding_box".into(), box_json(field.bounding_box));
    Value::Object(out)
}

fn board_text_json(text: &IpcBoardTextItem) -> Value {
    let mut out = Map::new();
    out.insert("uuid".into(), json!(text.kiid));
    match &text.state {
        Some(state) => state_fields(state, &mut out),
        None => {
            out.insert("unreadable_reason".into(), json!(text.unreadable_reason));
        }
    }
    out.insert("bounding_box".into(), box_json(text.bounding_box));
    Value::Object(out)
}

/// The keys whose values differ between two renderings of one item.
fn changed_keys(before: &Value, after: &Value) -> Vec<String> {
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return Vec::new();
    };
    after
        .iter()
        .filter(|(key, value)| key.as_str() != "bounding_box" && before.get(*key) != Some(*value))
        .map(|(key, _)| key.clone())
        .collect()
}

fn bounding_box_evidence(unavailable: &Option<String>) -> Value {
    match unavailable {
        None => json!({ "available": true }),
        Some(reason) => json!({ "available": false, "reason": reason }),
    }
}

const COORDINATES: &str = "board-absolute millimetres; angle_degrees is the text's absolute angle \
                           as KiCad holds it (a field's angle includes its footprint's rotation); \
                           bounding_box is KiCad's axis-aligned box for the rendered text";

// ─── Live plumbing ────────────────────────────────────────────────────────────

/// Run `f` against the exact board KiCad has open. Binding failures become
/// their structured results here; `f` reports its own outcome inside `Ok`, so
/// typed refusals survive (the transport classifier keeps only messages).
async fn on_live_board<T, F>(
    ctx: &ToolContext,
    board: &Path,
    write_operation: Option<&str>,
    f: F,
) -> anyhow::Result<Result<T, CallToolResult>>
where
    T: Send + 'static,
    F: FnOnce(&KiCadIpcClient, DocumentSpecifier) -> T + Send + 'static,
{
    Ok(
        match with_bound_board_ipc_classified(ctx, board, move |client, document| {
            Ok(f(client, document))
        })
        .await?
        {
            Ok(BoardBinding::Bound(value)) => Ok(value),
            Ok(BoardBinding::Unserved { absence, message }) => {
                Err(crate::tools::ipc_unserved_result(absence, &message))
            }
            Err(copperpour_ipc::IpcFailure::Target { error, .. }) => {
                Err(ipc_target_error_result(&error))
            }
            Err(copperpour_ipc::IpcFailure::Recovered(message)) => {
                Err(ipc_recovered_result(&message))
            }
            Err(copperpour_ipc::IpcFailure::Uncertain(message)) => {
                Err(ipc_uncertain_result(&message))
            }
            Err(
                failure @ (copperpour_ipc::IpcFailure::Rejected { .. }
                | copperpour_ipc::IpcFailure::Preflight(_)),
            ) => {
                if let Some(operation) = write_operation
                    && let Some((status, message)) = crate::tools::unready_status(&failure)
                {
                    return Ok(Err(crate::tools::ipc_unready_result(
                        operation, status, message,
                    )));
                }
                let message = format!(
                    "Could not identify the requested live board: {}",
                    failure.message()
                );
                Err(crate::tools::editor_unavailable_with_recovery(
                    &failure, message,
                ))
            }
            Err(failure) => Err(crate::tools::ipc_failure_result(failure)),
        },
    )
}

/// A refusal from the saved-file text-variable check.
#[derive(Debug)]
struct TextVariableRefusal {
    uuid: String,
    reason: String,
}

impl std::fmt::Display for TextVariableRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.reason)
    }
}

impl std::error::Error for TextVariableRefusal {}

/// Map an error from a live read or edit onto the structured taxonomy.
fn live_error_result(error: anyhow::Error, operation: &str) -> CallToolResult {
    if let Some(target) = error.downcast_ref::<FootprintTargetError>() {
        return match target {
            FootprintTargetError::Missing { reference } => CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: reference.clone(),
                    reason: "no placed footprint has this exact reference".to_string(),
                },
                format!("{target}. Nothing was changed."),
            ),
            FootprintTargetError::Ambiguous { reference, matches } => CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: reference.clone(),
                    candidates: (0..*matches)
                        .map(|index| format!("match {index}"))
                        .collect(),
                },
                format!("{target}. Nothing was changed."),
            ),
        };
    }
    if let Some(target) = error.downcast_ref::<TextTargetError>() {
        return match target {
            TextTargetError::MissingField { reference, field } => CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: format!("{reference} {field} field"),
                    reason: "the footprint carries no such field".to_string(),
                },
                format!("{target}. Nothing was changed."),
            ),
            TextTargetError::MissingBoardText { uuid } => CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: uuid.clone(),
                    reason: "no board-level text has this KIID; list_board_texts shows the ones \
                             that do"
                        .to_string(),
                },
                format!("{target}. Nothing was changed."),
            ),
            TextTargetError::AmbiguousBoardText { uuid, matches } => CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: uuid.clone(),
                    candidates: (0..*matches)
                        .map(|index| format!("match {index}"))
                        .collect(),
                },
                format!("{target}. Nothing was changed."),
            ),
            TextTargetError::Unreadable {
                target: what,
                reason,
            } => CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target: what.clone(),
                    reason: reason.clone(),
                },
                format!("{target}. Nothing was changed."),
            ),
        };
    }
    if let Some(refusal) = error.downcast_ref::<TextVariableRefusal>() {
        return CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: format!("board text {}", refusal.uuid),
                reason: refusal.reason.clone(),
            },
            format!(
                "Refused before writing: {}. Pass 'text' with the exact raw string to keep (for \
                 example 'Rev ${{REVISION}}'), or save the board first if the variable was \
                 removed on purpose.",
                refusal.reason
            ),
        );
    }
    let unsupported = copperpour_ipc::client::ApiStatusError::from_error(&error)
        .is_some_and(|status| status.is_unsupported());
    let failure = crate::tools::classify_ipc_error(error);
    if let Some((status, message)) = crate::tools::unready_status(&failure) {
        return crate::tools::ipc_unready_result(operation, status, message);
    }
    match failure {
        copperpour_ipc::IpcFailure::Target { error, .. } => ipc_target_error_result(&error),
        copperpour_ipc::IpcFailure::Recovered(message) => ipc_recovered_result(&message),
        copperpour_ipc::IpcFailure::Uncertain(message) => ipc_uncertain_result(&message),
        failure @ (copperpour_ipc::IpcFailure::Unreachable { .. }
        | copperpour_ipc::IpcFailure::ItemRejected { .. }) => {
            crate::tools::ipc_failure_result(failure)
        }
        failure @ (copperpour_ipc::IpcFailure::Rejected { .. }
        | copperpour_ipc::IpcFailure::Preflight(_)) => {
            // Copperpour's own refusal before any mutation is an expected
            // refusal, typed as the board write gate types it (#1566), and a
            // KiCad that does not provide the command at all is a capability
            // refusal. Other rejections stay reported `handler_error`s.
            if let copperpour_ipc::IpcFailure::Preflight(refusal) = &failure {
                return preflight_live_result(operation, refusal);
            }
            if let copperpour_ipc::IpcFailure::Rejected {
                message,
                status: Some(status),
            } = &failure
                && unsupported
            {
                return CallToolResult::error_kind(
                    ToolErrorKind::UnsupportedCapability {
                        capability: operation.to_string(),
                        kicad_version: None,
                    },
                    format!(
                        "{operation} failed: {message}. KiCad does not provide this command \
                         in this build ({status}); update KiCad and retry. Nothing was applied."
                    ),
                );
            }
            let message = failure.message();
            let recovery = crate::tools::ipc_recovery::for_ipc_failure(&failure);
            CallToolResult::error_kind_with_recovery(
                ToolErrorKind::HandlerError {
                    reason: message.to_owned(),
                },
                format!("{operation} failed: {message}"),
                recovery,
            )
        }
    }
}

/// The typed result for a [`copperpour_ipc::PreflightRefusal`] from a live
/// text read or edit: Copperpour refused before KiCad kept anything, so the
/// refusal is expected and carries the preflight recovery guidance. Causes
/// map as the board write gate maps them (`preflight_refusal_kind`), except
/// a missing or duplicated footprint, which this file already reports as
/// `stale_target` / `ambiguous_target` for a [`FootprintTargetError`].
fn preflight_live_result(
    operation: &str,
    refusal: &copperpour_ipc::PreflightRefusal,
) -> CallToolResult {
    use copperpour_ipc::PreflightCause;
    let kind = match &refusal.cause {
        PreflightCause::MissingReferences { references } => ToolErrorKind::StaleTarget {
            target: references.join(", "),
            reason: "no placed footprint has this exact reference".to_string(),
        },
        // The cause carries no match count (unlike FootprintTargetError), so
        // the candidates name the at-least-two matches it proves, as the
        // FootprintTargetError arm above names its counted ones.
        PreflightCause::DuplicateReference { reference } => ToolErrorKind::AmbiguousTarget {
            target: reference.clone(),
            candidates: vec!["match 0".to_string(), "match 1".to_string()],
        },
        _ => crate::tools::pcb_board::preflight_refusal_kind(operation, refusal, |_, field| {
            field.to_string()
        }),
    };
    CallToolResult::error_kind_with_recovery(
        kind,
        format!("{operation} failed: {}", refusal.reason),
        crate::tools::ipc_recovery::for_preflight_refusal(refusal),
    )
}

/// What `mirror: "auto"` decided, read from the state the edit settled on
/// rather than from the request. A layer with no side is said out loud:
/// otherwise an `unchanged` result would not tell the caller why.
fn mirror_auto_report<T>(
    outcome: &IpcTextEditOutcome<T>,
    state: fn(&T) -> Option<&IpcTextState>,
) -> Option<Value> {
    let settled = match outcome {
        IpcTextEditOutcome::Unchanged { current } => state(current),
        IpcTextEditOutcome::Applied { after, .. } => state(after),
        // An uncertain outcome is an error with its own evidence.
        IpcTextEditOutcome::Uncertain { .. } => None,
    }?;
    Some(
        match copperpour_ipc::mirrored_for_layer_name(&settled.layer) {
            Some(mirrored) => json!({
                "mode": "auto",
                "layer": settled.layer,
                "side": if mirrored { "back" } else { "front" },
            }),
            None => json!({
                "mode": "auto",
                "layer": settled.layer,
                "side": "none",
                "note": "this layer has no front or back side, so 'mirrored' was left as it is",
            }),
        },
    )
}

/// Turn an edit outcome into the tool result. `render` draws one item.
fn edit_outcome_result<T>(
    outcome: IpcTextEditOutcome<T>,
    operation: &str,
    board: &Path,
    render: impl Fn(&T) -> Value,
    mut extra: Map<String, Value>,
) -> CallToolResult {
    match outcome {
        IpcTextEditOutcome::Unchanged { current } => {
            let current = render(&current);
            extra.insert("status".into(), json!("unchanged"));
            extra.insert("applied".into(), json!(false));
            extra.insert("source".into(), json!("ipc"));
            extra.insert("changed".into(), json!([]));
            extra.insert("before".into(), current.clone());
            extra.insert("after".into(), current);
            extra.insert("undo".into(), Value::Null);
            extra.insert("coordinates".into(), json!(COORDINATES));
            CallToolResult::json(&Value::Object(extra))
        }
        IpcTextEditOutcome::Applied { before, after } => {
            let (before, after) = (render(&before), render(&after));
            extra.insert("status".into(), json!("applied"));
            extra.insert("applied".into(), json!(true));
            extra.insert("source".into(), json!("ipc"));
            extra.insert("changed".into(), json!(changed_keys(&before, &after)));
            extra.insert("before".into(), before);
            extra.insert("after".into(), after);
            extra.insert("undo".into(), json!("one KiCad undo step"));
            extra.insert("coordinates".into(), json!(COORDINATES));
            CallToolResult::json(&Value::Object(extra))
        }
        IpcTextEditOutcome::Uncertain {
            expected,
            observed,
            mismatches,
            reason,
            ..
        } => {
            let detail = json!({
                "expected": render(&expected),
                "observed": observed.as_ref().map(&render),
                "mismatches": mismatches,
            });
            CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: operation.to_string(),
                    path: board.display().to_string(),
                    reason: if mismatches.is_empty() {
                        reason.clone()
                    } else {
                        format!("{reason}; {}", mismatches.join("; "))
                    },
                },
                format!(
                    "KiCad may have changed the board, but a fresh readback did not prove the \
                     requested result. If it did change, it is one KiCad undo step. Inspect \
                     before retrying. {reason}. Evidence: {detail}"
                ),
            )
        }
    }
}

// ─── Saved-file text-variable check ──────────────────────────────────────────

/// Every `${…}` variable reference and `@{…}` expression in `text`.
fn variable_tokens(text: &str) -> BTreeSet<&str> {
    let mut tokens = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if (bytes[index] == b'$' || bytes[index] == b'@')
            && bytes[index + 1] == b'{'
            && let Some(close) = text[index..].find('}')
        {
            tokens.insert(&text[index..index + close + 1]);
            index += close + 1;
            continue;
        }
        index += 1;
    }
    tokens
}

/// The raw text the saved board holds for the board-level text `uuid`:
/// `Ok(None)` when the file has no such item (added since the last save) or
/// does not exist yet.
fn saved_board_text(board: &Path, uuid: &str) -> Result<Option<String>, String> {
    let content = match std::fs::read_to_string(board) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    for (start, end) in copperpour_sexp::writer::find_direct_child_blocks(&content, "kicad_pcb") {
        let block = &content[start..end];
        // Exactly `(gr_text`, not `(gr_text_box`.
        let Some(rest) = block.strip_prefix("(gr_text") else {
            continue;
        };
        if !rest.starts_with(|c: char| c.is_whitespace()) {
            continue;
        }
        let Ok(node) = copperpour_sexp::parse_sexp(block) else {
            continue;
        };
        let id = node.find_str("uuid").or_else(|| node.find_str("tstamp"));
        if id == Some(uuid) {
            return Ok(node
                .get(1)
                .and_then(|text| text.as_str())
                .map(str::to_string));
        }
    }
    Ok(None)
}

/// Decide whether writing `live_text` back unchanged could drop a text
/// variable, using the saved board as independent evidence.
///
/// KiCad 10 sends a text's raw string, so `${REVISION}` should arrive intact.
/// This does not take that on trust: if the saved board holds a variable that
/// the live text no longer contains, the live text may be an expansion, and
/// writing it back would replace the variable with its current value — so
/// the edit is refused. Returns the evidence label on success.
fn text_variable_check(board: &Path, uuid: &str, live_text: &str) -> Result<String, String> {
    match saved_board_text(board, uuid) {
        Ok(Some(saved)) if saved == live_text => Ok("matches_saved_file".to_string()),
        Ok(Some(saved)) => {
            let live = variable_tokens(live_text);
            let lost: Vec<&str> = variable_tokens(&saved)
                .into_iter()
                .filter(|token| !live.contains(token))
                .collect();
            if lost.is_empty() {
                Ok("differs_from_saved_file_without_losing_variables".to_string())
            } else {
                Err(format!(
                    "the saved board holds this text as {saved:?}, but KiCad sent {live_text:?}, \
                     which lacks {}; writing it back could replace a text variable with its \
                     current value",
                    lost.join(", ")
                ))
            }
        }
        Ok(None) => Ok("not_in_saved_file".to_string()),
        Err(error) => Ok(format!("saved_file_unreadable: {error}")),
    }
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

async fn handle_list_footprint_fields(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match opt_string(args, "reference") {
        Ok(Some(reference)) if reference.trim().is_empty() => {
            return Ok(invalid_arg("reference", "must not be empty"));
        }
        Ok(reference) => reference.map(str::to_string),
        Err(result) => return Ok(result),
    };
    let layer = match opt_string(args, "layer") {
        Ok(layer) => layer.map(str::to_string),
        Err(result) => return Ok(result),
    };
    let visible_only = match opt_bool(args, "visible_only") {
        Ok(value) => value.unwrap_or(false),
        Err(result) => return Ok(result),
    };

    let live_reference = reference.clone();
    let listing = match on_live_board(ctx, &board, None, move |client, document| {
        client.list_footprint_fields_in(document, live_reference.as_deref())
    })
    .await?
    {
        Ok(Ok(listing)) => listing,
        Ok(Err(error)) => return Ok(live_error_result(error, "list_footprint_fields")),
        Err(result) => return Ok(result),
    };

    let fields: Vec<Value> = listing
        .fields
        .iter()
        .filter(|field| !visible_only || field.visible)
        .filter(|field| {
            layer.as_deref().is_none_or(|layer| {
                field
                    .state
                    .as_ref()
                    .is_some_and(|state| state.layer == layer)
            })
        })
        .map(field_json)
        .collect();
    Ok(CallToolResult::json(&json!({
        "source": "ipc",
        "reference": reference,
        "count": fields.len(),
        "coordinates": COORDINATES,
        "bounding_boxes": bounding_box_evidence(&listing.bounding_boxes_unavailable),
        "fields": fields,
    })))
}

async fn handle_edit_footprint_field(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match non_empty_str(args, "reference") {
        Ok(reference) => reference.to_string(),
        Err(result) => return Ok(result),
    };
    let slot = match parse_field_slot(args) {
        Ok(slot) => slot,
        Err(result) => return Ok(result),
    };
    let edit = match parse_text_edit(args, true, false) {
        Ok(edit) => edit,
        Err(result) => return Ok(result),
    };

    let mirror_auto = edit.mirror_to_match_layer;
    let live_reference = reference.clone();
    let outcome = match on_live_board(
        ctx,
        &board,
        Some("edit_footprint_field"),
        move |client, document| {
            if let Some(refused) = super::pcb_footprint_update::refuse_owned_groups(
                client,
                &document,
                "edit_footprint_field",
                "edit the fields of",
                Some(&[live_reference.as_str()]),
            )? {
                return Ok(Err(refused));
            }
            client
                .edit_footprint_field_in(document, &live_reference, slot, &edit)
                .map(Ok)
        },
    )
    .await?
    {
        Ok(Ok(Ok(outcome))) => outcome,
        Ok(Ok(Err(refused))) => return Ok(refused),
        Ok(Err(error)) => return Ok(live_error_result(error, "edit_footprint_field")),
        Err(result) => return Ok(result),
    };
    let mut extra = Map::new();
    extra.insert("reference".into(), json!(reference));
    extra.insert("field".into(), json!(slot.as_str()));
    if mirror_auto && let Some(report) = mirror_auto_report(&outcome, |field| field.state.as_ref())
    {
        extra.insert("mirror".into(), report);
    }
    Ok(edit_outcome_result(
        outcome,
        "edit_footprint_field",
        &board,
        field_json,
        extra,
    ))
}

async fn handle_list_board_texts(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let layer = match opt_string(args, "layer") {
        Ok(layer) => layer.map(str::to_string),
        Err(result) => return Ok(result),
    };

    let listing = match on_live_board(ctx, &board, None, move |client, document| {
        client.list_board_texts_in(document)
    })
    .await?
    {
        Ok(Ok(listing)) => listing,
        Ok(Err(error)) => return Ok(live_error_result(error, "list_board_texts")),
        Err(result) => return Ok(result),
    };

    let texts: Vec<Value> = listing
        .texts
        .iter()
        .filter(|text| {
            layer.as_deref().is_none_or(|layer| {
                text.state
                    .as_ref()
                    .is_some_and(|state| state.layer == layer)
            })
        })
        .map(board_text_json)
        .collect();
    Ok(CallToolResult::json(&json!({
        "source": "ipc",
        "count": texts.len(),
        "coordinates": COORDINATES,
        "bounding_boxes": bounding_box_evidence(&listing.bounding_boxes_unavailable),
        "texts": texts,
    })))
}

async fn handle_edit_board_text(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let uuid = match non_empty_str(args, "uuid") {
        Ok(uuid) => uuid.to_string(),
        Err(result) => return Ok(result),
    };
    let edit = match parse_text_edit(args, false, true) {
        Ok(edit) => edit,
        Err(result) => return Ok(result),
    };

    let mirror_auto = edit.mirror_to_match_layer;
    let live_uuid = uuid.clone();
    let saved_board = board.clone();
    let outcome = match on_live_board(
        ctx,
        &board,
        Some("edit_board_text"),
        move |client, document| {
            if edit.locked == Some(false)
                && let Some(refused) = refuse_unlock_in_locked_group(
                    client,
                    &document,
                    "edit_board_text",
                    std::slice::from_ref(&live_uuid),
                )?
            {
                return Ok(Err(refused));
            }
            let caller_text = edit.text.is_some();
            let mut text_check = None;
            let outcome = client.edit_board_text_in(document, &live_uuid, &edit, |before| {
                if caller_text {
                    text_check = Some("caller_supplied_text".to_string());
                    return Ok(());
                }
                let live_text = before
                    .state
                    .as_ref()
                    .map(|state| state.text.as_str())
                    .unwrap_or_default();
                match text_variable_check(&saved_board, &live_uuid, live_text) {
                    Ok(check) => {
                        text_check = Some(check);
                        Ok(())
                    }
                    Err(reason) => Err(TextVariableRefusal {
                        uuid: live_uuid.clone(),
                        reason,
                    }
                    .into()),
                }
            });
            outcome.map(|outcome| Ok((outcome, text_check)))
        },
    )
    .await?
    {
        Ok(Ok(Ok(outcome))) => outcome,
        Ok(Err(error)) => return Ok(live_error_result(error, "edit_board_text")),
        Ok(Ok(Err(result))) | Err(result) => return Ok(result),
    };
    let (outcome, text_check) = outcome;
    let mut extra = Map::new();
    extra.insert("uuid".into(), json!(uuid));
    extra.insert("text_check".into(), json!(text_check));
    if mirror_auto && let Some(report) = mirror_auto_report(&outcome, |text| text.state.as_ref()) {
        extra.insert("mirror".into(), report);
    }
    Ok(edit_outcome_result(
        outcome,
        "edit_board_text",
        &board,
        board_text_json,
        extra,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::error::extract_error_kind;

    fn invalid_field(result: &CallToolResult) -> String {
        assert!(result.is_error, "expected a refusal");
        assert_eq!(
            extract_error_kind(result).as_deref(),
            Some("invalid_argument")
        );
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let body: Value = serde_json::from_str(text).unwrap();
        body["error"]["field"].as_str().unwrap().to_string()
    }

    #[test]
    fn a_position_needs_both_coordinates() {
        let refused = parse_text_edit(&json!({ "x": 1.0 }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "y");
        let refused = parse_text_edit(&json!({ "y": 1.0 }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "x");
    }

    #[test]
    fn an_edit_must_name_a_property() {
        let refused =
            parse_text_edit(&json!({ "board": "b", "reference": "R1" }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "edit");
    }

    #[test]
    fn sizes_and_thickness_must_be_positive() {
        for (key, value) in [
            ("size_x", -1.0),
            ("size_y", 0.0),
            ("thickness", -0.1),
            ("size_x", 251.0),
        ] {
            let refused = parse_text_edit(&one(key, json!(value)), true, false).unwrap_err();
            assert_eq!(invalid_field(&refused), key, "{key}={value}");
        }
        let refused = parse_text_edit(&json!({ "size_x": 1e-9 }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "size_x");
    }

    #[test]
    fn malformed_present_values_are_refused_not_ignored() {
        let refused = parse_text_edit(&json!({ "rotation": "90" }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "rotation");
        let refused = parse_text_edit(&json!({ "visible": "no" }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "visible");
        let refused = parse_text_edit(&json!({ "layer": "Nope.Layer" }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "layer");
        let refused = parse_text_edit(&json!({ "x": 1e9, "y": 0.0 }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "x");
    }

    #[test]
    fn each_tool_accepts_only_its_own_properties() {
        let refused = parse_text_edit(&json!({ "visible": false }), false, true).unwrap_err();
        assert_eq!(invalid_field(&refused), "visible");
        let refused = parse_text_edit(&json!({ "text": "R1" }), true, false).unwrap_err();
        assert_eq!(invalid_field(&refused), "text");
        let refused = parse_text_edit(&json!({ "text": "" }), false, true).unwrap_err();
        assert_eq!(invalid_field(&refused), "text");
    }

    #[test]
    fn millimetres_round_to_the_nearest_nanometre() {
        let edit = parse_text_edit(
            &json!({ "x": 1.2, "y": -0.3, "size_x": 1.2, "size_y": 1.3, "thickness": 0.15, "rotation": -90 }),
            true,
            false,
        )
        .unwrap();
        assert_eq!(edit.position_nm, Some((1_200_000, -300_000)));
        assert_eq!(edit.size_x_nm, Some(1_200_000));
        assert_eq!(edit.size_y_nm, Some(1_300_000));
        assert_eq!(edit.stroke_width_nm, Some(150_000));
        assert_eq!(edit.angle_degrees, Some(-90.0));
    }

    #[test]
    fn field_selection_defaults_to_the_reference() {
        assert_eq!(
            parse_field_slot(&json!({})).unwrap(),
            IpcFootprintFieldSlot::Reference
        );
        assert_eq!(
            parse_field_slot(&json!({ "field": "value" })).unwrap(),
            IpcFootprintFieldSlot::Value
        );
        assert_eq!(
            invalid_field(&parse_field_slot(&json!({ "field": "datasheet" })).unwrap_err()),
            "field"
        );
    }

    fn board_text_item(x_nm: i64, font_name: &str) -> IpcBoardTextItem {
        IpcBoardTextItem {
            kiid: "rev-text".to_string(),
            state: Some(IpcTextState {
                text: "Rev ${REVISION}".to_string(),
                x_nm,
                y_nm: 30_000_000,
                angle_degrees: 0.0,
                size_x_nm: 1_200_000,
                size_y_nm: 1_300_000,
                stroke_width_nm: 150_000,
                layer: "F.SilkS".to_string(),
                font_name: font_name.to_string(),
                horizontal_alignment: "left".to_string(),
                vertical_alignment: "bottom".to_string(),
                italic: false,
                bold: false,
                underlined: false,
                mirrored: false,
                multiline: false,
                keep_upright: true,
                line_spacing: 1.0,
                knockout: false,
                locked: false,
            }),
            unreadable_reason: None,
            bounding_box: None,
        }
    }

    #[test]
    fn outcomes_render_readback_evidence_and_uncertainty_is_an_error() {
        let board = Path::new("board.kicad_pcb");
        let applied = edit_outcome_result(
            IpcTextEditOutcome::Applied {
                before: board_text_item(20_000_000, "Osifont"),
                after: board_text_item(25_000_000, "Osifont"),
            },
            "edit_board_text",
            board,
            board_text_json,
            Map::new(),
        );
        assert!(!applied.is_error);
        let crate::mcp::protocol::ToolContent::Text { text } = &applied.content[0] else {
            panic!("expected text");
        };
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["status"], "applied");
        assert_eq!(body["changed"], json!(["x_mm"]));
        assert_eq!(body["after"]["x_mm"], 25.0);
        assert_eq!(body["after"]["size_y_mm"], 1.3);
        assert_eq!(body["after"]["font_name"], "Osifont");

        let uncertain = edit_outcome_result(
            IpcTextEditOutcome::Uncertain {
                before: board_text_item(20_000_000, "Osifont"),
                expected: board_text_item(25_000_000, "Osifont"),
                observed: Some(board_text_item(25_000_000, "")),
                mismatches: vec!["text.font_name: expected \"Osifont\", observed \"\"".into()],
                reason: "KiCad accepted the update".into(),
            },
            "edit_board_text",
            board,
            board_text_json,
            Map::new(),
        );
        assert!(uncertain.is_error);
        assert_eq!(
            extract_error_kind(&uncertain).as_deref(),
            Some("mutation_outcome_uncertain")
        );
    }

    #[test]
    fn variable_tokens_find_variables_and_expressions() {
        assert_eq!(
            variable_tokens("Rev ${REVISION} @{1+1} $ {x} ${OPEN"),
            BTreeSet::from(["${REVISION}", "@{1+1}"])
        );
    }

    const BOARD: &str = r#"(kicad_pcb
	(version 20250114)
	(gr_text_box "boxed ${REVISION}"
		(uuid "box-1")
	)
	(gr_text "Rev ${REVISION}\nline two"
		(at 100 50 0)
		(layer "F.SilkS")
		(uuid "text-1")
	)
	(gr_text "PLAIN"
		(at 10 10 0)
		(layer "F.SilkS")
		(uuid "text-2")
	)
	(footprint "R"
		(fp_text user "${REFERENCE}" (at 0 0) (layer "F.Fab") (uuid "text-3"))
	)
)
"#;

    fn saved_board() -> tempfile::NamedTempFile {
        let file = tempfile::Builder::new()
            .suffix(".kicad_pcb")
            .tempfile()
            .unwrap();
        std::fs::write(file.path(), BOARD).unwrap();
        file
    }

    #[test]
    fn the_saved_raw_text_is_read_by_uuid_from_top_level_text_only() {
        let file = saved_board();
        assert_eq!(
            saved_board_text(file.path(), "text-1").unwrap().as_deref(),
            Some("Rev ${REVISION}\nline two")
        );
        assert_eq!(saved_board_text(file.path(), "box-1").unwrap(), None);
        assert_eq!(saved_board_text(file.path(), "text-3").unwrap(), None);
        assert_eq!(
            saved_board_text(&file.path().with_extension("absent"), "text-1").unwrap(),
            None
        );
    }

    #[test]
    fn a_live_text_missing_a_saved_variable_is_refused() {
        let file = saved_board();
        // What an expanded string would look like.
        let refusal = text_variable_check(file.path(), "text-1", "Rev C\nline two").unwrap_err();
        assert!(refusal.contains("${REVISION}"), "{refusal}");

        assert_eq!(
            text_variable_check(file.path(), "text-1", "Rev ${REVISION}\nline two").unwrap(),
            "matches_saved_file"
        );
        assert_eq!(
            text_variable_check(file.path(), "text-1", "Board ${REVISION}").unwrap(),
            "differs_from_saved_file_without_losing_variables"
        );
        assert_eq!(
            text_variable_check(file.path(), "text-2", "PLAIN v2").unwrap(),
            "differs_from_saved_file_without_losing_variables"
        );
        assert_eq!(
            text_variable_check(file.path(), "new-text", "anything").unwrap(),
            "not_in_saved_file"
        );
    }

    #[test]
    fn every_tool_is_live_only_and_requires_what_its_handler_reads() {
        let tools = tools();
        for (name, required) in [
            ("list_footprint_fields", vec!["board"]),
            ("edit_footprint_field", vec!["board", "reference"]),
            ("list_board_texts", vec!["board"]),
            ("edit_board_text", vec!["board", "uuid"]),
        ] {
            let def = tools
                .iter()
                .find(|tool| tool.name == name)
                .unwrap_or_else(|| panic!("{name} is not registered"));
            assert_eq!(def.board_access, BoardAccess::LiveOnly, "{name}");
            let got: Vec<&str> = def.input_schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(got, required, "{name}");
        }
    }

    #[test]
    fn edit_footprint_field_describes_the_unit_mapping_risk() {
        let tool = tools()
            .into_iter()
            .find(|tool| tool.name == "edit_footprint_field")
            .unwrap();
        assert!(
            tool.description
                .contains("drop symbol-unit mappings on KiCad 10.0–10.0.7")
        );
        assert!(tool.description.contains("Troubleshooting"));
    }

    fn test_context() -> std::sync::Arc<ToolContext> {
        std::sync::Arc::new(ToolContext::new(
            crate::tools::ServerConfig {
                // A dead endpoint inside the test's own temp dir: nothing
                // here can reach a real KiCad even if validation regressed.
                ipc_address: format!(
                    "ipc://{}",
                    std::env::temp_dir()
                        .join(format!("copperpour-pcb-text-{}.sock", std::process::id()))
                        .display()
                ),
                ..crate::tools::ServerConfig::default()
            },
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        ))
    }

    fn one(key: &str, value: Value) -> Value {
        let mut args = Map::new();
        args.insert(key.to_string(), value);
        Value::Object(args)
    }

    /// The schema gate and the handler refuse the same mistakes through the
    /// served `tools/call` path, each naming the field. `size_x` and `field`
    /// are caught by the compiled schema (bounds, enum), `visible` on board
    /// text by the closed record, and the position pair and empty edit by the
    /// handler — all before IPC, against a dead endpoint.
    #[tokio::test]
    async fn refusals_survive_the_served_dispatch_and_name_the_field() {
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: format!(
                "ipc://{}",
                std::env::temp_dir()
                    .join(format!(
                        "copperpour-pcb-text-served-{}.sock",
                        std::process::id()
                    ))
                    .display()
            ),
            auto_load_toolsets: true,
            eager_toolsets: true,
            ..crate::tools::ServerConfig::default()
        })
        .await
        .expect("handler builds");
        let board = "board.kicad_pcb";
        for (tool, arguments, field) in [
            (
                "edit_footprint_field",
                json!({ "board": board, "reference": "R1", "size_x": -1.0 }),
                "size_x",
            ),
            (
                "edit_footprint_field",
                json!({ "board": board, "reference": "R1", "field": "datasheet", "visible": false }),
                "field",
            ),
            (
                "edit_footprint_field",
                json!({ "board": board, "reference": "R1", "x": 3.0 }),
                "y",
            ),
            (
                "edit_board_text",
                json!({ "board": board, "uuid": "u", "visible": false }),
                "visible",
            ),
            (
                "edit_board_text",
                json!({ "board": board, "uuid": "u" }),
                "edit",
            ),
        ] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": tool, "arguments": arguments }
                }))
                .await
                .expect("request returns a response");
            let result = response.result.expect("successful JSON-RPC response");
            assert_eq!(result["isError"], true, "{tool} {arguments}");
            let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap())
                .expect("tool body is JSON");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
            assert_eq!(body["error"]["field"], field, "{tool}: {body}");
        }
    }

    // ─── Served dispatch against a KiCad double ──────────────────────────────

    use copperpour_ipc::proto::kiapi;
    use prost::Message;
    use std::sync::{Arc, Mutex};

    /// What the KiCad double holds, and how it treats an update. Shared with
    /// the `field_style` tests.
    #[derive(Default)]
    pub(super) struct Held {
        /// `GetItems` also lists a footprint that does not decode.
        unreadable_footprint: bool,
        pub(super) texts: Vec<kiapi::board::types::BoardText>,
        texts_before_commit: Vec<kiapi::board::types::BoardText>,
        groups: Vec<kiapi::board::types::Group>,
        pub(super) footprints: Vec<kiapi::board::types::FootprintInstance>,
        /// Accept an update but keep each text's mirror flag as it was: the
        /// KiCad behaviour #202 could not rule out.
        pub(super) keep_mirror_flag: bool,
        /// Accept a footprint update but shift the footprint 1 mm in x,
        /// leaving its fields where the update put them, so only the
        /// footprint's own pose shows the change.
        pub(super) move_footprint_on_update: bool,
        /// The same, but turn the footprint 90° instead of moving it.
        pub(super) rotate_footprint_on_update: bool,
        /// The same, but put the footprint on B.Cu instead of moving it.
        pub(super) flip_footprint_on_update: bool,
        /// Accept an update and store none of it.
        pub(super) ignore_updates: bool,
        /// Items received in `UpdateItems`, and commits begun.
        pub(super) updates: usize,
        pub(super) commits: usize,
        deletes: usize,
        /// The copper layer count `GetBoardEnabledLayers` reports; 0 means 2.
        pub(super) copper_layers: u32,
        /// `GetBoardEnabledLayers` requests received.
        pub(super) layer_queries: usize,
        busy: bool,
        busy_at: Option<&'static str>,
        /// Answer one command (for EndCommit, only publish) with this status
        /// instead of serving it, as a KiCad build without that command does.
        status_at: Option<(&'static str, kiapi::common::ApiStatusCode)>,
        busy_after_publish: bool,
        unverified_drop: bool,
        drops: usize,
    }

    fn held_text(
        kiid: &str,
        text: &str,
        layer: &str,
        mirrored: bool,
    ) -> kiapi::board::types::BoardText {
        let mut item = copperpour_ipc::builders::board_text_with_stroke_width(
            layer, text, 20.0, 30.0, 1.0, 0.15, 0.0, mirrored,
        );
        item.id = Some(kiapi::common::types::Kiid {
            value: kiid.to_string(),
        });
        item
    }

    pub(super) fn held_footprint(
        kiid: &str,
        reference: &str,
    ) -> kiapi::board::types::FootprintInstance {
        let field = |id, name: &str, suffix: &str, text: &str, layer: &str| {
            Some(kiapi::board::types::Field {
                id: Some(kiapi::board::types::FieldId { id }),
                name: name.to_string(),
                text: Some(held_text(&format!("{kiid}-{suffix}"), text, layer, false)),
                visible: true,
                custom_properties: vec![],
            })
        };
        kiapi::board::types::FootprintInstance {
            id: Some(kiapi::common::types::Kiid {
                value: kiid.to_string(),
            }),
            position: Some(copperpour_ipc::builders::vec2(20.0, 30.0)),
            orientation: Some(kiapi::common::types::Angle { value_degrees: 0.0 }),
            layer: kiapi::board::types::BoardLayer::BlFCu as i32,
            reference_field: field(1, "Reference", "ref", reference, "F.SilkS"),
            value_field: field(2, "Value", "val", "10k", "F.Fab"),
            definition: Some(Default::default()),
            ..Default::default()
        }
    }

    fn mirror_flag(text: &mut kiapi::board::types::BoardText) -> &mut bool {
        &mut text
            .text
            .as_mut()
            .unwrap()
            .attributes
            .as_mut()
            .unwrap()
            .mirrored
    }

    fn spawn_text_kicad(
        board: &Path,
        held: Arc<Mutex<Held>>,
    ) -> crate::test_support::MockIpcServer {
        use kiapi::common::commands;
        let asked = held.clone();
        let busy = move |command: &prost_types::Any| {
            let mut held = asked.lock().unwrap();
            held.deletes += usize::from(command.type_url.ends_with("DeleteItems"));
            if held.busy_at == Some("EndCommit") && !command.type_url.ends_with("EndCommit") {
                return None;
            }
            if let Some((name, status)) = held.status_at
                && command.type_url.ends_with(name)
                && (name != "EndCommit"
                    || commands::EndCommit::decode(command.value.as_slice())
                        .unwrap()
                        .action()
                        == commands::CommitAction::CmaCommit)
            {
                return Some(kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: status as i32,
                        error_message: "refused by the test double".to_string(),
                    }),
                    header: None,
                    message: None,
                });
            }
            if held.busy_at == Some("UpdateItems")
                && command.type_url.ends_with("EndCommit")
                && commands::EndCommit::decode(command.value.as_slice())
                    .unwrap()
                    .action()
                    == commands::CommitAction::CmaDrop
            {
                return None;
            }
            if held
                .busy_at
                .is_some_and(|name| command.type_url.ends_with(name))
            {
                held.busy = true;
            }
            held.busy.then(|| kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsBusy as i32,
                    error_message: "busy".to_string(),
                }),
                header: None,
                message: None,
            })
        };
        let respond = move |command: &prost_types::Any| {
            let mut held = held.lock().unwrap();
            let name = command.type_url.rsplit('.').next().unwrap();
            match name {
                "GetItems" => {
                    let request = commands::GetItems::decode(command.value.as_slice()).unwrap();
                    let mut items = Vec::new();
                    for kind in request.types {
                        if kind == kiapi::common::types::KiCadObjectType::KotPcbText as i32 {
                            items.extend(held.texts.iter().map(|text| {
                                copperpour_ipc::builders::pack_any(
                                    text,
                                    "kiapi.board.types.BoardText",
                                )
                            }));
                        } else if kind == kiapi::common::types::KiCadObjectType::KotPcbGroup as i32
                        {
                            items.extend(held.groups.iter().map(|group| {
                                copperpour_ipc::builders::pack_any(group, "kiapi.board.types.Group")
                            }));
                        } else if kind
                            == kiapi::common::types::KiCadObjectType::KotPcbFootprint as i32
                        {
                            items.extend(held.footprints.iter().map(|footprint| {
                                copperpour_ipc::builders::pack_any(
                                    footprint,
                                    "kiapi.board.types.FootprintInstance",
                                )
                            }));
                            if held.unreadable_footprint {
                                items.push(prost_types::Any {
                                    type_url: "type.googleapis.com/\
                                               kiapi.board.types.FootprintInstance"
                                        .to_string(),
                                    value: vec![0xff],
                                });
                            }
                        }
                    }
                    Some(copperpour_ipc::builders::pack_any(
                        &commands::GetItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            items,
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    ))
                }
                "BeginCommit" => {
                    held.commits += 1;
                    held.texts_before_commit = held.texts.clone();
                    Some(copperpour_ipc::builders::pack_any(
                        &commands::BeginCommitResponse {
                            id: Some(kiapi::common::types::Kiid {
                                value: "text-commit".to_string(),
                            }),
                        },
                        "kiapi.common.commands.BeginCommitResponse",
                    ))
                }
                "EndCommit" => {
                    let end = commands::EndCommit::decode(command.value.as_slice()).unwrap();
                    let dropped = end.action() == commands::CommitAction::CmaDrop;
                    held.drops += usize::from(dropped);
                    if dropped {
                        held.texts = std::mem::take(&mut held.texts_before_commit);
                    }
                    let reply_type = if dropped && held.unverified_drop {
                        "kiapi.common.commands.PingResponse"
                    } else {
                        "kiapi.common.commands.EndCommitResponse"
                    };
                    if held.busy_after_publish && end.action() == commands::CommitAction::CmaCommit
                    {
                        held.busy = true;
                    }
                    Some(copperpour_ipc::builders::pack_any(
                        &commands::EndCommitResponse {},
                        reply_type,
                    ))
                }
                "GetBoardEnabledLayers" => {
                    use kiapi::board::types::BoardLayer;
                    held.layer_queries += 1;
                    let copper = held.copper_layers.max(2);
                    let inner = [BoardLayer::BlIn1Cu, BoardLayer::BlIn2Cu];
                    let layers = std::iter::once(BoardLayer::BlFCu)
                        .chain(inner.into_iter().take(copper as usize - 2))
                        .chain([
                            BoardLayer::BlBCu,
                            BoardLayer::BlFSilkS,
                            BoardLayer::BlBSilkS,
                            BoardLayer::BlFFab,
                            BoardLayer::BlBFab,
                        ])
                        .map(|layer| layer as i32)
                        .collect();
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::board::commands::BoardEnabledLayersResponse {
                            copper_layer_count: copper,
                            layers,
                        },
                        "kiapi.board.commands.BoardEnabledLayersResponse",
                    ))
                }
                "UpdateItems" => {
                    let request = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                    held.updates += request.items.len();
                    let keep_mirror_flag = held.keep_mirror_flag;
                    let move_footprint = held.move_footprint_on_update;
                    let rotate_footprint = held.rotate_footprint_on_update;
                    let flip_footprint = held.flip_footprint_on_update;
                    let stored: &[prost_types::Any] = if held.ignore_updates {
                        &[]
                    } else {
                        &request.items
                    };
                    for item in stored {
                        if item.type_url.ends_with("BoardText") {
                            let mut updated =
                                kiapi::board::types::BoardText::decode(item.value.as_slice())
                                    .unwrap();
                            let slot = held
                                .texts
                                .iter_mut()
                                .find(|text| text.id == updated.id)
                                .expect("update names a held text");
                            if keep_mirror_flag {
                                *mirror_flag(&mut updated) = *mirror_flag(slot);
                            }
                            *slot = updated;
                        } else {
                            let mut updated = kiapi::board::types::FootprintInstance::decode(
                                item.value.as_slice(),
                            )
                            .unwrap();
                            let slot = held
                                .footprints
                                .iter_mut()
                                .find(|footprint| footprint.id == updated.id)
                                .expect("update names a held footprint");
                            if keep_mirror_flag {
                                let old = slot.reference_field.as_mut().unwrap();
                                let new = updated.reference_field.as_mut().unwrap();
                                *mirror_flag(new.text.as_mut().unwrap()) =
                                    *mirror_flag(old.text.as_mut().unwrap());
                            }
                            if move_footprint {
                                updated.position.as_mut().unwrap().x_nm += 1_000_000;
                            }
                            if rotate_footprint {
                                updated.orientation.as_mut().unwrap().value_degrees += 90.0;
                            }
                            if flip_footprint {
                                updated.layer = kiapi::board::types::BoardLayer::BlBCu as i32;
                            }
                            *slot = updated;
                        }
                    }
                    Some(copperpour_ipc::builders::pack_any(
                        &commands::UpdateItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            updated_items: request
                                .items
                                .iter()
                                .map(|_| commands::ItemUpdateResult {
                                    status: Some(commands::ItemStatus {
                                        code: commands::ItemStatusCode::IscOk as i32,
                                        error_message: String::new(),
                                    }),
                                    item: None,
                                })
                                .collect(),
                        },
                        "kiapi.common.commands.UpdateItemsResponse",
                    ))
                }
                _ => None,
            }
        };
        crate::tools::pcb_board::board_mock::spawn_kicad_holding_board_with_reply_override(
            board,
            Vec::new(),
            busy,
            respond,
        )
    }

    /// A served handler talking to a KiCad double that holds one board with
    /// one unmirrored text already on `B.SilkS` (the state #202 was filed
    /// from) and one resistor.
    pub(super) struct LiveScene {
        _dir: tempfile::TempDir,
        pub(super) board: std::path::PathBuf,
        pub(super) held: Arc<Mutex<Held>>,
        _kicad: crate::test_support::MockIpcServer,
        handler: crate::mcp::handler::McpHandler,
    }

    impl LiveScene {
        pub(super) async fn new(keep_mirror_flag: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("silk.kicad_pcb");
            std::fs::write(&board, "(kicad_pcb\n\t(version 20250114)\n)\n").unwrap();
            let held = Arc::new(Mutex::new(Held {
                texts: vec![held_text("title", "Copperpour rev A", "B.SilkS", false)],
                footprints: vec![held_footprint("fp-r1", "R1")],
                keep_mirror_flag,
                ..Default::default()
            }));
            let kicad = spawn_text_kicad(&board, held.clone());
            let handler = crate::test_handler(crate::tools::ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: kicad.address().to_string(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: true,
                eager_toolsets: false,
            })
            .await
            .expect("handler builds");
            Self {
                _dir: dir,
                board,
                held,
                _kicad: kicad,
                handler,
            }
        }

        /// `tools/call`, returning whether the result is an error and its
        /// JSON body.
        pub(super) async fn call(&self, tool: &str, mut arguments: Value) -> (bool, Value) {
            arguments["board"] = json!(self.board.to_string_lossy());
            let response = self
                .handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 202, "method": "tools/call",
                    "params": { "name": tool, "arguments": arguments }
                }))
                .await
                .expect("tools/call receives a response");
            let result = response.result.expect("tool errors are MCP results");
            let text = result["content"][0]["text"].as_str().expect("text content");
            let body = serde_json::from_str(text)
                .unwrap_or_else(|_| panic!("expected a JSON body, got {text}"));
            (result["isError"] == true, body)
        }
    }

    /// A text in a locked group stays locked in KiCad, so unlocking it is
    /// refused before any commit; other edits of it, and unlocking it once
    /// the group is unlocked, still work (#2182).
    #[tokio::test]
    async fn the_served_edit_board_text_refuses_to_unlock_in_a_locked_group() {
        use kiapi::common::types::{Kiid, LockedState};
        let scene = LiveScene::new(false).await;
        let kiid = |value: &str| Kiid {
            value: value.into(),
        };
        {
            let mut held = scene.held.lock().unwrap();
            held.texts[0].locked = LockedState::LsLocked as i32;
            held.groups = vec![kiapi::board::types::Group {
                id: Some(kiid("g1")),
                name: "TITLE".into(),
                items: vec![kiid("title")],
                locked: LockedState::LsLocked as i32,
                ..Default::default()
            }];
        }
        let unlock = json!({ "uuid": "title", "locked": false });
        let (is_error, body) = scene.call("edit_board_text", unlock.clone()).await;
        assert!(is_error, "{body}");
        assert_eq!(
            body["error"],
            json!({"kind": "plan_blocked", "operation": "edit_board_text", "reasons": [
                "group 'TITLE' (g1) is locked and holds title; unlock the group in KiCad first"
            ]})
        );
        assert_eq!(scene.held.lock().unwrap().commits, 0);

        let lock = json!({ "uuid": "title", "locked": true, "mirrored": true });
        let (is_error, body) = scene.call("edit_board_text", lock).await;
        assert!(!is_error, "{body}");

        scene.held.lock().unwrap().groups[0].locked = LockedState::LsUnlocked as i32;
        let (is_error, body) = scene.call("edit_board_text", unlock).await;
        assert!(!is_error, "{body}");
        assert_eq!(body["after"]["locked"], false);
    }

    /// The issue's case end to end: the title already sits on `B.SilkS`
    /// unmirrored, and one call sets the flag and nothing else.
    #[tokio::test]
    async fn the_served_edit_board_text_mirrors_a_back_side_text() {
        let scene = LiveScene::new(false).await;
        let (is_error, body) = scene
            .call(
                "edit_board_text",
                json!({ "uuid": "title", "mirrored": true }),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["status"], "applied");
        assert_eq!(body["changed"], json!(["mirrored"]));
        assert_eq!(body["before"]["mirrored"], false);
        assert_eq!(body["after"]["mirrored"], true);
        assert_eq!(body["after"]["layer"], "B.SilkS");
        assert_eq!(body["after"]["text"], "Copperpour rev A");

        let (is_error, listing) = scene.call("list_board_texts", json!({})).await;
        assert!(!is_error, "{listing}");
        assert_eq!(listing["texts"][0]["mirrored"], true);

        // Asking again changes nothing and sends nothing.
        let (is_error, body) = scene
            .call(
                "edit_board_text",
                json!({ "uuid": "title", "mirrored": true }),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["status"], "unchanged");
        assert_eq!(scene.held.lock().unwrap().updates, 1);
    }

    /// Busy before the edit is a refusal; busy readback after publish still
    /// leaves an uncertain, reported text edit (#1282).
    #[tokio::test]
    async fn a_busy_kicad_blocks_the_served_edit_board_text() {
        for command in ["GetOpenDocuments", "GetItems", "BeginCommit"] {
            let scene = LiveScene::new(false).await;
            scene.held.lock().unwrap().busy_at = Some(command);
            let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
            let (is_error, body) = scene
                .call(
                    "edit_board_text",
                    json!({ "uuid": "title", "mirrored": true }),
                )
                .await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
            assert_eq!(body["error"]["operation"], "edit_board_text");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .starts_with("KiCad is busy (AS_BUSY), so nothing was applied: "),
                "{body}"
            );
            assert_eq!(body["recovery"]["evidence"]["status"], "AS_BUSY");
            assert_eq!(body["recovery"]["mutation_outcome"], "none");
            assert_eq!(scene.held.lock().unwrap().updates, 0);
            assert!(reporter.captured().is_empty(), "{body}");
        }
        let scene = LiveScene::new(false).await;
        scene.held.lock().unwrap().busy_after_publish = true;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let (is_error, body) = scene
            .call(
                "edit_board_text",
                json!({ "uuid": "title", "mirrored": true }),
            )
            .await;
        assert!(is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert_eq!(body["error"]["operation"], "edit_board_text", "{body}");
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("AS_BUSY"),
            "{body}"
        );
        assert_eq!(scene.held.lock().unwrap().updates, 1);
        assert_eq!(reporter.captured().len(), 1, "{body}");
    }

    #[tokio::test]
    async fn a_busy_kicad_blocks_served_field_edits_at_binding_and_read() {
        for (tool, args) in [
            (
                "edit_footprint_field",
                json!({"reference": "R1", "visible": false}),
            ),
            ("set_footprint_field_style", json!({"visible": false})),
        ] {
            for command in ["GetOpenDocuments", "GetItems"] {
                let scene = LiveScene::new(false).await;
                scene.held.lock().unwrap().busy_at = Some(command);
                let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
                let (is_error, body) = scene.call(tool, args.clone()).await;
                assert!(is_error, "{tool} {command}: {body}");
                assert_eq!(
                    body["error"]["kind"], "plan_blocked",
                    "{tool} {command}: {body}"
                );
                assert_eq!(body["error"]["operation"], tool);
                assert!(
                    body["message"].as_str().unwrap().contains("AS_BUSY"),
                    "{body}"
                );
                assert_eq!(body["recovery"]["mutation_outcome"], "none");
                assert_eq!(scene.held.lock().unwrap().updates, 0);
                assert!(reporter.captured().is_empty(), "{body}");
            }
        }
    }

    #[tokio::test]
    async fn served_text_lists_distinguish_busy_binding_from_busy_read() {
        for tool in ["list_footprint_fields", "list_board_texts"] {
            for (command, kind, message, outcome) in [
                (
                    "GetOpenDocuments",
                    "editor_unavailable",
                    "Could not identify the requested live board",
                    "unknown",
                ),
                (
                    "GetItems",
                    "plan_blocked",
                    "KiCad is busy (AS_BUSY), so nothing was applied",
                    "none",
                ),
            ] {
                let scene = LiveScene::new(false).await;
                scene.held.lock().unwrap().busy_at = Some(command);
                let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
                let (is_error, body) = scene.call(tool, json!({})).await;
                assert!(is_error, "{tool} {command}: {body}");
                assert_eq!(body["error"]["kind"], kind, "{tool} {command}: {body}");
                if command == "GetItems" {
                    assert_eq!(body["error"]["operation"], tool, "{body}");
                } else {
                    assert_eq!(body["error"]["editor"], "pcb", "{body}");
                }
                assert!(
                    body["message"].as_str().unwrap().starts_with(message),
                    "{body}"
                );
                assert_eq!(body["recovery"]["evidence"]["status"], "AS_BUSY");
                assert_eq!(body["recovery"]["mutation_outcome"], outcome);
                assert_eq!(scene.held.lock().unwrap().updates, 0);
                assert!(reporter.captured().is_empty(), "{body}");
            }
        }
    }

    #[tokio::test]
    async fn staged_footprint_reads_cannot_confirm_unchanged_edits() {
        use copperpour_ipc::builders::pack_any;
        let scene = LiveScene::new(false).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        {
            let mut held = scene.held.lock().unwrap();
            let fp = &mut held.footprints[0];
            let mut field = fp.value_field.clone().unwrap();
            field.name = "Rating".into();
            field.id = None;
            let pad = kiapi::board::types::Pad {
                number: "1".into(),
                ..Default::default()
            };
            fp.definition.as_mut().unwrap().items = vec![
                pack_any(&field, "kiapi.board.types.Field"),
                pack_any(&pad, "kiapi.board.types.Pad"),
            ];
            held.busy_at = Some("EndCommit");
        }
        crate::tools::pcb_routing_items::tests::leave_busy_drop(&scene._kicad, &scene.board);
        for (tool, args) in [
            ("edit_component", json!({"reference":"R1","value":"10k"})),
            (
                "edit_footprint_field",
                json!({"reference":"R1","visible":true}),
            ),
            ("set_footprint_field_style", json!({"visible":true})),
            (
                "set_footprint_field",
                json!({"reference":"R1","name":"Rating","value":"10k"}),
            ),
            (
                "set_pad_net",
                json!({"reference":"R1","pad_number":"1","net_name":""}),
            ),
        ] {
            let (failed, result) = scene.call(tool, args).await;
            assert!(failed, "{tool}: {result}");
            assert!(
                result["message"]
                    .as_str()
                    .unwrap()
                    .contains("staged changes")
            );
            assert_eq!(
                result["error"]["kind"], "ipc_outcome_unknown",
                "{tool}: {result}"
            );
            assert_eq!(result["recovery"]["retry_safe"], false);
        }
        let held = scene.held.lock().unwrap();
        assert_eq!((held.commits, held.updates, held.drops), (1, 0, 0));
        assert!(reporter.captured().is_empty());
    }

    #[tokio::test]
    async fn a_staged_layer_change_cannot_hide_text_from_delete_graphics() {
        let scene = LiveScene::new(false).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let filter =
            |layer, dry_run| json!({"layer": layer, "types": ["text"], "dry_run": dry_run});
        let (failed, empty) = scene
            .call("delete_graphics", filter("F.SilkS", false))
            .await;
        assert!(!failed && empty["deleted"] == 0, "{empty}");

        scene.held.lock().unwrap().busy_at = Some("EndCommit");
        let (failed, edit) = scene
            .call(
                "edit_board_text",
                json!({"uuid": "title", "layer": "F.SilkS"}),
            )
            .await;
        assert!(
            failed && edit["error"]["kind"] == "ipc_outcome_unknown",
            "{edit}"
        );
        {
            let mut held = scene.held.lock().unwrap();
            held.busy_at = None;
            held.busy = false;
        }
        let (failed, preview) = scene.call("delete_graphics", filter("F.SilkS", true)).await;
        assert!(
            !failed && preview["graphics"][0]["uuid"] == "title",
            "{preview}"
        );
        let (failed, body) = scene
            .call("delete_graphics", filter("B.SilkS", false))
            .await;
        assert!(failed, "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("staged changes from commit text-commit"),
            "{body}"
        );
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown");
        assert_eq!(body["error"]["retry_safe"], false);
        assert_eq!(body["recovery"]["retry_safe"], false);

        let client = copperpour_ipc::KiCadIpcClient::new(scene._kicad.address());
        client.find_open_board(&scene.board).unwrap();
        client.run_commit("cleanup", |_| Ok(())).unwrap();
        let (failed, restored) = scene.call("delete_graphics", filter("B.SilkS", true)).await;
        assert!(
            !failed && restored["graphics"][0]["uuid"] == "title",
            "{restored}"
        );
        let held = scene.held.lock().unwrap();
        assert_eq!((held.drops, held.deletes), (1, 0));
        assert!(reporter.captured().is_empty());
    }

    #[tokio::test]
    async fn a_second_text_edit_cannot_republish_a_dropped_mirror_flag() {
        let scene = LiveScene::new(false).await;
        let saved = std::fs::read(&scene.board).unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        scene.held.lock().unwrap().busy_at = Some("EndCommit");
        let (failed, first) = scene
            .call("edit_board_text", json!({"uuid":"title","mirrored":true}))
            .await;
        {
            let mut held = scene.held.lock().unwrap();
            assert!(*mirror_flag(&mut held.texts[0]));
            held.busy_at = None;
            held.busy = false;
        }
        let (refused, repeated) = scene
            .call("edit_board_text", json!({"uuid":"title","mirrored":true}))
            .await;
        assert!(refused, "{repeated}");
        let (blocked, second) = scene
            .call("edit_board_text", json!({"uuid":"title","bold":true}))
            .await;
        assert!(failed && blocked, "{first} {second}");
        for (result, diagnostic) in [
            (&first, "rollback also failed"),
            (&repeated, "staged changes from commit text-commit"),
            (&second, "staged changes from commit text-commit"),
        ] {
            assert_eq!(result["error"]["kind"], "ipc_outcome_unknown", "{result}");
            assert!(
                result["message"].as_str().unwrap().contains(diagnostic),
                "{result}"
            );
            assert_eq!(result["recovery"]["retry_safe"], false);
        }
        let mut held = scene.held.lock().unwrap();
        assert!(!*mirror_flag(&mut held.texts[0]));
        assert_eq!((held.commits, held.updates, held.drops), (1, 1, 1));
        assert!(reporter.captured().is_empty());
        assert_eq!(std::fs::read(&scene.board).unwrap(), saved);
    }

    #[tokio::test]
    async fn staged_read_without_busy_drop_cannot_confirm_unchanged_text() {
        let scene = LiveScene::new(false).await;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        {
            let mut held = scene.held.lock().unwrap();
            held.status_at = Some(("EndCommit", kiapi::common::ApiStatusCode::AsBusy));
            held.unverified_drop = true;
        }
        let (failed, first) = scene
            .call(
                "edit_board_text",
                json!({"uuid": "title", "mirrored": true}),
            )
            .await;
        assert!(failed, "{first}");
        assert_eq!(first["error"]["kind"], "ipc_outcome_unknown", "{first}");
        {
            let mut held = scene.held.lock().unwrap();
            held.status_at = None;
            held.unverified_drop = false;
            // KiCad still exposes the staged mirror change after the unverified drop.
            *mirror_flag(&mut held.texts[0]) = true;
        }
        let reports_before = reporter.captured().len();
        let (refused, repeated) = scene
            .call(
                "edit_board_text",
                json!({"uuid": "title", "mirrored": true}),
            )
            .await;
        assert!(refused, "{repeated}");
        assert_eq!(
            repeated["error"]["kind"], "ipc_outcome_unknown",
            "{repeated}"
        );
        assert!(
            repeated["message"]
                .as_str()
                .unwrap()
                .contains("staged changes"),
            "{repeated}"
        );
        assert_eq!(repeated["recovery"]["retry_safe"], false);
        assert_eq!(reporter.captured().len(), reports_before);
    }

    /// Only publish is busy. The readback sees the old text, but cannot prove
    /// that KiCad acknowledged the drop.
    #[tokio::test]
    async fn a_busy_publish_blocks_the_served_text_edit_only_with_a_confirmed_drop() {
        for unverified_drop in [false, true] {
            let scene = LiveScene::new(false).await;
            let saved = std::fs::read(&scene.board).unwrap();
            let before = {
                let mut held = scene.held.lock().unwrap();
                held.status_at = Some(("EndCommit", kiapi::common::ApiStatusCode::AsBusy));
                held.unverified_drop = unverified_drop;
                held.texts.clone()
            };
            let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
            let (is_error, body) = scene
                .call(
                    "edit_board_text",
                    json!({"uuid": "title", "mirrored": true}),
                )
                .await;
            assert!(is_error, "{body}");
            let message = body["message"].as_str().unwrap();
            if unverified_drop {
                assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
                assert!(message.contains("AS_BUSY"), "{body}");
                assert!(
                    !message.contains("KiCad rejected the board text edit"),
                    "{body}"
                );
                assert!(
                    message.contains("drop reply did not carry an EndCommitResponse"),
                    "{body}"
                );
                assert_eq!(body["recovery"]["mutation_outcome"], "unknown", "{body}");
            } else {
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert!(
                    message.starts_with("KiCad is busy (AS_BUSY), so nothing was applied"),
                    "{body}"
                );
                assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
            }
            assert_eq!(body["recovery"]["retry_safe"], !unverified_drop, "{body}");
            assert!(reporter.captured().is_empty(), "{body}");
            assert_eq!(std::fs::read(&scene.board).unwrap(), saved);
            let held = scene.held.lock().unwrap();
            assert_eq!((held.commits, held.updates, held.drops), (1, 1, 1));
            assert_eq!(held.texts, before);
        }
    }

    #[tokio::test]
    async fn served_field_edit_busy_with_unverified_drop_stays_reported() {
        for unverified_drop in [false, true] {
            let scene = LiveScene::new(false).await;
            {
                let mut held = scene.held.lock().unwrap();
                held.busy_at = Some("UpdateItems");
                held.unverified_drop = unverified_drop;
            }
            let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
            let (is_error, body) = scene
                .call(
                    "edit_footprint_field",
                    json!({"reference": "R1", "visible": false}),
                )
                .await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["operation"], "edit_footprint_field", "{body}");
            let message = body["message"].as_str().unwrap();
            if unverified_drop {
                assert_eq!(
                    body["error"]["kind"], "mutation_outcome_uncertain",
                    "{body}"
                );
                assert!(
                    message.contains("drop reply did not carry an EndCommitResponse"),
                    "{body}"
                );
                assert!(message.contains("Inspect before retrying"), "{body}");
                assert_eq!(reporter.captured().len(), 1, "{body}");
            } else {
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert!(
                    message.starts_with("KiCad is busy (AS_BUSY), so nothing was applied"),
                    "{body}"
                );
                assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
                assert!(reporter.captured().is_empty(), "{body}");
            }
            let held = scene.held.lock().unwrap();
            assert_eq!(held.drops, 1, "{body}");
            assert_eq!(held.updates, 0, "{body}");
        }
    }

    /// A footprint with an empty reference does not stop the field tools from
    /// reaching another one, and an empty `reference` does not name it (#1881).
    #[tokio::test]
    async fn an_unreferenced_footprint_does_not_block_the_field_tools() {
        let scene = LiveScene::new(false).await;
        let unreferenced = held_footprint("fp-logo", "");
        scene
            .held
            .lock()
            .unwrap()
            .footprints
            .insert(0, unreferenced.clone());

        let (is_error, body) = scene
            .call("list_footprint_fields", json!({"reference": "R1"}))
            .await;
        assert!(!is_error, "{body}");
        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({"reference": "R1", "visible": false}),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["status"], "applied", "{body}");

        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({"reference": "", "visible": false}),
            )
            .await;
        assert!(is_error, "{body}");
        let held = scene.held.lock().unwrap();
        assert_eq!(held.updates, 1, "{body}");
        assert_eq!(held.footprints[0], unreferenced);
    }

    /// Copperpour's own preflight refusals — a footprint inventory it cannot
    /// read, a footprint with no KIID to read back by — are expected
    /// refusals: `plan_blocked` naming the tool, nothing applied, no report
    /// (#1566). They reached the caller as a reported `handler_error`.
    #[tokio::test]
    async fn a_preflight_refusal_is_plan_blocked_through_the_served_dispatch() {
        for (tool, args) in [
            ("list_footprint_fields", json!({"reference": "R1"})),
            (
                "edit_footprint_field",
                json!({"reference": "R1", "visible": false}),
            ),
        ] {
            let scene = LiveScene::new(false).await;
            scene.held.lock().unwrap().unreadable_footprint = true;
            let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
            let (is_error, body) = scene.call(tool, args.clone()).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(body["error"]["kind"], "plan_blocked", "{tool}: {body}");
            assert_eq!(body["error"]["operation"], tool, "{body}");
            assert!(
                body["error"]["reasons"][0]
                    .as_str()
                    .unwrap()
                    .contains("Cannot read footprint inventory"),
                "{body}"
            );
            assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
            assert_eq!(scene.held.lock().unwrap().updates, 0, "{body}");
            assert!(reporter.captured().is_empty(), "{body}");
        }

        // A footprint KiCad sent without a KIID cannot be read back after an
        // edit, so the edit is refused before anything is sent (#1566).
        let scene = LiveScene::new(false).await;
        scene.held.lock().unwrap().footprints[0].id = None;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({"reference": "R1", "visible": false}),
            )
            .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(body["error"]["operation"], "edit_footprint_field", "{body}");
        assert!(
            body["error"]["reasons"][0]
                .as_str()
                .unwrap()
                .contains("has no KIID"),
            "{body}"
        );
        assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
        assert_eq!(scene.held.lock().unwrap().updates, 0, "{body}");
        assert!(reporter.captured().is_empty(), "{body}");
    }

    /// KiCad answering `AS_UNHANDLED` says this build does not provide the
    /// command: an expected capability refusal, not a bug to report (#1566).
    #[tokio::test]
    async fn an_unhandled_command_is_unsupported_capability_through_the_served_dispatch() {
        use kiapi::common::ApiStatusCode;
        for status in [ApiStatusCode::AsUnhandled, ApiStatusCode::AsUnimplemented] {
            for (tool, args, command) in [
                ("list_footprint_fields", json!({}), "GetItems"),
                ("list_board_texts", json!({}), "GetItems"),
                (
                    "edit_footprint_field",
                    json!({"reference": "R1", "visible": false}),
                    "GetItems",
                ),
                (
                    "edit_footprint_field",
                    json!({"reference": "R1", "visible": false}),
                    "UpdateItems",
                ),
                (
                    "edit_board_text",
                    json!({"uuid": "title", "mirrored": true}),
                    "GetItems",
                ),
                (
                    "edit_board_text",
                    json!({"uuid": "title", "mirrored": true}),
                    "UpdateItems",
                ),
                (
                    "set_footprint_field_style",
                    json!({"thickness": 0.2}),
                    "GetItems",
                ),
                (
                    "set_footprint_field_style",
                    json!({"thickness": 0.2}),
                    "UpdateItems",
                ),
                (
                    "set_footprint_field_style",
                    json!({"visible": false}),
                    "UpdateItems",
                ),
            ] {
                let scene = LiveScene::new(false).await;
                scene.held.lock().unwrap().status_at = Some((command, status));
                let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
                let (is_error, body) = scene.call(tool, args.clone()).await;
                assert!(is_error, "{tool} at {command}: {body}");
                assert_eq!(
                    body["error"]["kind"], "unsupported_capability",
                    "{tool} at {command}: {body}"
                );
                assert_eq!(body["error"]["capability"], tool, "{body}");
                assert!(body["error"]["kicad_version"].is_null(), "{body}");
                let message = body["message"].as_str().unwrap();
                assert!(message.contains(status.as_str_name()), "{body}");
                assert!(message.contains("Nothing was applied"), "{body}");
                assert_eq!(scene.held.lock().unwrap().updates, 0, "{body}");
                assert!(reporter.captured().is_empty(), "{body}");
            }
        }
    }

    /// A field KiCad sent without the text needed to describe it cannot be
    /// edited, and none was attempted: a `stale_target` refusal like a
    /// missing field, not a reported `handler_error` (#1566).
    #[tokio::test]
    async fn an_unreadable_field_is_a_stale_target_refusal_through_the_served_dispatch() {
        let scene = LiveScene::new(false).await;
        scene.held.lock().unwrap().footprints[0]
            .value_field
            .as_mut()
            .unwrap()
            .text = None;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({"reference": "R1", "field": "value", "visible": false}),
            )
            .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "stale_target", "{body}");
        assert_eq!(body["error"]["target"], "the value field of 'R1'", "{body}");
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("KiCad sent no text for this field"),
            "{body}"
        );
        assert_eq!(scene.held.lock().unwrap().updates, 0, "{body}");
        assert!(reporter.captured().is_empty(), "{body}");

        // The board-text sibling refuses the same way through the shared mapping.
        let scene = LiveScene::new(false).await;
        scene.held.lock().unwrap().texts[0].text = None;
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let (is_error, body) = scene
            .call(
                "edit_board_text",
                json!({"uuid": "title", "mirrored": true}),
            )
            .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "stale_target", "{body}");
        assert_eq!(body["error"]["target"], "board text 'title'", "{body}");
        assert_eq!(scene.held.lock().unwrap().updates, 0, "{body}");
        assert!(reporter.captured().is_empty(), "{body}");

        // The batch sibling refuses a named unreadable field the same way,
        // and a named footprint KiCad sent without a KIID likewise (#1566).
        for (alter, target, reason) in [
            (
                "unreadable",
                "the value field of 'R1'",
                "KiCad sent no text for this field",
            ),
            ("no kiid", "footprint 'R1'", "KiCad sent no KIID for it"),
        ] {
            let scene = LiveScene::new(false).await;
            {
                let mut held = scene.held.lock().unwrap();
                if alter == "unreadable" {
                    held.footprints[0].value_field.as_mut().unwrap().text = None;
                } else {
                    held.footprints[0].id = None;
                }
            }
            let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
            let (is_error, body) = scene
                .call(
                    "set_footprint_field_style",
                    json!({"references": ["R1"], "fields": ["value"], "thickness": 0.2}),
                )
                .await;
            assert!(is_error, "{alter}: {body}");
            assert_eq!(body["error"]["kind"], "stale_target", "{alter}: {body}");
            assert_eq!(body["error"]["target"], target, "{alter}: {body}");
            assert!(
                body["error"]["reason"].as_str().unwrap().contains(reason),
                "{body}"
            );
            assert_eq!(scene.held.lock().unwrap().updates, 0, "{body}");
            assert!(reporter.captured().is_empty(), "{body}");
        }
    }

    /// Every preflight cause maps to its kind in `preflight_live_result`
    /// (#1566): the served tests reach `CheckIncomplete`; the other causes
    /// have no producer in the text paths today, so the mapping is pinned
    /// here directly instead of rotting untested.
    #[test]
    fn every_preflight_cause_maps_to_its_kind() {
        use copperpour_ipc::{PreflightCause, PreflightRefusal};
        let cases: Vec<(PreflightRefusal, Value)> = vec![
            (
                PreflightRefusal::check_failed("inventory unreadable"),
                json!({"kind": "plan_blocked", "operation": "edit_footprint_field",
                       "reasons": ["inventory unreadable"]}),
            ),
            (
                PreflightRefusal::new(
                    PreflightCause::MissingReferences {
                        references: vec!["R1".to_string(), "R2".to_string()],
                    },
                    "gone",
                ),
                json!({"kind": "stale_target", "target": "R1, R2"}),
            ),
            (
                PreflightRefusal::new(
                    PreflightCause::DuplicateReference {
                        reference: "R1".to_string(),
                    },
                    "twice",
                ),
                json!({"kind": "ambiguous_target", "target": "R1",
                       "candidates": ["match 0", "match 1"]}),
            ),
            (
                PreflightRefusal::new(
                    PreflightCause::Rotation {
                        reference: "R1".to_string(),
                    },
                    "cannot rotate",
                ),
                json!({"kind": "invalid_argument", "field": "rotation",
                       "reason": "cannot rotate"}),
            ),
            (
                PreflightRefusal::new(
                    PreflightCause::UnsupportedItem {
                        reference: "R1".to_string(),
                        item_type: "zone".to_string(),
                    },
                    "carries a zone",
                ),
                json!({"kind": "unsupported_capability",
                       "capability": "edit_footprint_field", "kicad_version": null}),
            ),
        ];
        for (refusal, expected) in cases {
            let result = preflight_live_result("edit_footprint_field", &refusal);
            let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
                panic!("expected text content");
            };
            let body: Value = serde_json::from_str(text).unwrap();
            for (key, value) in expected.as_object().unwrap() {
                assert_eq!(body["error"][key], *value, "{body}");
            }
            assert_eq!(body["recovery"]["mutation_outcome"], "none", "{body}");
        }
    }

    /// A KiCad rejection of a well-formed read is unexpected and stays a
    /// reported `handler_error`, as `query_traces` keeps it (#1566): typing
    /// it would hide a possible Copperpour or KiCad bug.
    #[tokio::test]
    async fn an_unexpected_bad_request_stays_a_reported_handler_error() {
        use kiapi::common::ApiStatusCode;
        let scene = LiveScene::new(false).await;
        scene.held.lock().unwrap().status_at = Some(("GetItems", ApiStatusCode::AsBadRequest));
        let reporter = crate::test_support::RecordingCaptureSink::install(&scene.handler);
        let (is_error, body) = scene.call("list_footprint_fields", json!({})).await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(
            body["recovery"]["evidence"]["status"], "AS_BAD_REQUEST",
            "{body}"
        );
        assert_eq!(reporter.captured().len(), 1, "{body}");
    }

    #[tokio::test]
    async fn the_served_edits_set_every_style_property_and_report_it_from_readback() {
        let scene = LiveScene::new(false).await;
        let style = json!({
            "mirrored": true, "horizontal_alignment": "left", "vertical_alignment": "top",
            "bold": true, "italic": true, "keep_upright": true, "knockout": true,
            "locked": true, "font": "Arial"
        });
        let expected_changed = BTreeSet::from([
            "bold",
            "font_name",
            "horizontal_alignment",
            "italic",
            "keep_upright",
            "knockout",
            "locked",
            "mirrored",
            "vertical_alignment",
        ]);
        for (tool, target) in [
            ("edit_board_text", json!({ "uuid": "title" })),
            ("edit_footprint_field", json!({ "reference": "R1" })),
        ] {
            let mut arguments = style.clone();
            for (key, value) in target.as_object().unwrap() {
                arguments[key] = value.clone();
            }
            let (is_error, body) = scene.call(tool, arguments).await;
            assert!(!is_error, "{tool}: {body}");
            assert_eq!(body["status"], "applied", "{tool}");
            let changed: BTreeSet<&str> = body["changed"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(changed, expected_changed, "{tool}");
            let after = &body["after"];
            assert_eq!(after["font_name"], "Arial", "{tool}");
            assert_eq!(after["horizontal_alignment"], "left", "{tool}");
            assert_eq!(after["vertical_alignment"], "top", "{tool}");
            // What the edit did not name is what KiCad held.
            assert_eq!(after["x_mm"], 20.0, "{tool}");
            assert_eq!(after["size_x_mm"], 1.0, "{tool}");
            assert_eq!(after["thickness_mm"], 0.15, "{tool}");
        }
        // The value field of the edited footprint was sent back untouched.
        let held = scene.held.lock().unwrap();
        assert_eq!(
            held.footprints[0].value_field,
            held_footprint("fp-r1", "R1").value_field
        );
    }

    /// A KiCad that accepts the update and keeps the old flag must produce an
    /// error naming the property, not `applied`.
    #[tokio::test]
    async fn a_kicad_that_ignores_mirrored_is_an_error_through_the_served_dispatch() {
        let scene = LiveScene::new(true).await;
        for (tool, arguments, mismatch) in [
            (
                "edit_board_text",
                json!({ "uuid": "title", "mirrored": true }),
                "text.mirrored: expected true, observed false",
            ),
            (
                "edit_footprint_field",
                json!({ "reference": "R1", "mirrored": true, "layer": "B.SilkS" }),
                "reference.mirrored: expected true, observed false",
            ),
        ] {
            let (is_error, body) = scene.call(tool, arguments).await;
            assert!(is_error, "{tool}: {body}");
            assert_eq!(
                body["error"]["kind"], "mutation_outcome_uncertain",
                "{tool}: {body}"
            );
            assert!(
                body["error"]["reason"].as_str().unwrap().contains(mismatch),
                "{tool}: {body}"
            );
        }
    }

    /// A KiCad that takes a field edit but moves the footprint under it. The
    /// field reads back exactly as asked, so only the comparison of the
    /// footprint's own pose can tell, and the result must be an error naming
    /// `footprint.position`, not `applied`.
    #[tokio::test]
    async fn a_kicad_that_moves_the_footprint_is_an_error_through_the_served_dispatch() {
        let scene = LiveScene::new(false).await;
        scene.held.lock().unwrap().move_footprint_on_update = true;
        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({ "reference": "R1", "bold": true }),
            )
            .await;
        assert!(is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("footprint.position: expected"),
            "{body}"
        );
        assert_eq!(scene.held.lock().unwrap().updates, 1);
    }

    /// Edit R1's Reference field bold through a KiCad double that `alters`
    /// the footprint as it takes the update, and return the error reason.
    async fn reason_when_kicad_alters_the_footprint(alter: impl FnOnce(&mut Held)) -> String {
        let scene = LiveScene::new(false).await;
        alter(&mut scene.held.lock().unwrap());
        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({ "reference": "R1", "bold": true }),
            )
            .await;
        assert!(is_error, "{body}");
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert_eq!(scene.held.lock().unwrap().updates, 1);
        body["error"]["reason"].as_str().unwrap().to_string()
    }

    /// As the moved footprint above, for its orientation: a KiCad that turns
    /// the footprint 90° under a field edit is an error naming
    /// `footprint.orientation`.
    #[tokio::test]
    async fn a_kicad_that_turns_the_footprint_is_an_error_through_the_served_dispatch() {
        let reason =
            reason_when_kicad_alters_the_footprint(|held| held.rotate_footprint_on_update = true)
                .await;
        assert!(
            reason.contains("footprint.orientation: expected"),
            "{reason}"
        );
    }

    /// As the moved footprint above, for its layer: a KiCad that puts the
    /// footprint on B.Cu under a field edit is an error naming
    /// `footprint.layer`.
    #[tokio::test]
    async fn a_kicad_that_flips_the_footprint_is_an_error_through_the_served_dispatch() {
        let reason =
            reason_when_kicad_alters_the_footprint(|held| held.flip_footprint_on_update = true)
                .await;
        assert!(reason.contains("footprint.layer: expected"), "{reason}");
    }

    /// Item 3 of #202 through `tools/call`: a layer change with
    /// `mirror: "auto"` mirrors on the way to the back and unmirrors on the
    /// way to the front, for board text and for a footprint field.
    #[tokio::test]
    async fn the_served_mirror_auto_follows_the_side_of_the_target_layer() {
        let scene = LiveScene::new(false).await;

        // The title is on B.SilkS unmirrored. No layer named: the layer it
        // is on decides, which is the repair the issue was filed for.
        let (is_error, body) = scene
            .call(
                "edit_board_text",
                json!({ "uuid": "title", "mirror": "auto" }),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["changed"], json!(["mirrored"]));
        assert_eq!(body["after"]["mirrored"], true);
        assert_eq!(
            body["mirror"],
            json!({ "mode": "auto", "layer": "B.SilkS", "side": "back" })
        );

        let (is_error, body) = scene
            .call(
                "edit_board_text",
                json!({ "uuid": "title", "layer": "F.SilkS", "mirror": "auto" }),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["after"]["layer"], "F.SilkS");
        assert_eq!(body["after"]["mirrored"], false);
        assert_eq!(body["mirror"]["side"], "front");
        // Only the layer and the flag moved.
        assert_eq!(body["after"]["x_mm"], body["before"]["x_mm"]);
        assert_eq!(
            body["after"]["angle_degrees"],
            body["before"]["angle_degrees"]
        );

        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({ "reference": "R1", "layer": "B.SilkS", "mirror": "auto" }),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["after"]["layer"], "B.SilkS");
        assert_eq!(body["after"]["mirrored"], true);
        assert_eq!(body["mirror"]["side"], "back");

        // A layer with no side keeps the flag and says so.
        let (is_error, body) = scene
            .call(
                "edit_footprint_field",
                json!({ "reference": "R1", "layer": "Dwgs.User", "mirror": "auto" }),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["changed"], json!(["layer"]));
        assert_eq!(body["after"]["mirrored"], true);
        assert_eq!(body["mirror"]["side"], "none");
        assert!(body["mirror"]["note"].is_string(), "{body}");

        // Without the option a layer change still leaves the flag alone, and
        // the response carries no mirror report.
        let (is_error, body) = scene
            .call(
                "edit_board_text",
                json!({ "uuid": "title", "layer": "B.Fab" }),
            )
            .await;
        assert!(!is_error, "{body}");
        assert_eq!(body["after"]["mirrored"], false);
        assert!(body.get("mirror").is_none(), "{body}");
    }

    #[tokio::test]
    async fn mirror_auto_is_refused_with_an_explicit_flag_or_an_unknown_mode() {
        let scene = LiveScene::new(false).await;
        for arguments in [
            json!({ "uuid": "title", "mirror": "auto", "mirrored": true }),
            json!({ "uuid": "title", "mirror": "flip" }),
        ] {
            let (is_error, body) = scene.call("edit_board_text", arguments.clone()).await;
            assert!(is_error, "{arguments}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "mirror", "{body}");
        }
        assert_eq!(scene.held.lock().unwrap().updates, 0);

        // 'keep' is the default spelled out: it names no property by itself.
        let refused = parse_text_edit(&json!({ "mirror": "keep" }), false, true).unwrap_err();
        assert_eq!(invalid_field(&refused), "edit");
        let edit =
            parse_text_edit(&json!({ "mirror": "keep", "mirrored": true }), true, false).unwrap();
        assert!(!edit.mirror_to_match_layer);
        assert_eq!(edit.mirrored, Some(true));
    }

    #[tokio::test]
    async fn malformed_style_values_are_refused_naming_the_field() {
        for (args, field) in [
            (
                json!({ "horizontal_alignment": "middle" }),
                "horizontal_alignment",
            ),
            (
                json!({ "vertical_alignment": "indeterminate" }),
                "vertical_alignment",
            ),
            (json!({ "mirrored": "yes" }), "mirrored"),
            (json!({ "locked": 1 }), "locked"),
            (json!({ "font": "Arial\n" }), "font"),
            (json!({ "font": " Arial" }), "font"),
        ] {
            for (allow_visible, allow_text) in [(true, false), (false, true)] {
                let refused = parse_text_edit(&args, allow_visible, allow_text).unwrap_err();
                assert_eq!(invalid_field(&refused), field, "{args}");
            }
        }
        // The empty string is a value: it selects the stroke font.
        let edit = parse_text_edit(&json!({ "font": "" }), false, true).unwrap();
        assert_eq!(edit.font_name.as_deref(), Some(""));
    }

    /// The refusals happen before any transport is dialled: the address in
    /// the context is dead, so a different error proves no IPC was tried.
    #[tokio::test]
    async fn invalid_arguments_are_refused_before_dialling_kicad() {
        let ctx = test_context();
        for (handler, args, field) in [
            (
                "edit_footprint_field",
                json!({ "board": "b.kicad_pcb", "reference": "R1", "x": 1.0 }),
                "y",
            ),
            (
                "edit_footprint_field",
                json!({ "board": "b.kicad_pcb", "reference": "R1" }),
                "edit",
            ),
            (
                "edit_footprint_field",
                json!({ "board": "b.kicad_pcb", "reference": "R1", "size_y": -1.0 }),
                "size_y",
            ),
            (
                "edit_board_text",
                json!({ "board": "b.kicad_pcb", "uuid": "u", "thickness": 0.0 }),
                "thickness",
            ),
            (
                "edit_board_text",
                json!({ "board": "b.kicad_pcb", "uuid": "u" }),
                "edit",
            ),
        ] {
            let result = match handler {
                "edit_footprint_field" => handle_edit_footprint_field(&args, &ctx).await,
                _ => handle_edit_board_text(&args, &ctx).await,
            }
            .unwrap();
            assert_eq!(invalid_field(&result), field, "{handler} {args}");
        }
    }
}
