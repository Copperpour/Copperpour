//! The `jlcpcb_2layer` profile of `audit_manufacturing`: checks of the saved
//! board against JLCPCB's published 2-layer limits that KiCad's DRC does not
//! make, or makes only with project rules a board may not carry.
//!
//! Every limit names where it comes from. JLCPCB's PCB capabilities page
//! (<https://jlcpcb.com/capabilities/pcb-capabilities>, read 2026-11-29)
//! publishes hole spacing, solder-mask bridge and silkscreen minima. It
//! publishes no hole-to-board-edge minimum and no rule for overlapping
//! drills; the edge check uses a figure derived from two tolerances the page
//! does publish, and says so, and overlapping holes are reported against the
//! hole spacing rule they break.
//!
//! The checks read geometry from the saved file only. Each reports what it
//! measured and how many items it could not measure (custom pads, complex
//! padstacks); a check that could not run is reported as unavailable, never
//! as a pass.

use copperpour_sexp::geometry::rotate_about;
use copperpour_sexp::parser::SexpNode;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const PROFILE_ID: &str = "jlcpcb_2layer";
pub(crate) const CAPABILITIES_URL: &str = "https://jlcpcb.com/capabilities/pcb-capabilities";
pub(crate) const CAPABILITIES_READ: &str = "2026-11-29";

/// "Pad Hole-to-Hole Spacing": 0.45 mm.
pub(crate) const PAD_HOLE_TO_HOLE_MM: f64 = 0.45;
/// "Via Hole-to-Hole Spacing": 0.2 mm.
pub(crate) const VIA_HOLE_TO_HOLE_MM: f64 = 0.2;
/// Not published. A routed edge may lie 0.2 mm from where it is drawn
/// ("Dimension tolerance for routed board edges: ±0.2 mm (regular
/// precision)") and a hole 0.075 mm ("Hole Position Tolerance"), so a web
/// thinner than their sum can be cut through by the tolerances alone.
pub(crate) const HOLE_TO_EDGE_MM: f64 = 0.275;
/// "Soldermask bridge", 1 oz: 0.10 mm in green, red, yellow, blue, purple.
pub(crate) const MASK_BRIDGE_MM: f64 = 0.10;
/// The same row: 0.13 mm in black and white.
pub(crate) const MASK_BRIDGE_DARK_LIGHT_MM: f64 = 0.13;
/// Silkscreen "Minimum Line Width": 0.15 mm.
pub(crate) const SILK_LINE_MM: f64 = 0.15;
/// Silkscreen "Minimum text height": 1.0 mm (40 mil).
pub(crate) const SILK_TEXT_HEIGHT_MM: f64 = 1.0;

/// Measurements within this of a limit pass. KiCad places a turned pad's
/// corners on its 1 nm grid, so a gap drawn at a limit can measure a few
/// nanometres under it on a footprint that is not square to the axes.
const EPS: f64 = 1e-5;
/// Arcs and circles of the outline are measured as chords this close.
const ARC_ERROR_MM: f64 = 0.0005;

type Pt = (f64, f64);
/// `(min_x, min_y, max_x, max_y)`.
type BBox = (f64, f64, f64, f64);

/// A convex core and a radius round it: a point (circle), a segment (oval or
/// slot), or a polygon (rectangle, rounded rectangle less its radius).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shape {
    pub(crate) core: Vec<Pt>,
    pub(crate) radius: f64,
}

impl Shape {
    fn bbox(&self) -> BBox {
        let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for &(x, y) in &self.core {
            b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
        }
        (
            b.0 - self.radius,
            b.1 - self.radius,
            b.2 + self.radius,
            b.3 + self.radius,
        )
    }
}

fn cross(o: Pt, a: Pt, b: Pt) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

fn point_segment(p: Pt, a: Pt, b: Pt) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length = dx * dx + dy * dy;
    let t = if length == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length).clamp(0.0, 1.0)
    };
    (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
}

