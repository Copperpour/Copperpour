//! `set_footprint_rule_areas` and `get_footprint_info` rule-area inspection:
//! author, replace, delete, and list `(zone … (keepout …))` rule areas in a
//! `.kicad_mod` library footprint (#105).

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::footprint_kicad10::new_uuid;
use crate::tools::footprint_metadata::quote_string;
use crate::tools::{
    footprint_root_reason, invalid_arg, mm_text, read_file_or_refusal, replace_if_unchanged,
    ToolContext, ToolDef,
};
use copperpour_sexp::layers::{is_canonical_name, kicad_id};
use copperpour_sexp::paths::display_path;
use copperpour_sexp::writer::{
    apply_edits, find_balanced_block, find_block_with_leading_whitespace, read_consistent, SexpEdit,
};
use copperpour_sexp::{parse_sexp, prettify, SexpNode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

const OPERATION: &str = "set_footprint_rule_areas";
const MIN_HATCH_PITCH_NM: i64 = 100_000;
const MAX_HATCH_PITCH_NM: i64 = 2_000_000;
/// The largest board unit KiCad keeps (`COORDINATE_LIMIT_NM` in the pcb tools;
/// this crate cannot depend on that one).
const COORDINATE_LIMIT_NM: i64 = i32::MAX as i64 - 10;

/// Millimetres rounded to the nanometre, as KiCad's board reader rounds
/// (`parseBoardUnits`), within the range a board holds.
fn board_coordinate_nm(mm: f64) -> Option<i64> {
    let nm = (mm * 1e6).round();
    (nm.abs() <= COORDINATE_LIMIT_NM as f64).then_some(nm as i64)
}

/// The diagnostic for a coordinate `board_coordinate_nm` rejects.
fn beyond_board_limit(mm: f64) -> String {
    format!(
        "{mm} mm is beyond the ±{} mm KiCad keeps on a board",
        mm_text(COORDINATE_LIMIT_NM)
    )
}

/// Bound a parse diagnostic to 200 characters, matching the schematic tools'
/// `bound_parse_reason` (that crate depends on this one, not the reverse).
fn bound_parse_reason(reason: &str) -> String {
    const MAX_PARSE_REASON_CHARS: usize = 200;
    if reason.chars().count() <= MAX_PARSE_REASON_CHARS {
        return reason.to_owned();
    }
    let truncated: String = reason.chars().take(MAX_PARSE_REASON_CHARS).collect();
    format!("{truncated}...")
}

#[cfg(test)]
#[path = "footprint_rule_areas_tests.rs"]
mod tests;

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "set_footprint_rule_areas",
        "Atomically append, replace, or delete rule areas (keep-out zones) in an existing \
         .kicad_mod footprint, optionally targeting one rule area by item_id (from \
         get_footprint_info; replace and delete only), while preserving pads, graphics, copper \
         zones, properties, groups, and 3D models. Each rule area takes layers (canonical \
         KiCad layer names or '*.Cu', '*In.Cu', 'F&B.Cu'), polygon points or rect in \
         footprint-local millimetres, keepout flags (defaulting to tracks, vias, and pads \
         disallowed; copper pours and footprints allowed), hatch style/pitch, and optional \
         name and priority. Refuses rule areas referenced by a group on replace or delete.",
        json!({
            "type": "object",
            "properties": {
                "footprint_path": {
                    "type": "string",
                    "description": "Path to an existing .kicad_mod footprint file"
                },
                "mode": {
                    "type": "string",
                    "enum": ["append", "replace", "delete"]
                },
                "item_id": {
                    "type": "string",
                    "minLength": 1,
                    "description": "UUID (or legacy tstamp) of a single rule area from get_footprint_info; valid with replace and delete"
                },
                "rule_areas": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "layers": {
                                "type": "array",
                                "minItems": 1,
                                "items": { "type": "string", "minLength": 1 },
                                "description": "Canonical KiCad layer names (e.g. ['F.Cu', 'F.SilkS']) or copper wildcards ('*.Cu', '*In.Cu', 'F&B.Cu')"
                            },
                            "points": {
                                "type": "array",
                                "minItems": 3,
                                "description": "Polygon vertices [{x, y}] in footprint-local millimetres; provide either points or rect, not both",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "x": { "type": "number" },
                                        "y": { "type": "number" }
                                    },
                                    "required": ["x", "y"],
                                    "additionalProperties": false
                                }
                            },
                            "rect": {
                                "type": "object",
                                "description": "Axis-aligned rectangle {x1, y1, x2, y2} in footprint-local millimetres; provide either rect or points, not both",
                                "properties": {
                                    "x1": { "type": "number" },
                                    "y1": { "type": "number" },
                                    "x2": { "type": "number" },
                                    "y2": { "type": "number" }
                                },
                                "required": ["x1", "y1", "x2", "y2"],
                                "additionalProperties": false
                            },
                            "name": {
                                "type": "string",
                                "description": "Optional rule-area name"
                            },
                            "keepout_tracks": {
                                "type": "boolean",
                                "default": true,
                                "description": "Disallow tracks inside the rule area"
                            },
                            "keepout_vias": {
                                "type": "boolean",
                                "default": true,
                                "description": "Disallow vias inside the rule area"
                            },
                            "keepout_pads": {
                                "type": "boolean",
                                "default": true,
                                "description": "Disallow pads inside the rule area"
                            },
                            "keepout_copper_pours": {
                                "type": "boolean",
                                "default": false,
                                "description": "Disallow copper pours inside the rule area"
                            },
                            "keepout_footprints": {
                                "type": "boolean",
                                "default": false,
                                "description": "Disallow footprints inside the rule area"
                            },
                            "hatch": {
                                "type": "string",
                                "enum": ["none", "edge", "full"],
                                "default": "edge",
                                "description": "Border hatch style (default edge)"
                            },
                            "hatch_pitch_mm": {
                                "type": "number",
                                "minimum": 0.1,
                                "maximum": 2.0,
                                "default": 0.5,
                                "description": "Border hatch pitch in millimetres (0.1 to 2.0, default 0.5)"
                            },
                            "priority": {
                                "type": "integer",
                                "minimum": 0,
                                "maximum": 2147483647,
                                "default": 0,
                                "description": "Zone priority (0 to 2147483647, default 0)"
                            }
                        },
                        "required": ["layers"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["footprint_path", "mode"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_set_footprint_rule_areas(args, ctx).await }
    )
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum RuleAreaMode {
    Append,
    Replace,
    Delete,
}

impl RuleAreaMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Append => "append",
            Self::Replace => "replace",
            Self::Delete => "delete",
        }
    }
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum HatchStyle {
    None,
    Edge,
    Full,
}

