//! Structural queries over a `.kicad_pcb` tree.
//!
//! These exist because `SexpNode::find_all` is **direct children only**, which
//! is easy to forget: `footprint`, `segment`, `via` and `net` *are* direct
//! children of `(kicad_pcb …)`, so `tree.find_all("footprint")` is right — and
//! `pad` is not, so `tree.find_all("pad")` silently returns 0 on every board
//! ever written. Design review reported `pads: 0` for the whole life of its
//! coverage block because of exactly that (#246).
//!
//! # Malformed-item policy
//!
//! A copper item missing a load-bearing field (a segment without an endpoint,
//! a via without a drill) is **skipped and counted**, never fabricated: a
//! coordinate defaulted to 0.0 places phantom copper at the board origin and
//! everything downstream — placement, test-point selection, voltage drop —
//! computes confidently from it. Every scan therefore returns a [`Scan`]
//! carrying the parsed items *and* how many matching nodes were dropped, so a
//! caller can refuse to trust a board that lost items rather than never
//! finding out.
//!
//! # Net identity
//!
//! Items name their net two ways depending on the file format (see
//! [`crate::net`]): KiCad 10 writes `(net "GND")` in place; KiCad ≤ 9 writes
//! `(net 2)` and declares `(net 2 "GND")` once at top level. The scans here
//! resolve both to the net **name**, using the board's own top-level table for
//! the numeric form, so the same physical net gets the same key whichever
//! format wrote the file. The unconnected pseudo-net (net 0 / the empty name)
//! resolves to `None` — copper with no net is a real state, not a net called
//! `""`.

use crate::ellipse::Ellipse;
use crate::net;
use crate::parser::SexpNode;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Every footprint on a board, in file order.
///
/// Footprints are direct children of `(kicad_pcb …)`, so this is a thin
/// wrapper — it exists so pad counting has an obvious partner and callers stop
/// reaching for `find_all` directly on the root.
pub fn footprints(tree: &SexpNode) -> Vec<&SexpNode> {
    tree.find_all("footprint")
}

/// Count each placed footprint's direct groups, not board-level memberships.
/// A missing lookup is distinct from a footprint with zero groups. Refuse an
/// inventory without unique, nonempty footprint UUIDs.
pub fn footprint_owned_group_counts(
    tree: &SexpNode,
) -> Result<BTreeMap<&str, usize>, crate::SexpError> {
    let mut counts = BTreeMap::new();
    for footprint in footprints(tree) {
        let id = footprint
            .find_str("uuid")
            .filter(|id| !id.is_empty())
            .ok_or_else(|| crate::SexpError::MissingNode("placed footprint UUID".into()))?;
        if counts
            .insert(id, footprint.find_all("group").len())
            .is_some()
        {
            return Err(crate::SexpError::InvalidValue(format!(
                "footprint UUID {id} appears twice"
            )));
        }
    }
    Ok(counts)
}

/// Every pad on the board, across all footprints.
///
/// Pads live one level down, inside each `(footprint …)`. Call this rather
/// than `tree.find_all("pad")`, which cannot ever match.
pub fn pads(tree: &SexpNode) -> Vec<&SexpNode> {
    footprints(tree)
        .into_iter()
        .flat_map(|fp| fp.find_all("pad"))
        .collect()
}

/// How many pads the board has. Zero from a board that has footprints means
/// something is wrong with the board or the parse — it is not a normal state.
pub fn count_pads(tree: &SexpNode) -> usize {
    pads(tree).len()
}

/// The result of a lossy structural scan: everything that parsed, plus how
/// many nodes matched the tag but were too malformed to represent.
///
/// `skipped` is the module's alternative to silently dropping or — worse —
/// zero-filling broken items (see the module docs). `skipped > 0` on a
/// KiCad-authored board means the file or the parser is wrong; callers that
/// feed analysis tools should surface it, not ignore it.
#[derive(Debug, Clone, PartialEq)]
pub struct Scan<T> {
    /// Items that carried every load-bearing field, in file order.
    pub items: Vec<T>,
    /// Nodes with the right tag that were dropped for missing or non-finite
    /// load-bearing fields.
    pub skipped: usize,
}

/// One `(segment …)` — a straight copper track.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
    /// Track width in mm. Guaranteed finite and > 0 — a segment claiming
    /// otherwise is skipped, because zero-width copper poisons every
    /// resistance/current computation built on it.
    pub width: f64,
    pub layer: String,
    /// Resolved net name (see the module docs); `None` is the unconnected
    /// pseudo-net.
    pub net: Option<String>,
    pub uuid: Option<String>,
}

/// One `(via …)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Via {
    pub x: f64,
    pub y: f64,
    /// Pad (annular) diameter in mm; finite and > 0.
    pub size: f64,
    /// Drill diameter in mm; finite and > 0. KiCad always writes it, so a via
    /// without one is malformed — the netclass default it once implied cannot
    /// be recovered from the board file alone.
    pub drill: f64,
    /// The copper layers the via spans, e.g. `["F.Cu", "B.Cu"]`.
    pub layers: Vec<String>,
    /// Resolved net name; `None` is the unconnected pseudo-net.
    pub net: Option<String>,
    pub uuid: Option<String>,
}

/// One authored element in a zone's ordered `(polygon (pts …))` path.
///
/// KiCad writes straight corners as `(xy …)` and curved portions as exact
/// three-point `(arc (start …) (mid …) (end …))` forms. Keeping that
/// distinction avoids replacing authored curves with invented straight
/// segments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoneOutlineElement {
    Point((f64, f64)),
    Arc {
        start: (f64, f64),
        mid: (f64, f64),
        end: (f64, f64),
    },
}

/// The authored outline of one `(zone …)` — the polygon the user drew, not
/// the filled copper (`filled_polygon`), which refills on every pour and can
/// be absent entirely on an unfilled zone.
#[derive(Debug, Clone, PartialEq)]
pub struct ZoneOutline {
    /// Resolved net name; `None` covers both the unconnected pseudo-net and
    /// net-less zones (keepouts).
    pub net: Option<String>,
    /// Layers the zone lives on: KiCad 10 writes `(layers …)` (plural), older
    /// single-layer zones `(layer …)`. Both shapes land here.
    pub layers: Vec<String>,
    /// Outline vertices of the zone's first `(polygon (pts …))`, in file
    /// order. Always ≥ 3 points — fewer cannot enclose area, so such a zone
    /// is skipped.
    pub points: Vec<(f64, f64)>,
}

/// A zone's complete authored outline, including exact curved segments.
///
/// This is intentionally separate from [`ZoneOutline`]: adding an `elements`
/// field to that existing public struct would break downstream struct literals
/// and exhaustive patterns. Use [`lossless_zone_outlines`] when every authored
/// path element must be retained; [`zones`] remains the point-only compatibility
/// scanner.
#[derive(Debug, Clone, PartialEq)]
pub struct LosslessZoneOutline {
    /// Resolved net name; `None` covers both the unconnected pseudo-net and
    /// net-less zones (keepouts).
    pub net: Option<String>,
    /// Layers the zone lives on, normalized across legacy `(layer …)` and
    /// KiCad 10 `(layers …)` forms.
    pub layers: Vec<String>,
    /// Exact ordered geometry from the first authored `(polygon (pts …))`.
    pub elements: Vec<ZoneOutlineElement>,
}

/// Every routed track segment on the board.
///
/// Segments are direct children of `(kicad_pcb …)` in every format KiCad has
/// written — verified against the KiCad 9 and 10 demo corpus, not assumed
/// (#246). Curved tracks (`(arc …)`) are a different node and are *not*
/// included here.
pub fn tracks(tree: &SexpNode) -> Scan<Track> {
    let table = top_level_net_table(tree);
    let mut items = Vec::new();
    let mut skipped = 0usize;
    for seg in tree.find_all("segment") {
        let parsed = (|| {
            let (x1, y1) = point(seg, "start")?;
            let (x2, y2) = point(seg, "end")?;
            let width = seg
                .find_f64("width")
                .filter(|w| w.is_finite() && *w > 0.0)?;
            let layer = seg.find_str("layer")?.to_string();
            Some(Track {
                x1,
                y1,
                x2,
                y2,
                width,
                layer,
                net: resolve_net(seg, &table),
                uuid: seg.find_str("uuid").map(str::to_string),
            })
        })();
        match parsed {
            Some(t) => items.push(t),
            None => skipped += 1,
        }
    }
    Scan { items, skipped }
}

/// Every via on the board (direct children of `(kicad_pcb …)`).
pub fn vias(tree: &SexpNode) -> Scan<Via> {
    let table = top_level_net_table(tree);
    let mut items = Vec::new();
    let mut skipped = 0usize;
    for via in tree.find_all("via") {
        let parsed = (|| {
            let (x, y) = point(via, "at")?;
            let size = via.find_f64("size").filter(|v| v.is_finite() && *v > 0.0)?;
            let drill = via
                .find_f64("drill")
                .filter(|v| v.is_finite() && *v > 0.0)?;
            let layers_node = via.find("layers")?;
            let layers: Vec<String> = layers_node
                .children()?
                .iter()
                .skip(1)
                .filter_map(|c| c.as_str())
                .map(str::to_string)
                .collect();
            if layers.is_empty() {
                return None;
            }
            Some(Via {
                x,
                y,
                size,
                drill,
                layers,
                net: resolve_net(via, &table),
                uuid: via.find_str("uuid").map(str::to_string),
            })
        })();
        match parsed {
            Some(v) => items.push(v),
            None => skipped += 1,
        }
    }
    Scan { items, skipped }
}

/// The authored outline of every zone on the board.
///
/// Only the first `(polygon …)` of each zone is read — that is the outline
/// the user drew; a zone can additionally carry rule areas and per-layer
/// `filled_polygon`s that are derived data.
pub fn zones(tree: &SexpNode) -> Scan<ZoneOutline> {
    let table = top_level_net_table(tree);
    let mut items = Vec::new();
    let mut skipped = 0usize;
    for zone in tree.find_all("zone") {
        let parsed = (|| {
            // KiCad 10 zones write (layers …); legacy single-layer zones
            // write (layer …). Read whichever shape is present.
            let layers: Vec<String> = match zone.find("layers") {
                Some(node) => node
                    .children()?
                    .iter()
                    .skip(1)
                    .filter_map(|c| c.as_str())
                    .map(str::to_string)
                    .collect(),
                None => vec![zone.find_str("layer")?.to_string()],
            };
            if layers.is_empty() {
                return None;
            }
            let pts = zone.find("polygon")?.find("pts")?;
            let points: Vec<(f64, f64)> = pts
                .find_all("xy")
                .into_iter()
                .map(SexpNode::finite_pair)
                .collect::<Option<Vec<_>>>()?;
            if points.len() < 3 {
                return None; // fewer than 3 vertices encloses no area
            }
            Some(ZoneOutline {
                net: resolve_net(zone, &table),
                layers,
                points,
            })
        })();
        match parsed {
            Some(z) => items.push(z),
            None => skipped += 1,
        }
    }
    Scan { items, skipped }
}

/// Every zone's complete authored outline, preserving straight and curved
/// path elements in file order.
///
/// Unlike [`zones`], this scanner accepts valid arc-only outlines. It fails
/// closed per zone: incomplete or duplicate arc tags, non-finite or trailing
/// coordinate data, and unknown path element kinds increment `skipped` rather
/// than returning a result with silently discarded geometry.
pub fn lossless_zone_outlines(tree: &SexpNode) -> Scan<LosslessZoneOutline> {
    let table = top_level_net_table(tree);
    let mut items = Vec::new();
    let mut skipped = 0usize;
    for zone in tree.find_all("zone") {
        let parsed = (|| {
            let layers: Vec<String> = match zone.find("layers") {
                Some(node) => node
                    .children()?
                    .iter()
                    .skip(1)
                    .filter_map(|c| c.as_str())
                    .map(str::to_string)
                    .collect(),
                None => vec![zone.find_str("layer")?.to_string()],
            };
            if layers.is_empty() {
                return None;
            }

            let elements = zone_path_elements(zone.find("polygon")?.find("pts")?)?;
            let defining_coordinate_count: usize = elements
                .iter()
                .map(|element| match element {
                    ZoneOutlineElement::Point(_) => 1,
                    ZoneOutlineElement::Arc { .. } => 3,
                })
                .sum();
            if defining_coordinate_count < 3 {
                return None;
            }

            Some(LosslessZoneOutline {
                net: resolve_net(zone, &table),
                layers,
                elements,
            })
        })();
        match parsed {
            Some(z) => items.push(z),
            None => skipped += 1,
        }
    }
    Scan { items, skipped }
}

/// The ordered elements of one zone path, a `(pts …)` of `(xy …)` and
/// `(arc …)`, as [`lossless_zone_outlines`] reads a zone's first. `None` for
/// a path with an incomplete, duplicated or unknown element.
pub fn zone_path_elements(pts: &SexpNode) -> Option<Vec<ZoneOutlineElement>> {
    pts.children()?
        .iter()
        .skip(1)
        .map(|node| match node.head()? {
            "xy" => Some(ZoneOutlineElement::Point(exact_coordinate_pair(node)?)),
            "arc" => exact_outline_arc(node),
            _ => None,
        })
        .collect()
}

/// The board outline's proven geometry class (#594).
///
/// A bounding box is not the outline: for any board whose Edge.Cuts shape is
/// not a rectangle — concave, notched, rounded, or just rotated — a point
/// can sit inside the bbox while outside the true board. Every containment
/// claim that matters (does this footprint fit, is this plan in bounds) has
/// to know which case it is in rather than silently trusting the bbox.
///
/// This type draws the line **without** implementing a polygon/arc/cutout
/// containment engine: it classifies whether the parsed Edge.Cuts geometry
/// is *provably* an axis-aligned rectangle (in which case bbox containment
/// is exact, not an approximation) or merely *parses* into some other shape
/// the bbox cannot prove anything about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OutlineShape {
    /// No Edge.Cuts graphics, or any one of them malformed — the same
    /// all-or-nothing rule [`board_outline_bbox`] always used.
    Missing,
    /// Provably an axis-aligned rectangle: a single `gr_rect`, a single
    /// 4-vertex `gr_poly` whose edges, in order, are the rectangle's four
    /// sides, or exactly four `gr_line` segments that are its four sides,
    /// each once. Bbox containment against this shape is exact containment,
    /// not an approximation.
    Rectangular { bbox: (f64, f64, f64, f64) },
    /// Edge.Cuts geometry that parses cleanly but is not provably
    /// rectangular — any arc, circle, or curve; a rotated or non-4-vertex
    /// `gr_poly`; more than one boundary element. The bbox is reported for
    /// advisory display only; it is never a containment proof.
    Unproven { bbox: (f64, f64, f64, f64) },
}

impl OutlineShape {
    /// The advisory bbox, present for every class except `Missing`.
    pub fn bbox(self) -> Option<(f64, f64, f64, f64)> {
        match self {
            OutlineShape::Missing => None,
            OutlineShape::Rectangular { bbox } | OutlineShape::Unproven { bbox } => Some(bbox),
        }
    }
}

const EDGE_TAGS: [&str; 8] = [
    "gr_line",
    "gr_rect",
    "gr_arc",
    "gr_circle",
    "gr_curve",
    "gr_poly",
    "gr_ellipse",
    "gr_ellipse_arc",
];

/// Classify the board outline's proven shape — see [`OutlineShape`].
pub fn board_outline_shape(tree: &SexpNode) -> OutlineShape {
    let mut acc: Option<(f64, f64, f64, f64)> = None;
    let mut edges: Vec<(&str, &SexpNode)> = Vec::new();
    for child in tree.children().unwrap_or(&[]) {
        let Some(head) = child.head() else { continue };
        if !EDGE_TAGS.contains(&head) || child.find_str("layer") != Some("Edge.Cuts") {
            continue;
        }
        let Some(bb) = graphic_bbox(child, head) else {
            return OutlineShape::Missing;
        };
        acc = Some(match acc {
            None => bb,
            Some((x0, y0, x1, y1)) => (x0.min(bb.0), y0.min(bb.1), x1.max(bb.2), y1.max(bb.3)),
        });
        edges.push((head, child));
    }
    let Some(bbox) = acc else {
        return OutlineShape::Missing;
    };
    if is_axis_aligned_rectangle(&edges, bbox) {
        OutlineShape::Rectangular { bbox }
    } else {
        OutlineShape::Unproven { bbox }
    }
}

