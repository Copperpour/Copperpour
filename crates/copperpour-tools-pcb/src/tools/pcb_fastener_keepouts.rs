//! `add_fastener_keepouts`: keep-out rule areas round fastener holes or points.
//!
//! KiCad rule areas are polygons; there is no circular rule area. A screw head
//! or washer bears on a disc, so each keep-out is a regular polygon drawn round
//! that disc: its vertices lie outside the circle and every edge is tangent to,
//! or outside, it, so the polygon never cuts into the disc. The vertex count is
//! the smallest that keeps the polygon within the caller's maximum error of the
//! circle. Vertices sit on whole micrometres, the grid Freerouting needs, and
//! are rounded outward.
//!
//! Writes follow `replace_board_outline`: a dry run (the default) returns the
//! plan and a `plan_revision`; an apply with that revision as
//! `expected_plan_revision` creates every keep-out in one KiCad commit when the
//! board is open there (read back by KIID, then a zone refill, as
//! `add_rule_area` does), else in one write of the saved board file, read back
//! from the file. The revision covers the whole board as read, so any change
//! between dry run and apply refuses the apply without writing.

use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::pcb_board::{attempt_ipc_write_in, BoardWrite, NoLiveBoard};
use crate::tools::pcb_board_outline::COORDINATE_LIMIT_NM;
use crate::tools::pcb_board_rule_area::{
    extract_zone_kiid, observed_json, parse_layers, read_settled_zones, verify_created_readback,
    LayerSelection, RuleAreaRequest, FREEROUTING_RULE_AREA_WARNING, REFILL_POLL_TIMEOUT,
    REFILL_SETTLE_DELAY, ZONE_TYPE_URL,
};
use crate::tools::{get_path, invalid_arg, opt_bool_flag, BoardAccess, ToolContext, ToolDef};
use copperpour_ipc::builders::{self, RuleAreaSpec};
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::gen::kiapi;
use copperpour_ipc::gen::kiapi::board::types::BoardLayer;
use copperpour_sexp::parser::{parse_sexp, SexpNode};
use copperpour_sexp::title_block::quote;
use copperpour_sexp::writer::read_consistent;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::Path;

const OPERATION: &str = "add_fastener_keepouts";
const UNDO_DESCRIPTION: &str = "Add fastener keep-outs";

/// The grid every vertex is put on: Freerouting takes whole micrometres.
const GRID_NM: i64 = 1_000;
/// How far a vertex is pushed out before it is put on the grid, so rounding a
/// coordinate by up to half a grid step in x and in y (at most 0.71 µm
/// radially) cannot bring it, or an edge through it, inside the circle.
const ROUNDING_ALLOWANCE_NM: f64 = GRID_NM as f64;
/// The smallest maximum error accepted: the grid alone can cost up to
/// 1.71 µm (the allowance plus half a grid step diagonally).
const MIN_MAX_ERROR_MM: f64 = 0.002;
const MAX_MAX_ERROR_MM: f64 = 1.0;
/// KiCad's own maximum error for arcs turned into polygons
/// (`ARC_HIGH_DEF`, 0.005 mm), the board default for zone fills.
const DEFAULT_MAX_ERROR_MM: f64 = 0.005;
const MIN_VERTICES: usize = 8;
const MAX_VERTICES: usize = 1024;
const MAX_CENTERS: usize = 256;
/// KiCad 10's first board format (`pcb_io_kicad_sexpr.h`), the format the
/// saved-file rule area block below is written in. KiCad 10.0.6 wrote the
/// rule areas of `tests/fixtures/specctra_rule_areas.kicad_pcb` in it.
const KICAD10_BOARD_VERSION: u64 = 20260206;

/// One fastener's bearing diameter: the largest a head or washer of that
/// designation may be under its standard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Fastener {
    pub(crate) id: &'static str,
    pub(crate) description: &'static str,
    pub(crate) diameter_mm: f64,
    pub(crate) source: &'static str,
}

const ISO_7045: &str = "ISO 7045:2011 table 1, head diameter dk max \
     (cross-recessed pan head screws)";
const ISO_4762: &str = "ISO 4762:2004 table 1, head diameter dk max for knurled heads, \
     which also bounds plain heads (hexagon socket head cap screws)";
const ISO_7089: &str = "ISO 7089:2000 table 1, outside diameter d2 max \
     (plain washers, normal series, product grade A)";