impl HatchStyle {
    fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Edge => "edge",
            Self::Full => "full",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "none" => Some(Self::None),
            "edge" => Some(Self::Edge),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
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
            Self::Uuid(id) => format!("(uuid {})", quote_string(id)),
            Self::Tstamp(id) => format!("(tstamp {id})"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RuleAreaSpec {
    layers: Vec<String>,
    points_nm: Vec<(i64, i64)>,
    name: String,
    keepout_tracks: bool,
    keepout_vias: bool,
    keepout_pads: bool,
    keepout_copper_pours: bool,
    keepout_footprints: bool,
    hatch: HatchStyle,
    hatch_pitch_nm: i64,
    priority: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PlannedRuleArea {
    id_tag: IdTag,
    spec: RuleAreaSpec,
}

struct RuleAreaRequest<'a> {
    mode: RuleAreaMode,
    item_id: Option<&'a str>,
    rule_areas: Vec<RuleAreaSpec>,
}

struct ExistingRuleArea {
    range: (usize, usize),
    id_tag: Option<IdTag>,
    name: String,
    start: usize,
}

struct PreparedMutation {
    replacement: String,
    matched_count: usize,
    added_count: usize,
    expected_total_count: usize,
    expected_written: Vec<PlannedRuleArea>,
    removed_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ObservedRuleArea {
    item_id: Option<String>,
    name: String,
    layers: Vec<String>,
    points_nm: Vec<(i64, i64)>,
    keepout_tracks: bool,
    keepout_vias: bool,
    keepout_pads: bool,
    keepout_copper_pours: bool,
    keepout_footprints: bool,
    hatch: HatchStyle,
    hatch_pitch_nm: i64,
    priority: u32,
    hole_count: usize,
    placement_enabled: bool,
}

impl ObservedRuleArea {
    fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        if let Some(item_id) = &self.item_id {
            obj.insert("item_id".into(), json!(item_id));
        }
        obj.insert("name".into(), json!(self.name));
        obj.insert("layers".into(), json!(self.layers));
        obj.insert(
            "points".into(),
            json!(self
                .points_nm
                .iter()
                .map(|&(x, y)| json!({
                    "x": copperpour_ipc::builders::nm_to_mm(x),
                    "y": copperpour_ipc::builders::nm_to_mm(y),
                }))
                .collect::<Vec<_>>()),
        );
        obj.insert("point_count".into(), json!(self.points_nm.len()));
        obj.insert("keepout_tracks".into(), json!(self.keepout_tracks));
        obj.insert("keepout_vias".into(), json!(self.keepout_vias));
        obj.insert("keepout_pads".into(), json!(self.keepout_pads));
        obj.insert(
            "keepout_copper_pours".into(),
            json!(self.keepout_copper_pours),
        );
        obj.insert("keepout_footprints".into(), json!(self.keepout_footprints));
        obj.insert("hatch".into(), json!(self.hatch.as_str()));
        obj.insert(
            "hatch_pitch_mm".into(),
            json!(copperpour_ipc::builders::nm_to_mm(self.hatch_pitch_nm)),
        );
        obj.insert("priority".into(), json!(self.priority));
        if self.hole_count > 0 {
            obj.insert("hole_count".into(), json!(self.hole_count));
        }
        if self.placement_enabled {
            obj.insert("placement_enabled".into(), json!(true));
        }
        Value::Object(obj)
    }

    fn matches_planned(&self, planned: &PlannedRuleArea) -> Result<(), String> {
        if self.item_id.as_deref() != Some(planned.id_tag.value()) {
            return Err(format!(
                "expected item_id '{}', read back {:?}",
                planned.id_tag.value(),
                self.item_id
            ));
        }
        let spec = &planned.spec;
        if self.name != spec.name {
            return Err(format!(
                "expected name '{}', read back '{}'",
                spec.name, self.name
            ));
        }
        if self.layers != spec.layers {
            return Err(format!(
                "expected layers {:?}, read back {:?}",
                spec.layers, self.layers
            ));
        }
        if self.points_nm != spec.points_nm {
            return Err(format!(
                "expected {} polygon points, read back {}",
                spec.points_nm.len(),
                self.points_nm.len()
            ));
        }
        if (
            self.keepout_tracks,
            self.keepout_vias,
            self.keepout_pads,
            self.keepout_copper_pours,
            self.keepout_footprints,
        ) != (
            spec.keepout_tracks,
            spec.keepout_vias,
            spec.keepout_pads,
            spec.keepout_copper_pours,
            spec.keepout_footprints,
        ) {
            return Err("keepout flags read back otherwise than written".to_string());
        }
        if self.hatch != spec.hatch || self.hatch_pitch_nm != spec.hatch_pitch_nm {
            return Err("hatch settings read back otherwise than written".to_string());
        }
        if self.priority != spec.priority {
            return Err(format!(
                "expected priority {}, read back {}",
                spec.priority, self.priority
            ));
        }
        if self.hole_count != 0 {
            return Err(format!("expected no holes, read back {}", self.hole_count));
        }
        if self.placement_enabled {
            return Err("expected placement disabled, read back enabled".to_string());
        }
        Ok(())
    }
}

pub(crate) async fn handle_set_footprint_rule_areas<F: crate::tools::ContextFlavor>(
    args: &Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let Some(path) = args["footprint_path"].as_str().map(PathBuf::from) else {
        return Ok(invalid_arg("footprint_path", "missing or not a string"));
    };
    if path.extension().and_then(|ext| ext.to_str()) != Some("kicad_mod") {
        return Ok(invalid_arg("footprint_path", "must end in .kicad_mod"));
    }
    let request = match parse_request(args) {
        Ok(request) => request,
        Err(refusal) => return Ok(refusal),
    };
    if let Ok(metadata) = std::fs::symlink_metadata(&path) {
        if metadata.file_type().is_symlink() {
            return Ok(crate::tools::non_regular_write_refusal(
                &copperpour_sexp::SexpError::NonRegularWriteTarget { path: path.clone() },
                OPERATION,
            )
            .expect("NonRegularWriteTarget always maps to refusal"));
        }
        if !metadata.is_file() {
            return Ok(invalid_arg("footprint_path", "must name a regular file"));
        }
    }

    let source = match read_file_or_refusal(&path, "Footprint file", "Cannot read footprint file")?
    {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    let prepared = match prepare_mutation(&path, &source, &request) {
        Ok(prepared) => prepared,
        Err(refusal) => return Ok(refusal),
    };

    if let Some(refusal) = replace_if_unchanged(
        &path,
        "footprint",
        OPERATION,
        &source,
        prepared.replacement.clone(),
    )? {
        return Ok(refusal);
    }

    let after = match read_consistent(&path) {
        Ok(after) => after,
        Err(error) => {
            return Ok(crate::tools::mutation_outcome_uncertain(
                &path,
                OPERATION,
                format!("post-write readback failed: {error}"),
            ));
        }
    };
    if after != prepared.replacement {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &path,
            OPERATION,
            "footprint changed between write and post-write readback".to_string(),
        ));
    }
    let observed = match verify_rule_areas_readback(
        &after,
        &prepared.expected_written,
        &prepared.removed_ids,
        prepared.expected_total_count,
    ) {
        Ok(observed) => observed,
        Err(reason) => {
            return Ok(crate::tools::mutation_outcome_uncertain(
                &path, OPERATION, reason,
            ));
        }
    };

    let mut response = json!({
        "success": true,
        "footprint_path": path.display().to_string(),
        "mode": request.mode.as_str(),
        "matched_count": prepared.matched_count,
        "added_count": prepared.added_count,
        "rule_area_count": observed.len(),
        "rule_areas": observed,
    });
    if let Some(item_id) = request.item_id {
        response["item_id"] = json!(item_id);
    }
    Ok(CallToolResult::json(&response))
}

fn parse_request(args: &Value) -> Result<RuleAreaRequest<'_>, CallToolResult> {
    let Some(obj) = args.as_object() else {
        return Err(invalid_arg("arguments", "must be a JSON object"));
    };
    if let Some(unknown) = obj.keys().find(|key| {
        !matches!(
            key.as_str(),
            "footprint_path" | "mode" | "item_id" | "rule_areas"
        )
    }) {
        return Err(invalid_arg(unknown, "unknown argument"));
    }

