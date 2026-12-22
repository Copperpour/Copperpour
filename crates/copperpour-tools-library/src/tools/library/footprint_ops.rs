//! Footprint creation and pad editing tools (`create_footprint`, `edit_footprint_pad`).

use super::pad_copper::{PadCopperObserved, PadCopperRequest};
use super::{DrillOffsetRequest, footprint_drill_sexp, parse_drill_offset_request};
use crate::mcp::protocol::CallToolResult;
use crate::tools::footprint_kicad10;
use crate::tools::solder_margins;
use crate::tools::{ToolContext, get_path, invalid_arg, require_array, require_str};
use copperpour_ipc::builders::mm_to_nm;
use copperpour_sexp::bounds::{Bbox, pad_bbox};
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, edits_as_written_into, find_direct_child_blocks, new_uuid, quote_string,
    write_atomic_if_unchanged,
};
use serde_json::json;

/// Minimal pad geometry needed to derive outlines, courtyards, and pin 1.
#[derive(Debug, Clone)]
pub struct PadGeom {
    pub(super) number: String,
    pub(super) pad_type: String,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) w: f64,
    pub(super) h: f64,
    /// Rotation in degrees, as the pad's `(at x y rotation)`.
    pub(super) rotation: f64,
    /// The actual copper bounds of a custom pad, including its primitives.
    pub(super) custom_bounds: Option<Bbox>,
}

impl PadGeom {
    /// The pad's axis-aligned extent `(min_x, min_y, max_x, max_y)`, its
    /// rotation included.
    pub fn extent(&self) -> (f64, f64, f64, f64) {
        let (sin, cos) = self.rotation.to_radians().sin_cos();
        let half_x = (self.w / 2.0 * cos).abs() + (self.h / 2.0 * sin).abs();
        let half_y = (self.w / 2.0 * sin).abs() + (self.h / 2.0 * cos).abs();
        (
            self.x - half_x,
            self.y - half_y,
            self.x + half_x,
            self.y + half_y,
        )
    }

    fn silk_extent(&self) -> Bbox {
        self.custom_bounds.unwrap_or_else(|| self.extent())
    }
}

/// Axis-aligned bounding box `(min_x, min_y, max_x, max_y)` over pad extents.
pub fn pads_bbox(pads: &[PadGeom]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in pads {
        let (x0, y0, x1, y1) = p.extent();
        min_x = min_x.min(x0);
        min_y = min_y.min(y0);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
    }
    (min_x, min_y, max_x, max_y)
}

/// Courtyard clearance per the contributor's rule: an explicit value wins, else
/// `package_type`, else auto-detect (through-hole 0.5 mm, sub-0603 body 0.15 mm,
/// otherwise SMT 0.25 mm). BGA (1.0 mm) is opt-in via `package_type` because an
/// area array can't be reliably auto-detected from pads alone.
pub fn courtyard_clearance(
    explicit: Option<f64>,
    package_type: Option<&str>,
    pads: &[PadGeom],
    body: Option<(f64, f64)>,
) -> f64 {
    if let Some(c) = explicit {
        return c;
    }
    match package_type {
        Some("bga") => return 1.0,
        Some("small") => return 0.15,
        Some("through_hole") | Some("th") => return 0.5,
        Some("smd") => return 0.25,
        _ => {}
    }
    if pads.iter().any(|p| p.pad_type.contains("thru")) {
        return 0.5;
    }
    if let Some((bw, bh)) = body {
        // 0603 imperial body is 1.6 x 0.8 mm; anything shorter is "smaller".
        if bw.max(bh) < 1.6 {
            return 0.15;
        }
    }
    0.25
}

/// Index of pin 1: the pad numbered "1", else the first pad. `None` if no pads.
pub fn pin1_index(pads: &[PadGeom]) -> Option<usize> {
    if pads.is_empty() {
        return None;
    }
    Some(pads.iter().position(|p| p.number == "1").unwrap_or(0))
}

/// The rectangle corner (of the four) nearest point `(px, py)`.
fn nearest_corner(min_x: f64, min_y: f64, max_x: f64, max_y: f64, px: f64, py: f64) -> (f64, f64) {
    let cx = if (px - min_x).abs() <= (max_x - px).abs() {
        min_x
    } else {
        max_x
    };
    let cy = if (py - min_y).abs() <= (max_y - py).abs() {
        min_y
    } else {
        max_y
    };
    (cx, cy)
}

fn point_toward(from: (f64, f64), toward: (f64, f64), d: f64) -> (f64, f64) {
    let dx = toward.0 - from.0;
    let dy = toward.1 - from.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-9 {
        return from;
    }
    (from.0 + dx / len * d, from.1 + dy / len * d)
}

/// Ordered vertices of a rectangle outline whose corner nearest `(px, py)` is
/// chamfered by `chamfer` mm (clamped to 40% of the shorter side) for the fab
/// pin-1 marker. Clockwise, KiCad footprint Y-down.
pub fn chamfered_rect_points(
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    px: f64,
    py: f64,
    chamfer: f64,
) -> Vec<(f64, f64)> {
    let ch = chamfer
        .min(0.4 * (max_x - min_x).min(max_y - min_y))
        .max(0.0);
    let corners = [
        (min_x, min_y),
        (max_x, min_y),
        (max_x, max_y),
        (min_x, max_y),
    ];
    let (tcx, tcy) = nearest_corner(min_x, min_y, max_x, max_y, px, py);
    let mut pts = Vec::new();
    for (i, &(cx, cy)) in corners.iter().enumerate() {
        if (cx - tcx).abs() < 1e-9 && (cy - tcy).abs() < 1e-9 && ch > 0.0 {
            let prev = corners[(i + 3) % 4];
            let next = corners[(i + 1) % 4];
            pts.push(point_toward((cx, cy), prev, ch));
            pts.push(point_toward((cx, cy), next, ch));
        } else {
            pts.push((cx, cy));
        }
    }
    pts
}

/// The `(model ...)` block, as KiCad's footprint writer prints it, when a
/// `model` object with a non-empty `path` is present. The path is passed
/// through verbatim (absolute or a KiCad env-var path).
pub fn build_model_sexp(args: &serde_json::Value) -> String {
    let model = match args.get("model") {
        Some(m) if m.is_object() => m,
        _ => return String::new(),
    };
    let path = match model["path"].as_str() {
        Some(p) if !p.is_empty() => p,
        _ => return String::new(),
    };
    let xyz = |key: &str, default: f64| -> String {
        let o = &model[key];
        ["x", "y", "z"]
            .map(|axis| footprint_kicad10::g10(o[axis].as_f64().unwrap_or(default)))
            .join(" ")
    };
    format!(
        "(model {} (offset (xyz {})) (scale (xyz {})) (rotate (xyz {})))",
        quote_string(path),
        xyz("offset", 0.0),
        xyz("scale", 1.0),
        xyz("rotate", 0.0)
    )
}

/// The layer names a pad's `layers` argument may hold, in `create_footprint`
/// and `edit_footprint_pad` alike (#710).
pub const PAD_LAYER_NAMES: &[&str] = &[
    "F.Cu", "B.Cu", "F.Paste", "B.Paste", "F.Mask", "B.Mask", "*.Cu", "*.Mask",
];

/// The names of a pad's `layers` argument, checked against `PAD_LAYER_NAMES`:
/// strings only, at least one. Shared by `create_footprint` and
/// `edit_footprint_pad` (#710).
fn pad_layer_names(layers: &[serde_json::Value]) -> Result<Vec<&str>, String> {
    let mut names = Vec::with_capacity(layers.len());
    for layer in layers {
        let layer = layer
            .as_str()
            .ok_or_else(|| "pad layers must contain strings".to_string())?;
        if !PAD_LAYER_NAMES.contains(&layer) {
            return Err(format!("invalid pad layer: {layer}"));
        }
        names.push(layer);
    }
    if names.is_empty() {
        return Err("pad layers must not be empty".to_string());
    }
    Ok(names)
}

/// A pad's `(layers …)` as KiCad writes it in a footprint library
/// (`PCB_IO_KICAD_SEXPR::formatLayers`, `pcbnew/pcb_io/kicad_sexpr/
/// pcb_io_kicad_sexpr.cpp`, 10.0.8): `*.Cu` for front and back copper (a pad,
/// not a zone), `*.Paste` and `*.Mask` for both sides, then every remaining
/// layer in layer-ID order (`include/layer_ids.h`: F.Cu 0, F.Mask 1, B.Cu 2,
/// B.Mask 3, F.Paste 13, B.Paste 15). A name given twice is written once.
pub fn kicad_pad_layers(names: &[&str]) -> String {
    let has = |name: &str| names.contains(&name);
    let all_copper = has("*.Cu") || (has("F.Cu") && has("B.Cu"));
    let all_paste = has("F.Paste") && has("B.Paste");
    let all_mask = has("*.Mask") || (has("F.Mask") && has("B.Mask"));
    let mut written = Vec::new();
    for (wildcard, set) in [
        ("*.Cu", all_copper),
        ("*.Paste", all_paste),
        ("*.Mask", all_mask),
    ] {
        if set {
            written.push(wildcard);
        }
    }
    for (layer, covered) in [
        ("F.Cu", all_copper),
        ("F.Mask", all_mask),
        ("B.Cu", all_copper),
        ("B.Mask", all_mask),
        ("F.Paste", all_paste),
        ("B.Paste", all_paste),
    ] {
        if has(layer) && !covered {
            written.push(layer);
        }
    }
    let quoted: Vec<String> = written.iter().map(|layer| format!("\"{layer}\"")).collect();
    format!("(layers {})", quoted.join(" "))
}

