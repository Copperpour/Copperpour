//! Zone tool arguments, the add_zone implementation shared with
//! `pcb_board_zones`, and zone polygon formatting.

use super::common::optional_positive_mm;
use super::layers::copper_layer_arg;
use super::write_gate::{
    attempt_ipc_write_in, unready, write_board_edits, BoardWrite, UNREADY_STATUSES,
};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::pcb_board_outline::{beyond_board_limit, board_coordinate_nm};
use crate::tools::{get_path, invalid_arg, require_str, ToolContext};
use copperpour_sexp::writer::{new_uuid, SexpEdit};
use serde_json::json;

// ─── Zone construction, shared by `add_zone` and its `add_copper_pour` alias ──

/// KiCad's own defaults for a freshly drawn zone. Shared by both tools so the
/// two cannot hand out different copper for the same request — they used to
/// disagree on `min_width` (0.2 vs 0.25).
pub(crate) const DEFAULT_ZONE_CLEARANCE_MM: f64 = 0.2;
pub(crate) const DEFAULT_ZONE_MIN_WIDTH_MM: f64 = 0.2;

/// The `pad_connection` argument in both the representations it needs: the IPC
/// enum and the token KiCad's `(connect_pads …)` takes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PadConnection {
    Solid,
    Thermal,
    /// Thermal reliefs on plated through-hole pads, other pads solid
    /// (KiCad 10.0.8 `pcbnew/drc/drc_engine.cpp:989-1007`).
    ThermalPth,
    None,
}

impl PadConnection {
    /// `thermal` is KiCad's default for a new zone, so it is ours.
    fn parse(value: &serde_json::Value) -> Result<Self, CallToolResult> {
        match value {
            serde_json::Value::Null => Ok(Self::Thermal),
            serde_json::Value::String(name) => match name.as_str() {
                "solid" => Ok(Self::Solid),
                "thermal" => Ok(Self::Thermal),
                "thermal_pth" => Ok(Self::ThermalPth),
                "none" => Ok(Self::None),
                other => Err(invalid_arg(
                    "pad_connection",
                    &format!(
                        "Unknown pad_connection '{other}'. Expected 'solid', 'thermal', \
                         'thermal_pth' or 'none'."
                    ),
                )),
            },
            _ => Err(invalid_arg(
                "pad_connection",
                "must be 'solid', 'thermal', 'thermal_pth' or 'none'",
            )),
        }
    }

    fn as_ipc(self) -> copperpour_ipc::gen::kiapi::board::types::ZoneConnectionStyle {
        use copperpour_ipc::gen::kiapi::board::types::ZoneConnectionStyle;
        match self {
            Self::Solid => ZoneConnectionStyle::ZcsFull,
            Self::Thermal => ZoneConnectionStyle::ZcsThermal,
            Self::ThermalPth => ZoneConnectionStyle::ZcsPthThermal,
            Self::None => ZoneConnectionStyle::ZcsNone,
        }
    }

    /// The connection KiCad reports for a zone over IPC; `None` for one this
    /// tool does not name, such as `ZCS_INHERITED`.
    pub(crate) fn from_ipc(value: i32) -> Option<Self> {
        use copperpour_ipc::gen::kiapi::board::types::ZoneConnectionStyle;
        match ZoneConnectionStyle::try_from(value).ok()? {
            ZoneConnectionStyle::ZcsFull => Some(Self::Solid),
            ZoneConnectionStyle::ZcsThermal => Some(Self::Thermal),
            ZoneConnectionStyle::ZcsPthThermal => Some(Self::ThermalPth),
            ZoneConnectionStyle::ZcsNone => Some(Self::None),
            _ => None,
        }
    }