    let mode: RuleAreaMode = serde_json::from_value(args["mode"].clone())
        .map_err(|error| invalid_arg("mode", &error.to_string()))?;

    let item_id = match obj.get("item_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(id)) => {
            if id.trim().is_empty() {
                return Err(invalid_arg("item_id", "must not be empty"));
            }
            Some(id.as_str())
        }
        Some(_) => return Err(invalid_arg("item_id", "must be a string")),
    };

    if item_id.is_some() && matches!(mode, RuleAreaMode::Append) {
        return Err(invalid_arg(
            "item_id",
            "append is not supported with item_id; use replace or delete",
        ));
    }

    let rule_areas = match (mode, obj.get("rule_areas")) {
        (RuleAreaMode::Delete, None | Some(Value::Null)) => Vec::new(),
        (RuleAreaMode::Delete, Some(Value::Array(items))) if items.is_empty() => Vec::new(),
        (RuleAreaMode::Delete, Some(_)) => {
            return Err(invalid_arg(
                "rule_areas",
                "must be omitted or empty in delete mode",
            ));
        }
        (RuleAreaMode::Append | RuleAreaMode::Replace, None | Some(Value::Null)) => {
            return Err(invalid_arg(
                "rule_areas",
                "is required for append and replace modes",
            ));
        }
        (RuleAreaMode::Append | RuleAreaMode::Replace, Some(Value::Array(items)))
            if items.is_empty() =>
        {
            return Err(invalid_arg(
                "rule_areas",
                "must contain at least one rule area",
            ));
        }
        (RuleAreaMode::Append | RuleAreaMode::Replace, Some(Value::Array(items))) => items
            .iter()
            .enumerate()
            .map(|(index, item)| parse_rule_area_spec(item, index))
            .collect::<Result<Vec<_>, _>>()?,
        (RuleAreaMode::Append | RuleAreaMode::Replace, Some(_)) => {
            return Err(invalid_arg(
                "rule_areas",
                "must be an array of rule-area objects",
            ));
        }
    };

    Ok(RuleAreaRequest {
        mode,
        item_id,
        rule_areas,
    })
}

fn parse_rule_area_spec(value: &Value, index: usize) -> Result<RuleAreaSpec, CallToolResult> {
    let prefix = format!("rule_areas[{index}]");
    let Some(obj) = value.as_object() else {
        return Err(invalid_arg(&prefix, "must be an object"));
    };
    if let Some(unknown) = obj.keys().find(|key| {
        !matches!(
            key.as_str(),
            "layers"
                | "points"
                | "rect"
                | "name"
                | "keepout_tracks"
                | "keepout_vias"
                | "keepout_pads"
                | "keepout_copper_pours"
                | "keepout_footprints"
                | "hatch"
                | "hatch_pitch_mm"
                | "priority"
        )
    }) {
        return Err(invalid_arg(&format!("{prefix}.{unknown}"), "unknown key"));
    }

    let layers = parse_spec_layers(obj.get("layers"), &format!("{prefix}.layers"))?;
    let points_nm = parse_spec_geometry(obj, &prefix)?;
    let name = match obj.get("name") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => {
            if s.contains('\0') {
                return Err(invalid_arg(
                    &format!("{prefix}.name"),
                    "must not contain a NUL character",
                ));
            }
            s.clone()
        }
        Some(_) => return Err(invalid_arg(&format!("{prefix}.name"), "must be a string")),
    };

    let opt_bool = |key: &str, default: bool| -> Result<bool, CallToolResult> {
        match obj.get(key) {
            None | Some(Value::Null) => Ok(default),
            Some(Value::Bool(flag)) => Ok(*flag),
            Some(_) => Err(invalid_arg(&format!("{prefix}.{key}"), "must be a boolean")),
        }
    };

    let keepout_tracks = opt_bool("keepout_tracks", true)?;
    let keepout_vias = opt_bool("keepout_vias", true)?;
    let keepout_pads = opt_bool("keepout_pads", true)?;
    let keepout_copper_pours = opt_bool("keepout_copper_pours", false)?;
    let keepout_footprints = opt_bool("keepout_footprints", false)?;

    let hatch = match obj.get("hatch") {
        None | Some(Value::Null) => HatchStyle::Edge,
        Some(Value::String(s)) => HatchStyle::parse(s).ok_or_else(|| {
            invalid_arg(
                &format!("{prefix}.hatch"),
                "must be 'none', 'edge', or 'full'",
            )
        })?,
        Some(_) => {
            return Err(invalid_arg(
                &format!("{prefix}.hatch"),
                "must be 'none', 'edge', or 'full'",
            ))
        }
    };

    let hatch_pitch_nm = match obj.get("hatch_pitch_mm") {
        None | Some(Value::Null) => 500_000,
        Some(v) => {
            let field = format!("{prefix}.hatch_pitch_mm");
            let Some(mm) = v.as_f64() else {
                return Err(invalid_arg(&field, "must be a positive finite number"));
            };
            if !mm.is_finite() || mm <= 0.0 {
                return Err(invalid_arg(&field, "must be a positive finite number"));
            }
            let nm = board_coordinate_nm(mm)
                .ok_or_else(|| invalid_arg(&field, &beyond_board_limit(mm)))?;
            if !(MIN_HATCH_PITCH_NM..=MAX_HATCH_PITCH_NM).contains(&nm) {
                return Err(invalid_arg(&field, "must be between 0.1 and 2.0 mm"));
            }
            nm
        }
    };

    let priority = match obj.get("priority") {
        None | Some(Value::Null) => 0,
        Some(v) => {
            let field = format!("{prefix}.priority");
            if let Some(whole) = v.as_u64() {
                i32::try_from(whole)
                    .map_err(|_| invalid_arg(&field, "priority exceeds i32::MAX"))?
                    as u32
            } else if let Some(float) = v.as_f64() {
                if !float.is_finite() || float < 0.0 || float.fract() != 0.0 {
                    return Err(invalid_arg(&field, "must be a non-negative integer"));
                }
                if float > f64::from(i32::MAX) {
                    return Err(invalid_arg(&field, "priority exceeds i32::MAX"));
                }
                float as u32
            } else {
                return Err(invalid_arg(&field, "must be a non-negative integer"));
            }
        }
    };

    Ok(RuleAreaSpec {
        layers,
        points_nm,
        name,
        keepout_tracks,
        keepout_vias,
        keepout_pads,
        keepout_copper_pours,
        keepout_footprints,
        hatch,
        hatch_pitch_nm,
        priority,
    })
}