/// The named sizes callers may use instead of a diameter. Values are the
/// standards' maxima, read from the standards' tables on 2026-11-29.
pub(crate) const FASTENERS: &[Fastener] = &[
    Fastener {
        id: "iso7045_m2",
        description: "M2 cross-recessed pan head screw",
        diameter_mm: 4.0,
        source: ISO_7045,
    },
    Fastener {
        id: "iso7045_m2_5",
        description: "M2.5 cross-recessed pan head screw",
        diameter_mm: 5.0,
        source: ISO_7045,
    },
    Fastener {
        id: "iso7045_m3",
        description: "M3 cross-recessed pan head screw",
        diameter_mm: 5.6,
        source: ISO_7045,
    },
    Fastener {
        id: "iso7045_m4",
        description: "M4 cross-recessed pan head screw",
        diameter_mm: 8.0,
        source: ISO_7045,
    },
    Fastener {
        id: "iso4762_m2",
        description: "M2 hexagon socket head cap screw",
        diameter_mm: 3.98,
        source: ISO_4762,
    },
    Fastener {
        id: "iso4762_m2_5",
        description: "M2.5 hexagon socket head cap screw",
        diameter_mm: 4.68,
        source: ISO_4762,
    },
    Fastener {
        id: "iso4762_m3",
        description: "M3 hexagon socket head cap screw",
        diameter_mm: 5.68,
        source: ISO_4762,
    },
    Fastener {
        id: "iso4762_m4",
        description: "M4 hexagon socket head cap screw",
        diameter_mm: 7.22,
        source: ISO_4762,
    },
    Fastener {
        id: "iso7089_m2",
        description: "M2 plain washer",
        diameter_mm: 5.0,
        source: ISO_7089,
    },
    Fastener {
        id: "iso7089_m2_5",
        description: "M2.5 plain washer",
        diameter_mm: 6.0,
        source: ISO_7089,
    },
    Fastener {
        id: "iso7089_m3",
        description: "M3 plain washer",
        diameter_mm: 7.0,
        source: ISO_7089,
    },
    Fastener {
        id: "iso7089_m4",
        description: "M4 plain washer",
        diameter_mm: 9.0,
        source: ISO_7089,
    },
];

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    let fastener_ids: Vec<&str> = FASTENERS.iter().map(|f| f.id).collect();
    tool!(
        "add_fastener_keepouts",
        "Add keep-out rule areas round fastener holes or points: one regular polygon per \
         centre, drawn round a circle of 'diameter_mm' or of a named fastener's head or washer \
         ('fastener': ISO 7045 pan heads, ISO 4762 socket heads, ISO 7089 washers, M2 to M4, at \
         the standard's maximum), plus 'clearance_mm' on the radius. Every vertex lies outside \
         the circle and every edge is tangent to or outside it, so the polygon never cuts into \
         the circle; the vertex count is the smallest that keeps it within 'max_error_mm' of the \
         circle, on whole micrometres. Layers and keep-out flags are the caller's. The default \
         dry run returns the polygons and a plan_revision; apply with dry_run=false and that \
         plan_revision as expected_plan_revision. Applies in one KiCad commit on a live board \
         (read back by KIID, then a zone refill) or in one write of the saved KiCad 10 board \
         file (read back from the file); refuses names that already exist on the board. Take \
         hole centres from get_component_pads.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "centers": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_CENTERS,
                    "description": "Circle centres in mm, e.g. hole centres from get_component_pads; one rule area each",
                    "items": {
                        "type": "object",
                        "properties": {
                            "x": { "type": "number" },
                            "y": { "type": "number" },
                            "name": { "type": "string", "minLength": 1, "description": "Rule area name; default <name_prefix>_<n>, n counting from 1" }
                        },
                        "required": ["x", "y"]
                    }
                },
                "diameter_mm": { "type": "number", "exclusiveMinimum": 0, "maximum": 100, "description": "Circle diameter in mm; give this or 'fastener'" },
                "fastener": { "type": "string", "enum": fastener_ids, "description": "Named fastener whose maximum head or washer diameter is the circle; give this or 'diameter_mm'" },
                "clearance_mm": { "type": "number", "minimum": 0, "maximum": 50, "default": 0, "description": "Added to the circle's radius" },
                "max_error_mm": { "type": "number", "minimum": MIN_MAX_ERROR_MM, "maximum": MAX_MAX_ERROR_MM, "default": DEFAULT_MAX_ERROR_MM, "description": "Largest distance a vertex may stand outside the circle (default KiCad's 0.005 mm arc error)" },
                "layers": {
                    "type": "array",
                    "minItems": 1,
                    "description": "Enabled copper layer names (e.g. ['B.Cu']), or ['*.Cu'] for every enabled copper layer",
                    "items": { "type": "string", "minLength": 1 }
                },
                "name_prefix": { "type": "string", "minLength": 1, "default": "KEEPOUT", "description": "Prefix of default rule area names" },
                "keepout_tracks": { "type": "boolean", "default": true, "description": "Disallow tracks" },
                "keepout_vias": { "type": "boolean", "default": true, "description": "Disallow vias" },
                "keepout_copper_pours": { "type": "boolean", "default": true, "description": "Disallow copper pours" },
                "keepout_pads": { "type": "boolean", "default": false, "description": "Disallow pads" },
                "keepout_footprints": { "type": "boolean", "default": false, "description": "Disallow footprints" },
                "dry_run": { "type": "boolean", "default": true, "description": "Plan only (default); false applies" },
                "expected_plan_revision": { "type": "string", "description": "Required for apply; the plan_revision of a current dry run" }
            },
            "required": ["board", "centers", "layers"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_add_fastener_keepouts(args, ctx).await }
    )
    .with_board_access(BoardAccess::LivePreferredWithFallback)
}

// ─── The request ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
struct Center {
    x_nm: i64,
    y_nm: i64,
    name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct Request {
    centers: Vec<Center>,
    diameter_mm: f64,
    fastener: Option<Fastener>,
    clearance_mm: f64,
    max_error_mm: f64,
    layers: LayerSelection,
    name_prefix: String,
    keepout_tracks: bool,
    keepout_vias: bool,
    keepout_pads: bool,
    keepout_copper_pours: bool,
    keepout_footprints: bool,
}

impl Request {
    fn radius_nm(&self) -> f64 {
        (self.diameter_mm / 2.0 + self.clearance_mm) * 1e6
    }
}

fn number(args: &Value, field: &str) -> Result<Option<f64>, CallToolResult> {
    match &args[field] {
        Value::Null => Ok(None),
        value => value
            .as_f64()
            .map(Some)
            .ok_or_else(|| invalid_arg(field, "must be a number of millimetres")),
    }
}

fn coordinate(value: &Value, field: &str) -> Result<i64, CallToolResult> {
    let Some(mm) = value.as_f64() else {
        return Err(invalid_arg(field, "must be a number of millimetres"));
    };
    let nm = (mm * 1e6).round();
    if nm.abs() > COORDINATE_LIMIT_NM as f64 {
        return Err(invalid_arg(
            field,
            &format!("{mm} mm is beyond the coordinates KiCad keeps on a board"),
        ));
    }
    Ok(nm as i64)
}

fn parse_request(args: &Value) -> Result<Request, CallToolResult> {
    let Some(items) = args["centers"].as_array().filter(|items| !items.is_empty()) else {
        return Err(invalid_arg(
            "centers",
            "must be a non-empty array of {x, y}",
        ));
    };
    if items.len() > MAX_CENTERS {
        return Err(invalid_arg(
            "centers",
            &format!("at most {MAX_CENTERS} centres per call"),
        ));
    }
    let mut centers = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        if !item.is_object() {
            return Err(invalid_arg(
                &format!("centers[{index}]"),
                "must be an object with numeric x and y",
            ));
        }
        let x_nm = coordinate(&item["x"], &format!("centers[{index}].x"))?;
        let y_nm = coordinate(&item["y"], &format!("centers[{index}].y"))?;
        let name = match &item["name"] {
            Value::Null => None,
            Value::String(name) if !name.is_empty() => Some(name.clone()),
            _ => {
                return Err(invalid_arg(
                    &format!("centers[{index}].name"),
                    "must be a non-empty string",
                ))
            }
        };
        centers.push(Center { x_nm, y_nm, name });
    }

