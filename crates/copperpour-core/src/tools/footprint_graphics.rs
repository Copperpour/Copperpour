use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{ToolContext, ToolDef};
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::writer::{
    apply_edits, find_balanced_block, find_block_with_leading_whitespace, find_direct_child_blocks,
    write_atomic_if_unchanged, SexpEdit,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

pub(super) fn point_schema() -> serde_json::Value {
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
pub(super) fn common_shape_properties_with_fill(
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

pub(super) fn primitive_schema(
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

fn graphics_schema() -> serde_json::Value {
    graphics_schema_with_fill(&["none", "solid"])
}

/// The primitive vocabulary, shared with `create_symbol` so the two domains
/// cannot drift apart. Only the fill values differ.
pub(super) fn graphics_schema_with_fill(fill_values: &[&str]) -> serde_json::Value {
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

    json!({
        "type": "array",
        "items": {
            "oneOf": [
                primitive_schema(
                    "line",
                    line,
                    &["type", "start", "end", "stroke_width_mm"]
                ),
                primitive_schema(
                    "arc",
                    arc,
                    &["type", "start", "mid", "end", "stroke_width_mm"]
                ),
                primitive_schema(
                    "rect",
                    rect,
                    &["type", "start", "end", "stroke_width_mm", "fill"]
                ),
                primitive_schema(
                    "circle",
                    circle,
                    &["type", "center", "radius_mm", "stroke_width_mm", "fill"]
                ),
                primitive_schema(
                    "poly",
                    poly,
                    &["type", "points", "stroke_width_mm", "fill"]
                )
            ]
        }
    })
}

pub(super) fn tool() -> ToolDef {
    tool!(
        "set_footprint_graphics",
        "Atomically append, replace, or delete graphical primitives in an existing \
         .kicad_mod footprint, selected by layer or by a single graphic's item_id (from \
         get_footprint_info; replace and delete only). Each item's type is line, arc, rect, \
         circle or poly; rect, circle and poly also require fill (none or solid). Replacement \
         and deletion refuse graphics referenced by a group.",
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
                            "description": "UUID (or legacy tstamp) of a single graphic from get_footprint_info; valid with replace and delete"
                        }
                    },
                    "oneOf": [
                        { "required": ["layer"] },
                        { "required": ["item_id"] }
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
        return Err(invalid_result("selector", "missing or not an object"));
    };
    if let Some(unknown) = obj
        .keys()
        .find(|key| !matches!(key.as_str(), "layer" | "item_id"))
    {
        return Err(invalid_result(
            &format!("selector.{unknown}"),
            "unknown selector key",
        ));
    }
    let has_layer = obj.contains_key("layer");
    let has_item_id = obj.contains_key("item_id");
    match (has_layer, has_item_id) {
        (true, true) => Err(invalid_result(
            "selector",
            "specify either 'layer' or 'item_id', not both",
        )),
        (false, false) => Err(invalid_result(
            "selector",
            "must specify either 'layer' or 'item_id'",
        )),
        (true, false) => {
            let Some(layer) = obj["layer"].as_str() else {
                return Err(invalid_result("selector.layer", "missing or not a string"));
            };
            Ok(GraphicsSelector::Layer(layer))
        }
        (false, true) => {
            let Some(item_id) = obj["item_id"].as_str() else {
                return Err(invalid_result(
                    "selector.item_id",
                    "missing or not a string",
                ));
            };
            if item_id.trim().is_empty() {
                return Err(invalid_result("selector.item_id", "must not be empty"));
            }
            Ok(GraphicsSelector::ItemId(item_id))
        }
    }
}

pub(crate) async fn handle_set_footprint_graphics(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let Some(path) = args["footprint_path"]
        .as_str()
        .map(std::path::PathBuf::from)
    else {
        return Ok(invalid_result("footprint_path", "missing or not a string"));
    };
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_mod") {
        return Ok(invalid_result("footprint_path", "must end in .kicad_mod"));
    }
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Footprint file not found: {}", path.display()),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        return Ok(invalid_result("footprint_path", "must name a regular file"));
    }

    let selector = match parse_selector(args) {
        Ok(selector) => selector,
        Err(result) => return Ok(result),
    };
    let mode: GraphicsMode = match serde_json::from_value(args["mode"].clone()) {
        Ok(mode) => mode,
        Err(error) => return Ok(invalid_result("mode", error.to_string())),
    };
    if matches!(selector, GraphicsSelector::ItemId(_)) && matches!(mode, GraphicsMode::Append) {
        return Ok(invalid_result(
            "mode",
            "append is not supported with selector.item_id; use replace or delete",
        ));
    }
    let graphics = if matches!(mode, GraphicsMode::Delete) {
        match args.get("graphics") {
            Some(value) if value.as_array().is_some_and(Vec::is_empty) => Vec::new(),
            Some(_) => {
                return Ok(invalid_result(
                    "graphics",
                    "must be omitted or empty in delete mode",
                ));
            }
            None => Vec::new(),
        }
    } else {
        let Some(value) = args.get("graphics") else {
            return Ok(invalid_result(
                "graphics",
                "is required for append and replace modes",
            ));
        };
        match parse_graphics(value) {
            Ok(graphics) if !graphics.is_empty() => graphics,
            Ok(_) => {
                return Ok(invalid_result(
                    "graphics",
                    "must contain at least one primitive",
                ));
            }
            Err(reason) => return Ok(invalid_result("graphics", reason)),
        }
    };

    let source =
        match super::read_file_or_refusal(&path, "Footprint file", "Cannot read footprint file")? {
            Ok(source) => source,
            Err(refusal) => return Ok(refusal),
        };
    let prepared = match apply_graphics_change(&path, &source, selector, mode, &graphics)? {
        Ok(prepared) => prepared,
        Err(refusal) => return Ok(refusal),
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

/// Write a validated layer batch to the exact footprint revision produced by the
/// importer. Advance the expected revision only after the writer's readback.
#[cfg(feature = "jlcpcb")]
pub(super) fn write_graphics_to_revision(
    path: &std::path::Path,
    source: &mut String,
    layer: &str,
    mode: GraphicsMode,
    graphics: &[FootprintGraphic],
) -> anyhow::Result<Option<CallToolResult>> {
    match apply_graphics_change(path, source, GraphicsSelector::Layer(layer), mode, graphics)? {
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
    graphics: &[FootprintGraphic],
) -> anyhow::Result<Result<PreparedMutation, CallToolResult>> {
    let prepared = match prepare_mutation(source, selector, mode, graphics) {
        Ok(prepared) => prepared,
        Err(FootprintGraphicsError::InvalidArgument { field, reason }) => {
            return Ok(Err(invalid_result(&field, reason)));
        }
        Err(FootprintGraphicsError::Conflict(reason)) => {
            return Ok(Err(conflict_result(path, reason)));
        }
        Err(FootprintGraphicsError::StaleTarget { target, reason }) => {
            return Ok(Err(CallToolResult::error_kind(
                ToolErrorKind::StaleTarget {
                    target,
                    reason: reason.clone(),
                },
                reason,
            )));
        }
    };
    if let Err(error) = persist_replacement(path, source, &prepared.replacement) {
        return match error {
            copperpour_sexp::SexpError::Conflict { .. } => Ok(Err(conflict_result(
                path,
                "footprint changed after it was read",
            ))),
            other => Err(other.into()),
        };
    }

    Ok(Ok(prepared))
}

fn invalid_result(field: &str, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: reason.clone(),
        },
        format!("Argument '{field}' is invalid: {reason}"),
    )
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

fn parse_fill(node: &copperpour_sexp::SexpNode) -> Result<Fill, FootprintGraphicsError> {
    match node.find("fill").and_then(|fill| fill.get(1)) {
        Some(fill) if matches!(fill.as_str(), Some("none" | "no")) => Ok(Fill::None),
        Some(fill) if matches!(fill.as_str(), Some("solid" | "yes")) => Ok(Fill::Solid),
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

fn graphic_info_base(
    graphic_type: &str,
    node: &copperpour_sexp::SexpNode,
) -> Result<FootprintGraphicInfo, FootprintGraphicsError> {
    let layer = node
        .find_str("layer")
        .ok_or_else(|| invalid("footprint_path", "graphic layer is missing"))?
        .to_string();
    let item_id = extract_id_tag(node).map(|tag| tag.value().to_string());
    Ok(FootprintGraphicInfo {
        graphic_type: graphic_type.to_string(),
        layer,
        start: None,
        mid: None,
        end: None,
        center: None,
        radius_mm: None,
        points: None,
        point_count: None,
        closed: None,
        stroke_width_mm: parse_stroke_width(node)?,
        fill: None,
        item_id,
    })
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
            let points = node
                .find("pts")
                .ok_or_else(|| invalid("footprint_path", "polygon points are missing"))?
                .find_all("xy")
                .into_iter()
                .map(|point| {
                    let x = point
                        .get_f64(1)
                        .ok_or_else(|| invalid("footprint_path", "polygon point x is invalid"))?;
                    let y = point
                        .get_f64(2)
                        .ok_or_else(|| invalid("footprint_path", "polygon point y is invalid"))?;
                    let point = Point { x, y };
                    point
                        .validate("polygon point")
                        .map_err(|reason| invalid("footprint_path", reason))?;
                    Ok(point)
                })
                .collect::<Result<Vec<_>, FootprintGraphicsError>>()?;
            info.point_count = Some(points.len());
            info.closed = Some(true);
            info.points = Some(points);
            info.fill = Some(parse_fill(node)?);
        }
        _ => return Err(invalid("footprint_path", "unsupported graphic type")),
    }
    Ok(info)
}

pub(super) fn inspect_graphics(
    source: &str,
    layer_filter: Option<&str>,
) -> Result<Vec<FootprintGraphicInfo>, FootprintGraphicsError> {
    if let Some(layer) = layer_filter {
        if !copperpour_sexp::layers::is_canonical_name(layer) {
            return Err(invalid("graphics_layer", "not a canonical KiCad layer"));
        }
    }
    let tree = copperpour_sexp::parse_sexp(source)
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
        if !is_supported_graphic(tag) {
            continue;
        }
        let info = inspect_graphic(&block)?;
        if layer_filter.is_none_or(|layer| info.layer == layer) {
            graphics.push(info);
        }
    }
    Ok(graphics)
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq)]
pub(super) struct Point {
    pub(super) x: f64,
    pub(super) y: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Fill {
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
pub(super) enum FootprintGraphic {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GraphicsSelector<'a> {
    Layer(&'a str),
    ItemId(&'a str),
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
pub(super) enum GraphicsMode {
    Append,
    Replace,
    Delete,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum FootprintGraphicsError {
    #[error("invalid {field}: {reason}")]
    InvalidArgument { field: String, reason: String },
    #[error("{0}")]
    Conflict(String),
    #[error("{reason}")]
    StaleTarget { target: String, reason: String },
}

#[derive(Debug)]
struct PreparedMutation {
    replacement: String,
    layer: String,
    matched_count: usize,
    added_count: usize,
}

#[derive(Debug, Serialize)]
pub(super) struct FootprintGraphicInfo {
    #[serde(rename = "type")]
    graphic_type: String,
    pub(super) layer: String,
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
    points: Option<Vec<Point>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    point_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    closed: Option<bool>,
    stroke_width_mm: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    fill: Option<Fill>,
    item_id: Option<String>,
}

fn parse_graphics(value: &serde_json::Value) -> Result<Vec<FootprintGraphic>, String> {
    let mut graphics: Vec<FootprintGraphic> =
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    for graphic in &mut graphics {
        graphic.validate_and_normalize()?;
    }
    Ok(graphics)
}

impl Point {
    pub(super) fn validate(self, field: &str) -> Result<(), String> {
        if self.x.is_finite() && self.y.is_finite() {
            Ok(())
        } else {
            Err(format!("{field} coordinates must be finite"))
        }
    }
}

pub(super) fn validate_stroke(width_mm: f64, fill: Option<&Fill>) -> Result<(), String> {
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
    pub(super) fn validate_and_normalize(&mut self) -> Result<(), String> {
        if let Self::Poly { points, .. } = self {
            if points.len() > 1 && points.first() == points.last() {
                points.pop();
            }
        }
        self.validate_as_read()
    }

    /// The checks of [`Self::validate_and_normalize`] without its
    /// normalization, for a graphic read from a library or board: a polygon
    /// keeps a last point that repeats its first, as KiCad wrote it, so the
    /// footprint sent to KiCad matches its library (#1216, as #949 did for
    /// footprint graphics).
    pub(super) fn validate_as_read(&self) -> Result<(), String> {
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

fn serialize_graphics(
    layer: &str,
    graphics: &[FootprintGraphic],
    indent: &str,
    preserved_id: Option<&IdTag>,
) -> String {
    let mut output = String::new();
    // Preserve the original item's uuid/tstamp only on a 1-for-1 replacement;
    // assigning the same ID to multiple primitives would create duplicate UUIDs.
    let id_suffix = match (preserved_id, graphics.len()) {
        (Some(id), 1) => format!(" {}", id.as_clause()),
        _ => String::new(),
    };
    for graphic in graphics {
        output.push('\n');
        output.push_str(indent);
        match graphic {
            FootprintGraphic::Line {
                start,
                end,
                stroke_width_mm,
            } => output.push_str(&format!(
                "(fp_line {} {} {} (layer \"{layer}\"){id_suffix})",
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
                "(fp_arc {} {} {} {} (layer \"{layer}\"){id_suffix})",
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
                "(fp_rect {} {} {} (fill {}) (layer \"{layer}\"){id_suffix})",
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
                    "(fp_circle {} {} {} (fill {}) (layer \"{layer}\"){id_suffix})",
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
                    "(fp_poly (pts {points}) {} (fill {}) (layer \"{layer}\"){id_suffix})",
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

fn is_supported_graphic(tag: &str) -> bool {
    matches!(
        tag,
        "fp_line" | "fp_arc" | "fp_rect" | "fp_circle" | "fp_poly"
    )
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
}

fn prepare_mutation(
    source: &str,
    selector: GraphicsSelector<'_>,
    mode: GraphicsMode,
    graphics: &[FootprintGraphic],
) -> Result<PreparedMutation, FootprintGraphicsError> {
    match selector {
        GraphicsSelector::Layer(layer) => {
            if !copperpour_sexp::layers::is_canonical_name(layer) {
                return Err(invalid("selector.layer", "not a canonical KiCad layer"));
            }
        }
        // handle_set_footprint_graphics refuses an empty item_id and append
        // with item_id before the file is read.
        GraphicsSelector::ItemId(_) => {}
    }
    let tree = copperpour_sexp::parse_sexp(source)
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
        if tag == "group" {
            if let Some(members) = node.find("members").and_then(|members| members.children()) {
                group_members.extend(
                    members
                        .iter()
                        .skip(1)
                        .filter_map(|member| member.as_str())
                        .map(str::to_string),
                );
            }
        }
        if !is_supported_graphic(tag) {
            continue;
        }
        let id_tag = extract_id_tag(&node);
        let matches = match selector {
            GraphicsSelector::Layer(layer) => node.find_str("layer") == Some(layer),
            GraphicsSelector::ItemId(target_id) => {
                id_tag.as_ref().is_some_and(|id| id.value() == target_id)
            }
        };
        if matches {
            let range = find_block_with_leading_whitespace(source, start)
                .ok_or_else(|| invalid("footprint_path", "contains an unbalanced graphic"))?;
            let item_layer = node
                .find_str("layer")
                .ok_or_else(|| invalid("footprint_path", "graphic layer is missing"))?
                .to_string();
            selected.push(SelectedGraphic {
                range,
                id_tag,
                layer: item_layer,
            });
        }
    }

    if let GraphicsSelector::ItemId(target_id) = selector {
        if selected.is_empty() {
            return Err(FootprintGraphicsError::StaleTarget {
                target: target_id.to_string(),
                reason: format!("no supported graphic with item_id '{target_id}' in footprint"),
            });
        }
        if selected.len() > 1 {
            return Err(FootprintGraphicsError::Conflict(format!(
                "multiple graphics match item_id '{target_id}'"
            )));
        }
    }

    if !matches!(mode, GraphicsMode::Append) {
        if let Some(item_id) = selected
            .iter()
            .filter_map(|item| item.id_tag.as_ref().map(IdTag::value))
            .find(|item_id| group_members.iter().any(|member| member == item_id))
        {
            return Err(FootprintGraphicsError::Conflict(format!(
                "selected graphic '{item_id}' is referenced by a footprint group"
            )));
        }
    }

    let effective_layer = match selector {
        GraphicsSelector::Layer(layer) => layer.to_string(),
        GraphicsSelector::ItemId(_) => selected[0].layer.clone(),
    };
    let preserved_id = match (selector, selected.as_slice(), graphics.len()) {
        (GraphicsSelector::ItemId(_), [item], 1) => item.id_tag.as_ref(),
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
    let serialized = serialize_graphics(&effective_layer, graphics, &indent, preserved_id);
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
                let root_end = find_balanced_block(source, 0)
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
                let root_end = find_balanced_block(source, 0)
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

    let replacement = apply_edits(source.to_string(), edits);
    let parsed = copperpour_sexp::parse_sexp(&replacement)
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
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use serde_json::json;
    use std::sync::Arc;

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

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    fn result_body(result: &CallToolResult) -> serde_json::Value {
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text response");
        };
        serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text}"))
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
        assert!(copperpour_sexp::parse_sexp(&format!(
            "(footprint \"T\" (layer \"F.Cu\"){output}\n)"
        ))
        .is_ok());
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
        assert!(!prepared
            .replacement
            .contains("20000000-0000-4000-8000-000000000001"));
        assert!(!prepared
            .replacement
            .contains("20000000-0000-4000-8000-000000000002"));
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
        assert!(prepared
            .replacement
            .contains("20000000-0000-4000-8000-000000000001"));
        assert!(prepared
            .replacement
            .contains("20000000-0000-4000-8000-000000000002"));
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
        assert!(prepared
            .replacement
            .contains(r#"(fp_text user "KEEP ON B.CrtYd""#));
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
    fn library_exposes_the_atomic_graphics_schema() {
        let tool = crate::tools::library::tools()
            .into_iter()
            .find(|tool| tool.name == "set_footprint_graphics")
            .expect("library must expose set_footprint_graphics");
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
                {"required": ["item_id"]}
            ])
        );
        assert!(schema["properties"]["selector"]["properties"]["layer"].is_object());
        assert!(schema["properties"]["selector"]["properties"]["item_id"].is_object());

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
        assert_eq!(types, ["line", "arc", "rect", "circle", "poly"]);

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
            ]
        );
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
  (fp_text user "ignored" (at 0 0) (layer "B.CrtYd")
    (effects (font (size 1 1))))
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
                }
            ])
        );

        let courtyard = inspect_graphics(source, Some("B.CrtYd")).unwrap();
        assert_eq!(courtyard.len(), 4);
        assert!(courtyard.iter().all(|graphic| graphic.layer == "B.CrtYd"));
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
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("(fp_circle"));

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

    #[tokio::test]
    async fn served_dispatch_replaces_single_graphic_by_item_id() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Switch.kicad_mod");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"
            ),
            &path,
        )
        .unwrap();

        let mut config = test_ctx().config;
        config.auto_load_toolsets = true;
        let handler = crate::mcp::handler::McpHandler::new(config).await.unwrap();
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
            include_str!("../../tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"),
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
        assert_eq!(replaced.stroke_width_mm, 0.15);
        // Neighbours on the same layer are untouched
        assert!(after
            .iter()
            .any(|g| g.item_id.as_deref() == Some("27fe9b6a-c6bf-49f0-b603-ec6c5d9b1ab9")));
    }

    #[tokio::test]
    async fn served_dispatch_deletes_single_graphic_by_item_id() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Switch.kicad_mod");
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"
            ),
            &path,
        )
        .unwrap();

        let mut config = test_ctx().config;
        config.auto_load_toolsets = true;
        let handler = crate::mcp::handler::McpHandler::new(config).await.unwrap();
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
            include_str!("../../tests/fixtures/issue_300_omron_b3f_100x_kicad10.kicad_mod"),
            None,
        )
        .unwrap();
        assert_eq!(after.len(), before.len() - 1);
        assert!(!after
            .iter()
            .any(|g| g.item_id.as_deref() == Some(target_id)));
        assert!(after
            .iter()
            .any(|g| g.item_id.as_deref() == Some("27fe9b6a-c6bf-49f0-b603-ec6c5d9b1ab9")));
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
        assert_eq!(after.len(), 2);
        assert!(after
            .iter()
            .any(|g| g.item_id.as_deref() == Some("20000000-0000-4000-8000-000000000001")));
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
        assert!(!prepared
            .replacement
            .contains("20000000-0000-4000-8000-000000000002"));
        assert!(prepared
            .replacement
            .contains("20000000-0000-4000-8000-000000000001"));
    }
}