fn all_copper_layers() -> impl Iterator<Item = String> {
    std::iter::once("F.Cu".to_string())
        .chain(std::iter::once("B.Cu".to_string()))
        .chain((1..=30).map(|n| format!("In{n}.Cu")))
}

fn parse_spec_layers(value: Option<&Value>, field: &str) -> Result<Vec<String>, CallToolResult> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Err(invalid_arg(
            field,
            "missing or not a non-empty array of KiCad layer names",
        ));
    };
    if items.is_empty() {
        return Err(invalid_arg(field, "must contain at least one layer"));
    }
    let mut expanded = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let item_field = format!("{field}[{i}]");
        let Some(name) = item.as_str() else {
            return Err(invalid_arg(&item_field, "must be a layer name string"));
        };
        match name {
            "*.Cu" => expanded.extend(all_copper_layers()),
            "*In.Cu" => expanded.extend((1..=30).map(|n| format!("In{n}.Cu"))),
            "F&B.Cu" => expanded.extend(["F.Cu".to_string(), "B.Cu".to_string()]),
            layer if is_canonical_name(layer) => expanded.push(layer.to_string()),
            other => {
                return Err(invalid_arg(
                    &item_field,
                    &format!(
                        "'{other}' is not a canonical KiCad layer or copper wildcard \
                         ('*.Cu', '*In.Cu', 'F&B.Cu')"
                    ),
                ));
            }
        }
    }
    expanded.sort_by_key(|name| kicad_id(name).unwrap_or(i32::MAX));
    expanded.dedup();
    Ok(expanded)
}

fn parse_spec_geometry(
    obj: &serde_json::Map<String, Value>,
    prefix: &str,
) -> Result<Vec<(i64, i64)>, CallToolResult> {
    let has_points = !matches!(obj.get("points"), None | Some(Value::Null));
    let has_rect = !matches!(obj.get("rect"), None | Some(Value::Null));
    match (has_points, has_rect) {
        (true, true) => Err(invalid_arg(
            &format!("{prefix}.points"),
            "provide either 'points' or 'rect', not both",
        )),
        (false, false) => Err(invalid_arg(
            &format!("{prefix}.points"),
            "either 'points' or 'rect' is required",
        )),
        (true, false) => parse_points(obj.get("points").unwrap(), &format!("{prefix}.points")),
        (false, true) => parse_rect(obj.get("rect").unwrap(), &format!("{prefix}.rect")),
    }
}

fn parse_points(value: &Value, field: &str) -> Result<Vec<(i64, i64)>, CallToolResult> {
    let Some(items) = value.as_array() else {
        return Err(invalid_arg(field, "must be an array of {x, y} points"));
    };
    if items.len() < 3 {
        return Err(invalid_arg(
            field,
            "rule area polygon requires at least 3 vertices",
        ));
    }
    let mut pts = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let item_field = format!("{field}[{i}]");
        let Some(obj) = item.as_object() else {
            return Err(invalid_arg(
                &item_field,
                "must be an object with numeric 'x' and 'y'",
            ));
        };
        if let Some(unknown) = obj.keys().find(|k| !matches!(k.as_str(), "x" | "y")) {
            return Err(invalid_arg(
                &format!("{item_field}.{unknown}"),
                "unknown key",
            ));
        }
        let x = parse_mm_coord(
            obj.get("x").unwrap_or(&Value::Null),
            &format!("{item_field}.x"),
        )?;
        let y = parse_mm_coord(
            obj.get("y").unwrap_or(&Value::Null),
            &format!("{item_field}.y"),
        )?;
        pts.push((x, y));
    }
    if pts.len() >= 4 && pts.first() == pts.last() {
        pts.pop();
    }
    if pts.windows(2).any(|pair| pair[0] == pair[1]) || pts.first() == pts.last() {
        return Err(invalid_arg(
            field,
            "polygon contains consecutive duplicate vertices",
        ));
    }
    if twice_signed_area(&pts) == 0 {
        return Err(invalid_arg(
            field,
            "rule area polygon has zero area (collinear or coincident vertices)",
        ));
    }
    Ok(pts)
}