    let diameter = number(args, "diameter_mm")?;
    let fastener = match &args["fastener"] {
        Value::Null => None,
        Value::String(id) => match FASTENERS.iter().find(|f| f.id == id) {
            Some(fastener) => Some(*fastener),
            None => {
                return Err(invalid_arg(
                    "fastener",
                    &format!(
                        "'{id}' is not a known fastener; use one of {}",
                        FASTENERS
                            .iter()
                            .map(|f| f.id)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ))
            }
        },
        _ => return Err(invalid_arg("fastener", "must be a fastener name string")),
    };
    let diameter_mm = match (diameter, fastener) {
        (Some(_), Some(_)) => {
            return Err(invalid_arg(
                "diameter_mm",
                "give either 'diameter_mm' or 'fastener', not both",
            ))
        }
        (None, None) => {
            return Err(invalid_arg(
                "diameter_mm",
                "either 'diameter_mm' or 'fastener' is required",
            ))
        }
        (Some(d), None) if !(d > 0.0 && d <= 100.0) => {
            return Err(invalid_arg(
                "diameter_mm",
                "must be more than 0 and at most 100 mm",
            ))
        }
        (Some(d), None) => d,
        (None, Some(fastener)) => fastener.diameter_mm,
    };
    let clearance_mm = number(args, "clearance_mm")?.unwrap_or(0.0);
    if !(0.0..=50.0).contains(&clearance_mm) {
        return Err(invalid_arg("clearance_mm", "must be between 0 and 50 mm"));
    }
    let max_error_mm = number(args, "max_error_mm")?.unwrap_or(DEFAULT_MAX_ERROR_MM);
    if !(MIN_MAX_ERROR_MM..=MAX_MAX_ERROR_MM).contains(&max_error_mm) {
        return Err(invalid_arg(
            "max_error_mm",
            &format!(
                "must be between {MIN_MAX_ERROR_MM} and {MAX_MAX_ERROR_MM} mm; below \
                 {MIN_MAX_ERROR_MM} mm the micrometre grid alone can exceed it"
            ),
        ));
    }
    let name_prefix = match &args["name_prefix"] {
        Value::Null => "KEEPOUT".to_string(),
        Value::String(prefix) if !prefix.is_empty() => prefix.clone(),
        _ => return Err(invalid_arg("name_prefix", "must be a non-empty string")),
    };
    Ok(Request {
        centers,
        diameter_mm,
        fastener,
        clearance_mm,
        max_error_mm,
        layers: parse_layers(args)?,
        name_prefix,
        keepout_tracks: opt_bool_flag(args, "keepout_tracks")?.unwrap_or(true),
        keepout_vias: opt_bool_flag(args, "keepout_vias")?.unwrap_or(true),
        keepout_pads: opt_bool_flag(args, "keepout_pads")?.unwrap_or(false),
        keepout_copper_pours: opt_bool_flag(args, "keepout_copper_pours")?.unwrap_or(true),
        keepout_footprints: opt_bool_flag(args, "keepout_footprints")?.unwrap_or(false),
    })
}

// ─── The polygon ──────────────────────────────────────────────────────────────

/// A polygon drawn round a circle, with what it was measured to be.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CirclePolygon {
    pub(crate) points_nm: Vec<(i64, i64)>,
    /// The farthest a vertex stands outside the circle.
    pub(crate) max_error_nm: f64,
    /// The nearest any edge comes to the centre; never less than the radius.
    pub(crate) inscribed_radius_nm: f64,
}

/// Distance from `p` to the segment `a`–`b`.
fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

/// The nearest the polygon's boundary comes to `center`, and the farthest a
/// vertex stands from it.
pub(crate) fn measure(points_nm: &[(i64, i64)], center: (i64, i64)) -> (f64, f64) {
    let c = (center.0 as f64, center.1 as f64);
    let f = |p: (i64, i64)| (p.0 as f64, p.1 as f64);
    let mut nearest = f64::INFINITY;
    let mut farthest = 0.0_f64;
    for (i, &p) in points_nm.iter().enumerate() {
        let q = points_nm[(i + 1) % points_nm.len()];
        nearest = nearest.min(segment_distance(c, f(p), f(q)));
        farthest = farthest.max((p.0 as f64 - c.0).hypot(p.1 as f64 - c.1));
    }
    (nearest, farthest)
}

