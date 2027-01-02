//! The profiles of `audit_manufacturing`, the built-in `jlcpcb_2layer` and a
//! caller's own: checks of the saved board against a fab house's limits that
//! KiCad's DRC does not make, or makes only with project rules a board may not
//! carry. The limits are a [`CapabilityProfile`]'s.
//!
//! The checks read geometry from the saved file only. Whatever a check meets
//! and cannot measure it lists in `not_measured`, and its status is then
//! `partial` (or `unavailable` when nothing was left to measure), never `ran`.
//! A limit no check compared is an [`Unchecked`] of the profile.

use crate::fab::capability::{BoardKind, CapabilityProfile, Limit, LimitRow, MaskColor};
use crate::tools::dru_rules;
use copperpour_sexp::geometry::{point_segment_distance, rotate_about, segment_distance};
use copperpour_sexp::parser::SexpNode;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const PROFILE_ID: &str = "jlcpcb_2layer";

/// 1 oz copper, as KiCad's default stackup has it
/// (`BOARD_STACKUP_ITEM::GetCopperDefaultThickness`).
const MM_PER_OZ: f64 = 0.035;

/// Measurements within this of a limit pass. KiCad places a turned pad's
/// corners on its 1 nm grid, so a gap drawn at a limit can measure a few
/// nanometres under it on a footprint that is not square to the axes.
const EPS: f64 = 1e-5;
/// A Bézier edge is measured as chords this close to it, inside [`EPS`].
/// Arcs and circles are measured exactly.
const BEZIER_ERROR_MM: f64 = 5e-6;
/// KiCad's text size where a file gives none.
const DEFAULT_TEXT_MM: f64 = 1.27;

type Pt = (f64, f64);
/// `(min_x, min_y, max_x, max_y)`.
type BBox = (f64, f64, f64, f64);

/// A core and a radius round it: a point (circle), a segment (oval or slot),
/// or a polygon (rectangle, rounded rectangle less its radius).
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

fn bbox_of(shapes: &[Shape]) -> BBox {
    shapes
        .iter()
        .map(Shape::bbox)
        .fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |acc: BBox, b| {
            (
                acc.0.min(b.0),
                acc.1.min(b.1),
                acc.2.max(b.2),
                acc.3.max(b.3),
            )
        })
}

/// Even-odd, so a core whose corners coincide (a round "rounded rectangle")
/// holds no point.
fn inside_polygon(p: Pt, polygon: &[Pt]) -> bool {
    let mut inside = false;
    for i in 0..polygon.len() {
        let (a, b) = (polygon[i], polygon[(i + 1) % polygon.len()]);
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) {
            inside = !inside;
        }
    }
    inside
}

fn sides(core: &[Pt]) -> Vec<(Pt, Pt)> {
    match core.len() {
        0 => Vec::new(),
        1 => vec![(core[0], core[0])],
        2 => vec![(core[0], core[1])],
        n => (0..n).map(|i| (core[i], core[(i + 1) % n])).collect(),
    }
}

/// Distance between two cores; 0 when they overlap.
fn core_distance(a: &[Pt], b: &[Pt]) -> f64 {
    if a.iter().any(|&p| inside_polygon(p, b)) || b.iter().any(|&p| inside_polygon(p, a)) {
        return 0.0;
    }
    let mut best = f64::INFINITY;
    for &(p, q) in &sides(a) {
        for &(r, s) in &sides(b) {
            best = best.min(segment_distance(p, q, r, s));
        }
    }
    best
}

/// The gap between two shapes' outlines: negative when they overlap by
/// that much (exact for circles and capsules, at most 0 otherwise).
pub(crate) fn gap(a: &Shape, b: &Shape) -> f64 {
    core_distance(&a.core, &b.core) - a.radius - b.radius
}

/// [`gap`] between two unions of shapes.
pub(crate) fn union_gap(a: &[Shape], b: &[Shape]) -> f64 {
    a.iter()
        .flat_map(|x| b.iter().map(move |y| gap(x, y)))
        .fold(f64::INFINITY, f64::min)
}

/// One piece of the board's edge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Edge {
    Line(Pt, Pt),
    /// `sweep` radians on from angle `from`, either way.
    Arc {
        center: Pt,
        radius: f64,
        from: f64,
        sweep: f64,
    },
}

impl Edge {
    /// The arc through three points, or the straight run when they are in
    /// line.
    fn arc(start: Pt, mid: Pt, end: Pt) -> Self {
        let d = 2.0
            * (start.0 * (mid.1 - end.1) + mid.0 * (end.1 - start.1) + end.0 * (start.1 - mid.1));
        if d.abs() < 1e-12 {
            return Edge::Line(start, end);
        }
        let sq = |p: Pt| p.0 * p.0 + p.1 * p.1;
        let center = (
            (sq(start) * (mid.1 - end.1)
                + sq(mid) * (end.1 - start.1)
                + sq(end) * (start.1 - mid.1))
                / d,
            (sq(start) * (end.0 - mid.0)
                + sq(mid) * (start.0 - end.0)
                + sq(end) * (mid.0 - start.0))
                / d,
        );
        let angle = |p: Pt| (p.1 - center.1).atan2(p.0 - center.0);
        let turn = |a: f64| a.rem_euclid(std::f64::consts::TAU);
        let (from, through, to) = (angle(start), angle(mid), angle(end));
        // From start to end, in whichever sense passes mid.
        let sweep = if turn(through - from) <= turn(to - from) {
            turn(to - from)
        } else {
            -turn(from - to)
        };
        Edge::Arc {
            center,
            radius: (start.0 - center.0).hypot(start.1 - center.1),
            from,
            sweep,
        }
    }

    /// Distance from the segment `a`-`b` (a point when they are equal).
    fn distance(&self, a: Pt, b: Pt) -> f64 {
        let (center, radius, from, sweep) = match *self {
            Edge::Line(p, q) => return segment_distance(a, b, p, q),
            Edge::Arc {
                center,
                radius,
                from,
                sweep,
            } => (center, radius, from, sweep),
        };
        let on_arc = |p: Pt| {
            let angle = (p.1 - center.1).atan2(p.0 - center.0);
            let along = (angle - from) * sweep.signum();
            along.rem_euclid(std::f64::consts::TAU) <= sweep.abs()
        };
        let end = |angle: f64| {
            (
                center.0 + radius * angle.cos(),
                center.1 + radius * angle.sin(),
            )
        };
        // The nearest pair has an end of the arc, or a point of the segment
        // on a radius through the arc: an end of the segment, its nearest
        // point to the centre, or where it crosses the circle.
        let mut best = point_segment_distance(end(from), a, b).min(point_segment_distance(
            end(from + sweep),
            a,
            b,
        ));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx * dx + dy * dy;
        let at = |t: f64| (a.0 + t * dx, a.1 + t * dy);
        let mut candidates = vec![a, b];
        if length > 0.0 {
            let middle = ((center.0 - a.0) * dx + (center.1 - a.1) * dy) / length;
            candidates.push(at(middle.clamp(0.0, 1.0)));
            let foot = at(middle);
            let off = (foot.0 - center.0).hypot(foot.1 - center.1);
            if off < radius {
                let half = ((radius * radius - off * off) / length).sqrt();
                candidates.extend(
                    [middle - half, middle + half]
                        .into_iter()
                        .filter(|t| (0.0..=1.0).contains(t))
                        .map(at),
                );
            }
        }
        for p in candidates {
            let out = (p.0 - center.0).hypot(p.1 - center.1);
            if out == 0.0 || on_arc(p) {
                best = best.min((out - radius).abs());
            }
        }
        best
    }
}

fn bezier_edges(p: [Pt; 4]) -> Vec<Edge> {
    // A cubic's chord over 1/n of it is at most max|B''|/(8n²) away.
    let bend = |a: Pt, b: Pt, c: Pt| (a.0 - 2.0 * b.0 + c.0).hypot(a.1 - 2.0 * b.1 + c.1);
    let second = 6.0 * bend(p[0], p[1], p[2]).max(bend(p[1], p[2], p[3]));
    let n = ((second / (8.0 * BEZIER_ERROR_MM)).sqrt().ceil() as usize).clamp(1, 16384);
    let at = |k: usize| {
        let t = k as f64 / n as f64;
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        (0..4).fold((0.0, 0.0), |acc, i| {
            (acc.0 + w[i] * p[i].0, acc.1 + w[i] * p[i].1)
        })
    };
    (0..n).map(|k| Edge::Line(at(k), at(k + 1))).collect()
}