fn parse_rect(value: &Value, field: &str) -> Result<Vec<(i64, i64)>, CallToolResult> {
    let Some(obj) = value.as_object() else {
        return Err(invalid_arg(
            field,
            "must be an object with numeric x1, y1, x2, y2",
        ));
    };
    if let Some(unknown) = obj
        .keys()
        .find(|k| !matches!(k.as_str(), "x1" | "y1" | "x2" | "y2"))
    {
        return Err(invalid_arg(&format!("{field}.{unknown}"), "unknown key"));
    }
    let x1 = parse_mm_coord(
        obj.get("x1").unwrap_or(&Value::Null),
        &format!("{field}.x1"),
    )?;
    let y1 = parse_mm_coord(
        obj.get("y1").unwrap_or(&Value::Null),
        &format!("{field}.y1"),
    )?;
    let x2 = parse_mm_coord(
        obj.get("x2").unwrap_or(&Value::Null),
        &format!("{field}.x2"),
    )?;
    let y2 = parse_mm_coord(
        obj.get("y2").unwrap_or(&Value::Null),
        &format!("{field}.y2"),
    )?;
    if x1 == x2 {
        return Err(invalid_arg(
            &format!("{field}.x2"),
            "must differ from rect.x1 (zero-width rectangle)",
        ));
    }
    if y1 == y2 {
        return Err(invalid_arg(
            &format!("{field}.y2"),
            "must differ from rect.y1 (zero-height rectangle)",
        ));
    }
    Ok(vec![(x1, y1), (x2, y1), (x2, y2), (x1, y2)])
}

fn parse_mm_coord(value: &Value, field: &str) -> Result<i64, CallToolResult> {
    let Some(mm) = value.as_f64() else {
        return Err(invalid_arg(field, "must be a number of millimetres"));
    };
    board_coordinate_nm(mm).ok_or_else(|| invalid_arg(field, &beyond_board_limit(mm)))
}

fn twice_signed_area(points: &[(i64, i64)]) -> i128 {
    let mut sum: i128 = 0;
    for index in 0..points.len() {
        let (x1, y1) = points[index];
        let (x2, y2) = points[(index + 1) % points.len()];
        sum += (x1 as i128) * (y2 as i128) - (x2 as i128) * (y1 as i128);
    }
    sum
}

fn malformed_file(path: &std::path::Path, reason: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: display_path(path),
            reason: reason.clone(),
        },
        format!("Invalid footprint file '{}': {reason}", path.display()),
    )
}

fn conflict_result(path: &std::path::Path, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![path.display().to_string()],
        },
        format!("Footprint rule areas were not changed: {reason}"),
    )
}

fn ambiguous_target_result(
    target_id: &str,
    matching: &[ExistingRuleArea],
    mode: RuleAreaMode,
) -> CallToolResult {
    let candidates: Vec<String> = matching
        .iter()
        .map(|area| {
            if area.name.is_empty() {
                format!("byte offset {}", area.start)
            } else {
                format!("{:?} at byte offset {}", area.name, area.start)
            }
        })
        .collect();
    CallToolResult::error_kind(
        ToolErrorKind::AmbiguousTarget {
            target: target_id.to_string(),
            candidates: candidates.clone(),
        },
        format!(
            "Footprint rule areas were not changed: {} rule areas match item_id '{}' ({}), \
             so Copperpour cannot tell which one to {}. Fix the duplicate item_id in the \
             file, or retry without item_id to {} all rule areas.",
            matching.len(),
            target_id,
            candidates.join(", "),
            mode.as_str(),
            mode.as_str()
        ),
    )
}

fn stale_target_result(target: &str, reason: impl Into<String>) -> CallToolResult {
    let reason = reason.into();
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: target.to_string(),
            reason: reason.clone(),
        },
        reason,
    )
}

fn is_rule_area_zone(node: &SexpNode) -> bool {
    node.head() == Some("zone")
        && node
            .children()
            .unwrap_or_default()
            .iter()
            .skip(1)
            .any(|child| matches!(child.head(), Some("keepout" | "placement")))
}

fn extract_id_tag(node: &SexpNode) -> Option<IdTag> {
    if let Some(uuid) = node.find_str("uuid") {
        Some(IdTag::Uuid(uuid.to_string()))
    } else {
        node.find_str("tstamp")
            .map(|tstamp| IdTag::Tstamp(tstamp.to_string()))
    }
}

fn child_indent(source: &str, offset: usize) -> Option<String> {
    let line_start = source[..offset].rfind('\n').map_or(0, |i| i + 1);
    let indent = &source[line_start..offset];
    (!indent.is_empty() && indent.chars().all(|c| matches!(c, ' ' | '\t')))
        .then(|| indent.to_string())
}