/// Whether the polygon holds the whole disc of `radius_nm` about `center`:
/// the centre is on the inner side of every edge and no edge comes nearer to
/// it than the radius.
pub(crate) fn holds_circle(points_nm: &[(i64, i64)], center: (i64, i64), radius_nm: f64) -> bool {
    let c = (center.0 as f64, center.1 as f64);
    let mut sign = 0.0_f64;
    for (i, &p) in points_nm.iter().enumerate() {
        let q = points_nm[(i + 1) % points_nm.len()];
        let turn =
            (q.0 - p.0) as f64 * (c.1 - p.1 as f64) - (q.1 - p.1) as f64 * (c.0 - p.0 as f64);
        if turn == 0.0 || (sign != 0.0 && turn.signum() != sign) {
            return false;
        }
        sign = turn.signum();
    }
    points_nm.len() >= 3 && measure(points_nm, center).0 >= radius_nm
}

fn snap(value: f64) -> i64 {
    ((value / GRID_NM as f64).round() as i64) * GRID_NM
}

/// The regular polygon with the fewest vertices (at least eight) whose every
/// vertex and edge lies on or outside the circle of `radius_nm` about
/// `center`, and whose vertices stand at most `max_error_nm` outside it.
/// `None` when no polygon of up to 1024 vertices achieves that.
pub(crate) fn circle_polygon(
    center: (i64, i64),
    radius_nm: f64,
    max_error_nm: f64,
) -> Option<CirclePolygon> {
    (MIN_VERTICES..=MAX_VERTICES).find_map(|n| {
        let step = std::f64::consts::TAU / n as f64;
        // Circumscribed: the edge midpoints touch the circle.
        let vertex_radius = radius_nm / (step / 2.0).cos() + ROUNDING_ALLOWANCE_NM;
        let points: Vec<(i64, i64)> = (0..n)
            .map(|k| {
                let angle = step * k as f64;
                (
                    snap(center.0 as f64 + vertex_radius * angle.cos()),
                    snap(center.1 as f64 + vertex_radius * angle.sin()),
                )
            })
            .collect();
        let (inscribed, farthest) = measure(&points, center);
        let error = farthest - radius_nm;
        // Defensive: the push-out alone keeps the disc whole. With at least
        // MIN_VERTICES it moves each edge out by at least
        // ROUNDING_ALLOWANCE_NM * cos(pi/8), about 0.92 um, and snapping moves
        // a vertex by at most 0.71 um. No known input fails this check.
        (holds_circle(&points, center, radius_nm) && error <= max_error_nm).then_some(
            CirclePolygon {
                points_nm: points,
                max_error_nm: error,
                inscribed_radius_nm: inscribed,
            },
        )
    })
}

fn mm(nm: f64) -> f64 {
    (nm / 1e3).round() / 1e3
}

fn points_json(points: &[(i64, i64)]) -> Vec<Value> {
    points
        .iter()
        .map(|&(x, y)| json!({ "x": builders::nm_to_mm(x), "y": builders::nm_to_mm(y) }))
        .collect()
}

// ─── The plan ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct Keepout {
    name: String,
    center: (i64, i64),
    polygon: CirclePolygon,
}

#[derive(Debug, Clone)]
struct Plan {
    revision: String,
    layers: Vec<String>,
    keepouts: Vec<Keepout>,
}

impl Plan {
    fn rule_area(&self, keepout: &Keepout, request: &Request) -> RuleAreaRequest {
        RuleAreaRequest {
            layers: LayerSelection {
                wildcard: false,
                explicit: self.layer_ids(),
            },
            points_nm: keepout.polygon.points_nm.clone(),
            name: keepout.name.clone(),
            keepout_tracks: request.keepout_tracks,
            keepout_vias: request.keepout_vias,
            keepout_pads: request.keepout_pads,
            keepout_copper_pours: request.keepout_copper_pours,
            keepout_footprints: request.keepout_footprints,
        }
    }

    fn layer_ids(&self) -> Vec<BoardLayer> {
        self.layers
            .iter()
            .map(|name| builders::layer_from_name(name))
            .collect()
    }
}

fn plan_blocked(reasons: Vec<String>) -> CallToolResult {
    let message = format!("{OPERATION} wrote nothing: {}", reasons.join("; "));
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: OPERATION.to_string(),
            reasons,
        },
        message,
    )
}

/// The copper layers the request names, among the board's enabled ones as
/// its layer table lists them, in the order of KiCad's layer ordinals (F.Cu 0,
/// B.Cu 2, In1.Cu 4 …), which is the order KiCad saves a zone's layers in.
fn resolve_layers(
    tree: &SexpNode,
    selection: &LayerSelection,
) -> Result<Vec<String>, CallToolResult> {
    let mut table: Vec<(i32, String)> = copperpour_sexp::layers::layers(tree)
        .into_iter()
        .filter(|layer| copperpour_sexp::layers::is_copper_name(&layer.name))
        .map(|layer| (layer.id, layer.name))
        .collect();
    table.sort();
    let enabled: Vec<String> = table.into_iter().map(|(_, name)| name).collect();
    for layer in &selection.explicit {
        let name = builders::layer_name(*layer).unwrap_or("unknown");
        if !enabled.iter().any(|enabled| enabled == name) {
            return Err(invalid_arg(
                "layers",
                &format!(
                    "copper layer '{name}' is not enabled on this board; enabled copper layers \
                     are {}",
                    enabled.join(", ")
                ),
            ));
        }
    }
    let resolved: Vec<String> = enabled
        .into_iter()
        .filter(|name| {
            selection.wildcard
                || selection
                    .explicit
                    .iter()
                    .any(|layer| builders::layer_name(*layer) == Some(name.as_str()))
        })
        .collect();
    if resolved.is_empty() {
        return Err(invalid_arg(
            "layers",
            "resolved to no enabled copper layers",
        ));
    }
    Ok(resolved)
}