    /// The token between `connect_pads` and its `(clearance …)`. Thermal is
    /// spelled by writing nothing at all — that is how the file format says
    /// "the default".
    fn sexp_token(self) -> &'static str {
        match self {
            Self::Solid => " yes",
            Self::Thermal => "",
            Self::ThermalPth => " thru_hole_only",
            Self::None => " no",
        }
    }

    /// The connection a saved `(connect_pads …)` gives, read as KiCad 10.0.8's
    /// parser reads it: no token is thermal (`pcb_io_kicad_sexpr_parser.cpp:8012`,
    /// `:8086-8116`). `None` for a token it does not take.
    pub(crate) fn from_sexp_token(token: Option<&str>) -> Option<Self> {
        match token {
            None => Some(Self::Thermal),
            Some("yes") => Some(Self::Solid),
            Some("thru_hole_only") => Some(Self::ThermalPth),
            Some("no") => Some(Self::None),
            Some(_) => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Thermal => "thermal",
            Self::ThermalPth => "thermal_pth",
            Self::None => "none",
        }
    }
}

/// The `island_removal` argument: which isolated islands of a zone's fill
/// KiCad removes (`ISLAND_REMOVAL_MODE`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum IslandRemoval {
    Always,
    Never,
    /// Those smaller than the zone's minimum island area.
    Area,
}

impl IslandRemoval {
    /// `always` is KiCad's default for a new zone (`zone_settings.cpp:81`), so
    /// it is ours.
    fn parse(value: &serde_json::Value) -> Result<Self, CallToolResult> {
        match value {
            serde_json::Value::Null => Ok(Self::Always),
            serde_json::Value::String(name) => match name.as_str() {
                "always" => Ok(Self::Always),
                "never" => Ok(Self::Never),
                "area" => Ok(Self::Area),
                other => Err(invalid_arg(
                    "island_removal",
                    &format!("unknown value '{other}'; expected 'always', 'never' or 'area'"),
                )),
            },
            _ => Err(invalid_arg(
                "island_removal",
                "must be 'always', 'never' or 'area'",
            )),
        }
    }

    fn as_ipc(self) -> copperpour_ipc::gen::kiapi::board::types::IslandRemovalMode {
        use copperpour_ipc::gen::kiapi::board::types::IslandRemovalMode;
        match self {
            Self::Always => IslandRemovalMode::IrmAlways,
            Self::Never => IslandRemovalMode::IrmNever,
            Self::Area => IslandRemovalMode::IrmArea,
        }
    }

    /// The mode KiCad reports for a zone over IPC; `None` for `IRM_UNKNOWN`.
    pub(crate) fn from_ipc(value: i32) -> Option<Self> {
        use copperpour_ipc::gen::kiapi::board::types::IslandRemovalMode;
        match IslandRemovalMode::try_from(value).ok()? {
            IslandRemovalMode::IrmAlways => Some(Self::Always),
            IslandRemovalMode::IrmNever => Some(Self::Never),
            IslandRemovalMode::IrmArea => Some(Self::Area),
            IslandRemovalMode::IrmUnknown => None,
        }
    }

    /// `(island_removal_mode N)`: `ISLAND_REMOVAL_MODE`'s value.
    fn file_mode(self) -> u8 {
        match self {
            Self::Always => 0,
            Self::Never => 1,
            Self::Area => 2,
        }
    }

    /// The mode a saved `(island_removal_mode N)` gives, read as KiCad 10.0.8's
    /// parser reads it: a value it does not take leaves `always`
    /// (`pcb_io_kicad_sexpr_parser.cpp:8006-8007`, `:8262-8269`).
    pub(crate) fn from_file_mode(mode: i64) -> Self {
        match mode {
            1 => Self::Never,
            2 => Self::Area,
            _ => Self::Always,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Never => "never",
            Self::Area => "area",
        }
    }
}

/// KiCad's minimum island area for a new zone, in mm² (`zone_settings.cpp:82`).
pub(crate) const DEFAULT_MIN_ISLAND_AREA_MM2: f64 = 10.0;

