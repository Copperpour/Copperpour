use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{ToolContext, ToolDef, invalid_arg};
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::layers::GraphicLayer;
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, edits_as_written_into, find_balanced_block,
    find_block_with_leading_whitespace, find_direct_child_blocks, new_uuid,
    write_atomic_if_unchanged,
};
use copperpour_sexp::{SexpError, SexpNode, parse_sexp};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub fn point_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "x": { "type": "number" },
            "y": { "type": "number" }
        },
        "required": ["x", "y"],
        "additionalProperties": false
    })
}

/// Shared shape properties, with the fill vocabulary of the calling domain.
/// Footprints fill or they do not; a symbol also has KiCad's pale `background`
/// body fill, so the geometry is shared and only this list differs.
pub fn common_shape_properties_with_fill(
    fill_values: &[&str],
) -> serde_json::Map<String, serde_json::Value> {
    serde_json::Map::from_iter([
        (
            "stroke_width_mm".to_string(),
            json!({
                "type": "number",
                "minimum": 0,
                "description": "Stroke width in millimetres"
            }),
        ),
        (
            "fill".to_string(),
            json!({
                "type": "string",
                "enum": fill_values
            }),
        ),
    ])
}

pub fn primitive_schema(
    primitive_type: &str,
    mut properties: serde_json::Map<String, serde_json::Value>,
    required: &[&str],
) -> serde_json::Value {
    properties.insert("type".to_string(), json!({ "const": primitive_type }));
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

/// The shapes, and a footprint's own user text (#106), which a custom pad's
/// primitives and a symbol's shapes do not take.
fn graphics_schema() -> serde_json::Value {
    let mut text = serde_json::Map::new();
    text.insert(
        "text".to_string(),
        json!({ "type": "string", "minLength": 1 }),
    );
    text.insert("at".to_string(), point_schema());
    text.insert(
        "rotation".to_string(),
        json!({ "type": "number", "description": "Text angle in degrees; default 0, or the replaced text's angle when it replaces one user text" }),
    );
    text.insert(
        "font_size_mm".to_string(),
        json!({
            "type": "object",
            "properties": {
                "height": { "type": "number", "exclusiveMinimum": 0 },
                "width": { "type": "number", "exclusiveMinimum": 0 }
            },
            "required": ["height", "width"],
            "additionalProperties": false,
            "description": "Glyph size in millimetres; default 1 x 1, or the replaced text's size when it replaces one user text"
        }),
    );
    text.insert(
        "thickness_mm".to_string(),
        json!({
            "type": "number",
            "exclusiveMinimum": 0,
            "description": "Stroke thickness in millimetres; default an eighth of the smaller glyph side, as KiCad draws a text without one, or the replaced text's thickness when it replaces one user text"
        }),
    );
    let mut variants = shape_variants(&["none", "solid"]);
    // A footprint's copper shapes can open the solder mask over them (#1187);
    // custom pad primitives and symbol shapes, which share the variants, can't.
    for variant in &mut variants {
        let properties = variant["properties"]
            .as_object_mut()
            .expect("a shape variant has properties");
        properties.insert(
            "solder_mask".to_string(),
            json!({
                "type": "boolean",
                "description": "On F.Cu or B.Cu: open the solder mask over the shape, as KiCad's shape dialog does; default false. Required when the shape replaces copper whose mask is open"
            }),
        );
        properties.insert(
            "solder_mask_margin_mm".to_string(),
            json!({
                "oneOf": [
                    { "type": "number" },
                    { "type": "string", "enum": ["inherited"] }
                ],
                "description": "The shape's own solder mask margin in millimetres, with solder_mask true, or 'inherited' for none of its own; default: none, so the footprint's or board's margin applies. Required with solder_mask true when the shape replaces masked copper that has its own margin"
            }),
        );
    }
    variants.push(primitive_schema("text", text, &["type", "text", "at"]));
    json!({
        "type": "array",
        "description": "Items to write, each with type and the fields that type requires; no per-item layer (see the tool description)",
        "items": { "oneOf": variants }
    })
}

/// The primitive vocabulary, shared with `create_symbol` so the two domains
/// cannot drift apart. Only the fill values differ.
pub fn graphics_schema_with_fill(fill_values: &[&str]) -> serde_json::Value {
    json!({ "type": "array", "items": { "oneOf": shape_variants(fill_values) } })
}

fn shape_variants(fill_values: &[&str]) -> Vec<serde_json::Value> {
    let mut line = serde_json::Map::new();
    line.insert("start".to_string(), point_schema());
    line.insert("end".to_string(), point_schema());
    line.insert(
        "stroke_width_mm".to_string(),
        common_shape_properties_with_fill(fill_values)["stroke_width_mm"].clone(),
    );

    let mut arc = line.clone();
    arc.insert("mid".to_string(), point_schema());

    let mut rect = common_shape_properties_with_fill(fill_values);
    rect.insert("start".to_string(), point_schema());
    rect.insert("end".to_string(), point_schema());

    let mut circle = common_shape_properties_with_fill(fill_values);
    circle.insert("center".to_string(), point_schema());
    circle.insert(
        "radius_mm".to_string(),
        json!({
            "type": "number",
            "exclusiveMinimum": 0,
            "description": "Circle radius in millimetres"
        }),
    );

    let mut poly = common_shape_properties_with_fill(fill_values);
    poly.insert(
        "points".to_string(),
        json!({
            "type": "array",
            "minItems": 3,
            "items": point_schema()
        }),
    );

    vec![
        primitive_schema("line", line, &["type", "start", "end", "stroke_width_mm"]),
        primitive_schema(
            "arc",
            arc,
            &["type", "start", "mid", "end", "stroke_width_mm"],
        ),
        primitive_schema(
            "rect",
            rect,
            &["type", "start", "end", "stroke_width_mm", "fill"],
        ),
        primitive_schema(
            "circle",
            circle,
            &["type", "center", "radius_mm", "stroke_width_mm", "fill"],
        ),
        primitive_schema("poly", poly, &["type", "points", "stroke_width_mm", "fill"]),
    ]
}

pub fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "set_footprint_graphics",
        "Atomically append, replace, or delete graphical primitives in an existing \
         .kicad_mod footprint, selected by layer, by a single graphic's item_id (from \
         get_footprint_info), or by a single user text's exact text (replace and delete \
         only for the last two). Each graphics item gives its type and the fields that type \
         requires, in millimetres, each point as {x, y}: line takes start, end and \
         stroke_width_mm; arc start, mid, end and stroke_width_mm; rect start, end, \
         stroke_width_mm and fill; circle center, radius_mm, stroke_width_mm and fill; poly \
         points (at least three), stroke_width_mm and fill; text text and at, with optional \
         rotation (degrees), font_size_mm ({height, width}) and thickness_mm. fill is none or \
         solid. An item has no layer field: it goes on selector.layer, or on the layer of the \
         graphic or text it replaces. A text is written as a user \
         text (fp_text user) with a new UUID, mirrored on a back layer. To move or change a \
         user text, replace it with one text item, selected by item_id or, for one without \
         an ID as in KiCad's own library footprints, by selector.text. If several user texts \
         match, ambiguous_target lists their item IDs or their layers and positions. The position and text \
         come from the item, as do its rotation, size and thickness when the item gives \
         them, and every other clause it had (layer, ID, visibility, justification, bold, \
         italic, font face) is kept. Replacing a user text with bare legacy keywords is refused; \
         use upgrade_library first. A layer selector matches \
         shapes only, so a layer replace or delete never touches a text (Reference and \
         Value included; move those with set_footprint_metadata's field_placements, after \
         upgrade_library for the older (fp_text reference/value …) form), and a layer \
         replace refuses a text item. An ellipse, ellipse_arc or curve that \
         get_footprint_info lists is selected as the other shapes are, but no item \
         writes one. Replacement and deletion refuse graphics referenced \
         by a group. Copper with its solder mask open ((layers \"F.Cu\" \"F.Mask\"), the \
         shape's \"Solder mask\" in KiCad) is on its copper layer: a layer or item_id \
         selector finds it, and an F.Mask selector does not. A shape on F.Cu or B.Cu takes \
         optional solder_mask (default false) and solder_mask_margin_mm (with solder_mask \
         true), written as KiCad writes them; elsewhere solder_mask is invalid_argument. A \
         replace of copper whose mask is open takes shapes only, each with solder_mask \
         (true keeps an opening, false closes it), and, when that copper has its own mask \
         margin, solder_mask_margin_mm (a value, or 'inherited') on each one with solder_mask \
         true, or it is invalid_argument. A copper graphic with any other layer list, a \
         graphic with both layer and layers, and one that repeats its layer, layers or \
         solder_mask_margin (KiCad would read the last) are refused by name, and block \
         every selector on their footprint. Denied access during inspection returns file_not_found \
         without proving absence. Access or space limits that prevent replacement \
         return plan_blocked.",
        json!({
            "type": "object",
            "properties": {
                "footprint_path": {
                    "type": "string",
                    "description": "Path to an existing .kicad_mod footprint file"
                },
                "selector": {
                    "type": "object",
                    "properties": {
                        "layer": {
                            "type": "string",
                            "description": "Canonical KiCad layer name, such as B.CrtYd"
                        },
                        "item_id": {
                            "type": "string",
                            "minLength": 1,
                            "description": "UUID (or legacy tstamp) of a single graphic or user text from get_footprint_info; valid with replace and delete"
                        },
                        "text": {
                            "type": "string",
                            "minLength": 1,
                            "description": "The exact text of a single user text, for one without an item_id, as in KiCad's own library footprints; valid with replace and delete"
                        }
                    },
                    "oneOf": [
                        { "required": ["layer"] },
                        { "required": ["item_id"] },
                        { "required": ["text"] }
                    ],
                    "additionalProperties": false
                },
                "mode": {
                    "type": "string",
                    "enum": ["append", "replace", "delete"]
                },
                "graphics": graphics_schema()
            },
            "required": ["footprint_path", "selector", "mode"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_set_footprint_graphics(args, ctx).await }
    )
}

fn parse_selector(args: &serde_json::Value) -> Result<GraphicsSelector<'_>, CallToolResult> {
    let Some(obj) = args.get("selector").and_then(serde_json::Value::as_object) else {
        return Err(invalid_arg("selector", "missing or not an object"));
    };
    if let Some(unknown) = obj
        .keys()
        .find(|key| !matches!(key.as_str(), "layer" | "item_id" | "text"))
    {
        return Err(invalid_arg(
            &format!("selector.{unknown}"),
            "unknown selector key",
        ));
    }
    let keys: Vec<&str> = ["layer", "item_id", "text"]
        .into_iter()
        .filter(|key| obj.contains_key(*key))
        .collect();
    let [key] = keys.as_slice() else {
        return Err(invalid_arg(
            "selector",
            "specify exactly one of 'layer', 'item_id' or 'text'",
        ));
    };
    let field = format!("selector.{key}");
    let Some(value) = obj[*key].as_str() else {
        return Err(invalid_arg(&field, "missing or not a string"));
    };
    match *key {
        "layer" => Ok(GraphicsSelector::Layer(value)),
        _ if value.trim().is_empty() => Err(invalid_arg(&field, "must not be empty")),
        "item_id" => Ok(GraphicsSelector::ItemId(value)),
        _ => Ok(GraphicsSelector::Text(value)),
    }
}

fn access_remedy(error: &std::io::Error) -> Option<&'static str> {
    match error.kind() {
        #[cfg(windows)]
        _ if error.raw_os_error() == Some(32) => {
            Some("Close the program holding the file and retry.")
        }
        std::io::ErrorKind::PermissionDenied => {
            Some("Check file and directory permissions and retry.")
        }
        _ => None,
    }
}

pub async fn handle_set_footprint_graphics<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let Some(path) = args["footprint_path"]
        .as_str()
        .map(std::path::PathBuf::from)
    else {
        return Ok(invalid_arg("footprint_path", "missing or not a string"));
    };
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_mod") {
        return Ok(invalid_arg("footprint_path", "must end in .kicad_mod"));
    }
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Footprint file not found: {}", path.display()),
            ));
        }
        Err(error) => {
            let Some(remedy) = access_remedy(&error) else {
                return Err(error.into());
            };
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!(
                    "Cannot inspect footprint '{}': {error}. Do not assume it is missing. {remedy}",
                    path.display()
                ),
            ));
        }
    };
    if !metadata.is_file() {
        return Ok(invalid_arg("footprint_path", "must name a regular file"));
    }

    let selector = match parse_selector(args) {
        Ok(selector) => selector,
        Err(result) => return Ok(result),
    };
    let mode: GraphicsMode = match serde_json::from_value(args["mode"].clone()) {
        Ok(mode) => mode,
        Err(error) => return Ok(invalid_arg("mode", error.to_string())),
    };
    if !matches!(selector, GraphicsSelector::Layer(_)) && matches!(mode, GraphicsMode::Append) {
        return Ok(invalid_arg(
            "mode",
            "append is not supported with selector.item_id or selector.text; use replace or delete",
        ));
    }
    let graphics = if matches!(mode, GraphicsMode::Delete) {
        match args.get("graphics") {
            Some(value) if value.as_array().is_some_and(Vec::is_empty) => Vec::new(),
            Some(_) => {
                return Ok(invalid_arg(
                    "graphics",
                    "must be omitted or empty in delete mode",
                ));
            }
            None => Vec::new(),
        }
    } else {
        let Some(value) = args.get("graphics") else {
            return Ok(invalid_arg(
                "graphics",
                "is required for append and replace modes",
            ));
        };
        match parse_graphics(value) {
            Ok(graphics) if !graphics.is_empty() => graphics,
            Ok(_) => {
                return Ok(invalid_arg(
                    "graphics",
                    "must contain at least one primitive",
                ));
            }
            Err(reason) => return Ok(invalid_arg("graphics", reason)),
        }
    };
    // A layer selector never matches a text, so a text in a layer replace
    // would be added again on every call.
    if matches!(selector, GraphicsSelector::Layer(_))
        && matches!(mode, GraphicsMode::Replace)
        && graphics
            .iter()
            .any(|item| matches!(item, FootprintItem::Text(_)))
    {
        return Ok(invalid_arg(
            "graphics",
            "a text cannot be part of a replace by layer, which keeps the layer's texts; \
             append it, or replace a text by selector.item_id or selector.text",
        ));
    }

    let source =
        match super::read_file_or_refusal(&path, "Footprint file", "Cannot read footprint file")? {
            Ok(source) => source,
            Err(refusal) => return Ok(refusal),
        };
    let prepared = match apply_graphics_change(&path, &source, selector, mode, &graphics) {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(refusal)) => return Ok(refusal),
        Err(error) => return graphics_write_failure(&path, error),
    };

    let mut response = json!({
        "success": true,
        "footprint_path": path.display().to_string(),
        "layer": prepared.layer,
        "mode": args["mode"],
        "matched_count": prepared.matched_count,
        "added_count": prepared.added_count
    });
    if let GraphicsSelector::ItemId(item_id) = selector {
        response["item_id"] = json!(item_id);
    }
    Ok(CallToolResult::json(&response))
}

// The revision-checked writer returns ReadbackMismatch, never Io, after replacement.
fn graphics_write_failure(
    path: &std::path::Path,
    error: SexpError,
) -> anyhow::Result<CallToolResult> {
    let SexpError::Io(io) = &error else {
        return Err(error.into());
    };
    let remedy = match io.kind() {
        std::io::ErrorKind::ReadOnlyFilesystem => "Use a writable library and retry.",
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => {
            "Free space in the library's filesystem and retry."
        }
        _ => match access_remedy(io) {
            Some(remedy) => remedy,
            None => return Err(error.into()),
        },
    };
    let reason = format!(
        "Cannot replace footprint '{}': {io}. {remedy}",
        path.display()
    );
    Ok(CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "set_footprint_graphics".into(),
            reasons: vec![reason.clone()],
        },
        format!("Footprint graphics were not changed. {reason}"),
    ))
}

/// Write a validated layer batch to the exact footprint revision produced by the
/// importer. Advance the expected revision only after the writer's readback.
pub fn write_graphics_to_revision(
    path: &std::path::Path,
    source: &mut String,
    layer: &str,
    mode: GraphicsMode,
    graphics: &[FootprintGraphic],
) -> anyhow::Result<Option<CallToolResult>> {
    let items: Vec<_> = graphics
        .iter()
        .cloned()
        .map(|graphic| FootprintItem::Shape(graphic, ShapeMask::default()))
        .collect();
    match apply_graphics_change(path, source, GraphicsSelector::Layer(layer), mode, &items)? {
        Ok(prepared) => {
            *source = prepared.replacement;
            Ok(None)
        }
        Err(refusal) => Ok(Some(refusal)),
    }
}

fn apply_graphics_change(
    path: &std::path::Path,
    source: &str,
    selector: GraphicsSelector<'_>,
    mode: GraphicsMode,
    graphics: &[FootprintItem],
) -> Result<Result<PreparedMutation, CallToolResult>, SexpError> {
    let prepared = match prepare_mutation(source, selector, mode, graphics) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(Err(error.into_refusal(path))),
    };
    if let Err(error) = persist_replacement(path, source, &prepared.replacement) {
        return match error {
            SexpError::Conflict { .. } => Ok(Err(conflict_result(
                path,
                "footprint changed after it was read",
            ))),
            other => Err(other),
        };
    }

    Ok(Ok(prepared))
}

fn conflict_result(path: &std::path::Path, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![path.display().to_string()],
        },
        format!("Footprint graphics were not changed: {reason}"),
    )
}

fn persist_replacement(
    path: &std::path::Path,
    expected: &str,
    replacement: &str,
) -> Result<(), copperpour_sexp::SexpError> {
    write_atomic_if_unchanged(path, expected, replacement)
}

fn parse_point(
    node: &copperpour_sexp::SexpNode,
    tag: &str,
) -> Result<Point, FootprintGraphicsError> {
    let point = node
        .find(tag)
        .ok_or_else(|| invalid("footprint_path", format!("{tag} is missing")))?;
    let x = point
        .get_f64(1)
        .ok_or_else(|| invalid("footprint_path", format!("{tag}.x is invalid")))?;
    let y = point
        .get_f64(2)
        .ok_or_else(|| invalid("footprint_path", format!("{tag}.y is invalid")))?;
    let point = Point { x, y };
    point
        .validate(tag)
        .map_err(|reason| invalid("footprint_path", reason))?;
    Ok(point)
}

fn parse_number(
    node: &copperpour_sexp::SexpNode,
    tag: &str,
) -> Result<f64, FootprintGraphicsError> {
    node.find_f64(tag)
        .filter(|value| value.is_finite())
        .ok_or_else(|| invalid("footprint_path", format!("{tag} is missing or invalid")))
}