/// Whether `edges` (the full Edge.Cuts graphic set, in source order) reduces
/// to exactly one axis-aligned rectangle: a single `gr_rect`; a single
/// `gr_poly` whose deduplicated vertices, taken in order, trace the bbox
/// perimeter; or exactly four `gr_line` segments that are the bbox's four
/// sides, each exactly once.
///
/// Corner membership alone is not a proof: four lines can touch all four
/// corners while one side is doubled and another missing (an open outline),
/// and a polygon's four corners in bow-tie order cross itself. Both reduce
/// to [`is_bbox_perimeter`], which checks the sides, not the points.
fn is_axis_aligned_rectangle(edges: &[(&str, &SexpNode)], bbox: (f64, f64, f64, f64)) -> bool {
    let (x0, y0, x1, y1) = bbox;
    if x0 >= x1 || y0 >= y1 {
        return false; // Degenerate (zero-area) bbox proves nothing.
    }
    // Perimeter order: corner `i` and corner `(i + 1) % 4` share a side.
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];

    match edges {
        [("gr_rect", _)] => true,
        [("gr_poly", node)] => {
            let Some(pts) = node.find("pts") else {
                return false;
            };
            let mut verts: Vec<(f64, f64)> = Vec::new();
            for xy in pts.find_all("xy") {
                let (Some(x), Some(y)) = (xy.get_f64(1), xy.get_f64(2)) else {
                    return false;
                };
                if verts.last() != Some(&(x, y)) {
                    verts.push((x, y));
                }
            }
            if verts.len() > 1 && verts.first() == verts.last() {
                verts.pop();
            }
            if verts.len() != 4 {
                return false;
            }
            // The polygon closes implicitly: its sides are consecutive
            // vertex pairs, including last → first.
            let sides: Vec<_> = (0..4).map(|i| (verts[i], verts[(i + 1) % 4])).collect();
            is_bbox_perimeter(&sides, &corners)
        }
        [
            ("gr_line", _),
            ("gr_line", _),
            ("gr_line", _),
            ("gr_line", _),
        ] => {
            let mut sides = Vec::with_capacity(4);
            for (_, node) in edges {
                let (Some(s), Some(e)) = (point(node, "start"), point(node, "end")) else {
                    return false;
                };
                sides.push((s, e));
            }
            is_bbox_perimeter(&sides, &corners)
        }
        _ => false,
    }
}

/// One straight outline edge, `(start, end)`.
type Segment = ((f64, f64), (f64, f64));

/// Whether `sides` are exactly the four sides of the rectangle whose
/// `corners` are given in perimeter order — each side present once, in
/// either direction. Four such sides are necessarily axis-aligned, connected
/// and closed, with no diagonal or self-crossing edge: a side joining
/// opposite corners, a repeated side (which leaves another missing), or an
/// endpoint off the corners fails.
fn is_bbox_perimeter(sides: &[Segment], corners: &[(f64, f64); 4]) -> bool {
    let corner_index = |p: (f64, f64)| corners.iter().position(|c| close(*c, p));
    let mut seen = [false; 4];
    for &(a, b) in sides {
        let (Some(i), Some(j)) = (corner_index(a), corner_index(b)) else {
            return false;
        };
        if j == (i + 1) % 4 {
            seen[i] = true;
        } else if i == (j + 1) % 4 {
            seen[j] = true;
        } else {
            return false; // Same corner twice, or opposite corners (a diagonal).
        }
    }
    sides.len() == 4 && seen == [true; 4]
}

fn close_scalar(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

fn close(a: (f64, f64), b: (f64, f64)) -> bool {
    close_scalar(a.0, b.0) && close_scalar(a.1, b.1)
}

/// Bounding box `(min_x, min_y, max_x, max_y)` of the board outline: every
/// `Edge.Cuts` graphic that is a direct child of `(kicad_pcb …)` — `gr_line`,
/// `gr_rect`, `gr_arc`, `gr_circle`, `gr_curve`, `gr_poly`, `gr_ellipse`,
/// `gr_ellipse_arc`.
///
/// Arcs and ellipses use exact extrema ([`crate::geometry::arc_bbox`],
/// [`crate::ellipse::Ellipse::bbox`]): a board whose
/// outline bulges through a fillet or a semicircular edge is wider than its
/// endpoints say. Bézier `gr_curve`s use the control-point hull, which is a
/// (tight enough) superset of the curve. `gr_poly` outlines — KiCad's native
/// way to draw a non-rectangular or concave board edge — use the same
/// vertex-hull bbox, but it is exact rather than a superset: polygon edges
/// are straight, so the vertices *are* the extrema.
///
/// All-or-nothing: `None` when there are no Edge.Cuts graphics **or when any
/// of them is malformed**. A partial outline bbox looks exactly like a
/// finished one and silently mis-sizes the board, so a single broken edge
/// graphic invalidates the answer rather than shrinking it.
///
/// This bbox is **not** a containment proof for non-rectangular shapes — see
/// [`board_outline_shape`] and [`OutlineShape`], which every placement
/// containment check should use instead.
pub fn board_outline_bbox(tree: &SexpNode) -> Option<(f64, f64, f64, f64)> {
    board_outline_shape(tree).bbox()
}

/// Like KiCad's `BOARD::ComputeBoundingBox(true)`, merge the stroked boxes of
/// Edge.Cuts shapes on both the board and its footprints, without chaining them.
pub fn board_edges_bbox(tree: &SexpNode) -> Option<crate::bounds::Bbox> {
    use crate::bounds::shape_bbox;

    let mut outline = None;
    for edge in tree.children()?.iter().filter(|n| {
        n.head().is_some_and(|tag| EDGE_TAGS.contains(&tag))
            && n.find_str("layer") == Some("Edge.Cuts")
    }) {
        outline = Some(merge_bbox(outline, shape_bbox(edge, None)?));
    }
    for fp in footprints(tree) {
        for edge in fp.children()?.iter().filter(|n| is_footprint_edge_shape(n)) {
            let (fx, fy, rot) = footprint_root_at(fp)?;
            let place = |x, y| crate::geometry::transform_pad(x, y, fx, fy, rot);
            outline = Some(merge_bbox(outline, shape_bbox(edge, Some(&place))?));
        }
    }
    outline
}

/// Bbox of a single edge graphic; `None` when a load-bearing coordinate is
/// missing or non-finite.
fn graphic_bbox(node: &SexpNode, head: &str) -> Option<(f64, f64, f64, f64)> {
    match head {
        "gr_line" | "gr_rect" => {
            let (x1, y1) = point(node, "start")?;
            let (x2, y2) = point(node, "end")?;
            Some((x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)))
        }
        "gr_arc" => {
            let start = point(node, "start")?;
            let mid = point(node, "mid")?;
            let end = point(node, "end")?;
            Some(crate::geometry::arc_bbox(start, mid, end))
        }
        "gr_circle" => {
            let (cx, cy) = point(node, "center")?;
            let (ex, ey) = point(node, "end")?;
            let r = (ex - cx).hypot(ey - cy);
            Some((cx - r, cy - r, cx + r, cy + r))
        }
        // Cubic Bézier: the control polygon contains the curve, so its hull
        // is a valid (if slightly loose) bbox.
        //
        // gr_poly: a straight-edged polygon, so the same vertex-hull bbox is
        // exact rather than a superset.
        "gr_curve" | "gr_poly" => pts_bbox(node),
        "gr_ellipse" | "gr_ellipse_arc" => Some(Ellipse::read(node)?.bbox()),
        _ => None,
    }
}

/// Bbox of every `(xy x y)` vertex under a node's `pts` child.
fn pts_bbox(node: &SexpNode) -> Option<(f64, f64, f64, f64)> {
    let pts = node.find("pts")?;
    let mut acc: Option<(f64, f64, f64, f64)> = None;
    for xy in pts.find_all("xy") {
        let (x, y) = xy.finite_pair()?;
        acc = Some(match acc {
            None => (x, y, x, y),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        });
    }
    acc
}

/// A coordinate pair with no omitted or trailing fields.
pub fn exact_coordinate_pair(node: &SexpNode) -> Option<(f64, f64)> {
    (node.children()?.len() == 3)
        .then(|| node.finite_pair())
        .flatten()
}

/// An arc with exactly one complete `start`, `mid`, and `end` child and no
/// additional data. This keeps the lossless scanner from accepting a prefix
/// while silently dropping duplicate tags or unknown trailing fields.
fn exact_outline_arc(node: &SexpNode) -> Option<ZoneOutlineElement> {
    if node.children()?.len() != 4 {
        return None;
    }
    let starts = node.find_all("start");
    let mids = node.find_all("mid");
    let ends = node.find_all("end");
    if starts.len() != 1 || mids.len() != 1 || ends.len() != 1 {
        return None;
    }
    Some(ZoneOutlineElement::Arc {
        start: exact_coordinate_pair(starts[0])?,
        mid: exact_coordinate_pair(mids[0])?,
        end: exact_coordinate_pair(ends[0])?,
    })
}

fn point(node: &SexpNode, tag: &str) -> Option<(f64, f64)> {
    node.find(tag)?.finite_pair()
}

/// The board's top-level net table (`(net N "NAME")` direct children), which
/// only KiCad ≤ 9 writes. Keys are the numeric ids as written.
fn top_level_net_table(tree: &SexpNode) -> HashMap<String, String> {
    tree.find_all("net")
        .into_iter()
        .filter_map(|n| Some((net::net_id(n)?.to_string(), net::net_name(n)?.to_string())))
        .collect()
}

/// Resolve an item's `(net …)` child to a net name using both format shapes
/// (see [`crate::net`]). `None` means unconnected — net 0, the empty name, or
/// no net node at all. A numeric reference the table cannot resolve keeps the
/// id digits as its key: that is real identity from the file (the same
/// fallback [`net::collect_net_keys`] uses), unlike a fabricated name.
fn resolve_net(item: &SexpNode, table: &HashMap<String, String>) -> Option<String> {
    let node = item.find("net")?;
    if let Some(name) = net::net_name(node) {
        return (!name.is_empty()).then(|| name.to_string());
    }
    let id = net::net_id(node)?;
    if id == "0" {
        return None; // the unconnected pseudo-net
    }
    match table.get(id) {
        Some(name) if !name.is_empty() => Some(name.clone()),
        Some(_) => None, // declared as the unconnected pseudo-net
        None => Some(id.to_string()),
    }
}

// ─── Footprint courtyards ────────────────────────────────────────────────────

/// Which side of the board a footprint is mounted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Front,
    Back,
}

/// Where a [`FootprintCourtyard`]'s bbox came from — always stated, never
/// implied, so a placement tool can tell a real courtyard from a stand-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CourtyardSource {
    /// The footprint draws `F.CrtYd`/`B.CrtYd` artwork; the bbox bounds it.
    Courtyard,
    /// No courtyard artwork; the bbox bounds the footprint's pads (center ±
    /// rotated half-size). Smaller than a real courtyard would be — it has no
    /// body outline and no clearance margin — but never silently absent.
    PadsFallback,
    /// No courtyard artwork *and* no pads (a logo, a fiducial-less doc
    /// footprint): the bbox degenerates to the anchor point itself. Zero area,
    /// real position.
    AnchorOnly,
}

/// One footprint's courtyard extent in **board** coordinates.
///
/// # Transform convention (verified, not derived — see the fixture tests)
///
/// Footprint children are stored in footprint-local coordinates in the same
/// Y-down orientation as the board; the file bakes **no rotation and no
/// translation** into them. Board position of any child point is
/// `(at) + R(rot)·local` where `R` is KiCAD's Y-down screen-CCW rotation
/// ([`crate::geometry::transform_pad`] — note the non-textbook sign pattern).
///
/// A **back-side** footprint needs *no additional mirroring*: KiCAD's flip
/// rewrites the stored child coordinates themselves, so the same rigid-body
/// transform holds for both sides. Verified against routed copper in the
/// pic_programmer demo: JP1 (B.Cu) pad 1 (net `VCC`, local x = −0.725)
/// lands at board x = 147.357 next to the B.Cu VCC track end at 147.447 —
/// mirroring would put it at 148.807, 1.36 mm away on the wrong side.
#[derive(Debug, Clone, PartialEq)]
pub struct FootprintCourtyard {
    /// The reference designator (`property "Reference"`, or the legacy
    /// `fp_text reference`); `None` when the footprint carries neither.
    pub reference: Option<String>,
    /// The footprint anchor `(at x y …)` in board coordinates.
    pub at: (f64, f64),
    /// The root `(at … rot)` angle in degrees, 0 when absent.
    pub rotation_deg: f64,
    /// Board side, from the footprint's own `(layer …)`.
    pub layer_side: Side,
    /// `(min_x, min_y, max_x, max_y)` in board coordinates. Exact for
    /// cardinal rotations; for a non-cardinal angle it is the axis-aligned
    /// hull of the rotated local bbox — a superset of the artwork, never a
    /// subset.
    pub bbox: (f64, f64, f64, f64),
    /// The same extent in the footprint's own frame: about its anchor, at
    /// rotation 0, as the board file stores its children (a back-side
    /// footprint's already flipped). `(0, 0, 0, 0)` for
    /// [`CourtyardSource::AnchorOnly`].
    pub local_bbox: (f64, f64, f64, f64),
    /// What the bbox actually bounds.
    pub bbox_source: CourtyardSource,
    /// KiCad's own lock state for this footprint, from a direct `(locked yes)`
    /// child (or the legacy bare `locked` token). A locked footprint is one the
    /// user has pinned in the editor: automated placement must treat it as an
    /// obstacle, never as something to move.
    pub locked: bool,
    /// Closed courtyard polygons in board coordinates when the footprint's
    /// `F.CrtYd`/`B.CrtYd` shapes form closed polygonal loops (`fp_rect`,
    /// `fp_poly`, or chained `fp_line` loops). Empty when no closed polygonal
    /// outline is available (e.g. pad fallback, open lines, or curved shapes),
    /// in which case [`Self::overlaps_courtyard`] falls back to `bbox`.
    pub polygons: Vec<Vec<(f64, f64)>>,
}

impl FootprintCourtyard {
    /// Whether `self` and `other` have overlapping courtyard interiors in
    /// board coordinates. Uses `bbox` as a fast reject, then exact polygon
    /// interior intersection whenever either footprint carries closed
    /// courtyard polygons (falling back to the conservative `bbox` rectangle
    /// for a footprint without closed polygons).
    pub fn overlaps_courtyard(&self, other: &Self) -> bool {
        let ix = self.bbox.2.min(other.bbox.2) - self.bbox.0.max(other.bbox.0);
        let iy = self.bbox.3.min(other.bbox.3) - self.bbox.1.max(other.bbox.1);
        if !(ix > 0.0 && iy > 0.0) {
            return false;
        }
        if self.polygons.is_empty() && other.polygons.is_empty() {
            return true;
        }
        let bbox_poly =
            |(x0, y0, x1, y1): (f64, f64, f64, f64)| vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
        let a_fallback;
        let a_polys: &[Vec<(f64, f64)>] = if self.polygons.is_empty() {
            a_fallback = [bbox_poly(self.bbox)];
            &a_fallback
        } else {
            &self.polygons
        };
        let b_fallback;
        let b_polys: &[Vec<(f64, f64)>] = if other.polygons.is_empty() {
            b_fallback = [bbox_poly(other.bbox)];
            &b_fallback
        } else {
            &other.polygons
        };
        a_polys.iter().any(|pa| {
            b_polys
                .iter()
                .any(|pb| crate::geometry::polygons_interiors_intersect(pa, pb))
        })
    }
}

/// Per-footprint courtyard bboxes in board coordinates, in file order.
///
/// Skipped-and-counted (never guessed): a footprint whose root `(at …)` is
/// missing/non-finite, whose `(layer …)` names no F./B. side, or whose
/// courtyard/pad geometry is partially unreadable. Partial geometry is
/// all-or-nothing for the same reason as [`board_outline_bbox`]: a bbox that
/// silently lost one courtyard line looks exactly like a complete one.
pub fn footprint_courtyards(tree: &SexpNode) -> Scan<FootprintCourtyard> {
    let mut items = Vec::new();
    let mut skipped = 0usize;
    for fp in footprints(tree) {
        match footprint_courtyard(fp) {
            Some(c) => items.push(c),
            None => skipped += 1,
        }
    }
    Scan { items, skipped }
}

/// Tags a footprint graphic child can carry.
const FP_SHAPE_TAGS: [&str; 7] = [
    "fp_line",
    "fp_rect",
    "fp_circle",
    "fp_arc",
    "fp_poly",
    "fp_ellipse",
    "fp_ellipse_arc",
];