/// The largest island area a KiCad board file holds, in mm²: KiCad 10.0.8
/// reads `(island_area_min …)` as an `int` of mm² × 10⁶, clamped at
/// `INT_MAX - 10` (`pcb_io_kicad_sexpr_parser.cpp:94`, `:217-227`, `:8271-8276`).
pub(crate) const MAX_MIN_ISLAND_AREA_MM2: f64 = (i32::MAX - 10) as f64 / 1_000_000.0;

/// A zone's thermal relief and island removal, as `add_zone`'s arguments give
/// them, KiCad's defaults for those left out, a spoke no narrower than
/// `min_width`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ZoneFill {
    thermal_gap: f64,
    thermal_spoke_width: f64,
    islands: IslandRemoval,
    /// Only with [`IslandRemoval::Area`].
    min_island_area_mm2: Option<f64>,
}

impl ZoneFill {
    fn from_args(args: &serde_json::Value, min_width: f64) -> Result<Self, CallToolResult> {
        let thermal_gap = optional_positive_mm(args, "thermal_gap")?
            .unwrap_or(copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM);
        // KiCad's fill draws no spoke narrower than the zone's minimum width
        // (`zone_filler.cpp:3499-3501`). A spoke width left out is at least
        // min_width, as KiCad raises a pad's own spoke width to it
        // (`drc_engine.cpp:1264-1272`); one given narrower is refused, as
        // KiCad's zone dialog refuses it (`panel_zone_properties.cpp:418-422`).
        let thermal_spoke_width = match optional_positive_mm(args, "thermal_spoke_width")? {
            None => copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM.max(min_width),
            Some(width)
                if copperpour_ipc::builders::mm_to_nm(width)
                    < copperpour_ipc::builders::mm_to_nm(min_width) =>
            {
                return Err(invalid_arg(
                    "thermal_spoke_width",
                    &format!(
                        "{width} mm is narrower than min_width ({min_width} mm); KiCad's fill \
                         draws no spoke narrower than a zone's minimum width. Pass a \
                         thermal_spoke_width of at least min_width."
                    ),
                ));
            }
            Some(width) => width,
        };
        let islands = IslandRemoval::parse(&args["island_removal"])?;
        let area = match &args["min_island_area_mm2"] {
            serde_json::Value::Null => None,
            value => match value.as_f64().filter(|area| area.is_finite()) {
                Some(area) if (0.0..=MAX_MIN_ISLAND_AREA_MM2).contains(&area) => Some(area),
                _ => {
                    return Err(invalid_arg(
                        "min_island_area_mm2",
                        &format!(
                            "must be a number of mm² from 0 to {MAX_MIN_ISLAND_AREA_MM2}, the \
                             largest island area a KiCad board file holds"
                        ),
                    ))
                }
            },
        };
        let min_island_area_mm2 = match (islands, area) {
            (IslandRemoval::Area, area) => Some(area.unwrap_or(DEFAULT_MIN_ISLAND_AREA_MM2)),
            (_, None) => None,
            (_, Some(_)) => {
                return Err(invalid_arg(
                    "min_island_area_mm2",
                    "applies only with island_removal 'area'",
                ))
            }
        };
        Ok(Self {
            thermal_gap,
            thermal_spoke_width,
            islands,
            min_island_area_mm2,
        })
    }

    /// The tokens KiCad 10.0.8 writes inside a zone's `(fill …)` after its
    /// fill state, in its order (`pcb_io_kicad_sexpr.cpp:3000-3033`).
    fn sexp(&self) -> String {
        let area = match self.min_island_area_mm2 {
            Some(area) => format!(" (island_area_min {area})"),
            None => String::new(),
        };
        format!(
            "(thermal_gap {}) (thermal_bridge_width {}) (island_removal_mode {}){area}",
            self.thermal_gap,
            self.thermal_spoke_width,
            self.islands.file_mode()
        )
    }
}

