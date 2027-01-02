//! `plan_zone_stitching`: find the pieces of a net's copper pours that are cut
//! off from the rest of the net, and propose stitching vias (or a via and one
//! short track) for each, without changing the board.
//!
//! The answer is a plan in `apply_copper`'s argument shape. Nothing here
//! writes: the caller dry-runs and applies the plan with `apply_copper`, then
//! `refill_zones` and `run_drc` show whether the stitching took.
//!
//! # Connectivity
//!
//! Polygon count says little: a pour can be in dozens of pieces and still be
//! one conductor. Each filled piece is a node, and so is every pad, via and
//! track of the net. Two nodes join when their copper touches on a layer they
//! share: a piece and a pad it overlaps (a thermal spoke reaches into the pad),
//! a piece and a via or track inside it, two pieces of overlapping zones, a
//! track ending on a pad. A via or through-hole pad is one node across all its
//! layers, so it carries the join from one layer to another. The groups that
//! hold fill are counted; the main group is the one with the largest total
//! fill area, and every other group holding fill is an island.
//!
//! # Proposals
//!
//! For each island, a via site is searched on a grid over each of its pieces:
//! the via's whole disc inside the piece and inside main-group fill on another
//! layer, and clear of other nets' tracks, vias and pads, of every pad, of
//! existing and already proposed vias, of holes (hole clearance and hole to
//! hole), of other nets' copper shapes and of rule areas that keep vias out.
//! The valid site nearest the
//! piece's centre wins. When no site fits, a via is searched within
//! [`TRACK_REACH_MM`] of each of the island's pads, inside main fill on another
//! layer, with one straight track from the pad centre to it that clears other
//! nets, holes and track keep-outs. Otherwise the island is reported
//! unresolved, with why.
//!
//! # Coverage
//!
//! An unfilled zone has no pieces to join, an unreadable item joins nothing,
//! and an approximated pad outline is larger than the pad. Each is a `gap` in
//! the answer's `coverage`, which is `partial` while any remains. Copper text
//! (text, text boxes, dimensions, visible fields) is a gap too when the plan
//! adds copper: its extent is KiCad's font layout, which is not reproduced, so
//! it is left to DRC.
//!
//! Copper shapes (`gr_*` and `fp_*` lines, arcs, circles, rectangles and
//! polygons on copper layers, read live too) are other copper: their outline
//! is a track of their stroke width, and a filled one's inside is copper too.
//!
//! Other nets' zone fills are not obstacles: `refill_zones` pours them again
//! around new copper. Clearances come from the project's net classes (the
//! larger of the two nets' class clearances and the board minimum); custom
//! rules in a `.kicad_dru` are not evaluated, which DRC covers.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source::{self, BoardRead, BoardSource};
use crate::tools::{BoardAccess, ToolContext, ToolDef, get_path, invalid_arg};
use copperpour_ipc::builders::{any_is, layer_name, mm_to_nm, nm_to_mm};
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::transform::{FootprintZoneFrame, footprint_zone_to_board};
use copperpour_sexp::ellipse::Ellipse;
use copperpour_sexp::geometry::point_segment_distance;
use copperpour_sexp::{SexpNode, parse_sexp};
use prost::Message;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// How far from an island's pad a via may sit when it needs a track.
pub(crate) const TRACK_REACH_MM: f64 = 3.0;

/// Copper closer than this is touching: well below KiCad's 1 nm grid
/// rounding of written coordinates.
const TOUCH_MM: f64 = 1e-6;

/// The step of the fallback search around a pad.
const PAD_SEARCH_STEP_MM: f64 = 0.1;

/// The site search step over a piece: at least this fine, and coarser only
/// as the piece grows, so that one piece is at most about
/// [`TARGET_CANDIDATES`] grid sites whatever its size.
const MIN_STEP_MM: f64 = 0.1;
const TARGET_CANDIDATES: f64 = 40_000.0;

/// Arcs (tracks, outlines) are flattened into chords that stay within this of
/// the arc: below the 5 µm KiCad itself allows when it turns arcs into
/// polygons (`max_error`, ARC_HIGH_DEF). Clearance to an arc track adds the
/// chords' actual error, so it is never measured short.
const ARC_TOLERANCE_MM: f64 = 0.001;
const MAX_ARC_CHORDS: usize = 1024;

/// Polygon sides of a circle at least (a rounded corner is a quarter of
/// it); more as the radius grows, so that both the outline drawn outside
/// a round pad and the one drawn inside it stay within
/// [`ARC_TOLERANCE_MM`] of its true edge.
const CIRCLE_SIDES: usize = 16;

pub(crate) fn tool() -> ToolDef {
    tool!(
        "plan_zone_stitching",
        "Find the pieces of a net's copper pours that are electrically cut off from the \
         rest of the net, and propose how to stitch each one, without changing the board. \
         Reads every zone fill of the net on every copper layer (zones must be filled) and \
         joins pieces through the net's pads, vias and tracks across layers, so it counts \
         connected groups, not polygons: many pour pieces can still be one conductor. The main \
         group is the one with the largest total fill area; every other group with fill is an \
         island, reported with its layers, area, bounding box, pieces, the pads and vias it \
         holds and why it is cut off. For each island it proposes a via inside the island and \
         inside main fill on another layer, clear of other nets (their copper graphic shapes \
         included), pads, holes, existing vias and via keep-outs (footprints' rule areas included) by the project's clearances and hole \
         clearance; when the island is too small, a via within 3 mm of one of its pads plus one \
         straight track from the pad's land, at least the board's minimum track width and clear \
         of the board edge; otherwise it reports the island unresolved with the reason. Via size defaults to the net's net class (the project's \
         Default, or KiCad's defaults without a .kicad_pro). Other nets' zone fills are not \
         obstacles (a refill pours them around new copper) and .kicad_dru custom rules are not \
         evaluated. 'coverage' is 'partial', naming each gap, when an unfilled zone, an \
         unreadable item or an approximated pad outline limits the answer, or when the plan adds \
         copper on a board with copper text (text, text boxes, dimensions or visible fields on a \
         copper layer), whose extent is not checked: 'not_checked' names it and run_drc checks \
         it. A missing board or denied board or .kicad_pro read is file_not_found, a board path \
         that is not a file is invalid_argument, a malformed board or .kicad_pro is \
         malformed_file, a via size the caller gives that is \
         not above 0 and at most 25 mm, whose drill is not smaller than it, or that is below the \
         board's minimum through-hole drill, via diameter or annular width is invalid_argument, \
         and a net class whose via size breaks those is plan_blocked. The result is a proposal: \
         'plan' has apply_copper's exact 'tracks' and 'vias' shape. When it holds any (plan again \
         live first if the layout changed since), dry-run it with apply_copper, apply it with \
         dry_run false and that dry run's plan_revision as expected_plan_revision, then \
         refill_zones (pcb_zones), and run_drc with sync_live_board true (verification; it saves \
         the live board first) verifies that the islands joined. An empty plan (a connected net, \
         or every island unresolved) has nothing to apply: apply_copper refuses it; read \
         coverage and each island's reason instead.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to the .kicad_pcb file; the sibling .kicad_pro supplies the design rules" },
                "net": { "type": "string", "default": "GND", "description": "Net whose pours to check" },
                "via_diameter_mm": { "type": "number", "exclusiveMinimum": 0, "description": "Via pad diameter for proposed vias; default: the net's net class via diameter" },
                "via_drill_mm": { "type": "number", "exclusiveMinimum": 0, "description": "Via drill diameter for proposed vias, smaller than the diameter; default: the net's net class via drill" },
                "board_source": board_source::board_source_schema()
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_plan_zone_stitching(args, ctx).await }
    )
    .with_board_access(BoardAccess::MixedSource)
}

// ─── Geometry ────────────────────────────────────────────────────────────────

/// A point in board millimetres, y down as KiCad has it.
type P = (f64, f64);

fn dist(a: P, b: P) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

fn cross(o: P, a: P, b: P) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

/// Whether two closed segments meet, touching included.
fn segs_cross(a: P, b: P, c: P, d: P) -> bool {
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    point_segment_distance(a, c, d) <= TOUCH_MM
        || point_segment_distance(b, c, d) <= TOUCH_MM
        || point_segment_distance(c, a, b) <= TOUCH_MM
        || point_segment_distance(d, a, b) <= TOUCH_MM
}

fn seg_seg_dist(a: P, b: P, c: P, d: P) -> f64 {
    if segs_cross(a, b, c, d) {
        return 0.0;
    }
    point_segment_distance(a, c, d)
        .min(point_segment_distance(b, c, d))
        .min(point_segment_distance(c, a, b))
        .min(point_segment_distance(d, a, b))
}

fn ring_signed_area(ring: &[P]) -> f64 {
    let n = ring.len();
    (0..n)
        .map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % n]);
            a.0 * b.1 - b.0 * a.1
        })
        .sum::<f64>()
        / 2.0
}

fn ring_edges(ring: &[P]) -> impl Iterator<Item = (P, P)> + '_ {
    let n = ring.len();
    (0..n).map(move |i| (ring[i], ring[(i + 1) % n]))
}

/// Even-odd point in ring.
fn ring_contains(ring: &[P], p: P) -> bool {
    let mut inside = false;
    for (a, b) in ring_edges(ring) {
        if (a.1 > p.1) != (b.1 > p.1) {
            let x = a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1);
            if x > p.0 {
                inside = !inside;
            }
        }
    }
    inside
}

/// Distance from `p` to a small closed ring's area: zero inside.
fn ring_point_dist(ring: &[P], p: P) -> f64 {
    if ring_contains(ring, p) {
        return 0.0;
    }
    ring_edges(ring)
        .map(|(a, b)| point_segment_distance(p, a, b))
        .fold(f64::INFINITY, f64::min)
}

/// Distance from segment `a`–`b` to a small closed ring's area.
fn ring_seg_dist(ring: &[P], a: P, b: P) -> f64 {
    if ring_contains(ring, a) || ring_contains(ring, b) {
        return 0.0;
    }
    ring_edges(ring)
        .map(|(c, d)| seg_seg_dist(a, b, c, d))
        .fold(f64::INFINITY, f64::min)
}

/// Rotate `(dx, dy)` by `deg` screen-counter-clockwise in KiCad's y-down
/// space, the convention of `copperpour_sexp::geometry::transform_pad`.
fn rotate(dx: f64, dy: f64, deg: f64) -> P {
    let (s, c) = deg.to_radians().sin_cos();
    (dx * c + dy * s, -dx * s + dy * c)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct BBox {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl BBox {
    fn of(points: impl IntoIterator<Item = P>) -> Option<Self> {
        let mut b: Option<BBox> = None;
        for (x, y) in points {
            b = Some(match b {
                None => BBox {
                    min_x: x,
                    min_y: y,
                    max_x: x,
                    max_y: y,
                },
                Some(b) => BBox {
                    min_x: b.min_x.min(x),
                    min_y: b.min_y.min(y),
                    max_x: b.max_x.max(x),
                    max_y: b.max_y.max(y),
                },
            });
        }
        b
    }

    fn inflate(self, r: f64) -> Self {
        BBox {
            min_x: self.min_x - r,
            min_y: self.min_y - r,
            max_x: self.max_x + r,
            max_y: self.max_y + r,
        }
    }

    fn overlaps(&self, o: &BBox) -> bool {
        self.min_x <= o.max_x
            && o.min_x <= self.max_x
            && self.min_y <= o.max_y
            && o.min_y <= self.max_y
    }

    fn union(self, o: BBox) -> Self {
        BBox {
            min_x: self.min_x.min(o.min_x),
            min_y: self.min_y.min(o.min_y),
            max_x: self.max_x.max(o.max_x),
            max_y: self.max_y.max(o.max_y),
        }
    }

    fn center(&self) -> P {
        (
            (self.min_x + self.max_x) / 2.0,
            (self.min_y + self.max_y) / 2.0,
        )
    }

    fn json(&self) -> Value {
        json!({
            "min_x": round3(self.min_x),
            "min_y": round3(self.min_y),
            "max_x": round3(self.max_x),
            "max_y": round3(self.max_y),
        })
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// `v` mm on the nanometre `apply_copper` rounds it to.
fn on_nm(v: f64) -> f64 {
    nm_to_mm(mm_to_nm(v))
}

/// A filled area as KiCad stores it: closed rings under the even-odd rule.
/// The saved file writes each piece as one fractured ring, its holes joined
/// to the outline by zero-width bridges (an edge and its exact reverse);
/// IPC sends an outline and separate holes. Both read the same here.
///
/// Edges are bucketed in a grid so that containment and distance queries
/// look only at edges near the query.
#[derive(Debug, Clone)]
struct Region {
    edges: Vec<(P, P)>,
    /// A fracture bridge: inside the area, so never the boundary.
    bridge: Vec<bool>,
    bbox: BBox,
    area: f64,
    cell: f64,
    nx: usize,
    ny: usize,
    cells: Vec<Vec<u32>>,
}

fn nm_key(p: P) -> (i64, i64) {
    ((p.0 * 1e6).round() as i64, (p.1 * 1e6).round() as i64)
}

impl Region {
    /// `rings[0]` is the outline; any further rings are holes.
    fn new(rings: Vec<Vec<P>>) -> Option<Self> {
        let rings: Vec<Vec<P>> = rings.into_iter().filter(|r| r.len() >= 3).collect();
        let outline = rings.first()?;
        let bbox = BBox::of(outline.iter().copied())?;
        let area = ring_signed_area(outline).abs()
            - rings[1..]
                .iter()
                .map(|r| ring_signed_area(r).abs())
                .sum::<f64>();
        let edges: Vec<(P, P)> = rings
            .iter()
            .flat_map(|r| ring_edges(r))
            .filter(|(a, b)| a != b)
            .collect();
        let keys: HashSet<((i64, i64), (i64, i64))> = edges
            .iter()
            .map(|(a, b)| (nm_key(*a), nm_key(*b)))
            .collect();
        let bridge = edges
            .iter()
            .map(|(a, b)| keys.contains(&(nm_key(*b), nm_key(*a))))
            .collect();
        let span = (bbox.max_x - bbox.min_x).max(bbox.max_y - bbox.min_y);
        let cell = (span / 128.0).max(0.05);
        let nx = (((bbox.max_x - bbox.min_x) / cell).floor() as usize + 1).max(1);
        let ny = (((bbox.max_y - bbox.min_y) / cell).floor() as usize + 1).max(1);
        let mut region = Region {
            edges,
            bridge,
            bbox,
            area,
            cell,
            nx,
            ny,
            cells: vec![Vec::new(); nx * ny],
        };
        for (i, (a, b)) in region.edges.iter().enumerate() {
            let eb = BBox::of([*a, *b]).expect("two points");
            let (i0, i1, j0, j1) = region.cell_range(&eb);
            for j in j0..=j1 {
                for k in i0..=i1 {
                    region.cells[j * nx + k].push(i as u32);
                }
            }
        }
        Some(region)
    }

    fn col(&self, x: f64) -> usize {
        (((x - self.bbox.min_x) / self.cell).floor().max(0.0) as usize).min(self.nx - 1)
    }

    fn row(&self, y: f64) -> usize {
        (((y - self.bbox.min_y) / self.cell).floor().max(0.0) as usize).min(self.ny - 1)
    }

    fn cell_range(&self, b: &BBox) -> (usize, usize, usize, usize) {
        (
            self.col(b.min_x),
            self.col(b.max_x),
            self.row(b.min_y),
            self.row(b.max_y),
        )
    }

    /// Edge ids registered in the cells `b` covers; may repeat.
    fn edges_near(&self, b: &BBox) -> impl Iterator<Item = usize> + use<'_> {
        let (i0, i1, j0, j1) = self.cell_range(b);
        (j0..=j1).flat_map(move |j| {
            (i0..=i1).flat_map(move |i| self.cells[j * self.nx + i].iter().map(|e| *e as usize))
        })
    }

    fn contains(&self, p: P) -> bool {
        if p.0 < self.bbox.min_x
            || p.0 > self.bbox.max_x
            || p.1 < self.bbox.min_y
            || p.1 > self.bbox.max_y
        {
            return false;
        }
        let j = self.row(p.1);
        let mut inside = false;
        for i in self.col(p.0)..self.nx {
            for &e in &self.cells[j * self.nx + i] {
                let (a, b) = self.edges[e as usize];
                if (a.1 > p.1) != (b.1 > p.1) {
                    let x = a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1);
                    // Count each crossing once: in the cell that holds it.
                    if x > p.0 && self.col(x) == i {
                        inside = !inside;
                    }
                }
            }
        }
        inside
    }

    /// Whether any boundary edge comes closer to `p` than `r`.
    fn boundary_within(&self, p: P, r: f64) -> bool {
        let q = BBox::of([p]).expect("one point").inflate(r);
        if !q.overlaps(&self.bbox) {
            return false;
        }
        self.edges_near(&q).any(|e| {
            !self.bridge[e] && {
                let (a, b) = self.edges[e];
                point_segment_distance(p, a, b) < r
            }
        })
    }

    fn seg_boundary_within(&self, a: P, b: P, r: f64) -> bool {
        let q = BBox::of([a, b]).expect("two points").inflate(r);
        if !q.overlaps(&self.bbox) {
            return false;
        }
        self.edges_near(&q).any(|e| {
            !self.bridge[e] && {
                let (c, d) = self.edges[e];
                seg_seg_dist(a, b, c, d) < r
            }
        })
    }

    /// The disc of radius `r` at `p` lies wholly inside.
    fn holds_disc(&self, p: P, r: f64) -> bool {
        self.contains(p) && !self.boundary_within(p, r)
    }

    /// The disc of radius `r` at `p` meets the area.
    fn touches_disc(&self, p: P, r: f64) -> bool {
        self.contains(p) || self.boundary_within(p, r + TOUCH_MM)
    }

    /// A stroke of half-width `r` along `a`–`b` meets the area.
    fn touches_stroke(&self, a: P, b: P, r: f64) -> bool {
        self.contains(a) || self.contains(b) || self.seg_boundary_within(a, b, r + TOUCH_MM)
    }

    /// A small closed ring meets the area.
    fn touches_ring(&self, ring: &[P], ring_bbox: &BBox) -> bool {
        if !ring_bbox.overlaps(&self.bbox) {
            return false;
        }
        if ring.iter().any(|p| self.contains(*p)) {
            return true;
        }
        let near: Vec<usize> = self.edges_near(&ring_bbox.inflate(TOUCH_MM)).collect();
        near.iter().any(|&e| {
            let (c, d) = self.edges[e];
            ring_contains(ring, c) || ring_edges(ring).any(|(a, b)| segs_cross(a, b, c, d))
        })
    }

    fn touches_region(&self, other: &Region) -> bool {
        if !self.bbox.overlaps(&other.bbox) {
            return false;
        }
        if self.edges.first().is_some_and(|(a, _)| other.contains(*a))
            || other.edges.first().is_some_and(|(a, _)| self.contains(*a))
        {
            return true;
        }
        self.edges.iter().any(|(a, b)| {
            let q = BBox::of([*a, *b]).expect("two points").inflate(TOUCH_MM);
            q.overlaps(&other.bbox)
                && other.edges_near(&q).any(|e| {
                    let (c, d) = other.edges[e];
                    segs_cross(*a, *b, c, d)
                })
        })
    }
}

/// A closed polygon approximating a rounded rectangle centred on the origin,
/// unrotated, drawn outside the true shape so that a clearance measured to it
/// is never short. `radius` is clamped to half the smaller side; a radius of
/// half both sides is a circle, of half the smaller one an oval.
fn rounded_rect(w: f64, h: f64, radius: f64) -> Vec<P> {
    rounded_rect_ring(w, h, radius, true)
}

/// The same shape drawn inside the true one, every vertex on it: what copper
/// is sure to be there, for deciding what touches. A circumscribed outline
/// would join two round pads whose true edges are a few microns apart.
fn rounded_rect_inside(w: f64, h: f64, radius: f64) -> Vec<P> {
    rounded_rect_ring(w, h, radius, false)
}

/// Sides per rounded quarter of `radius`: enough that a chord is within
/// [`ARC_TOLERANCE_MM`] of the arc (inside), and so is a vertex pushed out
/// to circumscribe it (outside), whose error is r·(1/cos(θ/2) − 1).
fn quarter_steps(radius: f64) -> usize {
    let quarter = std::f64::consts::FRAC_PI_2;
    // Half the angle a side may span: cos(half) ≥ r / (r + tolerance) bounds
    // the outside error, and implies the inside one, r·(1 − cos(half)).
    let half = (radius / (radius + ARC_TOLERANCE_MM)).acos();
    let steps = if half > 0.0 {
        (quarter / (2.0 * half)).ceil() as usize
    } else {
        MAX_ARC_CHORDS
    };
    steps.clamp(CIRCLE_SIDES / 4, MAX_ARC_CHORDS / 4)
}

fn rounded_rect_ring(w: f64, h: f64, radius: f64, outside: bool) -> Vec<P> {
    let radius = radius.clamp(0.0, w.min(h) / 2.0);
    let (hx, hy) = (w / 2.0 - radius, h / 2.0 - radius);
    if radius <= 0.0 {
        return vec![
            (-w / 2.0, -h / 2.0),
            (w / 2.0, -h / 2.0),
            (w / 2.0, h / 2.0),
            (-w / 2.0, h / 2.0),
        ];
    }
    let steps = quarter_steps(radius);
    let half_step = std::f64::consts::FRAC_PI_2 / steps as f64 / 2.0;
    let mut out = Vec::new();
    for (cx, cy, start) in [
        (hx, hy, 0.0),
        (-hx, hy, 90.0),
        (-hx, -hy, 180.0),
        (hx, -hy, 270.0),
    ] {
        if outside {
            // Circumscribe the arc: vertices at radius / cos(half step).
            let outer = radius / half_step.cos();
            for k in 0..steps {
                let angle = f64::to_radians(start) + half_step * (2 * k + 1) as f64;
                out.push((cx + outer * angle.cos(), cy + outer * angle.sin()));
            }
        } else {
            // Inscribe it: vertices on the arc, its ends included.
            for k in 0..=steps {
                let angle = f64::to_radians(start) + half_step * (2 * k) as f64;
                out.push((cx + radius * angle.cos(), cy + radius * angle.sin()));
            }
        }
    }
    out
}

/// A pad's copper outline in board coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PadShape {
    Circle,
    Rect,
    Oval,
    RoundRect(f64),
}

/// One copper layer's land of a pad, in the pad's own frame.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Land {
    shape: PadShape,
    size: P,
    offset: P,
}