/// A pad's layers as written in its `(layers …)`.
fn written_pad_layers(pad: &SexpNode) -> Vec<String> {
    pad.find("layers")
        .and_then(SexpNode::children)
        .map(|children| {
            children[1..]
                .iter()
                .filter_map(SexpNode::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The silk line width KiCad's library conventions use, in mm.
pub const SILK_WIDTH: f64 = 0.12;
/// How far the silk outline runs outside a given body, centre line to body
/// edge, in mm (KiCad library conventions, as asked on #704 and #711).
const SILK_BODY_OFFSET: f64 = 0.11;
/// The smallest gap between a silk line's edge and a pad's copper, in mm.
pub const SILK_PAD_CLEARANCE: f64 = 0.2;

/// What `create_footprint` draws around its pads: the graphics, and where the
/// Reference and Value go.
pub struct FootprintOutlines {
    pub(super) graphics: Vec<footprint_kicad10::Graphic>,
    fab_center: (f64, f64),
    pub(super) reference_at: (f64, f64),
    pub(super) value_at: (f64, f64),
}

/// The pieces of the line from `from` to `to` along one axis, at `across` on
/// the other, that keep `SILK_PAD_CLEARANCE` from every pad's copper; pieces
/// shorter than a line's width are dropped.
pub fn silk_pieces(
    pads: &[PadGeom],
    horizontal: bool,
    across: f64,
    from: f64,
    to: f64,
) -> Vec<(f64, f64)> {
    let keep_out = SILK_PAD_CLEARANCE + SILK_WIDTH / 2.0;
    let mut pieces = vec![(from, to)];
    for pad in pads {
        let (x0, y0, x1, y1) = pad.extent();
        let (along, side) = if horizontal {
            ((x0, x1), (y0, y1))
        } else {
            ((y0, y1), (x0, x1))
        };
        if across <= side.0 - keep_out || across >= side.1 + keep_out {
            continue;
        }
        let (cut_from, cut_to) = (along.0 - keep_out, along.1 + keep_out);
        pieces = pieces
            .into_iter()
            .flat_map(|(start, end)| {
                [(start, end.min(cut_from)), (start.max(cut_to), end)]
                    .into_iter()
                    .filter(|(a, b)| b > a)
            })
            .collect();
    }
    pieces.retain(|(start, end)| end - start >= SILK_WIDTH);
    pieces
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Silkscreen {
    Outline,
    Pin1Only,
    None,
}

const PIN1_DOT_RADIUS: f64 = 0.15;
const PIN1_DOT_STROKE: f64 = 0.1;

fn pin1_dot_clears_pads(pads: &[PadGeom], x: f64, y: f64, gap: f64) -> bool {
    pads.iter().all(|pad| {
        let (x0, y0, x1, y1) = pad.silk_extent();
        x <= x0 - gap || x >= x1 + gap || y <= y0 - gap || y >= y1 + gap
    })
}

fn pin1_dot_graphic(center: (f64, f64), silk_layer: &'static str) -> footprint_kicad10::Graphic {
    footprint_kicad10::Graphic {
        shape: footprint_kicad10::Shape::Circle {
            center,
            end: (center.0 + PIN1_DOT_RADIUS, center.1),
        },
        layer: silk_layer,
        width: PIN1_DOT_STROKE,
        filled: true,
    }
}

/// Try positions next to pin 1, pointing toward the interior on either axis.
/// Keep the entire dot inside the outline and clear of pad extents.
fn pin1_dot_inside(
    pin: &PadGeom,
    pads: &[PadGeom],
    bounds: (f64, f64, f64, f64),
    silk_layer: &'static str,
) -> Option<footprint_kicad10::Graphic> {
    let outer_radius = PIN1_DOT_RADIUS + PIN1_DOT_STROKE / 2.0;
    let gap = outer_radius + SILK_PAD_CLEARANCE;
    let (x0, y0, x1, y1) = bounds;
    let (left, top, right, bottom) = (
        x0 + outer_radius,
        y0 + outer_radius,
        x1 - outer_radius,
        y1 - outer_radius,
    );
    if left > right || top > bottom {
        return None;
    }
    let dx = (x0 + x1) / 2.0 - pin.x;
    let dy = (y0 + y1) / 2.0 - pin.y;
    let (px0, py0, px1, py1) = pin.silk_extent();
    let x = pin.x.clamp(left, right);
    let y = pin.y.clamp(top, bottom);
    // A centered axis has no preferred direction, so try both sides on it.
    let mut axes = [
        [(dx >= 0.0, (px1 + gap, y)), (dx <= 0.0, (px0 - gap, y))],
        [(dy >= 0.0, (x, py1 + gap)), (dy <= 0.0, (x, py0 - gap))],
    ];
    if dy.abs() > dx.abs() {
        axes.swap(0, 1);
    }

    let mut candidates = axes
        .into_iter()
        .flatten()
        .filter_map(|(inward, point)| inward.then_some(point));
    let center = candidates.find(|&(x, y)| {
        (left..=right).contains(&x)
            && (top..=bottom).contains(&y)
            && pin1_dot_clears_pads(pads, x, y, gap)
    })?;
    Some(pin1_dot_graphic(center, silk_layer))
}

/// Try positions next to pin 1 outside the component body and its silk outline,
/// clear of pad extents (#966).
fn pin1_dot_outside_body(
    pin: &PadGeom,
    pads: &[PadGeom],
    body: (f64, f64, f64, f64),
    silk_layer: &'static str,
) -> Option<footprint_kicad10::Graphic> {
    let outer_radius = PIN1_DOT_RADIUS + PIN1_DOT_STROKE / 2.0;
    let gap = outer_radius + SILK_PAD_CLEARANCE;
    let body_gap = SILK_BODY_OFFSET + gap;
    let (bx0, by0, bx1, by1) = body;
    let dx = (bx0 + bx1) / 2.0 - pin.x;
    let dy = (by0 + by1) / 2.0 - pin.y;
    let (px0, py0, px1, py1) = pin.silk_extent();
    // A centered axis has no preferred direction, so try both outward sides.
    let mut axes = [
        [
            (dx >= 0.0, ((bx0 - body_gap).min(px0 - gap), pin.y)),
            (dx <= 0.0, ((bx1 + body_gap).max(px1 + gap), pin.y)),
        ],
        [
            (dy >= 0.0, (pin.x, (by0 - body_gap).min(py0 - gap))),
            (dy <= 0.0, (pin.x, (by1 + body_gap).max(py1 + gap))),
        ],
    ];
    if dy.abs() > dx.abs() {
        axes.swap(0, 1);
    }

    let mut candidates = axes
        .into_iter()
        .flatten()
        .filter_map(|(outward, point)| outward.then_some(point));
    let center = candidates.find(|&(x, y)| pin1_dot_clears_pads(pads, x, y, gap))?;
    Some(pin1_dot_graphic(center, silk_layer))
}

pub struct FootprintLayers {
    courtyard: &'static [&'static str],
    silk: &'static str,
    fab: &'static str,
}

impl FootprintLayers {
    pub const FRONT: Self = Self {
        courtyard: &["F.CrtYd"],
        silk: "F.SilkS",
        fab: "F.Fab",
    };

    fn for_pad_sides(front: bool, back: bool) -> Self {
        match (front, back) {
            (false, true) => Self {
                courtyard: &["B.CrtYd"],
                silk: "B.SilkS",
                fab: "B.Fab",
            },
            (true, true) => Self {
                courtyard: &["F.CrtYd", "B.CrtYd"],
                ..Self::FRONT
            },
            // Technical-layer-only pads also use the front drawings.
            _ => Self::FRONT,
        }
    }
}

/// Build the courtyard, silkscreen, fab outline and, unless `pin1_mark` is
/// false, pin-1 marker (silk dot + fab chamfer) for a footprint from its pads
/// and, when given, its body (#711):
/// with a body, the courtyard goes around the pads and the body, and the silk
/// runs `SILK_BODY_OFFSET` outside the body, broken where it would come closer
/// than `SILK_PAD_CLEARANCE` to a pad. Without one, both follow the pad envelope.
pub fn build_footprint_graphics(
    args: &serde_json::Value,
    pads: &[PadGeom],
    layers: &FootprintLayers,
    silkscreen: Silkscreen,
) -> FootprintOutlines {
    use footprint_kicad10::{Graphic, Shape};
    let (pmin_x, pmin_y, pmax_x, pmax_y) = pads_bbox(pads);

    let body = match (args["body_width"].as_f64(), args["body_height"].as_f64()) {
        (Some(bw), Some(bh)) => Some((bw, bh)),
        _ => None,
    };
    let clearance = courtyard_clearance(
        args["courtyard_clearance"].as_f64(),
        args["package_type"].as_str(),
        pads,
        body,
    );
    // The body is centred on the pads.
    let (cx, cy) = ((pmin_x + pmax_x) / 2.0, (pmin_y + pmax_y) / 2.0);
    let body_box =
        body.map(|(bw, bh)| (cx - bw / 2.0, cy - bh / 2.0, cx + bw / 2.0, cy + bh / 2.0));

    // Courtyard: around the pads and the body, plus the clearance.
    let (umin_x, umin_y, umax_x, umax_y) = match body_box {
        Some((bx0, by0, bx1, by1)) => (
            pmin_x.min(bx0),
            pmin_y.min(by0),
            pmax_x.max(bx1),
            pmax_y.max(by1),
        ),
        None => (pmin_x, pmin_y, pmax_x, pmax_y),
    };
    let (cmin_x, cmin_y, cmax_x, cmax_y) = (
        umin_x - clearance,
        umin_y - clearance,
        umax_x + clearance,
        umax_y + clearance,
    );

    let line = |shape, layer, width| Graphic {
        shape,
        layer,
        width,
        filled: false,
    };
    let courtyard = Shape::Rect {
        start: (cmin_x, cmin_y),
        end: (cmax_x, cmax_y),
    };
    let mut graphics: Vec<_> = layers
        .courtyard
        .iter()
        .map(|&layer| line(courtyard.clone(), layer, 0.05))
        .collect();

    // Silk: outside the body, broken near pads; without a body, just outside
    // the pad envelope so it clears them.
    if silkscreen == Silkscreen::Outline {
        match body_box {
            Some((bx0, by0, bx1, by1)) => {
                let outline = (
                    bx0 - SILK_BODY_OFFSET,
                    by0 - SILK_BODY_OFFSET,
                    bx1 + SILK_BODY_OFFSET,
                    by1 + SILK_BODY_OFFSET,
                );
                let (x0, y0, x1, y1) = outline;
                for (horizontal, across, from, to) in [
                    (true, y0, x0, x1),
                    (true, y1, x0, x1),
                    (false, x0, y0, y1),
                    (false, x1, y0, y1),
                ] {
                    for (start, end) in silk_pieces(pads, horizontal, across, from, to) {
                        let (start, end) = if horizontal {
                            ((start, across), (end, across))
                        } else {
                            ((across, start), (across, end))
                        };
                        graphics.push(line(Shape::Line { start, end }, layers.silk, SILK_WIDTH));
                    }
                }
            }
            None => {
                let silk_margin = 0.15;
                let outline = (
                    pmin_x - silk_margin,
                    pmin_y - silk_margin,
                    pmax_x + silk_margin,
                    pmax_y + silk_margin,
                );
                graphics.push(line(
                    Shape::Rect {
                        start: (outline.0, outline.1),
                        end: (outline.2, outline.3),
                    },
                    layers.silk,
                    SILK_WIDTH,
                ));
            }
        }
    }

    // Fab: the component body when given, else the pad envelope. May overlap
    // pads — fab is a documentation layer, not subject to silk-over-pad rules.
    let (fmin_x, fmin_y, fmax_x, fmax_y) = body_box.unwrap_or((pmin_x, pmin_y, pmax_x, pmax_y));

    let pin1 = if args["pin1_mark"] == false {
        None
    } else {
        pin1_index(pads)
    };
    let fab = if let Some(i1) = pin1 {
        let p1 = &pads[i1];

        // Fab outline with the pin-1 corner chamfered.
        let chamfer = fab_pin1_chamfer(fmax_x - fmin_x, fmax_y - fmin_y);
        let points = chamfered_rect_points(fmin_x, fmin_y, fmax_x, fmax_y, p1.x, p1.y, chamfer);
        if silkscreen != Silkscreen::None {
            let dot = match body_box {
                Some(body) => pin1_dot_outside_body(p1, pads, body, layers.silk),
                None => pin1_dot_inside(p1, pads, (pmin_x, pmin_y, pmax_x, pmax_y), layers.silk),
            };
            graphics.extend(dot);
        }
        Shape::Poly { points }
    } else {
        // No pin 1 to mark: plain fab rectangle.
        Shape::Rect {
            start: (fmin_x, fmin_y),
            end: (fmax_x, fmax_y),
        }
    };
    graphics.push(line(fab, layers.fab, 0.1));

    // Reference above the courtyard, value below it.
    FootprintOutlines {
        graphics,
        fab_center: (cx, cy),
        reference_at: (cx, cmin_y - 1.0),
        value_at: (cx, cmax_y + 1.0),
    }
}

/// Which pads choose the courtyard sides.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CourtyardSides {
    /// Every pad's sides, with any through hole counting as both sides.
    AllPads,
    /// Copper pads only. A non-plated hole marks no side, as in KiCad's own
    /// SMD connector footprints with locating holes. Only the EasyEDA
    /// importer uses it.
    CopperPads,
}

pub async fn handle_create_footprint<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    create_footprint_with_source(args, CourtyardSides::AllPads, None, None).await
}

/// A source component-body rectangle for the generated fabrication outline.
pub struct SourceBody {
    /// Opposite corners, in millimetres.
    pub corners: [(f64, f64); 2],
    /// The fabrication layer the rectangle belongs on.
    pub layer: &'static str,
    /// Set once the rectangle replaces the generated outline on `layer`.
    pub written: bool,
}

/// The pin-1 chamfer of a generated fabrication outline of this size.
fn fab_pin1_chamfer(width: f64, height: f64) -> f64 {
    (0.25 * width.min(height)).clamp(0.3, 1.0)
}

/// A fabrication outline for a body rectangle, with the corner nearest pin 1
/// chamfered as in the generated outline.
fn body_fab_shape(corners: [(f64, f64); 2], pads: &[PadGeom]) -> footprint_kicad10::Shape {
    let [(x0, y0), (x1, y1)] = corners;
    let (min_x, min_y, max_x, max_y) = (x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1));
    match pin1_index(pads) {
        Some(pin1) => footprint_kicad10::Shape::Poly {
            points: chamfered_rect_points(
                min_x,
                min_y,
                max_x,
                max_y,
                pads[pin1].x,
                pads[pin1].y,
                fab_pin1_chamfer(max_x - min_x, max_y - min_y),
            ),
        },
        None => footprint_kicad10::Shape::Rect {
            start: (min_x, min_y),
            end: (max_x, max_y),
        },
    }
}

/// Create a footprint with the given courtyard rule. When `verified_source`
/// is given, it receives the text written once the write is verified. A
/// `source_body` polygon replaces the generated fabrication outline when that
/// outline is on the body's layer.
pub async fn create_footprint_with_source(
    args: &serde_json::Value,
    courtyard_sides: CourtyardSides,
    verified_source: Option<&mut String>,
    source_body: Option<&mut SourceBody>,
) -> anyhow::Result<CallToolResult> {
    let output = get_path(args, "output")?;
    // Both are schema-required. Defaulting them meant a call with neither
    // wrote `(footprint "Footprint" …)` with no pads, no courtyard, no
    // silkscreen and no fab outline — through `write_atomic`, which replaces
    // unconditionally — over whatever `.kicad_mod` was already at `output`,
    // and returned `{"success": true, "pad_count": 0}` (#218).
    let name = match require_str(args, "name") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let description = args["description"].as_str().unwrap_or("");

    let replace_existing = match args.get("replace_existing") {
        None | Some(serde_json::Value::Null) => false,
        Some(value) => match value.as_bool() {
            Some(value) => value,
            None => {
                return Ok(invalid_arg(
                    "replace_existing",
                    "must be a boolean when supplied",
                ));
            }
        },
    };

    let silkscreen = match args.get("silkscreen") {
        None => Silkscreen::Outline,
        Some(value) => match value.as_str() {
            Some("outline") => Silkscreen::Outline,
            Some("pin1_only") => Silkscreen::Pin1Only,
            Some("none") => Silkscreen::None,
            _ => {
                return Ok(invalid_arg(
                    "silkscreen",
                    "must be outline, pin1_only, or none",
                ));
            }
        },
    };
    let fab_reference = match args.get("fab_reference") {
        None => true,
        Some(serde_json::Value::Bool(value)) => *value,
        _ => return Ok(invalid_arg("fab_reference", "must be a boolean")),
    };
    // Only an omitted `pin1_mark` defaults; an explicit null is malformed.
    let pin1_mark = match args.get("pin1_mark") {
        None => true,
        Some(value) => match value.as_bool() {
            Some(value) => value,
            None => return Ok(invalid_arg("pin1_mark", "must be a boolean")),
        },
    };
    if !pin1_mark && silkscreen == Silkscreen::Pin1Only {
        return Ok(invalid_arg(
            "pin1_mark",
            "cannot be false with silkscreen pin1_only, which draws only the pin-1 dot",
        ));
    }

    let pads_val = match require_array(args, "pads") {
        Ok(v) => v.clone(),
        Err(e) => return Ok(e),
    };
    if let Err(error) = validate_footprint_pad_items(&pads_val) {
        return Ok(error);
    }

    if !replace_existing && output.exists() {
        let shown = copperpour_sexp::paths::display_path(&output);
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::Conflict {
                paths: vec![shown.clone()],
            },
            format!(
                "Footprint '{shown}' already exists; pass replace_existing=true to replace it, \
                 or choose a different output path."
            ),
        ));
    }
    // Only with `replace_existing` is an existing file read as the revision
    // `write_if_unchanged` must still see, refusing non-UTF-8 bytes as
    // `malformed_file` (#1452) before any write. Without it the write must
    // stay create-only (`read=None`): reading unconditionally would let a
    // file another process creates after the conflict check above be
    // picked up as the revision and replaced instead of refused.
    let read = if replace_existing {
        match crate::tools::read_optional_file_or_refusal(&output, "Cannot read footprint file")? {
            Ok(read) => read,
            Err(refusal) => return Ok(refusal),
        }
    } else {
        None
    };
    // Each pad as KiCad's writer prints it, before its UUID, with what
    // `FOOTPRINT::cmp_pads` sorts by.
    struct WrittenPad {
        geometry: PadGeom,
        shape_order: u8,
        sexp: String,
    }
    let mut pads: Vec<WrittenPad> = Vec::new();
    let mut warnings = Vec::new();
    let (mut front, mut back) = (false, false);
    for pad in &pads_val {
        // Safe after validate_footprint_pad_items: every schema-required field
        // has the declared type, so no plausible-looking pad is invented.
        let number = pad["number"].as_str().expect("validated").to_string();
        let pad_type = pad["type"].as_str().expect("validated").to_string();
        let shape = pad["shape"].as_str().expect("validated");
        let x = pad["x"].as_f64().expect("validated");
        let y = pad["y"].as_f64().expect("validated");
        let w = pad["width"].as_f64().expect("validated");
        let h = pad["height"].as_f64().expect("validated");

        let layer_names = if let Some(layers) = pad["layers"].as_array() {
            pad_layer_names(layers).map_err(anyhow::Error::msg)?
        } else if pad_type == "smd" {
            vec!["F.Cu", "F.Paste", "F.Mask"]
        } else {
            vec!["*.Cu", "*.Mask"]
        };
        let marks_sides = courtyard_sides == CourtyardSides::AllPads || pad_type != "np_thru_hole";
        if marks_sides {
            let both = matches!(pad_type.as_str(), "thru_hole" | "np_thru_hole")
                || layer_names.contains(&"*.Cu");
            front |= both || layer_names.contains(&"F.Cu");
            back |= both || layer_names.contains(&"B.Cu");
        }
        let layers = kicad_pad_layers(&layer_names);

        // KiCad keeps a pad's orientation in [0, 360) (`EDA_ANGLE::Normalize`).
        let rotation = pad["rotation"].as_f64().unwrap_or(0.0).rem_euclid(360.0);
        let at = if rotation == 0.0 {
            format!(
                "(at {} {})",
                footprint_kicad10::mm(x),
                footprint_kicad10::mm(y)
            )
        } else {
            format!(
                "(at {} {} {})",
                footprint_kicad10::mm(x),
                footprint_kicad10::mm(y),
                footprint_kicad10::g10(rotation)
            )
        };

        let mut roundrect_ratio = if let Some(ratio) = pad["roundrect_rratio"].as_f64() {
            if !(0.0..=0.5).contains(&ratio) {
                anyhow::bail!("roundrect_rratio must be between 0 and 0.5");
            }
            format!("(roundrect_rratio {})", footprint_kicad10::g10(ratio))
        } else {
            String::new()
        };
        // A chamfered pad is written as `set_pad_chamfer` writes one.
        let chamfered = match requested_chamfer(pad).expect("validated chamfer") {
            (Some(chamfer_ratio), Some(corners)) => {
                if roundrect_ratio.is_empty() {
                    let rounding = if shape == "rect" { 0.0 } else { 0.25 };
                    roundrect_ratio =
                        format!("(roundrect_rratio {})", footprint_kicad10::g10(rounding));
                }
                roundrect_ratio.push_str(&format!(
                    " (chamfer_ratio {}) (chamfer {})",
                    format_ratio(chamfer_ratio),
                    corners.join(" ")
                ));
                true
            }
            _ => false,
        };

        let drill_offset = match pad
            .get("drill_offset")
            .filter(|value| !value.is_null())
            .map(parse_drill_offset_request)
        {
            Some(Ok(DrillOffsetRequest::Set { x, y })) => Some((x, y)),
            // validate_footprint_pad_items refuses the clear form on create.
            Some(Ok(DrillOffsetRequest::Clear)) => {
                anyhow::bail!("drill_offset \"none\" applies to edit_footprint_pad only")
            }
            Some(Err(reason)) => return Err(anyhow::Error::msg(reason)),
            None => None,
        };
        let drill_sexp = if let Some(drill) = pad.get("drill") {
            footprint_drill_sexp(drill, drill_offset, &pad_type, w, h).expect("validated drill")
        } else {
            String::new()
        };
        let custom_shape = match pad.get("custom_shape").filter(|value| !value.is_null()) {
            Some(value) => {
                let custom = crate::tools::pad_primitives::CustomPadShape::from_json(value)
                    .expect("validated custom shape");
                format!(
                    "{} {}",
                    crate::tools::pad_primitives::inline(&custom.options_sexp(0)),
                    crate::tools::pad_primitives::inline(&custom.primitives_sexp(0))
                )
            }
            None => String::new(),
        };

        let fabrication_property = pad["fabrication_property"]
            .as_str()
            .map(|name| PadFabricationProperty::parse(name).expect("validated"));
        // A round drill is a bare diameter; an oval one is an object.
        let round_hole = pad["drill"].as_f64().is_some_and(|drill| drill > 0.0);
        if let Some(warning) = fabrication_property
            .and_then(|property| property.padstack_warning(&number, &pad_type, round_hole))
        {
            warnings.push(warning);
        }
        let property = fabrication_property
            .and_then(PadFabricationProperty::token)
            .map_or_else(String::new, |token| format!("(property {token})"));
        // KiCad writes it for a plated hole (`PCB_IO_KICAD_SEXPR::format( const PAD* )`).
        let unused_layers = if pad_type == "thru_hole" {
            "(remove_unused_layers no)"
        } else {
            ""
        };

        // The children in the order KiCad's pad writer prints them.
        let sexp = format!(
            "(pad {} {} {} {} (size {} {}) {} {} {} {} {} {}",
            quote_string(&number),
            pad_type,
            if chamfered { "roundrect" } else { shape },
            at,
            footprint_kicad10::mm(w),
            footprint_kicad10::mm(h),
            drill_sexp,
            property,
            layers,
            unused_layers,
            roundrect_ratio,
            custom_shape
        );
        let custom_bounds = if shape == "custom" {
            // Use the same transformed primitive bounds as saved-board reads.
            let written = parse_sexp(&format!("{sexp})"))?;
            Some(pad_bbox(&written, 0.0, 0.0, 0.0).ok_or_else(|| {
                anyhow::anyhow!("could not measure the copper extent of custom pad '{number}'")
            })?)
        } else {
            None
        };
        // KiCad's `PAD_SHAPE` order (`pcbnew/padstack.h`).
        let shape_order = match shape {
            _ if chamfered => 5,
            "circle" => 0,
            "rect" => 1,
            "oval" => 2,
            "roundrect" => 4,
            _ => 6,
        };
        pads.push(WrittenPad {
            geometry: PadGeom {
                number,
                pad_type,
                x,
                y,
                w,
                h,
                rotation,
                custom_bounds,
            },
            shape_order,
            sexp,
        });
    }
    let pad_geoms: Vec<PadGeom> = pads.iter().map(|pad| pad.geometry.clone()).collect();

    // Courtyard, silk, fab and pin-1 marker, derived from the pads and body.
    let layers = FootprintLayers::for_pad_sides(front, back);
    let outlines = (!pad_geoms.is_empty())
        .then(|| build_footprint_graphics(args, &pad_geoms, &layers, silkscreen));
    let model_sexp = build_model_sexp(args);

    let attr = if pad_geoms.iter().any(|p| p.pad_type == "smd") {
        "smd"
    } else {
        "through_hole"
    };

    // The footprint in the order KiCad's writer prints it
    // (`PCB_IO_KICAD_SEXPR::format( const FOOTPRINT* )`), graphics and pads
    // sorted as `FOOTPRINT::cmp_drawings` and `cmp_pads` sort them, then laid
    // out by its `Prettify` pass (#711).
    let mut text = format!(
        "(footprint {} (version {}) (generator \"copperpour\") (generator_version \"10.0\") \
         (layer \"F.Cu\")",
        quote_string(name),
        footprint_kicad10::FOOTPRINT_VERSION
    );
    if !description.is_empty() {
        text.push_str(&format!(" (descr {})", quote_string(description)));
    }
    let (reference_at, value_at) = outlines
        .as_ref()
        .map_or(((0.0, 0.0), (0.0, 0.0)), |o| (o.reference_at, o.value_at));
    let text_font = "(size 1 1) (thickness 0.15)";
    let hidden_font = "(size 1.27 1.27)";
    for field in [
        footprint_kicad10::field_sexp(
            "Reference",
            "REF**",
            reference_at,
            layers.silk,
            false,
            text_font,
        ),
        footprint_kicad10::field_sexp("Value", name, value_at, layers.fab, false, text_font),
        footprint_kicad10::field_sexp("Datasheet", "", (0.0, 0.0), "F.Fab", true, hidden_font),
        footprint_kicad10::field_sexp("Description", "", (0.0, 0.0), "F.Fab", true, hidden_font),
    ] {
        text.push(' ');
        text.push_str(&field);
    }
    text.push_str(&format!(
        " (attr {attr}) (duplicate_pad_numbers_are_jumpers no)"
    ));
    let fab_center = outlines.as_ref().map(|o| o.fab_center);
    let mut graphics = outlines.map(|o| o.graphics).unwrap_or_default();
    // Use the source body in place of the generated fabrication outline, the
    // only graphic on the fab layer. When every copper pad is on the back,
    // that outline is on B.Fab and a front body is not written. The other
    // generated graphics still use the original pad geometry.
    if let Some(body) = source_body
        && let Some(outline) = graphics
            .iter_mut()
            .find(|graphic| graphic.layer == body.layer)
    {
        outline.shape = body_fab_shape(body.corners, &pad_geoms);
        body.written = true;
    }
    let pin1_marked = graphics
        .iter()
        .any(|graphic| matches!(graphic.shape, footprint_kicad10::Shape::Circle { .. }));
    graphics.sort_by(|a, b| a.kicad_order(b));
    for graphic in &graphics {
        text.push(' ');
        text.push_str(&graphic.sexp(&new_uuid()));
    }
    if fab_reference && let Some(at) = fab_center {
        text.push(' ');
        text.push_str(&footprint_kicad10::text_sexp(
            r#"fp_text user "${REFERENCE}""#,
            at,
            layers.fab,
            false,
            text_font,
        ));
    }
    let nm = mm_to_nm;
    pads.sort_by(|a, b| {
        let (pa, pb) = (&a.geometry, &b.geometry);
        footprint_kicad10::str_num_cmp(&pa.number, &pb.number)
            .then((nm(pa.x), nm(pa.y)).cmp(&(nm(pb.x), nm(pb.y))))
            .then((nm(pa.w), nm(pa.h)).cmp(&(nm(pb.w), nm(pb.h))))
            .then(a.shape_order.cmp(&b.shape_order))
    });
    for pad in &pads {
        text.push_str(&format!(" {} (uuid \"{}\"))", pad.sexp, new_uuid()));
    }
    text.push_str(" (embedded_fonts no) ");
    text.push_str(&model_sexp);
    text.push(')');
    let content = copperpour_sexp::prettify(&text);
    let expected_source = verified_source.as_ref().map(|_| content.clone());

    // Ensure parent directory exists
    if let Some(parent) = output.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if let Some(refusal) = crate::tools::write_if_unchanged(
        &output,
        "footprint",
        "create_footprint",
        read.as_deref(),
        content,
    )? {
        return Ok(refusal);
    }

    if let (Some(verified_source), Some(expected_source)) = (verified_source, expected_source) {
        *verified_source = expected_source;
    }
    let mut response = json!({
        "success": true,
        "footprint": name,
        "output": output.to_str().unwrap_or(""),
        "pad_count": pad_geoms.len(),
        "courtyard": !pad_geoms.is_empty(),
        "pin1_marked": pin1_marked,
        "model": args.get("model").and_then(|m| m["path"].as_str()).unwrap_or("")
    });
    if !warnings.is_empty() {
        response["warnings"] = json!(warnings);
    }
    Ok(CallToolResult::text(
        serde_json::to_string(&response).unwrap(),
    ))
}