/// The JSON schema both zone tools advertise. One definition so `add_zone` and
/// `add_copper_pour` cannot drift apart again.
pub(crate) fn zone_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "board":      { "type": "string", "description": "Path to the .kicad_pcb file" },
            "net_name":   { "type": "string", "description": "Net name (e.g. 'GND')" },
            "layer":      { "type": "string", "description": "Copper layer (e.g. 'F.Cu')" },
            "points": {
                "type": "array",
                "description": "Polygon vertices as [{x, y}], in mm",
                "items": { "type": "object", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] }
            },
            "clearance":  { "type": "number", "description": "Zone clearance in mm", "default": DEFAULT_ZONE_CLEARANCE_MM, "minimum": 0 },
            "min_width":  { "type": "number", "description": "Minimum fill width in mm", "default": DEFAULT_ZONE_MIN_WIDTH_MM, "exclusiveMinimum": 0 },
            "name":       { "type": "string", "description": "Optional zone name, as shown in pcbnew's zone properties" },
            "priority":   { "type": "integer", "description": "Higher priority wins where zones overlap", "default": 0, "minimum": 0 },
            "pad_connection": {
                "type": "string",
                "description": "How the pour attaches to pads on its net; 'thermal_pth' gives plated through-hole pads thermal reliefs and other pads solid copper",
                "enum": ["solid", "thermal", "thermal_pth", "none"],
                "default": "thermal"
            },
            "thermal_gap": { "type": "number", "description": "Gap between a pad and the pour round its thermal relief, in mm", "default": copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM, "exclusiveMinimum": 0 },
            "thermal_spoke_width": { "type": "number", "description": "Width of thermal relief spokes in mm, at least min_width: KiCad's fill draws no narrower spoke. Left out, 0.5 or min_width if wider", "exclusiveMinimum": 0 },
            "island_removal": {
                "type": "string",
                "description": "Which isolated islands of the fill KiCad removes: all, none, or those smaller than min_island_area_mm2",
                "enum": ["always", "never", "area"],
                "default": "always"
            },
            "min_island_area_mm2": { "type": "number", "description": "With island_removal 'area' only, the smallest island kept, in mm²; 10 if left out", "minimum": 0, "maximum": MAX_MIN_ISLAND_AREA_MM2 }
        },
        "required": ["board", "net_name", "layer", "points"]
    })
}

/// A zone S-expression in the same format the rest of the board uses: KiCad 10
/// gets `(net "GND")` and `(layers …)`, legacy boards keep the id +
/// `(net_name …)` pair and singular `(layer …)`. The net reference comes from
/// [`copperpour_sexp::net::net_ref_for_write`] — resolved structurally, never by
/// string offset, which is how zones used to land on net 0 (#192).
///
/// Only the fallback path writes this; the live-KiCad path goes through
/// [`copperpour_ipc::builders::build_zone`], and the two are kept in step by
/// taking the same [`ZoneFill`] and sharing the hatch-pitch constant.
#[allow(clippy::too_many_arguments)]
fn format_zone_polygon(
    net: &copperpour_sexp::net::NetRef,
    layer: &str,
    clearance: f64,
    min_width: f64,
    points: &[(f64, f64)],
    name: &str,
    priority: u32,
    connection: PadConnection,
    fill: &ZoneFill,
) -> String {
    let uuid = new_uuid();
    let pts: String = points
        .iter()
        .map(|(x, y)| format!("\n      (xy {x} {y})"))
        .collect();
    // KiCad omits both of these at their defaults, and so do we: an explicit
    // `(priority 0)` is legal but is not what pcbnew writes.
    let name_node = if name.is_empty() {
        String::new()
    } else {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\n    (name \"{escaped}\")")
    };
    let priority_node = if priority == 0 {
        String::new()
    } else {
        format!("\n    (priority {priority})")
    };
    let connect = connection.sexp_token();
    let hatch_pitch = copperpour_ipc::builders::ZONE_BORDER_PITCH_MM;
    format!(
        "\n  (zone {net_nodes} {layer_node}{name_node} (uuid \"{uuid}\"){priority_node}\n    \
         (hatch edge {hatch_pitch})\n    (connect_pads{connect} (clearance {clearance}))\n    \
         (min_thickness {min_width})\n    \
         (fill yes {fill})\n    \
         (polygon (pts{pts}\n    ))\n  )",
        net_nodes = net.zone_net_nodes(),
        layer_node = net.zone_layer_node(layer),
        fill = fill.sexp(),
    )
}