/// One footprint's entry in [`footprint_courtyards`], or `None` where that
/// scan skips it.
pub fn footprint_courtyard(fp: &SexpNode) -> Option<FootprintCourtyard> {
    let (fx, fy, rot) = footprint_root_at(fp)?;
    let layer_side = footprint_side(fp)?;

    // Hull of the courtyard artwork in footprint-local coordinates.
    // All-or-nothing: one unreadable courtyard shape poisons the footprint.
    let mut local: Option<(f64, f64, f64, f64)> = None;
    let mut closed_polygons: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut line_segments: Vec<((f64, f64), (f64, f64))> = Vec::new();
    // ponytail: curved courtyard shapes (arcs, circles, ellipses) fall back to bbox
    // until flattened polygon support is needed.
    let mut polygons_exact = true;
    for child in fp.children().unwrap_or(&[]) {
        let Some(head) = child.head() else { continue };
        if !FP_SHAPE_TAGS.contains(&head) {
            continue;
        }
        match child.find_str("layer") {
            Some("F.CrtYd") | Some("B.CrtYd") => {}
            _ => continue,
        }
        let bb = fp_shape_bbox(child, head)?;
        local = Some(merge_bbox(local, bb));
        if polygons_exact {
            let place = |(lx, ly)| crate::geometry::transform_pad(lx, ly, fx, fy, rot);
            match head {
                "fp_line" => {
                    if let (Some(a), Some(b)) = (
                        child.find("start").and_then(SexpNode::finite_pair),
                        child.find("end").and_then(SexpNode::finite_pair),
                    ) {
                        line_segments.push((place(a), place(b)));
                    } else {
                        polygons_exact = false;
                    }
                }
                "fp_rect" => {
                    if let (Some((x1, y1)), Some((x2, y2))) = (
                        child.find("start").and_then(SexpNode::finite_pair),
                        child.find("end").and_then(SexpNode::finite_pair),
                    ) {
                        closed_polygons.push(vec![
                            place((x1, y1)),
                            place((x2, y1)),
                            place((x2, y2)),
                            place((x1, y2)),
                        ]);
                    } else {
                        polygons_exact = false;
                    }
                }
                "fp_poly" => {
                    if let Some(pts) = child.find("pts").and_then(SexpNode::children) {
                        let mut ring = Vec::new();
                        let mut ok = true;
                        for pt in pts.iter().skip(1) {
                            if pt.head() == Some("xy")
                                && let Some(xy) = pt.finite_pair()
                            {
                                ring.push(place(xy));
                            } else {
                                ok = false;
                                break;
                            }
                        }
                        if ok && ring.len() >= 3 {
                            closed_polygons.push(ring);
                        } else {
                            polygons_exact = false;
                        }
                    } else {
                        polygons_exact = false;
                    }
                }
                _ => polygons_exact = false,
            }
        }
    }
    let polygons = if local.is_some() && polygons_exact {
        match crate::geometry::chain_segments_into_polygons(&line_segments, 1e-3) {
            Some(chained) => {
                closed_polygons.extend(chained);
                closed_polygons
            }
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };

    let (bbox, local_bbox, bbox_source) = match local {
        Some(lb) => (
            transform_local_bbox(lb, fx, fy, rot),
            lb,
            CourtyardSource::Courtyard,
        ),
        None => {
            // Pad fallback, computed directly in board space: the stored pad
            // angle is the board-space angle (the file writes pad rotation
            // *including* the footprint's — R1 at −90° in the ecc83 demo
            // stores its pads at 270°), so center ± rotated half-size is
            // exact at any angle. All-or-nothing over the pads.
            let pads = fp.find_all("pad");
            if pads.is_empty() {
                (
                    (fx, fy, fx, fy),
                    (0.0, 0.0, 0.0, 0.0),
                    CourtyardSource::AnchorOnly,
                )
            } else {
                let mut acc: Option<(f64, f64, f64, f64)> = None;
                let mut local_acc: Option<(f64, f64, f64, f64)> = None;
                for pad in &pads {
                    let at = pad.find("at")?;
                    let (lx, ly) = at.finite_pair()?;
                    let angle = match at.get(3) {
                        Some(_) => {
                            let angle = at.get_f64(3)?;
                            if !angle.is_finite() {
                                return None;
                            }
                            angle
                        }
                        None => 0.0,
                    };
                    let (cx, cy) = crate::geometry::transform_pad(lx, ly, fx, fy, rot);
                    let size = pad.find("size")?;
                    let (w, h) = (size.get_f64(1)?, size.get_f64(2)?);
                    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
                        return None;
                    }
                    let extents = |angle: f64| {
                        let (s, c) = angle.to_radians().sin_cos();
                        (
                            (w / 2.0 * c).abs() + (h / 2.0 * s).abs(),
                            (w / 2.0 * s).abs() + (h / 2.0 * c).abs(),
                        )
                    };
                    let (ext_x, ext_y) = extents(angle);
                    acc = Some(merge_bbox(
                        acc,
                        (cx - ext_x, cy - ext_y, cx + ext_x, cy + ext_y),
                    ));
                    // In the footprint's frame the pad turns by its angle less
                    // the footprint's.
                    let (ext_x, ext_y) = extents(angle - rot);
                    local_acc = Some(merge_bbox(
                        local_acc,
                        (lx - ext_x, ly - ext_y, lx + ext_x, ly + ext_y),
                    ));
                }
                (acc?, local_acc?, CourtyardSource::PadsFallback)
            }
        }
    };

    Some(FootprintCourtyard {
        reference: footprint_reference(fp),
        at: (fx, fy),
        rotation_deg: rot,
        layer_side,
        bbox,
        local_bbox,
        bbox_source,
        locked: footprint_locked(fp),
        polygons,
    })
}

/// KiCad's lock state for a footprint, read from its **direct** children only.
///
/// Two forms exist and both mean locked:
/// - `(locked yes)` — what KiCad 10 writes.
/// - a bare `locked` token — the older inline form.
///
/// Depth matters more than it looks: `locked` appears tens of thousands of
/// times across the installed demo boards, almost all of it on pads and
/// graphics, so a text scan or a recursive search would report nearly every
/// footprint as locked. Only a direct child describes the footprint itself.
pub fn footprint_locked(fp: &SexpNode) -> bool {
    for child in fp.children().unwrap_or(&[]) {
        match child {
            // Legacy inline form: a bare `locked` token among the children.
            SexpNode::Atom(a) if a == "locked" => return true,
            _ => {}
        }
        if child.head() == Some("locked") {
            // `(locked yes)` locks; `(locked no)` is an explicit unlock.
            return matches!(child.get(1).and_then(|n| n.as_str()), Some("yes"));
        }
    }
    false
}

/// The footprint's board position and rotation, in either placement form.
fn footprint_root_at(fp: &SexpNode) -> Option<(f64, f64, f64)> {
    footprint_placement(fp).ok()
}

/// Why [`footprint_placement`] cannot read a footprint's position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FootprintPlacementError {
    /// Neither `(at …)` nor `(transform …)` is present.
    Missing,
    /// A placement is present but malformed, or uses what cannot be read as a rigid move.
    Unsupported(String),
}

impl std::fmt::Display for FootprintPlacementError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("footprint has no position"),
            Self::Unsupported(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for FootprintPlacementError {}

/// A footprint's `(x, y, rotation)` from `(at x y [rot])` or KiCad 10.99's `(transform (translate x y) (rotate r) (scale 1 1))`.
pub fn footprint_placement(fp: &SexpNode) -> Result<(f64, f64, f64), FootprintPlacementError> {
    use FootprintPlacementError::{Missing, Unsupported};
    let number = |node: &SexpNode, index: usize, what: &str| {
        node.get_f64(index)
            .filter(|value| value.is_finite())
            .ok_or_else(|| Unsupported(format!("footprint {what} is not a finite number")))
    };
    if let Some(flip) = fp.find("flip") {
        // The flip form is unobserved in KiCad's files, so it is refused rather than guessed.
        if flip.get(1).and_then(SexpNode::as_str) != Some("no") {
            return Err(Unsupported(
                "footprint (flip ...) placement is not supported; the side comes from its layer"
                    .to_string(),
            ));
        }
    }
    match (fp.find("at"), fp.find("transform")) {
        (Some(_), Some(_)) => Err(Unsupported(
            "footprint has both (at ...) and (transform ...)".to_string(),
        )),
        (None, None) => Err(Missing),
        (Some(at), None) => {
            // An omitted angle is 0; a present one must be a finite number.
            let rot = match at.get(3) {
                Some(_) => number(at, 3, "rotation")?,
                None => 0.0,
            };
            Ok((number(at, 1, "x")?, number(at, 2, "y")?, rot))
        }
        (None, Some(transform)) => {
            let mut translate = None;
            let mut rot = 0.0;
            for child in transform.children().unwrap_or_default().iter().skip(1) {
                match child.head() {
                    Some("translate") => {
                        translate = Some((number(child, 1, "x")?, number(child, 2, "y")?))
                    }
                    Some("rotate") => rot = number(child, 1, "rotation")?,
                    Some("scale") => {
                        let scale = (number(child, 1, "scale")?, number(child, 2, "scale")?);
                        // A non-unit or negative scale resizes or mirrors the pads.
                        if scale != (1.0, 1.0) {
                            return Err(Unsupported(format!(
                                "footprint transform scale {} {} is not supported; only (scale 1 1) is",
                                scale.0, scale.1
                            )));
                        }
                    }
                    other => {
                        return Err(Unsupported(format!(
                            "footprint transform entry '{}' is not supported",
                            other.unwrap_or("?")
                        )));
                    }
                }
            }
            let (x, y) = translate.ok_or_else(|| {
                Unsupported("footprint transform has no (translate x y)".to_string())
            })?;
            Ok((x, y, rot))
        }
    }
}

/// The first board file version (KiCad 10.99's `FIRST_FP_AFFINE_TRANSFORM`)
/// that writes a footprint's own zone outlines and `(point …)`s in the
/// footprint's frame, as it writes its pads and graphics. Earlier files wrote
/// them in board coordinates. A zone's `filled_polygon`s are in board
/// coordinates in both.
pub const FOOTPRINT_FRAME_ZONES_VERSION: u32 = 20260616;

/// Whether `board`, a parsed `(kicad_pcb …)`, writes its footprints' zone
/// outlines and points in the footprint's frame
/// ([`FOOTPRINT_FRAME_ZONES_VERSION`]). A board without a `(version …)` is
/// read as an older one.
pub fn footprint_zones_in_footprint_frame(board: &SexpNode) -> bool {
    board
        .find_f64("version")
        .is_some_and(|version| version >= f64::from(FOOTPRINT_FRAME_ZONES_VERSION))
}

/// Which side the footprint's own `(layer …)` puts it on. A footprint layer
/// is always `F.Cu` or `B.Cu` in KiCAD-authored files; anything else is
/// malformed rather than a third side.
fn footprint_side(fp: &SexpNode) -> Option<Side> {
    match fp.find_str("layer")? {
        "F.Cu" => Some(Side::Front),
        "B.Cu" => Some(Side::Back),
        _ => None,
    }
}

/// The reference designator: `(property "Reference" "R1" …)` in current
/// formats, `(fp_text reference "R1" …)` in legacy ones.
pub fn footprint_reference(fp: &SexpNode) -> Option<String> {
    footprint_reference_str(fp).map(str::to_string)
}

/// [`footprint_reference`] without the copy.
pub fn footprint_reference_str(fp: &SexpNode) -> Option<&str> {
    for prop in fp.find_all("property") {
        if prop.get(1).and_then(|n| n.as_str()) == Some("Reference") {
            return prop.get(2).and_then(|n| n.as_str());
        }
    }
    for text in fp.find_all("fp_text") {
        if text.get(1).and_then(|n| n.as_str()) == Some("reference") {
            return text.get(2).and_then(|n| n.as_str());
        }
    }
    None
}

/// Local (footprint-frame) bbox of one `fp_*` graphic; `None` when a
/// load-bearing coordinate is missing or non-finite. Centerline geometry —
/// stroke width is not expanded, matching what the courtyard outline means.
fn fp_shape_bbox(node: &SexpNode, head: &str) -> Option<(f64, f64, f64, f64)> {
    match head {
        "fp_line" | "fp_rect" => {
            let (x1, y1) = point(node, "start")?;
            let (x2, y2) = point(node, "end")?;
            Some((x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)))
        }
        "fp_arc" => {
            let start = point(node, "start")?;
            let mid = point(node, "mid")?;
            let end = point(node, "end")?;
            Some(crate::geometry::arc_bbox(start, mid, end))
        }
        "fp_circle" => {
            let (cx, cy) = point(node, "center")?;
            let (ex, ey) = point(node, "end")?;
            let r = (ex - cx).hypot(ey - cy);
            Some((cx - r, cy - r, cx + r, cy + r))
        }
        "fp_poly" => {
            let pts = node.find("pts")?;
            let mut acc: Option<(f64, f64, f64, f64)> = None;
            for xy in pts.find_all("xy") {
                let (x, y) = xy.finite_pair()?;
                acc = Some(merge_bbox(acc, (x, y, x, y)));
            }
            acc
        }
        "fp_ellipse" | "fp_ellipse_arc" => Some(Ellipse::read(node)?.bbox()),
        _ => None,
    }
}

fn merge_bbox(acc: Option<(f64, f64, f64, f64)>, bb: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    match acc {
        None => bb,
        Some((x0, y0, x1, y1)) => (x0.min(bb.0), y0.min(bb.1), x1.max(bb.2), y1.max(bb.3)),
    }
}

/// Push a local-frame bbox through the footprint's rigid-body transform:
/// rotate its four corners ([`crate::geometry::transform_pad`]) and hull.
/// Exact for cardinal rotations; a superset for any other angle.
fn transform_local_bbox(
    (lx0, ly0, lx1, ly1): (f64, f64, f64, f64),
    fx: f64,
    fy: f64,
    rot: f64,
) -> (f64, f64, f64, f64) {
    let mut acc: Option<(f64, f64, f64, f64)> = None;
    for (x, y) in [(lx0, ly0), (lx1, ly0), (lx0, ly1), (lx1, ly1)] {
        let (bx, by) = crate::geometry::transform_pad(x, y, fx, fy, rot);
        acc = Some(merge_bbox(acc, (bx, by, bx, by)));
    }
    acc.expect("four corners were merged")
}

// ─── Footprint-owned outline (#27) ───────────────────────────────────────────

/// How close two ends must be to join, in mm: KiCad's default outline
/// chaining tolerance (`DEFAULT_CHAINING_EPSILON_MM`, `pcbnew/board.h`).
pub const OUTLINE_CHAINING_EPSILON_MM: f64 = 0.01;

/// The largest gap, in mm, between an arc and the chords that stand in for it
/// when a point is tested against a contour.
const ARC_CHORD_TOLERANCE_MM: f64 = 0.001;

/// The most chords an ellipse gets. The largest KiCad can hold needs a few
/// thousand for [`ARC_CHORD_TOLERANCE_MM`].
const MAX_ELLIPSE_CHORDS: usize = 10_000;

/// Whether a closed contour bounds the board or cuts a hole in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ContourRole {
    External,
    Cutout,
}

/// One closed contour of footprint-owned Edge.Cuts graphics.
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineContour {
    pub role: ContourRole,
    /// The footprint graphics it is made of; an `fp_rect`, `fp_circle`,
    /// `fp_poly` or `fp_ellipse` counts once.
    pub primitives: usize,
    /// `(min_x, min_y, max_x, max_y)` in board coordinates, arcs by their
    /// exact extrema.
    pub bbox: (f64, f64, f64, f64),
    /// The footprints whose graphics make it, as indices into the owners.
    pub owners: Vec<usize>,
}

/// A footprint that draws Edge.Cuts graphics.
#[derive(Debug, Clone, PartialEq)]
pub struct OutlineOwner {
    pub reference: Option<String>,
    /// The footprint anchor, `None` when it is unreadable.
    pub at: Option<(f64, f64)>,
    pub pads: usize,
    /// Pads other than `np_thru_hole`: a mechanical footprint's mounting
    /// holes are not electrical.
    pub electrical_pads: usize,
    pub primitives: usize,
    /// KiCad takes its graphics as cut-outs, not as outline: they close, and
    /// a pad lies outside them or they make more than one external contour.
    pub cutouts_only: bool,
    /// Its graphics make part of an external contour: it draws the board.
    pub draws_external: bool,
}

/// The board outline as footprints' Edge.Cuts graphics draw it.
///
/// KiCad builds the outline from every Edge.Cuts graphic, a footprint's as
/// well as the board's, and first chains each footprint's own: those that
/// close, with a pad outside them or more than one outline, are holes, kept
/// where they lie in an outline; the rest join the outline [KiCad 10.0.6
/// `pcbnew/convert_shape_list_to_polygon.cpp`, `BuildBoardPolygonOutlines`].
/// This reading follows that rule where it matters, on a board that draws no
/// Edge.Cuts graphic of its own; a pad is judged by its box (`pad_outside`).
///
/// Footprint children are stored in the footprint's frame, so each point goes
/// through the same rigid-body transform as a courtyard
/// ([`FootprintCourtyard`]); a back-side footprint's are stored mirrored.
#[derive(Debug, Clone, PartialEq)]
pub enum FootprintOutline {
    /// The board draws Edge.Cuts graphics of its own, or no footprint draws any.
    NotApplicable,
    /// The footprints' graphics close, and at least one contour is external.
    /// `shape` classifies the external contours as [`board_outline_shape`]
    /// does a board's own. Owners are in file order, contours external first.
    Recognized {
        shape: OutlineShape,
        owners: Vec<OutlineOwner>,
        contours: Vec<OutlineContour>,
    },
    /// The footprints' graphics make no outline; `reason` says why.
    Refused {
        owners: Vec<OutlineOwner>,
        reason: String,
    },
}

type Point = (f64, f64);

/// How a [`Piece`] runs from its start to its end.
#[derive(Debug, Clone, Copy)]
enum Path {
    Line,
    /// The circular arc through this point.
    Arc(Point),
    Ellipse(Ellipse),
}

/// A line or a curve, in board coordinates, and the index of the footprint
/// that draws it.
#[derive(Debug, Clone, Copy)]
struct Piece {
    start: Point,
    path: Path,
    end: Point,
    owner: usize,
}

impl Piece {
    fn reversed(self) -> Self {
        Piece {
            start: self.end,
            path: match self.path {
                Path::Ellipse(ellipse) => Path::Ellipse(ellipse.reversed()),
                path => path,
            },
            end: self.start,
            ..self
        }
    }

    fn bbox(&self) -> (f64, f64, f64, f64) {
        match self.path {
            Path::Arc(mid) => crate::geometry::arc_bbox(self.start, mid, self.end),
            Path::Ellipse(ellipse) => ellipse.bbox(),
            Path::Line => (
                self.start.0.min(self.end.0),
                self.start.1.min(self.end.1),
                self.start.0.max(self.end.0),
                self.start.1.max(self.end.1),
            ),
        }
    }
}

/// A closed contour and the number of graphics it is made of; a circle and
/// the index of its footprint.
#[derive(Debug, Clone)]
enum Loop {
    Pieces(Vec<Piece>, usize),
    Circle(Point, f64, usize),
}

impl Loop {
    fn primitives(&self) -> usize {
        match self {
            Loop::Pieces(_, n) => *n,
            Loop::Circle(..) => 1,
        }
    }