impl Land {
    /// The land, if it can be drawn: a positive, finite size, a finite offset
    /// and corner ratio. KiCad refuses anything else in its editor, but a
    /// file or a reply can still carry it, and the pad is then skipped.
    fn drawable(self) -> Option<Self> {
        let (w, h) = self.size;
        let ratio_ok = match self.shape {
            PadShape::RoundRect(ratio) => ratio.is_finite(),
            _ => true,
        };
        (w.is_finite()
            && h.is_finite()
            && w > 0.0
            && h > 0.0
            && self.offset.0.is_finite()
            && self.offset.1.is_finite()
            && ratio_ok)
            .then_some(self)
    }

    /// The land in board coordinates: drawn outside the true shape (for
    /// clearance) and inside it (for contact).
    fn outlines(&self, center: P, angle_deg: f64) -> (Vec<P>, Vec<P>) {
        let (w, h) = self.size;
        let radius = match self.shape {
            PadShape::Circle => w / 2.0,
            PadShape::Rect => 0.0,
            PadShape::Oval => w.min(h) / 2.0,
            PadShape::RoundRect(ratio) => ratio * w.min(h),
        };
        let place = |local: Vec<P>| -> Vec<P> {
            local
                .into_iter()
                .map(|(x, y)| {
                    let (rx, ry) = rotate(x + self.offset.0, y + self.offset.1, angle_deg);
                    (center.0 + rx, center.1 + ry)
                })
                .collect()
        };
        (
            place(rounded_rect(w, h, radius)),
            place(rounded_rect_inside(w, h, radius)),
        )
    }
}

/// The arc through `start`, `mid` and `end` as points on it, and how far its
/// chords come from it at most (the sagitta), which is within
/// [`ARC_TOLERANCE_MM`] unless the arc needs more than [`MAX_ARC_CHORDS`].
fn arc_chords(start: P, mid: P, end: P) -> (Vec<P>, f64) {
    // Circle through the three points; a straight "arc" is its chord.
    let (ax, ay) = start;
    let (bx, by) = mid;
    let (cx, cy) = end;
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d.abs() < 1e-12 {
        return (vec![start, end], 0.0);
    }
    let ux = ((ax * ax + ay * ay) * (by - cy)
        + (bx * bx + by * by) * (cy - ay)
        + (cx * cx + cy * cy) * (ay - by))
        / d;
    let uy = ((ax * ax + ay * ay) * (cx - bx)
        + (bx * bx + by * by) * (ax - cx)
        + (cx * cx + cy * cy) * (bx - ax))
        / d;
    let r = dist((ux, uy), start);
    let a0 = (ay - uy).atan2(ax - ux);
    let am = (by - uy).atan2(bx - ux);
    let a1 = (cy - uy).atan2(cx - ux);
    let tau = std::f64::consts::TAU;
    let ccw = |from: f64, to: f64| (to - from).rem_euclid(tau);
    // Sweep from start to end through mid, in whichever direction holds mid.
    let sweep = if ccw(a0, am) <= ccw(a0, a1) {
        ccw(a0, a1)
    } else {
        -ccw(a1, a0)
    };
    // A chord spanning angle θ is at most r·(1 − cos(θ/2)) from the arc.
    let max_step = 2.0 * (1.0 - (ARC_TOLERANCE_MM / r).min(1.0)).acos();
    let chords = if max_step > 0.0 {
        ((sweep.abs() / max_step).ceil() as usize).clamp(1, MAX_ARC_CHORDS)
    } else {
        MAX_ARC_CHORDS
    };
    let sag = r * (1.0 - (sweep.abs() / chords as f64 / 2.0).cos());
    let points = (0..=chords)
        .map(|k| {
            let t = a0 + sweep * k as f64 / chords as f64;
            (ux + r * t.cos(), uy + r * t.sin())
        })
        .collect();
    (points, sag)
}

// ─── The board model both sources fill ───────────────────────────────────────

#[derive(Debug, Clone)]
struct Fill {
    layer: String,
    zone: String,
    region: Region,
}

#[derive(Debug, Clone)]
struct Pad {
    reference: String,
    number: String,
    net: Option<String>,
    center: P,
    /// Copper layers this entry has copper on: all of the pad's, or those
    /// whose land is `outline` when the pad's stack differs by layer.
    layers: Vec<String>,
    /// Drawn outside the copper, for clearance.
    outline: Vec<P>,
    /// Drawn inside the copper, for what touches it.
    contact: Vec<P>,
    /// The centre of this entry's land, in copper: the pad position moved by
    /// the land's offset. A track starts here.
    land_center: P,
    bbox: BBox,
    /// Whether `outline` only encloses the land. Read from a saved board only.
    enclosed: bool,
    /// Whether it has its land on each of `layers`, as a via's `flash`. Read
    /// from a saved board only.
    flash: Vec<(String, Flash)>,
    /// Radius of its drill, plated or not.
    hole_r: Option<f64>,
    /// Half the narrower side of its drill, less than `hole_r` for a slot. Read
    /// from a saved board only.
    slot_r: Option<f64>,
    /// A pad whose land differs by layer is one entry per land; its entries
    /// share this id and are one conductor through the hole.
    stack: Option<usize>,
}

impl Pad {
    fn label(&self) -> String {
        format!("{}.{}", self.reference, self.number)
    }

    fn on(&self, layer: &str) -> bool {
        self.layers.iter().any(|l| l == layer)
    }

    /// Whether it has its land on `layer`; `Yes` where that was not read.
    fn flash_on(&self, layer: &str) -> Flash {
        let mut flash = self.flash.iter();
        flash
            .find(|(l, _)| l == layer)
            .map_or(Flash::Yes, |(_, flash)| *flash)
    }

    /// Whether `other` is an entry of the same pad.
    fn same_pad(&self, other: &Pad) -> bool {
        self.stack.is_some() && self.stack == other.stack
    }
}

#[derive(Debug, Clone)]
struct Track {
    a: P,
    b: P,
    half_width: f64,
    /// How far the true copper may reach beyond this straight piece: an arc
    /// track's chord error, 0 for a straight track. Clearance adds it.
    sag: f64,
    layer: String,
    net: Option<String>,
}

/// An arc track as the straight pieces the model holds.
fn arc_tracks(
    start: P,
    mid: P,
    end: P,
    width: f64,
    layer: &str,
    net: Option<String>,
) -> Vec<Track> {
    let (points, sag) = arc_chords(start, mid, end);
    points
        .windows(2)
        .map(|pair| Track {
            a: pair[0],
            b: pair[1],
            half_width: width / 2.0,
            sag,
            layer: layer.to_string(),
            net: net.clone(),
        })
        .collect()
}

/// Whether a via has copper on one layer of its drill's span. KiCad can leave
/// a layer nothing connects to bare; the hole stays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flash {
    Yes,
    No,
    /// Bare unless a track, pad or via of its net joins it on that layer,
    /// which makes KiCad flash it there. A zone does not: KiCad flashes a
    /// layer for a zone only when the zone reaches the hole, which it records
    /// at fill time, so a layer it flashed for a zone reads as `Yes`.
    IfJoined,
}

#[derive(Debug, Clone)]
struct Via {
    at: P,
    /// Copper radius on each of `layers`, in order: a via's pad stack can
    /// give each layer its own diameter.
    radii: Vec<f64>,
    /// Whether it has that copper, on each of `layers`, in order. Only what
    /// joins the via reads it: clearance keeps to the copper KiCad can put
    /// back when something connects there.
    flash: Vec<Flash>,
    drill_r: f64,
    layers: Vec<String>,
    net: Option<String>,
    /// Its KIID, on a live board.
    id: Option<String>,
}

impl Via {
    /// A via of one diameter on every layer it spans.
    fn uniform(at: P, r: f64, drill_r: f64, layers: Vec<String>, net: Option<String>) -> Self {
        Via {
            at,
            radii: vec![r; layers.len()],
            flash: vec![Flash::Yes; layers.len()],
            drill_r,
            layers,
            net,
            id: None,
        }
    }

    /// Its copper radius on `layer`, or `None` off its span.
    fn r_on(&self, layer: &str) -> Option<f64> {
        self.layers
            .iter()
            .position(|l| l == layer)
            .and_then(|i| self.radii.get(i).copied())
    }

    /// Whether it has copper on `layer`; `Yes` off its span, where `r_on`
    /// already answers.
    fn flash_on(&self, layer: &str) -> Flash {
        self.layers
            .iter()
            .position(|l| l == layer)
            .and_then(|i| self.flash.get(i).copied())
            .unwrap_or(Flash::Yes)
    }

    /// Its copper radius on `layer` where something can join it there: `r_on`
    /// less the layers KiCad leaves bare whatever connects.
    fn r_joinable(&self, layer: &str) -> Option<f64> {
        self.r_on(layer)
            .filter(|_| self.flash_on(layer) != Flash::No)
    }

    /// Its largest copper radius: what a through via, on every layer, must
    /// keep clear of.
    fn r_max(&self) -> f64 {
        self.radii.iter().copied().fold(0.0, f64::max)
    }

    /// Its largest joinable copper radius on a layer it shares with `layers`.
    fn r_shared(&self, layers: &[String]) -> Option<f64> {
        layers
            .iter()
            .filter_map(|l| self.r_joinable(l))
            .reduce(f64::max)
    }
}

/// A straight piece of the board's edge (Edge.Cuts), and how far the true
/// edge may be from it: an arc's chord error.
#[derive(Debug, Clone)]
struct Edge {
    a: P,
    b: P,
    sag: f64,
}

/// The edges of a closed or open chain of points.
fn chain_edges(points: &[P], closed: bool, sag: f64) -> Vec<Edge> {
    let mut edges: Vec<Edge> = points
        .windows(2)
        .map(|w| Edge {
            a: w[0],
            b: w[1],
            sag,
        })
        .collect();
    if closed && points.len() > 2 {
        edges.push(Edge {
            a: points[points.len() - 1],
            b: points[0],
            sag,
        });
    }
    edges
}

/// A circle's edge as chords within [`ARC_TOLERANCE_MM`].
fn circle_edges(center: P, r: f64) -> Vec<Edge> {
    let n = 4 * quarter_steps(r);
    let points: Vec<P> = (0..n)
        .map(|k| {
            let t = std::f64::consts::TAU * k as f64 / n as f64;
            (center.0 + r * t.cos(), center.1 + r * t.sin())
        })
        .collect();
    let sag = r * (1.0 - (std::f64::consts::PI / n as f64).cos());
    chain_edges(&points, true, sag)
}

/// A rectangle's edge, its corners rounded by `radius` (0 for square).
fn rect_edges(a: P, b: P, radius: f64) -> Vec<Edge> {
    let (w, h) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
    let center = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    // Inscribed: its chords are inside the true corner arcs, by at most
    // the arc tolerance, which each edge carries.
    let ring: Vec<P> = rounded_rect_inside(w, h, radius)
        .into_iter()
        .map(|(x, y)| (center.0 + x, center.1 + y))
        .collect();
    let sag = if radius > 0.0 { ARC_TOLERANCE_MM } else { 0.0 };
    chain_edges(&ring, true, sag)
}

/// The inside of a filled copper shape (`gr_poly`, a filled rectangle or
/// circle, a footprint's alike), of any net or none. Its outline is read as
/// tracks of its stroke width.
#[derive(Debug, Clone)]
struct Area {
    layer: String,
    ring: Vec<P>,
    bbox: BBox,
    net: Option<String>,
}

#[derive(Debug, Clone)]
struct Keepout {
    layers: Vec<String>,
    ring: Vec<P>,
    bbox: BBox,
    vias: bool,
    tracks: bool,
}

#[derive(Debug, Clone, Default)]
struct Model {
    /// Copper layers in stack order, F.Cu first.
    copper: Vec<String>,
    /// Filled pieces of the requested net's zones.
    fills: Vec<Fill>,
    pads: Vec<Pad>,
    tracks: Vec<Track>,
    vias: Vec<Via>,
    keepouts: Vec<Keepout>,
    /// The board's edge, outline and cut-outs, as straight pieces.
    edges: Vec<Edge>,
    /// Every net the board's items name.
    nets: BTreeSet<String>,
    /// Zones of the requested net, and the unfilled ones among them.
    net_zones: Vec<String>,
    unfilled_zones: Vec<String>,
    /// Items dropped as unreadable, by kind.
    skipped: BTreeMap<&'static str, usize>,
    /// Pads whose outline is an approximation, by reason.
    approximated: BTreeMap<&'static str, usize>,
    /// Filled copper shapes, as areas.
    areas: Vec<Area>,
    /// Visible text, text boxes and dimensions on copper layers. Their extent
    /// is KiCad's font layout, which is not reproduced here, so they are
    /// counted and left to DRC.
    copper_text: usize,
}

impl Model {
    fn skip(&mut self, what: &'static str) {
        *self.skipped.entry(what).or_default() += 1;
    }

    fn on_copper(&self, layer: &str) -> bool {
        self.copper.iter().any(|c| c == layer)
    }

    /// A copper shape on `layer`: its outline `edges` as tracks of
    /// `stroke_width`, and its inside as an area when `filled` (a closed
    /// outline only). `None` edges, a shape that does not read, is a skipped
    /// `copper shape`.
    fn push_copper_shape(
        &mut self,
        layer: &str,
        edges: Option<Vec<Edge>>,
        stroke_width: Option<f64>,
        filled: bool,
        closed: bool,
        net: Option<String>,
    ) {
        let (Some(edges), Some(width)) =
            (edges, stroke_width.filter(|w| w.is_finite() && *w >= 0.0))
        else {
            self.skip("copper shape");
            return;
        };
        if filled && closed && edges.len() >= 3 {
            let ring: Vec<P> = edges.iter().map(|e| e.a).collect();
            let bbox = BBox::of(ring.iter().copied()).expect("ring has points");
            self.areas.push(Area {
                layer: layer.to_string(),
                ring,
                bbox,
                net: net.clone(),
            });
        }
        self.tracks.extend(edges.into_iter().map(|e| Track {
            a: e.a,
            b: e.b,
            half_width: width / 2.0,
            sag: e.sag,
            layer: layer.to_string(),
            net: net.clone(),
        }));
    }

    fn approximate(&mut self, what: &'static str) {
        *self.approximated.entry(what).or_default() += 1;
    }

    /// Add a pad: `base` with its layers, and `land_of(layer)` the index into
    /// `lands` of each layer's land. Layers that share a land are one entry;
    /// a pad with more than one land is one entry per land, sharing a stack
    /// id. A pad on no copper layer (an unplated hole) is one entry with
    /// `lands[0]`. Two stack entries with equal lands are one land, unless
    /// `distinct[i]`: a custom land is only its anchor until KiCad's outline
    /// for its own layer replaces it, so two of them are not known equal.
    /// Returns each entry's land index and model index.
    fn push_pad(
        &mut self,
        base: Pad,
        angle_deg: f64,
        lands: &[Land],
        distinct: &[bool],
        land_of: impl Fn(&str) -> usize,
    ) -> Vec<(usize, usize)> {
        let distinct = |i: usize| distinct.get(i).copied().unwrap_or(false);
        let mut by_land: Vec<(usize, Vec<String>)> = Vec::new();
        for layer in &base.layers {
            let index = land_of(layer).min(lands.len() - 1);
            let index = if distinct(index) {
                index
            } else {
                lands
                    .iter()
                    .enumerate()
                    .position(|(i, l)| !distinct(i) && *l == lands[index])
                    .unwrap_or(index)
            };
            match by_land.iter_mut().find(|(i, _)| *i == index) {
                Some((_, layers)) => layers.push(layer.clone()),
                None => by_land.push((index, vec![layer.clone()])),
            }
        }
        if by_land.is_empty() {
            by_land.push((0, Vec::new()));
        }
        let stack = (by_land.len() > 1).then_some(self.pads.len());
        let mut pushed = Vec::new();
        for (index, layers) in by_land {
            let land = &lands[index];
            let (outline, contact) = land.outlines(base.center, angle_deg);
            let bbox = BBox::of(outline.iter().copied()).expect("pad outline has points");
            let (ox, oy) = rotate(land.offset.0, land.offset.1, angle_deg);
            pushed.push((index, self.pads.len()));
            self.pads.push(Pad {
                layers,
                outline,
                contact,
                land_center: (base.center.0 + ox, base.center.1 + oy),
                bbox,
                stack,
                ..base.clone()
            });
        }
        pushed
    }
}