fn segments_cross(a: Pt, b: Pt, c: Pt, d: Pt) -> bool {
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

fn segment_segment(a: Pt, b: Pt, c: Pt, d: Pt) -> f64 {
    if segments_cross(a, b, c, d) {
        return 0.0;
    }
    point_segment(a, c, d)
        .min(point_segment(b, c, d))
        .min(point_segment(c, a, b))
        .min(point_segment(d, a, b))
}

fn inside_convex(p: Pt, polygon: &[Pt]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let mut sign = 0.0_f64;
    for i in 0..polygon.len() {
        let c = cross(polygon[i], polygon[(i + 1) % polygon.len()], p);
        if c.abs() < 1e-12 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    true
}

fn edges(core: &[Pt]) -> Vec<(Pt, Pt)> {
    match core.len() {
        0 => Vec::new(),
        1 => vec![(core[0], core[0])],
        2 => vec![(core[0], core[1])],
        n => (0..n).map(|i| (core[i], core[(i + 1) % n])).collect(),
    }
}

/// Distance between two convex cores; 0 when they overlap.
fn core_distance(a: &[Pt], b: &[Pt]) -> f64 {
    if a.iter().any(|&p| inside_convex(p, b)) || b.iter().any(|&p| inside_convex(p, a)) {
        return 0.0;
    }
    let mut best = f64::INFINITY;
    for &(p, q) in &edges(a) {
        for &(r, s) in &edges(b) {
            best = best.min(segment_segment(p, q, r, s));
        }
    }
    best
}

/// The gap between two shapes' outlines: negative when they overlap by
/// that much (exact for circles and capsules, at most 0 otherwise).
pub(crate) fn gap(a: &Shape, b: &Shape) -> f64 {
    core_distance(&a.core, &b.core) - a.radius - b.radius
}

// ─── Reading the board ────────────────────────────────────────────────────────

fn num(node: Option<&SexpNode>) -> Option<f64> {
    node?.as_str()?.parse().ok()
}

fn at(node: &SexpNode) -> Option<(f64, f64, f64)> {
    let at = node.find("at")?;
    Some((
        num(at.get(1))?,
        num(at.get(2))?,
        num(at.get(3)).unwrap_or(0.0),
    ))
}

fn layer_names(node: &SexpNode) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(layer) = node.find_str("layer") {
        out.push(layer.to_string());
    }
    if let Some(list) = node.find("layers") {
        for child in list.children().unwrap_or(&[]).iter().skip(1) {
            if let Some(name) = child.as_str() {
                out.push(name.to_string());
            }
        }
    }
    out
}

fn stroke_width(node: &SexpNode) -> Option<f64> {
    node.find("stroke")
        .and_then(|stroke| stroke.find_f64("width"))
        .or_else(|| node.find_f64("width"))
}

fn is_filled(node: &SexpNode) -> bool {
    match node
        .find("fill")
        .and_then(|fill| fill.get(1))
        .and_then(SexpNode::as_str)
    {
        Some("yes") | Some("solid") => true,
        Some(_) => false,
        None => false,
    }
}

/// One drilled hole.
#[derive(Debug, Clone)]
pub(crate) struct Hole {
    pub(crate) owner: String,
    pub(crate) plated: bool,
    pub(crate) via: bool,
    pub(crate) at: Pt,
    pub(crate) shape: Shape,
    pub(crate) diameter: f64,
}

/// One pad's copper on one outer side, with its mask opening.
#[derive(Debug, Clone)]
pub(crate) struct MaskPad {
    pub(crate) owner: String,
    pub(crate) number: String,
    pub(crate) net: Option<String>,
    /// The pad's anchor, as KiCad reports a pad's position.
    pub(crate) at: Pt,
    pub(crate) front: bool,
    pub(crate) shape: Shape,
    pub(crate) expansion: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct SilkLine {
    pub(crate) owner: String,
    pub(crate) width: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct SilkText {
    pub(crate) owner: String,
    pub(crate) text: String,
    pub(crate) height: f64,
    pub(crate) thickness: Option<f64>,
}

#[derive(Debug, Default)]
pub(crate) struct Board {
    pub(crate) copper_layers: usize,
    pub(crate) holes: Vec<Hole>,
    pub(crate) mask_pads: Vec<MaskPad>,
    /// Pads whose copper shape is not measured (custom shapes, padstacks
    /// that differ by layer).
    pub(crate) unmeasured_pads: Vec<String>,
    pub(crate) outline: Vec<(Pt, Pt)>,
    pub(crate) silk_lines: Vec<SilkLine>,
    pub(crate) silk_texts: Vec<SilkText>,
    pub(crate) board_expansion: f64,
    pub(crate) mask_min_width: f64,
    pub(crate) mask_colors: (Option<String>, Option<String>),
}

/// A local offset turned and moved as a pad's own `(at x y angle)` does.
fn place(local: Pt, origin: Pt, angle: f64) -> Pt {
    rotate_about(local.0, local.1, origin.0, origin.1, angle)
}

/// The pad's copper outline in board coordinates; `None` for a shape this
/// profile does not measure. Trapezoids and chamfered corners are measured
/// as the full rectangle or rounded rectangle, which can only shrink a gap.
fn pad_shape(pad: &SexpNode, center: Pt, angle: f64) -> Option<Shape> {
    let kind = pad.get(3)?.as_str()?;
    let size = pad.find("size")?;
    let (w, h) = (num(size.get(1))?, num(size.get(2))?);
    let offset = pad
        .find("drill")
        .and_then(|drill| drill.find("offset"))
        .and_then(|offset| Some((num(offset.get(1))?, num(offset.get(2))?)))
        .unwrap_or((0.0, 0.0));
    let local = |p: Pt| place((p.0 + offset.0, p.1 + offset.1), center, angle);
    let rect = |hw: f64, hh: f64| -> Vec<Pt> {
        [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)]
            .into_iter()
            .map(local)
            .collect()
    };
    Some(match kind {
        "circle" => Shape {
            core: vec![local((0.0, 0.0))],
            radius: w / 2.0,
        },
        "oval" => {
            let (half, r) = if w >= h {
                (((w - h) / 2.0, 0.0), h / 2.0)
            } else {
                ((0.0, (h - w) / 2.0), w / 2.0)
            };
            Shape {
                core: vec![local((-half.0, -half.1)), local(half)],
                radius: r,
            }
        }
        "rect" | "trapezoid" => Shape {
            core: rect(w / 2.0, h / 2.0),
            radius: 0.0,
        },
        "roundrect" => {
            let ratio = pad
                .find_f64("roundrect_rratio")
                .unwrap_or(0.25)
                .clamp(0.0, 0.5);
            let r = ratio * w.min(h);
            Shape {
                core: rect((w / 2.0 - r).max(0.0), (h / 2.0 - r).max(0.0)),
                radius: r,
            }
        }
        _ => return None,
    })
}

fn drill_shape(pad: &SexpNode, center: Pt, angle: f64) -> Option<(Shape, f64)> {
    let drill = pad.find("drill")?;
    let oval = drill.get(1).and_then(SexpNode::as_str) == Some("oval");
    let values: Vec<f64> = drill
        .children()?
        .iter()
        .skip(1)
        .filter_map(|node| node.as_str()?.parse().ok())
        .collect();
    let w = *values.first()?;
    if w <= 0.0 {
        return None;
    }
    let h = if oval {
        *values.get(1).unwrap_or(&w)
    } else {
        w
    };
    let (half, r) = if w >= h {
        (((w - h) / 2.0, 0.0), h / 2.0)
    } else {
        ((0.0, (h - w) / 2.0), w / 2.0)
    };
    let core = if half == (0.0, 0.0) {
        vec![center]
    } else {
        vec![
            place((-half.0, -half.1), center, angle),
            place(half, center, angle),
        ]
    };
    Some((Shape { core, radius: r }, w.min(h)))
}

fn mask_sides(layers: &[String]) -> (bool, bool) {
    let any = layers.iter().any(|l| l == "*.Mask" || l == "F&B.Mask");
    (
        any || layers.iter().any(|l| l == "F.Mask"),
        any || layers.iter().any(|l| l == "B.Mask"),
    )
}

fn copper_sides(layers: &[String]) -> (bool, bool) {
    let any = layers.iter().any(|l| l == "*.Cu" || l == "F&B.Cu");
    (
        any || layers.iter().any(|l| l == "F.Cu"),
        any || layers.iter().any(|l| l == "B.Cu"),
    )
}

/// Chords of the arc through `start`, `mid`, `end`, or the straight run when
/// the points are collinear.
fn arc_chords(start: Pt, mid: Pt, end: Pt) -> Vec<(Pt, Pt)> {
    let d =
        2.0 * (start.0 * (mid.1 - end.1) + mid.0 * (end.1 - start.1) + end.0 * (start.1 - mid.1));
    if d.abs() < 1e-12 {
        return vec![(start, end)];
    }
    let sq = |p: Pt| p.0 * p.0 + p.1 * p.1;
    let cx =
        (sq(start) * (mid.1 - end.1) + sq(mid) * (end.1 - start.1) + sq(end) * (start.1 - mid.1))
            / d;
    let cy =
        (sq(start) * (end.0 - mid.0) + sq(mid) * (start.0 - end.0) + sq(end) * (mid.0 - start.0))
            / d;
    let r = (start.0 - cx).hypot(start.1 - cy);
    let angle = |p: Pt| (p.1 - cy).atan2(p.0 - cx);
    let (a0, am, a1) = (angle(start), angle(mid), angle(end));
    let tau = std::f64::consts::TAU;
    let norm = |a: f64| a.rem_euclid(tau);
    // Sweep from start through mid to end, in whichever sense passes mid.
    let ccw = norm(am - a0) <= norm(a1 - a0);
    let sweep = if ccw { norm(a1 - a0) } else { -norm(a0 - a1) };
    circle_chords((cx, cy), r, a0, sweep)
}

fn circle_chords(center: Pt, r: f64, from: f64, sweep: f64) -> Vec<(Pt, Pt)> {
    let step = if r > ARC_ERROR_MM {
        2.0 * (1.0 - ARC_ERROR_MM / r).acos()
    } else {
        std::f64::consts::FRAC_PI_2
    };
    let n = ((sweep.abs() / step).ceil() as usize).clamp(1, 4096);
    let p = |k: usize| {
        let a = from + sweep * k as f64 / n as f64;
        (center.0 + r * a.cos(), center.1 + r * a.sin())
    };
    (0..n).map(|k| (p(k), p(k + 1))).collect()
}

fn xy(node: Option<&SexpNode>) -> Option<Pt> {
    let node = node?;
    Some((num(node.get(1))?, num(node.get(2))?))
}

/// The outline chords of one Edge.Cuts graphic; `transform` places a
/// footprint's local coordinates on the board.
fn outline_chords(node: &SexpNode, transform: &dyn Fn(Pt) -> Pt) -> Option<Vec<(Pt, Pt)>> {
    let head = node.head()?;
    let kind = head.trim_start_matches("gr_").trim_start_matches("fp_");
    let t = |p: Pt| transform(p);
    Some(match kind {
        "line" => vec![(t(xy(node.find("start"))?), t(xy(node.find("end"))?))],
        "arc" => arc_chords(
            t(xy(node.find("start"))?),
            t(xy(node.find("mid"))?),
            t(xy(node.find("end"))?),
        ),
        "circle" => {
            let c = t(xy(node.find("center"))?);
            let e = t(xy(node.find("end"))?);
            circle_chords(c, (e.0 - c.0).hypot(e.1 - c.1), 0.0, std::f64::consts::TAU)
        }
        "rect" => {
            let (s, e) = (xy(node.find("start"))?, xy(node.find("end"))?);
            let corners = [s, (e.0, s.1), e, (s.0, e.1)].map(t);
            (0..4).map(|i| (corners[i], corners[(i + 1) % 4])).collect()
        }
        "poly" => {
            let points: Vec<Pt> = node
                .find("pts")?
                .children()?
                .iter()
                .filter(|child| child.head() == Some("xy"))
                .filter_map(|child| xy(Some(child)))
                .map(t)
                .collect();
            (0..points.len())
                .map(|i| (points[i], points[(i + 1) % points.len()]))
                .collect()
        }
        _ => return None,
    })
}

fn text_of(node: &SexpNode) -> String {
    match node.head() {
        Some("property") => node.get(2).and_then(SexpNode::as_str),
        _ => node
            .get(2)
            .and_then(SexpNode::as_str)
            .or_else(|| node.get(1).and_then(SexpNode::as_str)),
    }
    .unwrap_or_default()
    .to_string()
}

fn hidden(node: &SexpNode) -> bool {
    let yes = |n: Option<&SexpNode>| match n {
        Some(n) => n.get(1).and_then(SexpNode::as_str) != Some("no"),
        None => false,
    };
    if yes(node.find("hide")) {
        return true;
    }
    let atom_hide = |n: &SexpNode| {
        n.children()
            .unwrap_or(&[])
            .iter()
            .any(|child| matches!(child, SexpNode::Atom(a) if a == "hide"))
    };
    atom_hide(node)
        || node
            .find("effects")
            .is_some_and(|effects| atom_hide(effects) || yes(effects.find("hide")))
}

fn silk_text(node: &SexpNode, owner: &str) -> Option<SilkText> {
    let font = node.find("effects")?.find("font")?;
    let size = font.find("size")?;
    Some(SilkText {
        owner: owner.to_string(),
        text: text_of(node),
        height: num(size.get(1))?,
        thickness: font
            .find("face")
            .is_none()
            .then(|| font.find_f64("thickness"))
            .flatten(),
    })
}

/// Read the geometry the profile measures from a parsed saved board.
pub(crate) fn read_board(tree: &SexpNode) -> Board {
    let mut board = Board {
        copper_layers: copperpour_sexp::layers::layers(tree)
            .iter()
            .filter(|l| copperpour_sexp::layers::is_copper_name(&l.name))
            .count(),
        ..Board::default()
    };
    if let Some(setup) = tree.find("setup") {
        board.board_expansion = setup.find_f64("pad_to_mask_clearance").unwrap_or(0.0);
        board.mask_min_width = setup.find_f64("solder_mask_min_width").unwrap_or(0.0);
        if let Some(stackup) = setup.find("stackup") {
            for layer in stackup.find_all("layer") {
                let color = layer.find_str("color").map(str::to_string);
                match layer.get(1).and_then(SexpNode::as_str) {
                    Some("F.Mask") => board.mask_colors.0 = color,
                    Some("B.Mask") => board.mask_colors.1 = color,
                    _ => {}
                }
            }
        }
    }
    let silk = |layer: &str| layer == "F.SilkS" || layer == "B.SilkS";
    let identity = |p: Pt| p;
    for child in tree.children().unwrap_or(&[]) {
        match child.head() {
            Some("via") => {
                let (Some((x, y, _)), Some(drill)) = (at(child), child.find_f64("drill")) else {
                    continue;
                };
                board.holes.push(Hole {
                    owner: "via".to_string(),
                    plated: true,
                    via: true,
                    at: (x, y),
                    shape: Shape {
                        core: vec![(x, y)],
                        radius: drill / 2.0,
                    },
                    diameter: drill,
                });
            }
            Some(head) if head.starts_with("gr_") => {
                let layers = layer_names(child);
                if layers.iter().any(|l| l == "Edge.Cuts") {
                    if let Some(chords) = outline_chords(child, &identity) {
                        board.outline.extend(chords);
                    }
                } else if layers.iter().any(|l| silk(l)) {
                    if head == "gr_text" || head == "gr_text_box" {
                        if !hidden(child) {
                            board.silk_texts.extend(silk_text(child, "board"));
                        }
                    } else if let Some(width) = stroke_width(child)
                        && (width > 0.0 || !is_filled(child))
                    {
                        board.silk_lines.push(SilkLine {
                            owner: "board".to_string(),
                            width,
                        });
                    }
                }
            }
            Some("footprint") => read_footprint(child, &mut board),
            _ => {}
        }
    }
    board
}

fn read_footprint(fp: &SexpNode, board: &mut Board) {
    let reference = copperpour_sexp::board::footprint_reference(fp).unwrap_or_default();
    let Some((fx, fy, frot)) = at(fp) else {
        return;
    };
    let fp_margin = fp.find_f64("solder_mask_margin");
    let transform = move |p: Pt| rotate_about(p.0, p.1, fx, fy, frot);
    for child in fp.children().unwrap_or(&[]) {
        let Some(head) = child.head() else { continue };
        let layers = layer_names(child);
        let on_silk = layers.iter().any(|l| l == "F.SilkS" || l == "B.SilkS");
        match head {
            "pad" => {
                let Some((px, py, angle)) = at(child) else {
                    continue;
                };
                let center = transform((px, py));
                let number = child
                    .get(1)
                    .and_then(SexpNode::as_str)
                    .unwrap_or_default()
                    .to_string();
                let kind = child.get(2).and_then(SexpNode::as_str).unwrap_or_default();
                if let Some((shape, diameter)) = drill_shape(child, center, angle) {
                    board.holes.push(Hole {
                        owner: format!(
                            "{reference}:{}",
                            if number.is_empty() { "hole" } else { &number }
                        ),
                        plated: kind == "thru_hole",
                        via: false,
                        at: center,
                        shape,
                        diameter,
                    });
                }
                if kind == "np_thru_hole" {
                    continue;
                }
                let (mask_front, mask_back) = mask_sides(&layers);
                let (cu_front, cu_back) = copper_sides(&layers);
                let sides = [
                    (true, mask_front && cu_front),
                    (false, mask_back && cu_back),
                ];
                if !sides.iter().any(|&(_, on)| on) {
                    continue;
                }
                let layered = child
                    .find("padstack")
                    .and_then(|p| p.find_str("mode"))
                    .is_some_and(|mode| mode != "normal");
                let shape = if layered {
                    None
                } else {
                    pad_shape(child, center, angle)
                };
                let Some(shape) = shape else {
                    board.unmeasured_pads.push(format!("{reference}:{number}"));
                    continue;
                };
                let expansion = child
                    .find_f64("solder_mask_margin")
                    .or(fp_margin)
                    .unwrap_or(board.board_expansion);
                for (front, on) in sides {
                    if on {
                        board.mask_pads.push(MaskPad {
                            owner: reference.clone(),
                            number: number.clone(),
                            net: child
                                .find("net")
                                .and_then(copperpour_sexp::net::net_name)
                                .filter(|n| !n.is_empty())
                                .map(str::to_string),
                            at: center,
                            front,
                            shape: shape.clone(),
                            expansion,
                        });
                    }
                }
            }
            _ if layers.iter().any(|l| l == "Edge.Cuts") && head.starts_with("fp_") => {
                if let Some(chords) = outline_chords(child, &transform) {
                    board.outline.extend(chords);
                }
            }
            "fp_text" | "property" if on_silk => {
                if !hidden(child) {
                    board.silk_texts.extend(silk_text(child, &reference));
                }
            }
            _ if on_silk && head.starts_with("fp_") && head != "fp_text_box" => {
                if let Some(width) = stroke_width(child)
                    && (width > 0.0 || !is_filled(child))
                {
                    board.silk_lines.push(SilkLine {
                        owner: reference.clone(),
                        width,
                    });
                }
            }
            _ => {}
        }
    }
}

// ─── The checks ───────────────────────────────────────────────────────────────

/// A check's result: what it measured, against what, and what it found.
pub(crate) struct Check {
    pub(crate) summary: Value,
    pub(crate) findings: Vec<Value>,
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

fn pos(p: Pt) -> Value {
    json!({ "x": round3(p.0), "y": round3(p.1) })
}

fn finding(
    check: &str,
    severity: &str,
    component: String,
    issue: String,
    recommendation: &str,
    detail: Value,
) -> Value {
    json!({
        "severity": severity,
        "category": "fab_profile",
        "check": check,
        "component": component,
        "issue": issue,
        "recommendation": recommendation,
        "detail": detail,
    })
}

fn same_hole(a: &Hole, b: &Hole) -> bool {
    a.shape == b.shape
}

/// Hole pairs: overlaps (negative web) and webs under the spacing rule.
pub(crate) fn check_holes(board: &Board) -> (Check, Check) {
    let mut holes: Vec<(usize, BBox)> = board
        .holes
        .iter()
        .enumerate()
        .map(|(i, h)| (i, h.shape.bbox()))
        .collect();
    holes.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
    let mut overlaps = Vec::new();
    let mut close = Vec::new();
    let mut pairs = 0usize;
    let mut worst = f64::INFINITY;
    for (k, &(i, bi)) in holes.iter().enumerate() {
        for &(j, bj) in &holes[k + 1..] {
            if bj.0 - bi.2 > PAD_HOLE_TO_HOLE_MM + 0.01 {
                break;
            }
            if bj.1 - bi.3 > PAD_HOLE_TO_HOLE_MM + 0.01 || bi.1 - bj.3 > PAD_HOLE_TO_HOLE_MM + 0.01
            {
                continue;
            }
            let (a, b) = (&board.holes[i], &board.holes[j]);
            if same_hole(a, b) {
                continue;
            }
            pairs += 1;
            let web = gap(&a.shape, &b.shape);
            worst = worst.min(web);
            let limit = if a.via && b.via {
                VIA_HOLE_TO_HOLE_MM
            } else {
                PAD_HOLE_TO_HOLE_MM
            };
            let kind = |h: &Hole| {
                if h.via {
                    "via"
                } else if h.plated {
                    "PTH"
                } else {
                    "NPTH"
                }
            };
            let detail = json!({
                "web_mm": round3(web),
                "limit_mm": limit,
                "a": { "item": a.owner, "kind": kind(a), "diameter_mm": round3(a.diameter), "at": pos(a.at) },
                "b": { "item": b.owner, "kind": kind(b), "diameter_mm": round3(b.diameter), "at": pos(b.at) },
            });
            let component = format!("{}, {}", a.owner, b.owner);
            if web < -EPS {
                let both_npth = !a.plated && !b.plated;
                overlaps.push(finding(
                    "hole_overlap",
                    if both_npth { "warning" } else { "error" },
                    component,
                    format!(
                        "{} {} and {} {} overlap by {:.3} mm",
                        kind(a), a.owner, kind(b), b.owner, -web
                    ),
                    if both_npth {
                        "JLCPCB publishes no rule for overlapping drills. If the overlap is intended (alternate layouts), say so on the order; expect an engineering query"
                    } else {
                        "A drill crossing a plated hole damages its plating; move one of the holes"
                    },
                    detail,
                ));
            } else if web < limit - EPS {
                close.push(finding(
                    "hole_to_hole",
                    "warning",
                    component,
                    format!(
                        "{} {} and {} {} are {:.3} mm apart, under JLCPCB's {limit} mm",
                        kind(a),
                        a.owner,
                        kind(b),
                        b.owner,
                        web
                    ),
                    "Move the holes apart or merge them into one opening",
                    detail,
                ));
            }
        }
    }
    let worst = worst.is_finite().then(|| round3(worst));
    let overlap = Check {
        summary: json!({
            "check": "hole_overlap",
            "status": "ran",
            "limit_mm": 0.0,
            "limit_source": "Not published: JLCPCB's page has no rule for overlapping drills; an overlap also breaks 'Pad Hole-to-Hole Spacing' (0.45 mm)",
            "holes": board.holes.len(),
            "pairs_measured": pairs,
            "violations": overlaps.len(),
        }),
        findings: overlaps,
    };
    let spacing = Check {
        summary: json!({
            "check": "hole_to_hole",
            "status": "ran",
            "limit_mm": PAD_HOLE_TO_HOLE_MM,
            "via_limit_mm": VIA_HOLE_TO_HOLE_MM,
            "limit_source": "'Pad Hole-to-Hole Spacing' 0.45 mm; 'Via Hole-to-Hole Spacing' 0.2 mm between two vias",
            "holes": board.holes.len(),
            "pairs_measured": pairs,
            "smallest_web_mm": worst,
            "violations": close.len(),
        }),
        findings: close,
    };
    (overlap, spacing)
}

pub(crate) fn check_hole_to_edge(board: &Board) -> Check {
    if board.outline.is_empty() {
        return Check {
            summary: json!({
                "check": "hole_to_edge",
                "status": "unavailable",
                "reason": "the board has no Edge.Cuts outline to measure from",
            }),
            findings: Vec::new(),
        };
    }
    let mut findings = Vec::new();
    let mut smallest: Option<(f64, &Hole)> = None;
    for hole in &board.holes {
        let mut nearest = f64::INFINITY;
        for &(a, b) in &board.outline {
            nearest = nearest.min(core_distance(&hole.shape.core, &[a, b]));
        }
        let web = nearest - hole.shape.radius;
        if smallest.is_none_or(|(w, _)| web < w) {
            smallest = Some((web, hole));
        }
        if web < HOLE_TO_EDGE_MM - EPS {
            findings.push(finding(
                "hole_to_edge",
                "warning",
                hole.owner.clone(),
                format!(
                    "Hole {} ({:.2} mm) leaves {:.3} mm to the board edge, under {HOLE_TO_EDGE_MM} mm",
                    hole.owner, hole.diameter, web
                ),
                "Move the hole in, or ask JLCPCB whether the web survives routing",
                json!({ "web_mm": round3(web), "limit_mm": HOLE_TO_EDGE_MM, "at": pos(hole.at), "diameter_mm": round3(hole.diameter) }),
            ));
        }
    }
    Check {
        summary: json!({
            "check": "hole_to_edge",
            "status": "ran",
            "limit_mm": HOLE_TO_EDGE_MM,
            "limit_source": "Derived, not published: 'Dimension tolerance for routed board edges ±0.2 mm (regular precision)' plus 'Hole Position Tolerance ±0.075 mm'",
            "holes": board.holes.len(),
            "smallest_web_mm": smallest.map(|(w, _)| round3(w)),
            "smallest_web_hole": smallest.map(|(_, h)| json!({ "item": h.owner, "at": pos(h.at) })),
            "violations": findings.len(),
        }),
        findings,
    }
}

fn color_limit(color: Option<&str>) -> (f64, &'static str) {
    match color.map(str::to_ascii_lowercase).as_deref() {
        Some("black") | Some("white") => (MASK_BRIDGE_DARK_LIGHT_MM, "black or white"),
        Some("green") | Some("red") | Some("yellow") | Some("blue") | Some("purple") => {
            (MASK_BRIDGE_MM, "green, red, yellow, blue or purple")
        }
        _ => (
            MASK_BRIDGE_MM,
            "colour not set in the board's stackup; green assumed",
        ),
    }
}

pub(crate) fn check_mask_bridges(board: &Board, color_override: Option<&str>) -> Check {
    let mut groups: BTreeMap<(bool, String, String), (usize, f64, Value)> = BTreeMap::new();
    let mut pairs = 0usize;
    let mut sides = Vec::new();
    for front in [true, false] {
        let color = color_override.or(if front {
            board.mask_colors.0.as_deref()
        } else {
            board.mask_colors.1.as_deref()
        });
        let (limit, applies) = color_limit(color);
        sides.push(json!({
            "side": if front { "front" } else { "back" },
            "color": color,
            "limit_mm": limit,
            "limit_applies_to": applies,
        }));
        let mut pads: Vec<(&MaskPad, BBox)> = board
            .mask_pads
            .iter()
            .filter(|p| p.front == front)
            .map(|p| {
                let b = p.shape.bbox();
                let e = p.expansion.max(0.0);
                (p, (b.0 - e, b.1 - e, b.2 + e, b.3 + e))
            })
            .collect();
        pads.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
        for (k, &(a, ba)) in pads.iter().enumerate() {
            for &(b, bb) in &pads[k + 1..] {
                if bb.0 - ba.2 > limit + 0.01 {
                    break;
                }
                if bb.1 - ba.3 > limit + 0.01 || ba.1 - bb.3 > limit + 0.01 {
                    continue;
                }
                let copper = gap(&a.shape, &b.shape);
                if copper <= EPS {
                    // Copper that touches or overlaps is one opening by design.
                    continue;
                }
                pairs += 1;
                let bridge = copper - a.expansion - b.expansion;
                if bridge >= limit - EPS {
                    continue;
                }
                let (first, second) = if (a.owner.as_str(), a.number.as_str())
                    <= (b.owner.as_str(), b.number.as_str())
                {
                    (a, b)
                } else {
                    (b, a)
                };
                let key = (front, first.owner.clone(), second.owner.clone());
                let detail = json!({
                    "pads": [format!("{}:{}", first.owner, first.number), format!("{}:{}", second.owner, second.number)],
                    "at": [pos(first.at), pos(second.at)],
                    "copper_gap_mm": round3(copper),
                    "expansion_mm": [round3(first.expansion), round3(second.expansion)],
                    "bridge_mm": round3(bridge),
                    "same_net": first.net.is_some() && first.net == second.net,
                    "limit_mm": limit,
                });
                let entry = groups.entry(key).or_insert((0, f64::INFINITY, Value::Null));
                entry.0 += 1;
                if bridge < entry.1 {
                    entry.1 = bridge;
                    entry.2 = detail;
                }
            }
        }
    }
    let mut findings = Vec::new();
    for ((front, a, b), (count, bridge, detail)) in groups {
        let limit = detail["limit_mm"].as_f64().unwrap_or(MASK_BRIDGE_MM);
        let component = if a == b {
            a.clone()
        } else {
            format!("{a}, {b}")
        };
        let issue = if bridge <= EPS {
            format!(
                "{count} pad pair(s) of {component} on the {} have no solder mask between their openings (expansion closes the {:.3} mm copper gap)",
                if front { "front" } else { "back" },
                detail["copper_gap_mm"].as_f64().unwrap_or(0.0)
            )
        } else {
            format!(
                "{count} pad pair(s) of {component} on the {} leave a solder mask bridge as narrow as {bridge:.3} mm, under JLCPCB's {limit} mm; the bridge will likely be removed",
                if front { "front" } else { "back" }
            )
        };
        findings.push(finding(
            "solder_mask_bridge",
            "warning",
            component,
            issue,
            "Reduce the solder mask expansion (JLCPCB asks for 1:1 openings), choose a colour with a smaller bridge limit, or accept shared openings",
            detail,
        ));
    }
    Check {
        summary: json!({
            "check": "solder_mask_bridge",
            "status": "ran",
            "limit_source": "'Soldermask bridge' (1 oz): 0.10 mm for green, red, yellow, blue, purple; 0.13 mm for black, white",
            "board_expansion_mm": board.board_expansion,
            "board_mask_min_width_mm": board.mask_min_width,
            "sides": sides,
            "pads": board.mask_pads.len(),
            "pairs_measured": pairs,
            "pads_not_measured": board.unmeasured_pads.len(),
            "pads_not_measured_examples": board.unmeasured_pads.iter().take(10).collect::<Vec<_>>(),
            "violations": findings.len(),
        }),
        findings,
    }
}

pub(crate) fn check_silkscreen(board: &Board) -> Check {
    let mut thin: BTreeMap<String, (usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for line in &board.silk_lines {
        if line.width < SILK_LINE_MM - EPS {
            let entry = thin.entry(format!("{:.3}", line.width)).or_default();
            entry.0 += 1;
            *entry.1.entry(line.owner.clone()).or_default() += 1;
        }
    }
    let mut thin_text: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    let mut low_text: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    for text in &board.silk_texts {
        let label = format!("{} '{}'", text.owner, text.text);
        if let Some(t) = text.thickness.filter(|t| *t < SILK_LINE_MM - EPS) {
            let entry = thin_text.entry(format!("{t:.3}")).or_default();
            entry.0 += 1;
            if entry.1.len() < 10 {
                entry.1.push(label.clone());
            }
        }
        if text.height < SILK_TEXT_HEIGHT_MM - EPS {
            let entry = low_text.entry(format!("{:.3}", text.height)).or_default();
            entry.0 += 1;
            if entry.1.len() < 10 {
                entry.1.push(label);
            }
        }
    }
    let mut findings = Vec::new();
    for (width, (count, owners)) in &thin {
        findings.push(finding(
            "silkscreen_line_width",
            "warning",
            owners.keys().take(10).cloned().collect::<Vec<_>>().join(", "),
            format!("{count} silkscreen line(s) are {width} mm wide, under JLCPCB's {SILK_LINE_MM} mm"),
            "Widen the lines, or expect them printed thinner or broken",
            json!({ "width_mm": width.parse::<f64>().unwrap_or(0.0), "count": count, "owners": owners.len(), "limit_mm": SILK_LINE_MM }),
        ));
    }
    for (thickness, (count, examples)) in &thin_text {
        findings.push(finding(
            "silkscreen_text_thickness",
            "warning",
            examples.join(", "),
            format!("{count} silkscreen text(s) have a {thickness} mm stroke, under JLCPCB's {SILK_LINE_MM} mm line width"),
            "Thicken the text stroke",
            json!({ "thickness_mm": thickness.parse::<f64>().unwrap_or(0.0), "count": count, "limit_mm": SILK_LINE_MM }),
        ));
    }
    for (height, (count, examples)) in &low_text {
        findings.push(finding(
            "silkscreen_text_height",
            "warning",
            examples.join(", "),
            format!("{count} silkscreen text(s) are {height} mm high, under JLCPCB's {SILK_TEXT_HEIGHT_MM} mm"),
            "Make the text taller",
            json!({ "height_mm": height.parse::<f64>().unwrap_or(0.0), "count": count, "limit_mm": SILK_TEXT_HEIGHT_MM }),
        ));
    }
    let widths: BTreeMap<String, usize> =
        board.silk_lines.iter().fold(BTreeMap::new(), |mut m, l| {
            *m.entry(format!("{:.3}", l.width)).or_default() += 1;
            m
        });
    Check {
        summary: json!({
            "check": "silkscreen",
            "status": "ran",
            "limit_mm": SILK_LINE_MM,
            "text_height_limit_mm": SILK_TEXT_HEIGHT_MM,
            "limit_source": "Silkscreen 'Minimum Line Width' 0.15 mm; 'Minimum text height' 1.0 mm (40 mil)",
            "lines": board.silk_lines.len(),
            "line_widths_mm": widths,
            "texts": board.silk_texts.len(),
            "violations": findings.len(),
        }),
        findings,
    }
}

/// Run every check of the profile on a parsed saved board. `Err` names why
/// the profile does not apply to this board.
pub(crate) fn run(tree: &SexpNode, mask_color: Option<&str>) -> Result<Value, String> {
    let board = read_board(tree);
    if board.copper_layers != 2 {
        return Err(format!(
            "the {PROFILE_ID} profile holds JLCPCB's 2-layer limits, and this board has {} copper layers",
            board.copper_layers
        ));
    }
    let (overlap, spacing) = check_holes(&board);
    let checks = [
        overlap,
        spacing,
        check_hole_to_edge(&board),
        check_mask_bridges(&board, mask_color),
        check_silkscreen(&board),
    ];
    let complete = checks.iter().all(|c| c.summary["status"] == "ran");
    let findings: Vec<Value> = checks.iter().flat_map(|c| c.findings.clone()).collect();
    Ok(json!({
        "id": PROFILE_ID,
        "source": { "page": CAPABILITIES_URL, "read": CAPABILITIES_READ, "board": "2-layer, 1 oz copper" },
        "complete": complete,
        "checks": checks.iter().map(|c| c.summary.clone()).collect::<Vec<_>>(),
        "violation_count": findings.len(),
        "findings": findings,
    }))
}

#[cfg(test)]
#[path = "fab_profile_jlcpcb_tests.rs"]
mod tests;