/// The `pts` of a polygon, or of a Bézier curve: its start, two control
/// points and end.
fn parse_points(node: &copperpour_sexp::SexpNode) -> Result<Vec<Point>, FootprintGraphicsError> {
    node.find("pts")
        .ok_or_else(|| invalid("footprint_path", "graphic points are missing"))?
        .find_all("xy")
        .into_iter()
        .map(|point| {
            let x = point
                .get_f64(1)
                .ok_or_else(|| invalid("footprint_path", "graphic point x is invalid"))?;
            let y = point
                .get_f64(2)
                .ok_or_else(|| invalid("footprint_path", "graphic point y is invalid"))?;
            let point = Point { x, y };
            point
                .validate("graphic point")
                .map_err(|reason| invalid("footprint_path", reason))?;
            Ok(point)
        })
        .collect()
}

fn parse_stroke_width(node: &copperpour_sexp::SexpNode) -> Result<f64, FootprintGraphicsError> {
    let width = node
        .find("stroke")
        .and_then(|stroke| stroke.find_f64("width"))
        .ok_or_else(|| {
            invalid(
                "footprint_path",
                "graphic stroke width is missing or invalid",
            )
        })?;
    if !width.is_finite() || width < 0.0 {
        return Err(invalid(
            "footprint_path",
            "graphic stroke width must be finite and non-negative",
        ));
    }
    Ok(width)
}

/// A shape's fill as an item names it, or the hatch KiCad gives it, which no
/// item writes.
fn parse_fill(node: &copperpour_sexp::SexpNode) -> Result<&'static str, FootprintGraphicsError> {
    match node.find_str("fill") {
        Some("none" | "no") => Ok("none"),
        Some("solid" | "yes") => Ok("solid"),
        Some("hatch") => Ok("hatch"),
        Some("reverse_hatch") => Ok("reverse_hatch"),
        Some("cross_hatch") => Ok("cross_hatch"),
        _ => Err(invalid(
            "footprint_path",
            "graphic fill is missing or unsupported",
        )),
    }
}

fn extract_id_tag(node: &copperpour_sexp::SexpNode) -> Option<IdTag> {
    if let Some(uuid) = node.find_str("uuid") {
        Some(IdTag::Uuid(uuid.to_string()))
    } else {
        node.find_str("tstamp")
            .map(|tstamp| IdTag::Tstamp(tstamp.to_string()))
    }
}

/// The layer of a footprint graphic, read as KiCad reads it
/// ([`copperpour_sexp::layers::graphic_layer`], shared with the board tools).
fn graphic_layer(node: &copperpour_sexp::SexpNode) -> Result<GraphicLayer, FootprintGraphicsError> {
    copperpour_sexp::layers::graphic_layer(node).map_err(|reason| invalid("footprint_path", reason))
}

/// A masked graphic's own solder mask margin, as KiCad reads it: clamped to
/// the board units it keeps and rounded to the nanometre (`parseBoardUnits`).
/// None when its mask is closed or it sets no margin. The inspection and the
/// selectors both read it here, so a replace sees the margin that is listed.
/// A repeated margin is refused: KiCad's parser keeps the last one
/// (`PCB_IO_KICAD_SEXPR_PARSER::parsePCB_SHAPE`), a first-match read the first.
fn graphic_solder_mask_margin(
    node: &copperpour_sexp::SexpNode,
    solder_mask: bool,
) -> Result<Option<f64>, FootprintGraphicsError> {
    if node.find_all("solder_mask_margin").len() > 1 {
        return Err(invalid(
            "footprint_path",
            "graphic repeats its solder_mask_margin clause",
        ));
    }
    if !solder_mask || node.find("solder_mask_margin").is_none() {
        return Ok(None);
    }
    let margin = node
        .find_f64("solder_mask_margin")
        .filter(|margin| margin.is_finite())
        .ok_or_else(|| invalid("footprint_path", "graphic solder_mask_margin is invalid"))?;
    let limit = super::solder_margins::BOARD_UNIT_LIMIT as f64;
    let nm = (margin * 1e6).clamp(-limit, limit).round();
    Ok(Some(copperpour_ipc::builders::nm_to_mm(nm as i64)))
}

/// A footprint shape's layer and the solder mask it opens over its copper, as
/// KiCad reads them (#1187), for the board tools that place and refresh
/// footprints: `None` for a closed mask. The error is a sentence about the
/// graphic, for the caller to place.
pub fn shape_layer_and_mask(
    node: &SexpNode,
) -> Result<(String, Option<copperpour_ipc::IpcSolderMask>), String> {
    let GraphicLayer { layer, solder_mask } = copperpour_sexp::layers::graphic_layer(node)?;
    let margin_mm = graphic_solder_mask_margin(node, solder_mask).map_err(|error| match error {
        FootprintGraphicsError::InvalidArgument { reason, .. } => reason,
        other => other.to_string(),
    })?;
    Ok((
        layer,
        solder_mask.then_some(copperpour_ipc::IpcSolderMask { margin_mm }),
    ))
}

fn graphic_info_base(
    graphic_type: &str,
    node: &copperpour_sexp::SexpNode,
) -> Result<FootprintGraphicInfo, FootprintGraphicsError> {
    let GraphicLayer { layer, solder_mask } = graphic_layer(node)?;
    let solder_mask_margin_mm = graphic_solder_mask_margin(node, solder_mask)?;
    let item_id = extract_id_tag(node).map(|tag| tag.value().to_string());
    Ok(FootprintGraphicInfo {
        graphic_type: graphic_type.to_string(),
        layer,
        solder_mask: solder_mask.then_some(true),
        solder_mask_margin_mm,
        start: None,
        mid: None,
        end: None,
        center: None,
        radius_mm: None,
        major_radius_mm: None,
        minor_radius_mm: None,
        rotation_degrees: None,
        start_angle_degrees: None,
        end_angle_degrees: None,
        points: None,
        point_count: None,
        closed: None,
        stroke_width_mm: None,
        fill: None,
        text: None,
        at: None,
        rotation: None,
        font_size_mm: None,
        thickness_mm: None,
        item_id,
    })
}

/// Whether `node` is a footprint's user text, the only text this tool
/// selects: never Reference or Value, in KiCad 10's `(property …)` form or
/// the older `(fp_text reference …)` and `(fp_text value …)`.
fn is_user_text(node: &copperpour_sexp::SexpNode) -> bool {
    node.head() == Some("fp_text") && node.get(1).and_then(|kind| kind.as_str()) == Some("user")
}

/// A user text in the keys a `text` item takes.
fn inspect_text(
    node: &copperpour_sexp::SexpNode,
) -> Result<FootprintGraphicInfo, FootprintGraphicsError> {
    let mut info = graphic_info_base("text", node)?;
    info.text = Some(
        node.get(2)
            .and_then(|text| text.as_str())
            .ok_or_else(|| invalid("footprint_path", "user text has no text"))?
            .to_string(),
    );
    info.at = Some(parse_point(node, "at")?);
    info.rotation = Some(node.find("at").and_then(|at| at.get_f64(3)).unwrap_or(0.0));
    let font = node
        .find("effects")
        .and_then(|effects| effects.find("font"));
    info.font_size_mm = font.and_then(|font| font.find("size")).and_then(|size| {
        Some(FontSize {
            height: size.get_f64(1)?,
            width: size.get_f64(2)?,
        })
    });
    info.thickness_mm = font.and_then(|font| font.find_f64("thickness"));
    Ok(info)
}

fn inspect_graphic(
    node: &copperpour_sexp::SexpNode,
) -> Result<FootprintGraphicInfo, FootprintGraphicsError> {
    let tag = node
        .head()
        .ok_or_else(|| invalid("footprint_path", "graphic type is missing"))?;
    let graphic_type = tag
        .strip_prefix("fp_")
        .ok_or_else(|| invalid("footprint_path", "unsupported graphic type"))?;
    let mut info = graphic_info_base(graphic_type, node)?;
    info.stroke_width_mm = Some(parse_stroke_width(node)?);
    match tag {
        "fp_line" => {
            info.start = Some(parse_point(node, "start")?);
            info.end = Some(parse_point(node, "end")?);
        }
        "fp_arc" => {
            info.start = Some(parse_point(node, "start")?);
            info.mid = Some(parse_point(node, "mid")?);
            info.end = Some(parse_point(node, "end")?);
        }
        "fp_rect" => {
            info.start = Some(parse_point(node, "start")?);
            info.end = Some(parse_point(node, "end")?);
            info.fill = Some(parse_fill(node)?);
        }
        "fp_circle" => {
            let center = parse_point(node, "center")?;
            let end = parse_point(node, "end")?;
            info.center = Some(center);
            info.radius_mm = Some((end.x - center.x).hypot(end.y - center.y));
            info.fill = Some(parse_fill(node)?);
        }
        "fp_poly" => {
            let points = parse_points(node)?;
            info.point_count = Some(points.len());
            info.closed = Some(true);
            info.points = Some(points);
            info.fill = Some(parse_fill(node)?);
        }
        "fp_curve" => info.points = Some(parse_points(node)?),
        "fp_ellipse" | "fp_ellipse_arc" => {
            info.center = Some(parse_point(node, "center")?);
            info.major_radius_mm = Some(parse_number(node, "major_radius")?);
            info.minor_radius_mm = Some(parse_number(node, "minor_radius")?);
            info.rotation_degrees = Some(parse_number(node, "rotation_angle")?);
            if tag == "fp_ellipse" {
                info.fill = Some(parse_fill(node)?);
            } else {
                info.start_angle_degrees = Some(parse_number(node, "start_angle")?);
                info.end_angle_degrees = Some(parse_number(node, "end_angle")?);
            }
        }
        _ => return Err(invalid("footprint_path", "unsupported graphic type")),
    }
    Ok(info)
}

pub fn inspect_graphics(
    source: &str,
    layer_filter: Option<&str>,
) -> Result<Vec<FootprintGraphicInfo>, FootprintGraphicsError> {
    if let Some(layer) = layer_filter
        && !copperpour_sexp::layers::is_canonical_name(layer)
    {
        return Err(invalid("graphics_layer", "not a canonical KiCad layer"));
    }
    let tree = crate::tools::parse_footprint(source)
        .map_err(|error| invalid("footprint_path", format!("invalid S-expression: {error}")))?;
    if tree.head() != Some("footprint") {
        return Err(invalid(
            "footprint_path",
            crate::tools::footprint_root_reason(tree.head()),
        ));
    }

    let mut graphics = Vec::new();
    for (start, end) in find_direct_child_blocks(source, "footprint") {
        let block = copperpour_sexp::parse_sexp(&source[start..end]).map_err(|error| {
            invalid("footprint_path", format!("invalid top-level item: {error}"))
        })?;
        let Some(tag) = block.head() else {
            continue;
        };
        let info = if is_user_text(&block) {
            inspect_text(&block)?
        } else if is_supported_graphic(tag) {
            inspect_graphic(&block)?
        } else {
            continue;
        };
        if layer_filter.is_none_or(|layer| info.layer == layer) {
            graphics.push(info);
        }
    }
    Ok(graphics)
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Fill {
    None,
    Solid,
}

impl Fill {
    fn as_kicad(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Solid => "solid",
        }
    }
}

/// One graphic item in the shared vocabulary of `set_footprint_graphics`,
/// also used for a custom pad's primitives (`pad_primitives`).
#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FootprintGraphic {
    Line {
        start: Point,
        end: Point,
        stroke_width_mm: f64,
    },
    Arc {
        start: Point,
        mid: Point,
        end: Point,
        stroke_width_mm: f64,
    },
    Rect {
        start: Point,
        end: Point,
        stroke_width_mm: f64,
        fill: Fill,
    },
    Circle {
        center: Point,
        radius_mm: f64,
        stroke_width_mm: f64,
        fill: Fill,
    },
    Poly {
        points: Vec<Point>,
        stroke_width_mm: f64,
        fill: Fill,
    },
}

/// One item of `set_footprint_graphics`' `graphics`: a shape, with its
/// solder mask, or a user text.
#[derive(Debug, Clone, PartialEq)]
enum FootprintItem {
    Shape(FootprintGraphic, ShapeMask),
    Text(FootprintText),
}

/// A copper shape's solder mask opening, as KiCad's shape dialog sets it
/// ("Solder mask" and its margin): `solder_mask` is `None` when the item does
/// not say, which a replace of masked copper refuses (#1187). `margin_mm` is
/// the margin written, on the nanometre; `margin_given` says whether the item
/// gave one, a value or `inherited` (none of its own).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ShapeMask {
    solder_mask: Option<bool>,
    margin_mm: Option<f64>,
    margin_given: bool,
}

impl ShapeMask {
    fn opens(self) -> bool {
        self.solder_mask == Some(true)
    }
}