/// Why KiCad cannot take a command now, and what the caller does about it,
/// when `error` is KiCad answering one of [`UNREADY_STATUSES`]. A KiCad still
/// starting refuses the board lookup before `add_zone` gets this far.
fn unready_status(error: &anyhow::Error) -> Option<(&'static str, &'static str)> {
    let status = copperpour_ipc::client::ApiStatusError::from_error(error)?;
    UNREADY_STATUSES
        .contains(&status.code_name.as_str())
        .then(|| unready(&status.code_name))
}

fn optional_non_negative_mm(
    args: &serde_json::Value,
    field: &str,
) -> Result<Option<f64>, CallToolResult> {
    match &args[field] {
        serde_json::Value::Null => Ok(None),
        value => {
            let Some(v) = value.as_f64().filter(|v| v.is_finite()) else {
                return Err(invalid_arg(field, "must be a finite number of millimetres"));
            };
            if v < 0.0 {
                return Err(invalid_arg(field, "must be zero or greater"));
            }
            if board_coordinate_nm(v).is_none() {
                return Err(invalid_arg(field, &beyond_board_limit(v)));
            }
            Ok(Some(v))
        }
    }
}

fn optional_priority(args: &serde_json::Value) -> Result<u32, CallToolResult> {
    match &args["priority"] {
        serde_json::Value::Null => Ok(0),
        value => {
            let parsed = if let Some(v) = value.as_u64() {
                u32::try_from(v).ok()
            } else if let Some(v) = value.as_f64() {
                (v.is_finite() && v.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&v))
                    .then_some(v as u32)
            } else {
                None
            };
            parsed.ok_or_else(|| {
                invalid_arg("priority", "must be a non-negative integer fitting in u32")
            })
        }
    }
}