/// Enforce the nested `pads.items.required` schema before any output file is
/// created or replaced. Top-level MCP validation is deliberately shallow, so
/// handlers that own nested objects must preserve this invariant themselves.
fn validate_footprint_pad_items(pads: &[serde_json::Value]) -> Result<(), CallToolResult> {
    for (index, pad) in pads.iter().enumerate() {
        if !pad.is_object() {
            return Err(invalid_arg(&format!("pads[{index}]"), "must be an object"));
        }
        for field in ["number", "type", "shape"] {
            if pad[field].as_str().is_none() {
                return Err(invalid_arg(
                    &format!("pads[{index}].{field}"),
                    "missing or not a string",
                ));
            }
        }
        for field in ["x", "y", "width", "height"] {
            if pad[field].as_f64().is_none() {
                return Err(invalid_arg(
                    &format!("pads[{index}].{field}"),
                    "missing or not a number",
                ));
            }
        }
        let drill_offset = match pad.get("drill_offset").filter(|value| !value.is_null()) {
            Some(value) => match parse_drill_offset_request(value) {
                Ok(DrillOffsetRequest::Set { x, y }) => Some((x, y)),
                Ok(DrillOffsetRequest::Clear) => {
                    return Err(invalid_arg(
                        &format!("pads[{index}].drill_offset"),
                        "\"none\" removes a saved offset; create_footprint has nothing to clear",
                    ));
                }
                Err(reason) => {
                    return Err(invalid_arg(&format!("pads[{index}].drill_offset"), reason));
                }
            },
            None => None,
        };
        if drill_offset.is_some() && pad.get("drill").is_none() {
            return Err(invalid_arg(
                &format!("pads[{index}].drill_offset"),
                "requires a drill",
            ));
        }
        if let Some(drill) = pad.get("drill") {
            footprint_drill_sexp(
                drill,
                drill_offset,
                pad["type"].as_str().expect("validated"),
                pad["width"].as_f64().expect("validated"),
                pad["height"].as_f64().expect("validated"),
            )
            .map_err(|refusal| {
                invalid_arg(&format!("pads[{index}].{}", refusal.field), refusal.reason)
            })?;
        }
        let shape = pad["shape"].as_str().expect("validated");
        match (
            shape,
            pad.get("custom_shape").filter(|value| !value.is_null()),
        ) {
            ("custom", None) => {
                return Err(invalid_arg(
                    &format!("pads[{index}].custom_shape"),
                    "shape 'custom' needs custom_shape, the pad's anchor and primitives",
                ));
            }
            ("custom", Some(value)) => {
                if let Err((field, reason)) =
                    crate::tools::pad_primitives::CustomPadShape::from_json(value)
                {
                    let field = if field.is_empty() {
                        format!("pads[{index}].custom_shape")
                    } else {
                        format!("pads[{index}].custom_shape.{field}")
                    };
                    return Err(invalid_arg(&field, reason));
                }
            }
            (other, Some(_)) => {
                return Err(invalid_arg(
                    &format!("pads[{index}].custom_shape"),
                    format!("applies to a custom pad, but shape is '{other}'"),
                ));
            }
            _ => {}
        }
        if let Some(value) = pad
            .get("fabrication_property")
            .filter(|value| !value.is_null())
            && let Err(reason) = PadFabricationProperty::from_argument(value)
        {
            return Err(invalid_arg(
                &format!("pads[{index}].fabrication_property"),
                reason,
            ));
        }
        let chamfer_refusal = match requested_chamfer(pad) {
            Err(refusal) => Some(refusal),
            Ok((None, None)) => None,
            Ok((Some(_), None)) => Some((
                "chamfered_corners",
                "is required with chamfer_ratio".to_string(),
            )),
            Ok((None, Some(_))) => Some((
                "chamfer_ratio",
                "is required with chamfered_corners".to_string(),
            )),
            Ok(_) if !matches!(shape, "rect" | "roundrect") => Some((
                "chamfer_ratio",
                format!("only a rect or roundrect pad can be chamfered, but shape is '{shape}'"),
            )),
            // A chamfered rect has no rounding; a rounded one is a roundrect.
            Ok(_) if shape == "rect" && pad.get("roundrect_rratio").is_some() => Some((
                "roundrect_rratio",
                "applies to a roundrect pad, but shape is 'rect'".to_string(),
            )),
            Ok(_) => None,
        };
        if let Some((field, reason)) = chamfer_refusal {
            return Err(invalid_arg(&format!("pads[{index}].{field}"), reason));
        }
    }
    Ok(())
}