// ─── Reading the board ────────────────────────────────────────────────────────

fn layer_names(node: &SexpNode) -> Vec<&str> {
    let mut out: Vec<&str> = node.find_str("layer").into_iter().collect();
    if let Some(list) = node.find("layers") {
        let names = list.children().unwrap_or_default().iter().skip(1);
        out.extend(names.filter_map(SexpNode::as_str));
    }
    out
}

fn on_silk(layers: &[&str]) -> bool {
    layers.iter().any(|l| matches!(*l, "F.SilkS" | "B.SilkS"))
}

/// Which outer sides `layers` names, as `F.<kind>`, `B.<kind>` or a wildcard.
fn outer_sides(layers: &[&str], kind: &str) -> (bool, bool) {
    let on = |side: &str| {
        layers
            .iter()
            .any(|l| l.strip_suffix(kind).is_some_and(|s| s == side))
    };
    let both = on("*.") || on("F&B.");
    (both || on("F."), both || on("B."))
}

fn stroke_width(node: &SexpNode) -> Option<f64> {
    node.find("stroke")
        .and_then(|stroke| stroke.find_f64("width"))
        .or_else(|| node.find_f64("width"))
}

/// A graphic's fill: `yes` or a hatch, `solid` before KiCad 9, or
/// `(fill (type solid))`; `None` for an outline.
fn fill(node: &SexpNode) -> Option<&str> {
    let fill = node.find("fill")?;
    fill.get(1)
        .and_then(SexpNode::as_str)
        .or_else(|| fill.find_str("type"))
        .filter(|f| !matches!(*f, "no" | "none" | "false"))
}

/// What a check met and could not measure: how many of each, and examples.
#[derive(Debug, Clone, Default)]
pub(crate) struct NotMeasured(pub(crate) BTreeMap<&'static str, (usize, Vec<String>)>);

impl NotMeasured {
    fn add(&mut self, what: &'static str, example: impl Into<String>) {
        let entry = self.0.entry(what).or_default();
        entry.0 += 1;
        let example = example.into();
        if entry.1.len() < 10 && !example.is_empty() && !entry.1.contains(&example) {
            entry.1.push(example);
        }
    }

    /// `ran` only when everything was measured.
    fn status(&self, measured: usize) -> &'static str {
        match (self.0.is_empty(), measured) {
            (true, _) => "ran",
            (false, 0) => "unavailable",
            (false, _) => "partial",
        }
    }

    fn to_json(&self) -> Value {
        self.0
            .iter()
            .map(|(what, (count, examples))| {
                json!({ "what": what, "count": count, "examples": examples })
            })
            .collect()
    }
}

/// One drilled hole.
#[derive(Debug, Clone)]
pub(crate) struct Hole {
    pub(crate) owner: String,
    pub(crate) plated: bool,
    pub(crate) via: bool,
    /// Meant to be cut by the board's edge.
    pub(crate) castellated: bool,
    pub(crate) at: Pt,
    pub(crate) shape: Shape,
    pub(crate) diameter: f64,
}

/// One solder mask opening on one outer side: a pad's, a mask-only
/// aperture's, a non-plated hole's or an untented via's.
#[derive(Debug, Clone)]
pub(crate) struct MaskOpening {
    pub(crate) owner: String,
    pub(crate) number: String,
    pub(crate) net: Option<String>,
    /// The pad's anchor, as KiCad reports a pad's position.
    pub(crate) at: Pt,
    pub(crate) front: bool,
    /// A non-plated hole's: there is no copper in it to solder.
    pub(crate) bare_hole: bool,
    /// The pad as drawn.
    pub(crate) land: Vec<Shape>,
    /// The pad as KiCad plots it on the mask layer.
    pub(crate) opening: Vec<Shape>,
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
    /// The pen it is drawn with; `None` for an outline font.
    pub(crate) thickness: Option<f64>,
}

#[derive(Debug, Default)]
pub(crate) struct Board {
    pub(crate) copper_layers: usize,
    pub(crate) holes: Vec<Hole>,
    pub(crate) openings: Vec<MaskOpening>,
    pub(crate) outline: Vec<Edge>,
    pub(crate) silk_lines: Vec<SilkLine>,
    pub(crate) silk_texts: Vec<SilkText>,
    pub(crate) board_expansion: f64,
    /// Saved before KiCad 9, where a pad's or footprint's own mask margin of 0
    /// means it has none.
    pub(crate) zero_margin_inherits: bool,
    pub(crate) mask_min_width: f64,
    pub(crate) mask_colors: (Option<String>, Option<String>),
    /// Whether vias are tented front and back unless they say otherwise.
    pub(crate) tented: (bool, bool),
    pub(crate) holes_not_measured: NotMeasured,
    pub(crate) outline_not_measured: NotMeasured,
    pub(crate) mask_not_measured: NotMeasured,
    pub(crate) silk_not_measured: NotMeasured,
}