/// Stack order of a copper layer name: F.Cu, In1.Cu … In30.Cu, B.Cu.
fn copper_rank(name: &str) -> u32 {
    match name {
        "F.Cu" => 0,
        "B.Cu" => 1000,
        other => other
            .strip_prefix("In")
            .and_then(|rest| rest.strip_suffix(".Cu"))
            .and_then(|n| n.parse().ok())
            .unwrap_or(999),
    }
}

/// The board's copper layers from `start` to `end` inclusive.
fn span(copper: &[String], start: &str, end: &str) -> Vec<String> {
    let (lo, hi) = {
        let (a, b) = (copper_rank(start), copper_rank(end));
        (a.min(b), a.max(b))
    };
    copper
        .iter()
        .filter(|l| (lo..=hi).contains(&copper_rank(l)))
        .cloned()
        .collect()
}

/// Expand a layer list as KiCad writes it (`*.Cu`, `F&B.Cu`, names) to the
/// board's copper layers it covers.
fn expand_copper(copper: &[String], names: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in names {
        match *name {
            "*.Cu" => out.extend(copper.iter().cloned()),
            "F&B.Cu" => out.extend(
                copper
                    .iter()
                    .filter(|l| *l == "F.Cu" || *l == "B.Cu")
                    .cloned(),
            ),
            other if copper.iter().any(|l| l == other) => out.push(other.to_string()),
            _ => {}
        }
    }
    out.sort_by_key(|l| copper_rank(l));
    out.dedup();
    out
}

// ─── Reading the saved board ─────────────────────────────────────────────────

fn net_table(tree: &SexpNode) -> HashMap<String, String> {
    tree.find_all("net")
        .into_iter()
        .filter_map(|n| {
            Some((
                copperpour_sexp::net::net_id(n)?.to_string(),
                copperpour_sexp::net::net_name(n)?.to_string(),
            ))
        })
        .collect()
}

fn item_net(item: &SexpNode, table: &HashMap<String, String>) -> Option<String> {
    let node = item.find("net")?;
    if let Some(name) = copperpour_sexp::net::net_name(node) {
        return (!name.is_empty()).then(|| name.to_string());
    }
    let id = copperpour_sexp::net::net_id(node)?;
    match table.get(id) {
        _ if id == "0" => None,
        Some(name) if !name.is_empty() => Some(name.clone()),
        Some(_) => None,
        None => Some(id.to_string()),
    }
}

/// A saved pad's optional `(offset x y)` or `(rect_delta x y)`: (0, 0) when
/// it is absent, `None` when it is there but not two finite numbers, so the
/// pad is skipped rather than drawn at the wrong place.
fn saved_vector(node: Option<&SexpNode>) -> Option<P> {
    node.map_or(Some((0.0, 0.0)), SexpNode::finite_pair)
}

/// Whether a pad's size, as written, is a drawable one: both sides finite and
/// above zero. Checked before a circle's size becomes its width twice, so a
/// bad height is not hidden.
fn drawable_size((w, h): P) -> bool {
    w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0
}

fn str_children(node: &SexpNode) -> Vec<&str> {
    node.children()
        .map(|c| c.iter().skip(1).filter_map(SexpNode::as_str).collect())
        .unwrap_or_default()
}

/// The points of a `(pts …)` list, arcs flattened.
fn pts_ring(pts: &SexpNode) -> Option<Vec<P>> {
    let mut ring = Vec::new();
    for child in pts.children()?.iter().skip(1) {
        match child.head() {
            Some("xy") => ring.push(child.finite_pair()?),
            Some("arc") => {
                let (points, _) = arc_chords(
                    child.find("start")?.finite_pair()?,
                    child.find("mid")?.finite_pair()?,
                    child.find("end")?.finite_pair()?,
                );
                ring.extend(points);
            }
            _ => return None,
        }
    }
    (ring.len() >= 3).then_some(ring)
}

/// The chord error a polygon's edges carry: none for straight sides only,
/// else its arcs' largest, at least [`ARC_TOLERANCE_MM`]. An arc capped at
/// [`MAX_ARC_CHORDS`] (a radius of hundreds of mm) has more.
fn polygon_sag(arcs: Option<f64>) -> f64 {
    arcs.map_or(0.0, |sag| sag.max(ARC_TOLERANCE_MM))
}

fn most_sag(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// The largest chord error of the arcs in `pts`, as [`pts_ring`] flattens
/// them; `Some(None)` when it has none, `None` when an arc does not read.
fn pts_arc_sag(pts: &SexpNode) -> Option<Option<f64>> {
    let mut most = None;
    for child in pts.children()?.iter().skip(1) {
        if child.head() == Some("arc") {
            let (_, sag) = arc_chords(
                child.find("start")?.finite_pair()?,
                child.find("mid")?.finite_pair()?,
                child.find("end")?.finite_pair()?,
            );
            most = most_sag(most, Some(sag));
        }
    }
    Some(most)
}

/// [`pts_arc_sag`] for a live polyline, as [`polyline_ring`] flattens it.
fn polyline_arc_sag(line: &kiapi::common::types::PolyLine) -> Option<Option<f64>> {
    use kiapi::common::types::poly_line_node::Geometry;
    let mut most = None;
    for node in &line.nodes {
        if let Some(Geometry::Arc(arc)) = node.geometry.as_ref() {
            let (_, sag) = arc_chords(
                v2(arc.start.as_ref())?,
                v2(arc.mid.as_ref())?,
                v2(arc.end.as_ref())?,
            );
            most = most_sag(most, Some(sag));
        }
    }
    Some(most)
}

fn parse_board(content: &str) -> anyhow::Result<SexpNode> {
    parse_sexp(content).map_err(|error| anyhow::anyhow!("board S-expression is malformed: {error}"))
}

fn saved_model(content: &str, net: &str) -> anyhow::Result<Model> {
    tree_model(&parse_board(content)?, net)
}

/// [`saved_model`] of a board already parsed.
fn tree_model(tree: &SexpNode, net: &str) -> anyhow::Result<Model> {
    anyhow::ensure!(
        tree.head() == Some("kicad_pcb"),
        "saved file is not a kicad_pcb document"
    );
    let table = net_table(tree);
    let mut model = Model::default();
    let stack = copperpour_sexp::layers::layers(tree);
    model.copper = copperpour_sexp::layers::copper(&stack)
        .into_iter()
        .map(|l| l.name.clone())
        .collect();
    model.copper.sort_by_key(|l| copper_rank(l));
    model.nets = copperpour_sexp::net::collect_net_keys(tree)
        .into_iter()
        .collect();

    let footprint_frame = copperpour_sexp::board::footprint_zones_in_footprint_frame(tree);
    for fp in copperpour_sexp::board::footprints(tree) {
        read_saved_footprint(&mut model, fp, &table, net, footprint_frame);
    }

    let tracks = copperpour_sexp::board::tracks(tree);
    for _ in 0..tracks.skipped {
        model.skip("track");
    }
    for t in tracks.items {
        model.tracks.push(Track {
            a: (t.x1, t.y1),
            b: (t.x2, t.y2),
            half_width: t.width / 2.0,
            sag: 0.0,
            layer: t.layer,
            net: t.net,
        });
    }
    for arc in tree.find_all("arc") {
        let parsed = (|| {
            let ends = (
                arc.find("start")?.finite_pair()?,
                arc.find("mid")?.finite_pair()?,
                arc.find("end")?.finite_pair()?,
            );
            let width = arc
                .find_f64("width")
                .filter(|w| w.is_finite() && *w > 0.0)?;
            Some((ends, width, arc.find_str("layer")?.to_string()))
        })();
        let Some(((start, mid, end), width, layer)) = parsed else {
            model.skip("arc");
            continue;
        };
        let net = item_net(arc, &table);
        model
            .tracks
            .extend(arc_tracks(start, mid, end, width, &layer, net));
    }

    for via in tree.find_all("via") {
        match saved_via(&model.copper, via, &table) {
            Some(v) => model.vias.push(v),
            None => model.skip("via"),
        }
    }

    for zone in tree.find_all("zone") {
        read_saved_zone(&mut model, zone, &table, net, Outline::Board);
    }
    for node in tree.children().unwrap_or(&[]) {
        read_saved_graphic(&mut model, node, "gr_", &|p| p, &table);
    }
    Ok(model)
}

/// One board graphic, `gr_…` on the board or `fp_…` in a footprint. On
/// Edge.Cuts it is added to the board's edge; on a copper layer it is copper
/// other nets keep clear of (a shape) or that is counted and left to DRC (text,
/// a text box, a dimension, a footprint's visible field). `place` turns its
/// points into board coordinates (a footprint writes its graphics in its own
/// frame). A shape it cannot read (a Bézier curve) is a skipped `board edge`
/// or `copper shape`.
fn read_saved_graphic(
    model: &mut Model,
    node: &SexpNode,
    prefix: &str,
    place: &dyn Fn(P) -> P,
    table: &HashMap<String, String>,
) {
    let Some(head) = node.head() else {
        return;
    };
    let layer = node.find_str("layer");
    let copper = layer.is_some_and(|l| model.on_copper(l));
    let kind = head.strip_prefix(prefix);
    let text = matches!(kind, Some("text" | "text_box"))
        || head == "dimension"
        || prefix == "fp_" && head == "property";
    if text {
        if copper && !saved_hidden(node) {
            model.copper_text += 1;
        }
        return;
    }
    let Some(kind) = kind else {
        return;
    };
    if layer == Some("Edge.Cuts") {
        match saved_outline(node, kind, place) {
            Some((edges, _)) => model.edges.extend(edges),
            None => model.skip("board edge"),
        }
    } else if copper {
        let outline = saved_outline(node, kind, place);
        let closed = outline.as_ref().is_some_and(|(_, closed)| *closed);
        let width = node
            .find("stroke")
            .and_then(|s| s.find_f64("width"))
            .or_else(|| node.find_f64("width"))
            .or(Some(0.0));
        // `yes` (KiCad 9 on), `solid` before it, and hatched fills, which are
        // copper too: anything but none.
        let filled = node
            .find_str("fill")
            .is_some_and(|f| !matches!(f, "no" | "none" | "false"));
        model.push_copper_shape(
            layer.expect("copper layer"),
            outline.map(|(edges, _)| edges),
            width,
            filled,
            closed,
            item_net(node, table),
        );
    }
}

/// Whether a saved text or field is hidden: `(hide yes)` or a bare `hide`,
/// on it or in its `(effects …)`, as KiCad has written it over the years.
fn saved_hidden(node: &SexpNode) -> bool {
    let flagged = |n: &SexpNode| {
        n.children().unwrap_or_default().iter().any(|c| {
            c.as_str() == Some("hide")
                || c.head() == Some("hide")
                    && !matches!(c.get(1).and_then(|v| v.as_str()), Some("no" | "false"))
        })
    };
    flagged(node) || node.find("effects").is_some_and(flagged)
}

/// A saved graphic's outline as straight pieces in board coordinates, and
/// whether it is closed; `None` for a shape it cannot read (a Bézier curve).
fn saved_outline(node: &SexpNode, kind: &str, place: &dyn Fn(P) -> P) -> Option<(Vec<Edge>, bool)> {
    let at = |key: &str| node.find(key).and_then(SexpNode::finite_pair);
    match kind {
        "line" => Some((
            chain_edges(&[place(at("start")?), place(at("end")?)], false, 0.0),
            false,
        )),
        "arc" => {
            let (points, sag) =
                arc_chords(place(at("start")?), place(at("mid")?), place(at("end")?));
            Some((chain_edges(&points, false, sag), false))
        }
        "circle" => {
            let center = at("center")?;
            let r = dist(center, at("end")?);
            Some((circle_edges(place(center), r), true))
        }
        "rect" => {
            let (a, b) = (at("start")?, at("end")?);
            let radius = node.find_f64("radius").unwrap_or(0.0).max(0.0);
            let edges = rect_edges(a, b, radius)
                .into_iter()
                .map(|e| Edge {
                    a: place(e.a),
                    b: place(e.b),
                    sag: e.sag,
                })
                .collect();
            Some((edges, true))
        }
        "poly" => {
            let pts = node.find("pts")?;
            let ring: Vec<P> = pts_ring(pts)?.into_iter().map(place).collect();
            Some((
                chain_edges(&ring, true, polygon_sag(pts_arc_sag(pts)?)),
                true,
            ))
        }
        "ellipse" | "ellipse_arc" => {
            let closed = kind == "ellipse";
            let (mut points, sag) = Ellipse::read(node)?
                .placed(place)
                .chords(ARC_TOLERANCE_MM, MAX_ARC_CHORDS);
            if closed {
                points.pop(); // The first point again.
            }
            Some((chain_edges(&points, closed, sag), closed))
        }
        _ => None,
    }
}

/// A saved via: its drill spans `(layers …)`, and its copper diameter is
/// `(size …)` on F.Cu and every layer its `(padstack …)` does not name, or
/// that layer's own `(size …)` (`"Inner"` for every inner layer in
/// front/inner/back mode), as KiCad writes a via whose diameter differs by
/// layer.
fn saved_via(copper: &[String], via: &SexpNode, table: &HashMap<String, String>) -> Option<Via> {
    let at = via.find("at")?.finite_pair()?;
    let positive = |v: f64| v.is_finite() && v > 0.0;
    let size = via.find_f64("size").filter(|v| positive(*v))?;
    let drill = via.find_f64("drill").filter(|v| positive(*v))?;
    let ends = str_children(via.find("layers")?);
    let layers = span(copper, ends.first()?, ends.last()?);
    let stack = via.find("padstack");
    let inner_mode = stack.and_then(|s| s.find_str("mode")) == Some("front_inner_back");
    let mut sizes: Vec<(String, f64)> = Vec::new();
    for entry in stack.map(|s| s.find_all("layer")).unwrap_or_default() {
        let name = entry.get(1)?.as_str()?;
        let d = entry.find_f64("size").filter(|v| positive(*v))?;
        sizes.push((name.to_string(), d));
    }
    let size_on = |layer: &str| {
        let named = |n: &str| sizes.iter().find(|(l, _)| l == n).map(|(_, d)| *d);
        named(layer)
            .or_else(|| {
                (inner_mode && layer != "F.Cu" && layer != "B.Cu")
                    .then(|| named("Inner"))
                    .flatten()
            })
            .unwrap_or(size)
    };
    Some(Via {
        at,
        radii: layers.iter().map(|l| size_on(l) / 2.0).collect(),
        flash: saved_flash(via, &layers),
        drill_r: drill / 2.0,
        layers,
        net: item_net(via, table),
        id: None,
    })
}

/// Which layers of a saved via's span hold copper, read as KiCad's parser
/// sets them, the later clause winning. Every layer, unless the via removes
/// unconnected layers (`remove_unused_layers`). Then the ends stay with
/// `keep_end_layers`, and so do the layers `zone_layer_connections` names,
/// the ones a zone reached the hole on at the last fill; the rest are bare
/// unless something joins them. `start_end_only` keeps the ends alone. A via
/// that removes layers but records no `zone_layer_connections` (a file older
/// than KiCad 8) does not say which zones flashed it, so it keeps them all.
fn saved_flash(via: &SexpNode, layers: &[String]) -> Vec<Flash> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        KeepAll,
        RemoveAll,
        KeepEnds,
        EndsOnly,
    }
    let mut mode = Mode::KeepAll;
    let mut zone_layers: Option<Vec<&str>> = None;
    for clause in via.children().unwrap_or_default() {
        let set = || match clause.children().unwrap_or_default() {
            [_] => Some(true),
            [_, value] => match value.as_str() {
                Some("yes" | "true") => Some(true),
                Some("no" | "false") => Some(false),
                _ => None,
            },
            _ => None,
        };
        match (clause.head(), set()) {
            (Some("remove_unused_layers"), Some(on)) => {
                mode = if on { Mode::RemoveAll } else { Mode::KeepAll };
            }
            (Some("keep_end_layers"), Some(on)) => {
                mode = if on { Mode::KeepEnds } else { Mode::RemoveAll };
            }
            (Some("start_end_only"), Some(true)) => mode = Mode::EndsOnly,
            (Some("zone_layer_connections"), _) => {
                zone_layers = Some(str_children(clause));
            }
            _ => {}
        }
    }
    let last = layers.len().saturating_sub(1);
    (0..layers.len())
        .map(|i| {
            let end = i == 0 || i == last;
            match (mode, zone_layers.as_ref()) {
                (Mode::KeepAll, _) => Flash::Yes,
                (Mode::EndsOnly, _) if end => Flash::Yes,
                (Mode::EndsOnly, _) => Flash::No,
                (Mode::KeepEnds, _) if end => Flash::Yes,
                (_, None) => Flash::Yes,
                (_, Some(named)) if named.contains(&layers[i].as_str()) => Flash::Yes,
                _ => Flash::IfJoined,
            }
        })
        .collect()
}