pub async fn handle_edit_footprint_pad<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "footprint_path")?;
    let pad_number = match require_str(args, "pad_number") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let new_number = match args.get("new_number") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => match value.as_str() {
            Some(number) => Some(number),
            None => return Ok(invalid_arg("new_number", "must be a string when supplied")),
        },
    };
    let match_all = match args.get("match_all") {
        None | Some(serde_json::Value::Null) => false,
        Some(value) => match value.as_bool() {
            Some(match_all) => match_all,
            None => return Ok(invalid_arg("match_all", "must be a boolean when supplied")),
        },
    };
    let shape = match args.get("shape") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => match value.as_str() {
            Some(shape) if matches!(shape, "circle" | "rect" | "oval" | "roundrect" | "custom") => {
                Some(shape)
            }
            Some(shape) => {
                return Ok(invalid_arg(
                    "shape",
                    format!(
                        "unsupported shape '{shape}'; expected circle, rect, oval, roundrect, or custom"
                    ),
                ));
            }
            None => return Ok(invalid_arg("shape", "must be a string when supplied")),
        },
    };
    // Omission leaves the pad as it is; null is not a value the schema accepts, so it is refused here too.
    let zone_connect = match args.get("zone_connect") {
        None => None,
        Some(value) => match value.as_str() {
            Some(name) => match PadZoneConnect::parse(name) {
                Some(zone_connect) => Some(zone_connect),
                None => {
                    return Ok(invalid_arg(
                        "zone_connect",
                        format!(
                            "unsupported zone connection '{name}'; expected inherited, solid, thermal, or none"
                        ),
                    ));
                }
            },
            None => {
                return Ok(invalid_arg(
                    "zone_connect",
                    "must be a string when supplied",
                ));
            }
        },
    };

    let fabrication_property = match args
        .get("fabrication_property")
        .map(PadFabricationProperty::from_argument)
        .transpose()
    {
        Ok(property) => property,
        Err(reason) => return Ok(invalid_arg("fabrication_property", reason)),
    };
    let margins = match solder_margins::requested(args) {
        Ok(margins) => margins,
        Err(refusal) => return Ok(invalid_arg(refusal.field, refusal.reason)),
    };
    let copper = match PadCopperRequest::from_args(args) {
        Ok(copper) => copper,
        Err(refusal) => return Ok(invalid_arg(refusal.field, refusal.reason)),
    };
    let drill_offset = match args.get("drill_offset").filter(|value| !value.is_null()) {
        Some(value) => match parse_drill_offset_request(value) {
            Ok(request) => Some(request),
            Err(reason) => return Ok(invalid_arg("drill_offset", reason)),
        },
        None => None,
    };
    let roundrect_rratio = match args.get("roundrect_rratio").map(corner_ratio).transpose() {
        Ok(ratio) => ratio,
        Err(reason) => return Ok(invalid_arg("roundrect_rratio", reason)),
    };
    let chamfer = match requested_chamfer(args) {
        Ok(chamfer) => chamfer,
        Err((field, reason)) => return Ok(invalid_arg(field, reason)),
    };
    let edits_chamfer = chamfer.0.is_some() || chamfer.1.is_some();
    let layers = match args.get("layers") {
        None => None,
        Some(value) => match value.as_array().map(|layers| pad_layer_names(layers)) {
            Some(Ok(names)) => Some(kicad_pad_layers(&names)),
            Some(Err(reason)) => return Ok(invalid_arg("layers", reason)),
            None => {
                return Ok(invalid_arg(
                    "layers",
                    "must be an array of layer names when supplied",
                ));
            }
        },
    };
    let custom_shape = match args
        .get("custom_shape")
        .map(crate::tools::pad_primitives::CustomPadShape::from_json)
        .transpose()
    {
        Ok(custom_shape) => custom_shape,
        Err((field, reason)) => {
            let field = if field.is_empty() {
                "custom_shape".to_string()
            } else {
                format!("custom_shape.{field}")
            };
            return Ok(invalid_arg(&field, reason));
        }
    };
    match (shape, &custom_shape) {
        (Some("custom"), None) => {
            return Ok(invalid_arg(
                "custom_shape",
                "shape 'custom' needs custom_shape, the pad's anchor and primitives",
            ));
        }
        (Some(shape), Some(_)) if shape != "custom" => {
            return Ok(invalid_arg(
                "custom_shape",
                format!("applies to a custom pad, but shape is '{shape}'"),
            ));
        }
        _ => {}
    }
    if let (Some(shape), Some(_)) = (shape, roundrect_rratio)
        && shape != "roundrect"
    {
        return Ok(invalid_arg(
            "roundrect_rratio",
            format!("applies to a roundrect pad, but shape is '{shape}'"),
        ));
    }

    // A directory (or other non-file) named as the footprint is the caller's
    // wrong path, as the sibling footprint tools refuse it: named here rather
    // than surfacing as a read failure (#1395). A metadata failure is left to
    // the read below, which names a missing file `file_not_found` and
    // non-UTF-8 bytes `malformed_file` instead of a generic `handler_error`.
    if let Ok(metadata) = std::fs::metadata(&path)
        && !metadata.is_file()
    {
        return Ok(invalid_arg("footprint_path", "must name a regular file"));
    }
    let content = match crate::tools::read_file_or_refusal(
        &path,
        "Footprint file",
        "Cannot read footprint file",
    )? {
        Ok(content) => content,
        Err(refusal) => return Ok(refusal),
    };
    let file_version = match crate::tools::parse_footprint(&content) {
        Ok(root) if root.head() == Some("footprint") => solder_margins::file_version(&root),
        Ok(root) => {
            return Ok(invalid_arg(
                "footprint_path",
                crate::tools::footprint_root_reason(root.head()),
            ));
        }
        Err(error) => {
            return Ok(invalid_arg(
                "footprint_path",
                format!("footprint is malformed: {error}"),
            ));
        }
    };
    if let Err(refusal) = solder_margins::refuse_zero_in_older_file(file_version, &margins)
        .and_then(|()| copper.refuse_zero_in_older_file(file_version))
    {
        return Ok(invalid_arg(refusal.field, refusal.reason));
    }

    let mut edits = Vec::new();
    let mut matched_count = 0usize;
    let mut observed_copper = PadCopperObserved::new();
    let mut observed_margins = vec![Vec::new(); margins.len()];
    let mut observed_zone_connects = Vec::new();
    let mut observed_fabrication_properties = Vec::new();
    let mut observed_ratios = Vec::new();
    let mut observed_chamfer_ratios = Vec::new();
    let mut observed_chamfered_corners = Vec::new();
    let mut observed_shape = None;
    let mut observed_custom_shapes = Vec::new();
    let mut observed_layers = Vec::new();
    let mut observed_drill_offsets = Vec::new();
    let mut warnings = Vec::new();
    for (start, end) in find_direct_child_blocks(&content, "footprint") {
        let block = &content[start..end];
        let Ok(node) = parse_sexp(block) else {
            return Ok(invalid_arg(
                "footprint_path",
                "footprint contains a malformed direct child",
            ));
        };
        if node.head() != Some("pad") || node.get(1).and_then(SexpNode::as_str) != Some(pad_number)
        {
            continue;
        }

        matched_count += 1;
        // Without a new shape, the ratio and the custom shape need a pad that
        // already has that shape: KiCad writes the ratio only for roundrect
        // (and chamfered) pads, and primitives only for custom ones.
        let current_shape = node.get(3).and_then(SexpNode::as_str).unwrap_or("?");
        if shape.is_none() && roundrect_rratio.is_some() && current_shape != "roundrect" {
            return Ok(invalid_arg(
                "roundrect_rratio",
                format!(
                    "pad '{pad_number}' is {current_shape}, not roundrect; pass shape 'roundrect' to change it"
                ),
            ));
        }
        if shape.is_none() && custom_shape.is_some() && current_shape != "custom" {
            return Ok(invalid_arg(
                "custom_shape",
                format!(
                    "pad '{pad_number}' is {current_shape}, not custom; pass shape 'custom' to change it"
                ),
            ));
        }
        // The pad-child writer expects KiCad's `(pad` spelling.
        let canonical_pad;
        let block = if edits_chamfer {
            let body = block[1..].trim_start_matches(|c: char| c.is_ascii_whitespace());
            canonical_pad = format!("({body}");
            &canonical_pad
        } else {
            block
        };
        let mut edited =
            match edit_footprint_pad_block(block, args, new_number, shape, drill_offset.as_ref()) {
                Ok(edited) => edited,
                Err((field, reason)) => return Ok(invalid_arg(&field, reason)),
            };
        if drill_offset.is_some() {
            let written = parse_sexp(&edited)?;
            let offset_of = |pad: &SexpNode| {
                pad.find("drill")
                    .and_then(|drill| drill.find("offset"))
                    .and_then(|offset| {
                        Some(json!({ "x": offset.get_f64(1)?, "y": offset.get_f64(2)? }))
                    })
                    .unwrap_or(serde_json::Value::Null)
            };
            push_distinct(
                &mut observed_drill_offsets,
                json!({ "previous": offset_of(&node), "current": offset_of(&written) }),
            );
        }
        if let Some(custom) = &custom_shape {
            edited = set_pad_custom_shape(edited, custom);
            let written = parse_sexp(&edited)?;
            let read_back = crate::tools::pad_primitives::CustomPadShape::from_pad(&written)
                .map_err(|reason| {
                    anyhow::anyhow!("the custom shape does not read back: {reason}")
                })?;
            anyhow::ensure!(
                &read_back == custom,
                "the custom shape reads back differently from what was asked"
            );
            push_distinct(&mut observed_custom_shapes, read_back.to_json());
        }
        if let Some(ratio) = roundrect_rratio {
            edited = set_pad_child(
                edited,
                "roundrect_rratio",
                Some(format!("(roundrect_rratio {})", format_ratio(ratio))),
            );
            let written = parse_sexp(&edited)?;
            let ratio_of = |pad: &SexpNode| {
                pad.find("roundrect_rratio")
                    .and_then(|ratio| ratio.get_f64(1))
            };
            push_distinct(
                &mut observed_ratios,
                json!({ "previous": ratio_of(&node), "current": ratio_of(&written) }),
            );
        }
        if edits_chamfer {
            let pad = parse_sexp(&edited)?;
            edited = match set_pad_chamfer(edited, &pad, &node, pad_number, &chamfer) {
                Ok(edited) => edited,
                Err((field, reason)) => return Ok(invalid_arg(field, reason)),
            };
            let written = parse_sexp(&edited)?;
            let ratio_of =
                |pad: &SexpNode| pad.find("chamfer_ratio").and_then(|ratio| ratio.get_f64(1));
            push_distinct(
                &mut observed_chamfer_ratios,
                json!({ "previous": ratio_of(&node), "current": ratio_of(&written) }),
            );
            push_distinct(
                &mut observed_chamfered_corners,
                json!({
                    "previous": pad_chamfered_corners(&node),
                    "current": pad_chamfered_corners(&written)
                }),
            );
            observed_shape = written.get(3).and_then(SexpNode::as_str).map(str::to_owned);
        }
        if let Some(layers) = &layers {
            // Replaced in place, so the pad keeps its UUID and every other child.
            edited = set_pad_child(edited, "layers", Some(layers.clone()));
            let written = parse_sexp(&edited)?;
            push_distinct(
                &mut observed_layers,
                json!({
                    "previous": written_pad_layers(&node),
                    "current": written_pad_layers(&written)
                }),
            );
        }
        if let Some(zone_connect) = zone_connect {
            edited = set_pad_zone_connect(edited, zone_connect);
            observed_zone_connects.push(
                PadZoneConnect::of_pad(&edited).map_or("unrecognized", PadZoneConnect::as_str),
            );
        }
        if let Some(property) = fabrication_property {
            edited = set_pad_fabrication_property(edited, property);
            // Judge the pad as written: this call may also change its number or drill.
            let written = parse_sexp(&edited).unwrap_or_else(|_| node.clone());
            let observed = PadFabricationProperty::of_pad(&written);
            let header = |index| {
                written
                    .get(index)
                    .and_then(SexpNode::as_str)
                    .unwrap_or_default()
            };
            if let Some(warning) =
                observed.padstack_warning(header(1), header(2), pad_has_round_hole(&written))
            {
                push_distinct(&mut warnings, warning);
            }
            observed_fabrication_properties.push(observed.as_str());
        }
        for ((margin, setting), observed) in margins.iter().zip(&mut observed_margins) {
            edited = set_pad_child(edited, margin.name(), setting.child(margin.name()));
            // Both sides read as KiCad reads them, `current` off the pad as written.
            let written = parse_sexp(&edited).unwrap_or_else(|_| node.clone());
            let read =
                |pad: &SexpNode| solder_margins::read(pad, *margin, &[margin.name()], file_version);
            observed.push(json!({ "previous": read(&node), "current": read(&written) }));
        }
        if !copper.is_empty() {
            // After the shape edits: the angle KiCad leaves out depends on the shape.
            edited = copper.apply(edited, file_version)?;
            let written = parse_sexp(&edited)?;
            copper.observe(&node, &written, file_version, &mut observed_copper);
        }
        edits.push(SexpEdit::replace(start, end, edited));
        if !match_all {
            break;
        }
    }

    if matched_count == 0 {
        return Ok(invalid_arg(
            "pad_number",
            format!("pad '{pad_number}' was not found"),
        ));
    }

    // A roundrect ratio the edit adds, and any other new line, in the
    // footprint's line ending (#1513).
    let new_content = apply_edits(content.clone(), edits_as_written_into(edits, &content));
    write_atomic_if_unchanged(&path, &content, &new_content)?;

    let mut response = json!({
        "success": true,
        "pad": pad_number,
        "shape": observed_shape.as_deref().or(shape),
        "matched_count": matched_count,
        "updated_count": matched_count
    });
    // Read off the pads as written, not echoed from the request.
    report_observed(&mut response, "zone_connect", observed_zone_connects);
    report_observed(
        &mut response,
        "fabrication_property",
        observed_fabrication_properties,
    );
    for ((margin, _), observed) in margins.iter().zip(observed_margins) {
        solder_margins::report(&mut response, margin.name(), observed);
    }
    for (name, observed) in observed_copper {
        solder_margins::report(&mut response, name, observed);
    }
    for (key, observed) in [
        ("roundrect_rratio", observed_ratios),
        ("chamfer_ratio", observed_chamfer_ratios),
        ("chamfered_corners", observed_chamfered_corners),
        ("custom_shape", observed_custom_shapes),
        ("layers", observed_layers),
        ("drill_offset", observed_drill_offsets),
    ] {
        match observed.as_slice() {
            [] => {}
            [one] => response[key] = one.clone(),
            several => response[key] = json!(several),
        }
    }
    if !warnings.is_empty() {
        response["warnings"] = json!(warnings);
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&response).unwrap(),
    ))
}