/// A pad's outline before its angle and position: a union of shapes in its
/// own frame, drawn `expansion` larger all round as KiCad 10 plots it on a
/// mask layer. `None` for a shape this profile does not measure; empty when a
/// negative expansion leaves nothing.
fn local_pad(pad: &SexpNode, expansion: f64) -> Option<Vec<Shape>> {
    let (w, h) = pad.find("size")?.finite_pair()?;
    // KiCad grows a pad by an offset of its outline, but shrinks it by
    // drawing a smaller one: same corner ratio when chamfered, a smaller
    // corner radius when only rounded.
    let (grow, shrink) = (expansion.max(0.0), expansion.min(0.0));
    let (full_w, full_h) = (w, h);
    let (w, h) = (w + 2.0 * shrink, h + 2.0 * shrink);
    let min = w.min(h);
    if min <= 0.0 {
        return (full_w > 0.0 && full_h > 0.0).then(Vec::new);
    }
    let rect = |hw: f64, hh: f64| vec![(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
    let one = |core: Vec<Pt>, radius: f64| {
        Some(vec![Shape {
            core,
            radius: radius + grow,
        }])
    };
    match pad.get(3)?.as_str()? {
        "circle" => one(vec![(0.0, 0.0)], w / 2.0),
        "oval" => {
            let (dx, dy) = ((w - min) / 2.0, (h - min) / 2.0);
            one(vec![(-dx, -dy), (dx, dy)], min / 2.0)
        }
        "rect" => one(rect(w / 2.0, h / 2.0), 0.0),
        "trapezoid" => {
            // The file gives the height's delta first; a positive second
            // value makes the bottom side the longer one.
            let (dx, dy) = match pad.find("rect_delta") {
                Some(delta) => delta.finite_pair()?,
                None => (0.0, 0.0),
            };
            let (hw, hh) = (full_w / 2.0, full_h / 2.0);
            let corners = [
                (-hw + dy / 2.0, -hh - dx / 2.0),
                (hw - dy / 2.0, -hh + dx / 2.0),
                (hw + dy / 2.0, hh - dx / 2.0),
                (-hw - dy / 2.0, hh + dx / 2.0),
            ];
            one(inset(&corners, -shrink)?, 0.0)
        }
        "roundrect" => {
            let ratio = match pad.find("roundrect_rratio") {
                Some(node) => node.get_f64(1).filter(|r| r.is_finite())?.clamp(0.0, 0.5),
                None => 0.25,
            };
            let cut = pad.find_f64("chamfer_ratio").unwrap_or(0.0).clamp(0.0, 0.5);
            let named: Vec<&str> = pad
                .find("chamfer")
                .and_then(SexpNode::children)
                .unwrap_or_default()
                .iter()
                .skip(1)
                .filter_map(SexpNode::as_str)
                .collect();
            if cut == 0.0 || named.is_empty() {
                let r = (ratio * full_w.min(full_h) + shrink).max(0.0);
                return one(rect(w / 2.0 - r, h / 2.0 - r), r);
            }
            chamfered(w, h, ratio * min, cut * min, &named, grow)
        }
        _ => None,
    }
}

/// A rectangle with the corners in `named` cut off at 45 degrees and the
/// others rounded: the polygon through the ends of every corner, and a disc in
/// each rounded one. `None` when a disc would stand out of a cut.
fn chamfered(w: f64, h: f64, r: f64, cut: f64, named: &[&str], grow: f64) -> Option<Vec<Shape>> {
    let (hw, hh) = (w / 2.0, h / 2.0);
    // Clockwise as drawn (y down), each with whether it is reached along x.
    let corners = [
        ("top_left", -1.0, -1.0, false),
        ("top_right", 1.0, -1.0, true),
        ("bottom_right", 1.0, 1.0, false),
        ("bottom_left", -1.0, 1.0, true),
    ];
    let mut polygon = Vec::new();
    let mut discs = Vec::new();
    let mut cuts = Vec::new();
    for (name, sx, sy, along_x) in corners {
        let is_cut = named.contains(&name);
        let d = if is_cut { cut } else { r };
        let on_x = (sx * (hw - d), sy * hh);
        let on_y = (sx * hw, sy * (hh - d));
        polygon.extend(if along_x { [on_x, on_y] } else { [on_y, on_x] });
        if is_cut {
            cuts.push((on_x, on_y));
        } else if r > 0.0 {
            discs.push((sx * (hw - r), sy * (hh - r)));
        }
    }
    let crossed = |&c: &Pt| {
        cuts.iter()
            .any(|&(a, b)| point_segment_distance(c, a, b) < r - EPS)
    };
    if discs.iter().any(crossed) {
        return None;
    }
    let mut shapes = vec![Shape {
        core: polygon,
        radius: grow,
    }];
    shapes.extend(discs.into_iter().map(|c| Shape {
        core: vec![c],
        radius: r + grow,
    }));
    Some(shapes)
}

/// A convex polygon with every side moved in by `by`; `None` when a side
/// disappears.
fn inset(corners: &[Pt; 4], by: f64) -> Option<Vec<Pt>> {
    if by == 0.0 {
        return Some(corners.to_vec());
    }
    let moved: Vec<(Pt, Pt)> = sides(corners)
        .into_iter()
        .map(|(a, b)| {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let length = dx.hypot(dy);
            // The corners run clockwise as drawn, so inwards is to the left
            // of (dx, dy) with y down: (-dy, dx).
            let n = (-dy / length * by, dx / length * by);
            ((a.0 + n.0, a.1 + n.1), (dx, dy))
        })
        .collect();
    let mut out = Vec::new();
    for i in 0..4 {
        let ((p, d), (q, e)) = (moved[(i + 3) % 4], moved[i]);
        let det = d.0 * e.1 - d.1 * e.0;
        let t = ((q.0 - p.0) * e.1 - (q.1 - p.1) * e.0) / det;
        out.push((p.0 + t * d.0, p.1 + t * d.1));
    }
    let kept = (0..4).all(|i| {
        let (a, b, (_, d)) = (out[i], out[(i + 1) % 4], moved[i]);
        (b.0 - a.0) * d.0 + (b.1 - a.1) * d.1 > 0.0
    });
    kept.then_some(out)
}

/// A pad's shapes on the board: `expansion` larger than drawn, moved by its
/// drill offset, and turned by its angle, which the file already gives with
/// the footprint's included.
fn pad_shapes(pad: &SexpNode, center: Pt, angle: f64, expansion: f64) -> Option<Vec<Shape>> {
    let (ox, oy) = match pad.find("drill").and_then(|drill| drill.find("offset")) {
        Some(offset) => offset.finite_pair()?,
        None => (0.0, 0.0),
    };
    let mut shapes = local_pad(pad, expansion)?;
    for shape in &mut shapes {
        for p in &mut shape.core {
            *p = rotate_about(p.0 + ox, p.1 + oy, center.0, center.1, angle);
        }
    }
    Some(shapes)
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
    let h = if oval {
        *values.get(1).unwrap_or(&w)
    } else {
        w
    };
    let min = w.min(h);
    if !(min > 0.0 && w.is_finite() && h.is_finite()) {
        return None;
    }
    let (dx, dy) = ((w - min) / 2.0, (h - min) / 2.0);
    let core = if (dx, dy) == (0.0, 0.0) {
        vec![center]
    } else {
        [(-dx, -dy), (dx, dy)]
            .map(|p| rotate_about(p.0, p.1, center.0, center.1, angle))
            .to_vec()
    };
    let radius = min / 2.0;
    Some((Shape { core, radius }, min))
}

/// One Edge.Cuts graphic as edges; `place` puts a footprint's local
/// coordinates on the board. `None` for a graphic that does not read.
fn outline_edges(node: &SexpNode, place: &dyn Fn(Pt) -> Pt) -> Option<Vec<Edge>> {
    let head = node.head()?;
    let kind = head
        .strip_prefix("gr_")
        .or_else(|| head.strip_prefix("fp_"))?;
    let local = |node: &SexpNode, key: &str| node.find(key).and_then(SexpNode::finite_pair);
    let at = |node: &SexpNode, key: &str| local(node, key).map(place);
    let arc = |node: &SexpNode| {
        Some((
            at(node, "start")?,
            Edge::arc(at(node, "start")?, at(node, "mid")?, at(node, "end")?),
            at(node, "end")?,
        ))
    };
    Some(match kind {
        "line" => vec![Edge::Line(at(node, "start")?, at(node, "end")?)],
        "arc" => vec![arc(node)?.1],
        "circle" => {
            let (center, end) = (at(node, "center")?, at(node, "end")?);
            vec![Edge::Arc {
                center,
                radius: (end.0 - center.0).hypot(end.1 - center.1),
                from: 0.0,
                sweep: std::f64::consts::TAU,
            }]
        }
        "rect" => {
            let (s, e) = (local(node, "start")?, local(node, "end")?);
            let (x0, x1) = (s.0.min(e.0), s.0.max(e.0));
            let (y0, y1) = (s.1.min(e.1), s.1.max(e.1));
            let r = node
                .find_f64("radius")
                .unwrap_or(0.0)
                .clamp(0.0, (x1 - x0).min(y1 - y0) / 2.0);
            let mut out = Vec::new();
            let mut last: Option<Pt> = None;
            let mut first = None;
            // Each corner's centre, and the signs that point out of it.
            for (cx, cy, sx, sy, along_x) in [
                (x0 + r, y0 + r, -1.0, -1.0, false),
                (x1 - r, y0 + r, 1.0, -1.0, true),
                (x1 - r, y1 - r, 1.0, 1.0, false),
                (x0 + r, y1 - r, -1.0, 1.0, true),
            ] {
                let (on_x, on_y) = (place((cx, cy + sy * r)), place((cx + sx * r, cy)));
                let (a, b) = if along_x { (on_x, on_y) } else { (on_y, on_x) };
                if let Some(last) = last {
                    out.push(Edge::Line(last, a));
                }
                if r > 0.0 {
                    let k = r * std::f64::consts::FRAC_1_SQRT_2;
                    out.push(Edge::arc(a, place((cx + sx * k, cy + sy * k)), b));
                }
                first.get_or_insert(a);
                last = Some(b);
            }
            out.push(Edge::Line(last?, first?));
            out
        }
        "poly" => {
            let mut out = Vec::new();
            let mut last: Option<Pt> = None;
            let mut first = None;
            for child in node.find("pts")?.children()?.iter().skip(1) {
                let (start, edge, end) = match child.head()? {
                    "xy" => {
                        let p = place(child.finite_pair()?);
                        (p, None, p)
                    }
                    "arc" => arc(child).map(|(s, edge, e)| (s, Some(edge), e))?,
                    _ => return None,
                };
                if let Some(last) = last {
                    out.push(Edge::Line(last, start));
                }
                out.extend(edge);
                first.get_or_insert(start);
                last = Some(end);
            }
            out.push(Edge::Line(last?, first?));
            out
        }
        "curve" => {
            let points: Option<Vec<Pt>> = node
                .find("pts")?
                .children()?
                .iter()
                .skip(1)
                .map(|child| child.finite_pair().map(place))
                .collect();
            bezier_edges(points?.try_into().ok()?)
        }
        _ => return None,
    })
}

fn hidden(node: &SexpNode) -> bool {
    let flagged = |n: &SexpNode| {
        n.children().unwrap_or_default().iter().any(|c| {
            c.as_str() == Some("hide")
                || c.head() == Some("hide")
                    && !matches!(c.get(1).and_then(SexpNode::as_str), Some("no" | "false"))
        })
    };
    flagged(node) || node.find("effects").is_some_and(flagged)
}

/// The text a node draws, with the pen KiCad draws it with; `None` when it
/// draws nothing.
fn silk_text(node: &SexpNode, owner: &str) -> Option<SilkText> {
    let value = match node.head()? {
        "property" | "fp_text" => node.get(2),
        _ => node.get(1),
    };
    let text = value.and_then(SexpNode::as_str).unwrap_or_default();
    if hidden(node) || text.trim().is_empty() {
        return None;
    }
    let font = node.find("effects").and_then(|e| e.find("font"));
    let size = font.and_then(|f| f.find("size"));
    let height = size
        .and_then(|s| s.get_f64(1))
        .unwrap_or(DEFAULT_TEXT_MM)
        .abs();
    let width = size.and_then(|s| s.get_f64(2)).unwrap_or(height).abs();
    let bold = font.is_some_and(|f| {
        f.children().unwrap_or_default().iter().any(|c| {
            c.as_str() == Some("bold")
                || c.head() == Some("bold")
                    && c.get(1).and_then(SexpNode::as_str).unwrap_or("yes") == "yes"
        })
    });
    // `GetEffectiveTextPenWidth`: a thickness of its own, else a part of the
    // width, and never more than a quarter of the smaller size.
    let pen = font
        .and_then(|f| f.find_f64("thickness"))
        .filter(|t| *t > 1e-6)
        .unwrap_or(if bold { width / 5.0 } else { width / 8.0 })
        .min(width.min(height) * 0.25);
    let outline_font = font
        .and_then(|f| f.find_str("face"))
        .is_some_and(|face| !face.is_empty() && face != "KiCad Font");
    Some(SilkText {
        owner: owner.to_string(),
        text: text.to_string(),
        height,
        thickness: (!outline_font).then_some(pen),
    })
}

/// A graphic or text on a silkscreen layer.
fn read_silk(node: &SexpNode, owner: &str, board: &mut Board) {
    let head = node.head().unwrap_or_default();
    let line = |width: f64| SilkLine {
        owner: owner.to_string(),
        width,
    };
    match head {
        "property" | "fp_text" | "gr_text" => board.silk_texts.extend(silk_text(node, owner)),
        "fp_text_box" | "gr_text_box" => {
            board.silk_texts.extend(silk_text(node, owner));
            // Drawn unless the file says otherwise, and only with a width.
            if node.find_str("border") != Some("no") {
                board
                    .silk_lines
                    .extend(stroke_width(node).filter(|w| *w > 0.0).map(line));
            }
        }
        _ if head.starts_with("gr_") || head.starts_with("fp_") => {
            match (fill(node), stroke_width(node).filter(|w| *w > 0.0)) {
                // Solid: its stroke is part of the area, not a line.
                (Some("yes" | "solid" | "true"), _) => {}
                (_, Some(width)) => board.silk_lines.push(line(width)),
                // KiCad draws a hatch at the outline's width, so not at all.
                (Some(_), None) => {}
                // Drawn at the project's default width.
                (None, None) => board
                    .silk_not_measured
                    .add("lines without a width of their own", owner),
            }
        }
        _ => board.silk_not_measured.add(
            "dimensions, tables, barcodes, images and zones on silkscreen",
            owner,
        ),
    }
}

/// What a `(tenting …)` says of each side: `(front yes) (back no)` from
/// KiCad 10, or the bare names of the tented sides before it.
fn tenting(node: &SexpNode) -> (Option<bool>, Option<bool>) {
    let side = |name: &str| {
        let bare = |c: &SexpNode| c.as_str() == Some(name);
        match node.find_str(name) {
            Some("yes") => Some(true),
            Some("no") => Some(false),
            Some(_) => None,
            None => node
                .children()
                .unwrap_or_default()
                .iter()
                .any(bare)
                .then_some(true),
        }
    };
    (side("front"), side("back"))
}

fn read_setup(setup: &SexpNode, board: &mut Board) {
    board.board_expansion = setup.find_f64("pad_to_mask_clearance").unwrap_or(0.0);
    board.mask_min_width = setup.find_f64("solder_mask_min_width").unwrap_or(0.0);
    board.tented = match setup.find("tenting") {
        Some(node) => {
            let (front, back) = tenting(node);
            (front.unwrap_or(false), back.unwrap_or(false))
        }
        // Before KiCad 9 the plot settings said it, for both sides.
        None => {
            let open = setup
                .find("pcbplotparams")
                .and_then(|p| p.find_str("viasonmask"))
                .is_some_and(|v| matches!(v, "yes" | "true"));
            (!open, !open)
        }
    };
    let stackup = setup.find("stackup");
    for layer in stackup.map(|s| s.find_all("layer")).unwrap_or_default() {
        let color = layer
            .find_str("color")
            .filter(|c| !c.eq_ignore_ascii_case("not specified"))
            .map(str::to_string);
        match layer.get(1).and_then(SexpNode::as_str) {
            Some("F.Mask") => board.mask_colors.0 = color,
            Some("B.Mask") => board.mask_colors.1 = color,
            _ => {}
        }
    }
}

/// Whether a pad or via has a shape of its own on some layer.
fn layered(node: &SexpNode) -> bool {
    node.find("padstack")
        .and_then(|p| p.find_str("mode"))
        .is_some_and(|mode| mode != "normal")
}

fn net_of(node: &SexpNode) -> Option<String> {
    node.find("net")
        .and_then(copperpour_sexp::net::net_name)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

fn read_via(via: &SexpNode, board: &mut Board) {
    let Some(at) = via.find("at").and_then(SexpNode::finite_pair) else {
        board
            .holes_not_measured
            .add("vias without a position", "via");
        board
            .mask_not_measured
            .add("vias without a position", "via");
        return;
    };
    let label = format!("via at ({}, {})", round3(at.0), round3(at.1));
    let circle = |diameter: f64| Shape {
        core: vec![at],
        radius: diameter / 2.0,
    };
    match via.find_f64("drill").filter(|d| *d > 0.0) {
        Some(drill) => board.holes.push(Hole {
            owner: "via".to_string(),
            plated: true,
            via: true,
            castellated: false,
            at,
            shape: circle(drill),
            diameter: drill,
        }),
        // KiCad drills it at the via size of its net class.
        None => board
            .holes_not_measured
            .add("vias drilled at their net class's size", &label),
    }
    let own = via.find("tenting").map(tenting).unwrap_or_default();
    for (front, tented) in [
        (true, own.0.unwrap_or(board.tented.0)),
        (false, own.1.unwrap_or(board.tented.1)),
    ] {
        if tented {
            continue;
        }
        let size = via.find_f64("size").filter(|d| *d > 0.0 && !layered(via));
        let Some(size) = size else {
            board.mask_not_measured.add(
                "untented vias whose size differs by layer or is not given",
                &label,
            );
            continue;
        };
        let open = size + 2.0 * board.board_expansion;
        if open > 0.0 {
            board.openings.push(MaskOpening {
                owner: "via".to_string(),
                number: String::new(),
                net: net_of(via),
                at,
                front,
                bare_hole: false,
                land: vec![circle(size)],
                opening: vec![circle(open)],
                expansion: board.board_expansion,
            });
        }
    }
}

/// KiCad reads a file with no layer table as its default 2-layer board.
fn copper_layers(tree: &SexpNode) -> usize {
    match tree.find("layers") {
        Some(_) => copperpour_sexp::layers::copper_layer_count(tree),
        None => 2,
    }
}

/// Read the geometry the profile measures from a parsed saved board.
pub(crate) fn read_board(tree: &SexpNode) -> Board {
    let mut board = Board {
        copper_layers: copper_layers(tree),
        tented: (true, true),
        zero_margin_inherits: tree
            .find_f64("version")
            .is_some_and(|version| version <= LAST_ZERO_INHERITS),
        ..Board::default()
    };
    if let Some(setup) = tree.find("setup") {
        read_setup(setup, &mut board);
    }
    for child in tree.children().unwrap_or_default() {
        let head = child.head().unwrap_or_default();
        match head {
            "via" => read_via(child, &mut board),
            "footprint" => read_footprint(child, &mut board),
            "module" => skip_footprint(
                "footprints in the format before KiCad 6",
                &copperpour_sexp::board::footprint_reference(child).unwrap_or_default(),
                &mut board,
            ),
            "segment" | "arc" | "zone" | "dimension" | "image" | "table" | "barcode" => {
                read_graphic(child, "board", &|p| p, &mut board);
            }
            _ if head.starts_with("gr_") => read_graphic(child, "board", &|p| p, &mut board),
            _ => {}
        }
    }
    board
}

/// A graphic of the board or of a footprint, on whichever measured layers it
/// names.
fn read_graphic(node: &SexpNode, owner: &str, place: &dyn Fn(Pt) -> Pt, board: &mut Board) {
    let layers = layer_names(node);
    let head = node.head().unwrap_or_default();
    if node.find("keepout").is_some() {
        return;
    }
    if layers.contains(&"Edge.Cuts")
        && (head.starts_with("gr_") || head.starts_with("fp_"))
        && !head.contains("_text")
    {
        match outline_edges(node, place) {
            Some(edges) => board.outline.extend(edges),
            None => board.outline_not_measured.add(
                "Edge.Cuts graphics that do not read",
                format!("{owner} {head}"),
            ),
        }
    }
    let (front, back) = outer_sides(&layers, "Mask");
    if (front || back) && !hidden(node) {
        board.mask_not_measured.add(
            "graphics, text, zones and tracks that open the solder mask",
            format!("{owner} {head}"),
        );
    }
    if on_silk(&layers) {
        read_silk(node, owner, board);
    }
}

fn skip_footprint(why: &'static str, reference: &str, board: &mut Board) {
    for part in [
        &mut board.holes_not_measured,
        &mut board.outline_not_measured,
        &mut board.mask_not_measured,
        &mut board.silk_not_measured,
    ] {
        part.add(why, reference);
    }
}

/// The last file version in which KiCad reads a mask margin of 0 as none.
const LAST_ZERO_INHERITS: f64 = 20240201.0;

/// The mask margin a pad or footprint sets itself.
fn own_margin(item: &SexpNode, board: &Board) -> Option<f64> {
    item.find_f64("solder_mask_margin")
        .filter(|margin| *margin != 0.0 || !board.zero_margin_inherits)
}

fn read_footprint(fp: &SexpNode, board: &mut Board) {
    let reference = copperpour_sexp::board::footprint_reference(fp).unwrap_or_default();
    let Ok((fx, fy, turn)) = copperpour_sexp::board::footprint_placement(fp) else {
        skip_footprint("footprints whose position does not read", &reference, board);
        return;
    };
    let place = move |p: Pt| rotate_about(p.0, p.1, fx, fy, turn);
    let private: Vec<&str> = fp
        .find("private_layers")
        .and_then(SexpNode::children)
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter_map(SexpNode::as_str)
        .collect();
    let margin = own_margin(fp, board);
    for child in fp.children().unwrap_or_default() {
        let Some(head) = child.head() else { continue };
        if head == "pad" {
            read_pad(child, &reference, margin, &place, board);
            continue;
        }
        // KiCad plots the reference and value even on a private layer.
        let name = child.get(1).and_then(SexpNode::as_str);
        let field = matches!(
            (head, name),
            ("property", Some("Reference" | "Value")) | ("fp_text", Some("reference" | "value"))
        );
        let own_layer = child.find_str("layer");
        if !field && own_layer.is_some_and(|l| private.contains(&l)) {
            continue;
        }
        if head.starts_with("fp_")
            || matches!(
                head,
                "property" | "zone" | "dimension" | "image" | "table" | "barcode"
            )
        {
            read_graphic(child, &reference, &place, board);
        }
    }
}

fn read_pad(
    pad: &SexpNode,
    reference: &str,
    footprint_margin: Option<f64>,
    place: &dyn Fn(Pt) -> Pt,
    board: &mut Board,
) {
    let number = pad.get(1).and_then(SexpNode::as_str).unwrap_or_default();
    let named = if number.is_empty() { "hole" } else { number };
    let label = format!("{reference}:{named}");
    let kind = pad.get(2).and_then(SexpNode::as_str).unwrap_or_default();
    let at = pad.find("at");
    let Some(local) = at.and_then(SexpNode::finite_pair) else {
        let why = "pads without a position";
        board.holes_not_measured.add(why, &label);
        board.mask_not_measured.add(why, &label);
        return;
    };
    let center = place(local);
    let angle = at.and_then(|at| at.get_f64(3)).unwrap_or(0.0);
    if let Some((shape, diameter)) = drill_shape(pad, center, angle) {
        board.holes.push(Hole {
            owner: label.clone(),
            plated: kind == "thru_hole",
            via: false,
            castellated: pad.find_str("property") == Some("pad_prop_castellated"),
            at: center,
            shape,
            diameter,
        });
    } else if matches!(kind, "thru_hole" | "np_thru_hole") {
        board
            .holes_not_measured
            .add("through-hole pads without a drill", &label);
    }

    let layers = layer_names(pad);
    let (front, back) = outer_sides(&layers, "Mask");
    if !front && !back {
        return;
    }
    // KiCad draws a pad with no copper, an aperture, as it is.
    let expansion = if layers.iter().any(|l| l.ends_with(".Cu")) {
        own_margin(pad, board)
            .or(footprint_margin)
            .unwrap_or(board.board_expansion)
    } else {
        0.0
    };
    let shapes = (!layered(pad))
        .then(|| {
            Some((
                pad_shapes(pad, center, angle, 0.0)?,
                pad_shapes(pad, center, angle, expansion)?,
            ))
        })
        .flatten();
    let Some((land, opening)) = shapes else {
        board.mask_not_measured.add(
            "pads with a custom shape, or one that differs by layer",
            &label,
        );
        return;
    };
    if opening.is_empty() {
        return;
    }
    for side in [front.then_some(true), back.then_some(false)] {
        board.openings.extend(side.map(|front| MaskOpening {
            owner: reference.to_string(),
            number: named.to_string(),
            net: net_of(pad),
            at: center,
            front,
            bare_hole: kind == "np_thru_hole",
            land: land.clone(),
            opening: opening.clone(),
            expansion,
        }));
    }
}

// ─── The limits ───────────────────────────────────────────────────────────────

/// Copper weights in oz.
#[derive(Debug, Clone, Copy)]
struct CopperWeight {
    outer: f64,
    heaviest: f64,
}

/// What the stackup says; `None` unless it gives every copper layer a
/// thickness.
fn copper_weight(tree: &SexpNode) -> Option<CopperWeight> {
    let stackup = tree.find("setup")?.find("stackup")?;
    let mut weight = CopperWeight {
        outer: 0.0,
        heaviest: 0.0,
    };
    for layer in stackup.find_all("layer") {
        if layer.find_str("type") != Some("copper") {
            continue;
        }
        let oz = layer.find_f64("thickness").filter(|mm| *mm > 0.0)? / MM_PER_OZ;
        weight.heaviest = weight.heaviest.max(oz);
        if matches!(
            layer.get(1).and_then(SexpNode::as_str),
            Some("F.Cu" | "B.Cu")
        ) {
            weight.outer = weight.outer.max(oz);
        }
    }
    (weight.outer > 0.0).then_some(weight)
}

/// The reason of a limit the profile's file leaves out.
pub(crate) const NOT_GIVEN: &str = "the profile does not give it";

/// A limit the board was not compared with, and why.
#[derive(Debug)]
pub(crate) struct Unchecked {
    limit: Limit,
    limit_mm: Option<f64>,
    reason: String,
}

impl Unchecked {
    pub(crate) fn new(limit: Limit, limit_mm: Option<f64>, reason: impl Into<String>) -> Self {
        Self {
            limit,
            limit_mm,
            reason: reason.into(),
        }
    }

    fn to_json(&self) -> Value {
        let mut entry = json!({ "what": self.limit.name(), "reason": self.reason });
        if let Some(limit_mm) = self.limit_mm {
            entry["limit_mm"] = json!(limit_mm);
        }
        entry
    }
}

/// A profile's limits as they are for one board.
pub(crate) struct Limits<'a> {
    pub(crate) profile: &'a CapabilityProfile,
    copper_layers: usize,
    copper_weight: Option<CopperWeight>,
}

impl<'a> Limits<'a> {
    pub(crate) fn of(profile: &'a CapabilityProfile, tree: &SexpNode) -> Self {
        Self {
            profile,
            copper_layers: copper_layers(tree),
            copper_weight: copper_weight(tree),
        }
    }

    /// Without a weight of its own the board counts as 1 oz, and
    /// [`Self::unchecked`] says so where that decides a limit.
    fn weight(&self, limit: Limit) -> f64 {
        self.copper_weight.map_or(1.0, |weight| match limit {
            // What lies over the outer copper.
            Limit::SolderMaskBridge | Limit::SilkscreenLineWidth | Limit::SilkscreenTextHeight => {
                weight.outer
            }
            _ => weight.heaviest,
        })
    }

    fn row_in(&self, limit: Limit, color: Option<MaskColor>) -> Option<&'a LimitRow> {
        let board = BoardKind {
            copper_layers: self.copper_layers,
            copper_weight_oz: self.weight(limit),
            solder_mask_color: color,
        };
        self.profile.row(limit, &board)
    }

    pub(crate) fn row(&self, limit: Limit) -> Option<&'a LimitRow> {
        self.row_in(limit, None)
    }

    fn mm(&self, limit: Limit) -> Option<f64> {
        self.row(limit).map(|row| row.min_mm)
    }

    /// Why the board was not, or not surely, compared with `limit`; `None`
    /// when it was. `colors` are the sides' solder masks.
    pub(crate) fn unchecked(&self, limit: Limit, colors: &[MaskColor]) -> Option<Unchecked> {
        let (layers, weight) = (self.copper_layers, self.weight(limit));
        let unchecked = |reason: String| {
            // A mask's figure depends on the side's colour.
            let limit_mm = (limit != Limit::SolderMaskBridge).then(|| self.mm(limit));
            Some(Unchecked::new(limit, limit_mm.flatten(), reason))
        };
        if !self.profile.gives(limit) {
            // Two vias then take the limit of any two holes.
            if limit == Limit::ViaHoleToHole && self.profile.gives(Limit::HoleToHole) {
                return None;
            }
            return unchecked(NOT_GIVEN.to_string());
        }
        let board = match self.copper_weight {
            Some(_) => format!("a {layers}-layer board with {weight:.2} oz copper"),
            None => format!("a {layers}-layer board, its copper taken as 1 oz"),
        };
        if limit == Limit::SolderMaskBridge {
            let missed = colors
                .iter()
                .find(|color| self.row_in(limit, Some(**color)).is_none());
            if let Some(color) = missed {
                let color = color.name();
                return unchecked(format!("the profile has no figure for {board} in {color}"));
            }
        } else if self.row(limit).is_none() {
            return unchecked(format!("the profile has no figure for {board}"));
        }
        let drc_rule = match limit {
            Limit::Clearance => Some("min_clearance"),
            Limit::DrillDiameter => Some("min_through_hole_diameter"),
            Limit::AnnularWidth => Some("min_via_annular_width"),
            _ => None,
        };
        if let Some(rule) = drc_rule {
            return unchecked(format!(
                "audit_manufacturing does not measure it: run_drc does, against the project's {rule} rule"
            ));
        }
        if self.copper_weight.is_none() && self.profile.depends_on_copper_weight(limit) {
            return unchecked(
                "the stackup does not give every copper layer's thickness, so 1 oz was taken"
                    .to_string(),
            );
        }
        None
    }
}