/// `footprint_frame`: the board writes the footprint's zone outlines in its
/// frame ([`copperpour_sexp::board::FOOTPRINT_FRAME_ZONES_VERSION`]).
fn read_saved_footprint(
    model: &mut Model,
    fp: &SexpNode,
    table: &HashMap<String, String>,
    net: &str,
    footprint_frame: bool,
) {
    // `(at x y [rot])`, or KiCad 10.99's `(transform …)`. A position beyond
    // the board's range does not read either: what it would place is skipped
    // and counted rather than drawn kilometres away.
    let root = copperpour_sexp::board::footprint_placement(fp)
        .ok()
        .filter(|&(x, y, _)| {
            super::pcb_board_outline::board_coordinate_nm(x).is_some()
                && super::pcb_board_outline::board_coordinate_nm(y).is_some()
        });
    let reference = copperpour_sexp::board::footprint_reference(fp).unwrap_or_default();
    for pad in fp.find_all("pad") {
        let parsed = (|| {
            let (fx, fy, frot) = root?;
            let number = pad.get(1)?.as_str()?.to_string();
            let kind = pad.get(2)?.as_str()?;
            let shape_name = pad.get(3)?.as_str()?;
            let at = pad.find("at")?;
            let (lx, ly) = (at.get_f64(1)?, at.get_f64(2)?);
            // A pad's own angle is written absolute, footprint turn included.
            let angle = at.get_f64(3).unwrap_or(0.0);
            let center = copperpour_sexp::geometry::transform_pad(lx, ly, fx, fy, frot);
            let size = pad.find("size")?;
            let (w, h) = (size.get_f64(1)?, size.get_f64(2)?);
            let drill = pad.find("drill");
            let hole_r = drill.and_then(|d| {
                let values: Vec<f64> = d
                    .children()?
                    .iter()
                    .skip(1)
                    .filter_map(|c| c.as_str().and_then(|s| s.parse::<f64>().ok()))
                    .collect();
                values
                    .into_iter()
                    .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
            });
            let offset = saved_vector(drill.and_then(|d| d.find("offset")))?;
            let layer_node = pad.find("layers")?;
            let layers = if kind == "np_thru_hole" {
                Vec::new()
            } else {
                expand_copper(&model.copper, &str_children(layer_node))
            };
            Some((
                number,
                shape_name,
                center,
                angle,
                (w, h),
                hole_r,
                offset,
                layers,
            ))
        })();
        let Some((number, shape_name, center, angle, size, hole_r, offset, layers)) = parsed else {
            model.skip("pad");
            continue;
        };
        // The front land, then each `(layer …)` of a `(padstack …)`: KiCad
        // writes the front copper on the pad itself and the others, where
        // they differ, in its pad stack ("Inner" for every inner layer in
        // front/inner/back mode).
        let mut reasons = BTreeSet::new();
        let Some(front) = saved_land(pad, shape_name, size, offset, &mut reasons) else {
            model.skip("pad");
            continue;
        };
        let mut lands = vec![front];
        let mut names: Vec<String> = vec![String::new()];
        let stack = pad.find("padstack");
        let inner_mode = stack.and_then(|s| s.find_str("mode")) == Some("front_inner_back");
        let mut unreadable = false;
        for entry in stack.map(|s| s.find_all("layer")).unwrap_or_default() {
            let land = (|| {
                let name = entry.get(1)?.as_str()?;
                let shape = entry.find_str("shape")?;
                // Its own size and offset where it writes them, read or
                // refused, never replaced by the pad's.
                let size = match entry.find("size") {
                    Some(s) => (s.get_f64(1)?, s.get_f64(2)?),
                    None => size,
                };
                let offset = saved_vector(entry.find("offset"))?;
                Some((name, saved_land(entry, shape, size, offset, &mut reasons)?))
            })();
            match land {
                Some((name, land)) => {
                    names.push(name.to_string());
                    lands.push(land);
                }
                None => unreadable = true,
            }
        }
        if unreadable {
            model.skip("pad");
            continue;
        }
        let enclosed = !reasons.is_empty();
        for reason in reasons {
            model.approximate(reason);
        }
        let land_of = |layer: &str| {
            names
                .iter()
                .position(|n| n == layer)
                .or_else(|| {
                    (inner_mode && layer != "F.Cu" && layer != "B.Cu")
                        .then(|| names.iter().position(|n| n == "Inner"))
                        .flatten()
                })
                .unwrap_or(0)
        };
        let base = Pad {
            reference: reference.clone(),
            number,
            net: item_net(pad, table),
            enclosed,
            flash: layers
                .iter()
                .cloned()
                .zip(saved_flash(pad, &layers))
                .collect(),
            center,
            layers,
            outline: Vec::new(),
            contact: Vec::new(),
            land_center: center,
            bbox: BBox::of([center]).expect("point"),
            hole_r: hole_r.map(|d| d / 2.0),
            slot_r: pad
                .find("drill")
                .and_then(SexpNode::children)
                .and_then(|drill| {
                    let sides = drill.iter().skip(1);
                    let sides = sides.filter_map(|side| side.as_str()?.parse::<f64>().ok());
                    sides.reduce(f64::min)
                })
                .map(|d| d / 2.0),
            stack: None,
        };
        model.push_pad(base, angle, &lands, &[], land_of);
    }
    // Rule areas (and zones) a footprint owns: KiCad 10 writes their outlines
    // in board coordinates, KiCad 10.99 in the footprint's frame. Their fills
    // are in board coordinates in both.
    // An unreadable placement loses only a KiCad 10.99 outline: the fills
    // are still read.
    let place = root.map(|(fx, fy, frot)| {
        move |(x, y): P| copperpour_sexp::geometry::transform_pad(x, y, fx, fy, frot)
    });
    let outline = match (&place, footprint_frame) {
        (_, false) => Outline::Board,
        (Some(place), true) => Outline::Placed(place),
        (None, true) => Outline::Unplaced,
    };
    for zone in fp.find_all("zone") {
        read_saved_zone(model, zone, table, net, outline);
    }
    // Its Edge.Cuts graphics (a slot, a cut-out), copper shapes and copper
    // text, in its own frame. Without a placement, each shape that would have
    // counted is skipped; its copper text is still counted.
    for node in fp.children().unwrap_or(&[]) {
        match &place {
            Some(place) => read_saved_graphic(model, node, "fp_", place, table),
            None => skip_unplaced_graphic(model, node, table),
        }
    }
}

/// [`read_saved_graphic`] for a footprint whose placement does not read: an
/// Edge.Cuts or copper shape is a skipped `board edge` or `copper shape`
/// rather than one drawn at the wrong place. Text needs no placement.
fn skip_unplaced_graphic(model: &mut Model, node: &SexpNode, table: &HashMap<String, String>) {
    let shape = node
        .head()
        .and_then(|head| head.strip_prefix("fp_"))
        .is_some_and(|kind| !matches!(kind, "text" | "text_box"));
    if !shape {
        read_saved_graphic(model, node, "fp_", &|p| p, table);
        return;
    }
    match node.find_str("layer") {
        Some("Edge.Cuts") => model.skip("board edge"),
        Some(layer) if model.on_copper(layer) => model.skip("copper shape"),
        _ => {}
    }
}

/// One land of a saved pad. `node` is the pad, or one `(layer …)` of its
/// pad stack, holding that land's corner ratio, trapezoid delta and custom
/// primitives. An outline drawn larger than the copper adds its reason.
fn saved_land(
    node: &SexpNode,
    shape_name: &str,
    (w, h): P,
    offset: P,
    reasons: &mut BTreeSet<&'static str>,
) -> Option<Land> {
    if !drawable_size((w, h)) {
        return None;
    }
    let (shape, size) = match shape_name {
        "circle" => (PadShape::Circle, (w, w)),
        "rect" => (PadShape::Rect, (w, h)),
        "oval" => (PadShape::Oval, (w, h)),
        "roundrect" => (
            PadShape::RoundRect(node.find_f64("roundrect_rratio").unwrap_or(0.25)),
            (w, h),
        ),
        "trapezoid" => {
            reasons.insert("trapezoid pads drawn as their enclosing rectangle");
            let delta = saved_vector(node.find("rect_delta"))?;
            (PadShape::Rect, (w + delta.1.abs(), h + delta.0.abs()))
        }
        "chamfered_rect" => {
            reasons.insert("chamfered pads drawn as their rectangle");
            (PadShape::Rect, (w, h))
        }
        "custom" => {
            reasons.insert("custom pads drawn as the rectangle enclosing their primitives");
            custom_pad_extent(node, (w, h))
        }
        _ => return None,
    };
    Land {
        shape,
        size,
        offset,
    }
    .drawable()
}

/// The size of the rectangle, centred on the pad, that holds a custom pad's
/// anchor and every primitive (stroke width included).
fn custom_pad_extent(pad: &SexpNode, anchor: P) -> (PadShape, P) {
    let mut half_w = anchor.0 / 2.0;
    let mut half_h = anchor.1 / 2.0;
    if let Some(primitives) = pad.find("primitives") {
        fn visit(node: &SexpNode, half: &mut (f64, f64), width: f64) {
            let width = node.find_f64("width").unwrap_or(width);
            if let Some(children) = node.children() {
                for child in children {
                    match child.head() {
                        Some("xy" | "start" | "end" | "mid") => {
                            if let Some((x, y)) = child.finite_pair() {
                                half.0 = half.0.max(x.abs() + width / 2.0);
                                half.1 = half.1.max(y.abs() + width / 2.0);
                            }
                        }
                        Some(_) => visit(child, half, width),
                        None => {}
                    }
                }
            }
        }
        let mut half = (half_w, half_h);
        // A circle primitive gives its centre and a point on it: reach the
        // whole circle.
        for circle in primitives.find_all("gr_circle") {
            if let (Some(c), Some(e)) = (
                circle.find("center").and_then(SexpNode::finite_pair),
                circle.find("end").and_then(SexpNode::finite_pair),
            ) {
                let r = dist(c, e) + circle.find_f64("width").unwrap_or(0.0) / 2.0;
                half.0 = half.0.max(c.0.abs() + r);
                half.1 = half.1.max(c.1.abs() + r);
            }
        }
        // An arc primitive gives three points on it; between them it can
        // bulge further (a semicircle through 45°, 135° and 225° reaches 90°
        // and 180°). Reach every point along it, chord error included.
        for arc in primitives.find_all("gr_arc") {
            if let (Some(s), Some(m), Some(e)) = (
                arc.find("start").and_then(SexpNode::finite_pair),
                arc.find("mid").and_then(SexpNode::finite_pair),
                arc.find("end").and_then(SexpNode::finite_pair),
            ) {
                let (points, sag) = arc_chords(s, m, e);
                let reach = arc.find_f64("width").unwrap_or(0.0) / 2.0 + sag;
                for (x, y) in points {
                    half.0 = half.0.max(x.abs() + reach);
                    half.1 = half.1.max(y.abs() + reach);
                }
            }
        }
        // KiCad 11's ellipses give a centre and radii, not points.
        for node in primitives.children().unwrap_or_default() {
            if let Some(ellipse) = Ellipse::read(node) {
                let (x0, y0, x1, y1) = ellipse.bbox();
                let reach = node.find_f64("width").unwrap_or(0.0) / 2.0;
                half.0 = half.0.max(-x0 + reach).max(x1 + reach);
                half.1 = half.1.max(-y0 + reach).max(y1 + reach);
            }
        }
        visit(primitives, &mut half, 0.0);
        half_w = half.0;
        half_h = half.1;
    }
    (PadShape::Rect, (2.0 * half_w, 2.0 * half_h))
}

/// Where a saved zone's outline is written.
#[derive(Clone, Copy)]
enum Outline<'a> {
    /// Board coordinates: a board zone, or a footprint's before KiCad 10.99.
    Board,
    /// Its footprint's frame, placed by this.
    Placed(&'a dyn Fn(P) -> P),
    /// Its footprint's frame, whose placement does not read: the outline
    /// (a rule area's ring) is skipped, the fills, in board coordinates, are
    /// not.
    Unplaced,
}

/// What an answer calls `zone`: its name, or its UUID.
fn zone_label(zone: &SexpNode) -> String {
    zone.find_str("name")
        .filter(|name| !name.is_empty())
        .or_else(|| zone.find_str("uuid"))
        .unwrap_or("unnamed zone")
        .to_string()
}

/// Whether `zone` was filled when it was saved, if only with nothing.
fn zone_filled(zone: &SexpNode) -> bool {
    zone.find("filled_polygon").is_some()
        || zone
            .find("fill")
            .and_then(|fill| fill.get(1))
            .and_then(SexpNode::as_str)
            == Some("yes")
}

fn read_saved_zone(
    model: &mut Model,
    zone: &SexpNode,
    table: &HashMap<String, String>,
    net: &str,
    outline: Outline<'_>,
) {
    let layer_names: Vec<&str> = match zone.find("layers") {
        Some(node) => str_children(node),
        None => zone.find_str("layer").into_iter().collect(),
    };
    let layers = expand_copper(&model.copper, &layer_names);
    if let Some(keepout) = zone.find("keepout") {
        let forbids = |what: &str| keepout.find_str(what) == Some("not_allowed");
        let ring = zone
            .find("polygon")
            .and_then(|p| p.find("pts"))
            .and_then(pts_ring);
        let ring = match outline {
            Outline::Board => ring,
            Outline::Placed(place) => ring.and_then(|ring| {
                let placed: Vec<P> = ring.into_iter().map(place).collect();
                placed
                    .iter()
                    .all(|&(x, y)| x.is_finite() && y.is_finite())
                    .then_some(placed)
            }),
            Outline::Unplaced => {
                if forbids("vias") || forbids("tracks") {
                    model.skip("footprint rule area");
                }
                return;
            }
        };
        match ring {
            Some(ring) if forbids("vias") || forbids("tracks") => {
                let bbox = BBox::of(ring.iter().copied()).expect("ring has points");
                model.keepouts.push(Keepout {
                    layers,
                    ring,
                    bbox,
                    vias: forbids("vias"),
                    tracks: forbids("tracks"),
                });
            }
            Some(_) => {}
            None => model.skip("rule area"),
        }
        return;
    }
    if item_net(zone, table).as_deref() != Some(net) {
        return;
    }
    let label = zone_label(zone);
    model.net_zones.push(label.clone());
    if !zone_filled(zone) {
        model.unfilled_zones.push(label);
        return;
    }
    for filled in zone.find_all("filled_polygon") {
        let parsed = (|| {
            let layer = filled.find_str("layer")?.to_string();
            let ring = pts_ring(filled.find("pts")?)?;
            Some((layer, Region::new(vec![ring])?))
        })();
        match parsed {
            Some((layer, region)) => model.fills.push(Fill {
                layer,
                zone: label.clone(),
                region,
            }),
            None => model.skip("filled polygon"),
        }
    }
}

// ─── Reading the live board ──────────────────────────────────────────────────

fn v2(v: Option<&kiapi::common::types::Vector2>) -> Option<P> {
    v.map(|v| (nm_to_mm(v.x_nm), nm_to_mm(v.y_nm)))
}

fn layer_label(layer: i32) -> Option<&'static str> {
    kiapi::board::types::BoardLayer::try_from(layer)
        .ok()
        .and_then(layer_name)
}

fn polyline_ring(line: &kiapi::common::types::PolyLine) -> Option<Vec<P>> {
    use kiapi::common::types::poly_line_node::Geometry;
    let mut ring = Vec::new();
    for node in &line.nodes {
        match node.geometry.as_ref()? {
            Geometry::Point(p) => ring.push(v2(Some(p))?),
            Geometry::Arc(arc) => ring.extend(
                arc_chords(
                    v2(arc.start.as_ref())?,
                    v2(arc.mid.as_ref())?,
                    v2(arc.end.as_ref())?,
                )
                .0,
            ),
        }
    }
    (ring.len() >= 3).then_some(ring)
}

fn polygon_rings(polygon: &kiapi::common::types::PolygonWithHoles) -> Option<Vec<Vec<P>>> {
    let mut rings = vec![polyline_ring(polygon.outline.as_ref()?)?];
    for hole in &polygon.holes {
        rings.push(polyline_ring(hole)?);
    }
    Some(rings)
}

/// A custom land whose outline KiCad is asked for: the model entry, the pad
/// id, and the layer the land is defined on.
type CustomLand = (usize, String, kiapi::board::types::BoardLayer);

/// One land of a live pad stack. An outline drawn larger than the copper
/// adds its reason; a custom land is its anchor until KiCad's own outline
/// replaces it. `None` for a shape KiCad did not name.
fn live_land(
    copper: &kiapi::board::types::PadStackLayer,
    reasons: &mut BTreeSet<&'static str>,
) -> Option<(Land, bool)> {
    use kiapi::board::types::PadStackShape;
    let size = v2(copper.size.as_ref()).filter(|&s| drawable_size(s))?;
    let offset = v2(copper.offset.as_ref()).unwrap_or((0.0, 0.0));
    let mut custom = false;
    let (shape, size) = match PadStackShape::try_from(copper.shape).ok()? {
        PadStackShape::PssCircle => (PadShape::Circle, (size.0, size.0)),
        PadStackShape::PssRectangle => (PadShape::Rect, size),
        PadStackShape::PssOval => (PadShape::Oval, size),
        PadStackShape::PssRoundrect => (PadShape::RoundRect(copper.corner_rounding_ratio), size),
        PadStackShape::PssTrapezoid => {
            reasons.insert("trapezoid pads drawn as their enclosing rectangle");
            let delta = v2(copper.trapezoid_delta.as_ref()).unwrap_or((0.0, 0.0));
            (
                PadShape::Rect,
                (size.0 + delta.1.abs(), size.1 + delta.0.abs()),
            )
        }
        PadStackShape::PssChamferedrect => {
            reasons.insert("chamfered pads drawn as their rectangle");
            (PadShape::Rect, size)
        }
        PadStackShape::PssCustom => {
            custom = true;
            (PadShape::Rect, size)
        }
        PadStackShape::PssUnknown => return None,
    };
    let land = Land {
        shape,
        size,
        offset,
    }
    .drawable()?;
    Some((land, custom))
}