    fn owners(&self) -> Vec<usize> {
        let mut owners: Vec<usize> = match self {
            Loop::Pieces(pieces, _) => pieces.iter().map(|p| p.owner).collect(),
            Loop::Circle(_, _, owner) => vec![*owner],
        };
        owners.sort_unstable();
        owners.dedup();
        owners
    }

    fn bbox(&self) -> (f64, f64, f64, f64) {
        match self {
            Loop::Pieces(pieces, _) => pieces
                .iter()
                .fold(None, |acc, p| Some(merge_bbox(acc, p.bbox())))
                .expect("a loop has pieces"),
            Loop::Circle((cx, cy), r, _) => (cx - r, cy - r, cx + r, cy + r),
        }
    }

    /// The contour as a polygon, curves as chords no further than
    /// [`ARC_CHORD_TOLERANCE_MM`] from them.
    fn polygon(&self) -> Vec<Point> {
        match self {
            Loop::Pieces(pieces, _) => {
                let mut points = Vec::new();
                for piece in pieces {
                    points.push(piece.start);
                    match piece.path {
                        Path::Line => {}
                        Path::Arc(mid) => {
                            points.extend(arc_interior(piece.start, mid, piece.end));
                        }
                        Path::Ellipse(ellipse) => {
                            let (on_curve, _) =
                                ellipse.chords(ARC_CHORD_TOLERANCE_MM, MAX_ELLIPSE_CHORDS);
                            points.extend(&on_curve[1..on_curve.len() - 1]);
                        }
                    }
                }
                points
            }
            Loop::Circle(centre, r, _) => {
                let n = chord_count(*r, std::f64::consts::TAU);
                (0..n)
                    .map(|i| {
                        let t = std::f64::consts::TAU * i as f64 / n as f64;
                        (centre.0 + r * t.cos(), centre.1 + r * t.sin())
                    })
                    .collect()
            }
        }
    }
}

/// How many chords stand in for `sweep` radians of a circle of radius `r`.
fn chord_count(r: f64, sweep: f64) -> usize {
    let step = if r > ARC_CHORD_TOLERANCE_MM {
        2.0 * (1.0 - ARC_CHORD_TOLERANCE_MM / r).acos()
    } else {
        std::f64::consts::FRAC_PI_2
    };
    ((sweep.abs() / step).ceil() as usize).max(2)
}

/// The points strictly between an arc's ends, along the sweep through `mid`.
/// A straight "arc" has none.
fn arc_interior(start: Point, mid: Point, end: Point) -> Vec<Point> {
    let (x1, y1) = start;
    let (x2, y2) = mid;
    let (x3, y3) = end;
    let d = 2.0 * (x1 * (y2 - y3) + x2 * (y3 - y1) + x3 * (y1 - y2));
    if !d.is_finite() || d.abs() < 1e-12 {
        return Vec::new();
    }
    let q1 = x1 * x1 + y1 * y1;
    let q2 = x2 * x2 + y2 * y2;
    let q3 = x3 * x3 + y3 * y3;
    let ux = (q1 * (y2 - y3) + q2 * (y3 - y1) + q3 * (y1 - y2)) / d;
    let uy = (q1 * (x3 - x2) + q2 * (x1 - x3) + q3 * (x2 - x1)) / d;
    let r = (x1 - ux).hypot(y1 - uy);
    let tau = std::f64::consts::TAU;
    let a_s = (y1 - uy).atan2(x1 - ux);
    let d_e = ((y3 - uy).atan2(x3 - ux) - a_s).rem_euclid(tau);
    let d_m = ((y2 - uy).atan2(x2 - ux) - a_s).rem_euclid(tau);
    let sweep = if d_m <= d_e { d_e } else { d_e - tau };
    let n = chord_count(r, sweep);
    (1..n)
        .map(|i| {
            let t = a_s + sweep * i as f64 / n as f64;
            (ux + r * t.cos(), uy + r * t.sin())
        })
        .collect()
}

/// Even-odd: whether `p` lies inside `polygon`.
fn inside_polygon(p: Point, polygon: &[Point]) -> bool {
    let mut inside = false;
    for (i, &a) in polygon.iter().enumerate() {
        let b = polygon[(i + 1) % polygon.len()];
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) {
            inside = !inside;
        }
    }
    inside
}

/// Each loop's role by how many of the others enclose it: an even number,
/// external; odd, a cut-out.
fn contour_roles(polygons: &[Vec<Point>]) -> Vec<ContourRole> {
    (0..polygons.len())
        .map(|i| {
            let probe = polygons[i][0];
            let depth = (0..polygons.len())
                .filter(|&j| j != i && inside_polygon(probe, &polygons[j]))
                .count();
            if depth % 2 == 0 {
                ContourRole::External
            } else {
                ContourRole::Cutout
            }
        })
        .collect()
}

/// Chain pieces end to end into closed loops. From each end the chain goes on
/// to the nearest end closer than [`OUTLINE_CHAINING_EPSILON_MM`], and closes
/// when that is its own start, as KiCad's `findNext` chooses
/// (`pcbnew/convert_shape_list_to_polygon.cpp`). Where two ends are equally
/// near, the first in file order is taken; KiCad's DRC reports such a touch.
/// `Err` names the first end that meets none.
fn chain_pieces(pieces: &[Piece]) -> Result<Vec<Loop>, String> {
    let gap = |a: Point, b: Point| (a.0 - b.0).hypot(a.1 - b.1);
    let mut used = vec![false; pieces.len()];
    let mut loops = Vec::new();
    for first in 0..pieces.len() {
        if used[first] {
            continue;
        }
        used[first] = true;
        let mut chain = vec![pieces[first]];
        loop {
            let end = chain.last().expect("a chain has a piece").end;
            let next = (0..pieces.len())
                .filter(|&j| !used[j])
                .map(|j| (j, gap(pieces[j].start, end).min(gap(pieces[j].end, end))))
                .filter(|&(_, d)| d < OUTLINE_CHAINING_EPSILON_MM)
                .min_by(|a, b| a.1.total_cmp(&b.1));
            let closing = gap(end, chain[0].start);
            if chain.len() > 1
                && closing < OUTLINE_CHAINING_EPSILON_MM
                && next.is_none_or(|(_, d)| closing <= d)
            {
                break;
            }
            let Some((j, _)) = next else {
                return Err(format!("an open end at ({:.3}, {:.3})", end.0, end.1));
            };
            used[j] = true;
            let piece = pieces[j];
            chain.push(if gap(piece.start, end) <= gap(piece.end, end) {
                piece
            } else {
                piece.reversed()
            });
        }
        let n = chain.len();
        loops.push(Loop::Pieces(chain, n));
    }
    Ok(loops)
}

/// A footprint shape on Edge.Cuts; KiCad builds the outline from shapes, not
/// text.
fn is_footprint_edge_shape(child: &SexpNode) -> bool {
    child
        .head()
        .is_some_and(|head| FP_SHAPE_TAGS.contains(&head) || head == "fp_curve")
        && child.find_str("layer") == Some("Edge.Cuts")
}

/// One footprint's Edge.Cuts graphics in board coordinates: the lines and
/// curves that chain, and the shapes that close by themselves, each marked with
/// `owner`. `Err` names a graphic this reading cannot take.
fn footprint_edge_graphics(
    fp: &SexpNode,
    (fx, fy, rot): (f64, f64, f64),
    owner: usize,
) -> Result<(Vec<Piece>, Vec<Loop>), String> {
    let board = |(x, y): Point| crate::geometry::transform_pad(x, y, fx, fy, rot);
    let line = |a: Point, b: Point| Piece {
        start: board(a),
        path: Path::Line,
        end: board(b),
        owner,
    };
    let closed = |corners: Vec<Point>| {
        let n = corners.len();
        let pieces = (0..n)
            .map(|i| line(corners[i], corners[(i + 1) % n]))
            .collect();
        Loop::Pieces(pieces, 1)
    };
    let mut pieces = Vec::new();
    let mut loops = Vec::new();
    for child in fp.children().unwrap_or(&[]) {
        if !is_footprint_edge_shape(child) {
            continue;
        }
        let head = child.head().expect("a shape has a head");
        let unreadable = || format!("an unreadable {head}");
        match head {
            "fp_line" | "fp_arc" => {
                let start = point(child, "start").ok_or_else(unreadable)?;
                let end = point(child, "end").ok_or_else(unreadable)?;
                let path = if head == "fp_arc" {
                    Path::Arc(board(point(child, "mid").ok_or_else(unreadable)?))
                } else {
                    Path::Line
                };
                pieces.push(Piece {
                    start: board(start),
                    path,
                    end: board(end),
                    owner,
                });
            }
            "fp_rect" => {
                let (sx, sy) = point(child, "start").ok_or_else(unreadable)?;
                let (ex, ey) = point(child, "end").ok_or_else(unreadable)?;
                let (x0, y0, x1, y1) = (sx.min(ex), sy.min(ey), sx.max(ex), sy.max(ey));
                // KiCad writes `(radius r)` for a rectangle with rounded
                // corners, and holds it to half the shorter side
                // (`EDA_SHAPE::SetCornerRadius`, `common/eda_shape.cpp`).
                let r = match child.find("radius") {
                    Some(radius) => radius
                        .get_f64(1)
                        .filter(|r| r.is_finite())
                        .ok_or_else(unreadable)?,
                    None => 0.0,
                }
                .clamp(0.0, (x1 - x0).min(y1 - y0) / 2.0);
                if r > 0.0 {
                    let k = r * std::f64::consts::FRAC_1_SQRT_2;
                    let corner = |(cx, cy): Point, (dx, dy): Point| Piece {
                        start: board((cx + dy * r, cy - dx * r)),
                        path: Path::Arc(board((cx + (dx + dy) * k, cy + (dy - dx) * k))),
                        end: board((cx + dx * r, cy + dy * r)),
                        owner,
                    };
                    let pieces = vec![
                        line((x0 + r, y0), (x1 - r, y0)),
                        corner((x1 - r, y0 + r), (1.0, 0.0)),
                        line((x1, y0 + r), (x1, y1 - r)),
                        corner((x1 - r, y1 - r), (0.0, 1.0)),
                        line((x1 - r, y1), (x0 + r, y1)),
                        corner((x0 + r, y1 - r), (-1.0, 0.0)),
                        line((x0, y1 - r), (x0, y0 + r)),
                        corner((x0 + r, y0 + r), (0.0, -1.0)),
                    ];
                    loops.push(Loop::Pieces(pieces, 1));
                } else {
                    loops.push(closed(vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]));
                }
            }
            "fp_circle" => {
                let (cx, cy) = point(child, "center").ok_or_else(unreadable)?;
                let (ex, ey) = point(child, "end").ok_or_else(unreadable)?;
                loops.push(Loop::Circle(
                    board((cx, cy)),
                    (ex - cx).hypot(ey - cy),
                    owner,
                ));
            }
            "fp_poly" => {
                let pts = child.find("pts").ok_or_else(unreadable)?;
                let mut corners: Vec<Point> = Vec::new();
                for vertex in pts.children().unwrap_or(&[]).iter().skip(1) {
                    if vertex.head() != Some("xy") {
                        return Err(
                            "an fp_poly with arcs, which this reading does not chain".into()
                        );
                    }
                    corners.push(vertex.finite_pair().ok_or_else(unreadable)?);
                }
                if corners.len() > 1 && corners.first() == corners.last() {
                    corners.pop();
                }
                if corners.len() < 3 {
                    return Err(unreadable());
                }
                loops.push(closed(corners));
            }
            "fp_ellipse" | "fp_ellipse_arc" => {
                let ellipse = Ellipse::read(child).ok_or_else(unreadable)?.placed(board);
                let (start, end) = ellipse.ends();
                let piece = Piece {
                    start,
                    path: Path::Ellipse(ellipse),
                    end,
                    owner,
                };
                if head == "fp_ellipse" {
                    loops.push(Loop::Pieces(vec![piece], 1));
                } else {
                    pieces.push(piece);
                }
            }
            _ => return Err(format!("an {head}, which this reading does not chain")),
        }
    }
    Ok((pieces, loops))
}

/// Whether the segment from `a` to `b` meets the box `(x0, y0, x1, y1)`
/// (Liang-Barsky clipping).
fn segment_meets_box(a: Point, b: Point, (x0, y0, x1, y1): (f64, f64, f64, f64)) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, a.0 - x0),
        (dx, x1 - a.0),
        (-dy, a.1 - y0),
        (dy, y1 - a.1),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return false;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    t0 <= t1
}

/// Whether a pad lies wholly outside the region `polygons` enclose, judged by
/// its board-frame box ([`crate::bounds::pad_bbox`]): no contour edge meets
/// the box, so the box lies wholly in or out, and its centre lies out. KiCad
/// intersects the pad's own shape, so a round pad's box can reach a contour
/// the pad does not. `None` when the pad's position or size is unreadable.
fn pad_outside(
    pad: &SexpNode,
    (fx, fy, rot): (f64, f64, f64),
    polygons: &[Vec<Point>],
) -> Option<bool> {
    let (lx, ly) = point(pad, "at")?;
    let centre = crate::geometry::transform_pad(lx, ly, fx, fy, rot);
    let pad_box = crate::bounds::pad_bbox(pad, fx, fy, rot)?;
    let edge_meets = polygons.iter().any(|poly| {
        (0..poly.len()).any(|i| segment_meets_box(poly[i], poly[(i + 1) % poly.len()], pad_box))
    });
    let depth = polygons
        .iter()
        .filter(|poly| inside_polygon(centre, poly))
        .count();
    Some(!edge_meets && depth % 2 == 0)
}

/// Read the board outline from footprints' Edge.Cuts graphics — see
/// [`FootprintOutline`].
pub fn footprint_outline(tree: &SexpNode) -> FootprintOutline {
    let board_draws_edges = tree.children().unwrap_or(&[]).iter().any(|child| {
        child.head().is_some_and(|head| EDGE_TAGS.contains(&head))
            && child.find_str("layer") == Some("Edge.Cuts")
    });
    if board_draws_edges {
        return FootprintOutline::NotApplicable;
    }

    let mut owners = Vec::new();
    let mut refusal: Option<String> = None;
    let mut outline_pieces: Vec<Piece> = Vec::new();
    let mut outline_loops: Vec<Loop> = Vec::new();
    let mut hole_loops: Vec<Loop> = Vec::new();
    for fp in footprints(tree) {
        if !fp
            .children()
            .unwrap_or(&[])
            .iter()
            .any(is_footprint_edge_shape)
        {
            continue;
        }
        let reference = footprint_reference(fp);
        let name = reference.clone().unwrap_or_else(|| "a footprint".into());
        let pads = fp.find_all("pad");
        let mut owner = OutlineOwner {
            reference,
            at: None,
            pads: pads.len(),
            electrical_pads: pads
                .iter()
                .filter(|pad| pad.get(2).and_then(|t| t.as_str()) != Some("np_thru_hole"))
                .count(),
            primitives: 0,
            cutouts_only: false,
            draws_external: false,
        };
        let Some(transform) = footprint_root_at(fp) else {
            refusal.get_or_insert(format!("{name} has no readable (at …)"));
            owners.push(owner);
            continue;
        };
        owner.at = Some((transform.0, transform.1));
        let (pieces, loops) = match footprint_edge_graphics(fp, transform, owners.len()) {
            Ok(graphics) => graphics,
            Err(what) => {
                refusal.get_or_insert(format!("{name} draws {what}"));
                owners.push(owner);
                continue;
            }
        };
        owner.primitives = pieces.len() + loops.len();

        // KiCad's pass over this footprint alone: closed graphics with a pad
        // outside them, or more than one external contour, are holes. Graphics
        // that do not close stay in contention for the outline, as in KiCad.
        if let Ok(chained) = chain_pieces(&pieces) {
            let own: Vec<Loop> = loops.iter().cloned().chain(chained).collect();
            let polygons: Vec<Vec<Point>> = own.iter().map(Loop::polygon).collect();
            let externals = contour_roles(&polygons)
                .into_iter()
                .filter(|role| *role == ContourRole::External)
                .count();
            let mut pad_out = false;
            for pad in &pads {
                match pad_outside(pad, transform, &polygons) {
                    Some(out) => pad_out |= out,
                    None => {
                        refusal.get_or_insert(format!("{name} has an unreadable pad"));
                    }
                }
            }
            if externals > 1 || pad_out {
                owner.cutouts_only = true;
                hole_loops.extend(own);
                owners.push(owner);
                continue;
            }
        }
        outline_pieces.extend(pieces);
        outline_loops.extend(loops);
        owners.push(owner);
    }

    if owners.is_empty() {
        return FootprintOutline::NotApplicable;
    }
    if let Some(reason) = refusal {
        return FootprintOutline::Refused { owners, reason };
    }
    let chained = match chain_pieces(&outline_pieces) {
        Ok(chained) => chained,
        Err(at) => return FootprintOutline::Refused { owners, reason: at },
    };
    outline_loops.extend(chained);
    let polygons: Vec<Vec<Point>> = outline_loops.iter().map(Loop::polygon).collect();
    let roles = contour_roles(&polygons);
    if !roles.contains(&ContourRole::External) {
        return FootprintOutline::Refused {
            owners,
            reason: "they are cut-outs only; none bounds the board".into(),
        };
    }

    // KiCad keeps a footprint's hole only where its first point lies inside
    // an outline (`BuildBoardPolygonOutlines`, its `fpHoles` loop).
    let external_polygons: Vec<&Vec<Point>> = polygons
        .iter()
        .zip(&roles)
        .filter(|(_, role)| **role == ContourRole::External)
        .map(|(polygon, _)| polygon)
        .collect();
    let holes = hole_loops.iter().filter(|lp| {
        let first = lp.polygon()[0];
        external_polygons
            .iter()
            .any(|polygon| inside_polygon(first, polygon))
    });
    let contour = |lp: &Loop, role: ContourRole| OutlineContour {
        role,
        primitives: lp.primitives(),
        bbox: lp.bbox(),
        owners: lp.owners(),
    };
    let mut contours: Vec<OutlineContour> = outline_loops
        .iter()
        .zip(&roles)
        .map(|(lp, role)| contour(lp, *role))
        .chain(holes.map(|lp| contour(lp, ContourRole::Cutout)))
        .collect();
    contours.sort_by_key(|contour| contour.role);
    for contour in contours.iter().filter(|c| c.role == ContourRole::External) {
        for &index in &contour.owners {
            owners[index].draws_external = true;
        }
    }
    let bbox = contours
        .iter()
        .filter(|contour| contour.role == ContourRole::External)
        .fold(None, |acc, contour| Some(merge_bbox(acc, contour.bbox)))
        .expect("an external contour was found");

    // Provably rectangular as a board's own outline is: one contour, four
    // straight sides, each a side of its bbox.
    let rectangular = match outline_loops.as_slice() {
        [Loop::Pieces(pieces, _)]
            if contours.len() == 1 && pieces.iter().all(|p| matches!(p.path, Path::Line)) =>
        {
            let (x0, y0, x1, y1) = bbox;
            let sides: Vec<Segment> = pieces.iter().map(|p| (p.start, p.end)).collect();
            x0 < x1
                && y0 < y1
                && is_bbox_perimeter(&sides, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
        }
        _ => false,
    };
    let shape = if rectangular {
        OutlineShape::Rectangular { bbox }
    } else {
        OutlineShape::Unproven { bbox }
    };
    FootprintOutline::Recognized {
        shape,
        owners,
        contours,
    }
}

// ─── Connectivity index ──────────────────────────────────────────────────────

/// One pad, located in board coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct PadSite {
    /// The owning footprint's reference designator.
    pub reference: String,
    /// The pad's own number/name as written (`"1"`, `"A7"`, `"SH"`, or `""`
    /// on mechanical pads). Not unique within a footprint: multi-hole pads
    /// share a number.
    pub pad_number: String,
    /// Pad anchor in board coordinates — the pad's local `(at …)` pushed
    /// through the footprint's rigid-body transform (see
    /// [`FootprintCourtyard`] for the convention and its verification).
    pub at: (f64, f64),
    /// The **footprint's** mounting side. A through-hole pad is physically
    /// reachable from both sides regardless; this records where its
    /// footprint sits.
    pub layer_side: Side,
    /// Whether this pad's own copper reaches both faces of the board — true
    /// for a plated through-hole pin, false for surface-mount copper. Read
    /// from the pad's `(layers …)` stack: `*.Cu` is KiCad's every-copper-layer
    /// wildcard, and an explicit stack qualifies only when it names both
    /// `F.Cu` and `B.Cu`. This is what `layer_side` cannot answer — a part on
    /// the far face can touch a through-hole pin's copper and cannot touch an
    /// SMD pad's.
    pub reaches_both_faces: bool,
}