/// The check that compares `limit`, if one does.
fn check_of(limit: Limit) -> Option<&'static str> {
    match limit {
        Limit::HoleToHole | Limit::ViaHoleToHole => Some("hole_to_hole"),
        Limit::HoleToEdge => Some("hole_to_edge"),
        Limit::SolderMaskBridge => Some("solder_mask_bridge"),
        Limit::SilkscreenLineWidth | Limit::SilkscreenTextHeight => Some("silkscreen"),
        Limit::TrackWidth | Limit::Clearance | Limit::DrillDiameter | Limit::AnnularWidth => None,
    }
}

/// The rows' own words for where their figures are from, each once.
fn limit_source(rows: &[Option<&LimitRow>]) -> Option<String> {
    let mut sources: Vec<&str> = Vec::new();
    for source in rows
        .iter()
        .flatten()
        .filter_map(|row| row.source.as_deref())
    {
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    (!sources.is_empty()).then(|| sources.join("; "))
}

// ─── The checks ───────────────────────────────────────────────────────────────

/// A check's result: what it measured, against what, and what it found.
pub(crate) struct Check {
    pub(crate) summary: Value,
    pub(crate) findings: Vec<Value>,
}

impl Check {
    /// `limits` is the check's own part of the summary; its status follows
    /// from what was and was not measured.
    fn new(
        name: &str,
        limits: Value,
        measured: usize,
        not_measured: &NotMeasured,
        findings: Vec<Value>,
    ) -> Self {
        let mut summary = json!({
            "check": name,
            "status": not_measured.status(measured),
            "not_measured": not_measured.to_json(),
            "violations": findings.len(),
        });
        if let (Some(summary), Value::Object(limits)) = (summary.as_object_mut(), limits) {
            summary.extend(limits);
        }
        Check { summary, findings }
    }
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

/// The same drill outline, whichever way round its ends are written and to
/// within the grid a turned footprint's holes land on.
fn same_place(a: &Hole, b: &Hole) -> bool {
    let near = |p: Pt, q: Pt| (p.0 - q.0).hypot(p.1 - q.1) < EPS;
    let along = |a: &[Pt], b: &[Pt]| a.iter().zip(b).all(|(p, q)| near(*p, *q));
    let (p, q) = (&a.shape.core, &b.shape.core);
    let turned: Vec<Pt> = q.iter().rev().copied().collect();
    (a.shape.radius - b.shape.radius).abs() < EPS
        && p.len() == q.len()
        && (along(p, q) || along(p, &turned))
}

/// Hole pairs: overlaps (negative web) and, when the profile has a spacing
/// rule, webs under it.
pub(crate) fn check_holes(board: &Board, limits: &Limits) -> (Check, Option<Check>) {
    let fab_house = &limits.profile.fab_house;
    let hole_row = limits.row(Limit::HoleToHole);
    let via_row = limits.row(Limit::ViaHoleToHole);
    let hole_limit = hole_row.map(|row| row.min_mm);
    let via_limit = via_row.map(|row| row.min_mm).or(hole_limit);
    let largest_limit = hole_limit.unwrap_or(0.0).max(via_limit.unwrap_or(0.0));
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
            // Boxes this far apart can hold neither a violation nor a
            // smaller web than the smallest so far.
            let reach = worst.max(largest_limit);
            if bj.0 - bi.2 > reach {
                break;
            }
            if bj.1 - bi.3 > reach || bi.1 - bj.3 > reach {
                continue;
            }
            let (a, b) = (&board.holes[i], &board.holes[j]);
            let coincident = same_place(a, b);
            if coincident && a.plated == b.plated {
                continue;
            }
            pairs += 1;
            let web = gap(&a.shape, &b.shape);
            worst = worst.min(web);
            let limit = if a.via && b.via {
                via_limit
            } else {
                hole_limit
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
            let pair = format!("{} {} and {} {}", kind(a), a.owner, kind(b), b.owner);
            if web < -EPS {
                let both_npth = !a.plated && !b.plated;
                overlaps.push(finding(
                    "hole_overlap",
                    if both_npth { "warning" } else { "error" },
                    component,
                    if coincident {
                        format!("{pair} are the same hole, plated and not plated")
                    } else {
                        format!("{pair} overlap by {:.3} mm", -web)
                    },
                    if both_npth {
                        "If the overlap is intended (alternate layouts), say so on the order; expect an engineering query"
                    } else if coincident {
                        "The hole is in both the plated and the non-plated drill file; keep one of the two pads"
                    } else {
                        "A drill crossing a plated hole damages its plating; move one of the holes"
                    },
                    detail,
                ));
            } else if let Some(limit) = limit.filter(|limit| web < limit - EPS) {
                close.push(finding(
                    "hole_to_hole",
                    "warning",
                    component,
                    format!("{pair} are {web:.3} mm apart, under {fab_house}'s {limit} mm"),
                    "Move the holes apart or merge them into one opening",
                    detail,
                ));
            }
        }
    }
    let worst = worst.is_finite().then(|| round3(worst));
    let measured = board.holes.len();
    let overlap = Check::new(
        "hole_overlap",
        json!({
            "limit_mm": 0.0,
            "limit_source": "Not one of the profile's limits: holes that overlap leave no web at all",
            "holes": measured,
        }),
        measured,
        &board.holes_not_measured,
        overlaps,
    );
    let spacing = via_limit.map(|_| {
        Check::new(
            "hole_to_hole",
            json!({
                "limit_mm": hole_limit,
                "via_limit_mm": via_limit,
                "limit_source": limit_source(&[hole_row, via_row]),
                "holes": measured,
                "pairs_measured": pairs,
                "smallest_web_mm": worst,
            }),
            measured,
            &board.holes_not_measured,
            close,
        )
    });
    (overlap, spacing)
}

pub(crate) fn check_hole_to_edge(board: &Board, limits: &Limits) -> Option<Check> {
    let row = limits.row(Limit::HoleToEdge)?;
    let limit = row.min_mm;
    let ask = format!(
        "Move the hole in, or ask {} whether the web survives routing",
        limits.profile.fab_house
    );
    let mut not_measured = board.holes_not_measured.clone();
    for (&what, (count, examples)) in &board.outline_not_measured.0 {
        // A footprint that does not read is already there, with its holes.
        not_measured
            .0
            .entry(what)
            .or_insert_with(|| (*count, examples.clone()));
    }
    let mut findings = Vec::new();
    let mut smallest: Option<(f64, &Hole)> = None;
    let mut castellated = 0usize;
    for hole in &board.holes {
        if hole.castellated {
            castellated += 1;
            continue;
        }
        let core = &hole.shape.core;
        let ends = (core[0], core[core.len() - 1]);
        let nearest = board
            .outline
            .iter()
            .map(|edge| edge.distance(ends.0, ends.1))
            .fold(f64::INFINITY, f64::min);
        if nearest.is_infinite() {
            continue;
        }
        let web = nearest - hole.shape.radius;
        if smallest.is_none_or(|(w, _)| web < w) {
            smallest = Some((web, hole));
        }
        if web < limit - EPS {
            let size = hole.diameter;
            findings.push(finding(
                "hole_to_edge",
                "warning",
                hole.owner.clone(),
                if web < 0.0 {
                    format!("Hole {} ({size:.2} mm) crosses the board edge by {:.3} mm", hole.owner, -web)
                } else {
                    format!(
                        "Hole {} ({size:.2} mm) leaves {web:.3} mm to the board edge, under {limit} mm",
                        hole.owner
                    )
                },
                &ask,
                json!({ "web_mm": round3(web), "limit_mm": limit, "at": pos(hole.at), "diameter_mm": round3(size) }),
            ));
        }
    }
    let mut check = Check::new(
        "hole_to_edge",
        json!({
            "limit_mm": limit,
            "limit_source": limit_source(&[Some(row)]),
            "holes": board.holes.len() - castellated,
            "castellated_holes_skipped": castellated,
            "smallest_web_mm": smallest.map(|(w, _)| round3(w)),
            "smallest_web_hole": smallest.map(|(_, h)| json!({ "item": h.owner, "at": pos(h.at) })),
        }),
        board.holes.len(),
        &not_measured,
        findings,
    );
    if board.outline.is_empty() {
        check.summary["status"] = json!("unavailable");
        check.summary["reason"] = json!("the board has no Edge.Cuts outline to measure from");
    }
    Some(check)
}

/// The colours the front and the back are measured as, from the argument or
/// the stackup.
fn side_colors<'a>(board: &'a Board, color_override: Option<&'a str>) -> [Option<&'a str>; 2] {
    let (front, back) = &board.mask_colors;
    [front, back].map(|color| color_override.or(color.as_deref()))
}