/// Add a live pad, one entry per land its stack gives its copper layers:
/// one land for every layer (`PST_NORMAL`), front, inner and back
/// (`PST_FRONT_INNER_BACK`, In1_Cu standing for every inner layer), or one
/// per layer (`PST_CUSTOM`). Returns its custom lands, or `None` when the
/// pad cannot be read.
fn live_pad(
    model: &mut Model,
    reference: &str,
    pad: &kiapi::board::types::Pad,
) -> Option<Vec<CustomLand>> {
    use kiapi::board::types::{BoardLayer, PadStackType, PadType};
    let center = v2(pad.position.as_ref())?;
    let stack = pad.pad_stack.as_ref()?;
    let npth = pad.r#type == PadType::PtNpth as i32;
    let names: Vec<&str> = stack
        .layers
        .iter()
        .filter_map(|l| layer_label(*l))
        .collect();
    let layers = if npth {
        Vec::new()
    } else {
        expand_copper(&model.copper, &names)
    };
    let hole_r = stack
        .drill
        .as_ref()
        .and_then(|d| v2(d.diameter.as_ref()))
        .map(|(x, y)| x.max(y) / 2.0)
        .filter(|r| *r > 0.0);
    let angle = stack.angle.as_ref().map_or(0.0, |a| a.value_degrees);
    let mut reasons = BTreeSet::new();
    let mut lands = Vec::new();
    let mut customs = Vec::new();
    let mut entry_layers = Vec::new();
    for copper in &stack.copper_layers {
        let (land, custom) = live_land(copper, &mut reasons)?;
        lands.push(land);
        customs.push(custom);
        entry_layers.push(copper.layer);
    }
    if lands.is_empty() {
        return None;
    }
    let mode = PadStackType::try_from(stack.r#type).unwrap_or(PadStackType::PstNormal);
    let land_of = |layer: &str| -> usize {
        let wanted = match mode {
            PadStackType::PstFrontInnerBack => match layer {
                "F.Cu" | "B.Cu" => layer,
                _ => "In1.Cu",
            },
            PadStackType::PstCustom => layer,
            _ => return 0,
        };
        entry_layers
            .iter()
            .position(|l| layer_label(*l) == Some(wanted))
            .unwrap_or(0)
    };
    for reason in reasons {
        model.approximate(reason);
    }
    let base = Pad {
        reference: reference.to_string(),
        number: pad.number.clone(),
        net: pad
            .net
            .as_ref()
            .map(|n| n.name.clone())
            .filter(|n| !n.is_empty()),
        center,
        layers,
        enclosed: false,
        flash: Vec::new(),
        outline: Vec::new(),
        contact: Vec::new(),
        land_center: center,
        bbox: BBox::of([center]).expect("point"),
        hole_r,
        slot_r: None,
        stack: None,
    };
    let id = pad
        .id
        .as_ref()
        .map(|id| id.value.clone())
        .unwrap_or_default();
    let pushed = model.push_pad(base, angle, &lands, &customs, land_of);
    Some(
        pushed
            .into_iter()
            .filter(|(land, _)| customs[*land])
            .filter_map(|(land, index)| {
                Some((
                    index,
                    id.clone(),
                    BoardLayer::try_from(entry_layers[land]).ok()?,
                ))
            })
            .collect(),
    )
}

fn live_model(
    client: &KiCadIpcClient,
    document: kiapi::common::types::DocumentSpecifier,
    net: &str,
) -> anyhow::Result<Model> {
    use kiapi::common::types::KiCadObjectType as Kind;
    let enabled = client.get_enabled_layers_in(document.clone())?;
    let mut model = Model {
        copper: enabled
            .layers
            .iter()
            .map(|l| l.name.clone())
            .filter(|n| copperpour_sexp::layers::is_copper_name(n))
            .collect(),
        ..Model::default()
    };
    model.copper.sort_by_key(|l| copper_rank(l));
    let items = client.get_items_of_types_in(
        document.clone(),
        &[
            Kind::KotPcbFootprint,
            Kind::KotPcbTrace,
            Kind::KotPcbArc,
            Kind::KotPcbVia,
            Kind::KotPcbZone,
            Kind::KotPcbShape,
            Kind::KotPcbText,
            Kind::KotPcbTextbox,
            Kind::KotPcbDimension,
        ],
    )?;
    let footprints = items
        .iter()
        .filter(|item| any_is(item, "kiapi.board.types.FootprintInstance"))
        .filter_map(|item| {
            kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()
        });
    let zone_frame = client.footprint_zone_frame(footprints)?;
    let mut custom: Vec<CustomLand> = Vec::new();
    for item in &items {
        live_item(&mut model, item, net, zone_frame, &mut custom);
    }
    // KiCad's own outline for each custom land, on the layer its shape is for.
    let mut by_layer: BTreeMap<i32, Vec<(usize, String)>> = BTreeMap::new();
    for (index, id, layer) in custom {
        by_layer.entry(layer as i32).or_default().push((index, id));
    }
    for (layer, pads) in by_layer {
        let layer = kiapi::board::types::BoardLayer::try_from(layer)?;
        let ids: Vec<String> = pads.iter().map(|(_, id)| id.clone()).collect();
        // A pad KiCad leaves out of its reply keeps its anchor and makes the
        // answer partial; the rest of the board is still read.
        let outlines = client.get_answered_pad_shapes_in(document.clone(), &ids, layer)?;
        apply_custom_outlines(&mut model, pads, &outlines);
    }
    // Which layers of the net's vias hold copper, as KiCad flashes them: a
    // layer it may leave bare, and does, joins nothing. A pair it does not
    // answer, or calls unknown, keeps its copper.
    let probed: Vec<(usize, String)> = model
        .vias
        .iter()
        .enumerate()
        .filter(|(_, v)| v.net.as_deref() == Some(net))
        .filter_map(|(i, v)| Some((i, v.id.clone()?)))
        .collect();
    if !probed.is_empty() {
        use copperpour_ipc::builders::{layer_from_name, try_layer_from_name};
        let layers = model
            .copper
            .iter()
            .map(|l| try_layer_from_name(l))
            .collect::<anyhow::Result<Vec<_>>>()?;
        let ids: Vec<String> = probed.iter().map(|(_, id)| id.clone()).collect();
        let presence = client.check_padstack_presence_in(document.clone(), &ids, &layers)?;
        for (i, id) in probed {
            let via = &mut model.vias[i];
            for (layer, flash) in via.layers.iter().zip(via.flash.iter_mut()) {
                let key = (id.clone(), layer_from_name(layer) as i32);
                if presence.get(&key)
                    == Some(&kiapi::board::commands::PadstackPresence::PspNotPresent)
                {
                    *flash = Flash::No;
                }
            }
        }
    }
    let names: BTreeSet<String> = model
        .pads
        .iter()
        .filter_map(|p| p.net.clone())
        .chain(model.tracks.iter().filter_map(|t| t.net.clone()))
        .chain(model.vias.iter().filter_map(|v| v.net.clone()))
        .collect();
    model.nets.extend(names);
    Ok(model)
}

/// Put KiCad's outline in place of each custom land's anchor. A land KiCad
/// gave no outline for, or one that does not convert, stays its anchor, which
/// the answer reports as an approximation.
fn apply_custom_outlines(
    model: &mut Model,
    lands: Vec<(usize, String)>,
    outlines: &HashMap<String, kiapi::common::types::PolygonWithHoles>,
) {
    for (index, id) in lands {
        let ring = outlines
            .get(&id)
            .and_then(polygon_rings)
            .and_then(|r| r.into_iter().next());
        if let Some(ring) = ring {
            let pad = &mut model.pads[index];
            pad.bbox = BBox::of(ring.iter().copied()).expect("ring has points");
            pad.contact = ring.clone();
            pad.outline = ring;
        } else {
            model.approximate("custom pads KiCad gave no outline for, drawn as their anchor");
        }
    }
}

/// One item of KiCad's reply decoded as `M`, or `None` with the item
/// counted as skipped: a message that does not decode is one unreadable
/// item, not a failed read of the rest.
fn decoded<M: Message + Default>(
    model: &mut Model,
    item: &prost_types::Any,
    what: &'static str,
) -> Option<M> {
    match M::decode(item.value.as_slice()) {
        Ok(message) => Some(message),
        Err(_) => {
            model.skip(what);
            None
        }
    }
}

fn live_item(
    model: &mut Model,
    item: &prost_types::Any,
    net: &str,
    zone_frame: FootprintZoneFrame,
    custom: &mut Vec<CustomLand>,
) {
    use kiapi::board::types as board;
    let net_of =
        |n: &Option<board::Net>| n.as_ref().map(|n| n.name.clone()).filter(|n| !n.is_empty());
    if any_is(item, "kiapi.board.types.Track") {
        let Some(t) = decoded::<board::Track>(model, item, "track") else {
            return;
        };
        match (
            v2(t.start.as_ref()),
            v2(t.end.as_ref()),
            t.width.as_ref(),
            layer_label(t.layer),
        ) {
            (Some(a), Some(b), Some(w), Some(layer)) if w.value_nm > 0 => {
                model.tracks.push(Track {
                    a,
                    b,
                    half_width: nm_to_mm(w.value_nm) / 2.0,
                    sag: 0.0,
                    layer: layer.to_string(),
                    net: net_of(&t.net),
                })
            }
            _ => model.skip("track"),
        }
    } else if any_is(item, "kiapi.board.types.Arc") {
        let Some(t) = decoded::<board::Arc>(model, item, "arc") else {
            return;
        };
        match (
            v2(t.start.as_ref()),
            v2(t.mid.as_ref()),
            v2(t.end.as_ref()),
            t.width.as_ref(),
            layer_label(t.layer),
        ) {
            (Some(a), Some(m), Some(b), Some(w), Some(layer)) if w.value_nm > 0 => {
                let tracks = arc_tracks(a, m, b, nm_to_mm(w.value_nm), layer, net_of(&t.net));
                model.tracks.extend(tracks);
            }
            _ => model.skip("arc"),
        }
    } else if any_is(item, "kiapi.board.types.Via") {
        let Some(v) = decoded::<board::Via>(model, item, "via") else {
            return;
        };
        match live_via(&model.copper, &v) {
            Some(mut via) => {
                via.net = net_of(&v.net);
                model.vias.push(via);
            }
            None => model.skip("via"),
        }
    } else if any_is(item, "kiapi.board.types.Zone") {
        if let Some(z) = decoded::<board::Zone>(model, item, "zone") {
            live_zone(model, &z, net);
        }
    } else if any_is(item, "kiapi.board.types.BoardGraphicShape") {
        if let Some(shape) = decoded::<board::BoardGraphicShape>(model, item, "graphic shape") {
            live_graphic(model, &shape);
        }
    } else if live_text(model, item) {
    } else if any_is(item, "kiapi.board.types.FootprintInstance") {
        let Some(fp) = decoded::<board::FootprintInstance>(model, item, "footprint") else {
            return;
        };
        let reference = fp
            .reference_field
            .as_ref()
            .and_then(|field| field.text.as_ref())
            .and_then(|text| text.text.as_ref())
            .map(|text| text.text.clone())
            .unwrap_or_default();
        // Its fixed fields, as KiCad draws them: a hidden one is not copper.
        for field in [
            &fp.reference_field,
            &fp.value_field,
            &fp.datasheet_field,
            &fp.description_field,
        ]
        .into_iter()
        .flatten()
        .filter(|f| f.visible)
        {
            live_copper_text(model, field.text.as_ref().map(|t| t.layer));
        }
        for child in fp.definition.iter().flat_map(|d| d.items.iter()) {
            if any_is(child, "kiapi.board.types.Pad") {
                let Some(pad) = decoded::<board::Pad>(model, child, "pad") else {
                    continue;
                };
                match live_pad(model, &reference, &pad) {
                    Some(lands) => custom.extend(lands),
                    None => model.skip("pad"),
                }
            } else if any_is(child, "kiapi.board.types.Zone") {
                // A footprint's rule areas, in board coordinates as KiCad 10
                // sends every child (`rule_areas_ipc.README.md`), or in the
                // footprint's frame as KiCad 11 does.
                if let Some(mut z) = decoded::<board::Zone>(model, child, "zone") {
                    footprint_zone_to_board(&mut z, &fp, zone_frame);
                    live_zone(model, &z, net);
                }
            } else if any_is(child, "kiapi.board.types.BoardGraphicShape") {
                // A footprint's Edge.Cuts graphics (a slot) and copper
                // shapes, in board coordinates too.
                if let Some(shape) =
                    decoded::<board::BoardGraphicShape>(model, child, "graphic shape")
                {
                    live_graphic(model, &shape);
                }
            } else {
                // Its text, text boxes, dimensions and user fields.
                live_text(model, child);
            }
        }
    }
}

/// A live via: its drill's span, and its copper diameter on each layer of
/// it from its pad stack, as for a pad: the first entry on every layer
/// (`PST_NORMAL`), front, inner and back (`PST_FRONT_INNER_BACK`, In1_Cu
/// standing for every inner layer), or each layer's own (`PST_CUSTOM`).
/// Its net, and which layers KiCad leaves bare, are left to the caller.
fn live_via(copper: &[String], v: &kiapi::board::types::Via) -> Option<Via> {
    use kiapi::board::types::PadStackType;
    let at = v2(v.position.as_ref())?;
    let stack = v.pad_stack.as_ref()?;
    let drill = stack.drill.as_ref()?;
    let drill_d = v2(drill.diameter.as_ref())
        .map(|(x, _)| x)
        .filter(|d| *d > 0.0)?;
    let layers = match (layer_label(drill.start_layer), layer_label(drill.end_layer)) {
        (Some(a), Some(b)) => span(copper, a, b),
        _ => copper.to_vec(),
    };
    let entries: Vec<(Option<&str>, f64)> = stack
        .copper_layers
        .iter()
        .map(|c| Some((layer_label(c.layer), v2(c.size.as_ref())?.0)))
        .collect::<Option<_>>()?;
    let first = entries.first()?.1;
    let mode = PadStackType::try_from(stack.r#type).unwrap_or(PadStackType::PstNormal);
    let size_on = |layer: &str| -> f64 {
        let wanted = match mode {
            PadStackType::PstFrontInnerBack => match layer {
                "F.Cu" | "B.Cu" => layer,
                _ => "In1.Cu",
            },
            PadStackType::PstCustom => layer,
            _ => return first,
        };
        entries
            .iter()
            .find(|(l, _)| *l == Some(wanted))
            .map_or(first, |(_, d)| *d)
    };
    let radii: Vec<f64> = layers.iter().map(|l| size_on(l) / 2.0).collect();
    if radii.iter().any(|r| *r <= 0.0) {
        return None;
    }
    Some(Via {
        at,
        flash: vec![Flash::Yes; radii.len()],
        radii,
        drill_r: drill_d / 2.0,
        layers,
        net: None,
        id: v.id.as_ref().map(|k| k.value.clone()),
    })
}

/// A live graphic shape: on Edge.Cuts added to the board's edge, on a copper
/// layer copper other nets keep clear of, as for a saved one. A shape it
/// cannot read (a Bézier curve, a missing point) is a skipped `board edge` or
/// `copper shape`.
fn live_graphic(model: &mut Model, shape: &kiapi::board::types::BoardGraphicShape) {
    use kiapi::board::types::BoardLayer;
    use kiapi::common::types::GraphicFillType;
    use kiapi::common::types::graphic_shape::Geometry;
    let edge = shape.layer == BoardLayer::BlEdgeCuts as i32;
    let copper = layer_label(shape.layer).filter(|l| model.on_copper(l));
    if !edge && copper.is_none() {
        return;
    }
    // Each ring apart: its pieces, whether it is closed, and whether it is an
    // outline (a polygon's later rings are its holes).
    let outlines: Option<Vec<(Vec<Edge>, bool, bool)>> =
        (|| match shape.shape.as_ref()?.geometry.as_ref()? {
            Geometry::Segment(g) => Some(vec![(
                chain_edges(&[v2(g.start.as_ref())?, v2(g.end.as_ref())?], false, 0.0),
                false,
                true,
            )]),
            Geometry::Arc(g) => {
                let (points, sag) = arc_chords(
                    v2(g.start.as_ref())?,
                    v2(g.mid.as_ref())?,
                    v2(g.end.as_ref())?,
                );
                Some(vec![(chain_edges(&points, false, sag), false, true)])
            }
            Geometry::Circle(g) => {
                let center = v2(g.center.as_ref())?;
                Some(vec![(
                    circle_edges(center, dist(center, v2(g.radius_point.as_ref())?)),
                    true,
                    true,
                )])
            }
            Geometry::Rectangle(g) => Some(vec![(
                rect_edges(
                    v2(g.top_left.as_ref())?,
                    v2(g.bottom_right.as_ref())?,
                    g.corner_radius
                        .as_ref()
                        .map_or(0.0, |r| nm_to_mm(r.value_nm)),
                ),
                true,
                true,
            )]),
            Geometry::Polygon(set) => {
                let mut rings = Vec::new();
                for polygon in &set.polygons {
                    // As a saved `gr_poly`: chords only where it has arcs.
                    let mut arcs = None;
                    for line in std::iter::once(polygon.outline.as_ref()?).chain(&polygon.holes) {
                        arcs = most_sag(arcs, polyline_arc_sag(line)?);
                    }
                    let sag = polygon_sag(arcs);
                    for (k, ring) in polygon_rings(polygon)?.into_iter().enumerate() {
                        rings.push((chain_edges(&ring, true, sag), true, k == 0));
                    }
                }
                Some(rings)
            }
            Geometry::Bezier(_) | Geometry::Ellipse(_) | Geometry::EllipseArc(_) => None,
        })();
    let Some(layer) = copper else {
        match outlines {
            Some(rings) => model.edges.extend(rings.into_iter().flat_map(|(e, ..)| e)),
            None => model.skip("board edge"),
        }
        return;
    };
    let attributes = shape.shape.as_ref().and_then(|s| s.attributes.as_ref());
    let width = attributes
        .and_then(|a| a.stroke.as_ref())
        .map_or(Some(0.0), |stroke| {
            stroke
                .width
                .as_ref()
                .map(|w| nm_to_mm(w.value_nm))
                .or(Some(0.0))
        });
    let filled = attributes
        .and_then(|a| a.fill.as_ref())
        .is_some_and(|f| f.fill_type == GraphicFillType::GftFilled as i32);
    let net = shape
        .net
        .as_ref()
        .map(|n| n.name.clone())
        .filter(|n| !n.is_empty());
    let Some(rings) = outlines else {
        model.push_copper_shape(layer, None, width, filled, false, net);
        return;
    };
    // A filled polygon's area is its outline's: copper read into its holes is
    // stricter, never short.
    for (edges, closed, outline) in rings {
        model.push_copper_shape(
            layer,
            Some(edges),
            width,
            filled && outline,
            closed,
            net.clone(),
        );
    }
}

/// A live text, text box, dimension or field on a copper layer, counted as
/// copper text when KiCad draws it. Returns whether `item` was one of them.
fn live_text(model: &mut Model, item: &prost_types::Any) -> bool {
    use kiapi::board::types as board;
    let layer = if any_is(item, "kiapi.board.types.BoardText") {
        decoded::<board::BoardText>(model, item, "text").map(|t| t.layer)
    } else if any_is(item, "kiapi.board.types.BoardTextBox") {
        decoded::<board::BoardTextBox>(model, item, "text").map(|t| t.layer)
    } else if any_is(item, "kiapi.board.types.Dimension") {
        decoded::<board::Dimension>(model, item, "dimension").map(|d| d.layer)
    } else if any_is(item, "kiapi.board.types.Field") {
        decoded::<board::Field>(model, item, "text")
            .filter(|f| f.visible)
            .and_then(|f| f.text.map(|t| t.layer))
    } else {
        return false;
    };
    live_copper_text(model, layer);
    true
}

/// Count text on `layer` as copper text, if `layer` is a copper layer.
fn live_copper_text(model: &mut Model, layer: Option<i32>) {
    if layer
        .and_then(layer_label)
        .is_some_and(|l| model.on_copper(l))
    {
        model.copper_text += 1;
    }
}

fn live_zone(model: &mut Model, z: &kiapi::board::types::Zone, net: &str) {
    use kiapi::board::types::{ZoneType, zone::Settings};
    let names: Vec<&str> = z.layers.iter().filter_map(|l| layer_label(*l)).collect();
    let layers = expand_copper(&model.copper, &names);
    match (ZoneType::try_from(z.r#type).ok(), z.settings.as_ref()) {
        (Some(ZoneType::ZtRuleArea), Some(Settings::RuleAreaSettings(rules))) => {
            if !(rules.keepout_vias || rules.keepout_tracks) {
                return;
            }
            let ring = z
                .outline
                .as_ref()
                .and_then(|o| o.polygons.first())
                .and_then(polygon_rings)
                .and_then(|r| r.into_iter().next());
            match ring {
                Some(ring) => {
                    let bbox = BBox::of(ring.iter().copied()).expect("ring has points");
                    model.keepouts.push(Keepout {
                        layers,
                        ring,
                        bbox,
                        vias: rules.keepout_vias,
                        tracks: rules.keepout_tracks,
                    });
                }
                None => model.skip("rule area"),
            }
        }
        // A teardrop is a copper zone of its net, as the saved file has it.
        (
            Some(ZoneType::ZtCopper | ZoneType::ZtTeardrop),
            Some(Settings::CopperSettings(settings)),
        ) => {
            let zone_net = settings.net.as_ref().map(|n| n.name.as_str()).unwrap_or("");
            if !zone_net.is_empty() {
                model.nets.insert(zone_net.to_string());
            }
            if zone_net != net {
                return;
            }
            let label = if z.name.is_empty() {
                z.id.as_ref()
                    .map(|id| id.value.clone())
                    .unwrap_or_else(|| "unnamed zone".into())
            } else {
                z.name.clone()
            };
            model.net_zones.push(label.clone());
            if !z.filled && z.filled_polygons.is_empty() {
                model.unfilled_zones.push(label);
                return;
            }
            for filled in &z.filled_polygons {
                let Some(layer) = layer_label(filled.layer) else {
                    model.skip("filled polygon");
                    continue;
                };
                for polygon in filled.shapes.iter().flat_map(|s| s.polygons.iter()) {
                    match polygon_rings(polygon).and_then(Region::new) {
                        Some(region) => model.fills.push(Fill {
                            layer: layer.to_string(),
                            zone: label.clone(),
                            region,
                        }),
                        None => model.skip("filled polygon"),
                    }
                }
            }
        }
        // A graphical zone holds no copper.
        (Some(ZoneType::ZtGraphical), _) => {}
        // A type KiCad did not name, or settings that do not fit it: whether
        // it holds the net's fill or keeps vias out is not known.
        _ => model.skip("zone"),
    }
}

// ─── Design rules ────────────────────────────────────────────────────────────

/// KiCad's own Default net class and board minimums, which apply to a board
/// with no project file.
const DEFAULT_CLEARANCE: f64 = 0.2;
const DEFAULT_TRACK_WIDTH: f64 = 0.2;
const DEFAULT_VIA_DIAMETER: f64 = 0.6;
const DEFAULT_VIA_DRILL: f64 = 0.3;
const DEFAULT_MIN_CLEARANCE: f64 = 0.0;
const DEFAULT_HOLE_CLEARANCE: f64 = 0.25;
const DEFAULT_HOLE_TO_HOLE: f64 = 0.25;
/// The minimum through-hole drill, via diameter and via annular width KiCad
/// 10 writes into a new project (`netclass_diff_pair_kicad10.kicad_pro`).
const DEFAULT_MIN_THROUGH_HOLE: f64 = 0.3;
const DEFAULT_MIN_VIA_DIAMETER: f64 = 0.5;
const DEFAULT_MIN_VIA_ANNULAR_WIDTH: f64 = 0.1;
/// The minimum track width and copper-to-edge clearance of a new board in
/// pcbnew 10.0.8 (`BOARD().GetDesignSettings()`: `m_TrackMinWidth`,
/// `m_CopperEdgeClearance`).
const DEFAULT_MIN_TRACK_WIDTH: f64 = 0.2;
const DEFAULT_COPPER_EDGE_CLEARANCE: f64 = 0.5;
/// How far KiCad lets a polygon made from an arc or circle stray from it
/// (`rules.max_error`, `BOARD_DESIGN_SETTINGS::m_MaxError`, default
/// `ARC_HIGH_DEF`, `include/base_units.h`); a project value outside
/// [`MAX_ERROR_RANGE`] is replaced by this default
/// (`pcbnew/board_design_settings.cpp`, `PARAM_SCALED::Load`).
const DEFAULT_MAX_ERROR: f64 = 0.005;
const MAX_ERROR_RANGE: std::ops::RangeInclusive<f64> = 0.0001..=1.0;

#[derive(Debug, Clone)]
struct NetClass {
    name: String,
    priority: i64,
    clearance: Option<f64>,
    track_width: Option<f64>,
    via_diameter: Option<f64>,
    via_drill: Option<f64>,
}

#[derive(Debug, Clone)]
struct Rules {
    source: &'static str,
    project: PathBuf,
    classes: Vec<NetClass>,
    patterns: Vec<(String, String)>,
    assignments: HashMap<String, Vec<String>>,
    min_clearance: f64,
    hole_clearance: f64,
    hole_to_hole: f64,
    min_through_hole: f64,
    min_via_diameter: f64,
    min_via_annular_width: f64,
    min_track_width: f64,
    copper_edge_clearance: f64,
    max_error: f64,
}

/// What a net resolves to: each setting from its highest-priority class that
/// sets it, then the Default class, then KiCad's built-in Default.
#[derive(Debug, Clone)]
struct Resolved {
    class: String,
    clearance: f64,
    track_width: f64,
    via_diameter: f64,
    via_drill: f64,
}

impl Rules {
    /// The design rules of the sibling `.kicad_pro`, or KiCad's defaults
    /// when the board has none. A project that exists but is not UTF-8 or not
    /// JSON is refused as `malformed_file`: its rules are unknown, and no
    /// default is substituted. Denied reads return `file_not_found`.
    fn load(board_path: &Path) -> anyhow::Result<Result<Self, CallToolResult>> {
        let project = board_path.with_extension("kicad_pro");
        Ok(
            super::read_optional_file_or_refusal(&project, "Cannot read project file")?
                .and_then(|text| Self::parse(project, text.as_deref())),
        )
    }

    /// What [`Self::load`] makes of the text of `project`, `None` when there
    /// is no such file.
    fn parse(project: PathBuf, text: Option<&str>) -> Result<Self, CallToolResult> {
        let mut rules = Rules {
            source: board_source::FROM_PROJECT_FILE,
            project: project.clone(),
            classes: Vec::new(),
            patterns: Vec::new(),
            assignments: HashMap::new(),
            min_clearance: DEFAULT_MIN_CLEARANCE,
            hole_clearance: DEFAULT_HOLE_CLEARANCE,
            hole_to_hole: DEFAULT_HOLE_TO_HOLE,
            min_through_hole: DEFAULT_MIN_THROUGH_HOLE,
            min_via_diameter: DEFAULT_MIN_VIA_DIAMETER,
            min_via_annular_width: DEFAULT_MIN_VIA_ANNULAR_WIDTH,
            min_track_width: DEFAULT_MIN_TRACK_WIDTH,
            copper_edge_clearance: DEFAULT_COPPER_EDGE_CLEARANCE,
            max_error: DEFAULT_MAX_ERROR,
        };
        let Some(text) = text else {
            rules.source = "kicad_defaults";
            return Ok(rules);
        };
        let settings: Value = match serde_json::from_str(text) {
            Ok(settings @ Value::Object(_)) => settings,
            // JSON, but not a project: no rule in it can be found, and none
            // is defaulted while the source says project_file.
            Ok(_) => {
                return Err(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile {
                        path: project.display().to_string(),
                        reason: "not_a_project: the JSON root is not an object".to_string(),
                    },
                    format!(
                        "The project file {} is JSON but not a KiCad project (its root is not \
                         an object), so its design rules are unknown and no default was \
                         substituted.",
                        project.display()
                    ),
                ));
            }
            Err(error) => {
                return Err(CallToolResult::error_kind(
                    ToolErrorKind::MalformedFile {
                        path: project.display().to_string(),
                        reason: format!("malformed_json: {error}"),
                    },
                    format!(
                        "The project file {} is not valid JSON ({error}), so its design rules \
                         are unknown and no default was substituted.",
                        project.display()
                    ),
                ));
            }
        };
        // KiCad's `net_settings.cpp` (`getInPcbUnits`) skips a netclass value
        // that is not a number, and the class inherits it; so does this.
        let number = |v: &Value| v.as_f64().filter(|n| *n >= 0.0);
        let board_rules = &settings["board"]["design_settings"]["rules"];
        if let Some(v) = number(&board_rules["min_clearance"]) {
            rules.min_clearance = v;
        }
        if let Some(v) = number(&board_rules["min_hole_clearance"]) {
            rules.hole_clearance = v;
        }
        if let Some(v) = number(&board_rules["min_hole_to_hole"]) {
            rules.hole_to_hole = v;
        }
        if let Some(v) = number(&board_rules["min_through_hole_diameter"]) {
            rules.min_through_hole = v;
        }
        if let Some(v) = number(&board_rules["min_via_diameter"]) {
            rules.min_via_diameter = v;
        }
        if let Some(v) = number(&board_rules["min_via_annular_width"]) {
            rules.min_via_annular_width = v;
        }
        if let Some(v) = number(&board_rules["min_track_width"]) {
            rules.min_track_width = v;
        }
        if let Some(v) = number(&board_rules["min_copper_edge_clearance"]) {
            rules.copper_edge_clearance = v;
        }
        if let Some(v) = number(&board_rules["max_error"]) {
            rules.max_error = if MAX_ERROR_RANGE.contains(&v) {
                v
            } else {
                DEFAULT_MAX_ERROR
            };
        }
        let net_settings = &settings["net_settings"];
        for class in net_settings["classes"].as_array().into_iter().flatten() {
            let Some(name) = class["name"].as_str() else {
                continue;
            };
            rules.classes.push(NetClass {
                name: name.to_string(),
                priority: class["priority"].as_i64().unwrap_or(i64::from(i32::MAX)),
                clearance: number(&class["clearance"]),
                track_width: number(&class["track_width"]).filter(|v| *v > 0.0),
                via_diameter: number(&class["via_diameter"]).filter(|v| *v > 0.0),
                via_drill: number(&class["via_drill"]).filter(|v| *v > 0.0),
            });
        }
        for pattern in net_settings["netclass_patterns"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let (Some(p), Some(c)) = (pattern["pattern"].as_str(), pattern["netclass"].as_str())
            {
                rules.patterns.push((p.to_string(), c.to_string()));
            }
        }
        if let Some(map) = net_settings["netclass_assignments"].as_object() {
            for (net, classes) in map {
                let names: Vec<String> = match classes {
                    Value::String(s) => vec![s.clone()],
                    Value::Array(a) => a
                        .iter()
                        .filter_map(|c| c.as_str().map(String::from))
                        .collect(),
                    _ => Vec::new(),
                };
                rules.assignments.insert(net.clone(), names);
            }
        }
        Ok(rules)
    }

    fn resolve(&self, net: Option<&str>) -> Resolved {
        let mut matched: Vec<&NetClass> = Vec::new();
        if let Some(net) = net {
            let mut names: Vec<&str> = self
                .patterns
                .iter()
                .filter(|(p, _)| super::pcb_routing::wildcard_matches(p, net))
                .map(|(_, c)| c.as_str())
                .collect();
            if let Some(assigned) = self.assignments.get(net) {
                names.extend(assigned.iter().map(String::as_str));
            }
            matched = self
                .classes
                .iter()
                .filter(|c| c.name != "Default" && names.contains(&c.name.as_str()))
                .collect();
            matched.sort_by_key(|c| c.priority);
        }
        let default = self.classes.iter().find(|c| c.name == "Default");
        let pick = |get: fn(&NetClass) -> Option<f64>, fallback: f64| {
            matched
                .iter()
                .find_map(|c| get(c))
                .or_else(|| default.and_then(get))
                .unwrap_or(fallback)
        };
        Resolved {
            class: matched
                .first()
                .map_or_else(|| "Default".to_string(), |c| c.name.clone()),
            clearance: pick(|c| c.clearance, DEFAULT_CLEARANCE),
            track_width: pick(|c| c.track_width, DEFAULT_TRACK_WIDTH),
            via_diameter: pick(|c| c.via_diameter, DEFAULT_VIA_DIAMETER),
            via_drill: pick(|c| c.via_drill, DEFAULT_VIA_DRILL),
        }
    }
}

// ─── Connectivity ────────────────────────────────────────────────────────────

struct UnionFind(Vec<usize>);

impl UnionFind {
    fn new(n: usize) -> Self {
        UnionFind((0..n).collect())
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.0[x] != x {
            self.0[x] = self.0[self.0[x]];
            x = self.0[x];
        }
        x
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a] = b;
        }
    }
}

