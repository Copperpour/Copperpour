//! SVG parsing and flattening for `import_svg_logo`.
//!
//! Splits into two layers so the geometry math is testable without any SVG
//! library involved:
//!   - `SvgSegment`/`flatten_subpaths`/`cubic_bezier_points` — pure path-flattening
//!     math (curves → straight-line polygon points). No dependency on `usvg`'s types.
//!   - `extract_polygons` — the thin `usvg` integration that walks a parsed SVG
//!     tree and adapts its path segments into `SvgSegment`s.
//!
//! KiCAD's polygon format (`PolyLine`/`gr_poly`) only supports straight points
//! and circular arcs, not cubic Bezier curves, so any curved SVG path must be
//! flattened into a point sequence before it can become filled artwork.

use std::collections::HashMap;

#[cfg(test)]
use copperpour_tool_api::tools::geometry::BEZIER_SEGMENTS;
pub use copperpour_tool_api::tools::geometry::{Point2, cubic_bezier_points, quad_to_cubic};

/// One command from an SVG path's `d` attribute, decoupled from any specific
/// SVG parsing library's types so the flattening logic below can be unit
/// tested with hand-built segment lists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SvgSegment {
    MoveTo(Point2),
    LineTo(Point2),
    QuadTo(Point2, Point2),
    CubicTo(Point2, Point2, Point2),
    Close,
}

/// Flatten a sequence of SVG path segments into one or more closed polygon
/// outlines (point lists). A `MoveTo` starts a new subpath; a `Close` (or the
/// next `MoveTo`/end of input) ends the current one. Subpaths with fewer than
/// 2 points (degenerate — e.g. a lone `MoveTo`) are dropped.
pub fn flatten_subpaths(segments: impl IntoIterator<Item = SvgSegment>) -> Vec<Vec<Point2>> {
    let mut polygons = Vec::new();
    let mut current: Vec<Point2> = Vec::new();
    let mut last = Point2::new(0.0, 0.0);

    let close_current = |current: &mut Vec<Point2>, polygons: &mut Vec<Vec<Point2>>| {
        if current.len() > 1 {
            polygons.push(std::mem::take(current));
        } else {
            current.clear();
        }
    };

    for seg in segments {
        match seg {
            SvgSegment::MoveTo(p) => {
                close_current(&mut current, &mut polygons);
                current.push(p);
                last = p;
            }
            SvgSegment::LineTo(p) => {
                current.push(p);
                last = p;
            }
            SvgSegment::QuadTo(control, p) => {
                let (c1, c2) = quad_to_cubic(last, control, p);
                current.extend(cubic_bezier_points(last, c1, c2, p));
                last = p;
            }
            SvgSegment::CubicTo(c1, c2, p) => {
                current.extend(cubic_bezier_points(last, c1, c2, p));
                last = p;
            }
            SvgSegment::Close => {
                close_current(&mut current, &mut polygons);
            }
        }
    }
    close_current(&mut current, &mut polygons);
    polygons
}

/// Scale and translate flattened SVG-unit polygons into board millimeters.
/// Scale is uniform (aspect-ratio preserving), derived from `target_width_mm`
/// against the SVG's native width; `offset_x`/`offset_y` place the top-left
/// of the SVG's viewport on the board.
pub fn scale_and_place(
    polygons: &[Vec<Point2>],
    svg_width: f64,
    target_width_mm: f64,
    offset_x: f64,
    offset_y: f64,
) -> Vec<Vec<(f64, f64)>> {
    let scale = if svg_width > 0.0 {
        target_width_mm / svg_width
    } else {
        1.0
    };
    polygons
        .iter()
        .map(|poly| {
            poly.iter()
                .map(|p| (p.x * scale + offset_x, p.y * scale + offset_y))
                .collect()
        })
        .collect()
}

/// One SVG path: its flattened contours and the fill rule that combines them.
/// Contours of different paths never combine; each path paints on its own.
pub struct SvgPath {
    pub id: String,
    pub rule: usvg::FillRule,
    pub contours: Vec<Vec<Point2>>,
}

/// A parsed SVG, reduced to its native size and flattened paths.
pub struct SvgLogo {
    pub width: f64,
    pub height: f64,
    pub paths: Vec<SvgPath>,
}