/// The solder mask layer over an outer copper layer, which KiCad lists after
/// it for copper with its mask open (`PCB_SHAPE::GetLayerSet`).
fn mask_layer_of(copper: &str) -> Option<&'static str> {
    match copper {
        "F.Cu" => Some("F.Mask"),
        "B.Cu" => Some("B.Mask"),
        _ => None,
    }
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
struct FootprintText {
    text: String,
    at: Point,
    rotation: Option<f64>,
    font_size_mm: Option<FontSize>,
    thickness_mm: Option<f64>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
struct FontSize {
    height: f64,
    width: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphicsSelector<'a> {
    Layer(&'a str),
    ItemId(&'a str),
    /// A user text by its exact text, for one without an ID (#106).
    Text(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum IdTag {
    Uuid(String),
    Tstamp(String),
}

impl IdTag {
    fn value(&self) -> &str {
        match self {
            Self::Uuid(id) | Self::Tstamp(id) => id,
        }
    }

    fn as_clause(&self) -> String {
        match self {
            Self::Uuid(id) => format!(r#"(uuid "{id}")"#),
            Self::Tstamp(id) => format!("(tstamp {id})"),
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsMode {
    Append,
    Replace,
    Delete,
}

#[derive(Debug, thiserror::Error)]
pub enum FootprintGraphicsError {
    #[error("invalid {field}: {reason}")]
    InvalidArgument { field: String, reason: String },
    #[error("{0}")]
    Conflict(String),
    #[error("{reason}")]
    StaleTarget { target: String, reason: String },
    #[error("multiple graphics match text '{target}'")]
    AmbiguousText {
        target: String,
        candidates: Vec<String>,
    },
}

impl FootprintGraphicsError {
    pub(super) fn into_refusal(self, path: &std::path::Path) -> CallToolResult {
        match self {
            Self::InvalidArgument { field, reason } => invalid_arg(&field, reason),
            Self::Conflict(reason) => conflict_result(path, reason),
            Self::StaleTarget { target, reason } => CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target,
                    reason: reason.clone(),
                },
                reason,
            ),
            Self::AmbiguousText { target, candidates } => {
                let message = format!("multiple graphics match text '{target}'");
                CallToolResult::error_kind(
                    ToolErrorKind::AmbiguousTarget { target, candidates },
                    message,
                )
            }
        }
    }
}

#[derive(Debug)]
struct PreparedMutation {
    replacement: String,
    layer: String,
    matched_count: usize,
    added_count: usize,
}

#[derive(Debug, Serialize)]
pub struct FootprintGraphicInfo {
    #[serde(rename = "type")]
    graphic_type: String,
    pub layer: String,
    /// `true` for copper whose solder mask is open over it (`(layers "F.Cu"
    /// "F.Mask")`); absent otherwise (#1187).
    #[serde(skip_serializing_if = "Option::is_none")]
    solder_mask: Option<bool>,
    /// The graphic's own solder mask margin, when it sets one.
    #[serde(skip_serializing_if = "Option::is_none")]
    solder_mask_margin_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mid: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    center: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    radius_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    major_radius_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    minor_radius_mm: Option<f64>,
    /// The major axis' angle from +x towards +y, so clockwise as drawn: a
    /// text's `rotation` turns the other way.
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation_degrees: Option<f64>,
    /// Where an elliptical arc starts and ends, as KiCad saves them: angles of
    /// the ellipse's parameter, not directions from its center
    /// ([`copperpour_sexp::ellipse::Ellipse`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    start_angle_degrees: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    end_angle_degrees: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    points: Option<Vec<Point>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    point_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    closed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stroke_width_mm: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fill: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<Point>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    font_size_mm: Option<FontSize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thickness_mm: Option<f64>,
    item_id: Option<String>,
}

fn parse_graphics(value: &serde_json::Value) -> Result<Vec<FootprintItem>, String> {
    let items: Vec<serde_json::Value> =
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    items
        .into_iter()
        .map(|item| {
            let mut item = item;
            let mask = take_shape_mask(&mut item)?;
            if item["type"] == "text" {
                if mask != ShapeMask::default() {
                    return Err(
                        "solder_mask and solder_mask_margin_mm are for shapes, not text"
                            .to_string(),
                    );
                }
                let text = serde_json::from_value(item).map_err(|error| error.to_string())?;
                return Ok(FootprintItem::Text(text));
            }
            let mut graphic: FootprintGraphic =
                serde_json::from_value(item).map_err(|error| error.to_string())?;
            graphic.validate_and_normalize()?;
            Ok(FootprintItem::Shape(graphic, mask))
        })
        .collect()
}

/// Take an item's `solder_mask` and `solder_mask_margin_mm` out of it, so the
/// rest reads as a [`FootprintGraphic`], which custom pad primitives share.
fn take_shape_mask(item: &mut serde_json::Value) -> Result<ShapeMask, String> {
    let Some(object) = item.as_object_mut() else {
        return Ok(ShapeMask::default());
    };
    let solder_mask = match object.remove("solder_mask") {
        None => None,
        Some(serde_json::Value::Bool(value)) => Some(value),
        Some(_) => return Err("solder_mask must be true or false".to_string()),
    };
    let given = object.remove("solder_mask_margin_mm");
    let margin_given = given.is_some();
    let margin_mm = match given {
        None => None,
        Some(serde_json::Value::String(text)) if text == "inherited" => None,
        // On the nanometre, and within the board units KiCad keeps: it
        // clamps a larger value as it reads it (`parseBoardUnits`).
        Some(value) => match value.as_f64() {
            Some(margin) if margin.is_finite() => {
                let nm = (margin * 1e6).round();
                if nm.abs() > super::solder_margins::BOARD_UNIT_LIMIT as f64 {
                    return Err(format!(
                        "solder_mask_margin_mm {margin} mm is beyond the largest length KiCad \
                         keeps, about 2147 mm"
                    ));
                }
                Some(copperpour_ipc::builders::nm_to_mm(nm as i64))
            }
            _ => {
                return Err(
                    "solder_mask_margin_mm must be a number, or 'inherited' for none of the \
                     shape's own"
                        .to_string(),
                );
            }
        },
    };
    if margin_given && solder_mask != Some(true) {
        return Err("solder_mask_margin_mm needs solder_mask true".to_string());
    }
    Ok(ShapeMask {
        solder_mask,
        margin_mm,
        margin_given,
    })
}

impl Point {
    pub fn validate(self, field: &str) -> Result<(), String> {
        if self.x.is_finite() && self.y.is_finite() {
            Ok(())
        } else {
            Err(format!("{field} coordinates must be finite"))
        }
    }
}

pub fn validate_stroke(width_mm: f64, fill: Option<&Fill>) -> Result<(), String> {
    if !width_mm.is_finite() || width_mm < 0.0 {
        return Err("stroke_width_mm must be finite and non-negative".to_string());
    }
    if width_mm == 0.0 && !matches!(fill, Some(Fill::Solid)) {
        return Err("an unfilled graphic requires a positive stroke_width_mm".to_string());
    }
    Ok(())
}

fn points_differ(a: Point, b: Point) -> bool {
    a.x != b.x || a.y != b.y
}

impl FootprintGraphic {
    /// Check a graphic given by a caller, after dropping a polygon's last
    /// point when it repeats its first: `set_footprint_graphics`, a custom
    /// pad's `custom_shape` and the other inputs take an outline either way.
    pub fn validate_and_normalize(&mut self) -> Result<(), String> {
        if let Self::Poly { points, .. } = self
            && points.len() > 1
            && points.first() == points.last()
        {
            points.pop();
        }
        self.validate_as_read()
    }

    /// The checks of [`Self::validate_and_normalize`] without its
    /// normalization, for a graphic read from a library or board: a polygon
    /// keeps a last point that repeats its first, as KiCad wrote it, so the
    /// footprint sent to KiCad matches its library (#1216, as #949 did for
    /// footprint graphics).
    pub fn validate_as_read(&self) -> Result<(), String> {
        match self {
            Self::Line {
                start,
                end,
                stroke_width_mm,
            } => {
                start.validate("start")?;
                end.validate("end")?;
                validate_stroke(*stroke_width_mm, None)?;
                if !points_differ(*start, *end) {
                    return Err("line start and end must differ".to_string());
                }
            }
            Self::Arc {
                start,
                mid,
                end,
                stroke_width_mm,
            } => {
                start.validate("start")?;
                mid.validate("mid")?;
                end.validate("end")?;
                validate_stroke(*stroke_width_mm, None)?;
                if !points_differ(*start, *mid)
                    || !points_differ(*mid, *end)
                    || !points_differ(*start, *end)
                {
                    return Err("arc start, mid, and end must be distinct".to_string());
                }
                let twice_area =
                    (mid.x - start.x) * (end.y - start.y) - (mid.y - start.y) * (end.x - start.x);
                if twice_area.abs() <= f64::EPSILON {
                    return Err("arc start, mid, and end must not be collinear".to_string());
                }
            }
            Self::Rect {
                start,
                end,
                stroke_width_mm,
                fill,
            } => {
                start.validate("start")?;
                end.validate("end")?;
                validate_stroke(*stroke_width_mm, Some(fill))?;
                if start.x == end.x || start.y == end.y {
                    return Err("rectangle width and height must be positive".to_string());
                }
            }
            Self::Circle {
                center,
                radius_mm,
                stroke_width_mm,
                fill,
            } => {
                center.validate("center")?;
                validate_stroke(*stroke_width_mm, Some(fill))?;
                if !radius_mm.is_finite() || *radius_mm <= 0.0 {
                    return Err("radius_mm must be finite and positive".to_string());
                }
                if !(center.x + *radius_mm).is_finite() {
                    return Err("circle end point must remain finite".to_string());
                }
            }
            Self::Poly {
                points,
                stroke_width_mm,
                fill,
            } => {
                validate_stroke(*stroke_width_mm, Some(fill))?;
                for (index, point) in points.iter().copied().enumerate() {
                    point.validate(&format!("points[{index}]"))?;
                }
                if points.len() < 3 {
                    return Err("polygon requires at least three points".to_string());
                }
                let mut distinct = Vec::new();
                for point in points.iter().copied() {
                    if !distinct.contains(&point) {
                        distinct.push(point);
                    }
                }
                if distinct.len() < 3 {
                    return Err("polygon requires at least three distinct points".to_string());
                }
            }
        }
        Ok(())
    }
}

fn point_clause(tag: &str, point: Point) -> String {
    format!("({tag} {} {})", fmt_f64(point.x), fmt_f64(point.y))
}

fn stroke_clause(width_mm: f64) -> String {
    format!("(stroke (width {}) (type solid))", fmt_f64(width_mm))
}

/// A user text as KiCad 10 writes one (`PCB_IO_KICAD_SEXPR::format( const
/// PCB_TEXT* )`): its angle always, its UUID after the layer, and on a back
/// layer mirrored, as `create_footprint` writes its fields.
fn text_sexp(text: &FootprintText, layer: &str, id: &str) -> String {
    use copperpour_ipc::builders::{mm_to_nm, nm_to_mm};
    // KiCad's default footprint text size, as `create_footprint` writes its fields.
    let FontSize { height, width } = text.font_size_mm.unwrap_or(FontSize {
        height: 1.0,
        width: 1.0,
    });
    // Written always: Copperpour's placement and refresh read a footprint
    // text's thickness. The default is what KiCad draws for a text without
    // one, `GetPenSizeForNormal`: an eighth of the smaller side.
    let thickness = text
        .thickness_mm
        .unwrap_or_else(|| nm_to_mm((mm_to_nm(height.min(width)) as f64 / 8.0).round() as i64));
    let justify = if layer.starts_with("B.") {
        " (justify mirror)"
    } else {
        ""
    };
    text_with(
        text,
        text.rotation.unwrap_or(0.0),
        &format!(" (layer \"{layer}\") {id}"),
        &format!(
            "(size {} {}) (thickness {})",
            fmt_f64(height),
            fmt_f64(width),
            fmt_f64(thickness)
        ),
        justify,
    )
}

/// The user text `old` moved and rewritten from `text`: its position and
/// text, and the angle, glyph size and thickness the item gives. Every other
/// clause, and each of those three the item leaves out, is kept as written,
/// so its layer, ID, visibility, justification and font style stay; a
/// `render_cache` of the old position is dropped for KiCad to rebuild.
fn rewritten_text(text: &FootprintText, old: &str) -> Result<String, FootprintGraphicsError> {
    let node = parse_sexp(old).map_err(|error| invalid("footprint_path", error.to_string()))?;
    let at = node.find("at");
    let effects_node = node.find("effects");
    let bare_keyword = [
        (Some(&node), 3),
        (effects_node, 1),
        (effects_node.and_then(|effects| effects.find("font")), 1),
    ]
    .into_iter()
    .any(|(node, start)| {
        node.and_then(SexpNode::children)
            .unwrap_or_default()
            .iter()
            .skip(start)
            .any(|item| item.as_str().is_some())
    });
    let legacy_unlocked = at
        .and_then(SexpNode::children)
        .unwrap_or_default()
        .iter()
        .skip(3)
        .any(|item| item.as_str() == Some("unlocked"));
    if bare_keyword || legacy_unlocked {
        return Err(invalid(
            "footprint_path",
            "user text has bare legacy keywords; run upgrade_library on the containing \
             .pretty directory with dry_run: false, then inspect the footprint again",
        ));
    }

    let effects = child_clause(old, "fp_text", "effects");
    let font = effects.and_then(|effects| child_clause(effects, "effects", "font"));
    let angle = text
        .rotation
        .or_else(|| at.and_then(|at| at.get_f64(3)))
        .unwrap_or(0.0);
    let kept = |name| font.and_then(|font| child_clause(font, "font", name));
    let size = text
        .font_size_mm
        .map(|FontSize { height, width }| format!("(size {} {})", fmt_f64(height), fmt_f64(width)))
        .or_else(|| kept("size").map(str::to_string));
    let thickness = text
        .thickness_mm
        .map(|thickness| format!("(thickness {})", fmt_f64(thickness)))
        .or_else(|| kept("thickness").map(str::to_string));
    let font = format!(
        "{}{}",
        [size, thickness]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" "),
        other_clauses(font, "font", &["size", "thickness"])
    );
    Ok(text_with(
        text,
        angle,
        &other_clauses(Some(old), "fp_text", &["at", "effects", "render_cache"]),
        &font,
        &other_clauses(effects, "effects", &["font"]),
    ))
}

/// The direct child lists of the `list` block `block`, with their heads.
fn clauses<'a>(block: &'a str, list: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    find_direct_child_blocks(block, list)
        .into_iter()
        .map(move |(start, end)| {
            let child = &block[start..end];
            (
                child[1..].split_whitespace().next().unwrap_or_default(),
                child,
            )
        })
}

fn child_clause<'a>(block: &'a str, list: &str, name: &str) -> Option<&'a str> {
    clauses(block, list)
        .find(|(head, _)| *head == name)
        .map(|(_, child)| child)
}

/// Each clause of `block` not named in `except`, after a space.
fn other_clauses(block: Option<&str>, list: &str, except: &[&str]) -> String {
    block
        .into_iter()
        .flat_map(|block| clauses(block, list))
        .filter(|(head, _)| !except.contains(head))
        .map(|(_, child)| format!(" {child}"))
        .collect()
}

/// `(fp_text user …)` from `text` at `angle`, with `top` after its position,
/// `font` in its font and `effects` after the font.
fn text_with(text: &FootprintText, angle: f64, top: &str, font: &str, effects: &str) -> String {
    format!(
        "(fp_text user {} (at {} {} {}){top} (effects (font {font}){effects}))",
        copperpour_sexp::title_block::quote(&text.text),
        fmt_f64(text.at.x),
        fmt_f64(text.at.y),
        fmt_f64(angle),
    )
}

fn serialize_graphics(
    layer: &str,
    graphics: &[FootprintItem],
    indent: &str,
    preserved_id: Option<&IdTag>,
) -> String {
    let mut output = String::new();
    // Preserve the original item's uuid/tstamp only on a 1-for-1 replacement;
    // assigning the same ID to multiple primitives would create duplicate UUIDs.
    let preserved = match (preserved_id, graphics.len()) {
        (Some(id), 1) => Some(id.as_clause()),
        _ => None,
    };
    let id_suffix = preserved
        .as_ref()
        .map(|clause| format!(" {clause}"))
        .unwrap_or_default();
    for item in graphics {
        output.push('\n');
        output.push_str(indent);
        let (graphic, mask) = match item {
            FootprintItem::Shape(graphic, mask) => (graphic, *mask),
            FootprintItem::Text(text) => {
                // A new text gets an ID, so it can be selected by item_id.
                let id = preserved
                    .clone()
                    .unwrap_or_else(|| format!("(uuid \"{}\")", new_uuid()));
                output.push_str(&text_sexp(text, layer, &id));
                continue;
            }
        };
        // The layer clause, and the mask margin after it, as KiCad writes a
        // shape (`PCB_IO_KICAD_SEXPR::format( const PCB_SHAPE* )`):
        // `(layers "F.Cu" "F.Mask")` when the mask is open over the copper.
        // prepare_mutation has checked that the layer has a mask layer.
        let layer_clause = match mask_layer_of(layer).filter(|_| mask.opens()) {
            Some(mask_layer) => {
                let margin = mask
                    .margin_mm
                    .map(|margin| format!(" (solder_mask_margin {})", fmt_f64(margin)))
                    .unwrap_or_default();
                format!("(layers \"{layer}\" \"{mask_layer}\"){margin}")
            }
            None => format!("(layer \"{layer}\")"),
        };
        match graphic {
            FootprintGraphic::Line {
                start,
                end,
                stroke_width_mm,
            } => output.push_str(&format!(
                "(fp_line {} {} {} {layer_clause}{id_suffix})",
                point_clause("start", *start),
                point_clause("end", *end),
                stroke_clause(*stroke_width_mm),
            )),
            FootprintGraphic::Arc {
                start,
                mid,
                end,
                stroke_width_mm,
            } => output.push_str(&format!(
                "(fp_arc {} {} {} {} {layer_clause}{id_suffix})",
                point_clause("start", *start),
                point_clause("mid", *mid),
                point_clause("end", *end),
                stroke_clause(*stroke_width_mm),
            )),
            FootprintGraphic::Rect {
                start,
                end,
                stroke_width_mm,
                fill,
            } => output.push_str(&format!(
                "(fp_rect {} {} {} (fill {}) {layer_clause}{id_suffix})",
                point_clause("start", *start),
                point_clause("end", *end),
                stroke_clause(*stroke_width_mm),
                fill.as_kicad(),
            )),
            FootprintGraphic::Circle {
                center,
                radius_mm,
                stroke_width_mm,
                fill,
            } => {
                let end = Point {
                    x: center.x + radius_mm,
                    y: center.y,
                };
                output.push_str(&format!(
                    "(fp_circle {} {} {} (fill {}) {layer_clause}{id_suffix})",
                    point_clause("center", *center),
                    point_clause("end", end),
                    stroke_clause(*stroke_width_mm),
                    fill.as_kicad(),
                ));
            }
            FootprintGraphic::Poly {
                points,
                stroke_width_mm,
                fill,
            } => {
                let points = points
                    .iter()
                    .map(|point| point_clause("xy", *point))
                    .collect::<Vec<_>>()
                    .join(" ");
                output.push_str(&format!(
                    "(fp_poly (pts {points}) {} (fill {}) {layer_clause}{id_suffix})",
                    stroke_clause(*stroke_width_mm),
                    fill.as_kicad(),
                ));
            }
        }
    }
    output
}

fn invalid(field: &str, reason: impl Into<String>) -> FootprintGraphicsError {
    FootprintGraphicsError::InvalidArgument {
        field: field.to_string(),
        reason: reason.into(),
    }
}

/// Every shape is listed and selected; [`FootprintGraphic`] has those that can
/// be written.
fn is_supported_graphic(tag: &str) -> bool {
    crate::tools::FOOTPRINT_SHAPES.contains(&tag)
}

fn child_indent(source: &str, start: usize) -> String {
    let line_start = source[..start].rfind('\n').map_or(0, |index| index + 1);
    let indent = &source[line_start..start];
    if !indent.is_empty()
        && indent
            .chars()
            .all(|character| matches!(character, ' ' | '\t'))
    {
        indent.to_string()
    } else {
        "  ".to_string()
    }
}

struct SelectedGraphic {
    range: (usize, usize),
    id_tag: Option<IdTag>,
    layer: String,
    solder_mask: bool,
    /// Its own solder mask margin, when its mask is open and it has one.
    solder_mask_margin: Option<f64>,
    /// The block of a selected user text, whose other clauses a replace keeps.
    text_block: Option<(usize, usize)>,
}

fn prepare_mutation(
    source: &str,
    selector: GraphicsSelector<'_>,
    mode: GraphicsMode,
    graphics: &[FootprintItem],
) -> Result<PreparedMutation, FootprintGraphicsError> {
    match selector {
        GraphicsSelector::Layer(layer) => {
            if !copperpour_sexp::layers::is_canonical_name(layer) {
                return Err(invalid("selector.layer", "not a canonical KiCad layer"));
            }
        }
        // handle_set_footprint_graphics refuses an empty item_id or text and
        // append with either before the file is read.
        GraphicsSelector::ItemId(_) | GraphicsSelector::Text(_) => {}
    }
    let tree = crate::tools::parse_footprint(source)
        .map_err(|error| invalid("footprint_path", format!("invalid S-expression: {error}")))?;
    if tree.head() != Some("footprint") {
        return Err(invalid(
            "footprint_path",
            crate::tools::footprint_root_reason(tree.head()),
        ));
    }

    let direct_children = find_direct_child_blocks(source, "footprint");
    let mut selected = Vec::new();
    let mut group_members = Vec::new();
    let mut insertion_anchor = None;
    for (start, end) in direct_children {
        let block = &source[start..end];
        let Ok(node) = copperpour_sexp::parse_sexp(block) else {
            return Err(invalid(
                "footprint_path",
                "contains an invalid top-level item",
            ));
        };
        let Some(tag) = node.head() else {
            continue;
        };
        if insertion_anchor.is_none() && matches!(tag, "pad" | "group" | "model") {
            insertion_anchor =
                find_block_with_leading_whitespace(source, start).map(|range| range.0);
        }
        if tag == "group"
            && let Some(members) = node.find("members").and_then(|members| members.children())
        {
            group_members.extend(
                members
                    .iter()
                    .skip(1)
                    .filter_map(|member| member.as_str())
                    .map(str::to_string),
            );
        }
        let is_text = is_user_text(&node);
        if !is_supported_graphic(tag) && !is_text {
            continue;
        }
        let id_tag = extract_id_tag(&node);
        // A graphic without any layer clause is skipped by a layer selector, as
        // before; one whose layer list can't be read is refused, so a selector
        // never leaves part of a layer's copper behind unreported (#1187).
        let item_layer = match graphic_layer(&node) {
            Ok(item_layer) => Some(item_layer),
            Err(error) if node.find("layers").is_some() => return Err(error),
            Err(_) => None,
        };
        let matches = match selector {
            GraphicsSelector::Layer(layer) => {
                !is_text && item_layer.as_ref().is_some_and(|item| item.layer == layer)
            }
            GraphicsSelector::ItemId(target_id) => {
                id_tag.as_ref().is_some_and(|id| id.value() == target_id)
            }
            GraphicsSelector::Text(target) => {
                is_text && node.get(2).and_then(|text| text.as_str()) == Some(target)
            }
        };
        if matches {
            let range = find_block_with_leading_whitespace(source, start)
                .ok_or_else(|| invalid("footprint_path", "contains an unbalanced graphic"))?;
            let GraphicLayer { layer, solder_mask } = match item_layer {
                Some(item_layer) => item_layer,
                None => graphic_layer(&node)?,
            };
            let solder_mask_margin = graphic_solder_mask_margin(&node, solder_mask)?;
            selected.push(SelectedGraphic {
                range,
                id_tag,
                layer,
                solder_mask,
                solder_mask_margin,
                text_block: is_text.then_some((start, end)),
            });
        }
    }

    let single = match selector {
        GraphicsSelector::Layer(_) => None,
        GraphicsSelector::ItemId(target) => Some(("item_id", target)),
        GraphicsSelector::Text(target) => Some(("text", target)),
    };
    if let Some((key, target)) = single {
        if selected.is_empty() {
            return Err(FootprintGraphicsError::StaleTarget {
                target: target.to_string(),
                reason: format!(
                    "no supported graphic or user text with {key} '{target}' in footprint"
                ),
            });
        }
        if selected.len() > 1 {
            if matches!(selector, GraphicsSelector::Text(_)) {
                let candidates = selected
                    .iter()
                    .map(|item| match &item.id_tag {
                        Some(id) => id.value().to_owned(),
                        None => {
                            let block = &source[item.range.0..item.range.1];
                            let at =
                                child_clause(block, "fp_text", "at").unwrap_or("(at unavailable)");
                            format!("{} {at}", item.layer)
                        }
                    })
                    .collect();
                return Err(FootprintGraphicsError::AmbiguousText {
                    target: target.to_owned(),
                    candidates,
                });
            }
            return Err(FootprintGraphicsError::Conflict(format!(
                "multiple graphics match {key} '{target}'"
            )));
        }
    }

    if !matches!(mode, GraphicsMode::Append)
        && let Some(item_id) = selected
            .iter()
            .filter_map(|item| item.id_tag.as_ref().map(IdTag::value))
            .find(|item_id| group_members.iter().any(|member| member == item_id))
    {
        return Err(FootprintGraphicsError::Conflict(format!(
            "selected graphic '{item_id}' is referenced by a footprint group"
        )));
    }

    let effective_layer = match selector {
        GraphicsSelector::Layer(layer) => layer.to_string(),
        GraphicsSelector::ItemId(_) | GraphicsSelector::Text(_) => selected[0].layer.clone(),
    };
    // A mask opening is on outer copper only: KiCad keeps the flag of a shape
    // on another layer false (`PCB_SHAPE::SetLayerSet`, `pcb_shape.cpp`).
    if !matches!(mode, GraphicsMode::Delete)
        && mask_layer_of(&effective_layer).is_none()
        && graphics
            .iter()
            .any(|item| matches!(item, FootprintItem::Shape(_, mask) if mask.opens()))
    {
        return Err(invalid(
            "graphics",
            format!("solder_mask is for graphics on F.Cu or B.Cu; these go on {effective_layer}"),
        ));
    }
    // Replacing copper whose mask is open with graphics that do not say
    // whether theirs is would close the opening unasked: each must say.
    if matches!(mode, GraphicsMode::Replace)
        && let Some(masked) = selected.iter().find(|item| item.solder_mask)
        && graphics.iter().any(
            |item| !matches!(item, FootprintItem::Shape(_, mask) if mask.solder_mask.is_some()),
        )
    {
        let name = masked.id_tag.as_ref().map_or_else(
            || "a graphic".to_string(),
            |id| format!("graphic '{}'", id.value()),
        );
        return Err(invalid(
            "graphics",
            format!(
                "{name} on {} has its solder mask open; replace it with shapes only, each with \
                 solder_mask (true keeps an opening over it, false closes it): a text takes \
                 no solder_mask",
                masked.layer
            ),
        ));
    }
    // Nor may a replacement that keeps the opening drop its own margin
    // unasked: each one with solder_mask true gives a margin, or `inherited`.
    if matches!(mode, GraphicsMode::Replace)
        && let Some((masked, margin)) = selected
            .iter()
            .find_map(|item| item.solder_mask_margin.map(|margin| (item, margin)))
        && graphics.iter().any(
            |item| matches!(item, FootprintItem::Shape(_, mask) if mask.opens() && !mask.margin_given),
        )
    {
        let name = masked.id_tag.as_ref().map_or_else(
            || "a graphic".to_string(),
            |id| format!("graphic '{}'", id.value()),
        );
        return Err(invalid(
            "graphics",
            format!(
                "{name} on {} has its own solder mask margin ({} mm); give each replacement \
                 shape with solder_mask true solder_mask_margin_mm ({} keeps it, 'inherited' \
                 takes the footprint's or board's)",
                masked.layer,
                fmt_f64(margin),
                fmt_f64(margin)
            ),
        ));
    }

    let preserved_id = match (single, selected.as_slice(), graphics.len()) {
        (Some(_), [item], 1) => item.id_tag.as_ref(),
        _ => None,
    };

    let indent = selected
        .first()
        .map(|item| {
            let block_start = find_balanced_block(source, item.range.0)
                .map(|range| range.0)
                .unwrap_or(item.range.0);
            child_indent(source, block_start)
        })
        .or_else(|| {
            insertion_anchor.map(|anchor| {
                let block_start = find_balanced_block(source, anchor)
                    .map(|range| range.0)
                    .unwrap_or(anchor);
                child_indent(source, block_start)
            })
        })
        .unwrap_or_else(|| "  ".to_string());
    let serialized = match (selected.as_slice(), graphics) {
        (
            [
                SelectedGraphic {
                    text_block: Some((start, end)),
                    ..
                },
            ],
            [FootprintItem::Text(text)],
        ) => format!("\n{indent}{}", rewritten_text(text, &source[*start..*end])?),
        _ => serialize_graphics(&effective_layer, graphics, &indent, preserved_id),
    };
    let matched_count = selected.len();
    let added_count = if matches!(mode, GraphicsMode::Delete) {
        0
    } else {
        graphics.len()
    };

    let mut edits = Vec::new();
    match mode {
        GraphicsMode::Replace => {
            if let Some((first, rest)) = selected.split_first() {
                edits.push(SexpEdit::replace(first.range.0, first.range.1, serialized));
                edits.extend(
                    rest.iter()
                        .map(|item| SexpEdit::delete(item.range.0, item.range.1)),
                );
            } else if !serialized.is_empty() {
                let root_end = crate::tools::footprint_span(source)
                    .map(|range| range.1 - 1)
                    .ok_or_else(|| invalid("footprint_path", "unbalanced footprint root"))?;
                edits.push(SexpEdit::insert(
                    insertion_anchor.unwrap_or(root_end),
                    serialized,
                ));
            }
        }
        GraphicsMode::Append => {
            if !serialized.is_empty() {
                let root_end = crate::tools::footprint_span(source)
                    .map(|range| range.1 - 1)
                    .ok_or_else(|| invalid("footprint_path", "unbalanced footprint root"))?;
                let offset = selected
                    .last()
                    .map(|item| item.range.1)
                    .or(insertion_anchor)
                    .unwrap_or(root_end);
                edits.push(SexpEdit::insert(offset, serialized));
            }
        }
        GraphicsMode::Delete => {
            edits.extend(
                selected
                    .iter()
                    .map(|item| SexpEdit::delete(item.range.0, item.range.1)),
            );
        }
    }

    // In the footprint's line ending (#1513).
    let replacement = apply_edits(source.to_string(), edits_as_written_into(edits, source));
    let parsed = crate::tools::parse_footprint(&replacement)
        .map_err(|error| invalid("graphics", format!("replacement does not parse: {error}")))?;
    if parsed.head() != Some("footprint") {
        return Err(FootprintGraphicsError::Conflict(
            "replacement changed the footprint root".to_string(),
        ));
    }

    Ok(PreparedMutation {
        replacement,
        layer: effective_layer,
        matched_count,
        added_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    const OLD_FOOTPRINT: &str = r#"(footprint "Fixture" (version 20221018) (generator pcbnew)
  (layer "F.Cu")
  (fp_line (start -1 -1) (end 1 -1)
    (stroke (width 0.1) (type solid)) (layer "F.SilkS")
    (tstamp 10000000-0000-4000-8000-000000000001))
  (fp_poly
    (pts (xy 0 0) (xy 2 0) (xy 2 2))
    (stroke (width 0.05) (type solid)) (fill none) (layer "B.CrtYd")
    (tstamp 20000000-0000-4000-8000-000000000001))
  (fp_text user "KEEP ON B.CrtYd" (at 0 0) (layer "B.CrtYd")
    (effects (font (size 1 1)))
    (tstamp 30000000-0000-4000-8000-000000000001))
  (fp_poly
    (pts (xy 3 3) (xy 4 3) (xy 4 4))
    (stroke (width 0.05) (type solid)) (fill none) (layer "B.CrtYd")
    (tstamp 20000000-0000-4000-8000-000000000002))
  (pad "1" thru_hole circle (at 0 0) (size 1.8 1.8) (drill 1)
    (layers "*.Cu" "*.Mask")
    (tstamp 40000000-0000-4000-8000-000000000001))
  (model "KEEP.step"
    (offset (xyz 0 0 0))
    (scale (xyz 1 1 1))
    (rotate (xyz 0 0 0)))
)
"#;

    use copperpour_tool_api::test_support::test_ctx;

    use copperpour_tool_api::test_support::result_json as result_body;

    #[test]
    fn graphics_write_failure_distinguishes_storage_limits_from_unexpected_io() {
        use std::io::ErrorKind;
        let path = std::path::Path::new("Part.kicad_mod");
        for (kind, remedy) in [
            (ErrorKind::ReadOnlyFilesystem, "writable library"),
            (ErrorKind::StorageFull, "Free space"),
            (ErrorKind::QuotaExceeded, "Free space"),
        ] {
            let result = graphics_write_failure(path, SexpError::Io(kind.into())).unwrap();
            let body = result_body(&result);
            assert!(result.is_error);
            assert_eq!(body["error"]["kind"], "plan_blocked");
            assert!(body["message"].as_str().unwrap().contains(remedy));
        }
        let unexpected = SexpError::Io(ErrorKind::Other.into());
        assert!(graphics_write_failure(path, unexpected).is_err());
    }

    #[test]
    fn graphics_write_failure_recognizes_sharing_violations_only_on_windows() {
        let path = std::path::Path::new("Part.kicad_mod");
        let error = SexpError::Io(std::io::Error::from_raw_os_error(32));
        let result = graphics_write_failure(path, error);
        #[cfg(windows)]
        {
            let result = result.unwrap();
            assert!(result.is_error);
            let body = result_body(&result);
            assert_eq!(body["error"]["kind"], "plan_blocked");
            assert!(
                body["message"]
                    .as_str()
                    .unwrap()
                    .contains("Close the program")
            );
        }
        #[cfg(not(windows))]
        assert!(result.is_err());
    }

    #[test]
    fn serializes_every_supported_primitive_as_a_footprint_graphic() {
        let graphics = parse_graphics(&json!([
            {
                "type": "line",
                "start": {"x": 0.0, "y": 1.0},
                "end": {"x": 2.0, "y": 3.0},
                "stroke_width_mm": 0.05
            },
            {
                "type": "arc",
                "start": {"x": 0.0, "y": 0.0},
                "mid": {"x": 1.0, "y": 1.0},
                "end": {"x": 2.0, "y": 0.0},
                "stroke_width_mm": 0.05
            },
            {
                "type": "rect",
                "start": {"x": -1.0, "y": -2.0},
                "end": {"x": 3.0, "y": 4.0},
                "stroke_width_mm": 0.05,
                "fill": "none"
            },
            {
                "type": "circle",
                "center": {"x": 1.0, "y": 2.0},
                "radius_mm": 1.5,
                "stroke_width_mm": 0.05,
                "fill": "solid"
            },
            {
                "type": "poly",
                "points": [
                    {"x": 0.0, "y": 0.0},
                    {"x": 2.0, "y": 0.0},
                    {"x": 2.0, "y": 1.0}
                ],
                "stroke_width_mm": 0.05,
                "fill": "none"
            }
        ]))
        .expect("valid graphics");

        let output = serialize_graphics("B.CrtYd", &graphics, "  ", None);

        for tag in ["fp_line", "fp_arc", "fp_rect", "fp_circle", "fp_poly"] {
            assert!(
                output.contains(&format!("({tag}")),
                "missing {tag}:\n{output}"
            );
        }
        assert_eq!(output.matches("(layer \"B.CrtYd\")").count(), 5);
        assert_eq!(output.matches("(stroke (width 0.05)").count(), 5);
        assert_eq!(output.matches("(fill none)").count(), 2);
        assert_eq!(output.matches("(fill solid)").count(), 1);
        assert!(
            copperpour_sexp::parse_sexp(&format!("(footprint \"T\" (layer \"F.Cu\"){output}\n)"))
                .is_ok()
        );
    }

    #[test]
    fn rejects_invalid_or_invisible_geometry() {
        let invalid = [
            json!([{
                "type": "line",
                "start": {"x": 0.0, "y": 0.0},
                "end": {"x": 1.0, "y": 1.0},
                "stroke_width_mm": -0.05
            }]),
            json!([{
                "type": "line",
                "start": {"x": 0.0, "y": 0.0},
                "end": {"x": 0.0, "y": 0.0},
                "stroke_width_mm": 0.05
            }]),
            json!([{
                "type": "rect",
                "start": {"x": 0.0, "y": 0.0},
                "end": {"x": 0.0, "y": 1.0},
                "stroke_width_mm": 0.05,
                "fill": "none"
            }]),
            json!([{
                "type": "circle",
                "center": {"x": 0.0, "y": 0.0},
                "radius_mm": 0.0,
                "stroke_width_mm": 0.05,
                "fill": "none"
            }]),
            json!([{
                "type": "arc",
                "start": {"x": 0.0, "y": 0.0},
                "mid": {"x": 1.0, "y": 1.0},
                "end": {"x": 2.0, "y": 2.0},
                "stroke_width_mm": 0.05
            }]),
            json!([{
                "type": "poly",
                "points": [
                    {"x": 0.0, "y": 0.0},
                    {"x": 1.0, "y": 0.0},
                    {"x": 0.0, "y": 0.0}
                ],
                "stroke_width_mm": 0.05,
                "fill": "none"
            }]),
            json!([{
                "type": "poly",
                "points": [
                    {"x": 0.0, "y": 0.0},
                    {"x": 1.0, "y": 0.0},
                    {"x": 1.0, "y": 1.0}
                ],
                "stroke_width_mm": 0.0,
                "fill": "none"
            }]),
        ];

        for value in invalid {
            assert!(parse_graphics(&value).is_err(), "accepted {value}");
        }

        let non_finite = json!([{
            "type": "circle",
            "center": {"x": 0.0, "y": 0.0},
            "radius_mm": 1.0,
            "stroke_width_mm": 0.05,
            "fill": "none"
        }]);
        let mut non_finite = non_finite;
        non_finite[0]["center"]["x"] = serde_json::Value::from(f64::INFINITY);
        assert!(parse_graphics(&non_finite).is_err());
    }

    #[test]
    fn rejects_a_circle_whose_derived_end_point_overflows() {
        let value = json!([{
            "type": "circle",
            "center": {"x": f64::MAX, "y": 0.0},
            "radius_mm": f64::MAX,
            "stroke_width_mm": 0.05,
            "fill": "none"
        }]);

        assert!(parse_graphics(&value).is_err());
    }

    #[test]
    fn normalizes_a_repeated_polygon_closing_point() {
        let graphics = parse_graphics(&json!([{
            "type": "poly",
            "points": [
                {"x": 0.0, "y": 0.0},
                {"x": 2.0, "y": 0.0},
                {"x": 2.0, "y": 1.0},
                {"x": 0.0, "y": 0.0}
            ],
            "stroke_width_mm": 0.05,
            "fill": "none"
        }]))
        .unwrap();

        let output = serialize_graphics("B.CrtYd", &graphics, "  ", None);
        assert_eq!(output.matches("(xy 0 0)").count(), 1, "{output}");
    }

    #[test]
    fn replace_changes_only_supported_graphics_on_the_selected_layer() {
        let graphics = parse_graphics(&json!([{
            "type": "poly",
            "points": [
                {"x": -8.695, "y": 3.615},
                {"x": -8.690, "y": 3.566},
                {"x": -8.650, "y": 3.500}
            ],
            "stroke_width_mm": 0.05,
            "fill": "none"
        }]))
        .unwrap();

        let prepared = prepare_mutation(
            OLD_FOOTPRINT,
            GraphicsSelector::Layer("B.CrtYd"),
            GraphicsMode::Replace,
            &graphics,
        )
        .unwrap();

        assert_eq!(prepared.matched_count, 2);
        assert_eq!(prepared.added_count, 1);
        assert_eq!(prepared.replacement.matches("(fp_poly").count(), 1);
        assert!(
            !prepared
                .replacement
                .contains("20000000-0000-4000-8000-000000000001")
        );
        assert!(
            !prepared
                .replacement
                .contains("20000000-0000-4000-8000-000000000002")
        );
        for unchanged in [
            r#"(fp_line (start -1 -1) (end 1 -1)
    (stroke (width 0.1) (type solid)) (layer "F.SilkS")
    (tstamp 10000000-0000-4000-8000-000000000001))"#,
            r#"(fp_text user "KEEP ON B.CrtYd" (at 0 0) (layer "B.CrtYd")
    (effects (font (size 1 1)))
    (tstamp 30000000-0000-4000-8000-000000000001))"#,
            r#"(pad "1" thru_hole circle (at 0 0) (size 1.8 1.8) (drill 1)
    (layers "*.Cu" "*.Mask")
    (tstamp 40000000-0000-4000-8000-000000000001))"#,
            r#"(model "KEEP.step"
    (offset (xyz 0 0 0))
    (scale (xyz 1 1 1))
    (rotate (xyz 0 0 0)))"#,
        ] {
            assert!(
                prepared.replacement.contains(unchanged),
                "changed unrelated block:\n{unchanged}\n---\n{}",
                prepared.replacement
            );
        }
        assert!(copperpour_sexp::parse_sexp(&prepared.replacement).is_ok());
    }