fn prepare_mutation(
    path: &std::path::Path,
    source: &str,
    request: &RuleAreaRequest<'_>,
) -> Result<PreparedMutation, CallToolResult> {
    let root = parse_sexp(source)
        .map_err(|error| malformed_file(path, bound_parse_reason(&error.to_string())))?;
    if root.head() != Some("footprint") {
        return Err(malformed_file(path, footprint_root_reason(root.head())));
    }

    let layout = footprint_root_and_children(source, &root)
        .map_err(|reason| malformed_file(path, reason))?;

    let mut rule_areas = Vec::new();
    let mut copper_zone_ids = Vec::new();
    let mut group_members = HashSet::new();
    let mut detected_indent = None;
    let mut last_zone_end = None;
    let mut insertion_anchor = None;

    for child in layout.children {
        let (start, end, node) = (child.start, child.end, child.node);
        if detected_indent.is_none() {
            detected_indent = child_indent(source, start);
        }
        let Some(tag) = node.head() else {
            continue;
        };
        if insertion_anchor.is_none() && matches!(tag, "group" | "embedded_fonts" | "model") {
            insertion_anchor =
                find_block_with_leading_whitespace(source, start).map(|range| range.0);
        }
        match tag {
            "group" => {
                if let Some(members) = node.find("members").and_then(|m| m.children()) {
                    for member in members.iter().skip(1).filter_map(SexpNode::as_str) {
                        group_members.insert(member.to_ascii_lowercase());
                    }
                }
            }
            "zone" => {
                last_zone_end = Some(end);
                let id_tag = extract_id_tag(&node);
                if is_rule_area_zone(&node) {
                    let range =
                        find_block_with_leading_whitespace(source, start).ok_or_else(|| {
                            malformed_file(path, "contains an unbalanced rule area".to_string())
                        })?;
                    rule_areas.push(ExistingRuleArea {
                        range,
                        id_tag,
                        name: node.find_str("name").unwrap_or_default().to_string(),
                        start,
                    });
                } else if let Some(id) = id_tag {
                    copper_zone_ids.push(id.value().to_string());
                }
            }
            _ => {}
        }
    }

    let total_before = rule_areas.len();
    let selected: Vec<ExistingRuleArea> = match request.item_id {
        Some(target_id) => {
            let matching: Vec<ExistingRuleArea> = rule_areas
                .into_iter()
                .filter(|area| {
                    area.id_tag
                        .as_ref()
                        .is_some_and(|id| id.value() == target_id)
                })
                .collect();
            if matching.is_empty() {
                let reason = if copper_zone_ids.iter().any(|id| id == target_id) {
                    format!("zone '{target_id}' is a copper zone, not a rule area")
                } else {
                    format!("no rule area with item_id '{target_id}' in footprint")
                };
                return Err(stale_target_result(target_id, reason));
            }
            if matching.len() > 1 {
                return Err(ambiguous_target_result(target_id, &matching, request.mode));
            }
            matching
        }
        None => rule_areas,
    };

    if !matches!(request.mode, RuleAreaMode::Append) {
        if let Some(id) = selected
            .iter()
            .filter_map(|area| area.id_tag.as_ref().map(IdTag::value))
            .find(|id| group_members.contains(&id.to_ascii_lowercase()))
        {
            return Err(conflict_result(
                path,
                format!("selected rule area '{id}' is referenced by a footprint group"),
            ));
        }
    }

    let preserved_id = match (
        request.item_id,
        selected.as_slice(),
        request.rule_areas.len(),
    ) {
        (Some(_), [existing], 1) => existing.id_tag.clone(),
        _ => None,
    };

    let planned: Vec<PlannedRuleArea> = request
        .rule_areas
        .iter()
        .enumerate()
        .map(|(i, spec)| {
            let id_tag = if i == 0 {
                preserved_id
                    .clone()
                    .unwrap_or_else(|| IdTag::Uuid(new_uuid()))
            } else {
                IdTag::Uuid(new_uuid())
            };
            PlannedRuleArea {
                id_tag,
                spec: spec.clone(),
            }
        })
        .collect();

    let indent = detected_indent.unwrap_or_else(|| "\t".to_string());
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let serialized = serialize_rule_areas(&planned, &indent, newline);

    let matched_count = match request.mode {
        RuleAreaMode::Append => total_before,
        RuleAreaMode::Replace | RuleAreaMode::Delete => selected.len(),
    };
    let added_count = match request.mode {
        RuleAreaMode::Delete => 0,
        RuleAreaMode::Append | RuleAreaMode::Replace => planned.len(),
    };
    let expected_total_count = match request.mode {
        RuleAreaMode::Append => total_before + planned.len(),
        RuleAreaMode::Replace => total_before - selected.len() + planned.len(),
        RuleAreaMode::Delete => total_before - selected.len(),
    };

    let preserved_value = preserved_id.as_ref().map(IdTag::value);
    let removed_ids: Vec<String> = match request.mode {
        RuleAreaMode::Append => Vec::new(),
        RuleAreaMode::Replace | RuleAreaMode::Delete => selected
            .iter()
            .filter_map(|area| area.id_tag.as_ref().map(IdTag::value))
            .filter(|id| Some(*id) != preserved_value)
            .map(str::to_string)
            .collect(),
    };

    let mut edits = Vec::new();
    match request.mode {
        RuleAreaMode::Replace if !selected.is_empty() => {
            let (first, rest) = selected.split_first().expect("non-empty selected");
            edits.push(SexpEdit::replace(first.range.0, first.range.1, serialized));
            edits.extend(
                rest.iter()
                    .map(|area| SexpEdit::delete(area.range.0, area.range.1)),
            );
        }
        RuleAreaMode::Append | RuleAreaMode::Replace if !serialized.is_empty() => {
            insert_rule_areas_edit(
                source,
                layout.close_offset,
                last_zone_end,
                insertion_anchor,
                &serialized,
                newline,
                &mut edits,
            );
        }
        RuleAreaMode::Delete => {
            edits.extend(
                selected
                    .iter()
                    .map(|area| SexpEdit::delete(area.range.0, area.range.1)),
            );
        }
        _ => {}
    }

    let replacement = apply_edits(source.to_string(), edits);
    let parsed = parse_sexp(&replacement).map_err(|error| {
        malformed_file(
            path,
            bound_parse_reason(&format!("replacement does not parse: {error}")),
        )
    })?;
    if parsed.head() != Some("footprint") {
        return Err(malformed_file(
            path,
            "replacement changed the footprint root".to_string(),
        ));
    }

    Ok(PreparedMutation {
        replacement,
        matched_count,
        added_count,
        expected_total_count,
        expected_written: planned,
        removed_ids,
    })
}

struct ChildBlock {
    start: usize,
    end: usize,
    node: SexpNode,
}

struct FootprintRootLayout {
    close_offset: usize,
    children: Vec<ChildBlock>,
}