/// Parse SVG content and flatten every path node's outline(s) into closed
/// polygons. Every `Path` node in the tree is treated as fillable artwork
/// (no stroke-only exclusion, no color/layer separation) — appropriate for a
/// single-color silkscreen/copper logo import. A path without a fill paints
/// under `nonzero`, SVG's default rule.
pub fn extract_polygons(svg_content: &str) -> anyhow::Result<SvgLogo> {
    let opt = usvg::Options::default();
    let resolvers = usvg::Resolvers::default();
    let tree = usvg::Tree::from_str(svg_content, &opt, &resolvers)
        .map_err(|e| anyhow::anyhow!("Failed to parse SVG: {e}"))?;

    let size = tree.size();
    let mut paths = Vec::new();
    collect_path_polygons(tree.root(), &mut paths);

    Ok(SvgLogo {
        width: size.width() as f64,
        height: size.height() as f64,
        paths,
    })
}

/// The outlines that paint what `path` paints under its fill rule.
///
/// Under `nonzero` with every contour winding the same way, the painted area
/// is the union of the contours, so they are returned as they are. Otherwise
/// contours nest by containment and each painted region becomes one closed
/// ring, as a KiCad `gr_poly` holds it: a hole is joined to its outline by a
/// zero-width cut, as KiCad's own graphics import fractures a polygon.
///
/// A contour that crosses itself or has touching lobes that do not form an
/// outline and an opposite-winding hole is `Err`. Outside the union case,
/// so are contours that cross, overlap or coincide. Contours on one line
/// enclose nothing and are left out.
pub fn painted_outlines(path: &SvgPath) -> Result<Vec<Vec<Point2>>, &'static str> {
    const SELF_CROSSING: &str = "has a contour that crosses itself";
    let mut rings: Vec<(&[Point2], f64)> = Vec::new();
    for contour in path
        .contours
        .iter()
        .filter(|c| !collinear(c[0], c[1..].iter().copied()))
    {
        // Off one line, only a contour that crosses or touches itself, with
        // lobes that cancel, encloses no signed area.
        let area = signed_area(contour);
        if area == 0.0 {
            return Err(SELF_CROSSING);
        }
        if has_ambiguous_touching_lobes(contour) {
            return Err("has a self-touching contour with multiple lobes at a repeated vertex");
        }
        rings.push((contour, area));
    }
    let (self_crossing, crossing) = crossings(&rings);
    if self_crossing {
        return Err(SELF_CROSSING);
    }
    let one_winding = rings.iter().all(|r| (r.1 > 0.0) == (rings[0].1 > 0.0));
    if path.rule == usvg::FillRule::NonZero && one_winding {
        return Ok(rings.iter().map(|(c, _)| c.to_vec()).collect());
    }
    const OVERLAP: &str = "has contours that cross, overlap or coincide, which only a \
                           nonzero path whose contours all wind the same way can keep";
    if crossing {
        return Err(OVERLAP);
    }

    // Largest first, so a contour's parent (the smallest contour around it)
    // is placed before it.
    rings.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let mut parent: Vec<Option<usize>> = Vec::with_capacity(rings.len());
    // The winding number just inside each contour; under evenodd, the number
    // of contours around that point.
    let mut winding: Vec<i32> = Vec::with_capacity(rings.len());
    for (i, (ring, area)) in rings.iter().enumerate() {
        let mut up = None;
        for (j, (outer, _)) in rings[..i].iter().enumerate() {
            match placed_in(outer, ring) {
                Some(true) => up = Some(j),
                Some(false) => {}
                None => return Err(OVERLAP),
            }
        }
        let step = match path.rule {
            usvg::FillRule::NonZero if *area < 0.0 => -1,
            _ => 1,
        };
        parent.push(up);
        winding.push(up.map_or(0, |j| winding[j]) + step);
    }
    let filled = |i: usize| match path.rule {
        usvg::FillRule::NonZero => winding[i] != 0,
        usvg::FillRule::EvenOdd => winding[i] % 2 == 1,
    };
    let filled_parent = |i: usize| parent[i].filter(|&j| filled(j));

    // The winding changes by one from a contour to the next one in, so paint
    // starts at a contour whose parent is unfilled (or that has none) and
    // stops at an unfilled contour, a hole of the outline where the run of
    // filled contours around it starts.
    let mut holes: Vec<Vec<&[Point2]>> = vec![Vec::new(); rings.len()];
    for (i, (ring, _)) in rings.iter().enumerate() {
        if filled(i) {
            continue;
        }
        let mut owner = i;
        while let Some(up) = filled_parent(owner) {
            owner = up;
        }
        holes[owner].push(ring);
    }
    (0..rings.len())
        .filter(|&i| filled_parent(i).is_none())
        .map(|i| fracture(rings[i], &holes[i]))
        .collect::<Option<_>>()
        .ok_or("has a hole that could not be joined to its outline")
}