/// Does this pad's copper reach both faces of the board?
///
/// `*.Cu` is KiCad's wildcard for every copper layer, which is how it writes a
/// plated through-hole pin; an explicit stack has to name both outer coppers to
/// mean the same thing. A pad with no `(layers …)` at all is read as
/// single-face: absent evidence of a plated hole is not evidence of one.
fn pad_reaches_both_faces(pad: &SexpNode) -> bool {
    let Some(children) = pad.find("layers").and_then(SexpNode::children) else {
        return false;
    };
    let mut front = false;
    let mut back = false;
    for layer in children.iter().skip(1).filter_map(SexpNode::as_str) {
        match layer {
            "*.Cu" => return true,
            "F.Cu" => front = true,
            "B.Cu" => back = true,
            _ => {}
        }
    }
    front && back
}

/// Net-keyed index over a board's pads and routed segments.
///
/// # Net identity
///
/// Keys are net **names**, never numeric codes — codes are renumbered on
/// every save, so an index keyed by them goes stale the moment KiCAD touches
/// the file. Both file formats resolve through the same rules as the scans
/// (see the module docs). Pads on the unconnected pseudo-net are indexed
/// separately and stay reachable via [`pads_without_net`] — test-point
/// tooling needs mechanical/TH pads whether or not they carry a net.
///
/// # Loss accounting
///
/// The constructor never guesses: a pad without a readable number or
/// position, or one whose footprint root is unreadable, is dropped and
/// counted in [`skipped_pads`]; segments inherit [`tracks`]' policy via
/// [`skipped_tracks`]. Non-zero counts on a KiCAD-authored board mean the
/// parse cannot be trusted, not that the board is odd.
///
/// [`pads_without_net`]: PcbConnectivityIndex::pads_without_net
/// [`skipped_pads`]: PcbConnectivityIndex::skipped_pads
/// [`skipped_tracks`]: PcbConnectivityIndex::skipped_tracks
#[derive(Debug, Clone, PartialEq)]
pub struct PcbConnectivityIndex {
    pads_by_net: BTreeMap<String, Vec<PadSite>>,
    unconnected_pads: Vec<PadSite>,
    segments_by_net: BTreeMap<String, Vec<Track>>,
    /// `(reference, pad_number) → net name`, first occurrence wins for the
    /// (shared-number) multi-hole case — all KiCAD-authored duplicates share
    /// one net.
    net_by_pad: HashMap<(String, String), String>,
    skipped_pads: usize,
    skipped_tracks: usize,
}

impl PcbConnectivityIndex {
    /// Build the index from a parsed `.kicad_pcb` tree.
    pub fn build(tree: &SexpNode) -> Self {
        let table = top_level_net_table(tree);
        let mut pads_by_net: BTreeMap<String, Vec<PadSite>> = BTreeMap::new();
        let mut unconnected_pads = Vec::new();
        let mut net_by_pad = HashMap::new();
        let mut skipped_pads = 0usize;

        for fp in footprints(tree) {
            let root = footprint_root_at(fp).zip(footprint_side(fp));
            let reference = footprint_reference(fp);
            for pad in fp.find_all("pad") {
                let site = (|| {
                    let ((fx, fy, rot), layer_side) = root?;
                    let reference = reference.clone()?;
                    let pad_number = pad.get(1)?.as_str()?.to_string();
                    let (lx, ly) = point(pad, "at")?;
                    let at = crate::geometry::transform_pad(lx, ly, fx, fy, rot);
                    Some(PadSite {
                        reference,
                        pad_number,
                        at,
                        layer_side,
                        reaches_both_faces: pad_reaches_both_faces(pad),
                    })
                })();
                let Some(site) = site else {
                    skipped_pads += 1;
                    continue;
                };
                match resolve_net(pad, &table) {
                    Some(net) => {
                        net_by_pad
                            .entry((site.reference.clone(), site.pad_number.clone()))
                            .or_insert_with(|| net.clone());
                        pads_by_net.entry(net).or_default().push(site);
                    }
                    None => unconnected_pads.push(site),
                }
            }
        }

        let scan = tracks(tree);
        let mut segments_by_net: BTreeMap<String, Vec<Track>> = BTreeMap::new();
        for track in scan.items {
            if let Some(net) = track.net.clone() {
                segments_by_net.entry(net).or_default().push(track);
            }
        }

        PcbConnectivityIndex {
            pads_by_net,
            unconnected_pads,
            segments_by_net,
            net_by_pad,
            skipped_pads,
            skipped_tracks: scan.skipped,
        }
    }

    /// Every pad on `net`, in file order; empty for a net the board never
    /// pads (including unknown names — asking is not an error).
    pub fn pads_of_net(&self, net: &str) -> &[PadSite] {
        self.pads_by_net.get(net).map_or(&[], Vec::as_slice)
    }

    /// Every routed segment on `net`, in file order.
    pub fn segments_of_net(&self, net: &str) -> &[Track] {
        self.segments_by_net.get(net).map_or(&[], Vec::as_slice)
    }

    /// Every net the index knows — any net with a pad or a routed segment —
    /// sorted by name.
    pub fn nets(&self) -> Vec<&str> {
        let mut out: Vec<&str> = self
            .pads_by_net
            .keys()
            .chain(self.segments_by_net.keys())
            .map(String::as_str)
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The net of pad `pad_number` on footprint `reference`; `None` when the
    /// pad is unknown *or* unconnected — [`Self::pads_without_net`]
    /// distinguishes the two.
    pub fn net_of_pad(&self, reference: &str, pad_number: &str) -> Option<&str> {
        self.net_by_pad
            .get(&(reference.to_string(), pad_number.to_string()))
            .map(String::as_str)
    }

    /// Pads on the unconnected pseudo-net (mounting holes, shields,
    /// mechanical pads), in file order. Indexed under no net but never
    /// dropped.
    pub fn pads_without_net(&self) -> &[PadSite] {
        &self.unconnected_pads
    }

    /// Pads dropped for missing load-bearing fields. See the type docs.
    pub fn skipped_pads(&self) -> usize {
        self.skipped_pads
    }

    /// Segments dropped by the underlying [`tracks`] scan.
    pub fn skipped_tracks(&self) -> usize {
        self.skipped_tracks
    }
}

// ─── UUID ownership index ─────────────────────────────────────────────────────

/// What owns one UUID-addressable item on a board.
///
/// The distinction is structural, never inferred from prose: a node that is a
/// direct child of `(kicad_pcb …)` is board-owned, and a node nested inside a
/// `(footprint …)` is owned by that footprint. Nothing here reads a
/// human-readable description like `"Circle of J1"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemOwner {
    /// A top-level board item. A `(footprint …)` node is itself one of these:
    /// the footprint is placed on the board, so the node indexes as
    /// board-owned with `item_kind: "footprint"`, while everything inside it
    /// indexes as footprint-owned.
    Board,
    /// An item inside a footprint — its pads, its `fp_*` artwork, its
    /// properties. Fabrication geometry here is still fabrication geometry; a
    /// footprint-owned `Edge.Cuts` circle is a real cutout. Ownership decides
    /// the remedy (edit the footprint) rather than the validity of a finding.
    Footprint {
        /// The reference designator, when the footprint declares one.
        #[serde(skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        /// The footprint's own UUID, when it has one.
        #[serde(skip_serializing_if = "Option::is_none")]
        uuid: Option<String>,
    },
}

/// One entry of a board's UUID index: what the item is, where it is drawn, and
/// what owns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemIdentity {
    /// The node's head, exactly as the board file spells it — `gr_line`,
    /// `fp_circle`, `pad`, `segment`, `via`, `footprint`, `property`, …
    pub item_kind: String,
    /// The item's `(layer "…")`, when it names exactly one.
    ///
    /// Multi-layer items spell `(layers "F.Cu" "F.Mask" "F.Paste")` instead;
    /// those are left `None` rather than reporting the first of several, which
    /// would be a guess dressed as a fact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    /// A pad's number, or a footprint's own reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// The net the item names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net: Option<String>,
    /// Board or footprint. See [`ItemOwner`].
    pub owner: ItemOwner,
}

impl ItemIdentity {
    /// The item in words, such as `pad 1 [GND] of J1`, for a finding that
    /// names it by UUID only.
    pub fn describe(&self) -> String {
        let mut text = self.item_kind.clone();
        if let Some(number) = &self.number {
            text += &format!(" {number}");
        }
        if let Some(net) = &self.net {
            text += &format!(" [{net}]");
        }
        if let ItemOwner::Footprint {
            reference: Some(reference),
            ..
        } = &self.owner
        {
            text += &format!(" of {reference}");
        }
        if let Some(layer) = &self.layer {
            text += &format!(" on {layer}");
        }
        text
    }
}

/// Collision-aware result of indexing a board UUID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UuidIndexEntry {
    Unique(ItemIdentity),
    Ambiguous,
}

/// Index every UUID-carrying node of a board by its UUID.
///
/// This is the lookup behind DRC ownership reporting (#413): KiCad's report
/// items carry the UUID of the offending item but nothing about what owns it,
/// so a `copper_edge_clearance` hit on a connector's own locking-peg cutout
/// reads exactly like one on the board's real outline — and the remedies are
/// opposite. Resolving the report's UUID here answers it structurally.
///
/// Every node with a direct `(uuid "…")` child is indexed, at any depth. A
/// footprint's own UUID maps to the footprint node (board-owned,
/// `item_kind: "footprint"`); its children map to that footprint.
///
/// A board with duplicate UUIDs is malformed; duplicates are retained as an
/// explicit ambiguity rather than resolved according to file order.
pub fn uuid_index(tree: &SexpNode) -> HashMap<String, UuidIndexEntry> {
    let mut out = HashMap::new();
    index_into(tree, &ItemOwner::Board, &mut out);
    out
}

fn index_into(node: &SexpNode, owner: &ItemOwner, out: &mut HashMap<String, UuidIndexEntry>) {
    let Some(children) = node.children() else {
        return;
    };
    let head = node.head();

    // The node's own UUID belongs to the *enclosing* owner: a footprint's uuid
    // identifies the footprint, which sits on the board.
    if let (Some(head), Some(uuid)) = (head, node.find_str("uuid")) {
        let identity = ItemIdentity {
            item_kind: head.to_string(),
            layer: node.find_str("layer").map(str::to_string),
            number: match head {
                "pad" => node.get(1).and_then(SexpNode::as_str),
                // What tells one footprint from another.
                "footprint" => footprint_reference_str(node),
                _ => None,
            }
            .map(str::to_string),
            net: node
                .find("net")
                .and_then(crate::net::net_name)
                .map(str::to_string),
            owner: owner.clone(),
        };
        use std::collections::hash_map::Entry;
        match out.entry(uuid.to_string()) {
            Entry::Vacant(entry) => {
                entry.insert(UuidIndexEntry::Unique(identity));
            }
            Entry::Occupied(mut entry) => {
                entry.insert(UuidIndexEntry::Ambiguous);
            }
        }
    }

    // Children of a footprint are owned by it; everything else inherits.
    let inner;
    let child_owner = if head == Some("footprint") {
        inner = ItemOwner::Footprint {
            reference: footprint_reference(node),
            uuid: node.find_str("uuid").map(str::to_string),
        };
        &inner
    } else {
        owner
    };

    for child in children {
        index_into(child, child_owner, out);
    }
}

// ─── Edge-mounted footprints (#144) ──────────────────────────────────────────

/// One footprint with at least one drill hole on, or crossing, an edge of an
/// axis-aligned rectangular board outline.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeMountedFootprint {
    /// The reference designator (`property "Reference"`, or legacy
    /// `fp_text reference`); `None` when the footprint carries neither.
    pub reference: Option<String>,
    /// Footprint anchor `(x, y)` in board coordinates, matching
    /// [`FootprintCourtyard::at`].
    pub at: (f64, f64),
    /// Footprint root rotation in degrees, matching
    /// [`FootprintCourtyard::rotation_deg`].
    pub rotation_deg: f64,
    /// Board side, matching [`FootprintCourtyard::layer_side`].
    pub layer_side: Side,
    /// Number of pad drill holes touching or crossing the outline boundary.
    pub edge_holes: usize,
}

/// Footprints that have at least one drill hole on, or crossing, an edge of
/// the axis-aligned rectangular `outline` `(min_x, min_y, max_x, max_y)`,
/// within [`OUTLINE_CHAINING_EPSILON_MM`].
///
/// Covers plated (`thru_hole`) and non-plated (`np_thru_hole`) holes, circular
/// and oval. Pads without a hole never count, and unreadable drills are
/// skipped rather than guessed.
pub fn footprints_with_hole_on_outline(
    tree: &SexpNode,
    outline: (f64, f64, f64, f64),
) -> Vec<EdgeMountedFootprint> {
    let (ox0, oy0, ox1, oy1) = outline;
    if !(ox0.is_finite()
        && oy0.is_finite()
        && ox1.is_finite()
        && oy1.is_finite()
        && ox0 < ox1
        && oy0 < oy1)
    {
        return Vec::new();
    }
    let mut out = Vec::new();
    for fp in footprints(tree) {
        let Some((fx, fy, rot)) = footprint_root_at(fp) else {
            continue;
        };
        let Some(layer_side) = footprint_side(fp) else {
            continue;
        };
        let mut edge_holes = 0usize;
        for pad in fp.find_all("pad") {
            // Only a drilled hole marks an edge-mounted part. Copper alone on
            // the edge is also what a misplaced SMD part straddling it looks
            // like; such parts are declared through `edge_mounted` instead.
            let Some(hole) = pad_drill_bbox(pad, fx, fy, rot) else {
                continue;
            };
            if box_meets_rect_perimeter(hole, outline, OUTLINE_CHAINING_EPSILON_MM) {
                edge_holes += 1;
            }
        }
        if edge_holes > 0 {
            out.push(EdgeMountedFootprint {
                reference: footprint_reference(fp),
                at: (fx, fy),
                rotation_deg: rot,
                layer_side,
                edge_holes,
            });
        }
    }
    out
}