/// Green when the colour is not set or is none a fab house names.
fn mask_color(color: Option<&str>) -> MaskColor {
    color.and_then(MaskColor::of).unwrap_or(MaskColor::Green)
}

/// The row for a side of `color`, and what it is for.
fn color_limit<'a>(limits: &Limits<'a>, color: Option<&str>) -> (Option<&'a LimitRow>, String) {
    let measured_as = mask_color(color);
    let row = limits.row_in(Limit::SolderMaskBridge, Some(measured_as));
    let applies = match (row, color) {
        (None, _) => format!("none: the profile has no figure for {}", measured_as.name()),
        (Some(_), None) => "colour not set in the board's stackup; green assumed".to_string(),
        (Some(_), Some(color)) if MaskColor::of(color).is_none() => {
            format!("the profile has no figure for the stackup's colour '{color}'; green assumed")
        }
        (Some(row), Some(_)) => match row.solder_mask_colors.as_deref() {
            None | Some([]) => "any colour".to_string(),
            Some([only]) => only.name().to_string(),
            Some([first @ .., last]) => {
                let first: Vec<&str> = first.iter().map(|color| color.name()).collect();
                format!("{} or {}", first.join(", "), last.name())
            }
        },
    };
    (row, applies)
}

pub(crate) fn check_mask_bridges(
    board: &Board,
    limits: &Limits,
    color_override: Option<&str>,
) -> Option<Check> {
    let colors = side_colors(board, color_override);
    let rows = colors.map(|color| color_limit(limits, color).0);
    if rows.iter().all(Option::is_none) {
        return None;
    }
    let mut groups: BTreeMap<(bool, &str, &str), (usize, f64, Value)> = BTreeMap::new();
    let mut pairs = 0usize;
    let mut sides = Vec::new();
    for (front, color) in [true, false].into_iter().zip(colors) {
        let (row, applies) = color_limit(limits, color);
        let limit = row.map(|row| row.min_mm);
        sides.push(json!({
            "side": if front { "front" } else { "back" },
            "color": color,
            "limit_mm": limit,
            "limit_applies_to": applies,
        }));
        let Some(limit) = limit else {
            continue;
        };
        // KiCad opens any web of mask narrower than the board's minimum.
        let reach = limit.max(board.mask_min_width);
        let mut openings: Vec<(&MaskOpening, BBox)> = board
            .openings
            .iter()
            .filter(|p| p.front == front)
            .map(|p| (p, bbox_of(&p.opening)))
            .collect();
        openings.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
        for (k, &(a, ba)) in openings.iter().enumerate() {
            for &(b, bb) in &openings[k + 1..] {
                if bb.0 - ba.2 > reach {
                    break;
                }
                if bb.1 - ba.3 > reach || ba.1 - bb.3 > reach {
                    continue;
                }
                if a.bare_hole && b.bare_hole {
                    // Nothing to solder; the hole checks measure the web.
                    continue;
                }
                let bridge = union_gap(&a.opening, &b.opening);
                let drawn = union_gap(&a.land, &b.land);
                if drawn <= EPS && bridge <= EPS {
                    // Pads that touch or overlap share one opening by design.
                    continue;
                }
                pairs += 1;
                let merged = bridge > EPS && bridge < board.mask_min_width - EPS;
                if bridge >= limit - EPS && !merged {
                    continue;
                }
                let (first, second) = if (&a.owner, &a.number) <= (&b.owner, &b.number) {
                    (a, b)
                } else {
                    (b, a)
                };
                let entry = groups
                    .entry((front, &first.owner, &second.owner))
                    .or_insert((0, f64::INFINITY, Value::Null));
                entry.0 += 1;
                if bridge < entry.1 {
                    let label = |o: &MaskOpening| {
                        if o.number.is_empty() {
                            o.owner.clone()
                        } else {
                            format!("{}:{}", o.owner, o.number)
                        }
                    };
                    entry.1 = bridge;
                    entry.2 = json!({
                        "pads": [label(first), label(second)],
                        "at": [pos(first.at), pos(second.at)],
                        "pad_gap_mm": round3(drawn),
                        "expansion_mm": [round3(first.expansion), round3(second.expansion)],
                        "bridge_mm": round3(bridge),
                        "merged_by_mask_min_width": merged,
                        "same_net": first.net.is_some() && first.net == second.net,
                        "limit_mm": limit,
                        // A fab house's figure may be for the pads, as
                        // JLCPCB's is; the web is narrower.
                        "pads_closer_than_limit": drawn < limit - EPS,
                    });
                }
            }
        }
    }
    let mut findings = Vec::new();
    for ((front, a, b), (count, bridge, detail)) in groups {
        let component = if a == b {
            a.to_string()
        } else {
            format!("{a}, {b}")
        };
        let side = if front { "front" } else { "back" };
        let drawn = detail["pad_gap_mm"].as_f64().unwrap_or_default();
        let what = format!("{count} pair(s) of mask openings of {component} on the {side}");
        let issue = if bridge <= EPS {
            format!(
                "{what} have no solder mask between them; the narrowest is of pads {drawn:.3} mm apart"
            )
        } else if detail["merged_by_mask_min_width"] == true {
            format!(
                "{what} have no solder mask between them: KiCad opens the {bridge:.3} mm web, narrower than the board's {} mm minimum",
                board.mask_min_width
            )
        } else {
            format!(
                "{what} leave as little as {bridge:.3} mm of solder mask between them (pads {drawn:.3} mm apart), under {}'s {} mm for a mask bridge",
                limits.profile.fab_house, detail["limit_mm"]
            )
        };
        findings.push(finding(
            "solder_mask_bridge",
            "warning",
            component,
            issue,
            "Reduce the solder mask expansion, choose a colour with a smaller limit, or accept that the openings may be joined",
            detail,
        ));
    }
    Some(Check::new(
        "solder_mask_bridge",
        json!({
            "limit_source": limit_source(&rows),
            "board_expansion_mm": board.board_expansion,
            "board_mask_min_width_mm": board.mask_min_width,
            "sides": sides,
            "openings": board.openings.len(),
            "pairs_measured": pairs,
        }),
        board.openings.len(),
        &board.mask_not_measured,
        findings,
    ))
}