    #[test]
    fn append_preserves_existing_graphics_and_accepts_two_polygons() {
        let graphics = parse_graphics(&json!([
            {
                "type": "poly",
                "points": [
                    {"x": 10.0, "y": 10.0},
                    {"x": 12.0, "y": 10.0},
                    {"x": 12.0, "y": 12.0}
                ],
                "stroke_width_mm": 0.05,
                "fill": "none"
            },
            {
                "type": "poly",
                "points": [
                    {"x": -10.0, "y": -10.0},
                    {"x": -12.0, "y": -10.0},
                    {"x": -12.0, "y": -12.0}
                ],
                "stroke_width_mm": 0.05,
                "fill": "none"
            }
        ]))
        .unwrap();

        let prepared = prepare_mutation(
            OLD_FOOTPRINT,
            GraphicsSelector::Layer("B.CrtYd"),
            GraphicsMode::Append,
            &graphics,
        )
        .unwrap();

        assert_eq!(prepared.matched_count, 2);
        assert_eq!(prepared.added_count, 2);
        assert_eq!(prepared.replacement.matches("(fp_poly").count(), 4);
        assert!(
            prepared
                .replacement
                .contains("20000000-0000-4000-8000-000000000001")
        );
        assert!(
            prepared
                .replacement
                .contains("20000000-0000-4000-8000-000000000002")
        );
        assert!(copperpour_sexp::parse_sexp(&prepared.replacement).is_ok());
    }

    #[test]
    fn delete_removes_only_selected_supported_graphics() {
        let prepared = prepare_mutation(
            OLD_FOOTPRINT,
            GraphicsSelector::Layer("B.CrtYd"),
            GraphicsMode::Delete,
            &[],
        )
        .unwrap();

        assert_eq!(prepared.matched_count, 2);
        assert_eq!(prepared.added_count, 0);
        assert!(!prepared.replacement.contains("(fp_poly"));
        assert!(
            prepared
                .replacement
                .contains(r#"(fp_text user "KEEP ON B.CrtYd""#)
        );
        assert!(prepared.replacement.contains("(pad \"1\""));
        assert!(prepared.replacement.contains("(model \"KEEP.step\""));
        assert!(copperpour_sexp::parse_sexp(&prepared.replacement).is_ok());
    }

    #[test]
    fn replace_without_a_match_inserts_before_pads_and_models() {
        let source = r#"(footprint "NoGraphics" (version 20221018) (generator pcbnew)
  (layer "F.Cu")
  (pad "1" thru_hole circle (at 0 0) (size 1.8 1.8) (drill 1)
    (layers "*.Cu" "*.Mask"))
  (model "KEEP.step")
)
"#;
        let graphics = parse_graphics(&json!([{
            "type": "circle",
            "center": {"x": 0.0, "y": 0.0},
            "radius_mm": 2.0,
            "stroke_width_mm": 0.05,
            "fill": "none"
        }]))
        .unwrap();

        let prepared = prepare_mutation(
            source,
            GraphicsSelector::Layer("B.CrtYd"),
            GraphicsMode::Replace,
            &graphics,
        )
        .unwrap();

        assert_eq!(prepared.matched_count, 0);
        assert!(
            prepared.replacement.find("(fp_circle").unwrap()
                < prepared.replacement.find("(pad \"1\"").unwrap(),
            "{}",
            prepared.replacement
        );
        assert!(copperpour_sexp::parse_sexp(&prepared.replacement).is_ok());
    }