/// One connected group of the net's copper that holds fill.
#[derive(Debug, Clone, Default)]
struct Group {
    fills: Vec<usize>,
    pads: Vec<usize>,
    vias: Vec<usize>,
    tracks: Vec<usize>,
    area: f64,
}

#[cfg(test)]
thread_local! {
    // How many times `groups` ran on this thread: a test sees whether the
    // pairwise grouping was skipped.
    static GROUPS_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The net's copper split into connected groups. Node ids: fills first, then
/// the net's pads, vias and tracks, each by index into the model.
fn groups(model: &Model, net: &str) -> Vec<Group> {
    #[cfg(test)]
    GROUPS_RUNS.with(|runs| runs.set(runs.get() + 1));
    let pads: Vec<usize> = (0..model.pads.len())
        .filter(|&i| model.pads[i].net.as_deref() == Some(net) && !model.pads[i].layers.is_empty())
        .collect();
    let vias: Vec<usize> = (0..model.vias.len())
        .filter(|&i| model.vias[i].net.as_deref() == Some(net))
        .collect();
    let tracks: Vec<usize> = (0..model.tracks.len())
        .filter(|&i| model.tracks[i].net.as_deref() == Some(net))
        .collect();
    let (nf, np, nv) = (model.fills.len(), pads.len(), vias.len());
    let pad_node = |k: usize| nf + k;
    let via_node = |k: usize| nf + np + k;
    let track_node = |k: usize| nf + np + nv + k;
    let mut uf = UnionFind::new(nf + np + nv + tracks.len());
    // A via layer KiCad leaves bare unless something joins it there is
    // flashed when a track, pad or other via of the net reaches it.
    let joined_on = |v: usize, layer: &str, r: f64| {
        let via = &model.vias[v];
        tracks.iter().map(|&t| &model.tracks[t]).any(|t| {
            t.layer == layer
                && point_segment_distance(via.at, t.a, t.b) <= r + t.half_width + TOUCH_MM
        }) || pads
            .iter()
            .map(|&p| &model.pads[p])
            .any(|p| p.on(layer) && ring_point_dist(&p.contact, via.at) <= r + TOUCH_MM)
            || vias.iter().filter(|&&w| w != v).any(|&w| {
                let other = &model.vias[w];
                other
                    .r_joinable(layer)
                    .is_some_and(|s| dist(via.at, other.at) <= r + s + TOUCH_MM)
            })
    };

    for (i, fill) in model.fills.iter().enumerate() {
        for (j, other) in model.fills.iter().enumerate().skip(i + 1) {
            if fill.layer == other.layer && fill.region.touches_region(&other.region) {
                uf.join(i, j);
            }
        }
        for (k, &p) in pads.iter().enumerate() {
            let pad = &model.pads[p];
            if pad.on(&fill.layer) && fill.region.touches_ring(&pad.contact, &pad.bbox) {
                uf.join(i, pad_node(k));
            }
        }
        for (k, &v) in vias.iter().enumerate() {
            let via = &model.vias[v];
            if let Some(r) = via.r_joinable(&fill.layer)
                && fill.region.touches_disc(via.at, r)
                && (via.flash_on(&fill.layer) == Flash::Yes || joined_on(v, &fill.layer, r))
            {
                uf.join(i, via_node(k));
            }
        }
        for (k, &t) in tracks.iter().enumerate() {
            let track = &model.tracks[t];
            if track.layer == fill.layer
                && fill
                    .region
                    .touches_stroke(track.a, track.b, track.half_width)
            {
                uf.join(i, track_node(k));
            }
        }
    }
    for (k, &p) in pads.iter().enumerate() {
        let pad = &model.pads[p];
        for (m, &q) in pads.iter().enumerate().skip(k + 1) {
            let other = &model.pads[q];
            // Entries of one pad stack are one conductor through its hole.
            if pad.same_pad(other)
                || pad.bbox.overlaps(&other.bbox)
                    && pad.layers.iter().any(|l| other.on(l))
                    && (pad
                        .contact
                        .iter()
                        .any(|v| ring_contains(&other.contact, *v))
                        || other
                            .contact
                            .iter()
                            .any(|v| ring_contains(&pad.contact, *v))
                        || ring_edges(&pad.contact).any(|(a, b)| {
                            ring_edges(&other.contact).any(|(c, d)| segs_cross(a, b, c, d))
                        }))
            {
                uf.join(pad_node(k), pad_node(m));
            }
        }
        for (m, &v) in vias.iter().enumerate() {
            let via = &model.vias[v];
            if via
                .r_shared(&pad.layers)
                .is_some_and(|r| ring_point_dist(&pad.contact, via.at) <= r + TOUCH_MM)
            {
                uf.join(pad_node(k), via_node(m));
            }
        }
        for (m, &t) in tracks.iter().enumerate() {
            let track = &model.tracks[t];
            if pad.on(&track.layer)
                && ring_seg_dist(&pad.contact, track.a, track.b) <= track.half_width + TOUCH_MM
            {
                uf.join(pad_node(k), track_node(m));
            }
        }
    }
    for (k, &v) in vias.iter().enumerate() {
        let via = &model.vias[v];
        for (m, &w) in vias.iter().enumerate().skip(k + 1) {
            let other = &model.vias[w];
            let d = dist(via.at, other.at);
            if via.layers.iter().any(|l| {
                via.r_joinable(l)
                    .zip(other.r_joinable(l))
                    .is_some_and(|(r, s)| d <= r + s + TOUCH_MM)
            }) {
                uf.join(via_node(k), via_node(m));
            }
        }
        for (m, &t) in tracks.iter().enumerate() {
            let track = &model.tracks[t];
            if via.r_joinable(&track.layer).is_some_and(|r| {
                point_segment_distance(via.at, track.a, track.b) <= r + track.half_width + TOUCH_MM
            }) {
                uf.join(via_node(k), track_node(m));
            }
        }
    }
    for (k, &t) in tracks.iter().enumerate() {
        let track = &model.tracks[t];
        for (m, &u) in tracks.iter().enumerate().skip(k + 1) {
            let other = &model.tracks[u];
            if track.layer == other.layer
                && seg_seg_dist(track.a, track.b, other.a, other.b)
                    <= track.half_width + other.half_width + TOUCH_MM
            {
                uf.join(track_node(k), track_node(m));
            }
        }
    }

    let mut by_root: BTreeMap<usize, Group> = BTreeMap::new();
    for (i, fill) in model.fills.iter().enumerate() {
        let g = by_root.entry(uf.find(i)).or_default();
        g.fills.push(i);
        g.area += fill.region.area;
    }
    for (k, &p) in pads.iter().enumerate() {
        let root = uf.find(pad_node(k));
        if let Some(g) = by_root.get_mut(&root) {
            g.pads.push(p);
        }
    }
    for (k, &v) in vias.iter().enumerate() {
        let root = uf.find(via_node(k));
        if let Some(g) = by_root.get_mut(&root) {
            g.vias.push(v);
        }
    }
    for (k, &t) in tracks.iter().enumerate() {
        let root = uf.find(track_node(k));
        if let Some(g) = by_root.get_mut(&root) {
            g.tracks.push(t);
        }
    }
    let mut out: Vec<Group> = by_root.into_values().collect();
    out.sort_by(|a, b| b.area.total_cmp(&a.area));
    out
}

// ─── Proposals ───────────────────────────────────────────────────────────────

/// The first item that keeps a proposed via out of a site, as
/// [`Planner::via_site_blocker`] finds it; each holds the item's index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Blocker {
    /// A rule area that keeps vias out.
    Keepout(usize),
    /// A pad: its copper (`hole: false`) or its drill (`hole: true`).
    Pad { pad: usize, hole: bool },
    /// An existing via.
    Via(usize),
    /// A via proposed earlier in the same plan, by its index in
    /// `Planner::planned`.
    Planned(usize),
    /// A track, or the outline of a copper shape.
    Track(usize),
    /// The board's edge.
    Edge(usize),
    /// The inside of a filled copper shape.
    Area(usize),
}