pub(crate) fn check_silkscreen(board: &Board, limits: &Limits) -> Option<Check> {
    let fab_house = &limits.profile.fab_house;
    let line_row = limits.row(Limit::SilkscreenLineWidth);
    let height_row = limits.row(Limit::SilkscreenTextHeight);
    let line_limit = line_row.map(|row| row.min_mm);
    let height_limit = height_row.map(|row| row.min_mm);
    if line_limit.is_none() && height_limit.is_none() {
        return None;
    }
    let under = |value: f64, limit: Option<f64>| limit.is_some_and(|limit| value < limit - EPS);
    // Shown only in the findings of a limit there is.
    let line_shown = line_limit.unwrap_or_default();
    let height_shown = height_limit.unwrap_or_default();
    let mut thin: BTreeMap<String, (usize, BTreeMap<String, usize>)> = BTreeMap::new();
    for line in &board.silk_lines {
        if under(line.width, line_limit) {
            let entry = thin.entry(format!("{:.3}", line.width)).or_default();
            entry.0 += 1;
            *entry.1.entry(line.owner.clone()).or_default() += 1;
        }
    }
    let mut thin_text: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    let mut low_text: BTreeMap<String, (usize, Vec<String>)> = BTreeMap::new();
    for text in &board.silk_texts {
        let label = format!("{} '{}'", text.owner, text.text);
        if let Some(t) = text.thickness.filter(|t| under(*t, line_limit)) {
            let entry = thin_text.entry(format!("{t:.3}")).or_default();
            entry.0 += 1;
            if entry.1.len() < 10 {
                entry.1.push(label.clone());
            }
        }
        if under(text.height, height_limit) {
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
            format!("{count} silkscreen line(s) are {width} mm wide, under {fab_house}'s {line_shown} mm"),
            "Widen the lines, or expect them printed thinner or broken",
            json!({ "width_mm": width.parse::<f64>().unwrap_or(0.0), "count": count, "owners": owners.len(), "limit_mm": line_limit }),
        ));
    }
    for (thickness, (count, examples)) in &thin_text {
        findings.push(finding(
            "silkscreen_text_thickness",
            "warning",
            examples.join(", "),
            format!("{count} silkscreen text(s) have a {thickness} mm stroke, under {fab_house}'s {line_shown} mm line width"),
            "Thicken the text stroke",
            json!({ "thickness_mm": thickness.parse::<f64>().unwrap_or(0.0), "count": count, "limit_mm": line_limit }),
        ));
    }
    for (height, (count, examples)) in &low_text {
        findings.push(finding(
            "silkscreen_text_height",
            "warning",
            examples.join(", "),
            format!("{count} silkscreen text(s) are {height} mm high, under {fab_house}'s {height_shown} mm"),
            "Make the text taller",
            json!({ "height_mm": height.parse::<f64>().unwrap_or(0.0), "count": count, "limit_mm": height_limit }),
        ));
    }
    let widths: BTreeMap<String, usize> =
        board.silk_lines.iter().fold(BTreeMap::new(), |mut m, l| {
            *m.entry(format!("{:.3}", l.width)).or_default() += 1;
            m
        });
    Some(Check::new(
        "silkscreen",
        json!({
            "limit_mm": line_limit,
            "text_height_limit_mm": height_limit,
            "limit_source": limit_source(&[line_row, height_row]),
            "lines": board.silk_lines.len(),
            "line_widths_mm": widths,
            "texts": board.silk_texts.len(),
        }),
        board.silk_lines.len() + board.silk_texts.len(),
        &board.silk_not_measured,
        findings,
    ))
}