    #[test]
    fn grouped_selected_graphics_are_not_deleted_in_old_or_new_syntax() {
        let old_group = OLD_FOOTPRINT.replace(
            "  (model \"KEEP.step\"",
            r#"  (group "owned" (id 50000000-0000-4000-8000-000000000001)
    (members
      20000000-0000-4000-8000-000000000001
    )
  )
  (model "KEEP.step""#,
        );
        let new_group = OLD_FOOTPRINT.replace(
            "  (model \"KEEP.step\"",
            r#"  (group "owned"
    (uuid "50000000-0000-4000-8000-000000000001")
    (members "20000000-0000-4000-8000-000000000002")
  )
  (model "KEEP.step""#,
        );

        for source in [old_group, new_group] {
            let error = prepare_mutation(
                &source,
                GraphicsSelector::Layer("B.CrtYd"),
                GraphicsMode::Delete,
                &[],
            )
            .unwrap_err();
            assert!(
                matches!(error, FootprintGraphicsError::Conflict(_)),
                "{error}"
            );
        }
    }

    #[test]
    fn rejects_non_footprint_roots_and_noncanonical_layers() {
        let graphics = parse_graphics(&json!([{
            "type": "line",
            "start": {"x": 0.0, "y": 0.0},
            "end": {"x": 1.0, "y": 1.0},
            "stroke_width_mm": 0.05
        }]))
        .unwrap();

        for (source, layer) in [
            ("(kicad_pcb (version 20240108))", "B.CrtYd"),
            (OLD_FOOTPRINT, "BottomCourtyard"),
        ] {
            assert!(matches!(
                prepare_mutation(
                    source,
                    GraphicsSelector::Layer(layer),
                    GraphicsMode::Replace,
                    &graphics
                ),
                Err(FootprintGraphicsError::InvalidArgument { .. })
            ));
        }
    }

    #[test]
    fn footprint_editing_exposes_the_atomic_graphics_schema() {
        let tool = crate::tools::footprint_editing::tools::<crate::tools::Standalone>()
            .into_iter()
            .find(|tool| tool.name == "set_footprint_graphics")
            .expect("footprint_editing must expose set_footprint_graphics");
        let schema = tool.input_schema;

        assert_eq!(
            schema["required"],
            json!(["footprint_path", "selector", "mode"])
        );
        assert_eq!(
            schema["properties"]["mode"]["enum"],
            json!(["append", "replace", "delete"])
        );
        assert_eq!(
            schema["properties"]["selector"]["oneOf"],
            json!([
                {"required": ["layer"]},
                {"required": ["item_id"]},
                {"required": ["text"]}
            ])
        );
        assert!(schema["properties"]["selector"]["properties"]["layer"].is_object());
        assert!(schema["properties"]["selector"]["properties"]["item_id"].is_object());
        assert!(schema["properties"]["selector"]["properties"]["text"].is_object());

        let variants = schema["properties"]["graphics"]["items"]["oneOf"]
            .as_array()
            .expect("graphics oneOf variants");
        let types = variants
            .iter()
            .map(|variant| {
                variant["properties"]["type"]["const"]
                    .as_str()
                    .expect("type const")
            })
            .collect::<Vec<_>>();
        assert_eq!(types, ["line", "arc", "rect", "circle", "poly", "text"]);

        let required = variants
            .iter()
            .map(|variant| variant["required"].clone())
            .collect::<Vec<_>>();
        assert_eq!(
            required,
            vec![
                json!(["type", "start", "end", "stroke_width_mm"]),
                json!(["type", "start", "mid", "end", "stroke_width_mm"]),
                json!(["type", "start", "end", "stroke_width_mm", "fill"]),
                json!(["type", "center", "radius_mm", "stroke_width_mm", "fill"]),
                json!(["type", "points", "stroke_width_mm", "fill"]),
                json!(["type", "text", "at"]),
            ]
        );
        // #1466: the description names each type's fields, and where the
        // layer comes from, since an item has none.
        for named in [
            "line takes start, end and stroke_width_mm",
            "circle center, radius_mm, stroke_width_mm and fill",
            "An item has no layer field: it goes on selector.layer",
        ] {
            assert!(tool.description.contains(named), "{named}");
        }
    }