/// A repeated vertex divides the contour into two closed walks. If both
/// enclose area, keep a cut-in hole but refuse other arrangements.
fn has_ambiguous_touching_lobes(ring: &[Point2]) -> bool {
    let mut seen = HashMap::new();
    for (i, &vertex) in ring.iter().enumerate() {
        // Adding zero normalizes -0.0 so both signs of zero share a key.
        let key = ((vertex.x + 0.0).to_bits(), (vertex.y + 0.0).to_bits());
        if let Some(previous) = seen.insert(key, i)
            && !collinear(vertex, ring[previous + 1..i].iter().copied())
            && !collinear(
                vertex,
                ring[i + 1..].iter().chain(&ring[..previous]).copied(),
            )
        {
            let first = &ring[previous..i];
            let second: Vec<_> = ring[i..].iter().chain(&ring[..previous]).copied().collect();
            let first_area = signed_area(first);
            let second_area = signed_area(&second);
            let (outer, inner) = if first_area.abs() > second_area.abs() {
                (first, second.as_slice())
            } else {
                (second.as_slice(), first)
            };
            if first_area * second_area >= 0.0 || placed_in(outer, inner) != Some(true) {
                return true;
            }
        }
    }
    false
}

/// Whether all points lie on one line with `a`.
fn collinear(a: Point2, mut points: impl Iterator<Item = Point2>) -> bool {
    let b = points.find(|&p| p != a).unwrap_or(a);
    points.all(|p| side(a, b, p) == 0.0)
}

/// The shoelace area, positive for one winding and negative for the other.
fn signed_area(ring: &[Point2]) -> f64 {
    edges(ring).map(|(a, b)| a.x * b.y - b.x * a.y).sum::<f64>() / 2.0
}

fn edges(ring: &[Point2]) -> impl Iterator<Item = (Point2, Point2)> + '_ {
    ring.iter()
        .copied()
        .zip(ring.iter().copied().cycle().skip(1))
}

/// Which side of the line `a`→`b` the point `p` is on; zero on the line.
fn side(a: Point2, b: Point2, p: Point2) -> f64 {
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
}

/// Whether a contour crosses itself, and whether edges of different contours
/// cross in their interiors. Tangencies and collinear edges are not crossings.
fn crossings(rings: &[(&[Point2], f64)]) -> (bool, bool) {
    let mut all: Vec<_> = rings
        .iter()
        .enumerate()
        .flat_map(|(c, (ring, _))| edges(ring).enumerate().map(move |(i, (a, b))| (a, b, c, i)))
        .collect();
    all.sort_by(|e, f| e.0.x.min(e.1.x).total_cmp(&f.0.x.min(f.1.x)));
    let (mut own, mut other) = (false, false);
    let mut active: Vec<(Point2, Point2, usize, usize)> = Vec::new();
    for (a, b, c, i) in all {
        active.retain(|(p, q, _, _)| p.x.max(q.x) >= a.x.min(b.x));
        for &(p, q, d, j) in &active {
            if side(a, b, p) * side(a, b, q) < 0.0 && side(p, q, a) * side(p, q, b) < 0.0 {
                *(if c == d { &mut own } else { &mut other }) = true;
            } else if c == d
                && (crosses_at_vertex(rings[c].0, i, b, p, q)
                    || crosses_at_vertex(rings[c].0, j, q, a, b))
            {
                own = true;
            }
        }
        active.push((a, b, c, i));
    }
    (own, other)
}

/// A vertex strictly inside another edge crosses it only if the contour
/// enters and leaves on opposite sides. The strict test excludes adjacent edges.
fn crosses_at_vertex(ring: &[Point2], i: usize, next: Point2, a: Point2, b: Point2) -> bool {
    let vertex = ring[i];
    if side(a, b, vertex) != 0.0
        || (a.x - vertex.x) * (b.x - vertex.x) + (a.y - vertex.y) * (b.y - vertex.y) >= 0.0
    {
        return false;
    }

    // Skip repeated vertices, including an explicit closing point.
    let previous = ring[..i]
        .iter()
        .rev()
        .chain(ring[i..].iter().rev())
        .copied()
        .find(|&p| p != vertex)
        .unwrap_or(vertex);
    side(a, b, previous) * side(a, b, next) < 0.0
}