fn optional_zone_name(args: &serde_json::Value) -> Result<String, CallToolResult> {
    match &args["name"] {
        serde_json::Value::Null => Ok(String::new()),
        serde_json::Value::String(name) => Ok(name.clone()),
        _ => Err(invalid_arg("name", "must be a string")),
    }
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

fn bounded_parse_error(error: &copperpour_sexp::SexpError) -> String {
    const MAX_LEN: usize = 200;
    let raw = error.to_string();
    if raw.chars().count() <= MAX_LEN {
        raw
    } else {
        let prefix: String = raw.chars().take(MAX_LEN).collect();
        format!("{prefix}...")
    }
}

/// Shared implementation of `add_zone` and its `add_copper_pour` alias.
///
/// IPC first: with KiCAD live on the board, the zone is created through the
/// API and refilled, so it appears immediately and is part of the user's undo
/// stack. Only when no live KiCAD answers does this fall back to inserting the
/// `(zone …)` S-expression, which is reported with an explicit warning — a
/// file-only edit is invisible to an open pcbnew and is discarded by its next
/// save (#192), and that is exactly what `add_zone` used to do unconditionally.
pub(crate) async fn add_zone_impl(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match copper_layer_arg(args, None) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let clearance = match optional_non_negative_mm(args, "clearance") {
        Ok(v) => v.unwrap_or(DEFAULT_ZONE_CLEARANCE_MM),
        Err(e) => return Ok(e),
    };
    let min_width = match optional_positive_mm(args, "min_width") {
        Ok(v) => v.unwrap_or(DEFAULT_ZONE_MIN_WIDTH_MM),
        Err(e) => return Ok(e),
    };
    let zone_name = match optional_zone_name(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let priority = match optional_priority(args) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let connection = match PadConnection::parse(&args["pad_connection"]) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let fill = match ZoneFill::from_args(args, min_width) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let pts_arr = match args["points"].as_array() {
        Some(a) => a.clone(),
        None => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "points".to_string(),
                    reason: "must be an array".to_string(),
                },
                "Missing 'points' array".to_string(),
            ))
        }
    };

    // A polygon is not a batch: a zone without one of its vertices covers
    // other copper than asked, so a vertex missing `x` or `y` refuses the call.
    let mut points: Vec<(f64, f64)> = Vec::with_capacity(pts_arr.len());
    let mut points_nm: Vec<(i64, i64)> = Vec::with_capacity(pts_arr.len());
    for (i, p) in pts_arr.iter().enumerate() {
        let coordinate = |key: &str| {
            let field = format!("points[{i}].{key}");
            let mm = p[key]
                .as_f64()
                .ok_or_else(|| invalid_arg(&field, "missing or not a number"))?;
            let nm = board_coordinate_nm(mm)
                .ok_or_else(|| invalid_arg(&field, &beyond_board_limit(mm)))?;
            Ok((mm, nm))
        };
        let (x, x_nm) = match coordinate("x") {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        let (y, y_nm) = match coordinate("y") {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };
        points.push((x, y));
        points_nm.push((x_nm, y_nm));
    }

    if points.len() < 3 {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "points".to_string(),
                reason: "must contain at least 3 points".to_string(),
            },
            "Zone requires at least 3 points".to_string(),
        ));
    }

    if twice_signed_area(&points_nm) == 0 {
        return Ok(invalid_arg(
            "points",
            "zone polygon has zero signed area (collinear, coincident, or self-cancelling vertices)",
        ));
    }

    let describe = || {
        json!({
            "net": net_name,
            "layer": layer,
            "point_count": points.len(),
            "name": zone_name,
            "priority": priority,
            "pad_connection": connection.as_str(),
        })
    };

    let net_ipc = net_name.clone();
    let layer_ipc = layer.clone();
    let name_ipc = zone_name.clone();
    let points_ipc = points.clone();
    // KiCad rejects a zone with no layer on the board as a generic item
    // rejection; named here, before anything is sent, it is the caller's
    // `layer` to correct.
    let ipc_attempt = attempt_ipc_write_in(ctx, &board_path, "zone", move |c, document| {
        // KiCad answering busy or not ready before handling a command means
        // no zone exists. The refusal wraps KiCad's answer, so its status
        // stays the recovery evidence.
        let refuse_unready = |error: anyhow::Error| match unready_status(&error) {
            Some((cause, advice)) => {
                let mut refusal = copperpour_ipc::PreflightRefusal::check_incomplete(
                    format!("{cause}, so no zone was created"),
                    &error,
                );
                refusal.reason = format!("{}. {advice}", refusal.reason);
                error.context(refusal)
            }
            None => error,
        };
        let enabled_copper: Vec<String> = c
            .get_enabled_layers_in(document)
            .map_err(refuse_unready)?
            .layers
            .into_iter()
            .map(|layer| layer.name)
            .filter(|name| copperpour_sexp::layers::is_copper_name(name))
            .collect();
        if !enabled_copper.iter().any(|enabled| enabled == &layer_ipc) {
            return Ok(Err(enabled_copper));
        }
        let spec = copperpour_ipc::builders::ZoneSpec {
            layer: &layer_ipc,
            net_name: &net_ipc,
            points: &points_ipc,
            clearance_mm: clearance,
            min_thickness_mm: min_width,
            name: &name_ipc,
            priority,
            connection: connection.as_ipc(),
            thermal_gap_mm: fill.thermal_gap,
            thermal_spoke_width_mm: fill.thermal_spoke_width,
            island_mode: fill.islands.as_ipc(),
            // KiCad keeps the area it is sent whatever the mode (`zone.cpp:408`),
            // and a closed board's zone without `(island_area_min …)` reloads
            // with the default, so that is what is sent outside `area`.
            min_island_area_mm2: fill
                .min_island_area_mm2
                .unwrap_or(DEFAULT_MIN_ISLAND_AREA_MM2),
        };
        let added = c.add_zone(&spec).map_err(refuse_unready)?;
        // Once the zone exists, KiCad refusing the refill because it is busy
        // leaves an unfilled zone, which a retry would duplicate.
        let unfilled = match added.refill {
            Ok(()) => None,
            Err(error) if unready_status(&error).is_some() => Some(format!("{error:#}")),
            Err(error) => return Err(error),
        };
        let zone_id = added.id;
        Ok(Ok((zone_id, unfilled)))
    })
    .await?;

    let fallback_reason = match ipc_attempt {
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::Ipc(Err(enabled)) => {
            return Ok(crate::tools::invalid_arg(
                "layer",
                &format!(
                    "layer '{layer}' is not enabled on the board; enabled: {}",
                    enabled.join(", ")
                ),
            ))
        }
        BoardWrite::Ipc(Ok((zone_id, unfilled))) => {
            let mut body = describe();
            body["source"] = json!("ipc");
            body["zone_id"] = match zone_id {
                Some(id) => json!(id),
                None => serde_json::Value::Null,
            };
            if let Some(refused) = unfilled {
                body["zones_refilled"] = json!(false);
                body["warning"] = json!(format!(
                    "The zone was created but not filled: KiCad refused the refill ({refused}). \
                     Do not add it again; run refill_zones once KiCad is free."
                ));
            }
            return Ok(CallToolResult::json(&body));
        }
        BoardWrite::File(reason) => reason,
    };

    let content =
        match crate::tools::read_file_or_refusal(&board_path, "Board file", "Cannot read board")? {
            Ok(content) => content,
            Err(refusal) => return Ok(refusal),
        };
    let has_parenthesized_root = content
        .trim_start_matches([' ', '\t', '\r', '\n'])
        .starts_with('(');
    let tree = match copperpour_sexp::parse_sexp(&content) {
        Ok(tree) if has_parenthesized_root && tree.head() == Some("kicad_pcb") => tree,
        Ok(_) => {
            let reason = "saved file is not a kicad_pcb document".to_string();
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                format!("Cannot parse board '{}': {reason}", board_path.display()),
            ));
        }
        Err(error) => {
            let reason = bounded_parse_error(&error);
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                format!("Cannot parse board '{}': {reason}", board_path.display()),
            ));
        }
    };
    let Some(net) = copperpour_sexp::net::net_ref_for_write(&tree, &net_name) else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "net_name".to_string(),
                reason: format!("net '{net_name}' is not declared in the board's net table"),
            },
            format!(
                "Net '{net_name}' is not declared in {}'s net table. On this legacy-format board \
                 a zone must reference a declared net id — writing it anyway would attach the \
                 copper to net 0, the unconnected pseudo-net (#192). Declare it first with \
                 add_net, or check the name with get_nets_list.",
                board_path.display()
            ),
        ));
    };
    let zone_sexp = format_zone_polygon(
        &net, &layer, clearance, min_width, &points, &zone_name, priority, connection, &fill,
    );

    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_zone",
        content,
        vec![SexpEdit::insert(close_pos, zone_sexp)],
    )? {
        return Ok(conflict);
    }

    let mut body = describe();
    body["source"] = json!("file");
    body["fallback_reason"] = fallback_reason.evidence();
    body["warning"] = json!(fallback_reason.warning());
    Ok(CallToolResult::json(&body))
}

pub(super) async fn handle_add_zone(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    add_zone_impl(args, ctx).await
}