/// The plan for `request` on `content`, the board as read from `source`.
fn build_plan(
    board_path: &Path,
    source: &str,
    content: &str,
    request: &Request,
) -> anyhow::Result<Result<Plan, CallToolResult>> {
    let tree = parse_sexp(content)?;
    let layers = match resolve_layers(&tree, &request.layers) {
        Ok(layers) => layers,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let radius = request.radius_nm();
    let mut keepouts = Vec::with_capacity(request.centers.len());
    for (index, center) in request.centers.iter().enumerate() {
        let at = (center.x_nm, center.y_nm);
        let Some(polygon) = circle_polygon(at, radius, request.max_error_mm * 1e6) else {
            return Ok(Err(invalid_arg(
                "max_error_mm",
                &format!(
                    "no polygon of up to {MAX_VERTICES} vertices on the micrometre grid stays \
                     within {} mm of a {} mm circle",
                    request.max_error_mm,
                    mm(2.0 * radius)
                ),
            )));
        };
        if polygon
            .points_nm
            .iter()
            .any(|&(x, y)| x.abs() > COORDINATE_LIMIT_NM || y.abs() > COORDINATE_LIMIT_NM)
        {
            return Ok(Err(invalid_arg(
                &format!("centers[{index}]"),
                "the keep-out would reach beyond the coordinates KiCad keeps on a board",
            )));
        }
        let name = center
            .name
            .clone()
            .unwrap_or_else(|| format!("{}_{}", request.name_prefix, index + 1));
        keepouts.push(Keepout {
            name,
            center: at,
            polygon,
        });
    }

    let mut reasons = Vec::new();
    let mut seen = BTreeSet::new();
    for keepout in &keepouts {
        if !seen.insert(keepout.name.as_str()) {
            reasons.push(format!("the name '{}' is given twice", keepout.name));
        }
    }
    let existing: BTreeSet<String> = super::pcb_board_zones::zone_names(content)?
        .into_iter()
        .collect();
    for keepout in &keepouts {
        if existing.contains(&keepout.name) {
            reasons.push(format!(
                "a zone named '{}' is already on the board; delete it with delete_zone or \
                 choose another name",
                keepout.name
            ));
        }
    }
    if !reasons.is_empty() {
        return Ok(Err(plan_blocked(reasons)));
    }

    let mut digest = Sha256::new();
    digest.update(source.as_bytes());
    digest.update([0]);
    digest.update(board_path.canonicalize()?.to_string_lossy().as_bytes());
    digest.update([0]);
    digest.update(content.as_bytes());
    digest.update([0]);
    digest.update(layers.join(",").as_bytes());
    for flag in [
        request.keepout_tracks,
        request.keepout_vias,
        request.keepout_pads,
        request.keepout_copper_pours,
        request.keepout_footprints,
    ] {
        digest.update([u8::from(flag)]);
    }
    for keepout in &keepouts {
        digest.update([1]);
        digest.update(keepout.name.as_bytes());
        for (x, y) in &keepout.polygon.points_nm {
            digest.update(format!("{x},{y};").as_bytes());
        }
    }
    Ok(Ok(Plan {
        revision: format!("sha256:{}", encode_hex(&digest.finalize())),
        layers,
        keepouts,
    }))
}

fn plan_body(
    plan: &Plan,
    request: &Request,
    dry_run: bool,
    source: &str,
) -> serde_json::Map<String, Value> {
    let radius = request.radius_nm();
    let worst = plan
        .keepouts
        .iter()
        .map(|k| k.polygon.max_error_nm)
        .fold(0.0_f64, f64::max);
    let body = json!({
        "dry_run": dry_run,
        "plan_revision": plan.revision,
        "source": source,
        "circle": {
            "diameter_mm": request.diameter_mm,
            "fastener": request.fastener.map(|f| json!({
                "id": f.id,
                "description": f.description,
                "diameter_mm": f.diameter_mm,
                "source": f.source,
            })),
            "clearance_mm": request.clearance_mm,
            "radius_mm": mm(radius),
        },
        "max_error_mm": request.max_error_mm,
        "achieved_max_error_mm": mm(worst),
        "layers": plan.layers,
        "keepout_tracks": request.keepout_tracks,
        "keepout_vias": request.keepout_vias,
        "keepout_pads": request.keepout_pads,
        "keepout_copper_pours": request.keepout_copper_pours,
        "keepout_footprints": request.keepout_footprints,
        "count": plan.keepouts.len(),
        "keepouts": plan.keepouts.iter().map(|k| json!({
            "name": k.name,
            "center": { "x": builders::nm_to_mm(k.center.0), "y": builders::nm_to_mm(k.center.1) },
            "vertex_count": k.polygon.points_nm.len(),
            "max_error_mm": mm(k.polygon.max_error_nm),
            "inscribed_radius_mm": mm(k.polygon.inscribed_radius_nm),
            "points": points_json(&k.polygon.points_nm),
        })).collect::<Vec<_>>(),
        "warning": FREEROUTING_RULE_AREA_WARNING,
    });
    match body {
        Value::Object(map) => map,
        _ => unreachable!("json! of an object"),
    }
}

fn stale_plan(board_path: &Path) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: board_path.display().to_string(),
            reason: "expected_plan_revision does not match the current plan".to_string(),
        },
        "The plan revision is stale: the board, the request, or where the board is read from \
         changed since the dry run. Nothing was written; run the dry run again and apply its \
         plan_revision.",
    )
}

// ─── Handler ──────────────────────────────────────────────────────────────────