/// Where `inner` lies against `outer`, given that no edges cross: `Some(true)`
/// inside, `Some(false)` outside, `None` when its vertices and edge midpoints
/// fall on both sides (the two overlap along touching edges) or none of them
/// gives an answer (they coincide).
fn placed_in(outer: &[Point2], inner: &[Point2]) -> Option<bool> {
    let (o, i) = (bounds(outer), bounds(inner));
    if i[0] > o[2] || i[2] < o[0] || i[1] > o[3] || i[3] < o[1] {
        return Some(false);
    }
    let probes =
        edges(inner).flat_map(|(a, b)| [a, Point2::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)]);
    let (mut inside, mut outside) = (false, false);
    for p in probes {
        match point_in(outer, p) {
            Some(true) => inside = true,
            Some(false) => outside = true,
            None => {}
        }
    }
    (inside != outside).then_some(inside)
}

/// `[xmin, ymin, xmax, ymax]` of `ring`.
fn bounds(ring: &[Point2]) -> [f64; 4] {
    ring.iter().fold(
        [f64::MAX, f64::MAX, f64::MIN, f64::MIN],
        |[x0, y0, x1, y1], p| [x0.min(p.x), y0.min(p.y), x1.max(p.x), y1.max(p.y)],
    )
}

/// Whether `p` is inside `ring`; `None` on its boundary.
fn point_in(ring: &[Point2], p: Point2) -> Option<bool> {
    let mut inside = false;
    for (a, b) in edges(ring) {
        if side(a, b, p) == 0.0 && (a.x - p.x) * (b.x - p.x) + (a.y - p.y) * (b.y - p.y) <= 0.0 {
            return None;
        }
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y) {
            inside = !inside;
        }
    }
    Some(inside)
}

/// `outline` as one ring with each of `holes` joined to it by a zero-width
/// cut, as KiCad fractures a polygon: from a hole's leftmost point straight
/// left to the nearest edge at that height, holes taken leftmost first so
/// that every hole a cut could pass is already part of the ring. A hole
/// inside its outline always has such an edge, at worst the outline's own;
/// `None` if rounding ever left one without, rather than drop the hole.
fn fracture((outline, area): (&[Point2], f64), holes: &[&[Point2]]) -> Option<Vec<Point2>> {
    let mut ring = outline.to_vec();
    if area < 0.0 {
        ring.reverse();
    }
    let mut holes: Vec<Vec<Point2>> = holes
        .iter()
        .map(|h| {
            let mut h = h.to_vec();
            if signed_area(&h) > 0.0 {
                h.reverse();
            }
            let leftmost = (0..h.len()).min_by(|&i, &j| h[i].x.total_cmp(&h[j].x));
            h.rotate_left(leftmost.unwrap_or(0));
            h
        })
        .collect();
    holes.sort_by(|a, b| a[0].x.total_cmp(&b[0].x));
    for hole in holes {
        let p = hole[0];
        let (k, x) = edges(&ring)
            .enumerate()
            // A horizontal edge gives NaN here, which no comparison keeps.
            .filter(|(_, (a, b))| a.y.min(b.y) <= p.y && p.y <= a.y.max(b.y))
            .map(|(k, (a, b))| (k, a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y)))
            .filter(|&(_, x)| x <= p.x)
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        let cut = Point2::new(x, p.y);
        let tail = ring.split_off(k + 1);
        ring.push(cut);
        ring.extend(hole);
        ring.extend([p, cut]);
        ring.extend(tail);
    }
    Some(ring)
}

fn collect_path_polygons(group: &usvg::Group, out: &mut Vec<SvgPath>) {
    for node in group.children() {
        match node {
            usvg::Node::Path(path) => {
                // The segments are in the path's own user space. Its absolute
                // transform adds the group transforms and the viewBox mapping,
                // giving viewport units, the units of `tree.size()`.
                let transform = path.abs_transform();
                let segments = path
                    .data()
                    .segments()
                    .map(|segment| adapt_segment(segment, transform));
                out.push(SvgPath {
                    id: path.id().to_string(),
                    rule: path.fill().map_or(usvg::FillRule::NonZero, |f| f.rule()),
                    contours: flatten_subpaths(segments),
                });
            }
            usvg::Node::Group(inner) => collect_path_polygons(inner, out),
            // Images and text are out of scope for a v1 logo import.
            usvg::Node::Image(_) | usvg::Node::Text(_) => {}
        }
    }
}