/// Report one value when every edited pad agrees, or each distinct value.
pub fn report_observed(response: &mut serde_json::Value, key: &str, observed: Vec<&str>) {
    let mut distinct = Vec::new();
    for value in observed {
        push_distinct(&mut distinct, value);
    }
    match distinct.as_slice() {
        [] => {}
        [observed] => response[key] = json!(observed),
        disagreeing => response[key] = json!(disagreeing),
    }
}

fn push_distinct<T: PartialEq>(values: &mut Vec<T>, value: T) {
    if !values.contains(&value) {
        values.push(value);
    }
}

/// A corner ratio argument: a fraction of the pad's smaller side, 0..0.5, as
/// KiCad's `roundrect_rratio` and `chamfer_ratio` are.
fn corner_ratio(value: &serde_json::Value) -> Result<f64, String> {
    let ratio = value
        .as_f64()
        .ok_or_else(|| "must be a number when supplied".to_string())?;
    if !(0.0..=0.5).contains(&ratio) {
        return Err(format!("{ratio} is outside 0..0.5"));
    }
    Ok(ratio)
}

/// The corners KiCad can chamfer, in the order its writer prints them
/// (`PCB_IO_KICAD_SEXPR::format( const PAD* )`).
pub const CHAMFER_CORNERS: [&str; 4] = ["top_left", "top_right", "bottom_left", "bottom_right"];