    /// KiCad's own save of copper graphics with solder mask (#1187).
    const MASKED_COPPER: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/masked_copper_graphics_kicad10.kicad_mod"
    );
    const MASKED_F_CU: &str = "cb862730-5ca7-4d9e-bde4-d3a1253251c5";
    const MASKED_B_CU: &str = "7fee30f4-4bf4-4204-a99e-728cb756b078";
    const PLAIN_F_CU: &str = "f1a0f21b-a9e5-4fb9-8137-b18a278c5579";

    /// A copper graphic with solder mask is on its copper layer, with the
    /// flag and its own margin, as KiCad's `PCB_SHAPE::SetLayerSet` reads it.
    #[test]
    fn inspects_copper_graphics_with_solder_mask() {
        let polys = |filter| {
            inspect_graphics(MASKED_COPPER, filter)
                .unwrap()
                .into_iter()
                .filter(|info| info.graphic_type == "poly")
                .map(|info| {
                    (
                        info.item_id.unwrap(),
                        info.layer,
                        info.solder_mask,
                        info.solder_mask_margin_mm,
                    )
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            polys(None),
            [
                (PLAIN_F_CU.to_string(), "F.Cu".to_string(), None, None),
                (
                    MASKED_F_CU.to_string(),
                    "F.Cu".to_string(),
                    Some(true),
                    None
                ),
                (
                    MASKED_B_CU.to_string(),
                    "B.Cu".to_string(),
                    Some(true),
                    Some(0.05)
                ),
            ]
        );
        assert_eq!(polys(Some("F.Cu")).len(), 2);
        assert!(polys(Some("F.Mask")).is_empty());
        let json =
            serde_json::to_value(inspect_graphics(MASKED_COPPER, Some("B.Cu")).unwrap()).unwrap();
        assert_eq!(json[0]["solder_mask"], true, "{json}");
        assert_eq!(json[0]["solder_mask_margin_mm"], 0.05, "{json}");
        let silk = serde_json::to_value(inspect_graphics(MASKED_COPPER, Some("F.SilkS")).unwrap())
            .unwrap();
        assert!(silk[0].get("solder_mask").is_none(), "{silk}");
    }

    /// A layer selector and an item id find copper with solder mask; a delete
    /// removes it with the rest of the layer's graphics.
    #[test]
    fn selectors_find_copper_graphics_with_solder_mask() {
        let deleted = prepare_mutation(
            MASKED_COPPER,
            GraphicsSelector::Layer("F.Cu"),
            GraphicsMode::Delete,
            &[],
        )
        .unwrap();
        assert_eq!(deleted.matched_count, 2);
        assert!(!deleted.replacement.contains(MASKED_F_CU));
        assert!(!deleted.replacement.contains(PLAIN_F_CU));
        assert!(deleted.replacement.contains(MASKED_B_CU));
        assert!(deleted.replacement.contains("(pad \"1\""));

        let by_id = prepare_mutation(
            MASKED_COPPER,
            GraphicsSelector::ItemId(MASKED_B_CU),
            GraphicsMode::Delete,
            &[],
        )
        .unwrap();
        assert_eq!(by_id.matched_count, 1);
        assert_eq!(by_id.layer, "B.Cu");
        assert!(!by_id.replacement.contains(MASKED_B_CU));
        assert!(!by_id.replacement.contains("solder_mask_margin"));
        assert!(by_id.replacement.contains(MASKED_F_CU));
    }

    fn masked_rect(solder_mask: Option<bool>, margin_mm: Option<f64>) -> FootprintItem {
        FootprintItem::Shape(
            FootprintGraphic::Rect {
                start: Point { x: -1.0, y: 2.0 },
                end: Point { x: 1.0, y: 3.0 },
                stroke_width_mm: 0.0,
                fill: Fill::Solid,
            },
            ShapeMask {
                solder_mask,
                margin_mm,
                margin_given: margin_mm.is_some(),
            },
        )
    }

    /// A replace of copper whose mask is open needs each replacement shape to
    /// say whether its mask is open, so the opening never closes unasked.
    #[test]
    fn replacing_masked_copper_needs_each_shape_to_say_solder_mask() {
        for (selector, name) in [
            (GraphicsSelector::Layer("F.Cu"), MASKED_F_CU),
            (GraphicsSelector::ItemId(MASKED_B_CU), MASKED_B_CU),
        ] {
            // A text cannot say, so it cannot replace masked copper either; and
            // one shape that says is not enough when another does not.
            let text = FootprintItem::Text(FootprintText {
                text: "GND".to_string(),
                at: Point { x: 0.0, y: 0.0 },
                rotation: None,
                font_size_mm: None,
                thickness_mm: None,
            });
            for graphics in [
                vec![masked_rect(None, None)],
                vec![masked_rect(Some(true), None), masked_rect(None, None)],
                vec![masked_rect(Some(false), None), text],
            ] {
                let error =
                    prepare_mutation(MASKED_COPPER, selector, GraphicsMode::Replace, &graphics)
                        .expect_err("refused");
                match error {
                    FootprintGraphicsError::InvalidArgument { field, reason } => {
                        assert_eq!(field, "graphics");
                        assert!(reason.contains(name), "{reason}");
                        assert!(reason.contains("solder mask open"), "{reason}");
                    }
                    other => panic!("expected invalid_argument, got {other:?}"),
                }
            }
        }

        // true keeps an opening: one for one, with the graphic's uuid.
        let kept = prepare_mutation(
            MASKED_COPPER,
            GraphicsSelector::ItemId(MASKED_B_CU),
            GraphicsMode::Replace,
            &[masked_rect(Some(true), Some(0.1))],
        )
        .unwrap();
        let reread = inspect_graphics(&kept.replacement, Some("B.Cu")).unwrap();
        let rect = reread
            .iter()
            .find(|info| info.graphic_type == "rect")
            .expect("the replacement");
        assert_eq!(rect.item_id.as_deref(), Some(MASKED_B_CU));
        assert_eq!(
            (rect.solder_mask, rect.solder_mask_margin_mm),
            (Some(true), Some(0.1))
        );
        assert!(
            kept.replacement
                .contains("(layers \"B.Cu\" \"B.Mask\") (solder_mask_margin 0.1)")
        );

        // false closes it.
        let closed = prepare_mutation(
            MASKED_COPPER,
            GraphicsSelector::ItemId(MASKED_B_CU),
            GraphicsMode::Replace,
            &[masked_rect(Some(false), None)],
        )
        .unwrap();
        let reread = inspect_graphics(&closed.replacement, Some("B.Cu")).unwrap();
        assert_eq!(reread.len(), 1);
        assert_eq!(reread[0].solder_mask, None);
        assert!(!closed.replacement.contains("B.Mask"));

        // Plain copper needs no word on it.
        let plain = prepare_mutation(
            MASKED_COPPER,
            GraphicsSelector::ItemId(PLAIN_F_CU),
            GraphicsMode::Replace,
            &[masked_rect(None, None)],
        )
        .unwrap();
        assert_eq!(plain.matched_count, 1);
        assert!(plain.replacement.contains(MASKED_F_CU));
    }

    /// A new shape on outer copper opens its mask as KiCad writes one, its
    /// layer list and then its margin, and reads back with both.
    #[test]
    fn new_copper_shapes_open_the_solder_mask_as_kicad_writes_them() {
        for (layer, mask_layer) in [("F.Cu", "F.Mask"), ("B.Cu", "B.Mask")] {
            let appended = prepare_mutation(
                OLD_FOOTPRINT,
                GraphicsSelector::Layer(layer),
                GraphicsMode::Append,
                &[
                    masked_rect(Some(true), Some(0.05)),
                    masked_rect(Some(true), None),
                    masked_rect(Some(false), None),
                    masked_rect(None, None),
                ],
            )
            .unwrap();
            assert!(
                appended.replacement.contains(&format!(
                    "(fill solid) (layers \"{layer}\" \"{mask_layer}\") (solder_mask_margin 0.05) (uuid"
                )) || appended.replacement.contains(&format!(
                    "(fill solid) (layers \"{layer}\" \"{mask_layer}\") (solder_mask_margin 0.05))"
                )),
                "{}",
                appended.replacement
            );
            let rects: Vec<(Option<bool>, Option<f64>)> =
                inspect_graphics(&appended.replacement, Some(layer))
                    .unwrap()
                    .into_iter()
                    .filter(|info| info.graphic_type == "rect")
                    .map(|info| (info.solder_mask, info.solder_mask_margin_mm))
                    .collect();
            assert_eq!(
                rects,
                [
                    (Some(true), Some(0.05)),
                    (Some(true), None),
                    (None, None),
                    (None, None)
                ],
                "{layer}"
            );
        }
    }

    /// The mask opens over outer copper only; elsewhere solder_mask is
    /// refused, and false or no word is plain.
    #[test]
    fn solder_mask_off_outer_copper_is_refused() {
        for layer in ["F.SilkS", "In1.Cu", "F.Mask"] {
            let error = prepare_mutation(
                OLD_FOOTPRINT,
                GraphicsSelector::Layer(layer),
                GraphicsMode::Append,
                &[masked_rect(Some(true), None)],
            )
            .expect_err("refused");
            assert!(
                matches!(&error, FootprintGraphicsError::InvalidArgument { field, reason }
                    if field == "graphics" && reason.contains(layer)),
                "{layer}: {error:?}"
            );
            assert!(
                prepare_mutation(
                    OLD_FOOTPRINT,
                    GraphicsSelector::Layer(layer),
                    GraphicsMode::Append,
                    &[masked_rect(Some(false), None)],
                )
                .is_ok()
            );
        }
    }

    /// The handler's own parsing: a margin needs the mask, and text takes
    /// neither key.
    #[test]
    fn mask_arguments_are_checked_when_read() {
        let rect = json!({
            "type": "rect", "start": {"x": 0, "y": 0}, "end": {"x": 1, "y": 1},
            "stroke_width_mm": 0, "fill": "solid"
        });
        let with = |extra: serde_json::Value| {
            let mut item = rect.clone();
            for (key, value) in extra.as_object().unwrap() {
                item[key] = value.clone();
            }
            parse_graphics(&json!([item]))
        };
        assert!(with(json!({ "solder_mask": true, "solder_mask_margin_mm": -0.02 })).is_ok());
        // A margin on the nanometre KiCad keeps, or none of the shape's own.
        let mask_of = |extra: serde_json::Value| match with(extra).unwrap().remove(0) {
            FootprintItem::Shape(_, mask) => mask,
            FootprintItem::Text(_) => panic!("a shape"),
        };
        let rounded = mask_of(json!({ "solder_mask": true, "solder_mask_margin_mm": 0.0500004 }));
        assert_eq!(
            (rounded.margin_mm, rounded.margin_given),
            (Some(0.05), true)
        );
        let inherited =
            mask_of(json!({ "solder_mask": true, "solder_mask_margin_mm": "inherited" }));
        assert_eq!((inherited.margin_mm, inherited.margin_given), (None, true));
        assert!(with(json!({ "solder_mask": true, "solder_mask_margin_mm": -2147.48 })).is_ok());
        for (extra, reason) in [
            (
                json!({ "solder_mask": true, "solder_mask_margin_mm": 2147.49 }),
                "beyond the largest length KiCad keeps",
            ),
            (
                json!({ "solder_mask_margin_mm": "inherited" }),
                "needs solder_mask true",
            ),
            (
                json!({ "solder_mask_margin_mm": 0.05 }),
                "needs solder_mask true",
            ),
            (
                json!({ "solder_mask": false, "solder_mask_margin_mm": 0.05 }),
                "needs solder_mask true",
            ),
            (json!({ "solder_mask": "yes" }), "true or false"),
            (
                json!({ "solder_mask": true, "solder_mask_margin_mm": "0.05" }),
                "a number, or 'inherited'",
            ),
        ] {
            let error = with(extra.clone()).expect_err("refused");
            assert!(error.contains(reason), "{extra}: {error}");
        }
        let text =
            json!([{ "type": "text", "text": "GND", "at": {"x": 0, "y": 0}, "solder_mask": true }]);
        assert!(parse_graphics(&text).unwrap_err().contains("not text"));
    }

    /// A replacement that keeps the opening of copper with its own margin
    /// says what becomes of the margin: a value keeps or changes it,
    /// `inherited` drops it. Closing the opening needs no margin.
    #[test]
    fn keeping_an_opening_needs_the_margin_when_the_copper_has_one() {
        for selector in [
            GraphicsSelector::ItemId(MASKED_B_CU),
            GraphicsSelector::Layer("B.Cu"),
        ] {
            let error = prepare_mutation(
                MASKED_COPPER,
                selector,
                GraphicsMode::Replace,
                &[
                    masked_rect(Some(true), Some(0.1)),
                    masked_rect(Some(true), None),
                ],
            )
            .expect_err("refused");
            match error {
                FootprintGraphicsError::InvalidArgument { field, reason } => {
                    assert_eq!(field, "graphics");
                    assert!(reason.contains(MASKED_B_CU), "{reason}");
                    assert!(
                        reason.contains("own solder mask margin (0.05 mm)"),
                        "{reason}"
                    );
                }
                other => panic!("expected invalid_argument, got {other:?}"),
            }
        }

        let mut inherited = masked_rect(Some(true), None);
        if let FootprintItem::Shape(_, mask) = &mut inherited {
            mask.margin_given = true;
        }
        let dropped = prepare_mutation(
            MASKED_COPPER,
            GraphicsSelector::ItemId(MASKED_B_CU),
            GraphicsMode::Replace,
            &[inherited],
        )
        .unwrap();
        let reread = inspect_graphics(&dropped.replacement, Some("B.Cu")).unwrap();
        assert_eq!(
            (reread[0].solder_mask, reread[0].solder_mask_margin_mm),
            (Some(true), None)
        );
        assert!(dropped.replacement.contains("(layers \"B.Cu\" \"B.Mask\")"));

        for (selector, graphics) in [
            (MASKED_B_CU, masked_rect(Some(false), None)),
            // Copper with no margin of its own needs none.
            (MASKED_F_CU, masked_rect(Some(true), None)),
        ] {
            assert!(
                prepare_mutation(
                    MASKED_COPPER,
                    GraphicsSelector::ItemId(selector),
                    GraphicsMode::Replace,
                    &[graphics],
                )
                .is_ok()
            );
        }
    }

    /// Only a footprint's shapes take the mask keys: custom pad primitives and
    /// symbol shapes share the variants without them.
    #[test]
    fn only_footprint_shapes_take_the_mask_keys() {
        let tool = crate::tools::footprint_editing::tools::<crate::tools::Standalone>()
            .into_iter()
            .find(|tool| tool.name == "set_footprint_graphics")
            .expect("footprint_editing must expose set_footprint_graphics");
        let schema = &tool.input_schema;
        let variants = schema["properties"]["graphics"]["items"]["oneOf"]
            .as_array()
            .unwrap();
        for variant in variants {
            let has = variant["properties"]["solder_mask"].is_object()
                && variant["properties"]["solder_mask_margin_mm"].is_object();
            let shape = variant["properties"]["type"]["const"] != "text";
            assert_eq!(has, shape, "{variant}");
        }
        let shared = graphics_schema_with_fill(&["none", "solid"]);
        for variant in shared["items"]["oneOf"].as_array().unwrap() {
            assert!(variant["properties"]["solder_mask"].is_null(), "{variant}");
        }
    }

    /// A layer list that is not an outer copper layer with its mask is
    /// refused by name, by the inspection and by every selector.
    #[test]
    fn an_unreadable_graphic_layer_list_is_refused_by_name() {
        let source = MASKED_COPPER.replacen(
            "(layers \"F.Cu\" \"F.Mask\")\r\n\t\t(uuid \"cb862730",
            "(layers \"F.Cu\" \"B.Mask\")\r\n\t\t(uuid \"cb862730",
            1,
        );
        assert_ne!(source, MASKED_COPPER, "the edit must land");
        let reason = |error: FootprintGraphicsError| error.to_string();
        let inspected = reason(inspect_graphics(&source, None).expect_err("refused"));
        assert!(
            inspected.contains("graphic layers (\"F.Cu\" \"B.Mask\")"),
            "{inspected}"
        );
        let selected = reason(
            prepare_mutation(
                &source,
                GraphicsSelector::Layer("F.SilkS"),
                GraphicsMode::Delete,
                &[],
            )
            .expect_err("refused"),
        );
        assert!(selected.contains("\"B.Mask\""), "{selected}");
    }

    /// A graphic with both `layer` and `layers`: KiCad takes the mask from
    /// `layers`, so it is refused rather than read as plain copper.
    #[test]
    fn a_graphic_with_layer_and_layers_is_refused() {
        let source = MASKED_COPPER.replacen(
            "(layers \"B.Cu\" \"B.Mask\")",
            "(layer \"B.Cu\")\r\n\t\t(layers \"B.Cu\" \"B.Mask\")",
            1,
        );
        assert_ne!(source, MASKED_COPPER, "the edit must land");
        let reason = |error: FootprintGraphicsError| error.to_string();
        let inspected = reason(inspect_graphics(&source, None).expect_err("refused"));
        assert!(
            inspected.contains("both a layer and a layers"),
            "{inspected}"
        );
        let selected = reason(
            prepare_mutation(
                &source,
                GraphicsSelector::ItemId(MASKED_B_CU),
                GraphicsMode::Delete,
                &[],
            )
            .expect_err("refused"),
        );
        assert!(selected.contains("both a layer and a layers"), "{selected}");
    }

    /// A graphic that repeats its `layers` or `solder_mask_margin` clause:
    /// KiCad's parser keeps the last one, so it is refused by name, by the
    /// inspection and by a selector that reaches it, rather than read as its
    /// first.
    #[test]
    fn a_graphic_that_repeats_its_layers_or_margin_is_refused() {
        for (anchor, edited, reason) in [
            (
                "(layers \"B.Cu\" \"B.Mask\")",
                "(layers \"B.Cu\" \"B.Mask\")\r\n\t\t(layers \"F.Cu\" \"F.Mask\")",
                "graphic repeats its layers clause",
            ),
            (
                "(solder_mask_margin 0.05)",
                "(solder_mask_margin 0.05)\r\n\t\t(solder_mask_margin 0.03)",
                "graphic repeats its solder_mask_margin clause",
            ),
        ] {
            assert_eq!(MASKED_COPPER.matches(anchor).count(), 1, "{anchor}");
            let source = MASKED_COPPER.replacen(anchor, edited, 1);
            let reason_of = |error: FootprintGraphicsError| error.to_string();
            let inspected = reason_of(inspect_graphics(&source, None).expect_err("refused"));
            assert!(inspected.contains(reason), "{inspected}");
            let selected = reason_of(
                prepare_mutation(
                    &source,
                    GraphicsSelector::ItemId(MASKED_B_CU),
                    GraphicsMode::Delete,
                    &[],
                )
                .expect_err("refused"),
            );
            assert!(selected.contains(reason), "{selected}");
        }
    }

    /// Masked copper's margin is read once, as KiCad reads it: clamped to the
    /// board units it keeps and rounded to the nanometre. One that is not a
    /// number is refused by the inspection and by a selector that reaches it,
    /// so a replace cannot drop it unasked.
    #[test]
    fn a_masked_graphics_margin_reads_as_kicad_reads_it() {
        let with_margin = |margin: &str| {
            let source = MASKED_COPPER.replacen(
                "(solder_mask_margin 0.05)",
                &format!("(solder_mask_margin {margin})"),
                1,
            );
            assert_ne!(source, MASKED_COPPER, "the edit must land");
            source
        };
        let listed =
            |source: &str| inspect_graphics(source, Some("B.Cu")).unwrap()[0].solder_mask_margin_mm;
        let keep_opening = parse_graphics(&json!([{
            "type": "rect", "start": {"x": 0, "y": 0}, "end": {"x": 1, "y": 1},
            "stroke_width_mm": 0, "fill": "solid", "solder_mask": true
        }]))
        .unwrap();
        let replace = |source: &str| {
            prepare_mutation(
                source,
                GraphicsSelector::ItemId(MASKED_B_CU),
                GraphicsMode::Replace,
                &keep_opening,
            )
            .map(|_| ())
            .expect_err("refused")
            .to_string()
        };

        for (margin, read) in [
            ("5000", 2147.483637),
            ("-5000", -2147.483637),
            ("0.0500006", 0.050001),
        ] {
            let source = with_margin(margin);
            assert_eq!(listed(&source), Some(read), "{margin}");
            let reason = replace(&source);
            assert!(
                reason.contains(&format!("({} mm)", fmt_f64(read))),
                "{margin}: {reason}"
            );
        }
        // The margin the refusal names is one a replacement may give.
        let kept = parse_graphics(&json!([{
            "type": "rect", "start": {"x": 0, "y": 0}, "end": {"x": 1, "y": 1},
            "stroke_width_mm": 0, "fill": "solid", "solder_mask": true,
            "solder_mask_margin_mm": 2147.483637
        }]));
        assert!(kept.is_ok(), "{kept:?}");

        for margin in ["nan", "0,05", "inf"] {
            let source = with_margin(margin);
            let inspected = inspect_graphics(&source, None)
                .expect_err("refused")
                .to_string();
            assert!(
                inspected.contains("solder_mask_margin is invalid"),
                "{margin}: {inspected}"
            );
            let reason = replace(&source);
            assert!(
                reason.contains("solder_mask_margin is invalid"),
                "{margin}: {reason}"
            );
        }
    }

    #[test]
    fn inspects_old_and_new_footprint_graphic_syntax() {
        let source = r#"(footprint "Inspect" (version 20240108) (generator "pcbnew")
  (layer "F.Cu")
  (fp_line (start 0 1) (end 2 3)
    (stroke (width 0.05) (type solid)) (layer "F.SilkS")
    (tstamp 10000000-0000-4000-8000-000000000001))
  (fp_arc (start 0 0) (mid 1 1) (end 2 0)
    (stroke (width 0.06) (type solid)) (layer "B.CrtYd")
    (uuid "20000000-0000-4000-8000-000000000001"))
  (fp_rect (start -1 -2) (end 3 4)
    (stroke (width 0.07) (type solid)) (fill no) (layer "B.CrtYd")
    (uuid "30000000-0000-4000-8000-000000000001"))
  (fp_circle (center 1 2) (end 2.5 2)
    (stroke (width 0.08) (type solid)) (fill yes) (layer "B.CrtYd")
    (tstamp 40000000-0000-4000-8000-000000000001))
  (fp_poly
    (pts (xy 0 0) (xy 2 0) (xy 2 1))
    (stroke (width 0.09) (type solid)) (fill none) (layer "B.CrtYd"))
  (fp_text reference "REF**" (at 0 -2) (layer "B.CrtYd")
    (effects (font (size 1 1))))
  (property "user" "not a text" (at 0 -3 0) (layer "B.CrtYd")
    (effects (font (size 1 1))))
  (fp_text user "listed" (at 0.5 -1 90) (layer "B.CrtYd")
    (effects (font (size 1.2 0.8) (thickness 0.12)))
    (tstamp 50000000-0000-4000-8000-000000000001))
  (pad "1" thru_hole circle (at 0 0) (size 1.8 1.8) (drill 1)
    (layers "*.Cu" "*.Mask"))
)
"#;

        let graphics = inspect_graphics(source, None).unwrap();

        assert_eq!(
            serde_json::to_value(&graphics).unwrap(),
            json!([
                {
                    "type": "line",
                    "layer": "F.SilkS",
                    "start": {"x": 0.0, "y": 1.0},
                    "end": {"x": 2.0, "y": 3.0},
                    "stroke_width_mm": 0.05,
                    "item_id": "10000000-0000-4000-8000-000000000001"
                },
                {
                    "type": "arc",
                    "layer": "B.CrtYd",
                    "start": {"x": 0.0, "y": 0.0},
                    "mid": {"x": 1.0, "y": 1.0},
                    "end": {"x": 2.0, "y": 0.0},
                    "stroke_width_mm": 0.06,
                    "item_id": "20000000-0000-4000-8000-000000000001"
                },
                {
                    "type": "rect",
                    "layer": "B.CrtYd",
                    "start": {"x": -1.0, "y": -2.0},
                    "end": {"x": 3.0, "y": 4.0},
                    "stroke_width_mm": 0.07,
                    "fill": "none",
                    "item_id": "30000000-0000-4000-8000-000000000001"
                },
                {
                    "type": "circle",
                    "layer": "B.CrtYd",
                    "center": {"x": 1.0, "y": 2.0},
                    "radius_mm": 1.5,
                    "stroke_width_mm": 0.08,
                    "fill": "solid",
                    "item_id": "40000000-0000-4000-8000-000000000001"
                },
                {
                    "type": "poly",
                    "layer": "B.CrtYd",
                    "points": [
                        {"x": 0.0, "y": 0.0},
                        {"x": 2.0, "y": 0.0},
                        {"x": 2.0, "y": 1.0}
                    ],
                    "point_count": 3,
                    "closed": true,
                    "stroke_width_mm": 0.09,
                    "fill": "none",
                    "item_id": null
                },
                {
                    "type": "text",
                    "layer": "B.CrtYd",
                    "text": "listed",
                    "at": {"x": 0.5, "y": -1.0},
                    "rotation": 90.0,
                    "font_size_mm": {"height": 1.2, "width": 0.8},
                    "thickness_mm": 0.12,
                    "item_id": "50000000-0000-4000-8000-000000000001"
                }
            ])
        );

        let courtyard = inspect_graphics(source, Some("B.CrtYd")).unwrap();
        assert_eq!(courtyard.len(), 5);
        assert!(courtyard.iter().all(|graphic| graphic.layer == "B.CrtYd"));
    }

    /// Footprints with KiCad 11's ellipses, and with a curve, on boards KiCad
    /// saved: it writes a footprint's shapes there as in a library
    /// (`PCB_IO_KICAD_SEXPR::format( const PCB_SHAPE* )`).
    fn drawn_footprint(name: &str) -> String {
        let board = match name {
            "fixture:CURVE1" => include_str!(
                "../../../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/curve_outline.kicad_pcb"
            ),
            _ => include_str!(
                "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/footprint_ellipses.kicad_pcb"
            ),
        };
        find_direct_child_blocks(board, "kicad_pcb")
            .into_iter()
            .map(|(start, end)| &board[start..end])
            .find(|block| block.starts_with(&format!("(footprint \"{name}\"")))
            .unwrap()
            .to_string()
    }

    #[test]
    fn inspects_ellipses_and_curves() {
        for (name, index, expected) in [
            (
                "Fixture:U1",
                0,
                json!({
                    "type": "ellipse",
                    "layer": "F.CrtYd",
                    "center": {"x": 0.0, "y": 0.0},
                    "major_radius_mm": 3.0,
                    "minor_radius_mm": 1.5,
                    "rotation_degrees": 15.0,
                    "stroke_width_mm": 0.05,
                    "fill": "none",
                    "item_id": "0664aaa4-baa1-5624-a237-45f8a293f7b3"
                }),
            ),
            (
                "Fixture:MECH1",
                1,
                json!({
                    "type": "ellipse_arc",
                    "layer": "Edge.Cuts",
                    "center": {"x": 0.0, "y": 0.0},
                    "major_radius_mm": 30.0,
                    "minor_radius_mm": 20.0,
                    "rotation_degrees": 0.0,
                    "start_angle_degrees": 0.0,
                    "end_angle_degrees": 180.0,
                    "stroke_width_mm": 0.05,
                    "item_id": "799dfdc4-fda1-593e-89c8-c368b8fe26de"
                }),
            ),
            (
                "fixture:CURVE1",
                3,
                json!({
                    "type": "curve",
                    "layer": "Edge.Cuts",
                    "points": [
                        {"x": -10.0, "y": 10.0},
                        {"x": -15.0, "y": 5.0},
                        {"x": -15.0, "y": -5.0},
                        {"x": -10.0, "y": -10.0}
                    ],
                    "stroke_width_mm": 0.05,
                    "item_id": "5ce0a107-aac4-465e-9ad5-2dc21f53ecce"
                }),
            ),
        ] {
            let graphics = inspect_graphics(&drawn_footprint(name), None).unwrap();
            assert_eq!(graphics.len(), index + 1, "{name}");
            assert_eq!(
                serde_json::to_value(&graphics[index]).unwrap(),
                expected,
                "{name}"
            );
        }
    }

    /// A hatched rectangle KiCad 10 saved, and an ellipse whose fill is changed
    /// to each name KiCad writes with the same function.
    #[test]
    fn inspects_a_hatched_fill() {
        let board = parse_sexp(include_str!(
            "../../../copperpour-core/tests/fixtures/pcb_item_query_kicad10/pcb_item_query_kicad10.kicad_pcb"
        ))
        .unwrap();
        let rectangle = board
            .find_all("gr_rect")
            .into_iter()
            .find(|node| node.find_str("layer") == Some("User.2"))
            .unwrap();
        assert_eq!(parse_fill(rectangle).unwrap(), "hatch");

        for fill in ["hatch", "reverse_hatch", "cross_hatch"] {
            let source =
                drawn_footprint("Fixture:U1").replacen("(fill no)", &format!("(fill {fill})"), 1);
            let graphics = inspect_graphics(&source, None).unwrap();
            assert_eq!(graphics[0].fill, Some(fill));
        }
    }

    #[test]
    fn an_ellipse_without_a_radius_is_refused() {
        let source = drawn_footprint("Fixture:U1").replacen("(major_radius 3)", "", 1);
        assert!(matches!(
            inspect_graphics(&source, None),
            Err(FootprintGraphicsError::InvalidArgument { field, reason })
                if field == "footprint_path" && reason == "major_radius is missing or invalid"
        ));
    }

    #[tokio::test]
    async fn a_layer_replace_takes_ellipses_and_curves() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        for (name, matched) in [
            ("Fixture:SLOT1", 1),
            ("Fixture:MECH1", 2),
            ("fixture:CURVE1", 4),
        ] {
            std::fs::write(&path, drawn_footprint(name)).unwrap();
            let result = handle_set_footprint_graphics(
                &json!({
                    "footprint_path": path,
                    "selector": {"layer": "Edge.Cuts"},
                    "mode": "replace",
                    "graphics": [{
                        "type": "line",
                        "start": {"x": -1.0, "y": 0.0},
                        "end": {"x": 1.0, "y": 0.0},
                        "stroke_width_mm": 0.05
                    }]
                }),
                &test_ctx(),
            )
            .await
            .unwrap();
            let body = result_body(&result);
            assert_eq!(body["matched_count"], matched, "{name}: {body}");

            let written = parse_sexp(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let on_layer: Vec<_> = written
                .children()
                .unwrap()
                .iter()
                .filter(|node| node.find_str("layer") == Some("Edge.Cuts"))
                .filter_map(SexpNode::head)
                .collect();
            assert_eq!(on_layer, ["fp_line"], "{name}");
        }
    }

    #[tokio::test]
    async fn an_ellipse_or_curve_is_deleted_by_its_item_id() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        for (name, tag, item_id) in [
            (
                "Fixture:U1",
                "fp_ellipse",
                "0664aaa4-baa1-5624-a237-45f8a293f7b3",
            ),
            (
                "Fixture:MECH1",
                "fp_ellipse_arc",
                "799dfdc4-fda1-593e-89c8-c368b8fe26de",
            ),
            (
                "fixture:CURVE1",
                "fp_curve",
                "5ce0a107-aac4-465e-9ad5-2dc21f53ecce",
            ),
        ] {
            let source = drawn_footprint(name);
            std::fs::write(&path, &source).unwrap();
            let result = handle_set_footprint_graphics(
                &json!({
                    "footprint_path": path,
                    "selector": {"item_id": item_id},
                    "mode": "delete"
                }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(!result.is_error, "{name}: {:?}", result.content);

            let heads = |text: &str| -> Vec<String> {
                parse_sexp(text)
                    .unwrap()
                    .children()
                    .unwrap()
                    .iter()
                    .filter_map(|node| node.head().map(str::to_string))
                    .collect()
            };
            let mut expected = heads(&source);
            expected.retain(|head| head != tag);
            assert_eq!(
                heads(&std::fs::read_to_string(&path).unwrap()),
                expected,
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn handler_replaces_graphics_and_reports_counts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        std::fs::write(&path, OLD_FOOTPRINT).unwrap();
        let args = json!({
            "footprint_path": path,
            "selector": {"layer": "B.CrtYd"},
            "mode": "replace",
            "graphics": [{
                "type": "poly",
                "points": [
                    {"x": -8.695, "y": 3.615},
                    {"x": -8.690, "y": 3.566},
                    {"x": -8.650, "y": 3.500}
                ],
                "stroke_width_mm": 0.05,
                "fill": "none"
            }]
        });

        let result = handle_set_footprint_graphics(&args, &test_ctx())
            .await
            .unwrap();

        assert!(!result.is_error, "{:?}", result.content);
        let response = result_body(&result);
        assert_eq!(response["mode"], "replace");
        assert_eq!(response["layer"], "B.CrtYd");
        assert_eq!(response["matched_count"], 2);
        assert_eq!(response["added_count"], 1);

        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written.matches("(fp_poly").count(), 1);
        assert!(written.contains("(xy -8.695 3.615)"));
        assert!(written.contains("(pad \"1\""));
        assert!(written.contains("(model \"KEEP.step\""));
        assert!(copperpour_sexp::parse_sexp(&written).is_ok());
    }

    #[tokio::test]
    async fn handler_append_and_delete_follow_the_public_mode_contract() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        std::fs::write(&path, OLD_FOOTPRINT).unwrap();
        let append = json!({
            "footprint_path": path,
            "selector": {"layer": "B.CrtYd"},
            "mode": "append",
            "graphics": [{
                "type": "circle",
                "center": {"x": 0.0, "y": 0.0},
                "radius_mm": 2.0,
                "stroke_width_mm": 0.05,
                "fill": "none"
            }]
        });

        let result = handle_set_footprint_graphics(&append, &test_ctx())
            .await
            .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(result_body(&result)["matched_count"], 2);
        assert_eq!(
            std::fs::read_to_string(&path)
                .unwrap()
                .matches("(fp_poly")
                .count(),
            2
        );
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("(fp_circle")
        );

        let delete = json!({
            "footprint_path": path,
            "selector": {"layer": "B.CrtYd"},
            "mode": "delete"
        });
        let result = handle_set_footprint_graphics(&delete, &test_ctx())
            .await
            .unwrap();
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(result_body(&result)["matched_count"], 3);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(!written.contains("(fp_poly"));
        assert!(!written.contains("(fp_circle"));
        assert!(written.contains(r#"(fp_text user "KEEP ON B.CrtYd""#));
    }

    #[tokio::test]
    async fn handler_returns_structured_argument_and_file_errors() {
        let temp = tempfile::tempdir().unwrap();
        let valid_path = temp.path().join("Fixture.kicad_mod");
        std::fs::write(&valid_path, OLD_FOOTPRINT).unwrap();
        let directory_path = temp.path().join("Directory.kicad_mod");
        std::fs::create_dir(&directory_path).unwrap();
        let malformed_path = temp.path().join("Malformed.kicad_mod");
        std::fs::write(&malformed_path, "(kicad_pcb)").unwrap();
        let missing_path = temp.path().join("Missing.kicad_mod");

        let cases = [
            (
                json!({
                    "footprint_path": missing_path,
                    "selector": {"layer": "B.CrtYd"},
                    "mode": "delete"
                }),
                "file_not_found",
                None,
            ),
            (
                json!({
                    "footprint_path": temp.path().join("Fixture.txt"),
                    "selector": {"layer": "B.CrtYd"},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("footprint_path"),
            ),
            (
                json!({
                    "footprint_path": directory_path,
                    "selector": {"layer": "B.CrtYd"},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("footprint_path"),
            ),
            (
                json!({
                    "footprint_path": valid_path,
                    "selector": {"layer": "BottomCourtyard"},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("selector.layer"),
            ),
            (
                json!({
                    "footprint_path": valid_path,
                    "selector": {"layer": "B.CrtYd"},
                    "mode": "overwrite"
                }),
                "invalid_argument",
                Some("mode"),
            ),
            (
                json!({
                    "footprint_path": valid_path,
                    "selector": {"layer": "B.CrtYd"},
                    "mode": "replace"
                }),
                "invalid_argument",
                Some("graphics"),
            ),
            (
                json!({
                    "footprint_path": valid_path,
                    "selector": {"layer": "B.CrtYd"},
                    "mode": "delete",
                    "graphics": [{"type": "line"}]
                }),
                "invalid_argument",
                Some("graphics"),
            ),
            (
                json!({
                    "footprint_path": malformed_path,
                    "selector": {"layer": "B.CrtYd"},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("footprint_path"),
            ),
        ];

        for (args, kind, field) in cases {
            let result = handle_set_footprint_graphics(&args, &test_ctx())
                .await
                .unwrap_or_else(|error| panic!("handler bubbled an error for {args}: {error}"));
            assert!(result.is_error, "expected failure for {args}");
            let body = result_body(&result);
            assert_eq!(body["error"]["kind"], kind, "{args}: {body}");
            if let Some(field) = field {
                assert_eq!(body["error"]["field"], field, "{args}: {body}");
            }
        }
    }

    #[tokio::test]
    async fn handler_reports_group_references_as_a_structured_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        let grouped = OLD_FOOTPRINT.replace(
            "  (model \"KEEP.step\"",
            r#"  (group "owned" (id 50000000-0000-4000-8000-000000000001)
    (members
      20000000-0000-4000-8000-000000000001
    )
  )
  (model "KEEP.step""#,
        );
        std::fs::write(&path, &grouped).unwrap();
        let args = json!({
            "footprint_path": path,
            "selector": {"layer": "B.CrtYd"},
            "mode": "delete"
        });

        let result = handle_set_footprint_graphics(&args, &test_ctx())
            .await
            .unwrap();

        assert!(result.is_error);
        assert_eq!(result_body(&result)["error"]["kind"], "conflict");
        assert_eq!(std::fs::read_to_string(path).unwrap(), grouped);
    }

    #[test]
    fn persistence_rejects_a_stale_source_without_overwriting_it() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        std::fs::write(&path, OLD_FOOTPRINT).unwrap();
        let graphics = parse_graphics(&json!([{
            "type": "circle",
            "center": {"x": 0.0, "y": 0.0},
            "radius_mm": 2.0,
            "stroke_width_mm": 0.05,
            "fill": "none"
        }]))
        .unwrap();
        let prepared = prepare_mutation(
            OLD_FOOTPRINT,
            GraphicsSelector::Layer("B.CrtYd"),
            GraphicsMode::Replace,
            &graphics,
        )
        .unwrap();

        let externally_changed = OLD_FOOTPRINT.replace("Fixture", "ExternallyChanged");
        std::fs::write(&path, &externally_changed).unwrap();

        let error = persist_replacement(&path, OLD_FOOTPRINT, &prepared.replacement).unwrap_err();

        assert!(matches!(error, copperpour_sexp::SexpError::Conflict { .. }));
        assert_eq!(std::fs::read_to_string(path).unwrap(), externally_changed);
    }

    /// The masked-copper refusals through the served tool: each is
    /// invalid_argument and leaves the file as it was.
    #[tokio::test]
    async fn served_masked_copper_refusals_leave_the_file() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("TP_MaskedCopper.kicad_mod");
        std::fs::copy(
            crate::test_support::core_fixture("masked_copper_graphics_kicad10.kicad_mod"),
            &path,
        )
        .unwrap();
        // The fixture with its F.Cu opening listed over the wrong mask, a layer
        // list KiCad does not write.
        let odd = temp.path().join("Odd.kicad_mod");
        let source = std::fs::read_to_string(&path).unwrap();
        std::fs::write(
            &odd,
            source.replacen(
                "(layers \"F.Cu\" \"F.Mask\")",
                "(layers \"F.Cu\" \"B.Mask\")",
                1,
            ),
        )
        .unwrap();

        let mut config = test_ctx().config;
        config.auto_load_toolsets = true;
        let handler = crate::test_handler(config).await.unwrap();
        let rect = |extra: serde_json::Value| {
            let mut item = json!({
                "type": "rect", "start": {"x": 0, "y": 4}, "end": {"x": 1, "y": 5},
                "stroke_width_mm": 0, "fill": "solid"
            });
            for (key, value) in extra.as_object().unwrap() {
                item[key] = value.clone();
            }
            item
        };
        let cases = [
            (
                &path,
                json!({"layer": "F.SilkS"}),
                "append",
                rect(json!({"solder_mask": true})),
                "solder_mask is for graphics on F.Cu or B.Cu",
            ),
            (
                &path,
                json!({"item_id": MASKED_B_CU}),
                "replace",
                rect(json!({})),
                "has its solder mask open; replace it with shapes only",
            ),
            (
                &path,
                json!({"item_id": MASKED_B_CU}),
                "replace",
                rect(json!({"solder_mask": true})),
                "own solder mask margin",
            ),
            (
                &path,
                json!({"layer": "F.Cu"}),
                "append",
                rect(json!({"solder_mask": true, "solder_mask_margin_mm": 3000})),
                "beyond the largest length KiCad keeps",
            ),
            (
                &odd,
                json!({"item_id": "e902a282-18c3-405c-a440-66a17161dac7"}),
                "delete",
                serde_json::Value::Null,
                "B.Mask",
            ),
        ];
        for (id, (file, selector, mode, item, reason)) in cases.into_iter().enumerate() {
            let before = std::fs::read(file).unwrap();
            let mut arguments = json!({
                "footprint_path": file, "selector": selector, "mode": mode
            });
            if !item.is_null() {
                arguments["graphics"] = json!([item]);
            }
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": { "name": "set_footprint_graphics", "arguments": arguments }
                }))
                .await
                .unwrap();
            let payload = response.result.expect("a result");
            let body: serde_json::Value =
                serde_json::from_str(payload["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(payload["isError"], true, "{reason}: {body}");
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{reason}: {body}"
            );
            assert!(body.to_string().contains(reason), "{reason}: {body}");
            assert_eq!(
                std::fs::read(file).unwrap(),
                before,
                "{reason}: file changed"
            );
        }
    }

    #[tokio::test]
    async fn served_dispatch_replaces_single_graphic_by_item_id() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Switch.kicad_mod");
        std::fs::copy(
            crate::test_support::core_fixture("issue_300_omron_b3f_100x_kicad10.kicad_mod"),
            &path,
        )
        .unwrap();

        let mut config = test_ctx().config;
        config.auto_load_toolsets = true;
        let handler = crate::test_handler(config).await.unwrap();
        let target_id = "f5e907b5-7390-4bf7-af24-f64dca48a7f8";
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "set_footprint_graphics",
                "arguments": {
                    "footprint_path": path,
                    "selector": {"item_id": target_id},
                    "mode": "replace",
                    "graphics": [{
                        "type": "line",
                        "start": {"x": 1.0, "y": -1.0},
                        "end": {"x": 5.0, "y": -1.0},
                        "stroke_width_mm": 0.15
                    }]
                }
            }
        });

        let response = handler.handle_message(request).await.unwrap();
        let payload = response.result.expect("a result");
        let result_text = payload["content"][0]["text"].as_str().unwrap();
        let body: serde_json::Value = serde_json::from_str(result_text).unwrap();

        assert!(
            !payload["isError"].as_bool().unwrap_or(false),
            "expected success, got: {body}"
        );
        assert_eq!(body["matched_count"], 1);
        assert_eq!(body["added_count"], 1);
        assert_eq!(body["layer"], "F.SilkS");
        assert_eq!(body["item_id"], target_id);

        let updated = std::fs::read_to_string(&path).unwrap();
        let after = inspect_graphics(&updated, None).unwrap();
        let before = inspect_graphics(
            include_str!(
                "../../../copperpour-core/tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"
            ),
            None,
        )
        .unwrap();
        assert_eq!(after.len(), before.len());
        let replaced = after
            .iter()
            .find(|g| g.item_id.as_deref() == Some(target_id))
            .expect("replaced graphic must preserve its item_id");
        assert_eq!(replaced.layer, "F.SilkS");
        assert_eq!(replaced.start, Some(Point { x: 1.0, y: -1.0 }));
        assert_eq!(replaced.end, Some(Point { x: 5.0, y: -1.0 }));
        assert_eq!(replaced.stroke_width_mm, Some(0.15));
        // Neighbours on the same layer are untouched
        assert!(
            after
                .iter()
                .any(|g| g.item_id.as_deref() == Some("27fe9b6a-c6bf-49f0-b603-ec6c5d9b1ab9"))
        );
    }

    #[tokio::test]
    async fn served_dispatch_deletes_single_graphic_by_item_id() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Switch.kicad_mod");
        std::fs::copy(
            crate::test_support::core_fixture("issue_300_omron_b3f_100x_kicad10.kicad_mod"),
            &path,
        )
        .unwrap();

        let mut config = test_ctx().config;
        config.auto_load_toolsets = true;
        let handler = crate::test_handler(config).await.unwrap();
        let target_id = "f5e907b5-7390-4bf7-af24-f64dca48a7f8";
        let request = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "set_footprint_graphics",
                "arguments": {
                    "footprint_path": path,
                    "selector": {"item_id": target_id},
                    "mode": "delete"
                }
            }
        });

        let response = handler.handle_message(request).await.unwrap();
        let payload = response.result.expect("a result");
        let result_text = payload["content"][0]["text"].as_str().unwrap();
        let body: serde_json::Value = serde_json::from_str(result_text).unwrap();

        assert!(
            !payload["isError"].as_bool().unwrap_or(false),
            "expected success, got: {body}"
        );
        assert_eq!(body["matched_count"], 1);
        assert_eq!(body["added_count"], 0);
        assert_eq!(body["layer"], "F.SilkS");
        assert_eq!(body["item_id"], target_id);

        let updated = std::fs::read_to_string(&path).unwrap();
        let after = inspect_graphics(&updated, None).unwrap();
        let before = inspect_graphics(
            include_str!(
                "../../../copperpour-core/tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"
            ),
            None,
        )
        .unwrap();
        assert_eq!(after.len(), before.len() - 1);
        assert!(
            !after
                .iter()
                .any(|g| g.item_id.as_deref() == Some(target_id))
        );
        assert!(
            after
                .iter()
                .any(|g| g.item_id.as_deref() == Some("27fe9b6a-c6bf-49f0-b603-ec6c5d9b1ab9"))
        );
    }

    #[tokio::test]
    async fn handler_item_id_selector_validation_and_error_cases() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        std::fs::write(&path, OLD_FOOTPRINT).unwrap();
        let duplicate_path = temp.path().join("Duplicate.kicad_mod");
        let duplicated = OLD_FOOTPRINT.replace(
            "20000000-0000-4000-8000-000000000002",
            "20000000-0000-4000-8000-000000000001",
        );
        std::fs::write(&duplicate_path, &duplicated).unwrap();

        let line = json!([{
            "type": "line",
            "start": {"x": 0.0, "y": 0.0},
            "end": {"x": 1.0, "y": 0.0},
            "stroke_width_mm": 0.1
        }]);

        let cases = [
            (
                json!({
                    "footprint_path": path,
                    "selector": {"item_id": "20000000-0000-4000-8000-000000000001"},
                    "mode": "append",
                    "graphics": line
                }),
                "invalid_argument",
                Some("mode"),
            ),
            (
                json!({
                    "footprint_path": path,
                    "selector": {
                        "layer": "B.CrtYd",
                        "item_id": "20000000-0000-4000-8000-000000000001"
                    },
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("selector"),
            ),
            (
                json!({
                    "footprint_path": path,
                    "selector": {},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("selector"),
            ),
            (
                json!({
                    "footprint_path": path,
                    "selector": {"item_id": "   "},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("selector.item_id"),
            ),
            (
                json!({
                    "footprint_path": path,
                    "selector": {"unknown": "x"},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("selector.unknown"),
            ),
            (
                json!({
                    "footprint_path": path,
                    "selector": {"layer": "B.CrtYd", "text": "KEEP ON B.CrtYd"},
                    "mode": "delete"
                }),
                "invalid_argument",
                Some("selector"),
            ),
            (
                json!({
                    "footprint_path": path,
                    "selector": {"text": "NOT IN THE FOOTPRINT"},
                    "mode": "delete"
                }),
                "stale_target",
                None,
            ),
            (
                json!({
                    "footprint_path": path,
                    "selector": {"item_id": "00000000-0000-4000-8000-999999999999"},
                    "mode": "delete"
                }),
                "stale_target",
                None,
            ),
            (
                json!({
                    "footprint_path": duplicate_path,
                    "selector": {"item_id": "20000000-0000-4000-8000-000000000001"},
                    "mode": "delete"
                }),
                "conflict",
                None,
            ),
        ];

        for (args, kind, field) in cases {
            let result = handle_set_footprint_graphics(&args, &test_ctx())
                .await
                .unwrap();
            assert!(result.is_error, "expected error for {args}");
            let body = result_body(&result);
            assert_eq!(body["error"]["kind"], kind, "{args}: {body}");
            if let Some(field) = field {
                assert_eq!(body["error"]["field"], field, "{args}: {body}");
            }
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), OLD_FOOTPRINT);
        assert_eq!(
            std::fs::read_to_string(&duplicate_path).unwrap(),
            duplicated
        );
    }

    #[tokio::test]
    async fn handler_item_id_respects_group_membership_without_blocking_ungrouped_siblings() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fixture.kicad_mod");
        let grouped = OLD_FOOTPRINT.replace(
            "  (model \"KEEP.step\"",
            r#"  (group "owned" (id 50000000-0000-4000-8000-000000000001)
    (members
      20000000-0000-4000-8000-000000000001
    )
  )
  (model "KEEP.step""#,
        );
        std::fs::write(&path, &grouped).unwrap();

        // Grouped item is refused by item_id
        let grouped_delete = json!({
            "footprint_path": path,
            "selector": {"item_id": "20000000-0000-4000-8000-000000000001"},
            "mode": "delete"
        });
        let refused = handle_set_footprint_graphics(&grouped_delete, &test_ctx())
            .await
            .unwrap();
        assert!(refused.is_error);
        assert_eq!(result_body(&refused)["error"]["kind"], "conflict");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), grouped);

        // Ungrouped sibling on the same layer (B.CrtYd) succeeds by item_id
        let ungrouped_replace = json!({
            "footprint_path": path,
            "selector": {"item_id": "20000000-0000-4000-8000-000000000002"},
            "mode": "replace",
            "graphics": [{
                "type": "rect",
                "start": {"x": -1.0, "y": -1.0},
                "end": {"x": 1.0, "y": 1.0},
                "stroke_width_mm": 0.05,
                "fill": "none"
            }]
        });
        let ok = handle_set_footprint_graphics(&ungrouped_replace, &test_ctx())
            .await
            .unwrap();
        assert!(!ok.is_error, "{:?}", ok.content);
        let body = result_body(&ok);
        assert_eq!(body["matched_count"], 1);
        assert_eq!(body["added_count"], 1);
        assert_eq!(body["layer"], "B.CrtYd");

        let written = std::fs::read_to_string(&path).unwrap();
        let after = inspect_graphics(&written, Some("B.CrtYd")).unwrap();
        // The two polygons and the user text "KEEP ON B.CrtYd".
        assert_eq!(after.len(), 3);
        assert!(
            after
                .iter()
                .any(|g| g.item_id.as_deref() == Some("20000000-0000-4000-8000-000000000001"))
        );
        assert!(after.iter().any(|g| g.graphic_type == "rect"
            && g.item_id.as_deref() == Some("20000000-0000-4000-8000-000000000002")));
    }

    #[test]
    fn replace_by_item_id_with_multiple_graphics_drops_id_to_avoid_duplicates() {
        let graphics = parse_graphics(&json!([
            {
                "type": "line",
                "start": {"x": 0.0, "y": 0.0},
                "end": {"x": 1.0, "y": 0.0},
                "stroke_width_mm": 0.1
            },
            {
                "type": "line",
                "start": {"x": 1.0, "y": 0.0},
                "end": {"x": 1.0, "y": 1.0},
                "stroke_width_mm": 0.1
            }
        ]))
        .unwrap();
        let prepared = prepare_mutation(
            OLD_FOOTPRINT,
            GraphicsSelector::ItemId("20000000-0000-4000-8000-000000000002"),
            GraphicsMode::Replace,
            &graphics,
        )
        .unwrap();
        assert_eq!(prepared.matched_count, 1);
        assert_eq!(prepared.added_count, 2);
        assert_eq!(prepared.layer, "B.CrtYd");
        assert!(
            !prepared
                .replacement
                .contains("20000000-0000-4000-8000-000000000002")
        );
        assert!(
            prepared
                .replacement
                .contains("20000000-0000-4000-8000-000000000001")
        );
    }

    /// #106: a user text is written as KiCad 10 writes one, mirrored on a
    /// back layer, and keeps the ID of the text it replaces.
    #[test]
    fn serializes_a_user_text_as_kicad_10_writes_it() {
        let texts = parse_graphics(&json!([{
            "type": "text",
            "text": "SW \"A\"",
            "at": {"x": 1.5, "y": -3.0},
            "rotation": 90,
            "font_size_mm": {"height": 1.2, "width": 0.8},
            "thickness_mm": 0.12
        }]))
        .unwrap();
        let id = IdTag::Uuid("50000000-0000-4000-8000-000000000001".to_string());

        assert_eq!(
            serialize_graphics("B.SilkS", &texts, "  ", Some(&id)),
            "\n  (fp_text user \"SW \\\"A\\\"\" (at 1.5 -3 90) (layer \"B.SilkS\") \
             (uuid \"50000000-0000-4000-8000-000000000001\") \
             (effects (font (size 1.2 0.8) (thickness 0.12)) (justify mirror)))"
        );
        let defaults = parse_graphics(&json!([{
            "type": "text",
            "text": "+",
            "at": {"x": 0.0, "y": 0.0}
        }]))
        .unwrap();
        let front = serialize_graphics("F.SilkS", &defaults, "  ", None);
        assert!(
            front.starts_with("\n  (fp_text user \"+\" (at 0 0 0) (layer \"F.SilkS\") (uuid \""),
            "{front}"
        );
        assert!(
            front.ends_with("\") (effects (font (size 1 1) (thickness 0.125))))"),
            "{front}"
        );
    }

    /// #106: through the served tool, a user text is added on a layer, the
    /// footprint's own KiCad-written `${REFERENCE}` text is moved by its
    /// item_id, which it keeps, and the added text is deleted by the item_id
    /// it was given. The Reference field on F.SilkS is left as KiCad wrote it.
    #[tokio::test]
    async fn served_user_text_is_appended_moved_and_deleted_by_item_id() {
        let fixture = include_str!(
            "../../../copperpour-core/tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"
        );
        let reference = &fixture[fixture.find("\t(property \"Reference\"").unwrap()
            ..fixture.find("\t(property \"Value\"").unwrap()];
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Switch.kicad_mod");
        std::fs::write(&path, fixture).unwrap();
        let texts = |source: &str| {
            inspect_graphics(source, None)
                .unwrap()
                .into_iter()
                .filter(|item| item.graphic_type == "text")
                .map(|item| serde_json::to_value(item).unwrap())
                .collect::<Vec<_>>()
        };

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"layer": "F.SilkS"},
                "mode": "append",
                "graphics": [{
                    "type": "text",
                    "text": "+",
                    "at": {"x": -1.0, "y": 2.0},
                    "font_size_mm": {"height": 0.8, "width": 0.8},
                    "thickness_mm": 0.12
                }]
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(captured, 0);
        assert_eq!(body["added_count"], 1, "{body}");
        let written = std::fs::read_to_string(&path).unwrap();
        let listed = texts(&written);
        assert_eq!(listed.len(), 2, "{listed:?}");
        let added = listed
            .iter()
            .find(|text| text["text"] == "+")
            .expect("the added text is listed");
        assert_eq!(added["layer"], "F.SilkS");
        assert_eq!(added["at"], json!({"x": -1.0, "y": 2.0}));
        assert_eq!(added["font_size_mm"], json!({"height": 0.8, "width": 0.8}));
        assert_eq!(added["thickness_mm"], 0.12);
        let added_id = added["item_id"].as_str().expect("a new text gets an ID");
        assert_eq!(added_id.len(), 36, "{added_id}");

        let fixture_text = "8552e9e7-04e1-49ea-a686-a611294755b1";
        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"item_id": fixture_text},
                "mode": "replace",
                "graphics": [{
                    "type": "text",
                    "text": "${REFERENCE}",
                    "at": {"x": 0.0, "y": 4.5},
                    "rotation": 270,
                    "thickness_mm": 0.12
                }]
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(captured, 0);
        assert_eq!(body["matched_count"], 1, "{body}");
        assert_eq!(body["layer"], "F.Fab", "{body}");
        let written = std::fs::read_to_string(&path).unwrap();
        // Copperpour's placement and refresh read the written texts.
        crate::tools::library_footprint::validate_supported_children(
            &copperpour_sexp::parse_sexp(&written).unwrap(),
        )
        .unwrap();
        let moved = texts(&written)
            .into_iter()
            .find(|text| text["item_id"] == fixture_text)
            .expect("the moved text keeps its item_id");
        assert_eq!(moved["layer"], "F.Fab");
        assert_eq!(moved["at"], json!({"x": 0.0, "y": 4.5}));
        assert_eq!(moved["rotation"], 270.0);
        assert_eq!(moved["thickness_mm"], 0.12);

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"item_id": added_id},
                "mode": "delete"
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(captured, 0);
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(texts(&written).len(), 1);
        assert!(!written.contains(added_id));
        assert!(written.contains(reference), "{written}");
        assert_eq!(
            inspect_graphics(&written, Some("F.SilkS")).unwrap().len(),
            inspect_graphics(fixture, Some("F.SilkS")).unwrap().len()
        );
    }

    /// #106: a text in a replace by layer is refused before writing, and an
    /// older footprint's `(fp_text reference …)` is not a user text an
    /// item_id can select.
    #[tokio::test]
    async fn served_refuses_a_layer_replace_text_and_a_reference_item_id() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Jack.kicad_mod");
        let fixture =
            include_str!("../../../copperpour-core/tests/fixtures/cui_ujc_hp_3_kicad7.kicad_mod");
        std::fs::write(&path, fixture).unwrap();

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"layer": "F.SilkS"},
                "mode": "replace",
                "graphics": [{"type": "text", "text": "J1", "at": {"x": 0.0, "y": 0.0}}]
            }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "graphics", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("a text cannot be part of a replace by layer"),
            "{body}"
        );
        assert_eq!(captured, 0);

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"item_id": "fcf8be7f-56e1-4fac-9032-845fd53b875e"},
                "mode": "delete"
            }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "stale_target", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("no supported graphic or user text with item_id"),
            "{body}"
        );
        assert_eq!(captured, 0);

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"text": "${REFERENCE}"},
                "mode": "append",
                "graphics": [{"type": "text", "text": "J1", "at": {"x": 0.0, "y": 0.0}}]
            }),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "mode", "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("append is not supported with selector.item_id or selector.text"),
            "{body}"
        );
        assert_eq!(captured, 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), fixture);
    }

    #[tokio::test]
    async fn served_refuses_a_blank_text_selector() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Jack.kicad_mod");
        let fixture =
            include_bytes!("../../../copperpour-core/tests/fixtures/cui_ujc_hp_3_kicad7.kicad_mod");
        std::fs::write(&path, fixture).unwrap();

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({"footprint_path": path, "selector": {"text": " \t"}, "mode": "delete"}),
        )
        .await;

        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "selector.text");
        assert_eq!(body["error"]["reason"], "must not be empty");
        assert_eq!(captured, 0);
        assert_eq!(std::fs::read(path).unwrap(), fixture.as_slice());
    }

    #[tokio::test]
    async fn served_refuses_a_text_selector_matching_multiple_user_texts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("PinHeader.kicad_mod");
        std::fs::copy(
            crate::test_support::core_fixture(
                "pin_functions_pinheader_1x03_p2.54mm_vertical_kicad10.kicad_mod",
            ),
            &path,
        )
        .unwrap();
        let (is_error, body, _) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path, "selector": {"layer": "F.SilkS"}, "mode": "append",
                "graphics": [{"type": "text", "text": "${REFERENCE}", "at": {"x": 0, "y": 2}}]
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        let before = std::fs::read_to_string(&path).unwrap();
        assert_eq!(before.matches(r#"(fp_text user "${REFERENCE}""#).count(), 2);
        let footprint = copperpour_sexp::parse_sexp(&before).unwrap();
        let added_id = footprint
            .find_all("fp_text")
            .into_iter()
            .find(|node| node.find_str("layer") == Some("F.SilkS"))
            .and_then(|node| node.find_str("uuid"))
            .expect("the appended F.SilkS text has a UUID");

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({"footprint_path": path, "selector": {"text": "${REFERENCE}"}, "mode": "delete"}),
        )
        .await;
        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "ambiguous_target");
        assert_eq!(body["error"]["target"], "${REFERENCE}");
        assert_eq!(
            body["error"]["candidates"],
            json!([added_id, "F.Fab (at 0 2.54 90)"])
        );
        assert_eq!(
            body["message"],
            "multiple graphics match text '${REFERENCE}'"
        );
        assert_eq!(captured, 0);
        assert_eq!(std::fs::read_to_string(path).unwrap(), before);
    }

    #[tokio::test]
    async fn served_footprint_info_refuses_user_text_without_a_position() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("PinHeader.kicad_mod");
        let fixture = include_str!(
            "../../../copperpour-core/tests/fixtures/pin_functions_pinheader_1x03_p2.54mm_vertical_kicad10.kicad_mod"
        );
        let source = fixture.replacen(
            "\t(fp_text user \"${REFERENCE}\"\n\t\t(at 0 2.54 90)\n",
            "\t(fp_text user \"${REFERENCE}\"\n",
            1,
        );
        assert_ne!(source, fixture);
        std::fs::write(&path, &source).unwrap();

        let (is_error, body, captured) = crate::test_support::served_tool(
            "get_footprint_info",
            json!({"footprint_path": path, "include_graphics": true}),
        )
        .await;

        assert!(is_error, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument");
        assert_eq!(body["error"]["field"], "footprint_path");
        assert_eq!(body["error"]["reason"], "at is missing");
        assert_eq!(captured, 0);
        assert_eq!(std::fs::read_to_string(path).unwrap(), source);
    }

    /// #106: a user text without an ID, as KiCad's own library footprints
    /// write it, is moved by its text, keeping the angle, size and thickness
    /// the item leaves out; the result passes Copperpour's placement and
    /// refresh reader.
    #[tokio::test]
    async fn served_moves_a_stock_user_text_without_an_id_by_its_text() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp
            .path()
            .join("PinHeader_1x03_P2.54mm_Vertical.kicad_mod");
        std::fs::copy(
            crate::test_support::core_fixture(
                "pin_functions_pinheader_1x03_p2.54mm_vertical_kicad10.kicad_mod",
            ),
            &path,
        )
        .unwrap();

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"text": "${REFERENCE}"},
                "mode": "replace",
                "graphics": [{
                    "type": "text",
                    "text": "${REFERENCE}",
                    "at": {"x": 0.0, "y": 3.0}
                }]
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(captured, 0);
        assert_eq!(body["matched_count"], 1, "{body}");
        assert_eq!(body["layer"], "F.Fab", "{body}");
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains(
                "\t(fp_text user \"${REFERENCE}\" (at 0 3 90) (layer \"F.Fab\") \
                 (effects (font (size 1 1) (thickness 0.15))))\n"
            ),
            "{written}"
        );
        crate::tools::library_footprint::validate_supported_children(
            &copperpour_sexp::parse_sexp(&written).unwrap(),
        )
        .unwrap();
    }

    /// #106: a move keeps the font style, keep-upright, justification and
    /// UUID of a KiCad 10 text, and the glyph thickness the item leaves out.
    #[tokio::test]
    async fn served_move_keeps_a_kicad_10_texts_style() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("SD.kicad_mod");
        std::fs::copy(
            crate::test_support::core_fixture("sd_card_device_kicad10.kicad_mod"),
            &path,
        )
        .unwrap();

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"item_id": "24285bbe-8398-41d4-a666-90bb5a909410"},
                "mode": "replace",
                "graphics": [{
                    "type": "text",
                    "text": "WP Notch",
                    "at": {"x": -11.0, "y": -6.0},
                    "rotation": 90,
                    "font_size_mm": {"height": 0.6, "width": 0.6}
                }]
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(captured, 0);
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains(
                "\t(fp_text user \"WP Notch\" (at -11 -6 90) (unlocked yes) (layer \"Cmts.User\") \
                 (uuid \"24285bbe-8398-41d4-a666-90bb5a909410\") \
                 (effects (font (size 0.6 0.6) (thickness 0.1) (bold yes)) (justify left bottom)))\n"
            ),
            "{written}"
        );
        crate::tools::library_footprint::validate_supported_children(
            &copperpour_sexp::parse_sexp(&written).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn served_refuses_to_move_user_text_with_bare_legacy_keywords() {
        let temp = tempfile::tempdir().unwrap();
        // The pre-6 `(module …)` root has its own refusal. Change only that
        // token in the test copy so the unchanged hidden text reaches this guard.
        let hidden = include_str!(
            "../../../copperpour-core/tests/fixtures/library_upgrade/kicad5.pretty/THT_Legacy.kicad_mod"
        )
        .replacen("(module ", "(footprint ", 1);
        for (name, fixture, selector, text) in [
            ("THT_Legacy", hidden.as_str(), json!({"text": "%R"}), "%R"),
            (
                "Jack",
                include_str!(
                    "../../../copperpour-core/tests/fixtures/cui_ujc_hp_3_kicad7.kicad_mod"
                ),
                json!({"item_id": "494a1375-2afb-4904-85b6-fca45fbcd200"}),
                "${REFERENCE}",
            ),
        ] {
            let path = temp.path().join(format!("{name}.kicad_mod"));
            std::fs::write(&path, fixture).unwrap();
            let root = parse_sexp(fixture).unwrap();
            let user_text = root
                .children()
                .unwrap()
                .iter()
                .find(|node| is_user_text(node))
                .unwrap();
            assert_eq!(
                inspect_text(user_text).unwrap().rotation,
                Some(0.0),
                "{name}"
            );
            let (is_error, body, captured) = crate::test_support::served_tool(
                "set_footprint_graphics",
                json!({
                    "footprint_path": path,
                    "selector": selector,
                    "mode": "replace",
                    "graphics": [{
                        "type": "text",
                        "text": text,
                        "at": {"x": 1.0, "y": 2.0}
                    }]
                }),
            )
            .await;
            assert!(is_error, "{name}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{name}");
            assert_eq!(body["error"]["field"], "footprint_path", "{name}");
            assert_eq!(
                body["error"]["reason"],
                "user text has bare legacy keywords; run upgrade_library on the containing \
                 .pretty directory with dry_run: false, then inspect the footprint again",
                "{name}"
            );
            assert_eq!(captured, 0, "{name}");
            assert_eq!(std::fs::read(&path).unwrap(), fixture.as_bytes(), "{name}");
        }
    }

    #[test]
    fn rewrite_refuses_bare_keywords_in_effects_and_font() {
        let text = FootprintText {
            text: "L".to_string(),
            at: Point { x: 1.0, y: 2.0 },
            rotation: None,
            font_size_mm: None,
            thickness_mm: None,
        };
        for old in [
            "(fp_text user L (at 0 0) (layer F.SilkS) (effects (font (size 1 1)) hide))",
            "(fp_text user L (at 0 0) (layer F.SilkS) (effects (font (size 1 1) bold italic)))",
        ] {
            assert!(
                matches!(
                    rewritten_text(&text, old),
                    Err(FootprintGraphicsError::InvalidArgument { field, reason })
                        if field == "footprint_path" && reason.contains("bare legacy keywords")
                ),
                "{old}"
            );
        }
    }

    #[tokio::test]
    async fn served_move_drops_an_outline_texts_render_cache() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("UserText_OutlineFont.kicad_mod");
        let fixture = include_str!(
            "../../../copperpour-core/tests/fixtures/user_text_outline_font_kicad10.kicad_mod"
        );
        std::fs::write(&path, fixture).unwrap();
        let original = parse_sexp(fixture).unwrap();
        let before = original.find("fp_text").unwrap();
        assert_eq!(
            before
                .find("render_cache")
                .unwrap()
                .get(1)
                .and_then(SexpNode::as_str),
            Some("L")
        );

        let (is_error, body, captured) = crate::test_support::served_tool(
            "set_footprint_graphics",
            json!({
                "footprint_path": path,
                "selector": {"text": "L"},
                "mode": "replace",
                "graphics": [{"type": "text", "text": "L", "at": {"x": 3.0, "y": 4.0}}]
            }),
        )
        .await;
        assert!(!is_error, "{body}");
        assert_eq!(captured, 0);

        let written = std::fs::read_to_string(&path).unwrap();
        let root = parse_sexp(&written).unwrap();
        let after = root.find("fp_text").unwrap();
        assert_eq!(after.get(2).and_then(SexpNode::as_str), Some("L"));
        assert_eq!(after.find("at").unwrap().finite_pair(), Some((3.0, 4.0)));
        assert_eq!(
            after
                .find("effects")
                .unwrap()
                .find("font")
                .unwrap()
                .find_str("face"),
            Some("DejaVu Sans")
        );
        assert!(after.find("render_cache").is_none(), "{written}");
    }

    /// #106: a text that replaces a shape by item_id is written fresh, on the
    /// shape's layer and with its ID.
    #[test]
    fn a_text_replacing_a_shape_by_item_id_takes_its_layer_and_id() {
        let text = parse_graphics(&json!([{
            "type": "text",
            "text": "+",
            "at": {"x": 0.0, "y": 0.0}
        }]))
        .unwrap();
        let prepared = prepare_mutation(
            OLD_FOOTPRINT,
            GraphicsSelector::ItemId("20000000-0000-4000-8000-000000000002"),
            GraphicsMode::Replace,
            &text,
        )
        .unwrap();
        assert!(
            prepared.replacement.contains(
                "(fp_text user \"+\" (at 0 0 0) (layer \"B.CrtYd\") \
                 (tstamp 20000000-0000-4000-8000-000000000002) \
                 (effects (font (size 1 1) (thickness 0.125)) (justify mirror)))"
            ),
            "{}",
            prepared.replacement
        );
    }
}