/// Why the pads' mask expansion cannot be read off the board alone: custom
/// rules beside it that set it, or that do not read. `rules` is the text of
/// the `.kicad_dru`, when there is one, and `board` the board beside it.
pub(crate) fn mask_rules_not_measured(
    rules: Option<Result<String, String>>,
    board: &dru_rules::RulesBoard,
) -> NotMeasured {
    const EXPANSION: &str = "solder_mask_expansion";
    let mut out = NotMeasured::default();
    match rules {
        None => {}
        Some(Err(error)) => out.add("a custom rules file that does not read in full", error),
        Some(Ok(text)) => {
            let checked = dru_rules::check_rules(&text, board);
            // What does not read, or holds a text variable, may set it too.
            for fault in &checked.faults {
                out.add("a custom rules file that does not read in full", fault);
            }
            for (span, body) in checked.rules.iter().zip(&checked.bodies) {
                // A rule that does not parse has no body, so look at its text.
                let sets = if body.constraint_types.is_empty() {
                    text[span.start..span.end].contains(EXPANSION)
                } else {
                    body.constraint_types.iter().any(|t| t == EXPANSION)
                };
                if sets {
                    out.add(
                        "custom rules that set the solder mask expansion",
                        &span.name,
                    );
                }
            }
        }
    }
    out
}