/// The `chamfer_ratio` and `chamfered_corners` a pad object asks for, each
/// `None` when left out; the corners in KiCad's order. On error, the field
/// and the reason.
pub(super) type RequestedChamfer = (Option<f64>, Option<Vec<&'static str>>);

pub(super) fn requested_chamfer(
    object: &serde_json::Value,
) -> Result<RequestedChamfer, (&'static str, String)> {
    let ratio = object
        .get("chamfer_ratio")
        .map(corner_ratio)
        .transpose()
        .map_err(|reason| ("chamfer_ratio", reason))?;
    let corners = object
        .get("chamfered_corners")
        .map(chamfer_corner_names)
        .transpose()
        .map_err(|reason| ("chamfered_corners", reason))?;
    Ok((ratio, corners))
}

fn chamfer_corner_names(value: &serde_json::Value) -> Result<Vec<&'static str>, String> {
    let names = value
        .as_array()
        .ok_or_else(|| "must be an array of corner names when supplied".to_string())?;
    for (index, name) in names.iter().enumerate() {
        if !name
            .as_str()
            .is_some_and(|name| CHAMFER_CORNERS.contains(&name))
        {
            return Err(format!(
                "unknown corner {name}; expected {}",
                CHAMFER_CORNERS.join(", ")
            ));
        }
        if names[..index].contains(name) {
            return Err(format!("names {name} twice"));
        }
    }
    if names.is_empty() {
        return Err("must name at least one corner".into());
    }
    Ok(CHAMFER_CORNERS
        .into_iter()
        .filter(|corner| names.iter().any(|name| name == corner))
        .collect())
}

/// The corners a pad's `(chamfer …)` names, as written.
pub(super) fn pad_chamfered_corners(pad: &SexpNode) -> Option<Vec<String>> {
    pad.find("chamfer").map(|chamfer| {
        chamfer.children().unwrap_or_default()[1..]
            .iter()
            .filter_map(|corner| corner.as_str().map(str::to_string))
            .collect()
    })
}

/// Chamfer a rect or roundrect pad block (`pad`, parsed) as KiCad writes a
/// chamfered pad: a `roundrect` with `roundrect_rratio`, `chamfer_ratio` and
/// `(chamfer …)`. A rect gets no rounding, as KiCad's "Chamfered rectangle"
/// has none (`DIALOG_PAD_PROPERTIES::transferDataToPad`); a roundrect keeps
/// its ratio, or gets KiCad's default 0.25. What the request leaves out comes
/// from the chamfer `saved` (the pad before this call), checked as a request
/// is. On error, the field and the reason.
fn set_pad_chamfer(
    mut pad_block: String,
    pad: &SexpNode,
    saved: &SexpNode,
    pad_number: &str,
    (ratio, corners): &RequestedChamfer,
) -> Result<String, (&'static str, String)> {
    let shape = pad.get(3).and_then(SexpNode::as_str).unwrap_or("?");
    let rounding = match shape {
        "rect" => {
            let (start, end) = pad_shape_range(&pad_block).ok_or_else(|| {
                (
                    "footprint_path",
                    format!("could not locate the shape token of pad '{pad_number}'"),
                )
            })?;
            pad_block.replace_range(start..end, "roundrect");
            Some(0.0)
        }
        "roundrect" => {
            let saved_rounding = pad.find_all("roundrect_rratio");
            if saved_rounding.is_empty() {
                Some(0.25)
            } else {
                crate::tools::library_footprint::validate_chamfer_rounding(&saved_rounding).map_err(
                    |reason| {
                        (
                            "roundrect_rratio",
                            format!("pad '{pad_number}' cannot keep its rounding: {reason}; pass roundrect_rratio to replace it"),
                        )
                    },
                )?;
                None
            }
        }
        other => {
            return Err((
                if ratio.is_some() {
                    "chamfer_ratio"
                } else {
                    "chamfered_corners"
                },
                format!(
                    "pad '{pad_number}' is {other}; only a rect or roundrect pad can be chamfered"
                ),
            ));
        }
    };
    let missing = |field| {
        (
            field,
            format!(
                "pad '{pad_number}' has no saved {field} to keep; pass both chamfer_ratio and chamfered_corners"
            ),
        )
    };
    let invalid_saved = |field, reason| {
        (
            field,
            format!(
                "pad '{pad_number}' has a saved {field} that cannot be kept ({reason}); pass both chamfer_ratio and chamfered_corners"
            ),
        )
    };
    let ratio = match ratio {
        Some(ratio) => *ratio,
        None => {
            let saved_ratio = saved
                .find("chamfer_ratio")
                .ok_or_else(|| missing("chamfer_ratio"))?;
            corner_ratio(&json!(saved_ratio.get_f64(1)))
                .map_err(|reason| invalid_saved("chamfer_ratio", reason))?
        }
    };
    let corners = match corners {
        Some(corners) => corners.join(" "),
        None => {
            let chamfer = saved
                .find("chamfer")
                .ok_or_else(|| missing("chamfered_corners"))?;
            let names = chamfer.children().unwrap_or_default()[1..]
                .iter()
                .map(SexpNode::as_str)
                .collect::<Vec<_>>();
            chamfer_corner_names(&json!(names))
                .map_err(|reason| invalid_saved("chamfered_corners", reason))?
                .join(" ")
        }
    };
    if let Some(rounding) = rounding {
        pad_block = set_pad_child(
            pad_block,
            "roundrect_rratio",
            Some(format!("(roundrect_rratio {})", format_ratio(rounding))),
        );
    }
    let pad_block = set_pad_child(
        pad_block,
        "chamfer_ratio",
        Some(format!("(chamfer_ratio {})", format_ratio(ratio))),
    );
    Ok(set_pad_child(
        pad_block,
        "chamfer",
        Some(format!("(chamfer {corners})")),
    ))
}