fn footprint_root_and_children(
    source: &str,
    root: &SexpNode,
) -> Result<FootprintRootLayout, String> {
    let root_start = source.len() - source.trim_start().len();
    let Some(after_open) = source.get(root_start..).and_then(|s| s.strip_prefix('(')) else {
        return Err("missing opening parenthesis on footprint root".to_string());
    };
    let after_ws = after_open.trim_start();
    let Some(after_tag) = after_ws.strip_prefix("footprint") else {
        return Err("footprint root spans do not match parsed structure".to_string());
    };
    if !matches!(
        after_tag.as_bytes().first().copied(),
        Some(b' ' | b'\t' | b'\n' | b'\r' | b'(' | b')')
    ) {
        return Err("footprint root spans do not match parsed structure".to_string());
    }
    let (_, root_end) = find_balanced_block(source, root_start)
        .ok_or_else(|| "unbalanced footprint root".to_string())?;

    let bytes = source.as_bytes();
    let mut spans = Vec::new();
    let mut depth = 0usize;
    let mut child_start = 0usize;
    let mut in_string = false;
    let mut escape_next = false;
    for (offset, &b) in bytes[root_start..root_end].iter().enumerate() {
        let i = root_start + offset;
        if escape_next {
            escape_next = false;
            continue;
        }
        if in_string {
            if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'(' {
            if depth == 1 {
                child_start = i;
            }
            depth += 1;
        } else if b == b')' {
            if depth == 2 {
                spans.push((child_start, i + 1));
            }
            depth = depth.saturating_sub(1);
        }
    }

    let parsed_list_children: Vec<&SexpNode> = root
        .children()
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter(|child| child.children().is_some())
        .collect();
    if spans.len() != parsed_list_children.len() {
        return Err("footprint child spans do not reconcile with parsed tree".to_string());
    }

    let mut children = Vec::with_capacity(spans.len());
    for ((start, end), parsed) in spans.into_iter().zip(parsed_list_children) {
        let node = parse_sexp(&source[start..end])
            .map_err(|error| bound_parse_reason(&format!("invalid top-level item: {error}")))?;
        if node.head() != parsed.head() {
            return Err("footprint child spans do not reconcile with parsed tree".to_string());
        }
        children.push(ChildBlock { start, end, node });
    }

    Ok(FootprintRootLayout {
        close_offset: root_end - 1,
        children,
    })
}

fn insert_rule_areas_edit(
    source: &str,
    root_end: usize,
    last_zone_end: Option<usize>,
    insertion_anchor: Option<usize>,
    serialized: &str,
    newline: &str,
    edits: &mut Vec<SexpEdit>,
) {
    if let Some(offset) = last_zone_end.or(insertion_anchor) {
        edits.push(SexpEdit::insert(offset, serialized.to_string()));
        return;
    }
    let before_close = &source[..root_end];
    let trimmed_end = before_close.trim_end_matches([' ', '\t', '\r', '\n']).len();
    let line_start = before_close.rfind('\n').map_or(0, |i| i + 1);
    if before_close[line_start..].trim().is_empty() && trimmed_end < root_end {
        edits.push(SexpEdit::replace(
            trimmed_end,
            root_end,
            format!("{serialized}{newline}"),
        ));
    } else {
        edits.push(SexpEdit::insert(root_end, format!("{serialized}{newline}")));
    }
}

fn serialize_rule_areas(planned: &[PlannedRuleArea], indent: &str, newline: &str) -> String {
    let mut out = String::new();
    for area in planned {
        let block = serialize_single_rule_area(area, indent, newline);
        out.push_str(newline);
        out.push_str(&block);
    }
    out
}

/// Format one rule area using KiCad 10.0.8's token order and `copperpour_sexp::prettify`
/// layout (`PCB_IO_KICAD_SEXPR::format( const ZONE* )`, then `Prettify`).
fn serialize_single_rule_area(area: &PlannedRuleArea, indent: &str, newline: &str) -> String {
    let spec = &area.spec;
    let flag = |disallowed: bool| {
        if disallowed {
            "not_allowed"
        } else {
            "allowed"
        }
    };
    let layer_clause = match spec.layers.as_slice() {
        [single] => format!("(layer {})", quote_string(single)),
        many => format!(
            "(layers {})",
            many.iter()
                .map(|l| quote_string(l))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    };
    let name_clause = if spec.name.is_empty() {
        String::new()
    } else {
        format!(" (name {})", quote_string(&spec.name))
    };
    let priority_clause = if spec.priority > 0 {
        format!(" (priority {})", spec.priority)
    } else {
        String::new()
    };
    let pts = spec
        .points_nm
        .iter()
        .map(|&(x, y)| format!("(xy {} {})", mm_text(x), mm_text(y)))
        .collect::<Vec<_>>()
        .join(" ");

    let compact = format!(
        "(footprint (zone {layer_clause} {id}{name_clause} (hatch {hatch} {pitch}){priority_clause} \
         (connect_pads (clearance 0)) (min_thickness 0.25) \
         (keepout (tracks {tracks}) (vias {vias}) (pads {pads}) (copperpour {pours}) (footprints {footprints})) \
         (placement (enabled no) (sheetname \"\")) \
         (fill (thermal_gap 0.5) (thermal_bridge_width 0.5) (island_removal_mode 0)) \
         (polygon (pts {pts}))))",
        id = area.id_tag.as_clause(),
        hatch = spec.hatch.as_str(),
        pitch = mm_text(spec.hatch_pitch_nm),
        tracks = flag(spec.keepout_tracks),
        vias = flag(spec.keepout_vias),
        pads = flag(spec.keepout_pads),
        pours = flag(spec.keepout_copper_pours),
        footprints = flag(spec.keepout_footprints),
    );
    let pretty = prettify(&compact);
    let inner = pretty
        .strip_prefix("(footprint\n")
        .and_then(|s| s.strip_suffix("\n)\n"))
        .expect("prettify wraps (footprint ...) cleanly");

    if indent == "\t" && newline == "\n" {
        return inner.to_string();
    }
    inner
        .lines()
        .map(|line| {
            if indent == "\t" {
                line.to_string()
            } else {
                let tabs = line.bytes().take_while(|&b| b == b'\t').count();
                format!("{}{}", indent.repeat(tabs), &line[tabs..])
            }
        })
        .collect::<Vec<_>>()
        .join(newline)
}

fn parse_rule_area_node(zone: &SexpNode) -> Result<ObservedRuleArea, String> {
    let item_id = extract_id_tag(zone).map(|id| id.value().to_string());
    let mut layers = Vec::new();
    if let Some(layer) = zone.find_str("layer") {
        layers.push(layer.to_string());
    }
    if let Some(list) = zone.find("layers") {
        for child in list.children().unwrap_or_default().iter().skip(1) {
            let name = child
                .as_str()
                .ok_or_else(|| "rule area layers list contains a non-string entry".to_string())?;
            layers.push(name.to_string());
        }
    }
    if layers.is_empty() {
        return Err("rule area has no layer".to_string());
    }

    let name = zone.find_str("name").unwrap_or_default().to_string();
    let priority = match zone.find("priority") {
        Some(node) => node
            .get(1)
            .and_then(SexpNode::as_str)
            .and_then(|v| v.parse::<u32>().ok())
            .ok_or_else(|| "rule area priority is invalid".to_string())?,
        None => 0,
    };

    let (hatch, hatch_pitch_nm) = match zone.find("hatch") {
        Some(node) => {
            let style = node
                .get(1)
                .and_then(SexpNode::as_str)
                .and_then(HatchStyle::parse)
                .ok_or_else(|| "rule area hatch style is invalid".to_string())?;
            let pitch_mm = node
                .get_f64(2)
                .ok_or_else(|| "rule area hatch pitch is missing or invalid".to_string())?;
            let pitch_nm = board_coordinate_nm(pitch_mm)
                .filter(|&nm| nm > 0)
                .ok_or_else(|| "rule area hatch pitch is invalid".to_string())?;
            (style, pitch_nm)
        }
        None => (HatchStyle::None, 500_000),
    };

    let (keepout_tracks, keepout_vias, keepout_pads, keepout_copper_pours, keepout_footprints) =
        if let Some(keepout) = zone.find("keepout") {
            let mut flags = [false; 5];
            for rule in keepout.children().unwrap_or_default().iter().skip(1) {
                let what = rule
                    .head()
                    .ok_or_else(|| "rule area keepout contains a non-list".to_string())?;
                let disallowed = match rule.get(1).and_then(SexpNode::as_str) {
                    Some("not_allowed") => true,
                    Some("allowed") => false,
                    _ => {
                        return Err(format!(
                            "rule area keepout '{what}' must be allowed or not_allowed"
                        ))
                    }
                };
                match what {
                    "tracks" => flags[0] = disallowed,
                    "vias" => flags[1] = disallowed,
                    "pads" => flags[2] = disallowed,
                    "copperpour" => flags[3] = disallowed,
                    "footprints" => flags[4] = disallowed,
                    other => return Err(format!("unsupported keepout clause '{other}'")),
                }
            }
            (flags[0], flags[1], flags[2], flags[3], flags[4])
        } else {
            (false, false, false, false, false)
        };

    let placement_enabled = zone
        .find("placement")
        .and_then(|p| p.find_str("enabled"))
        .is_some_and(|v| v == "yes");

    let polygons: Vec<&SexpNode> = zone
        .children()
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter(|child| child.head() == Some("polygon"))
        .collect();
    if polygons.is_empty() {
        return Err("rule area has no polygon outline".to_string());
    }
    let mut all_polys = Vec::with_capacity(polygons.len());
    for poly in polygons {
        let pts = poly
            .find("pts")
            .ok_or_else(|| "rule area polygon has no pts".to_string())?;
        let mut points_nm = Vec::new();
        for pt in pts.children().unwrap_or_default().iter().skip(1) {
            if pt.head() != Some("xy") {
                return Err(format!(
                    "rule area polygon contains unsupported '{}' point",
                    pt.head().unwrap_or("atom")
                ));
            }
            let x = pt
                .get_f64(1)
                .and_then(board_coordinate_nm)
                .ok_or_else(|| "rule area polygon x coordinate is invalid".to_string())?;
            let y = pt
                .get_f64(2)
                .and_then(board_coordinate_nm)
                .ok_or_else(|| "rule area polygon y coordinate is invalid".to_string())?;
            points_nm.push((x, y));
        }
        if points_nm.len() < 3 {
            return Err("rule area polygon has fewer than 3 points".to_string());
        }
        all_polys.push(points_nm);
    }

    Ok(ObservedRuleArea {
        item_id,
        name,
        layers,
        points_nm: all_polys[0].clone(),
        keepout_tracks,
        keepout_vias,
        keepout_pads,
        keepout_copper_pours,
        keepout_footprints,
        hatch,
        hatch_pitch_nm,
        priority,
        hole_count: all_polys.len().saturating_sub(1),
        placement_enabled,
    })
}

fn unreadable_rule_area_json(id: Option<&str>, reason: &str) -> Value {
    let mut obj = serde_json::Map::new();
    if let Some(id_str) = id {
        obj.insert("item_id".into(), json!(id_str));
    }
    obj.insert("unreadable".into(), json!(reason));
    Value::Object(obj)
}

/// Inspect every rule-area `(zone …)` in a parsed footprint for `get_footprint_info`.
/// Copper zones (zones without `keepout` or `placement`) are omitted.
pub(crate) fn inspect_rule_areas(footprint: &SexpNode) -> Vec<Value> {
    footprint
        .children()
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter(|child| is_rule_area_zone(child))
        .map(|zone| match parse_rule_area_node(zone) {
            Ok(obs) => obs.to_json(),
            Err(reason) => {
                unreadable_rule_area_json(extract_id_tag(zone).as_ref().map(IdTag::value), &reason)
            }
        })
        .collect()
}

fn verify_rule_areas_readback(
    after: &str,
    expected_written: &[PlannedRuleArea],
    removed_ids: &[String],
    expected_total_count: usize,
) -> Result<Vec<Value>, String> {
    let tree = parse_sexp(after)
        .map_err(|error| format!("footprint read back does not parse: {error}"))?;
    if tree.head() != Some("footprint") {
        return Err("footprint read back does not have a footprint root".to_string());
    }

    let zone_nodes: Vec<&SexpNode> = tree
        .children()
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter(|child| is_rule_area_zone(child))
        .collect();

    if zone_nodes.len() != expected_total_count {
        return Err(format!(
            "expected {expected_total_count} rule area(s) after write, read back {}",
            zone_nodes.len()
        ));
    }

    let removed_set: BTreeSet<&str> = removed_ids.iter().map(String::as_str).collect();
    let expected_ids: BTreeSet<&str> = expected_written
        .iter()
        .map(|area| area.id_tag.value())
        .collect();

    let mut observed_by_id = std::collections::HashMap::new();
    let mut json_list = Vec::with_capacity(zone_nodes.len());
    for zone in zone_nodes {
        let id = extract_id_tag(zone).map(|tag| tag.value().to_string());
        if let Some(id_str) = id.as_deref() {
            if removed_set.contains(id_str) {
                return Err(format!("removed rule area '{id_str}' is still present"));
            }
        }
        match parse_rule_area_node(zone) {
            Ok(obs) => {
                json_list.push(obs.to_json());
                if let Some(id_str) = obs.item_id.as_deref() {
                    if expected_ids.contains(id_str) {
                        observed_by_id.insert(id_str.to_string(), obs);
                    }
                }
            }
            Err(reason) => {
                if let Some(id_str) = id.as_deref() {
                    if expected_ids.contains(id_str) {
                        return Err(format!(
                            "written rule area '{id_str}' is unreadable: {reason}"
                        ));
                    }
                }
                json_list.push(unreadable_rule_area_json(id.as_deref(), &reason));
            }
        }
    }

    for planned in expected_written {
        let id_str = planned.id_tag.value();
        let Some(obs) = observed_by_id.get(id_str) else {
            return Err(format!("written rule area '{id_str}' missing on readback"));
        };
        obs.matches_planned(planned)
            .map_err(|reason| format!("written rule area '{id_str}': {reason}"))?;
    }

    Ok(json_list)
}