async fn handle_add_fastener_keepouts(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = match get_path(args, "board") {
        Ok(path) => path,
        Err(error) => return Ok(invalid_arg("board", &error.to_string())),
    };
    let dry_run = match opt_bool_flag(args, "dry_run") {
        Ok(value) => value.unwrap_or(true),
        Err(refusal) => return Ok(refusal),
    };
    let expected = match &args["expected_plan_revision"] {
        Value::Null => None,
        Value::String(revision) => Some(revision.clone()),
        _ => return Ok(invalid_arg("expected_plan_revision", "must be a string")),
    };
    if !dry_run && expected.is_none() {
        return Ok(invalid_arg(
            "expected_plan_revision",
            "required when dry_run is false",
        ));
    }
    let request = match parse_request(args) {
        Ok(request) => request,
        Err(refusal) => return Ok(refusal),
    };
    let expected = expected.filter(|_| !dry_run);

    let (live_path, live_request, live_expected) =
        (board_path.clone(), request.clone(), expected.clone());
    let attempt = attempt_ipc_write_in(
        ctx,
        &board_path,
        "fastener keep-out",
        move |client, document| {
            apply_live(
                client,
                document,
                &live_path,
                &live_request,
                live_expected.as_deref(),
            )
        },
    )
    .await?;
    match attempt {
        BoardWrite::Ipc(result) | BoardWrite::Refused(result) => Ok(result),
        BoardWrite::File(reason) => apply_file(&board_path, &request, expected.as_deref(), &reason),
    }
}

// ─── Live board ───────────────────────────────────────────────────────────────

fn apply_live(
    client: &KiCadIpcClient,
    document: kiapi::common::types::DocumentSpecifier,
    board_path: &Path,
    request: &Request,
    expected: Option<&str>,
) -> anyhow::Result<CallToolResult> {
    let before = client.save_document_to_string_in(document.clone())?;
    let plan = match build_plan(board_path, "ipc", &before, request)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(refusal),
    };
    let mut body = plan_body(&plan, request, expected.is_none(), "ipc");
    let Some(expected) = expected else {
        return Ok(CallToolResult::json(&body));
    };
    if expected != plan.revision {
        return Ok(stale_plan(board_path));
    }

    let layer_ids = plan.layer_ids();
    let items: Vec<prost_types::Any> = plan
        .keepouts
        .iter()
        .map(|keepout| {
            let zone = builders::build_rule_area(&RuleAreaSpec {
                layers: &layer_ids,
                points_nm: &keepout.polygon.points_nm,
                name: &keepout.name,
                keepout_tracks: request.keepout_tracks,
                keepout_vias: request.keepout_vias,
                keepout_pads: request.keepout_pads,
                keepout_copper_pours: request.keepout_copper_pours,
                keepout_footprints: request.keepout_footprints,
            });
            builders::pack_any(&zone, ZONE_TYPE_URL)
        })
        .collect();

    let mut refusal: Option<CallToolResult> = None;
    let committed = client.run_commit_recovering_in(document.clone(), UNDO_DESCRIPTION, |client| {
        // The gate that counts: the board as it stands inside the commit.
        let current = client.save_document_to_string_in(document.clone())?;
        let now = match build_plan(board_path, "ipc", &current, request)? {
            Ok(plan) => plan.revision,
            Err(_) => String::new(),
        };
        if now != plan.revision {
            refusal = Some(stale_plan(board_path));
            anyhow::bail!("the board changed before the KiCad commit");
        }
        let created = client.create_items_in_reporting(document.clone(), items)?;
        let mut kiids = Vec::with_capacity(created.len());
        for (index, item) in created.into_iter().enumerate() {
            let kiid = item
                .created
                .then(|| item.item.as_ref().and_then(extract_zone_kiid))
                .flatten();
            match kiid {
                Some(kiid) => kiids.push(kiid),
                None => {
                    let detail = if item.error_message.is_empty() {
                        item.status
                    } else {
                        format!("{} ({})", item.status, item.error_message)
                    };
                    let reason = format!(
                        "KiCad did not create keep-out {index} with an identifier: {detail}"
                    );
                    refusal = Some(CallToolResult::error_kind(
                        ToolErrorKind::HandlerError {
                            reason: reason.clone(),
                        },
                        format!("{reason}. The commit was dropped; nothing was written."),
                    ));
                    anyhow::bail!("KiCad refused a keep-out");
                }
            }
        }
        if kiids.len() != plan.keepouts.len() {
            let reason = format!(
                "KiCad reported {} creations for {} keep-outs",
                kiids.len(),
                plan.keepouts.len()
            );
            refusal = Some(CallToolResult::error_kind(
                ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                format!("{reason}. The commit was dropped; nothing was written."),
            ));
            anyhow::bail!("creation count mismatch");
        }
        Ok(kiids)
    });
    let kiids = match committed {
        Ok(kiids) => kiids,
        Err(error) => {
            if error
                .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
                .is_some()
            {
                return Err(error);
            }
            return match refusal {
                Some(result) => Ok(result),
                None => Err(error),
            };
        }
    };

    let uncertain = |reason: String| {
        crate::tools::mutation_outcome_uncertain(
            board_path,
            OPERATION,
            format!("{reason}; created KIIDs {}", kiids.join(", ")),
        )
    };
    let items = match client.get_items_by_id_in(document.clone(), &kiids) {
        Ok(items) => items,
        Err(error) => return Ok(uncertain(format!("post-commit readback failed: {error:#}"))),
    };
    let mut observed = Vec::with_capacity(kiids.len());
    for (keepout, kiid) in plan.keepouts.iter().zip(&kiids) {
        let mine: Vec<prost_types::Any> = items
            .iter()
            .filter(|item| extract_zone_kiid(item).as_deref() == Some(kiid.as_str()))
            .cloned()
            .collect();
        match verify_created_readback(&mine, kiid, &layer_ids, &plan.rule_area(keepout, request)) {
            Ok(seen) => observed.push(observed_json(&seen)),
            Err(boxed) => return Ok(uncertain(boxed.0)),
        }
    }

    let refill = client.refill_zones_in(document.clone());
    if refill.is_ok() {
        std::thread::sleep(REFILL_SETTLE_DELAY);
    }
    let settled = refill
        .as_ref()
        .map_err(|e| anyhow::anyhow!("{e:#}"))
        .and_then(|_| {
            read_settled_zones(REFILL_POLL_TIMEOUT, &kiids, || {
                client.get_items_in(
                    document.clone(),
                    kiapi::common::types::KiCadObjectType::KotPcbZone,
                )
            })
        });
    let (present, filled, diagnostic) = match &settled {
        Ok(after) => (
            Some(after.rule_area_present),
            Some(after.all_copper_filled),
            (!after.rule_area_present)
                .then(|| "a created keep-out was missing after the refill".to_string())
                .or_else(|| {
                    (!after.all_copper_filled).then(|| {
                        "KiCad did not report every copper zone filled after the refill".to_string()
                    })
                }),
        ),
        Err(error) => (
            None,
            None,
            Some(format!("refill or its readback failed: {error:#}")),
        ),
    };
    if present == Some(false) {
        return Ok(uncertain(
            "a created keep-out was missing after the zone refill".to_string(),
        ));
    }
    let complete = present == Some(true) && filled == Some(true);
    body.insert("applied".to_string(), json!(true));
    body.insert("success".to_string(), json!(complete));
    body.insert("readback_verified".to_string(), json!(true));
    body.insert("uuids".to_string(), json!(kiids));
    body.insert("rule_areas".to_string(), json!(observed));
    body.insert("refill_completed".to_string(), json!(complete));
    body.insert("copper_zones_filled".to_string(), json!(filled));
    body.insert("diagnostic".to_string(), json!(diagnostic));
    body.insert(
        "undo".to_string(),
        json!(format!(
            "One KiCad undo step ('{UNDO_DESCRIPTION}') removes every keep-out. The board was \
             not saved."
        )),
    );
    Ok(CallToolResult::json(&body))
}