/// A ratio as KiCad's writer formats it (`FormatDouble2Str`,
/// `common/string_utils.cpp`, 10.0.8): ten significant digits, or sixteen
/// decimals at or below 0.0001, trailing zeros removed.
pub fn format_ratio(ratio: f64) -> String {
    if ratio == 0.0 {
        return "0".to_string();
    }
    let text = if ratio.abs() <= 0.0001 {
        format!("{ratio:.16}")
    } else {
        let integer_digits = ratio.abs().log10().floor() as i32 + 1;
        let decimals = (10 - integer_digits).max(0) as usize;
        format!("{ratio:.decimals$}")
    };
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    }
}

/// Give a pad block `custom`'s `(options …)` and `(primitives …)`, in
/// KiCad's order and layout: on their own lines at the pad's indentation and
/// line ending, or inline for a pad written on one line.
fn set_pad_custom_shape(
    pad_block: String,
    custom: &crate::tools::pad_primitives::CustomPadShape,
) -> String {
    let separator = find_direct_child_blocks(&pad_block, "pad")
        .first()
        .map(|&(start, _)| {
            pad_block[leading_whitespace_start(&pad_block, start)..start].to_string()
        })
        .unwrap_or_default();
    let (options, primitives) = match separator.rfind('\n') {
        Some(newline) => {
            let indent = &separator[newline + 1..];
            let depth = if indent.chars().all(|c| c == '\t') {
                indent.len()
            } else {
                2
            };
            let line_ending = if pad_block.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            (
                custom.options_sexp(depth).replace('\n', line_ending),
                custom.primitives_sexp(depth).replace('\n', line_ending),
            )
        }
        None => (
            crate::tools::pad_primitives::inline(&custom.options_sexp(0)),
            crate::tools::pad_primitives::inline(&custom.primitives_sexp(0)),
        ),
    };
    let pad_block = set_pad_child(pad_block, "options", Some(options));
    set_pad_child(pad_block, "primitives", Some(primitives))
}

/// A pad's `(zone_connect N)` override. The numbers are KiCad's
/// `ZONE_CONNECTION` values; `Inherited` is written by omitting the token.
/// KiCad's pad dialog offers these four and not `THT_THERMAL` (3), which is a
/// zone setting.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PadZoneConnect {
    Inherited,
    None,
    Thermal,
    Solid,
}

impl PadZoneConnect {
    fn parse(name: &str) -> Option<Self> {
        match name {
            "inherited" => Some(Self::Inherited),
            "none" => Some(Self::None),
            "thermal" => Some(Self::Thermal),
            "solid" => Some(Self::Solid),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Inherited => "inherited",
            Self::None => "none",
            Self::Thermal => "thermal",
            Self::Solid => "solid",
        }
    }

    fn token(self) -> Option<u8> {
        match self {
            Self::Inherited => None,
            Self::None => Some(0),
            Self::Thermal => Some(1),
            Self::Solid => Some(2),
        }
    }

    /// The connection a pad block carries, or `None` for a value this enum
    /// cannot name (such as KiCad's `3`).
    fn of_pad(pad_block: &str) -> Option<Self> {
        let children = pad_children(pad_block, "zone_connect");
        let Some(&(start, end)) = children.first() else {
            return Some(Self::Inherited);
        };
        let node = parse_sexp(&pad_block[start..end]).ok()?;
        match node.get(1).and_then(SexpNode::as_str)? {
            "0" => Some(Self::None),
            "1" => Some(Self::Thermal),
            "2" => Some(Self::Solid),
            _ => None,
        }
    }
}

/// Direct children of a pad block whose head is `head`.
fn pad_children(pad_block: &str, head: &str) -> Vec<(usize, usize)> {
    find_direct_child_blocks(pad_block, "pad")
        .into_iter()
        .filter(|&(start, end)| {
            parse_sexp(&pad_block[start..end]).is_ok_and(|child| child.head() == Some(head))
        })
        .collect()
}

/// Whitespace immediately before `index`, so a child can be added or removed
/// with the indentation and line endings its siblings already use.
fn leading_whitespace_start(source: &str, index: usize) -> usize {
    source[..index]
        .trim_end_matches(|c: char| c.is_ascii_whitespace())
        .len()
}

/// The pad children `set_pad_child` places, in the order KiCad writes them
/// (`PCB_IO_KICAD_SEXPR::format( const PAD* )`). A new child goes before the
/// first existing child listed after it, which is where KiCad would write it.
const PAD_CHILD_ORDER: &[&str] = &[
    "property",
    "layers",
    "remove_unused_layers",
    "keep_end_layers",
    "zone_layer_connections",
    "roundrect_rratio",
    "chamfer_ratio",
    "chamfer",
    "net",
    "pinfunction",
    "pintype",
    "die_length",
    "solder_mask_margin",
    "solder_paste_margin",
    "solder_paste_margin_ratio",
    "clearance",
    "zone_connect",
    "thermal_bridge_width",
    // Read as thermal_bridge_width, never written by KiCad 10.
    "thermal_width",
    "thermal_bridge_angle",
    "thermal_gap",
    "options",
    "primitives",
    "padstack",
    "teardrops",
    "uuid",
];

pub fn set_pad_zone_connect(pad_block: String, zone_connect: PadZoneConnect) -> String {
    set_pad_child(
        pad_block,
        "zone_connect",
        zone_connect
            .token()
            .map(|token| format!("(zone_connect {token})")),
    )
}

pub fn set_pad_fabrication_property(pad_block: String, property: PadFabricationProperty) -> String {
    set_pad_child(
        pad_block,
        "property",
        property.token().map(|token| format!("(property {token})")),
    )
}

/// Make `child` the pad's only `head` child, or remove every `head` child
/// when it is `None`. `head` must be in `PAD_CHILD_ORDER`.
pub(super) fn set_pad_child(pad_block: String, head: &str, child: Option<String>) -> String {
    let position = PAD_CHILD_ORDER
        .iter()
        .position(|&known| known == head)
        .expect("pad child has a known order");
    let before = &PAD_CHILD_ORDER[position + 1..];
    let existing = pad_children(&pad_block, head);
    let mut edits = Vec::new();
    match (child, existing.split_first()) {
        (Some(child), Some((&(start, end), duplicates))) => {
            edits.push(SexpEdit::replace(start, end, child));
            for &(start, end) in duplicates {
                edits.push(SexpEdit::delete(
                    leading_whitespace_start(&pad_block, start),
                    end,
                ));
            }
        }
        (Some(child), None) => {
            let children = find_direct_child_blocks(&pad_block, "pad");
            let first_after = children.iter().find(|&&(start, end)| {
                parse_sexp(&pad_block[start..end])
                    .is_ok_and(|node| node.head().is_some_and(|head| before.contains(&head)))
            });
            if let Some(&(start, _)) = first_after {
                let separator = &pad_block[leading_whitespace_start(&pad_block, start)..start];
                edits.push(SexpEdit::insert(start, format!("{child}{separator}")));
            } else if let Some(&(start, end)) = children.last() {
                let separator = &pad_block[leading_whitespace_start(&pad_block, start)..start];
                edits.push(SexpEdit::insert(end, format!("{separator}{child}")));
            } else if let Some(close) = pad_block.rfind(')') {
                edits.push(SexpEdit::insert(close, format!(" {child}")));
            }
        }
        (None, _) => {
            for &(start, end) in &existing {
                edits.push(SexpEdit::delete(
                    leading_whitespace_start(&pad_block, start),
                    end,
                ));
            }
        }
    }
    apply_edits(pad_block, edits)
}

/// A pad's fabrication property, KiCad's `PAD_PROP`. KiCad writes it as
/// `(property pad_prop_<name>)` and writes nothing for `None`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum PadFabricationProperty {
    None,
    Bga,
    FiducialGlobal,
    FiducialLocal,
    Testpoint,
    Heatsink,
    Castellated,
    Mechanical,
    Pressfit,
}

impl PadFabricationProperty {
    /// In KiCad's `PAD_PROP` order.
    const ALL: [Self; 9] = [
        Self::None,
        Self::Bga,
        Self::FiducialGlobal,
        Self::FiducialLocal,
        Self::Testpoint,
        Self::Heatsink,
        Self::Castellated,
        Self::Mechanical,
        Self::Pressfit,
    ];

    pub fn names() -> [&'static str; 9] {
        Self::ALL.map(Self::as_str)
    }

    fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|property| property.as_str() == name)
    }

    fn from_argument(value: &serde_json::Value) -> Result<Self, String> {
        let name = value
            .as_str()
            .ok_or_else(|| "must be a string when supplied".to_string())?;
        Self::parse(name).ok_or_else(|| {
            format!(
                "unsupported fabrication property '{name}'; expected one of {}",
                Self::names().join(", ")
            )
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Bga => "bga",
            Self::FiducialGlobal => "fiducial_glob",
            Self::FiducialLocal => "fiducial_loc",
            Self::Testpoint => "testpoint",
            Self::Heatsink => "heatsink",
            Self::Castellated => "castellated",
            Self::Mechanical => "mechanical",
            Self::Pressfit => "pressfit",
        }
    }

    fn token(self) -> Option<String> {
        (self != Self::None).then(|| format!("pad_prop_{}", self.as_str()))
    }

    /// The warning KiCad's DRC and pad dialog give this property on a pad of
    /// `pad_type` (`PAD::CheckPad`, reported as "Padstack is questionable").
    /// KiCad still saves such a pad, so this is a warning, not a refusal.
    fn padstack_warning(self, number: &str, pad_type: &str, round_hole: bool) -> Option<String> {
        let plated_hole = pad_type == "thru_hole";
        let npth = pad_type == "np_thru_hole";
        let reason = match self {
            Self::FiducialGlobal | Self::FiducialLocal if npth => {
                Some("('fiducial' pads are normally plated)")
            }
            Self::Testpoint if npth => Some("('testpoint' pads are normally plated)"),
            Self::Heatsink if npth => Some("('heatsink' pads are normally plated)"),
            Self::Castellated if !plated_hole => Some("('castellated' pads are normally PTH)"),
            Self::Bga if pad_type != "smd" => Some("('BGA' property is for SMD pads)"),
            Self::Mechanical if !plated_hole => Some("('mechanical' pads are normally PTH)"),
            Self::Pressfit if !plated_hole || !round_hole => {
                Some("('press-fit' pads are normally PTH with round holes)")
            }
            _ => None,
        }?;
        Some(format!("pad '{number}': Padstack is questionable {reason}"))
    }

    /// The property KiCad would load from a pad: the last token it
    /// recognizes across every `(property …)` child, unknown tokens skipped.
    pub fn of_pad(pad: &SexpNode) -> Self {
        let mut property = Self::None;
        for child in pad.find_all("property") {
            for token in child.children().unwrap_or_default().iter().skip(1) {
                match token.as_str() {
                    Some("none") => property = Self::None,
                    Some(name) => {
                        if let Some(known) = name.strip_prefix("pad_prop_").and_then(Self::parse) {
                            property = known;
                        }
                    }
                    None => {}
                }
            }
        }
        property
    }
}