struct Planner<'a> {
    model: &'a Model,
    net: &'a str,
    rules: &'a Rules,
    clearance_by_net: HashMap<Option<String>, f64>,
    via_r: f64,
    drill_r: f64,
    track_width: f64,
    /// Main-group fills, by layer.
    main: Vec<&'a Fill>,
    /// Vias already proposed, which later proposals keep clear of.
    planned: Vec<Via>,
}

#[derive(Debug, Clone)]
enum Proposal {
    Via {
        at: P,
        piece: usize,
    },
    TrackAndVia {
        pad: usize,
        start: P,
        at: P,
        layer: String,
    },
    Unresolved(String),
}

impl<'a> Planner<'a> {
    /// A planner for `net`'s new copper: vias of `(diameter, drill)` and
    /// tracks of the class's width or the board's minimum, whichever is
    /// larger, each on the nanometre `apply_copper` writes it at; and each
    /// other net's clearance the larger of the two nets' class clearances and
    /// the board minimum.
    fn new(
        model: &'a Model,
        net: &'a str,
        rules: &'a Rules,
        resolved: &Resolved,
        (via_diameter_mm, via_drill_mm): (f64, f64),
        main: Vec<&'a Fill>,
    ) -> Self {
        let mut clearance_by_net: HashMap<Option<String>, f64> = HashMap::new();
        let own = resolved.clearance;
        // Copper of no net (a logo, a footprint's copper shape) is in KiCad's
        // Default class.
        clearance_by_net.insert(
            None,
            own.max(rules.resolve(None).clearance)
                .max(rules.min_clearance),
        );
        for other in &model.nets {
            let c = rules.resolve(Some(other)).clearance;
            clearance_by_net.insert(Some(other.clone()), own.max(c).max(rules.min_clearance));
        }
        Planner {
            model,
            net,
            rules,
            clearance_by_net,
            via_r: on_nm(via_diameter_mm) / 2.0,
            drill_r: on_nm(via_drill_mm) / 2.0,
            track_width: on_nm(resolved.track_width.max(rules.min_track_width)),
            main,
            planned: Vec::new(),
        }
    }

    /// Required gap between the new copper and copper of `other`.
    fn clearance(&self, other: &Option<String>) -> f64 {
        self.clearance_by_net
            .get(other)
            .copied()
            .unwrap_or(DEFAULT_CLEARANCE)
    }

    /// Whether a via at `p` keeps every clearance to the board's other copper,
    /// holes and via keep-outs. Fill is checked by the caller.
    fn via_site_clear(&self, p: P, near: &Near) -> bool {
        self.via_site_blocker(p, near).is_none()
    }

    /// The first item that keeps a via at `p` out, in the order the checks
    /// run, or `None` when the site is clear. Fill is checked by the caller.
    fn via_site_blocker(&self, p: P, near: &Near) -> Option<Blocker> {
        let (rv, rd) = (self.via_r, self.drill_r);
        let net = Some(self.net.to_string());
        for k_index in &near.keepouts {
            let k = &self.model.keepouts[*k_index];
            // A keep-out drawn with arcs is chords, up to the arc tolerance
            // inside its true edge.
            if k.vias && ring_point_dist(&k.ring, p) < rv + ARC_TOLERANCE_MM {
                return Some(Blocker::Keepout(*k_index));
            }
        }
        for &i in &near.pads {
            let pad = &self.model.pads[i];
            if !pad.layers.is_empty() {
                let d = ring_point_dist(&pad.outline, p);
                // Its copper, to the new via's copper, and to the new hole: a
                // surface pad has no hole for the hole rules below to see.
                if d < rv + self.clearance(&pad.net)
                    || pad.net != net && d < rd + self.rules.hole_clearance
                {
                    return Some(Blocker::Pad {
                        pad: i,
                        hole: false,
                    });
                }
            }
            if let Some(hole_r) = pad.hole_r {
                let d = dist(p, pad.center);
                if d < rd + hole_r + self.rules.hole_to_hole {
                    return Some(Blocker::Pad { pad: i, hole: true });
                }
                if pad.net != net && d < rv + hole_r + self.rules.hole_clearance {
                    return Some(Blocker::Pad { pad: i, hole: true });
                }
            }
        }
        let existing = near
            .vias
            .iter()
            .map(|&i| (&self.model.vias[i], Blocker::Via(i)));
        // Every planned via, unless the caller narrowed them to those near.
        let planned: Box<dyn Iterator<Item = usize> + '_> = match &near.planned {
            Some(near_planned) => Box::new(near_planned.iter().copied()),
            None => Box::new(0..self.planned.len()),
        };
        let planned = planned.map(|i| (&self.planned[i], Blocker::Planned(i)));
        for (via, blocker) in existing.chain(planned) {
            // The new via is on every layer: the other's widest copper. Of
            // another net, each hole also keeps hole clearance from the
            // other's copper.
            let d = dist(p, via.at);
            if d < rv + via.r_max() + self.clearance(&via.net)
                || d < rd + via.drill_r + self.rules.hole_to_hole
                || via.net != net
                    && (d < rd + via.r_max() + self.rules.hole_clearance
                        || d < rv + via.drill_r + self.rules.hole_clearance)
            {
                return Some(blocker);
            }
        }
        for &i in &near.tracks {
            let t = &self.model.tracks[i];
            if t.net == net {
                continue;
            }
            let d = point_segment_distance(p, t.a, t.b) - t.half_width - t.sag;
            if d < rv + self.clearance(&t.net) || d < rd + self.rules.hole_clearance {
                return Some(Blocker::Track(i));
            }
        }
        // The board edge, an arc's chord up to its sagitta inside the edge.
        for &i in &near.edges {
            let e = &self.model.edges[i];
            if point_segment_distance(p, e.a, e.b) < rv + self.rules.copper_edge_clearance + e.sag {
                return Some(Blocker::Edge(i));
            }
        }
        // The inside of another net's filled copper shape (its outline is a
        // track, checked above), on any layer.
        for &i in &near.areas {
            let area = &self.model.areas[i];
            if area.net == net {
                continue;
            }
            let d = ring_point_dist(&area.ring, p);
            if d < rv + self.clearance(&area.net) || d < rd + self.rules.hole_clearance {
                return Some(Blocker::Area(i));
            }
        }
        None
    }

    /// Whether a via at `p` sits wholly inside main fill on a layer other
    /// than `except`.
    fn in_main_elsewhere(&self, p: P, except: &str) -> bool {
        self.main
            .iter()
            .any(|f| f.layer != except && f.region.holds_disc(p, self.via_r))
    }

    /// Whether a track `a`–`b` on `layer` keeps clear of other nets' copper,
    /// holes and track keep-outs on that layer. `from_pad` is the pad it
    /// starts on.
    fn track_clear(&self, a: P, b: P, layer: &str, from_pad: usize, near: &Near) -> bool {
        let hw = self.track_width / 2.0;
        let net = Some(self.net.to_string());
        for k in &near.keepouts {
            let k = &self.model.keepouts[*k];
            if k.tracks
                && k.layers.iter().any(|l| l == layer)
                && ring_seg_dist(&k.ring, a, b) < hw + ARC_TOLERANCE_MM
            {
                return false;
            }
        }
        let from = &self.model.pads[from_pad];
        for &i in &near.pads {
            let pad = &self.model.pads[i];
            if i == from_pad || pad.same_pad(from) {
                continue;
            }
            if pad.on(layer)
                && pad.net != net
                && ring_seg_dist(&pad.outline, a, b) < hw + self.clearance(&pad.net)
            {
                return false;
            }
            if let Some(hole_r) = pad.hole_r
                && pad.net != net
                && point_segment_distance(pad.center, a, b)
                    < hw + hole_r + self.rules.hole_clearance
            {
                return false;
            }
        }
        for &i in &near.vias {
            let via = &self.model.vias[i];
            let Some(r) = via.r_on(layer).filter(|_| via.net != net) else {
                continue;
            };
            let d = point_segment_distance(via.at, a, b);
            // Its copper on this layer, and its drill: a small via ring can
            // clear the copper rule and still bring its hole within hole
            // clearance.
            if d < hw + r + self.clearance(&via.net)
                || d < hw + via.drill_r + self.rules.hole_clearance
            {
                return false;
            }
        }
        for &i in &near.tracks {
            let t = &self.model.tracks[i];
            if t.net != net
                && t.layer == layer
                && seg_seg_dist(a, b, t.a, t.b) < hw + t.half_width + t.sag + self.clearance(&t.net)
            {
                return false;
            }
        }
        // The board's edge, a cut-out or slot included: the track starts on
        // a pad and ends in fill, both on the board, so one that kept clear
        // of every edge never left it.
        for &i in &near.edges {
            let e = &self.model.edges[i];
            if seg_seg_dist(a, b, e.a, e.b) < hw + self.rules.copper_edge_clearance + e.sag {
                return false;
            }
        }
        // The inside of another net's filled copper shape on this layer.
        for &i in &near.areas {
            let area = &self.model.areas[i];
            if area.net != net
                && area.layer == layer
                && ring_seg_dist(&area.ring, a, b) < hw + self.clearance(&area.net)
            {
                return false;
            }
        }
        true
    }

    /// The area around `area` within which an item's copper can matter.
    fn reach(&self, area: BBox) -> BBox {
        let max_clearance = self
            .clearance_by_net
            .values()
            .copied()
            .fold(DEFAULT_CLEARANCE, f64::max)
            .max(self.rules.hole_clearance)
            .max(self.rules.hole_to_hole)
            .max(self.rules.copper_edge_clearance);
        area.inflate(self.via_r + self.track_width + max_clearance + 0.1)
    }

    /// Items whose copper can matter within `area`.
    fn near(&self, area: BBox) -> Near {
        let q = self.reach(area);
        let m = self.model;
        Near {
            planned: None,
            pads: (0..m.pads.len())
                .filter(|&i| {
                    m.pads[i]
                        .bbox
                        .inflate(m.pads[i].hole_r.unwrap_or(0.0))
                        .overlaps(&q)
                })
                .collect(),
            vias: (0..m.vias.len())
                .filter(|&i| {
                    BBox::of([m.vias[i].at])
                        .expect("point")
                        .inflate(m.vias[i].r_max())
                        .overlaps(&q)
                })
                .collect(),
            tracks: (0..m.tracks.len())
                .filter(|&i| {
                    let t = &m.tracks[i];
                    BBox::of([t.a, t.b])
                        .expect("points")
                        .inflate(t.half_width)
                        .overlaps(&q)
                })
                .collect(),
            keepouts: (0..m.keepouts.len())
                .filter(|&i| m.keepouts[i].bbox.overlaps(&q))
                .collect(),
            edges: (0..m.edges.len())
                .filter(|&i| {
                    let e = &m.edges[i];
                    BBox::of([e.a, e.b])
                        .expect("points")
                        .inflate(e.sag)
                        .overlaps(&q)
                })
                .collect(),
            areas: (0..m.areas.len())
                .filter(|&i| m.areas[i].bbox.overlaps(&q))
                .collect(),
        }
    }

    fn propose(&mut self, group: &Group) -> Proposal {
        let mut pieces = group.fills.clone();
        pieces.sort_by(|a, b| {
            self.model.fills[*b]
                .region
                .area
                .total_cmp(&self.model.fills[*a].region.area)
        });
        for &piece in &pieces {
            let fill = &self.model.fills[piece];
            if let Some(at) = self.via_in_piece(fill) {
                self.plan_via(at);
                return Proposal::Via { at, piece };
            }
        }
        // Any island pad can anchor a track: on a layer where it touches
        // island fill, a through-hole pad as much as a surface one. One
        // anchor per pad, its entries' layers together.
        let mut anchors: Vec<(usize, Vec<String>)> = Vec::new();
        for &p in &group.pads {
            let pad = &self.model.pads[p];
            let layers: Vec<String> = group
                .fills
                .iter()
                .map(|f| &self.model.fills[*f])
                .filter(|f| pad.on(&f.layer) && f.region.touches_ring(&pad.contact, &pad.bbox))
                .map(|f| f.layer.clone())
                .collect();
            if layers.is_empty() {
                continue;
            }
            match anchors
                .iter_mut()
                .find(|(q, _)| *q == p || self.model.pads[*q].same_pad(pad))
            {
                Some((_, known)) => known.extend(layers),
                None => anchors.push((p, layers)),
            }
        }
        for (_, layers) in &mut anchors {
            layers.sort_by_key(|l| copper_rank(l));
            layers.dedup();
        }
        anchors.sort_by_key(|(p, _)| self.model.pads[*p].label());
        for (p, layers) in &anchors {
            for layer in layers {
                if let Some((start, at)) = self.via_near_pad(*p, layer) {
                    self.plan_via(at);
                    return Proposal::TrackAndVia {
                        pad: *p,
                        start,
                        at,
                        layer: layer.clone(),
                    };
                }
            }
        }
        let size = format!(
            "{} mm via ({} mm drill)",
            round3(self.via_r * 2.0),
            round3(self.drill_r * 2.0)
        );
        Proposal::Unresolved(if anchors.is_empty() {
            format!(
                "No point in the island holds a {size} that is also inside main {} fill on another \
                 layer and clear of other copper, holes and via keep-outs; no {} pad touches the \
                 island's fill to run a track from.",
                self.net, self.net
            )
        } else {
            format!(
                "No point in the island holds a {size} that is also inside main {} fill on another \
                 layer and clear of other copper, holes and via keep-outs, and no via site within \
                 {TRACK_REACH_MM} mm of its pads ({}) is both inside main fill on another layer and \
                 reachable by a straight track clear of other nets and holes.",
                self.net,
                anchors
                    .iter()
                    .map(|(p, _)| self.model.pads[*p].label())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        })
    }

    fn plan_via(&mut self, at: P) {
        self.planned.push(Via::uniform(
            at,
            self.via_r,
            self.drill_r,
            self.model.copper.clone(),
            Some(self.net.to_string()),
        ));
    }

    /// The valid via site inside `fill` nearest its centre: a grid over the
    /// piece, plus sites where it overlaps each main fill on another layer,
    /// which a grid step can straddle when that overlap is narrow.
    fn via_in_piece(&self, fill: &Fill) -> Option<P> {
        let b = fill.region.bbox;
        let (w, h) = (b.max_x - b.min_x, b.max_y - b.min_y);
        if w < 2.0 * self.via_r || h < 2.0 * self.via_r {
            return None;
        }
        let step = (w * h / TARGET_CANDIDATES).sqrt().max(MIN_STEP_MM);
        let near = self.near(b);
        let center = b.center();
        let mut candidates: Vec<P> = Vec::new();
        let (nx, ny) = (
            ((w - 2.0 * self.via_r) / step).floor() as usize,
            ((h - 2.0 * self.via_r) / step).floor() as usize,
        );
        for j in 0..=ny {
            for i in 0..=nx {
                candidates.push((
                    round3(b.min_x + self.via_r + i as f64 * step),
                    round3(b.min_y + self.via_r + j as f64 * step),
                ));
            }
        }
        // Where a via's centre can be for both boxes: the piece's and a main
        // fill's, each shrunk by the via's radius. Its centre and a few
        // sites across it.
        for main in self.main.iter().filter(|f| f.layer != fill.layer) {
            let m = main.region.bbox;
            let (x0, x1) = (
                b.min_x.max(m.min_x) + self.via_r,
                b.max_x.min(m.max_x) - self.via_r,
            );
            let (y0, y1) = (
                b.min_y.max(m.min_y) + self.via_r,
                b.max_y.min(m.max_y) - self.via_r,
            );
            if x0 > x1 || y0 > y1 {
                continue;
            }
            const SEEDS: usize = 4;
            for j in 0..=SEEDS {
                for i in 0..=SEEDS {
                    candidates.push((
                        round3(x0 + (x1 - x0) * i as f64 / SEEDS as f64),
                        round3(y0 + (y1 - y0) * j as f64 / SEEDS as f64),
                    ));
                }
            }
        }
        let mut best: Option<(f64, P)> = None;
        for p in candidates {
            let d = dist(p, center);
            if best.is_some_and(|(bd, _)| bd <= d) {
                continue;
            }
            if fill.region.holds_disc(p, self.via_r)
                && self.in_main_elsewhere(p, &fill.layer)
                && self.via_site_clear(p, &near)
            {
                best = Some((d, p));
            }
        }
        best.map(|(_, p)| p)
    }

    /// The nearest via site within reach of pad `p` with a clear straight
    /// track to it on `layer`, and the track's start: the centre of the pad's
    /// land on that layer (a land can be offset from the pad position), on
    /// the nanometre `apply_copper` rounds it to, so the track checked is the
    /// track written. `None` if that point is not in the land's copper.
    fn via_near_pad(&self, p: usize, layer: &str) -> Option<(P, P)> {
        let anchor = &self.model.pads[p];
        let entry = std::iter::once(p)
            .chain((0..self.model.pads.len()).filter(|&q| self.model.pads[q].same_pad(anchor)))
            .find(|&q| self.model.pads[q].on(layer))?;
        let pad = &self.model.pads[entry];
        let c = (on_nm(pad.land_center.0), on_nm(pad.land_center.1));
        if !ring_contains(&pad.contact, c) {
            return None;
        }
        let near = self.near(BBox::of([c]).expect("point").inflate(TRACK_REACH_MM));
        let steps = (TRACK_REACH_MM / PAD_SEARCH_STEP_MM).round() as i64;
        let mut candidates: Vec<(f64, P)> = Vec::new();
        for j in -steps..=steps {
            for i in -steps..=steps {
                let q = (
                    round3(c.0 + i as f64 * PAD_SEARCH_STEP_MM),
                    round3(c.1 + j as f64 * PAD_SEARCH_STEP_MM),
                );
                let d = dist(q, c);
                if d <= TRACK_REACH_MM {
                    candidates.push((d, q));
                }
            }
        }
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        candidates
            .into_iter()
            .map(|(_, q)| q)
            .find(|&q| {
                self.in_main_elsewhere(q, layer)
                    && self.via_site_clear(q, &near)
                    && self.track_clear(c, q, layer, entry, &near)
            })
            .map(|q| (c, q))
    }
}