/// Board-space bbox of a pad's `(drill …)` hole, or `None` when it has no
/// hole (no `(drill …)`, or KiCad's offset-only `(drill (offset dx dy))` on an
/// SMD pad) or the drill or `(at …)` is malformed. A drill is always centred
/// on the pad's `(at …)`; `(offset …)` shifts the copper pad, not the hole.
fn pad_drill_bbox(
    pad: &SexpNode,
    fx: f64,
    fy: f64,
    footprint_rot: f64,
) -> Option<(f64, f64, f64, f64)> {
    let drill = pad.find("drill")?;
    let at = pad.find("at")?;
    let (px, py) = (at.get_f64(1)?, at.get_f64(2)?);
    let angle = match at.get(3) {
        None => 0.0,
        Some(value) => value.as_str()?.parse::<f64>().ok()?,
    };
    if !(px.is_finite() && py.is_finite() && angle.is_finite()) {
        return None;
    }
    let (cx, cy) = crate::geometry::transform_pad(px, py, fx, fy, footprint_rot);
    if drill.get(1).and_then(SexpNode::as_str) == Some("oval") {
        let (w, h) = (drill.get_f64(2)?, drill.get_f64(3)?);
        if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
            return None;
        }
        let r = w.min(h) / 2.0;
        let (a, b) = if w >= h {
            ((-(w / 2.0 - r), 0.0), (w / 2.0 - r, 0.0))
        } else {
            ((0.0, -(h / 2.0 - r)), (0.0, h / 2.0 - r))
        };
        let p1 = crate::geometry::transform_pad(a.0, a.1, cx, cy, angle);
        let p2 = crate::geometry::transform_pad(b.0, b.1, cx, cy, angle);
        let b1 = (p1.0 - r, p1.1 - r, p1.0 + r, p1.1 + r);
        let b2 = (p2.0 - r, p2.1 - r, p2.0 + r, p2.1 + r);
        Some(merge_bbox(Some(b1), b2))
    } else {
        let d = drill.get_f64(1)?;
        if !(d.is_finite() && d > 0.0) {
            return None;
        }
        let r = d / 2.0;
        Some((cx - r, cy - r, cx + r, cy + r))
    }
}

/// Whether axis-aligned box `(px0, py0, px1, py1)` touches or crosses any of
/// the four edge segments of rectangle `(ox0, oy0, ox1, oy1)` within `eps`.
fn box_meets_rect_perimeter(
    (px0, py0, px1, py1): (f64, f64, f64, f64),
    (ox0, oy0, ox1, oy1): (f64, f64, f64, f64),
    eps: f64,
) -> bool {
    let spans_y = py0 <= oy1 + eps && py1 >= oy0 - eps;
    let spans_x = px0 <= ox1 + eps && px1 >= ox0 - eps;
    let hits_left = px0 <= ox0 + eps && px1 >= ox0 - eps && spans_y;
    let hits_right = px0 <= ox1 + eps && px1 >= ox1 - eps && spans_y;
    let hits_top = py0 <= oy0 + eps && py1 >= oy0 - eps && spans_x;
    let hits_bottom = py0 <= oy1 + eps && py1 >= oy1 - eps && spans_x;
    hits_left || hits_right || hits_top || hits_bottom
}