/// Whether a pad has a drilled round hole, KiCad's `PAD::HasDrilledHole`: a
/// drill whose width equals its height.
fn pad_has_round_hole(pad: &SexpNode) -> bool {
    crate::tools::pad_primitives::file_pad_drill(pad)
        .and_then(|drill| drill.size)
        .is_some_and(|size| size.x > 0.0 && size.x == size.y)
}

pub use copperpour_tool_api::tools::skip_sexp_token;

fn pad_shape_range(pad_block: &str) -> Option<(usize, usize)> {
    let open = pad_block.find('(')? + 1;
    let (_, pad_end) = skip_sexp_token(pad_block, open)?;
    if &pad_block[open..pad_end] != "pad" {
        return None;
    }
    let (_, number_end) = skip_sexp_token(pad_block, pad_end)?;
    let (_, type_end) = skip_sexp_token(pad_block, number_end)?;
    let (start, end) = skip_sexp_token(pad_block, type_end)?;
    let token = &pad_block[start..end];
    let shape = token.split_once('(').map_or(token, |(shape, _)| shape);
    (!shape.is_empty()).then_some((start, start + shape.len()))
}

fn remove_pad_shape_children(pad_block: String, keep_roundrect_ratio: bool) -> String {
    let mut edits = Vec::new();
    for (start, end) in find_direct_child_blocks(&pad_block, "pad") {
        let Ok(child) = parse_sexp(&pad_block[start..end]) else {
            continue;
        };
        let remove = match child.head() {
            Some("roundrect_rratio") => !keep_roundrect_ratio,
            Some("chamfer_ratio" | "chamfer" | "rect_delta" | "options" | "primitives") => true,
            _ => false,
        };
        if remove {
            edits.push(SexpEdit::delete(
                leading_whitespace_start(&pad_block, start),
                end,
            ));
        }
    }
    apply_edits(pad_block, edits)
}

fn has_direct_pad_child(pad_block: &str, head: &str) -> bool {
    find_direct_child_blocks(pad_block, "pad")
        .into_iter()
        .filter_map(|(start, end)| parse_sexp(&pad_block[start..end]).ok())
        .any(|child| child.head() == Some(head))
}

pub fn edit_footprint_pad_block(
    pad_block: &str,
    args: &serde_json::Value,
    new_number: Option<&str>,
    shape: Option<&str>,
    drill_offset: Option<&DrillOffsetRequest>,
) -> Result<String, (String, String)> {
    let mut new_pad = pad_block.to_string();

    if let Some(number) = new_number
        && let Some(number_start) = new_pad.find('"')
        && let Some(number_end) = new_pad[number_start + 1..].find('"')
    {
        let number_end = number_start + 1 + number_end;
        new_pad.replace_range(number_start + 1..number_end, &escape_library_string(number));
    }

    if let Some(shape) = shape {
        let (shape_start, shape_end) = pad_shape_range(&new_pad).ok_or_else(|| {
            (
                "shape".to_string(),
                "could not locate the pad shape token".to_string(),
            )
        })?;
        new_pad.replace_range(shape_start..shape_end, shape);
        let is_roundrect = shape == "roundrect";
        new_pad = remove_pad_shape_children(new_pad, is_roundrect);
        if is_roundrect && !has_direct_pad_child(&new_pad, "roundrect_rratio") {
            new_pad = set_pad_child(
                new_pad,
                "roundrect_rratio",
                Some("(roundrect_rratio 0.25)".to_string()),
            );
        }
    }

    if let Some(x) = args["x"].as_f64()
        && let Some(at_pos) = new_pad.find("(at ")
    {
        let at_end = new_pad[at_pos..]
            .find(')')
            .map(|i| at_pos + i + 1)
            .unwrap_or(new_pad.len());
        let at_block = &new_pad[at_pos..at_end];
        let parts: Vec<&str> = at_block
            .trim_start_matches("(at ")
            .trim_end_matches(')')
            .split_whitespace()
            .collect();
        let old_y = parts
            .get(1)
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let rot = parts.get(2).map(|s| format!(" {}", s)).unwrap_or_default();
        new_pad.replace_range(at_pos..at_end, &format!("(at {} {}{})", x, old_y, rot));
    }
    if let Some(y) = args["y"].as_f64()
        && let Some(at_pos) = new_pad.find("(at ")
    {
        let at_end = new_pad[at_pos..]
            .find(')')
            .map(|i| at_pos + i + 1)
            .unwrap_or(new_pad.len());
        let at_block = &new_pad[at_pos..at_end];
        let parts: Vec<&str> = at_block
            .trim_start_matches("(at ")
            .trim_end_matches(')')
            .split_whitespace()
            .collect();
        let old_x = parts
            .first()
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let rot = parts.get(2).map(|s| format!(" {}", s)).unwrap_or_default();
        new_pad.replace_range(at_pos..at_end, &format!("(at {} {}{})", old_x, y, rot));
    }
    if (args["width"].as_f64().is_some() || args["height"].as_f64().is_some())
        && let Some(size_pos) = new_pad.find("(size ")
    {
        let size_end = new_pad[size_pos..]
            .find(')')
            .map(|i| size_pos + i + 1)
            .unwrap_or(new_pad.len());
        let size_block = &new_pad[size_pos..size_end];
        let parts: Vec<&str> = size_block
            .trim_start_matches("(size ")
            .trim_end_matches(')')
            .split_whitespace()
            .collect();
        let old_width = parts
            .first()
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0);
        let old_height = parts
            .get(1)
            .and_then(|value| value.parse::<f64>().ok())
            .unwrap_or(0.0);
        let width = args["width"].as_f64().unwrap_or(old_width);
        let height = args["height"].as_f64().unwrap_or(old_height);
        new_pad.replace_range(size_pos..size_end, &format!("(size {width} {height})"));
    }
    if args.get("drill").is_some() || drill_offset.is_some() {
        let node = parse_sexp(&new_pad).map_err(|e| ("drill".to_string(), e.to_string()))?;
        let pad_type = node.get(2).and_then(SexpNode::as_str).unwrap_or("");
        let size = node
            .find("size")
            .ok_or(("drill".to_string(), "pad size is missing".to_string()))?;
        let pad_width = size
            .get_f64(1)
            .ok_or(("drill".to_string(), "pad width is missing".to_string()))?;
        let pad_height = size
            .get_f64(2)
            .ok_or(("drill".to_string(), "pad height is missing".to_string()))?;
        let existing =
            find_direct_child_blocks(&new_pad, "pad")
                .into_iter()
                .find(|(start, end)| {
                    parse_sexp(&new_pad[*start..*end]).is_ok_and(|n| n.head() == Some("drill"))
                });
        let old_drill = existing
            .map(|(start, end)| parse_sexp(&new_pad[start..end]))
            .transpose()
            .map_err(|e| ("drill".to_string(), e.to_string()))?;
        // The saved offset, in pad-local millimetres, as KiCad read it.
        let old_offset = match old_drill.as_ref().and_then(|drill| drill.find("offset")) {
            Some(offset) => {
                let x = offset.get_f64(1).ok_or((
                    "drill_offset".to_string(),
                    "the saved drill offset is unreadable".to_string(),
                ))?;
                let y = offset.get_f64(2).ok_or((
                    "drill_offset".to_string(),
                    "the saved drill offset is unreadable".to_string(),
                ))?;
                Some((x, y))
            }
            None => None,
        };
        // The dimensions: the request's, or the saved drill's when only the
        // offset is edited. A set or clear needs a hole to move or remove:
        // KiCad carries a pad's drill offset inside its drill child, so both
        // live there. The drilled-pad type check is left to
        // `footprint_drill_sexp`, which refuses every drill write on a pad
        // that cannot take one.
        let dims_json;
        let dims = if let Some(drill) = args.get("drill") {
            drill
        } else {
            let old = old_drill.as_ref().ok_or((
                "drill_offset".to_string(),
                "pad has no drill to offset; pass drill in the same call".to_string(),
            ))?;
            let oval = old.get(1).and_then(SexpNode::as_str) == Some("oval");
            let first = if oval { 2 } else { 1 };
            let width = old.get_f64(first).ok_or_else(|| {
                if matches!(pad_type, "smd" | "connect") {
                    // KiCad saves an SMD pad's shape offset as a drill with
                    // no size; moving or clearing it is not supported yet.
                    (
                        "drill_offset".to_string(),
                        "the pad is not drilled: its saved drill names only a shape offset, which this tool cannot edit".to_string(),
                    )
                } else {
                    (
                        "drill".to_string(),
                        "the saved drill has no readable width".to_string(),
                    )
                }
            })?;
            let height = old.get_f64(first + 1).unwrap_or(width);
            dims_json = if oval {
                json!({"shape": "oval", "width": width, "height": height})
            } else {
                json!(width)
            };
            &dims_json
        };
        // Omitting drill_offset preserves the saved offset; the request's
        // set or clear wins when given.
        let offset = match drill_offset {
            Some(DrillOffsetRequest::Set { x, y }) => Some((*x, *y)),
            Some(DrillOffsetRequest::Clear) => None,
            None => old_offset,
        };
        let drill_sexp = footprint_drill_sexp(dims, offset, pad_type, pad_width, pad_height)
            .map_err(|refusal| (refusal.field.to_string(), refusal.reason))?;
        if let Some((drill_pos, drill_end)) = existing {
            new_pad.replace_range(drill_pos..drill_end, &drill_sexp);
        } else {
            let insert_at = new_pad.rfind(')').unwrap_or(new_pad.len());
            new_pad.insert_str(insert_at, &format!(" {drill_sexp}"));
        }
    }

    Ok(new_pad)
}

pub fn escape_library_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

// ─── Library table helpers ────────────────────────────────────────────────────