/// Run every check of the profile on a parsed saved board. `track_width` is
/// why the caller did not compare that limit, if it did not. `Err` names why
/// the profile does not apply to this board.
pub(crate) fn run(
    tree: &SexpNode,
    limits: &Limits,
    color_override: Option<&str>,
    mask_rules: NotMeasured,
    track_width: Option<Unchecked>,
) -> Result<Value, String> {
    let profile = limits.profile;
    let mut board = read_board(tree);
    if let Some(layers) = profile.copper_layers.filter(|n| *n != board.copper_layers) {
        return Err(format!(
            "the {} profile holds {}'s {layers}-layer limits, and this board has {} copper layers",
            profile.id, profile.fab_house, board.copper_layers
        ));
    }
    board.mask_not_measured.0.extend(mask_rules.0);
    let colors = side_colors(&board, color_override).map(mask_color);
    let (overlap, spacing) = check_holes(&board, limits);
    let checks: Vec<Check> = [
        Some(overlap),
        spacing,
        check_hole_to_edge(&board, limits),
        check_mask_bridges(&board, limits, color_override),
        check_silkscreen(&board, limits),
    ]
    .into_iter()
    .flatten()
    .collect();
    let could_not_run = |limit: Limit| {
        let name = check_of(limit).filter(|_| profile.gives(limit))?;
        let mut run = checks.iter();
        run.find(|c| c.summary["check"] == name && c.summary["status"] == "unavailable")?;
        let reason = format!("the {name} check could not measure anything: see its entry");
        Some(Unchecked::new(limit, None, reason))
    };
    let others = Limit::ALL
        .into_iter()
        .filter(|limit| *limit != Limit::TrackWidth)
        .filter_map(|limit| {
            limits
                .unchecked(limit, &colors)
                .or_else(|| could_not_run(limit))
        });
    let unchecked: Vec<Unchecked> = track_width.into_iter().chain(others).collect();
    // A limit the profile never gave was not asked for, only named.
    let complete = checks.iter().all(|c| c.summary["status"] == "ran")
        && !unchecked.iter().any(|u| profile.gives(u.limit));
    let mut findings = Vec::new();
    let mut summaries = Vec::new();
    for check in checks {
        findings.extend(check.findings);
        summaries.push(check.summary);
    }
    Ok(json!({
        "id": profile.id,
        "source": profile.source,
        "complete": complete,
        "not_measured": unchecked.iter().map(Unchecked::to_json).collect::<Vec<_>>(),
        "checks": summaries,
        "violation_count": findings.len(),
        "findings": findings,
    }))
}

#[cfg(test)]
#[path = "fab_profile_jlcpcb_tests.rs"]
mod tests;