struct Near {
    /// The planned vias that can matter, in planning order; `None` for all
    /// of them. Only a caller that plans no via while it uses this `Near`
    /// may narrow them (`plan_edge_stitching`, position by position).
    planned: Option<Vec<usize>>,
    pads: Vec<usize>,
    vias: Vec<usize>,
    tracks: Vec<usize>,
    keepouts: Vec<usize>,
    edges: Vec<usize>,
    areas: Vec<usize>,
}

/// The pads `entries` name, each pad once though its stack is several
/// entries.
fn pad_labels(model: &Model, entries: &[usize]) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for (k, &p) in entries.iter().enumerate() {
        let pad = &model.pads[p];
        if !entries[..k].iter().any(|&q| model.pads[q].same_pad(pad)) {
            labels.push(pad.label());
        }
    }
    labels
}

/// Why a group holds no connection to the main group, as far as the model
/// can tell.
fn isolation(model: &Model, group: &Group, net: &str) -> Value {
    if group.pads.is_empty() && group.vias.is_empty() && group.tracks.is_empty() {
        return json!({
            "kind": "no_connections",
            "detail": format!(
                "The fill touches no {net} pad, via or track: copper KiCad kept as a zone piece \
                 (island removal off, or the piece is above the zone's minimum island area)."
            ),
        });
    }
    if !group.vias.is_empty() {
        return json!({
            "kind": "vias_reach_no_main_copper",
            "detail": format!(
                "Its {net} vias join it only to other cut-off copper: on their other layers they \
                 land on no main {net} fill."
            ),
        });
    }
    let layers: BTreeSet<&str> = group
        .fills
        .iter()
        .map(|f| model.fills[*f].layer.as_str())
        .collect();
    json!({
        "kind": "no_layer_change",
        "detail": format!(
            "It holds {net} pads or tracks on {} only, with no via or through-hole pad to main \
             {net} fill on another layer; other copper or the zone outline separates it from main \
             fill on its own layer.",
            layers.into_iter().collect::<Vec<_>>().join(", ")
        ),
    })
}

// ─── The handler ─────────────────────────────────────────────────────────────

/// The board argument, resolved: a path that does not resolve is
/// `file_not_found`, and one that is not a regular file is `invalid_argument`.
fn canonical_board(args: &Value) -> Result<PathBuf, CallToolResult> {
    let path = get_path(args, "board").map_err(|error| invalid_arg("board", error.to_string()))?;
    let resolved = path.canonicalize().map_err(|error| {
        CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&path),
            format!("Board file not found: '{}' ({error})", path.display()),
        )
    })?;
    if !resolved.is_file() {
        return Err(invalid_arg(
            "board",
            format!(
                "expected a .kicad_pcb file, got a directory or other non-regular file: '{}'",
                path.display()
            ),
        ));
    }
    Ok(resolved)
}

fn optional_size(args: &Value, key: &str) -> Result<Option<f64>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        value => match value.as_f64() {
            Some(n) if n > 0.0 && n <= 25.0 => Ok(Some(n)),
            _ => Err(invalid_arg(
                key,
                "must be a number of millimetres greater than 0 and at most 25",
            )),
        },
    }
}

async fn handle_plan_zone_stitching(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = match canonical_board(args) {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    let net = match &args["net"] {
        Value::Null => "GND".to_string(),
        Value::String(s) if !s.is_empty() => s.clone(),
        _ => return Ok(invalid_arg("net", "must be a non-empty net name")),
    };
    let via_diameter = match optional_size(args, "via_diameter_mm") {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let via_drill = match optional_size(args, "via_drill_mm") {
        Ok(v) => v,
        Err(refusal) => return Ok(refusal),
    };
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let rules = match Rules::load(&board_path)? {
        Ok(rules) => rules,
        Err(refusal) => return Ok(refusal),
    };

    let observed = board_source::read_board(ctx, &board_path, source, "zone fill read", {
        let net = net.clone();
        move |client, document| live_model(client, document, &net)
    })
    .await?;
    let (model, board_from, evidence) = match observed {
        BoardRead::Live(model) => (model, board_source::FROM_IPC, board_source::live_evidence()),
        BoardRead::Saved(why) => {
            let content = match super::read_file_or_refusal(
                &board_path,
                "Board file",
                "Cannot read board",
            )? {
                Ok(content) => content,
                Err(refusal) => return Ok(refusal),
            };
            let parsed = {
                let net = net.clone();
                tokio::task::spawn_blocking(move || saved_model(&content, &net)).await?
            };
            let model = match parsed {
                Ok(model) => model,
                Err(error) => {
                    return Ok(CallToolResult::error_kind(
                        ToolErrorKind::MalformedFile {
                            path: board_path.display().to_string(),
                            reason: error.to_string(),
                        },
                        format!(
                            "Could not read the saved board {}: {error}",
                            board_path.display()
                        ),
                    ));
                }
            };
            (model, board_source::FROM_SAVED_BOARD, why.evidence())
        }
        BoardRead::Refused(refusal) => return Ok(refusal),
    };

    if !model.nets.contains(&net) {
        let mut known: Vec<&String> = model.nets.iter().collect();
        known.truncate(40);
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "net".to_string(),
                reason: format!("the board has no net '{net}'"),
            },
            format!(
                "The board has no net '{net}' (net names are case-sensitive). Nets on the board \
                 include: {}.",
                known
                    .iter()
                    .map(|n| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }

    let resolved = rules.resolve(Some(&net));
    let via_diameter_mm = via_diameter.unwrap_or(resolved.via_diameter);
    let via_drill_mm = via_drill.unwrap_or(resolved.via_drill);
    if let Some((field, sizes)) = via_size_fault(&rules, via_diameter_mm, via_drill_mm) {
        // Neither size came from the caller: the net class itself holds them.
        if via_drill.is_none() && via_diameter.is_none() {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "plan_zone_stitching".to_string(),
                    reasons: vec![format!("net class '{}': {sizes}", resolved.class)],
                },
                format!(
                    "Net '{net}' takes its via size from net class '{}', and {sizes}. Fix the \
                     class or the board minimums in Board Setup, or pass via_diameter_mm and \
                     via_drill_mm.",
                    resolved.class
                ),
            ));
        }
        // Name a size the caller gave, the one at fault where they gave it.
        let field = match (field, via_diameter.is_some(), via_drill.is_some()) {
            ("via_drill_mm", _, true) | ("via_diameter_mm", false, true) => "via_drill_mm",
            _ if via_diameter.is_some() => "via_diameter_mm",
            _ => "via_drill_mm",
        };
        return Ok(invalid_arg(field, &sizes));
    }

    // The search is CPU work bounded by the board; keep it off the request
    // executor.
    let body = tokio::task::spawn_blocking(move || {
        plan(
            &model,
            &net,
            &rules,
            &resolved,
            via_diameter_mm,
            via_drill_mm,
            PlanInput {
                board_path: &board_path,
                size_from_argument: (via_diameter.is_some(), via_drill.is_some()),
                board_from,
                evidence,
            },
        )
    })
    .await?;
    Ok(CallToolResult::json(&body))
}

/// What makes a via of `diameter` and `drill` one `apply_copper` refuses or
/// DRC flags, with the argument it is about: a drill not smaller than the
/// via, compared on the nanometre as `apply_copper` compares it, then the
/// board's minimum through-hole drill, via diameter and annular width.
fn via_size_fault(rules: &Rules, diameter: f64, drill: f64) -> Option<(&'static str, String)> {
    let (d, h) = (mm_to_nm(diameter), mm_to_nm(drill));
    if h >= d {
        return Some((
            "via_drill_mm",
            format!("the via drill ({drill} mm) must be smaller than its diameter ({diameter} mm)"),
        ));
    }
    if h < mm_to_nm(rules.min_through_hole) {
        return Some((
            "via_drill_mm",
            format!(
                "the via drill ({drill} mm) is below the board's minimum through-hole diameter \
                 (min_through_hole_diameter {} mm)",
                rules.min_through_hole
            ),
        ));
    }
    if d < mm_to_nm(rules.min_via_diameter) {
        return Some((
            "via_diameter_mm",
            format!(
                "the via diameter ({diameter} mm) is below the board's minimum via diameter \
                 (min_via_diameter {} mm)",
                rules.min_via_diameter
            ),
        ));
    }
    // Annular width in nanometres, doubled to stay whole.
    if d - h < 2 * mm_to_nm(rules.min_via_annular_width) {
        return Some((
            "via_diameter_mm",
            format!(
                "the via's annular width ({} mm) is below the board's minimum \
                 (min_via_annular_width {} mm)",
                nm_to_mm(d - h) / 2.0,
                rules.min_via_annular_width
            ),
        ));
    }
    None
}

struct PlanInput<'a> {
    board_path: &'a Path,
    size_from_argument: (bool, bool),
    board_from: &'static str,
    evidence: Value,
}

fn plan(
    model: &Model,
    net: &str,
    rules: &Rules,
    resolved: &Resolved,
    via_diameter_mm: f64,
    via_drill_mm: f64,
    input: PlanInput<'_>,
) -> Value {
    let rules_json = json!({
        "source": rules.source,
        "project_file": rules.project.display().to_string(),
        "net_class": resolved.class,
        "clearance_mm": resolved.clearance.max(rules.min_clearance),
        "track_width_mm": on_nm(resolved.track_width.max(rules.min_track_width)),
        "via_diameter_mm": via_diameter_mm,
        "via_drill_mm": via_drill_mm,
        "via_size_source": if input.size_from_argument.0 || input.size_from_argument.1 { "argument" } else { "net_class" },
        "hole_clearance_mm": rules.hole_clearance,
        "hole_to_hole_mm": rules.hole_to_hole,
        "min_clearance_mm": rules.min_clearance,
        "min_through_hole_mm": rules.min_through_hole,
        "min_via_diameter_mm": rules.min_via_diameter,
        "min_via_annular_width_mm": rules.min_via_annular_width,
        "min_track_width_mm": rules.min_track_width,
        "copper_edge_clearance_mm": rules.copper_edge_clearance,
    });
    let mut not_checked = vec![
        "other nets' zone fills (refill_zones pours them again around new copper)".to_string(),
        "custom rules in the .kicad_dru".to_string(),
    ];
    for (what, count) in &model.approximated {
        not_checked.push(format!("{count} {what}"));
    }
    if model.copper_text > 0 {
        not_checked.push(format!(
            "{} copper text item(s) (text, text boxes, dimensions and visible fields on \
             copper layers): their extent is KiCad's font layout, so run_drc checks them",
            model.copper_text
        ));
    }
    let skipped: BTreeMap<&str, usize> = model.skipped.clone();

    // With no fill there is nothing to group, and no pad, via or track pairs
    // need comparing.
    let groups = if model.fills.is_empty() {
        Vec::new()
    } else {
        groups(model, net)
    };
    let status = if model.net_zones.is_empty() {
        "no_zones"
    } else if model.fills.is_empty() && !model.unfilled_zones.is_empty() {
        "zones_unfilled"
    } else if model.fills.is_empty() {
        "no_fill"
    } else if groups.len() <= 1 {
        "connected"
    } else {
        "islands_found"
    };

    let main_fills: Vec<&Fill> = groups
        .first()
        .map(|g| g.fills.iter().map(|f| &model.fills[*f]).collect())
        .unwrap_or_default();
    let mut planner = Planner::new(
        model,
        net,
        rules,
        resolved,
        (via_diameter_mm, via_drill_mm),
        main_fills,
    );

    let mut islands = Vec::new();
    let mut plan_vias = Vec::new();
    let mut plan_tracks = Vec::new();
    let mut unresolved = 0usize;
    for (index, group) in groups.iter().enumerate().skip(1) {
        let mut fills = group.fills.clone();
        fills.sort_by(|a, b| {
            model.fills[*b]
                .region
                .area
                .total_cmp(&model.fills[*a].region.area)
        });
        let bbox = fills
            .iter()
            .map(|f| model.fills[*f].region.bbox)
            .reduce(BBox::union)
            .expect("an island holds fill");
        let layers: BTreeSet<&str> = fills
            .iter()
            .map(|f| model.fills[*f].layer.as_str())
            .collect();
        let mut layers: Vec<&str> = layers.into_iter().collect();
        layers.sort_by_key(|l| copper_rank(l));
        let proposal = planner.propose(group);
        let via_json = |at: P| {
            json!({
                "position": { "x": at.0, "y": at.1 },
                "size": via_diameter_mm,
                "drill": via_drill_mm,
                "net": net,
            })
        };
        let proposal_json = match &proposal {
            Proposal::Via { at, piece } => {
                plan_vias.push(via_json(*at));
                json!({
                    "kind": "via",
                    "via": via_json(*at),
                    "detail": format!(
                        "Via inside the island's {} piece and inside main {net} fill on another layer.",
                        model.fills[*piece].layer
                    ),
                })
            }
            Proposal::TrackAndVia {
                pad,
                start: c,
                at,
                layer,
            } => {
                let c = *c;
                let track = json!({
                    "start": { "x": c.0, "y": c.1 },
                    "end": { "x": at.0, "y": at.1 },
                    "width": planner.track_width,
                    "layer": layer,
                    "net": net,
                });
                plan_vias.push(via_json(*at));
                plan_tracks.push(track.clone());
                json!({
                    "kind": "track_and_via",
                    "via": via_json(*at),
                    "track": track,
                    "detail": format!(
                        "No via fits inside the island; a via in main {net} fill on another layer, \
                         {} mm from pad {}, with a straight {layer} track to it.",
                        round3(dist(c, *at)),
                        model.pads[*pad].label()
                    ),
                })
            }
            Proposal::Unresolved(reason) => {
                unresolved += 1;
                json!({ "kind": "unresolved", "reason": reason })
            }
        };
        islands.push(json!({
            "index": index,
            "layers": layers,
            "area_mm2": round3(group.area),
            "bbox": bbox.json(),
            "pieces": fills.iter().map(|f| {
                let fill = &model.fills[*f];
                json!({
                    "layer": fill.layer,
                    "zone": fill.zone,
                    "area_mm2": round3(fill.region.area),
                    "bbox": fill.region.bbox.json(),
                })
            }).collect::<Vec<_>>(),
            "pads": pad_labels(model, &group.pads),
            "vias": group.vias.iter().map(|v| {
                let via = &model.vias[*v];
                json!({ "x": round3(via.at.0), "y": round3(via.at.1) })
            }).collect::<Vec<_>>(),
            "isolation": isolation(model, group, net),
            "proposal": proposal_json,
        }));
    }

    let main_json = groups.first().map(|g| {
        let layers: BTreeSet<&str> = g
            .fills
            .iter()
            .map(|f| model.fills[*f].layer.as_str())
            .collect();
        let mut layers: Vec<&str> = layers.into_iter().collect();
        layers.sort_by_key(|l| copper_rank(l));
        json!({
            "rule": "largest total fill area",
            "layers": layers,
            "area_mm2": round3(g.area),
            "piece_count": g.fills.len(),
            "pad_count": pad_labels(model, &g.pads).len(),
            "via_count": g.vias.len(),
        })
    });

    let note = match status {
        "no_zones" => format!(
            "The board has no zone on net '{net}', so there is no pour to stitch. Add one with \
             add_copper_pour or add_zone first."
        ),
        "zones_unfilled" => format!(
            "No zone of net '{net}' is filled ({}), so there are no pour pieces to check. Run \
             refill_zones, save if reading the saved file, and call again.",
            model.unfilled_zones.join(", ")
        ),
        "no_fill" => format!(
            "The zones of net '{net}' are filled but hold no copper, so there are no pour pieces \
             to check."
        ),
        "connected" => format!(
            "Every filled piece of net '{net}' is one connected group; no stitching needed."
        ),
        _ if unresolved == 0 => format!(
            "{} island(s) of net '{net}' found, each with a proposal. This is a proposal: \
             dry-run plan with apply_copper, apply it with dry_run false and that dry run's \
             plan_revision as expected_plan_revision, then refill_zones, and run_drc with \
             sync_live_board true (it saves the live board, so DRC checks the applied plan).",
            islands.len()
        ),
        _ if unresolved == islands.len() => format!(
            "{} island(s) of net '{net}' found, none with a proposal (see each island's \
             reason). The plan is empty: there is nothing to apply.",
            islands.len()
        ),
        _ => format!(
            "{} island(s) of net '{net}' found, {unresolved} without a proposal (see each \
             island's reason). The plan covers the rest: apply it with apply_copper, then \
             refill_zones, and run_drc with sync_live_board true to check it.",
            islands.len()
        ),
    };

    let note = if model.unfilled_zones.is_empty() || status == "zones_unfilled" {
        note
    } else {
        format!(
            "{note} Not filled, so not checked: {}; run refill_zones for a complete answer.",
            model.unfilled_zones.join(", ")
        )
    };

    // What the answer could not look at. A `connected` status (or a missing
    // island) is only as good as this: an unfilled zone has no pieces to
    // join, an unreadable item joins nothing, and an approximated pad outline
    // is larger than the pad, so it can join copper the pad does not reach.
    let mut gaps = Vec::new();
    if !model.unfilled_zones.is_empty() {
        gaps.push("unfilled_zones");
    }
    if !model.skipped.is_empty() {
        gaps.push("skipped_items");
    }
    if !model.approximated.is_empty() {
        gaps.push("approximated_pads");
    }
    // Copper text limits only a plan that adds copper.
    if model.copper_text > 0 && !(plan_tracks.is_empty() && plan_vias.is_empty()) {
        gaps.push("copper_text");
    }
    let coverage = json!({
        "status": if gaps.is_empty() { "complete" } else { "partial" },
        "gaps": gaps,
    });

    let mut body = json!({
        "board": input.board_path.display().to_string(),
        "net": net,
        "status": status,
        "note": note,
        "zone_count": model.net_zones.len(),
        "unfilled_zones": model.unfilled_zones,
        "fill_piece_count": model.fills.len(),
        "group_count": groups.len(),
        "main_group": main_json,
        "island_count": islands.len(),
        "unresolved_count": unresolved,
        "islands": islands,
        "plan": { "tracks": plan_tracks, "vias": plan_vias },
        "rules": rules_json,
        "coverage": coverage,
        "not_checked": not_checked,
        "skipped_items": skipped,
        "approximated_pads": model.approximated,
    });
    board_source::provenance(
        &mut body,
        json!({
            "board": input.board_from,
            "rules": rules.source,
            "islands": board_source::FROM_DERIVED,
            "plan": board_source::FROM_DERIVED,
        }),
        input.evidence,
    );
    body
}

// `plan_edge_stitching` (#1600) reads the board with this module's model,
// rules and via checks, so it lives below it.
#[path = "pcb_edge_stitching.rs"]
mod edge_stitching;
pub(crate) use edge_stitching::tool as edge_stitching_tool;

// So does `audit_reference_planes` (#2102).
#[path = "pcb_reference_planes.rs"]
mod reference_planes;
pub(crate) use reference_planes::tool as reference_planes_tool;

#[cfg(test)]
#[path = "pcb_zone_stitching_tests.rs"]
mod tests;