// ─── Saved board ──────────────────────────────────────────────────────────────

fn flag(disallowed: bool) -> &'static str {
    if disallowed {
        "not_allowed"
    } else {
        "allowed"
    }
}

/// One rule area as KiCad 10 writes it (compare the rule areas of
/// `tests/fixtures/specctra_rule_areas.kicad_pcb`, saved by pcbnew):
/// `(layer …)` for one layer, `(layers …)` for several, KiCad's defaults for
/// the fill settings a rule area keeps, and tab indentation.
fn format_rule_area(
    keepout: &Keepout,
    layers: &[String],
    request: &Request,
    uuid: &str,
    newline: &str,
) -> String {
    let layer_node = match layers {
        [one] => format!("(layer {})", quote(one)),
        many => format!(
            "(layers {})",
            many.iter().map(|l| quote(l)).collect::<Vec<_>>().join(" ")
        ),
    };
    let mut points = String::new();
    for row in keepout.polygon.points_nm.chunks(5) {
        let line: Vec<String> = row
            .iter()
            .map(|&(x, y)| {
                format!(
                    "(xy {} {})",
                    crate::tools::pcb_board_outline::mm_text(x),
                    crate::tools::pcb_board_outline::mm_text(y)
                )
            })
            .collect();
        points.push_str(&format!("{newline}\t\t\t\t{}", line.join(" ")));
    }
    let n = newline;
    format!(
        "\t(zone{n}\t\t{layer_node}{n}\t\t(uuid {uuid}){n}\t\t(name {name}){n}\
         \t\t(hatch edge 0.5){n}\t\t(connect_pads{n}\t\t\t(clearance 0){n}\t\t){n}\
         \t\t(min_thickness 0.25){n}\t\t(keepout{n}\t\t\t(tracks {tracks}){n}\
         \t\t\t(vias {vias}){n}\t\t\t(pads {pads}){n}\t\t\t(copperpour {pours}){n}\
         \t\t\t(footprints {footprints}){n}\t\t){n}\t\t(placement{n}\t\t\t(enabled no){n}\
         \t\t\t(sheetname \"\"){n}\t\t){n}\t\t(fill{n}\t\t\t(thermal_gap 0.5){n}\
         \t\t\t(thermal_bridge_width 0.5){n}\t\t\t(island_removal_mode 0){n}\t\t){n}\
         \t\t(polygon{n}\t\t\t(pts{points}{n}\t\t\t){n}\t\t){n}\t){n}",
        uuid = quote(uuid),
        name = quote(&keepout.name),
        tracks = flag(request.keepout_tracks),
        vias = flag(request.keepout_vias),
        pads = flag(request.keepout_pads),
        pours = flag(request.keepout_copper_pours),
        footprints = flag(request.keepout_footprints),
    )
}

/// What a saved rule area holds, read back by UUID.
#[derive(Debug, Clone, PartialEq)]
struct SavedRuleArea {
    name: String,
    layers: Vec<String>,
    flags: [bool; 5],
    points_nm: Vec<(i64, i64)>,
}

fn parse_mm_nm(node: Option<&SexpNode>) -> Option<i64> {
    let text = node?.as_str()?;
    let mm: f64 = text.parse().ok()?;
    Some(builders::mm_to_nm(mm))
}