/// Test seam: `board` with each pcbnew-written `(transform ...)` spelled back as `(at x y rot)` (#74).
#[cfg(any(test, feature = "test-hooks"))]
pub fn with_at_placements(board: &str) -> String {
    let mut out = String::new();
    let mut rest = board;
    while let Some(start) = rest.find("(transform") {
        let end = start + rest[start..].find("\n\t\t)").unwrap() + "\n\t\t)".len();
        let transform = crate::parser::parse_sexp(&rest[start..end]).unwrap();
        let translate = transform.find("translate").unwrap();
        let rotate = transform.find("rotate").unwrap();
        out.push_str(&rest[..start]);
        out.push_str(&format!(
            "(at {} {} {})",
            translate.get_f64(1).unwrap(),
            translate.get_f64(2).unwrap(),
            rotate.get_f64(1).unwrap()
        ));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_sexp;

    /// RV1 (front, 90°) and C1 (back, 90°) trimmed from a KiCad 10.99.0 nightly board (#74).
    const NIGHTLY_TRANSFORM_BOARD: &str =
        include_str!("../tests/fixtures/kicad_10_99_transform_footprints.kicad_pcb");

    fn placement_of(footprint: &str) -> Result<(f64, f64, f64), FootprintPlacementError> {
        footprint_placement(&parse_sexp(footprint).unwrap())
    }

    /// Chained end first, an elliptical arc still runs along itself: a chord
    /// from its first point to the far end would fold the contour (#1901).
    #[test]
    fn a_reversed_elliptical_arc_runs_from_its_end() {
        let tree = parse_sexp(include_str!(
            "../tests/fixtures/elliptical_outline_kicad11/ellipse_arcs.kicad_pcb"
        ))
        .unwrap();
        let half = tree
            .find_all("gr_ellipse_arc")
            .into_iter()
            .find(|arc| arc.find_str("layer") == Some("Edge.Cuts"))
            .unwrap();
        let ellipse = Ellipse::read(half).unwrap();
        let (start, end) = ellipse.ends();
        let piece = Piece {
            start,
            path: Path::Ellipse(ellipse),
            end,
            owner: 0,
        };
        let points = Loop::Pieces(vec![piece.reversed()], 1).polygon();
        assert_eq!(points[0], end);
        let step = |a: Point, b: Point| (a.0 - b.0).hypot(a.1 - b.1);
        assert!(points.windows(2).all(|p| step(p[0], p[1]) < 1.0));
        assert!(step(points[points.len() - 1], start) < 1.0);
    }

    #[test]
    fn footprint_reference_reads_reference_property() {
        let footprint =
            parse_sexp(r#"(footprint "R" (property "Value" "10k") (property "Reference" "R1"))"#)
                .unwrap();
        assert_eq!(footprint_reference_str(&footprint), Some("R1"));
    }

    #[test]
    fn footprint_reference_reads_legacy_fp_text() {
        let footprint =
            parse_sexp(r#"(footprint "R" (fp_text value "10k") (fp_text reference "R1"))"#)
                .unwrap();
        assert_eq!(footprint_reference_str(&footprint), Some("R1"));
    }

    #[test]
    fn nightly_transform_placements_read_like_at_placements() {
        let nightly = parse_sexp(NIGHTLY_TRANSFORM_BOARD).unwrap();
        let legacy_text = with_at_placements(NIGHTLY_TRANSFORM_BOARD);
        assert!(!legacy_text.contains("(transform"));
        let legacy = parse_sexp(&legacy_text).unwrap();
        let placements = |tree: &SexpNode| -> Vec<_> {
            footprints(tree)
                .into_iter()
                .map(|fp| (footprint_reference(fp).unwrap(), footprint_placement(fp)))
                .collect()
        };
        let expected = vec![
            ("RV1".to_string(), Ok((106.5, 139.5, 90.0))),
            ("C1".to_string(), Ok((116.25, 144.0, 90.0))),
        ];
        assert_eq!(placements(&nightly), expected);
        assert_eq!(placements(&legacy), expected);

        let courtyards = footprint_courtyards(&nightly);
        assert_eq!(courtyards.skipped, 0);
        assert_eq!(courtyards, footprint_courtyards(&legacy));
        let pads = |tree: &SexpNode| {
            let index = PcbConnectivityIndex::build(tree);
            index
                .pads_by_net
                .values()
                .flatten()
                .map(|pad| (pad.reference.clone(), pad.pad_number.clone(), pad.at))
                .collect::<Vec<_>>()
        };
        assert!(!pads(&nightly).is_empty());
        assert_eq!(pads(&nightly), pads(&legacy));
    }

    #[test]
    fn transform_placements_refuse_what_is_not_a_rigid_move() {
        let footprint =
            |transform: &str| format!("(footprint \"R\" (layer \"F.Cu\") (transform {transform}))");
        assert_eq!(
            placement_of(&footprint("(translate 1 2)")),
            Ok((1.0, 2.0, 0.0))
        );
        assert_eq!(
            placement_of(&footprint("(translate 1 2) (rotate -0) (scale 1 1)")),
            Ok((1.0, 2.0, 0.0))
        );
        for unsupported in [
            "(translate 1 2) (scale -1 1)",
            "(translate 1 2) (scale 2 2)",
            "(translate 1 2) (skew 1 0)",
            "(rotate 90)",
            "(translate 1 nan)",
        ] {
            assert!(
                matches!(
                    placement_of(&footprint(unsupported)),
                    Err(FootprintPlacementError::Unsupported(_))
                ),
                "{unsupported}"
            );
        }
        assert!(matches!(
            placement_of(
                "(footprint \"R\" (layer \"B.Cu\") (flip yes) (transform (translate 1 2)))"
            ),
            Err(FootprintPlacementError::Unsupported(_))
        ));
        assert!(matches!(
            placement_of("(footprint \"R\" (at 1 2) (transform (translate 1 2)))"),
            Err(FootprintPlacementError::Unsupported(_))
        ));
        assert_eq!(
            placement_of("(footprint \"R\" (layer \"F.Cu\"))"),
            Err(FootprintPlacementError::Missing)
        );
        assert_eq!(
            placement_of("(footprint \"R\" (at 3 4 45))"),
            Ok((3.0, 4.0, 45.0))
        );
    }

    /// A board carrying two footprints of two pads each, in KiCad's own
    /// tab-indented layout.
    const BOARD: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(footprint \"R_0402\"\n\
        \t\t(layer \"F.Cu\")\n\
        \t\t(pad \"1\" smd roundrect\n\
        \t\t\t(at -0.51 0)\n\
        \t\t\t(size 0.54 0.64)\n\
        \t\t)\n\
        \t\t(pad \"2\" smd roundrect\n\
        \t\t\t(at 0.51 0)\n\
        \t\t\t(size 0.54 0.64)\n\
        \t\t)\n\
        \t)\n\
        \t(footprint \"C_0402\"\n\
        \t\t(layer \"F.Cu\")\n\
        \t\t(pad \"1\" smd roundrect\n\
        \t\t\t(at -0.51 0)\n\
        \t\t)\n\
        \t\t(pad \"2\" smd roundrect\n\
        \t\t\t(at 0.51 0)\n\
        \t\t)\n\
        \t)\n\
        )";

    /// The bug this module exists to prevent: `find_all` does not recurse, so
    /// asking the root for pads is not merely inaccurate, it is always zero.
    #[test]
    fn pads_are_nested_so_the_root_never_sees_them() {
        let tree = parse_sexp(BOARD).unwrap();

        assert_eq!(
            tree.find_all("pad").len(),
            0,
            "if this ever becomes non-zero, find_all started recursing and \
             every caller needs rechecking"
        );
        assert_eq!(count_pads(&tree), 4);
        assert_eq!(footprints(&tree).len(), 2);
    }

    #[test]
    fn a_board_with_no_footprints_has_no_pads() {
        let tree = parse_sexp("(kicad_pcb\n\t(version 20260206)\n)").unwrap();
        assert_eq!(count_pads(&tree), 0);
        assert_eq!(footprints(&tree).len(), 0);
    }

    /// KiCad ≤ 9 shapes, node-for-node as pcbnew 9 writes them (taken from the
    /// ecc83 and RoyalBlue54L-NFC-Antenna demo boards): top-level net table,
    /// numeric net references, single-layer zone with `(net_name …)`.
    const KICAD9_BOARD: &str = "(kicad_pcb\n\
        \t(version 20241229)\n\
        \t(generator \"pcbnew\")\n\
        \t(net 0 \"\")\n\
        \t(net 1 \"GND\")\n\
        \t(net 2 \"Net-(P3-P1)\")\n\
        \t(segment\n\
        \t\t(start 139.573 99.695)\n\
        \t\t(end 141.605 99.695)\n\
        \t\t(width 0.8)\n\
        \t\t(layer \"B.Cu\")\n\
        \t\t(net 2)\n\
        \t\t(uuid \"1d6285fd-2d49-4956-932f-458079ff628a\")\n\
        \t)\n\
        \t(segment\n\
        \t\t(start 0 0)\n\
        \t\t(end 1 0)\n\
        \t\t(width 0.5)\n\
        \t\t(layer \"F.Cu\")\n\
        \t\t(net 0)\n\
        \t)\n\
        \t(via\n\
        \t\t(at 152.65011 73.152695)\n\
        \t\t(size 1.27)\n\
        \t\t(drill 0.7112)\n\
        \t\t(layers \"F.Cu\" \"B.Cu\")\n\
        \t\t(tenting front back)\n\
        \t\t(net 1)\n\
        \t\t(uuid \"44daf9b6-a0ef-4d27-aaa3-1cdd2fffc238\")\n\
        \t)\n\
        \t(zone\n\
        \t\t(net 1)\n\
        \t\t(net_name \"GND\")\n\
        \t\t(layer \"B.Cu\")\n\
        \t\t(hatch edge 0.508)\n\
        \t\t(polygon\n\
        \t\t\t(pts\n\
        \t\t\t\t(xy 172.085 135.89) (xy 172.085 91.313) (xy 122.555 91.44) (xy 122.555 135.89)\n\
        \t\t\t)\n\
        \t\t)\n\
        \t)\n\
        )";

    /// KiCad 10 shapes (from the pic_programmer demo): no net table, names in
    /// place on every item.
    const KICAD10_BOARD: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(segment\n\
        \t\t(start 110.49 124.155)\n\
        \t\t(end 110.49 119.38)\n\
        \t\t(width 0.8)\n\
        \t\t(layer \"F.Cu\")\n\
        \t\t(net \"VCC\")\n\
        \t\t(uuid \"234aa39b-64ad-4fb9-b7a9-cdc8cbfb4541\")\n\
        \t)\n\
        \t(via\n\
        \t\t(at 189.865 110.49)\n\
        \t\t(size 1.6)\n\
        \t\t(drill 0.6)\n\
        \t\t(layers \"F.Cu\" \"B.Cu\")\n\
        \t\t(net \"/CLOCK-RB6\")\n\
        \t\t(uuid \"00c62925-76e5-4da4-9776-805e7e214afd\")\n\
        \t)\n\
        \t(zone\n\
        \t\t(net \"GND\")\n\
        \t\t(layer \"B.Cu\")\n\
        \t\t(polygon\n\
        \t\t\t(pts\n\
        \t\t\t\t(xy 223.52 138.43) (xy 232.41 128.905) (xy 232.41 53.975)\n\
        \t\t\t)\n\
        \t\t)\n\
        \t)\n\
        )";

    #[test]
    fn tracks_resolve_numeric_nets_through_the_table() {
        let tree = parse_sexp(KICAD9_BOARD).unwrap();
        let scan = tracks(&tree);
        assert_eq!(scan.skipped, 0);
        assert_eq!(scan.items.len(), 2);

        let t = &scan.items[0];
        assert_eq!((t.x1, t.y1, t.x2, t.y2), (139.573, 99.695, 141.605, 99.695));
        assert_eq!(t.width, 0.8);
        assert_eq!(t.layer, "B.Cu");
        assert_eq!(t.net.as_deref(), Some("Net-(P3-P1)"));
        assert_eq!(
            t.uuid.as_deref(),
            Some("1d6285fd-2d49-4956-932f-458079ff628a")
        );

        // (net 0) is the unconnected pseudo-net, not a net named "0".
        assert_eq!(scan.items[1].net, None);
        assert_eq!(scan.items[1].uuid, None);
    }

    #[test]
    fn tracks_read_kicad_10_names_in_place() {
        let tree = parse_sexp(KICAD10_BOARD).unwrap();
        let scan = tracks(&tree);
        assert_eq!(scan.skipped, 0);
        assert_eq!(scan.items.len(), 1);
        assert_eq!(scan.items[0].net.as_deref(), Some("VCC"));
        assert_eq!(scan.items[0].width, 0.8);
    }

    #[test]
    fn vias_read_both_net_shapes() {
        let k9 = parse_sexp(KICAD9_BOARD).unwrap();
        let scan = vias(&k9);
        assert_eq!(scan.skipped, 0);
        assert_eq!(scan.items.len(), 1);
        let v = &scan.items[0];
        assert_eq!((v.x, v.y), (152.65011, 73.152695));
        assert_eq!((v.size, v.drill), (1.27, 0.7112));
        assert_eq!(v.layers, vec!["F.Cu", "B.Cu"]);
        assert_eq!(v.net.as_deref(), Some("GND"));

        let k10 = parse_sexp(KICAD10_BOARD).unwrap();
        let scan = vias(&k10);
        assert_eq!(scan.skipped, 0);
        assert_eq!(scan.items[0].net.as_deref(), Some("/CLOCK-RB6"));
    }

    #[test]
    fn zones_take_the_authored_outline() {
        let k9 = parse_sexp(KICAD9_BOARD).unwrap();
        let scan = zones(&k9);
        assert_eq!(scan.skipped, 0);
        assert_eq!(scan.items.len(), 1);
        let z = &scan.items[0];
        assert_eq!(z.net.as_deref(), Some("GND"));
        assert_eq!(z.layers, vec!["B.Cu"]);
        assert_eq!(
            z.points,
            vec![
                (172.085, 135.89),
                (172.085, 91.313),
                (122.555, 91.44),
                (122.555, 135.89),
            ]
        );
        let k10 = parse_sexp(KICAD10_BOARD).unwrap();
        assert_eq!(zones(&k10).items[0].net.as_deref(), Some("GND"));
    }

    #[test]
    fn a_kicad_10_zone_may_span_several_layers() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(zone\n\t\t(net \"GND\")\n\t\t(layers \"F.Cu\" \"B.Cu\")\n\
             \t\t(polygon (pts (xy 0 0) (xy 10 0) (xy 10 10)))\n\t))",
        )
        .unwrap();
        let scan = zones(&tree);
        assert_eq!(scan.skipped, 0);
        assert_eq!(scan.items[0].layers, vec!["F.Cu", "B.Cu"]);
    }

    /// The module's malformed-item policy: broken nodes are dropped *and
    /// counted*, and are never zero-filled into phantom copper at the origin.
    #[test]
    fn malformed_items_are_counted_not_fabricated() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(segment (start 0 0) (width 0.5) (layer \"F.Cu\"))\n\
             \t(segment (start 0 0) (end 1 0) (width 0) (layer \"F.Cu\"))\n\
             \t(segment (start 0 0) (end 1 0) (width 0.5) (layer \"F.Cu\"))\n\
             \t(via (at 1 1) (size 0.8) (layers \"F.Cu\" \"B.Cu\"))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts (xy 0 0) (xy 1 0))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(arc (start 0 0) (mid 1 1)))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(xy 0 0) (curve (start 1 0) (end 1 1)) (xy 0 1))))\n\
             )",
        )
        .unwrap();
        let t = tracks(&tree);
        assert_eq!((t.items.len(), t.skipped), (1, 2)); // no end; zero width
        let v = vias(&tree);
        assert_eq!((v.items.len(), v.skipped), (0, 1)); // no drill
        let z = zones(&tree);
        assert_eq!((z.items.len(), z.skipped), (0, 3));
        // Too few points, an incomplete arc, and an unknown outline element
        // are all unreadable rather than being fabricated or dropped.
    }

    #[test]
    fn lossless_zone_outlines_reject_ambiguous_or_partial_geometry() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(xy 0 0) (xy 2 0) (xy 0 2))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(arc (start 0 0) (mid 1 1)))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(arc (start 0 0) (start 1 0) (mid 1 1) (end 0 2)))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(arc (start NaN 0) (mid 1 1) (end 0 2)))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(arc (start 0 0) (mid 1 1 9) (end 0 2)))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(xy 0 0 9) (xy 2 0) (xy 0 2))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(xy NaN 0) (xy 2 0) (xy 0 2))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(xy 0 0) (curve (start 1 0) (end 1 1)) (xy 0 2))))\n\
             \t(zone (layer \"F.Cu\") (polygon (pts\n\
             \t\t(xy 0 0) (xy 2 0))))\n\
             )",
        )
        .unwrap();

        let scan = lossless_zone_outlines(&tree);
        assert_eq!((scan.items.len(), scan.skipped), (1, 8));
        assert_eq!(
            scan.items[0].elements,
            vec![
                ZoneOutlineElement::Point((0.0, 0.0)),
                ZoneOutlineElement::Point((2.0, 0.0)),
                ZoneOutlineElement::Point((0.0, 2.0)),
            ]
        );
    }

    #[test]
    fn every_parsed_track_has_positive_finite_width() {
        // "NaN" parses as a valid f64 — the finiteness filter must catch it.
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(segment (start 0 0) (end 1 0) (width NaN) (layer \"F.Cu\"))\n\
             \t(segment (start inf 0) (end 1 0) (width 0.5) (layer \"F.Cu\"))\n\
             )",
        )
        .unwrap();
        let t = tracks(&tree);
        assert_eq!((t.items.len(), t.skipped), (0, 2));
    }

    /// Edge.Cuts bbox over the ecc83 demo's outline shape: four `gr_line`s
    /// forming a rectangle (coordinates verbatim from the demo board).
    #[test]
    fn outline_bbox_of_a_rectangular_line_outline() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 173.355 90.17) (end 173.355 136.525) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 121.285 90.17) (end 121.285 136.525) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 173.355 90.17) (end 121.285 90.17) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 121.285 136.525) (end 173.355 136.525) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 0 0) (end 500 500) (layer \"F.SilkS\"))\n\
             )",
        )
        .unwrap();
        // The silkscreen line must not leak into the outline.
        assert_eq!(
            board_outline_bbox(&tree),
            Some((121.285, 90.17, 173.355, 136.525))
        );
    }

    /// An arc that bulges past both of its endpoints must widen the bbox by
    /// its true extrema, not its endpoint hull: semicircular board edge from
    /// (0, 0) to (10, 0) bulging down through (5, -5).
    #[test]
    fn outline_bbox_uses_exact_arc_extrema() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
             \t(gr_arc (start 0 0) (mid 5 -5) (end 10 0) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        let (x0, y0, x1, y1) = board_outline_bbox(&tree).unwrap();
        assert!((x0 - 0.0).abs() < 1e-9 && (x1 - 10.0).abs() < 1e-9);
        assert!((y1 - 0.0).abs() < 1e-9);
        // The bulge: min_y is the arc's -Y extreme at -5, far below the
        // endpoint hull's 0.
        assert!((y0 - -5.0).abs() < 1e-9, "min_y = {y0}, expected -5");
    }

    #[test]
    fn outline_bbox_handles_circles_rects_and_curves() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_circle (center 50 50) (end 53 54) (layer \"Edge.Cuts\"))\n\
             \t(gr_rect (start 60 60) (end 40 45) (layer \"Edge.Cuts\"))\n\
             \t(gr_curve (pts (xy 30 50) (xy 32 48) (xy 35 47) (xy 38 50)) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        // circle r = 5 about (50, 50) → (45, 45, 55, 55); rect corners are
        // unordered; curve hull reaches x = 30, y = 47.
        assert_eq!(board_outline_bbox(&tree), Some((30.0, 45.0, 60.0, 60.0)));
    }

    /// All-or-nothing: one malformed edge graphic poisons the whole bbox —
    /// a partial outline is indistinguishable from a complete one.
    #[test]
    fn outline_bbox_refuses_a_partially_readable_outline() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 0 0) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(board_outline_bbox(&tree), None);
    }

    #[test]
    fn outline_bbox_is_none_without_edge_cuts() {
        let tree = parse_sexp("(kicad_pcb\n\t(version 20260206)\n)").unwrap();
        assert_eq!(board_outline_bbox(&tree), None);
    }

    // ─── OutlineShape classification (#594) ────────────────────────────────

    #[test]
    fn outline_shape_single_gr_rect_is_rectangular() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_rect (start 0 0) (end 100 50) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(
            board_outline_shape(&tree),
            OutlineShape::Rectangular {
                bbox: (0.0, 0.0, 100.0, 50.0)
            }
        );
    }

    #[test]
    fn outline_shape_four_gr_lines_closing_a_rectangle_is_rectangular() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 173.355 90.17) (end 173.355 136.525) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 121.285 90.17) (end 121.285 136.525) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 173.355 90.17) (end 121.285 90.17) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 121.285 136.525) (end 173.355 136.525) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(
            board_outline_shape(&tree),
            OutlineShape::Rectangular {
                bbox: (121.285, 90.17, 173.355, 136.525)
            }
        );
    }

    #[test]
    fn outline_shape_axis_aligned_four_vertex_gr_poly_is_rectangular() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_poly (pts (xy 0 0) (xy 100 0) (xy 100 50) (xy 0 50)) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(
            board_outline_shape(&tree),
            OutlineShape::Rectangular {
                bbox: (0.0, 0.0, 100.0, 50.0)
            }
        );
    }

    #[test]
    fn outline_shape_reversed_and_explicitly_closed_gr_poly_is_rectangular() {
        // Clockwise, starting mid-perimeter, with the first vertex repeated
        // at the end: still the four sides once each.
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_poly (pts (xy 100 50) (xy 100 0) (xy 0 0) (xy 0 50) (xy 100 50)) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(
            board_outline_shape(&tree),
            OutlineShape::Rectangular {
                bbox: (0.0, 0.0, 100.0, 50.0)
            }
        );
    }

    #[test]
    fn outline_shape_bow_tie_gr_poly_is_unproven() {
        // All four bbox corners, but in crossing order: the polygon's
        // implicit sides include both diagonals, so it is not a rectangle.
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_poly (pts (xy 0 0) (xy 100 50) (xy 100 0) (xy 0 50)) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(
            board_outline_shape(&tree),
            OutlineShape::Unproven {
                bbox: (0.0, 0.0, 100.0, 50.0)
            }
        );
    }

    #[test]
    fn outline_shape_gr_lines_with_a_doubled_side_and_a_missing_side_are_unproven() {
        // Every corner is touched and every line is axis-aligned, but the
        // top side appears twice and the bottom side is missing: the outline
        // is open.
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 0 0) (end 100 0) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 100 0) (end 0 0) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 0 0) (end 0 50) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 100 0) (end 100 50) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(
            board_outline_shape(&tree),
            OutlineShape::Unproven {
                bbox: (0.0, 0.0, 100.0, 50.0)
            }
        );
    }

    #[test]
    fn outline_shape_gr_lines_with_a_diagonal_are_unproven() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 0 0) (end 100 0) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 100 0) (end 100 50) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 100 50) (end 0 50) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 0 50) (end 100 0) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert!(matches!(
            board_outline_shape(&tree),
            OutlineShape::Unproven { .. }
        ));
    }

    #[test]
    fn outline_shape_rotated_rectangle_gr_poly_is_unproven() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_poly (pts (xy 10 0) (xy 20 10) (xy 10 20) (xy 0 10)) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(
            board_outline_shape(&tree),
            OutlineShape::Unproven {
                bbox: (0.0, 0.0, 20.0, 20.0)
            }
        );
    }

    #[test]
    fn outline_shape_concave_gr_poly_is_unproven() {
        // The real-KiCad concave L-shaped fixture from gr_poly_outline.kicad_pcb.
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_poly (pts \
                (xy 154.48 116.96) (xy 116.48 116.96) (xy 116.48 103.96) (xy 109.49 103.96) \
                (xy 109.49 108.97) (xy 103.42 108.97) (xy 103.42 82.55) (xy 109.494528 82.55) \
                (xy 109.494528 86.96) (xy 116.48 86.96) (xy 116.48 78.96) (xy 154.48 78.96) \
             ) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert!(matches!(
            board_outline_shape(&tree),
            OutlineShape::Unproven { .. }
        ));
    }

    #[test]
    fn outline_shape_single_arc_is_unproven() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
             \t(gr_arc (start 0 0) (mid 5 -5) (end 10 0) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert!(matches!(
            board_outline_shape(&tree),
            OutlineShape::Unproven { .. }
        ));
    }

    #[test]
    fn outline_shape_single_circle_is_unproven() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_circle (center 50 50) (end 53 54) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert!(matches!(
            board_outline_shape(&tree),
            OutlineShape::Unproven { .. }
        ));
    }

    #[test]
    fn outline_shape_single_curve_is_unproven() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_curve (pts (xy 30 50) (xy 32 48) (xy 35 47) (xy 38 50)) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert!(matches!(
            board_outline_shape(&tree),
            OutlineShape::Unproven { .. }
        ));
    }

    #[test]
    fn outline_shape_two_boundary_elements_is_unproven() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_rect (start 0 0) (end 50 50) (layer \"Edge.Cuts\"))\n\
             \t(gr_rect (start 60 60) (end 100 100) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert!(matches!(
            board_outline_shape(&tree),
            OutlineShape::Unproven { .. }
        ));
    }

    #[test]
    fn outline_shape_malformed_is_missing() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(gr_line (start 0 0) (end 10 0) (layer \"Edge.Cuts\"))\n\
             \t(gr_line (start 0 0) (layer \"Edge.Cuts\"))\n\
             )",
        )
        .unwrap();
        assert_eq!(board_outline_shape(&tree), OutlineShape::Missing);
    }

    #[test]
    fn outline_shape_is_missing_without_edge_cuts() {
        let tree = parse_sexp("(kicad_pcb\n\t(version 20260206)\n)").unwrap();
        assert_eq!(board_outline_shape(&tree), OutlineShape::Missing);
    }

    // ─── Courtyards ──────────────────────────────────────────────────────

    fn assert_bbox_close(got: (f64, f64, f64, f64), want: (f64, f64, f64, f64), label: &str) {
        let ok = (got.0 - want.0).abs() < 1e-9
            && (got.1 - want.1).abs() < 1e-9
            && (got.2 - want.2).abs() < 1e-9
            && (got.3 - want.3).abs() < 1e-9;
        assert!(ok, "{label}: got {got:?}, expected {want:?}");
    }

    /// Non-cardinal rotation, hand-computed. Footprint at (100, 100, 45°),
    /// courtyard rect local (−1, −2)…(1, 2). KiCAD's Y-down CCW rotation is
    /// (x, y) → (x·cosθ + y·sinθ, y·cosθ − x·sinθ); at 45° (c = s = √2/2)
    /// the corners map to (±3·√2/2, ±√2/2) and (±√2/2, ∓3·√2/2), so the
    /// hull is ±3·√2/2 = ±2.121320343… about the anchor on both axes.
    #[test]
    fn courtyard_bbox_at_45_degrees_hand_computed() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(footprint \"X\"\n\t\t(layer \"F.Cu\")\n\t\t(at 100 100 45)\n\
             \t\t(property \"Reference\" \"U9\")\n\
             \t\t(fp_rect (start -1 -2) (end 1 2) (layer \"F.CrtYd\"))\n\t))",
        )
        .unwrap();
        let scan = footprint_courtyards(&tree);
        assert_eq!(scan.skipped, 0);
        let c = &scan.items[0];
        assert_eq!(c.reference.as_deref(), Some("U9"));
        assert_eq!(c.rotation_deg, 45.0);
        assert_eq!(c.bbox_source, CourtyardSource::Courtyard);
        let e = 3.0 * std::f64::consts::SQRT_2 / 2.0; // 2.1213203435596424
        assert_bbox_close(c.bbox, (100.0 - e, 100.0 - e, 100.0 + e, 100.0 + e), "45°");
        assert_bbox_close(c.local_bbox, (-1.0, -2.0, 1.0, 2.0), "45° local");
    }

    /// Pads fallback, hand-computed with a rotated pad: footprint at
    /// (10, 10, 90°), pad local (2, 0), size 2×1, stored pad angle 90° (the
    /// file writes pad angles *including* the footprint's). Center lands at
    /// (10 + 0·2, 10 − 2) = (10, 8); at 90° the 2×1 rect turns into 1×2, so
    /// extents are (0.5, 1). In the footprint's frame the pad turns by
    /// 90° − 90° = 0°: extents (1, 0.5) about (2, 0).
    #[test]
    fn pads_fallback_bbox_hand_computed() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(footprint \"R\"\n\t\t(layer \"F.Cu\")\n\t\t(at 10 10 90)\n\
             \t\t(property \"Reference\" \"R7\")\n\
             \t\t(pad \"1\" smd rect (at 2 0 90) (size 2 1))\n\t))",
        )
        .unwrap();
        let scan = footprint_courtyards(&tree);
        assert_eq!(scan.skipped, 0);
        let c = &scan.items[0];
        assert_eq!(c.bbox_source, CourtyardSource::PadsFallback);
        assert_bbox_close(c.bbox, (9.5, 7.0, 10.5, 9.0), "pad fallback");
        assert_bbox_close(c.local_bbox, (1.0, -0.5, 3.0, 0.5), "pad fallback local");
    }

    /// A footprint with neither courtyard nor pads (a logo) keeps its anchor
    /// as a zero-area bbox — stated as such, never silently dropped.
    #[test]
    fn courtyardless_padless_footprint_is_anchor_only() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(footprint \"Logo\"\n\t\t(layer \"F.Cu\")\n\t\t(at 5 6)\n\
             \t\t(fp_line (start 0 0) (end 1 1) (layer \"F.SilkS\"))\n\t))",
        )
        .unwrap();
        let scan = footprint_courtyards(&tree);
        assert_eq!(scan.skipped, 0);
        let c = &scan.items[0];
        assert_eq!(c.bbox_source, CourtyardSource::AnchorOnly);
        assert_eq!(c.bbox, (5.0, 6.0, 5.0, 6.0));
        assert_eq!(c.local_bbox, (0.0, 0.0, 0.0, 0.0));
        assert_eq!(c.reference, None);
    }

    /// All-or-nothing over the courtyard artwork, same rationale as
    /// [`board_outline_bbox`]: a partially-read courtyard looks complete.
    #[test]
    fn courtyard_with_a_broken_shape_is_skipped_and_counted() {
        let tree = parse_sexp(
            "(kicad_pcb\n\
             \t(footprint \"A\"\n\t\t(layer \"F.Cu\")\n\t\t(at 0 0)\n\
             \t\t(fp_line (start 0 0) (layer \"F.CrtYd\"))\n\t)\n\
             \t(footprint \"B\"\n\t\t(layer \"F.Cu\")\n\
             \t\t(fp_rect (start 0 0) (end 1 1) (layer \"F.CrtYd\"))\n\t)\n\
             \t(footprint \"C\"\n\t\t(layer \"F.SilkS\")\n\t\t(at 0 0)\n\
             \t\t(fp_rect (start 0 0) (end 1 1) (layer \"F.CrtYd\"))\n\t)\n\
             )",
        )
        .unwrap();
        // A: courtyard line without an end. B: no root (at …). C: layer that
        // names no side. All dropped, all counted.
        let scan = footprint_courtyards(&tree);
        assert_eq!((scan.items.len(), scan.skipped), (0, 3));
    }

    /// A back-side footprint keeps the same rigid-body transform — the file
    /// stores its children already flipped (verified against pic_programmer
    /// copper in the fixture tests; this pins the unit-level behavior).
    #[test]
    fn back_side_footprint_is_not_mirrored_again() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(footprint \"J\"\n\t\t(layer \"B.Cu\")\n\t\t(at 100 50)\n\
             \t\t(property \"Reference\" \"JP9\")\n\
             \t\t(fp_rect (start -2 -1) (end 3 1) (layer \"B.CrtYd\"))\n\t))",
        )
        .unwrap();
        let scan = footprint_courtyards(&tree);
        let c = &scan.items[0];
        assert_eq!(c.layer_side, Side::Back);
        // Asymmetric on purpose: mirroring would report (97, 49, 102, 51).
        assert_bbox_close(c.bbox, (98.0, 49.0, 103.0, 51.0), "back side");
    }

    // ─── Connectivity index ──────────────────────────────────────────────

    /// KiCad ≤ 9 shapes: pads write `(net N "NAME")`, segments bare `(net N)`.
    const INDEX_K9: &str = "(kicad_pcb\n\
        \t(version 20241229)\n\
        \t(net 0 \"\")\n\t(net 1 \"GND\")\n\t(net 2 \"VCC\")\n\
        \t(footprint \"R\"\n\t\t(layer \"F.Cu\")\n\t\t(at 10 20 90)\n\
        \t\t(property \"Reference\" \"R1\")\n\
        \t\t(pad \"1\" thru_hole circle (at 0 0 90) (size 1.6 1.6) (net 1 \"GND\"))\n\
        \t\t(pad \"2\" thru_hole circle (at 7.62 0 90) (size 1.6 1.6) (net 2 \"VCC\"))\n\t)\n\
        \t(footprint \"H\"\n\t\t(layer \"B.Cu\")\n\t\t(at 50 50)\n\
        \t\t(property \"Reference\" \"H1\")\n\
        \t\t(pad \"\" np_thru_hole circle (at 0 0) (size 3 3) (net 0 \"\"))\n\t)\n\
        \t(segment (start 10 20) (end 10 12.38) (width 0.5) (layer \"F.Cu\") (net 1))\n\
        \t(segment (start 0 0) (end 1 0) (width 0.5) (layer \"F.Cu\") (net 0))\n\
        )";

    #[test]
    fn index_transforms_pads_and_keys_nets_by_name() {
        let tree = parse_sexp(INDEX_K9).unwrap();
        let ix = PcbConnectivityIndex::build(&tree);
        assert_eq!((ix.skipped_pads(), ix.skipped_tracks()), (0, 0));

        // R1 pad 2: local (7.62, 0) through (10, 20, 90°) → (10, 20 − 7.62).
        let vcc = ix.pads_of_net("VCC");
        assert_eq!(vcc.len(), 1);
        assert_eq!(vcc[0].reference, "R1");
        assert_eq!(vcc[0].pad_number, "2");
        assert!((vcc[0].at.0 - 10.0).abs() < 1e-9 && (vcc[0].at.1 - 12.38).abs() < 1e-9);
        assert_eq!(vcc[0].layer_side, Side::Front);

        assert_eq!(ix.net_of_pad("R1", "1"), Some("GND"));
        assert_eq!(ix.net_of_pad("R1", "2"), Some("VCC"));
        assert_eq!(ix.net_of_pad("R1", "3"), None);
        assert_eq!(ix.net_of_pad("H1", ""), None); // unconnected, not unknown

        // Nets are names, sorted; the pseudo-net never appears.
        assert_eq!(ix.nets(), vec!["GND", "VCC"]);

        // The unconnected mounting hole stays reachable.
        let free = ix.pads_without_net();
        assert_eq!(free.len(), 1);
        assert_eq!(free[0].reference, "H1");
        assert_eq!(free[0].layer_side, Side::Back);

        // Segments: keyed by resolved name; the net-0 one is not on a net.
        assert_eq!(ix.segments_of_net("GND").len(), 1);
        assert_eq!(ix.segments_of_net("VCC").len(), 0);
    }

    #[test]
    fn index_reads_kicad_10_names_in_place() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(version 20260206)\n\
             \t(footprint \"C\"\n\t\t(layer \"F.Cu\")\n\t\t(at 0 0)\n\
             \t\t(property \"Reference\" \"C1\")\n\
             \t\t(pad \"1\" smd rect (at -1 0) (size 1 1) (net \"VDD\"))\n\
             \t\t(pad \"2\" smd rect (at 1 0) (size 1 1) (net \"GND\"))\n\t)\n\
             \t(segment (start 0 0) (end 1 0) (width 0.2) (layer \"F.Cu\") (net \"VDD\"))\n\
             )",
        )
        .unwrap();
        let ix = PcbConnectivityIndex::build(&tree);
        assert_eq!(ix.nets(), vec!["GND", "VDD"]);
        assert_eq!(ix.net_of_pad("C1", "1"), Some("VDD"));
        assert_eq!(ix.segments_of_net("VDD").len(), 1);
    }

    /// A net that exists only as routed copper (no pads) is still a net the
    /// index reports — and vice versa.
    #[test]
    fn nets_is_the_union_of_pad_and_segment_nets() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(version 20260206)\n\
             \t(footprint \"T\"\n\t\t(layer \"F.Cu\")\n\t\t(at 0 0)\n\
             \t\t(property \"Reference\" \"TP1\")\n\
             \t\t(pad \"1\" smd rect (at 0 0) (size 1 1) (net \"PAD_ONLY\"))\n\t)\n\
             \t(segment (start 0 0) (end 1 0) (width 0.2) (layer \"F.Cu\") (net \"SEG_ONLY\"))\n\
             )",
        )
        .unwrap();
        let ix = PcbConnectivityIndex::build(&tree);
        assert_eq!(ix.nets(), vec!["PAD_ONLY", "SEG_ONLY"]);
        assert!(ix.pads_of_net("SEG_ONLY").is_empty());
        assert!(ix.segments_of_net("PAD_ONLY").is_empty());
    }

    /// Loss accounting: a pad without a position and a footprint without a
    /// readable root drop their pads into `skipped_pads`, never into a
    /// zero-filled site at the origin.
    #[test]
    fn index_counts_unreadable_pads() {
        let tree = parse_sexp(
            "(kicad_pcb\n\t(version 20260206)\n\
             \t(footprint \"A\"\n\t\t(layer \"F.Cu\")\n\t\t(at 1 1)\n\
             \t\t(property \"Reference\" \"U1\")\n\
             \t\t(pad \"1\" smd rect (size 1 1) (net \"N\"))\n\
             \t\t(pad \"2\" smd rect (at 0 0) (size 1 1) (net \"N\"))\n\t)\n\
             \t(footprint \"B\"\n\t\t(layer \"F.Cu\")\n\
             \t\t(property \"Reference\" \"U2\")\n\
             \t\t(pad \"1\" smd rect (at 0 0) (size 1 1) (net \"N\"))\n\t)\n\
             )",
        )
        .unwrap();
        let ix = PcbConnectivityIndex::build(&tree);
        assert_eq!(ix.skipped_pads(), 2);
        assert_eq!(ix.pads_of_net("N").len(), 1);
        assert_eq!(ix.pads_of_net("N")[0].reference, "U1");
    }

    /// A board with the two ownership cases side by side: a top-level
    /// `Edge.Cuts` outline segment, and a footprint carrying its own
    /// `Edge.Cuts` circle plus a pad.
    const OWNERSHIP_BOARD: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(footprint \"Conn:PinSocket_1x04\"\n\
        \t\t(layer \"F.Cu\")\n\
        \t\t(uuid \"fp-j1\")\n\
        \t\t(at 140 93.375)\n\
        \t\t(property \"Reference\" \"J1\"\n\t\t\t(uuid \"prop-ref\")\n\t\t)\n\
        \t\t(fp_circle\n\t\t\t(center 0 -3.81)\n\t\t\t(end 0.5 -3.81)\n\
        \t\t\t(layer \"Edge.Cuts\")\n\t\t\t(uuid \"peg-hole\")\n\t\t)\n\
        \t\t(pad \"1\" smd rect\n\t\t\t(at -1.49 -3.81 90)\n\
        \t\t\t(layers \"F.Cu\" \"F.Mask\" \"F.Paste\")\n\t\t\t(uuid \"pad-1\")\n\t\t)\n\
        \t)\n\
        \t(gr_line\n\t\t(start 120 56.5)\n\t\t(end 160 56.5)\n\
        \t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"outline-top\")\n\t)\n\
        \t(gr_line\n\t\t(start 125 60)\n\t\t(end 135 60)\n\
        \t\t(layer \"F.SilkS\")\n\t\t(uuid \"silk-note\")\n\t)\n\
        )";

    /// The board's own outline and an unrelated board graphic are top-level
    /// children of `(kicad_pcb …)`, so both are board-owned — and the layer
    /// they are drawn on has nothing to do with it.
    #[test]
    fn top_level_items_are_board_owned() {
        let tree = parse_sexp(OWNERSHIP_BOARD).unwrap();
        let index = uuid_index(&tree);

        assert_eq!(
            index.get("outline-top"),
            Some(&UuidIndexEntry::Unique(ItemIdentity {
                item_kind: "gr_line".to_string(),
                layer: Some("Edge.Cuts".to_string()),
                number: None,
                net: None,
                owner: ItemOwner::Board,
            }))
        );
        assert_eq!(
            index.get("silk-note"),
            Some(&UuidIndexEntry::Unique(ItemIdentity {
                item_kind: "gr_line".to_string(),
                layer: Some("F.SilkS".to_string()),
                number: None,
                net: None,
                owner: ItemOwner::Board,
            }))
        );
    }

    /// The whole point of #413: an `Edge.Cuts` circle nested in J1 is
    /// indistinguishable from the board outline by layer, by node shape, and by
    /// KiCad's prose. Only its position in the tree tells them apart.
    #[test]
    fn footprint_children_name_their_footprint() {
        let tree = parse_sexp(OWNERSHIP_BOARD).unwrap();
        let index = uuid_index(&tree);

        let owner = ItemOwner::Footprint {
            reference: Some("J1".to_string()),
            uuid: Some("fp-j1".to_string()),
        };
        assert_eq!(
            index.get("peg-hole"),
            Some(&UuidIndexEntry::Unique(ItemIdentity {
                item_kind: "fp_circle".to_string(),
                layer: Some("Edge.Cuts".to_string()),
                number: None,
                net: None,
                owner: owner.clone(),
            }))
        );
        // A pad spells `(layers …)`, not `(layer …)`; naming one of its three
        // would be a guess, so the layer stays unset while ownership does not.
        assert_eq!(
            index.get("pad-1"),
            Some(&UuidIndexEntry::Unique(ItemIdentity {
                item_kind: "pad".to_string(),
                layer: None,
                number: Some("1".to_string()),
                net: None,
                owner: owner.clone(),
            }))
        );
        // Properties are footprint children too — the index is by depth, not
        // by a list of interesting node names.
        assert_eq!(
            index.get("prop-ref"),
            Some(&UuidIndexEntry::Unique(ItemIdentity {
                item_kind: "property".to_string(),
                layer: None,
                number: None,
                net: None,
                owner,
            }))
        );
    }

    /// A `(footprint …)` node is itself a top-level board item. Indexing it as
    /// footprint-owned would make it its own owner, which is not a statement
    /// about where it sits.
    #[test]
    fn the_footprint_node_itself_is_a_board_item() {
        let tree = parse_sexp(OWNERSHIP_BOARD).unwrap();
        let index = uuid_index(&tree);

        assert_eq!(
            index.get("fp-j1"),
            Some(&UuidIndexEntry::Unique(ItemIdentity {
                item_kind: "footprint".to_string(),
                layer: Some("F.Cu".to_string()),
                number: Some("J1".to_string()),
                net: None,
                owner: ItemOwner::Board,
            }))
        );
    }

    /// The wording for a finding that names its items by UUID only.
    #[test]
    fn an_item_is_described_by_what_tells_it_from_its_siblings() {
        let tree = parse_sexp(OWNERSHIP_BOARD).unwrap();
        let index = uuid_index(&tree);
        for (uuid, wording) in [
            ("outline-top", "gr_line on Edge.Cuts"),
            ("peg-hole", "fp_circle of J1 on Edge.Cuts"),
            ("pad-1", "pad 1 of J1"),
            ("fp-j1", "footprint J1 on F.Cu"),
        ] {
            let Some(UuidIndexEntry::Unique(identity)) = index.get(uuid) else {
                panic!("{uuid} is on the board");
            };
            assert_eq!(identity.describe(), wording);
        }
    }

    /// A UUID the board does not carry has no entry. Returning a board-owned
    /// default would be the exact wrong answer for the case #413 is about.
    #[test]
    fn an_unknown_uuid_has_no_entry() {
        let tree = parse_sexp(OWNERSHIP_BOARD).unwrap();
        let index = uuid_index(&tree);
        assert!(!index.contains_key("ffffffff-ffff-4fff-8fff-ffffffffffff"));
    }

    #[test]
    fn a_duplicate_uuid_is_ambiguous_regardless_of_file_order() {
        let source = OWNERSHIP_BOARD.replace("outline-top", "peg-hole");
        let tree = parse_sexp(&source).unwrap();
        let index = uuid_index(&tree);

        assert_eq!(index.get("peg-hole"), Some(&UuidIndexEntry::Ambiguous));
    }

    /// `owner` serialises as the maintainer specified in #413: a `kind`
    /// discriminant, with the footprint's reference and UUID beside it.
    #[test]
    fn owner_serialises_with_a_kind_discriminant() {
        assert_eq!(
            serde_json::to_value(ItemOwner::Board).unwrap(),
            serde_json::json!({ "kind": "board" })
        );
        assert_eq!(
            serde_json::to_value(ItemOwner::Footprint {
                reference: Some("J1".to_string()),
                uuid: Some("fp-j1".to_string()),
            })
            .unwrap(),
            serde_json::json!({ "kind": "footprint", "reference": "J1", "uuid": "fp-j1" })
        );
        assert_eq!(
            serde_json::to_value(ItemOwner::Footprint {
                reference: None,
                uuid: None,
            })
            .unwrap(),
            serde_json::json!({ "kind": "footprint" })
        );
    }

    #[test]
    fn footprints_with_hole_on_outline_distinguishes_edge_interior_exterior_and_collinear() {
        let board = "(kicad_pcb\n\
            \t(version 20260206)\n\
            \t(footprint \"edge_oval_drill\"\n\
            \t\t(layer \"F.Cu\")\n\
            \t\t(at 0.9 20 35)\n\
            \t\t(property \"Reference\" \"E1\")\n\
            \t\t(pad \"1\" thru_hole oval\n\
            \t\t\t(at 0 0 35)\n\
            \t\t\t(size 1.0 0.8)\n\
            \t\t\t(drill oval 2.2 0.6)\n\
            \t\t)\n\
            \t)\n\
            \t(footprint \"smd_offset_only_drill\"\n\
            \t\t(layer \"F.Cu\")\n\
            \t\t(at 1.0 30 0)\n\
            \t\t(property \"Reference\" \"M1\")\n\
            \t\t(pad \"1\" smd rect\n\
            \t\t\t(at 0 0)\n\
            \t\t\t(size 1.0 0.8)\n\
            \t\t\t(drill (offset -0.7 0))\n\
            \t\t)\n\
            \t)\n\
            \t(footprint \"collinear_past_corner\"\n\
            \t\t(layer \"F.Cu\")\n\
            \t\t(at 0 -10 0)\n\
            \t\t(property \"Reference\" \"C_OUT\")\n\
            \t\t(pad \"1\" thru_hole circle\n\
            \t\t\t(at 0 0)\n\
            \t\t\t(size 1.6 1.6)\n\
            \t\t\t(drill 1.0)\n\
            \t\t)\n\
            \t)\n\
            \t(footprint \"interior_only\"\n\
            \t\t(layer \"F.Cu\")\n\
            \t\t(at 10 20 0)\n\
            \t\t(property \"Reference\" \"R_IN\")\n\
            \t\t(pad \"1\" smd rect\n\
            \t\t\t(at 0 0)\n\
            \t\t\t(size 1.0 1.0)\n\
            \t\t)\n\
            \t)\n\
            \t(footprint \"malformed_drill\"\n\
            \t\t(layer \"F.Cu\")\n\
            \t\t(at 0 15 0)\n\
            \t\t(property \"Reference\" \"BAD1\")\n\
            \t\t(pad \"1\" thru_hole circle\n\
            \t\t\t(at 0 0)\n\
            \t\t\t(size 1.6 1.6)\n\
            \t\t\t(drill bogus)\n\
            \t\t)\n\
            \t)\n\
            )";
        let tree = parse_sexp(board).unwrap();
        let found = footprints_with_hole_on_outline(&tree, (0.0, 0.0, 60.0, 45.0));
        // E1's rotated (35°) copper pad spans x≈0.41..1.39 (inside), while its
        // rotated oval drill reaches x≈0.9 - (0.8*cos(35°)+0.3) ≈ -0.055 (crosses x=0).
        // M1 is an SMD pad with KiCad's offset-only `(drill (offset -0.7 0))`:
        // its copper spans x=-0.2..0.8 (crosses x=0), but it has no hole, and
        // copper alone is what a misplaced part straddling the edge looks like.
        // C_OUT lies on x=0 above y=0, R_IN is strictly inside, and BAD1 has a
        // malformed drill (skipped).
        assert_eq!(
            found,
            vec![EdgeMountedFootprint {
                reference: Some("E1".to_string()),
                at: (0.9, 20.0),
                rotation_deg: 35.0,
                layer_side: Side::Front,
                edge_holes: 1,
            }]
        );
    }
}