fn adapt_segment(seg: usvg::tiny_skia_path::PathSegment, transform: usvg::Transform) -> SvgSegment {
    use usvg::tiny_skia_path::PathSegment;
    let point = |mut p: usvg::tiny_skia_path::Point| {
        transform.map_point(&mut p);
        Point2::new(p.x as f64, p.y as f64)
    };
    match seg {
        PathSegment::MoveTo(p) => SvgSegment::MoveTo(point(p)),
        PathSegment::LineTo(p) => SvgSegment::LineTo(point(p)),
        PathSegment::QuadTo(c, p) => SvgSegment::QuadTo(point(c), point(p)),
        PathSegment::CubicTo(c1, c2, p) => SvgSegment::CubicTo(point(c1), point(c2), point(p)),
        PathSegment::Close => SvgSegment::Close,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_bezier_points_starts_near_control_and_ends_at_p3() {
        let p0 = Point2::new(0.0, 0.0);
        let p1 = Point2::new(0.0, 10.0);
        let p2 = Point2::new(10.0, 10.0);
        let p3 = Point2::new(10.0, 0.0);
        let pts = cubic_bezier_points(p0, p1, p2, p3);
        assert_eq!(pts.len(), BEZIER_SEGMENTS);
        let last = pts.last().unwrap();
        assert!((last.x - p3.x).abs() < 1e-9);
        assert!((last.y - p3.y).abs() < 1e-9);
    }

    #[test]
    fn quad_to_cubic_produces_control_points_between_endpoints_and_control() {
        let p0 = Point2::new(0.0, 0.0);
        let control = Point2::new(5.0, 10.0);
        let p2 = Point2::new(10.0, 0.0);
        let (c1, c2) = quad_to_cubic(p0, control, p2);
        // c1 should be 2/3 of the way from p0 to control.
        assert!((c1.x - 10.0 / 3.0).abs() < 1e-9);
        assert!((c1.y - 20.0 / 3.0).abs() < 1e-9);
        // c2 should be 2/3 of the way from p2 to control.
        assert!((c2.x - 20.0 / 3.0).abs() < 1e-9);
        assert!((c2.y - 20.0 / 3.0).abs() < 1e-9);
    }

    #[test]
    fn flatten_subpaths_single_closed_triangle() {
        let segments = vec![
            SvgSegment::MoveTo(Point2::new(0.0, 0.0)),
            SvgSegment::LineTo(Point2::new(10.0, 0.0)),
            SvgSegment::LineTo(Point2::new(5.0, 10.0)),
            SvgSegment::Close,
        ];
        let polys = flatten_subpaths(segments);
        assert_eq!(polys.len(), 1);
        assert_eq!(polys[0].len(), 3);
    }

    #[test]
    fn flatten_subpaths_two_separate_subpaths() {
        let segments = vec![
            SvgSegment::MoveTo(Point2::new(0.0, 0.0)),
            SvgSegment::LineTo(Point2::new(1.0, 0.0)),
            SvgSegment::LineTo(Point2::new(1.0, 1.0)),
            SvgSegment::Close,
            SvgSegment::MoveTo(Point2::new(5.0, 5.0)),
            SvgSegment::LineTo(Point2::new(6.0, 5.0)),
            SvgSegment::LineTo(Point2::new(6.0, 6.0)),
            SvgSegment::Close,
        ];
        let polys = flatten_subpaths(segments);
        assert_eq!(polys.len(), 2);
        assert_eq!(polys[0].len(), 3);
        assert_eq!(polys[1].len(), 3);
    }

    #[test]
    fn flatten_subpaths_drops_degenerate_lone_moveto() {
        let segments = vec![SvgSegment::MoveTo(Point2::new(0.0, 0.0)), SvgSegment::Close];
        let polys = flatten_subpaths(segments);
        assert!(polys.is_empty());
    }

    #[test]
    fn flatten_subpaths_curve_expands_into_many_points() {
        let segments = vec![
            SvgSegment::MoveTo(Point2::new(0.0, 0.0)),
            SvgSegment::CubicTo(
                Point2::new(0.0, 10.0),
                Point2::new(10.0, 10.0),
                Point2::new(10.0, 0.0),
            ),
            SvgSegment::Close,
        ];
        let polys = flatten_subpaths(segments);
        assert_eq!(polys.len(), 1);
        // 1 start point + BEZIER_SEGMENTS sampled points.
        assert_eq!(polys[0].len(), 1 + BEZIER_SEGMENTS);
    }

    #[test]
    fn scale_and_place_scales_uniformly_and_offsets() {
        let polygons = vec![vec![Point2::new(0.0, 0.0), Point2::new(100.0, 50.0)]];
        // SVG is 100 units wide; target 10mm wide => scale = 0.1.
        let placed = scale_and_place(&polygons, 100.0, 10.0, 2.0, 3.0);
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0][0], (2.0, 3.0));
        assert_eq!(placed[0][1], (12.0, 8.0));
    }

    #[test]
    fn scale_and_place_zero_width_falls_back_to_identity_scale() {
        let polygons = vec![vec![Point2::new(5.0, 5.0)]];
        let placed = scale_and_place(&polygons, 0.0, 10.0, 0.0, 0.0);
        assert_eq!(placed[0][0], (5.0, 5.0));
    }

    #[test]
    fn extract_polygons_parses_simple_rect_path() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <path d="M0 0 L100 0 L100 100 L0 100 Z" fill="black"/>
        </svg>"##;
        let logo = extract_polygons(svg).expect("should parse");
        assert_eq!(logo.width, 100.0);
        assert_eq!(logo.height, 100.0);
        assert_eq!(logo.paths[0].contours.len(), 1);
        assert_eq!(logo.paths[0].contours[0].len(), 4);
    }

    #[test]
    fn extract_polygons_handles_curved_path() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50" height="50">
            <path d="M0 0 C0 25 25 25 25 0 Z" fill="black"/>
        </svg>"##;
        let logo = extract_polygons(svg).expect("should parse");
        assert_eq!(logo.paths[0].contours.len(), 1);
        // More than 2 points proves the curve was flattened, not dropped.
        assert!(logo.paths[0].contours[0].len() > 2);
    }

    #[test]
    fn extract_polygons_applies_every_transform_once() {
        // viewBox origin (10, 20) at 2 px per unit, two nested groups and the
        // path's own transform: a user-space point (x, y) lands at (4x + 20, 4y).
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="80" viewBox="10 20 40 40">
            <g transform="translate(10 20)"><g transform="scale(2)">
                <path transform="translate(5 0)" d="M0 0 C0 10 10 10 10 0 Q5 -10 0 0 Z"/>
            </g></g>
        </svg>"##;
        let logo = extract_polygons(svg).expect("should parse");
        assert_eq!(logo.width, 80.0);
        let outline = &logo.paths[0].contours[0];
        // Start, the cubic's midpoint (5, 7.5), its end and the quadratic's
        // midpoint (5, -5).
        let expected = [
            (0, (20.0, 0.0)),
            (8, (40.0, 30.0)),
            (16, (60.0, 0.0)),
            (24, (40.0, -20.0)),
        ];
        for (index, (x, y)) in expected {
            let point = outline[index];
            assert!(
                (point.x - x).abs() < 1e-4 && (point.y - y).abs() < 1e-4,
                "point {index}: {point:?}, expected ({x}, {y})"
            );
        }
    }

    #[test]
    fn extract_polygons_rejects_invalid_svg() {
        let result = extract_polygons("not an svg at all");
        assert!(result.is_err());
    }

    #[test]
    fn extract_polygons_empty_svg_has_no_polygons() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"##;
        let logo = extract_polygons(svg).expect("should parse");
        assert!(logo.paths.is_empty());
    }

    /// Every outline `svg` paints, path by path, or the first path's refusal.
    fn painted(svg: &str) -> Result<Vec<Vec<Point2>>, &'static str> {
        let logo = extract_polygons(svg).expect("should parse");
        let mut out = Vec::new();
        for path in &logo.paths {
            out.extend(painted_outlines(path)?);
        }
        Ok(out)
    }

    /// Each outline's enclosed area, by the shoelace formula.
    fn areas(outlines: &[Vec<Point2>]) -> Vec<f64> {
        outlines
            .iter()
            .map(|ring| {
                let n = ring.len();
                (0..n)
                    .map(|i| ring[i].x * ring[(i + 1) % n].y - ring[(i + 1) % n].x * ring[i].y)
                    .sum::<f64>()
                    .abs()
                    / 2.0
            })
            .collect()
    }

    fn svg(paths: &str) -> String {
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="300" height="300" viewBox="0 0 300 300">{paths}</svg>"#
        )
    }

    /// #148: a 100 x 100 square with a 50 x 50 opening paints 7500, not
    /// 10000, whichever way the outline winds and also when each contour
    /// draws its closing point explicitly, and when a line that encloses
    /// nothing runs across it. A diamond whose corners touch
    /// the square's edges is still inside it, so it is a hole as well, and so
    /// is a square in a stepped ring whose corners line up with its steps.
    #[test]
    fn an_evenodd_hole_stays_open() {
        let keyhole = "M0 0H100V100H0V50H25V75H75V25H25V50H0Z";
        for (d, area) in [
            ("M0 0H100V100H0Z M25 25H75V75H25Z", 7500.0),
            ("M0 0V100H100V0Z M25 25H75V75H25Z", 7500.0),
            ("M0 0H100V100H0V0Z M25 25H75V75H25V25Z", 7500.0),
            ("M0 0H100V100H0Z M50 0L100 50L50 100L0 50Z", 5000.0),
            ("M0 0H100V100H0Z M25 25H75V75H25Z M0 50H100Z", 7500.0),
            (keyhole, 7500.0),
            // Start the same outline on the hole so the outer walk comes first.
            ("M25 75H75V25H25V50H0V0H100V100H0V50H25V75Z", 7500.0),
            // A retraced spur touches the opposite edge without crossing it.
            ("M0 0H100V100H50V0V100H0Z M10 10H20V20H10Z", 9900.0),
            // A vertex on an edge's extension is not a contact.
            ("M0 0H20H40V100H20V80H0Z M10 10H20V20H10Z", 3500.0),
            // A vertex near the edge is not a contact either.
            ("M60 100V120H100V60H75L50 0H20V40H60Z", 4150.0),
            (
                "M30 0H70V10H80V20H90V30H100V70H90V80H80V90H70V100H30V90H20V80H10V70H0V30H10V20H20V10H30Z \
                 M30 30V70H70V30Z",
                10000.0 - 4.0 * 600.0 - 1600.0,
            ),
        ] {
            let outlines = painted(&svg(&format!(r#"<path fill-rule="evenodd" d="{d}"/>"#)));
            assert_eq!(areas(&outlines.unwrap()), [area], "{d}");
        }
        let outlines = painted(&svg(&format!(r#"<path d="{keyhole}"/>"#))).unwrap();
        assert_eq!(areas(&outlines), [7500.0], "{keyhole}");
    }

    /// A glyph's counter: an "O" drawn as two circles of opposite winding
    /// under the default nonzero rule paints a ring, pi * (50^2 - 25^2).
    #[test]
    fn a_glyph_counter_stays_open() {
        let outlines = painted(&svg(
            r#"<path d="M0 50A50 50 0 0 1 100 50A50 50 0 0 1 0 50Z M25 50A25 25 0 0 0 75 50A25 25 0 0 0 25 50Z"/>"#,
        ))
        .unwrap();
        let area = areas(&outlines);
        assert_eq!(area.len(), 1, "{area:?}");
        let ring = std::f64::consts::PI * (50.0 * 50.0 - 25.0 * 25.0);
        assert!(
            (area[0] - ring).abs() < ring * 0.01,
            "{area:?}, expected {ring}"
        );
    }

    /// Under nonzero an inner contour is a hole only where the winding comes
    /// back to zero: in + + - -, the innermost square is a hole of the
    /// outermost. A square beside the outline sharing part of its edge is
    /// neither inside it nor a hole.
    #[test]
    fn nonzero_contours_follow_their_winding() {
        let nested = painted(&svg(
            r#"<path d="M0 0H100V100H0Z M10 10H90V90H10Z M20 20V80H80V20Z M30 30V70H70V30Z"/>"#,
        ))
        .unwrap();
        assert_eq!(areas(&nested), [10000.0 - 1600.0]);
        let beside = painted(&svg(
            r#"<path d="M100 0H200V100H100Z M120 20V80H180V20Z M50 20H100V60H50Z"/>"#,
        ))
        .unwrap();
        assert_eq!(areas(&beside), [10000.0 - 3600.0, 2000.0]);
    }

    /// A contour inside a hole paints again: an island, under either rule.
    #[test]
    fn an_island_inside_a_hole_is_painted() {
        for path in [
            r#"<path fill-rule="evenodd" d="M0 0H100V100H0Z M20 20H80V80H20Z M40 40H60V60H40Z"/>"#,
            r#"<path d="M0 0H100V100H0Z M20 20V80H80V20Z M40 40H60V60H40Z"/>"#,
        ] {
            let outlines = painted(&svg(path)).unwrap();
            assert_eq!(areas(&outlines), [10000.0 - 3600.0, 400.0], "{path}");
        }
    }

    /// A hole's cut runs straight left from its leftmost point to the nearest
    /// edge at that height. Holes are cut in leftmost first, so the
    /// triangle's cut ends on the tall hole's edge at (40, 50) instead of
    /// running through it; between two short holes it reaches the outline at
    /// (0, 50).
    #[test]
    fn holes_are_cut_straight_left_to_the_nearest_edge() {
        for (left, area, cut) in [
            ("M20 20H40V80H20Z", 1200.0, (40.0, 50.0)),
            ("M20 20H40V45H20Z M20 55H40V80H20Z", 1000.0, (0.0, 50.0)),
        ] {
            let outlines = painted(&svg(&format!(
                r#"<path fill-rule="evenodd" d="M0 0H100V100H0Z {left} M60 50L80 40V60Z"/>"#
            )))
            .unwrap();
            assert_eq!(areas(&outlines), [10000.0 - area - 200.0], "{left}");
            assert!(
                outlines[0].contains(&Point2::new(cut.0, cut.1)),
                "{left}: {:?}",
                outlines[0]
            );
        }
    }

    /// Separate paths never cut into each other: a square drawn by its own
    /// path over another path's ink stays ink.
    #[test]
    fn separate_paths_do_not_cut_into_each_other() {
        let outlines = painted(&svg(
            r#"<path fill-rule="evenodd" d="M0 0H100V100H0Z M40 40H60V60H40Z"/><path fill-rule="evenodd" d="M10 10H30V30H10Z"/>"#,
        ))
        .unwrap();
        assert_eq!(areas(&outlines), [10000.0 - 400.0, 400.0]);
    }

    /// Contours that cross, or overlap along touching edges, paint their
    /// union only under nonzero with one winding; otherwise the overlap may
    /// be a hole, so the path is refused. Even-odd triangles that come near
    /// each other without crossing are kept.
    #[test]
    fn overlapping_contours_are_refused_unless_a_nonzero_union() {
        let union = painted(&svg(r#"<path d="M0 0H60V60H0Z M40 40H100V100H40Z"/>"#)).unwrap();
        assert_eq!(areas(&union), [3600.0, 3600.0]);
        let near = painted(&svg(
            r#"<path fill-rule="evenodd" d="M0 50H100L50 100Z M90 0L130 100L150 0Z"/>"#,
        ))
        .unwrap();
        assert_eq!(areas(&near), [3000.0, 2500.0]);
        for path in [
            r#"<path fill-rule="evenodd" d="M0 0H60V60H0Z M40 40H100V100H40Z"/>"#,
            r#"<path d="M0 0H60V60H0Z M40 40V100H100V40Z"/>"#,
            r#"<path fill-rule="evenodd" d="M0 0H60V40H0Z M40 0H100V40H40Z"/>"#,
            r#"<path fill-rule="evenodd" d="M0 80H100V90H0Z M10 0H20V100H10Z"/>"#,
        ] {
            let refused = painted(&svg(path)).expect_err(path);
            assert!(refused.contains("cross, overlap or coincide"), "{refused}");
        }
    }

    /// A contour that crosses itself (here a bow tie) has no single winding,
    /// so it is refused under either rule, even at an explicit vertex.
    #[test]
    fn a_self_crossing_contour_is_refused() {
        for path in [
            r#"<path fill-rule="evenodd" d="M0 0H100V100H0Z M25 25L75 75H25L75 25Z"/>"#,
            r#"<path d="M0 0H100L25 100H75Z"/>"#,
            r#"<path d="M0 0L50 50L100 100L0 100L100 0Z"/>"#,
            r#"<path d="M0 0L50 50L100 100L0 100L50 50L100 0Z"/>"#,
            r#"<path d="M0 0L50 50L150 150L-50 150L100 0Z"/>"#,
            r#"<path fill-rule="evenodd" d="M0 0L50 50L150 150L-50 150L100 0Z"/>"#,
            // Reflect the crossing so the sweep sees the vertex's edge first.
            r#"<path d="M100 0L50 50L-50 150L150 150L0 0Z"/>"#,
        ] {
            let refused = painted(&svg(path)).expect_err(path);
            assert!(refused.contains("crosses itself"), "{refused}");
        }
    }

    #[test]
    fn a_point_touching_contour_with_mixed_winding_is_refused() {
        // The lobes wind oppositely. The triangle cancels the smaller lobe's
        // winding, but would become solid if we used the contour's net area.
        let path = r#"<path d="M50 50L0 50L0 0L50 50L80 80L80 50Z M65 55H75V65Z"/>"#;
        assert_eq!(
            painted(&svg(path)),
            Err("has a self-touching contour with multiple lobes at a repeated vertex"),
        );
    }

    #[test]
    fn a_cut_in_loop_with_the_same_winding_is_refused() {
        let path = r#"<path d="M0 0H100V100H0V50H25V25H75V75H25V50H0Z"/>"#;
        assert_eq!(
            painted(&svg(path)),
            Err("has a self-touching contour with multiple lobes at a repeated vertex"),
        );
    }
}