fn saved_rule_area(tree: &SexpNode, uuid: &str) -> Option<SavedRuleArea> {
    let zone = tree
        .children()?
        .iter()
        .find(|child| child.head() == Some("zone") && child.find_str("uuid") == Some(uuid))?;
    let mut layers = Vec::new();
    if let Some(layer) = zone.find_str("layer") {
        layers.push(layer.to_string());
    }
    if let Some(list) = zone.find("layers") {
        layers.extend(
            list.children()?
                .iter()
                .skip(1)
                .filter_map(SexpNode::as_str)
                .map(str::to_string),
        );
    }
    let keepout = zone.find("keepout")?;
    let disallowed = |tag: &str| {
        keepout
            .find(tag)
            .and_then(|node| node.get(1))
            .and_then(SexpNode::as_str)
            == Some("not_allowed")
    };
    let pts = zone.find("polygon")?.find("pts")?;
    let mut points_nm = Vec::new();
    for xy in pts.children()?.iter().skip(1) {
        if xy.head() != Some("xy") {
            return None;
        }
        points_nm.push((parse_mm_nm(xy.get(1))?, parse_mm_nm(xy.get(2))?));
    }
    Some(SavedRuleArea {
        name: zone.find_str("name").unwrap_or_default().to_string(),
        layers,
        flags: [
            disallowed("tracks"),
            disallowed("vias"),
            disallowed("pads"),
            disallowed("copperpour"),
            disallowed("footprints"),
        ],
        points_nm,
    })
}

/// The written rule areas as the board read back holds them, or why it does
/// not hold exactly what was written.
fn file_readback(
    after: &str,
    plan: &Plan,
    uuids: &[String],
    request: &Request,
) -> Result<Vec<Value>, String> {
    let tree = parse_sexp(after)
        .map_err(|error| format!("the board read back does not parse: {error}"))?;
    let flags = [
        request.keepout_tracks,
        request.keepout_vias,
        request.keepout_pads,
        request.keepout_copper_pours,
        request.keepout_footprints,
    ];
    let mut observed = Vec::with_capacity(uuids.len());
    for (keepout, uuid) in plan.keepouts.iter().zip(uuids) {
        let saved = saved_rule_area(&tree, uuid)
            .ok_or_else(|| format!("rule area '{uuid}' is not in the board read back"))?;
        let expected = SavedRuleArea {
            name: keepout.name.clone(),
            layers: plan.layers.clone(),
            flags,
            points_nm: keepout.polygon.points_nm.clone(),
        };
        if saved != expected {
            return Err(format!(
                "rule area '{uuid}' read back otherwise than written"
            ));
        }
        observed.push(json!({
            "uuid": uuid,
            "name": saved.name,
            "kind": "rule_area",
            "layers": saved.layers,
            "point_count": saved.points_nm.len(),
        }));
    }
    Ok(observed)
}

fn apply_file(
    board_path: &Path,
    request: &Request,
    expected: Option<&str>,
    reason: &NoLiveBoard,
) -> anyhow::Result<CallToolResult> {
    let content = read_consistent(board_path)?;
    let tree = parse_sexp(&content)?;
    let version = tree.find_str("version").and_then(|v| v.parse::<u64>().ok());
    if version.is_none_or(|v| v < KICAD10_BOARD_VERSION) {
        return Ok(plan_blocked(vec![format!(
            "the saved board's format, version {}, is older than KiCad 10's \
             {KICAD10_BOARD_VERSION}, the format this tool writes rule areas in; open and save \
             the board in KiCad 10 (or run kicad-cli pcb upgrade), or open it in KiCad so the \
             keep-outs go in over IPC",
            version.map_or("none".to_string(), |v| v.to_string())
        )]));
    }
    let plan = match build_plan(board_path, "file", &content, request)? {
        Ok(plan) => plan,
        Err(refusal) => return Ok(refusal),
    };
    let mut body = plan_body(&plan, request, expected.is_none(), "file");
    body.insert("fallback_reason".to_string(), reason.evidence());
    let Some(expected) = expected else {
        return Ok(CallToolResult::json(&body));
    };
    if expected != plan.revision {
        return Ok(stale_plan(board_path));
    }

    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let uuids: Vec<String> = plan
        .keepouts
        .iter()
        .map(|_| super::footprint_kicad10::new_uuid())
        .collect();
    let blocks: String = plan
        .keepouts
        .iter()
        .zip(&uuids)
        .map(|(keepout, uuid)| format_rule_area(keepout, &plan.layers, request, uuid, newline))
        .collect();
    let Some(close) = content.rfind(')') else {
        return Ok(plan_blocked(vec![
            "the board file has no closing parenthesis".to_string(),
        ]));
    };
    // Before the board's closing parenthesis, on a line of their own.
    let line_start = content[..close].rfind('\n').map_or(0, |at| at + 1);
    let insert_at = if content[line_start..close].trim().is_empty() {
        line_start
    } else {
        close
    };
    let next = format!(
        "{}{}{}",
        &content[..insert_at],
        blocks,
        &content[insert_at..]
    );
    if let Some(conflict) =
        crate::tools::replace_if_unchanged(board_path, "board", OPERATION, &content, next)?
    {
        return Ok(conflict);
    }

    let uncertain = |why: String| {
        crate::tools::mutation_outcome_uncertain(
            board_path,
            OPERATION,
            format!("{why}; written UUIDs {}", uuids.join(", ")),
        )
    };
    let after = match read_consistent(board_path) {
        Ok(after) => after,
        Err(error) => {
            return Ok(uncertain(format!(
                "the board could not be read back: {error}"
            )))
        }
    };
    let observed = match file_readback(&after, &plan, &uuids, request) {
        Ok(observed) => observed,
        Err(why) => return Ok(uncertain(why)),
    };
    body.insert("applied".to_string(), json!(true));
    body.insert("success".to_string(), json!(true));
    body.insert("readback_verified".to_string(), json!(true));
    body.insert("uuids".to_string(), json!(uuids));
    body.insert("rule_areas".to_string(), json!(observed));
    body.insert("fallback_warning".to_string(), json!(reason.warning()));
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "pcb_fastener_keepouts_tests.rs"]
mod tests;
