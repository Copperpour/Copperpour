//! Canonical KiCAD pin coordinate transforms.
//!
//! This is THE single authoritative implementation. All toolset code must
//! call these functions.
//!
//! # KiCAD Coordinate System Rules (verified against eeschema via
//! `kicad-cli sch export netlist` — see the ground-truth tests below)
//!
//! 1. Symbol pin coordinates are in **Y-up** library space.
//! 2. Schematic placement uses **Y-down** screen space.
//!    → Negate pin_y before any transform.
//!
//! 3. Rotation is **screen-CCW** in Y-down space — eeschema's TRANSFORM
//!    matrix for rotation 90° is (0, 1, -1, 0), i.e. (x, y) → (y, -x):
//!    rot_x =  x * cos(θ) + y * sin(θ)
//!    rot_y = -x * sin(θ) + y * cos(θ)
//!
//! 4. Mirror is applied **AFTER** rotation (it reflects the already-placed
//!    symbol). Axis semantics match eeschema's `symbol.h`:
//!    → `(mirror x)` = SYM_MIRROR_X = TRANSFORM(1, 0, 0, -1) → negates screen-Y
//!    → `(mirror y)` = SYM_MIRROR_Y = TRANSFORM(-1, 0, 0, 1) → negates screen-X
//!    Applying mirror before rotation only agrees at 0°/180°; at 90°/270° it
//!    swaps the pins (the predecessor project shipped that bug — see
//!    KiCAD-MCP-Server test_pin_world_xy_eeschema_truth.py).
//!
//! 5. Final position = component origin + transformed offset.

use std::f64::consts::PI;

/// KiCad's nominal 50 mil schematic pin grid.
pub const SCHEMATIC_PIN_GRID_MM: f64 = 1.27;

/// Compare with the nominal pin grid, allowing 1e-6 mm of floating-point noise.
pub fn is_on_schematic_pin_grid(coord_mm: f64) -> bool {
    if !coord_mm.is_finite() {
        return false;
    }
    let snapped = (coord_mm / SCHEMATIC_PIN_GRID_MM).round() * SCHEMATIC_PIN_GRID_MM;
    (coord_mm - snapped).abs() <= 1e-6
}

/// Parameters for a pin coordinate transform.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinTransform {
    /// Component origin in schematic space (mm).
    pub comp_x: f64,
    pub comp_y: f64,
    /// Component rotation in degrees (KiCAD convention).
    pub rotation_deg: f64,
    /// Mirror flags from the symbol instance.
    pub mirror_x: bool,
    pub mirror_y: bool,
}

/// Transform a pin from symbol-local Y-up space to schematic Y-down space.
///
/// # Arguments
/// * `pin_x`, `pin_y` — pin offset in local symbol coords (Y-up).
/// * `t`              — component placement transform.
///
/// # Returns
/// `(schematic_x, schematic_y)` in millimetres, rounded to the six decimals
/// KiCad writes (see [`round6`]).
///
/// # Examples
/// ```
/// use copperpour_sexp::geometry::{transform_pin, PinTransform};
///
/// let t = PinTransform { comp_x: 10.0, comp_y: 5.0, rotation_deg: 0.0,
///                        mirror_x: false, mirror_y: false };
/// let (x, y) = transform_pin(2.54, 0.0, t);
/// assert!((x - 12.54).abs() < 1e-9);
/// assert!((y - 5.0).abs() < 1e-9);
/// ```
pub fn transform_pin(pin_x: f64, pin_y: f64, t: PinTransform) -> (f64, f64) {
    // Step 1: Convert from Y-up (library) to Y-down (screen).
    let lx = pin_x;
    let ly = -pin_y;

    // Step 2: Rotate, screen-CCW in Y-down space. eeschema's TRANSFORM for
    // 90° is (0, 1, -1, 0): (x, y) → (y, -x).
    let theta = t.rotation_deg * PI / 180.0;
    let cos_t = theta.cos();
    let sin_t = theta.sin();
    let mut rx = lx * cos_t + ly * sin_t;
    let mut ry = -lx * sin_t + ly * cos_t;

    // Step 3: Mirror AFTER rotation — reflects the placed symbol.
    // `(mirror x)` negates screen-Y; `(mirror y)` negates screen-X.
    if t.mirror_x {
        ry = -ry;
    }
    if t.mirror_y {
        rx = -rx;
    }

    // Step 4: Translate to component origin. Rounded, because 50.8 + 3.81
    // is `54.60999999999999` in `f64` and callers copy it into the next call
    // (#747).
    (round6(t.comp_x + rx), round6(t.comp_y + ry))
}

/// Map a library-space (Y-up) direction through a placement, returning the
/// on-screen angle in degrees, snapped to 0/90/180/270.
///
/// A direction needs the same rotation and mirror as a point but no
/// translation, so this pushes a unit vector through [`transform_pin`] with
/// the origin zeroed. Deriving the angle arithmetically (`angle +
/// t.rotation_deg`) would silently drop the mirror.
///
/// # Examples
/// ```
/// use copperpour_sexp::geometry::{transform_direction, PinTransform};
///
/// // East in library space stays east when the symbol is unrotated…
/// let t = PinTransform { comp_x: 50.0, comp_y: 50.0, rotation_deg: 0.0,
///                        mirror_x: false, mirror_y: false };
/// assert_eq!(transform_direction(0.0, t), 0.0);
/// // …and flips to west when the symbol is mirrored about Y.
/// assert_eq!(transform_direction(0.0, PinTransform { mirror_y: true, ..t }), 180.0);
/// ```
pub fn transform_direction(angle_deg: f64, t: PinTransform) -> f64 {
    let rad = angle_deg * PI / 180.0;
    let origin = PinTransform {
        comp_x: 0.0,
        comp_y: 0.0,
        ..t
    };
    let (dx, dy) = transform_pin(rad.cos(), rad.sin(), origin);
    // Back to a Y-up angle: transform_pin returns screen coords, where Y grows
    // downward, but KiCad's `(at x y ANGLE)` counts counter-clockwise as drawn.
    let deg = (-dy).atan2(dx).to_degrees().rem_euclid(360.0);
    ((deg / 90.0).round() * 90.0).rem_euclid(360.0)
}

/// Transform a **pad** from footprint-local space to board space.
///
/// This is the PCB counterpart of [`transform_pin`]. Unlike symbol pins,
/// `.kicad_pcb` pad coordinates are already in **Y-down** board orientation,
/// so there is no Y-up→Y-down flip — but the rotation sense is the same
/// screen-CCW-in-Y-down convention KiCAD uses everywhere:
///
/// ```text
/// board_x = fp_x + lx * cos(θ) + ly * sin(θ)
/// board_y = fp_y - lx * sin(θ) + ly * cos(θ)
/// ```
///
/// Note the sign pattern: this is **not** the textbook rotation matrix.
/// The textbook form (`-ly*sin`, `+lx*sin`) agrees with KiCAD at 0° and 180°
/// but reflects the footprint end-for-end about its origin at ±90°, which
/// silently reports e.g. a connector's pin 1 at the wrong end.
///
/// `rotation_deg` is the footprint's `(at x y rot)` angle in degrees.
///
/// # Examples
/// ```
/// use copperpour_sexp::geometry::transform_pad;
///
/// // Footprint at (0, 0) rotated -90°, pad at local (10, 0).
/// let (x, y) = transform_pad(10.0, 0.0, 0.0, 0.0, -90.0);
/// assert!((x - 0.0).abs() < 1e-9);
/// assert!((y - 10.0).abs() < 1e-9);
/// ```
pub fn transform_pad(
    local_x: f64,
    local_y: f64,
    fp_x: f64,
    fp_y: f64,
    rotation_deg: f64,
) -> (f64, f64) {
    rotate_about(local_x, local_y, fp_x, fp_y, rotation_deg)
}

/// Rotate the offset `(dx, dy)` about `(origin_x, origin_y)` by
/// `rotation_deg`, screen-CCW in KiCAD's Y-down space, and return the absolute
/// point.
///
/// This is the bare rotation step shared by [`transform_pad`] and by
/// `.kicad_sch` field text, whose `(at …)` is an absolute coordinate that has
/// to turn with the body it labels. Both live on the *same* sign pattern —
/// `+lx*sin` on the Y term, not the textbook `-lx*sin` — which is why they
/// share one implementation rather than two that can drift:
/// `pad_transform_rejects_textbook_rotation` guards it for both.
///
/// Unlike [`transform_pin`] this applies no Y-up→Y-down flip and no mirror.
/// Callers holding an already-placed, already-mirrored coordinate want exactly
/// this — a reflection reverses the sense of a rotation conjugated by it, so
/// they negate `rotation_deg` instead of reflecting twice.
///
/// # Examples
/// ```
/// use copperpour_sexp::geometry::rotate_about;
///
/// // 2.54mm above an origin, turned a quarter turn, lands to its left.
/// let (x, y) = rotate_about(0.0, -2.54, 101.6, 50.8, 90.0);
/// assert!((x - 99.06).abs() < 1e-9);
/// assert!((y - 50.8).abs() < 1e-9);
/// ```
pub fn rotate_about(
    dx: f64,
    dy: f64,
    origin_x: f64,
    origin_y: f64,
    rotation_deg: f64,
) -> (f64, f64) {
    let theta = (rotation_deg % 360.0).to_radians();
    let cos_t = theta.cos();
    let sin_t = theta.sin();
    (
        origin_x + dx * cos_t + dy * sin_t,
        origin_y - dx * sin_t + dy * cos_t,
    )
}

/// Axis-aligned bounding box of a circular arc given in KiCAD's three-point
/// form: `(start …) (mid …) (end …)`, where `mid` is any point on the arc
/// strictly between the endpoints.
///
/// The endpoints alone are **not** the bbox: an arc bulges past them wherever
/// it crosses an axis direction of its own circle. This derives the center and
/// radius from the three points, then adds each of the four axis-extreme
/// points (center ± r along x/y) that actually lies on the swept portion —
/// the sweep being the one that passes through `mid`, so both windings are
/// handled without any orientation convention. This is direction-agnostic and
/// therefore identical in Y-up and Y-down coordinates.
///
/// Collinear (or coincident) input has no finite circle; the bbox of the
/// three points themselves is returned, which is exact for the degenerate
/// straight "arc" KiCAD would render.
///
/// Returns `(min_x, min_y, max_x, max_y)`.
///
/// # Examples
/// ```
/// use copperpour_sexp::geometry::arc_bbox;
///
/// // Semicircle of radius 2 about the origin, bulging through (0, 2):
/// // the top extreme lies on the arc, the bottom one does not.
/// let (x0, y0, x1, y1) = arc_bbox((2.0, 0.0), (0.0, 2.0), (-2.0, 0.0));
/// assert!((x0 - -2.0).abs() < 1e-9 && (y0 - 0.0).abs() < 1e-9);
/// assert!((x1 - 2.0).abs() < 1e-9 && (y1 - 2.0).abs() < 1e-9);
/// ```
pub fn arc_bbox(start: (f64, f64), mid: (f64, f64), end: (f64, f64)) -> (f64, f64, f64, f64) {
    let (x1, y1) = start;
    let (x2, y2) = mid;
    let (x3, y3) = end;

    let three_point_hull = || {
        (
            x1.min(x2).min(x3),
            y1.min(y2).min(y3),
            x1.max(x2).max(x3),
            y1.max(y2).max(y3),
        )
    };

    // Circumcenter. `d` is 4× the signed triangle area, so comparing it
    // against the squared span makes the collinearity test scale-invariant:
    // a hair-thin arc across a whole board and a tiny fillet both degrade to
    // the point hull only when the circle genuinely cannot be recovered.
    let d = 2.0 * (x1 * (y2 - y3) + x2 * (y3 - y1) + x3 * (y1 - y2));
    let span = (x1 - x3)
        .hypot(y1 - y3)
        .max((x1 - x2).hypot(y1 - y2))
        .max((x2 - x3).hypot(y2 - y3));
    if !d.is_finite() || d.abs() < 1e-9 * span * span.max(1.0) {
        return three_point_hull();
    }

    let q1 = x1 * x1 + y1 * y1;
    let q2 = x2 * x2 + y2 * y2;
    let q3 = x3 * x3 + y3 * y3;
    let ux = (q1 * (y2 - y3) + q2 * (y3 - y1) + q3 * (y1 - y2)) / d;
    let uy = (q1 * (x3 - x2) + q2 * (x1 - x3) + q3 * (x2 - x1)) / d;
    let r = (x1 - ux).hypot(y1 - uy);

    let tau = 2.0 * PI;
    let a_s = (y1 - uy).atan2(x1 - ux);
    let a_m = (y2 - uy).atan2(x2 - ux);
    let a_e = (y3 - uy).atan2(x3 - ux);

    // Walk CCW from start: if mid comes before end, the arc is the CCW sweep;
    // otherwise it is the complement. An axis extreme belongs to the bbox only
    // when its angle lies inside that sweep.
    let d_e = (a_e - a_s).rem_euclid(tau);
    let d_m = (a_m - a_s).rem_euclid(tau);
    let ccw = d_m <= d_e;
    let on_arc = |t: f64| {
        let dt = (t - a_s).rem_euclid(tau);
        if ccw { dt <= d_e } else { dt >= d_e }
    };

    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (x1.min(x3), y1.min(y3), x1.max(x3), y1.max(y3));
    let extremes = [
        (0.0, ux + r, uy),
        (PI / 2.0, ux, uy + r),
        (PI, ux - r, uy),
        (3.0 * PI / 2.0, ux, uy - r),
    ];
    for (t, px, py) in extremes {
        if on_arc(t) {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
    }
    (min_x, min_y, max_x, max_y)
}

/// Round to the six decimals KiCAD writes, so arithmetic noise never reaches
/// the file. `+ 0.0` turns `-0` into the `0` KiCAD writes.
pub fn round6(v: f64) -> f64 {
    (v * 1_000_000.0).round() / 1_000_000.0 + 0.0
}

/// Snap a coordinate to KiCAD's schematic grid (default 1.27 mm = 50 mil).
///
/// Rounded, because 132 × 1.27 is `167.64000000000001` in `f64` (#744).
pub fn snap_to_grid(value: f64, grid: f64) -> f64 {
    round6((value / grid).round() * grid)
}

/// Snap a point to the schematic grid.
pub fn snap_point(x: f64, y: f64, grid: f64) -> (f64, f64) {
    (snap_to_grid(x, grid), snap_to_grid(y, grid))
}

/// Check whether two points are coincident within a tolerance.
pub fn points_coincident(x1: f64, y1: f64, x2: f64, y2: f64, tol: f64) -> bool {
    (x1 - x2).abs() <= tol && (y1 - y2).abs() <= tol
}

/// Check whether point (px, py) lies on line segment (x1,y1)→(x2,y2)
/// within a tolerance. Used for T-junction detection.
pub fn point_on_segment(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64, tol: f64) -> bool {
    // Segment must be axis-aligned (KiCAD wires are always H or V)
    if (x1 - x2).abs() < tol {
        // Vertical segment
        (px - x1).abs() <= tol && py >= y1.min(y2) - tol && py <= y1.max(y2) + tol
    } else if (y1 - y2).abs() < tol {
        // Horizontal segment
        (py - y1).abs() <= tol && px >= x1.min(x2) - tol && px <= x1.max(x2) + tol
    } else {
        false // Diagonal — should never occur for KiCAD wires
    }
}

pub fn point_segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0.0 {
        return (p.0 - a.0).hypot(p.1 - a.1);
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length_squared).clamp(0.0, 1.0);
    (p.0 - (a.0 + t * dx)).hypot(p.1 - (a.1 + t * dy))
}

/// The distance between two segments in their input units: zero when they
/// cross, else the nearest an end of one comes to the other.
pub fn segment_distance(p1: (f64, f64), p2: (f64, f64), q1: (f64, f64), q2: (f64, f64)) -> f64 {
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let (d1, d2) = (cross(q1, q2, p1), cross(q1, q2, p2));
    let (d3, d4) = (cross(p1, p2, q1), cross(p1, p2, q2));
    if d1 * d2 < 0.0 && d3 * d4 < 0.0 {
        return 0.0;
    }
    point_segment_distance(p1, q1, q2)
        .min(point_segment_distance(p2, q1, q2))
        .min(point_segment_distance(q1, p1, p2))
        .min(point_segment_distance(q2, p1, p2))
}

/// A 2D line segment in millimetres.
pub type Segment2 = ((f64, f64), (f64, f64));

/// Chain unordered 2D line segments into closed polygon vertex loops (each
/// with at least three vertices). Returns `None` if any non-degenerate segment
/// does not close into a loop within `eps`.
pub fn chain_segments_into_polygons(
    segments: &[Segment2],
    eps: f64,
) -> Option<Vec<Vec<(f64, f64)>>> {
    let dist = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1);
    let active: Vec<Segment2> = segments
        .iter()
        .copied()
        .filter(|&(a, b)| dist(a, b) > eps)
        .collect();
    if active.is_empty() {
        return Some(Vec::new());
    }
    let mut used = vec![false; active.len()];
    let mut loops = Vec::new();
    while let Some(start_idx) = used.iter().position(|&u| !u) {
        used[start_idx] = true;
        let (start, mut current) = active[start_idx];
        let mut ring = vec![start, current];
        while dist(current, start) > eps {
            let next = active.iter().enumerate().find(|&(i, &(a, b))| {
                !used[i] && (dist(current, a) <= eps || dist(current, b) <= eps)
            });
            let (idx, &(a, b)) = next?;
            used[idx] = true;
            current = if dist(current, a) <= eps { b } else { a };
            if dist(current, start) > eps {
                ring.push(current);
            }
        }
        if ring.len() < 3 {
            return None;
        }
        loops.push(ring);
    }
    Some(loops)
}

/// Whether two simple closed 2D polygons have overlapping interiors.
///
/// Touching along a shared edge or at a shared vertex returns `false`.
pub fn polygons_interiors_intersect(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
    const BOUNDARY_EPS: f64 = 1e-6;
    const CROSS_EPS: f64 = 1e-9;
    const SPLIT_EPS: f64 = 1e-7;

    if a.len() < 3 || b.len() < 3 {
        return false;
    }
    let cross = |o: (f64, f64), p: (f64, f64), q: (f64, f64)| {
        (p.0 - o.0) * (q.1 - o.1) - (p.1 - o.1) * (q.0 - o.0)
    };
    fn edges(poly: &[(f64, f64)]) -> impl Iterator<Item = ((f64, f64), (f64, f64))> + '_ {
        (0..poly.len()).map(move |i| (poly[i], poly[(i + 1) % poly.len()]))
    }
    let signed_area_sign = |poly: &[(f64, f64)]| -> f64 {
        let twice: f64 = edges(poly).map(|(p, q)| p.0 * q.1 - q.0 * p.1).sum();
        if twice > CROSS_EPS {
            1.0
        } else if twice < -CROSS_EPS {
            -1.0
        } else {
            0.0
        }
    };
    let sign_a = signed_area_sign(a);
    let sign_b = signed_area_sign(b);
    if sign_a == 0.0 || sign_b == 0.0 {
        return false;
    }
    let inward_normal = |e: ((f64, f64), (f64, f64)), sign: f64| -> (f64, f64) {
        let dx = e.1.0 - e.0.0;
        let dy = e.1.1 - e.0.1;
        if sign > 0.0 { (-dy, dx) } else { (dy, -dx) }
    };
    let strictly_inside = |p: (f64, f64), poly: &[(f64, f64)]| {
        if edges(poly).any(|(s1, s2)| point_segment_distance(p, s1, s2) <= BOUNDARY_EPS) {
            return false;
        }
        let mut inside = false;
        for (v1, v2) in edges(poly) {
            if ((v1.1 > p.1) != (v2.1 > p.1))
                && (p.0 < (v2.0 - v1.0) * (p.1 - v1.1) / (v2.1 - v1.1) + v1.0)
            {
                inside = !inside;
            }
        }
        inside
    };
    let properly_cross = |a1, a2, b1, b2| {
        let o1 = cross(a1, a2, b1);
        let o2 = cross(a1, a2, b2);
        let o3 = cross(b1, b2, a1);
        let o4 = cross(b1, b2, a2);
        ((o1 > CROSS_EPS && o2 < -CROSS_EPS) || (o1 < -CROSS_EPS && o2 > CROSS_EPS))
            && ((o3 > CROSS_EPS && o4 < -CROSS_EPS) || (o3 < -CROSS_EPS && o4 > CROSS_EPS))
    };

    // 1. Proper edge crossing guarantees interior overlap.
    for (a1, a2) in edges(a) {
        for (b1, b2) in edges(b) {
            if properly_cross(a1, a2, b1, b2) {
                return true;
            }
        }
    }
    // 2. Complete containment without boundary contact.
    if a.iter().any(|&p| strictly_inside(p, b)) || b.iter().any(|&p| strictly_inside(p, a)) {
        return true;
    }
    // 3. Split each edge of `src` at every point where it meets an edge of
    //    `dst`, then inspect the midpoint of every resulting sub-segment:
    //    - if strictly inside `dst`, interiors overlap;
    //    - if coincident with an edge of `dst`, interiors overlap iff both
    //      polygons lie on the same side of the shared sub-segment.
    let edge_pieces_overlap =
        |src: &[(f64, f64)], src_sign: f64, dst: &[(f64, f64)], dst_sign: f64| -> bool {
            let mut splits = Vec::new();
            for (s1, s2) in edges(src) {
                let dx = s2.0 - s1.0;
                let dy = s2.1 - s1.1;
                let len_sq = dx * dx + dy * dy;
                if len_sq <= CROSS_EPS * CROSS_EPS {
                    continue;
                }
                splits.clear();
                splits.push(0.0_f64);
                splits.push(1.0_f64);
                for (d1, d2) in edges(dst) {
                    // Project endpoints of `d` that lie on `s`.
                    for &pt in &[d1, d2] {
                        if point_segment_distance(pt, s1, s2) <= BOUNDARY_EPS {
                            let t = ((pt.0 - s1.0) * dx + (pt.1 - s1.1) * dy) / len_sq;
                            splits.push(t.clamp(0.0, 1.0));
                        }
                    }
                    // Non-parallel touch point (e.g. a T-junction of `s` hitting `d`).
                    let denom = dx * (d2.1 - d1.1) - dy * (d2.0 - d1.0);
                    if denom.abs() > CROSS_EPS {
                        let rx = d1.0 - s1.0;
                        let ry = d1.1 - s1.1;
                        let t = (rx * (d2.1 - d1.1) - ry * (d2.0 - d1.0)) / denom;
                        let u = (rx * dy - ry * dx) / denom;
                        if (-SPLIT_EPS..=1.0 + SPLIT_EPS).contains(&t)
                            && (-SPLIT_EPS..=1.0 + SPLIT_EPS).contains(&u)
                        {
                            splits.push(t.clamp(0.0, 1.0));
                        }
                    }
                }
                splits.sort_by(f64::total_cmp);
                let n_src = inward_normal((s1, s2), src_sign);
                for win in splits.windows(2) {
                    if win[1] - win[0] <= SPLIT_EPS {
                        continue;
                    }
                    let tm = 0.5 * (win[0] + win[1]);
                    let mid = (s1.0 + tm * dx, s1.1 + tm * dy);
                    if strictly_inside(mid, dst) {
                        return true;
                    }
                    for (d1, d2) in edges(dst) {
                        if point_segment_distance(mid, d1, d2) <= BOUNDARY_EPS {
                            let n_dst = inward_normal((d1, d2), dst_sign);
                            if n_src.0 * n_dst.0 + n_src.1 * n_dst.1 > CROSS_EPS {
                                return true;
                            }
                        }
                    }
                }
            }
            false
        };

    edge_pieces_overlap(a, sign_a, b, sign_b) || edge_pieces_overlap(b, sign_b, a, sign_a)
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn t(comp_x: f64, comp_y: f64, rot: f64, mx: bool, my: bool) -> PinTransform {
        PinTransform {
            comp_x,
            comp_y,
            rotation_deg: rot,
            mirror_x: mx,
            mirror_y: my,
        }
    }

    fn assert_pin(pin: (f64, f64), tr: PinTransform, expected: (f64, f64), label: &str) {
        let (x, y) = transform_pin(pin.0, pin.1, tr);
        assert!(
            (x - expected.0).abs() < 1e-6 && (y - expected.1).abs() < 1e-6,
            "{}: got ({}, {}), eeschema ground truth ({}, {})",
            label,
            x,
            y,
            expected.0,
            expected.1
        );
    }

    /// Ground truth: Device:R pin 1 sits at library (0, +3.81), symbol placed
    /// at (100, 100). Expected world positions verified against eeschema via
    /// `kicad-cli sch export netlist` in the predecessor project's
    /// test_pin_world_xy_eeschema_truth.py (label-to-pin netlist binding).
    #[test]
    fn eeschema_ground_truth_rotations() {
        let pin = (0.0, 3.81);
        // rot 0: internal (0, -3.81) → world (100, 96.19)
        assert_pin(
            pin,
            t(100.0, 100.0, 0.0, false, false),
            (100.0, 96.19),
            "rot0",
        );
        // rot 90: TRANSFORM(0,1,-1,0): (x,y)→(y,-x): (0,-3.81)→(-3.81, 0)
        assert_pin(
            pin,
            t(100.0, 100.0, 90.0, false, false),
            (96.19, 100.0),
            "rot90",
        );
        // rot 180: (x,y)→(-x,-y): (0,-3.81)→(0, 3.81)
        assert_pin(
            pin,
            t(100.0, 100.0, 180.0, false, false),
            (100.0, 103.81),
            "rot180",
        );
        // rot 270: (x,y)→(-y,x): (0,-3.81)→(3.81, 0)
        assert_pin(
            pin,
            t(100.0, 100.0, 270.0, false, false),
            (103.81, 100.0),
            "rot270",
        );
    }

    /// 101.6 + 15.24 is `116.83999999999999` in `f64`, and a 90° rotation
    /// leaves `cos` at 6e-17. KiCad puts the pin at 116.84 (#747).
    #[test]
    fn transformed_pins_carry_no_float_noise() {
        assert_eq!(
            transform_pin(15.24, 7.62, t(101.6, 101.6, 0.0, false, false)),
            (116.84, 93.98)
        );
        assert_eq!(
            transform_pin(0.0, 3.81, t(63.5, 63.5, 90.0, false, false)),
            (59.69, 63.5)
        );
    }

    /// A library direction rotates with the symbol and flips with its mirror.
    /// Table read as: library angle × placement → on-screen angle.
    #[test]
    fn direction_follows_rotation_and_mirror() {
        let cases: &[(f64, PinTransform, f64)] = &[
            // Unrotated: library east/north/west/south survive unchanged.
            (0.0, t(0.0, 0.0, 0.0, false, false), 0.0),
            (90.0, t(0.0, 0.0, 0.0, false, false), 90.0),
            (180.0, t(0.0, 0.0, 0.0, false, false), 180.0),
            (270.0, t(0.0, 0.0, 0.0, false, false), 270.0),
            // Instance rotation is screen-CCW, matching transform_pin.
            (0.0, t(0.0, 0.0, 90.0, false, false), 90.0),
            (0.0, t(0.0, 0.0, 180.0, false, false), 180.0),
            (0.0, t(0.0, 0.0, 270.0, false, false), 270.0),
            (90.0, t(0.0, 0.0, 90.0, false, false), 180.0),
            (180.0, t(0.0, 0.0, 270.0, false, false), 90.0),
            // (mirror y) negates screen-X: east ↔ west, north/south fixed.
            (0.0, t(0.0, 0.0, 0.0, false, true), 180.0),
            (180.0, t(0.0, 0.0, 0.0, false, true), 0.0),
            (90.0, t(0.0, 0.0, 0.0, false, true), 90.0),
            // (mirror x) negates screen-Y: north ↔ south, east/west fixed.
            (90.0, t(0.0, 0.0, 0.0, true, false), 270.0),
            (270.0, t(0.0, 0.0, 0.0, true, false), 90.0),
            (0.0, t(0.0, 0.0, 0.0, true, false), 0.0),
            // Mirror applies after rotation, as in transform_pin.
            (0.0, t(0.0, 0.0, 90.0, true, false), 270.0),
            // Translation must not matter.
            (0.0, t(123.4, 56.7, 0.0, false, false), 0.0),
        ];
        for &(angle, tr, expected) in cases {
            let got = transform_direction(angle, tr);
            assert_eq!(
                got, expected,
                "lib angle {} through rot {} mirror({},{})",
                angle, tr.rotation_deg, tr.mirror_x, tr.mirror_y
            );
        }
    }

    /// Guard against "simplifying" the direction transform into plain angle
    /// arithmetic, which agrees on unmirrored symbols and silently drops the
    /// mirror — the same class of bug as `pad_transform_rejects_textbook_rotation`.
    #[test]
    fn direction_rejects_angle_arithmetic() {
        let tr = t(0.0, 0.0, 0.0, false, true);
        let naive = (0.0_f64 + tr.rotation_deg).rem_euclid(360.0);
        assert_ne!(
            transform_direction(0.0, tr),
            naive,
            "a (mirror y) instance must not report the unmirrored direction"
        );
    }

    /// Callers match the result against 0/90/180/270, so every input must land
    /// on one of those — including negatives and a full turn, which must give
    /// 0 rather than 360.
    ///
    /// An exact 45° tie is deliberately *not* pinned: `cos`/`sin`/`atan2` land
    /// either side of 45.0 depending on the platform's libm, so `round`'s
    /// half-away-from-zero rule picks differently on macOS than on Linux. KiCad
    /// pins are only ever axis-aligned, so the tie has no real caller.
    #[test]
    fn direction_snaps_to_quadrants() {
        let tr = t(0.0, 0.0, 0.0, false, false);
        assert_eq!(transform_direction(44.0, tr), 0.0);
        assert_eq!(transform_direction(46.0, tr), 90.0);
        assert_eq!(transform_direction(-90.0, tr), 270.0);
        assert_eq!(transform_direction(360.0, tr), 0.0);
        // 315° must land on 0, not 360.
        assert_eq!(transform_direction(315.0, tr), 0.0);
        for angle in [-720.0, -45.0, 0.0, 45.0, 123.4, 359.9, 1000.0] {
            let got = transform_direction(angle, tr);
            assert!(
                [0.0, 90.0, 180.0, 270.0].contains(&got),
                "{angle}° snapped to {got}, which is not a quadrant"
            );
        }
    }

    fn assert_pad(local: (f64, f64), fp: (f64, f64, f64), expected: (f64, f64), label: &str) {
        let (x, y) = transform_pad(local.0, local.1, fp.0, fp.1, fp.2);
        assert!(
            (x - expected.0).abs() < 1e-3 && (y - expected.1).abs() < 1e-3,
            "{}: got ({}, {}), expected ({}, {})",
            label,
            x,
            y,
            expected.0,
            expected.1
        );
    }

    /// Ground truth for the PCB pad transform, taken from routed copper on a
    /// fabricated, publicly available board: Antmicro's Kria K26 devboard
    /// (Apache-2.0, github.com/antmicro/kria-k26-devboard). For each pad the
    /// board-space position was confirmed by finding a routed track segment or
    /// via **of the same net** within 0.05 mm of the predicted point — copper a
    /// fab actually built, not a second calculation.
    ///
    /// Across that board, footprints at ±90° have 1190 net-assigned pads with
    /// routed copper; this transform locates 900 of them (the remainder are
    /// pads whose copper starts elsewhere, e.g. reached only through a zone).
    /// The textbook-rotation-matrix form locates 64.
    #[test]
    fn pad_transform_kicad_ground_truth() {
        // rot 0 and 180 are the cases where both conventions agree — they must
        // keep working, and they are why this bug is invisible in most tests.
        assert_pad((10.0, 4.0), (100.0, 100.0, 0.0), (110.0, 104.0), "rot0");
        assert_pad((10.0, 4.0), (100.0, 100.0, 180.0), (90.0, 96.0), "rot180");

        // rot 90 / 270: (x, y) -> (y, -x) and (-y, x) respectively.
        assert_pad((10.0, 4.0), (100.0, 100.0, 90.0), (104.0, 90.0), "rot90");
        assert_pad((10.0, 4.0), (100.0, 100.0, 270.0), (96.0, 110.0), "rot270");
        // -90 must equal 270.
        assert_pad((10.0, 4.0), (100.0, 100.0, -90.0), (96.0, 110.0), "rot-90");

        // Real board, real copper: connector J_SOM240_1 at (91.5765, 117.6215)
        // rotated -90 deg; pad A01 at footprint-local (18.732, -1.75), net
        // VCC_BATT. The VCC_BATT track on F.Cu terminates at (93.3265, 136.354).
        assert_pad(
            (18.732, -1.75),
            (91.5765, 117.6215, -90.0),
            (93.3265, 136.3535),
            "kria-k26-devboard J_SOM240_1.A01",
        );
    }

    /// The textbook rotation matrix reflects the footprint end-for-end about
    /// its origin at +/-90 deg. Guard against anyone reintroducing it.
    #[test]
    fn pad_transform_rejects_textbook_rotation() {
        let (lx, ly) = (18.732, -1.75);
        let (fx, fy, rot) = (91.5765, 117.6215, -90.0);
        let (x, y) = transform_pad(lx, ly, fx, fy, rot);
        let rad: f64 = rot.to_radians();
        let (bad_x, bad_y) = (
            fx + lx * rad.cos() - ly * rad.sin(),
            fy + lx * rad.sin() + ly * rad.cos(),
        );
        assert!(
            (x - bad_x).abs() + (y - bad_y).abs() > 1.0,
            "transform_pad matches the textbook (Y-up) rotation matrix; \
             KiCAD's Y axis points down, so the sin terms must swap sign"
        );
    }

    #[test]
    fn eeschema_ground_truth_mirrors() {
        let pin = (0.0, 3.81);
        // (mirror x) = SYM_MIRROR_X = TRANSFORM(1,0,0,-1) → negates screen-Y:
        // internal (0,-3.81) → (0, 3.81) → world (100, 103.81)
        assert_pin(
            pin,
            t(100.0, 100.0, 0.0, true, false),
            (100.0, 103.81),
            "mirror_x",
        );
        // (mirror y) = SYM_MIRROR_Y = TRANSFORM(-1,0,0,1) → negates screen-X:
        // internal (0,-3.81) unchanged in X → world (100, 96.19)
        assert_pin(
            pin,
            t(100.0, 100.0, 0.0, false, true),
            (100.0, 96.19),
            "mirror_y",
        );
    }

    /// The order bug the predecessor shipped: mirror-before-rotation agrees
    /// with eeschema at 0°/180° but swaps pins at 90°/270°. This case has
    /// nonzero X and Y so the wrong order produces a different answer.
    #[test]
    fn mirror_applies_after_rotation() {
        // lib (2.54, 1.27) → internal (2.54, -1.27)
        // rot 90 → (y, -x) = (-1.27, -2.54)
        // mirror x (negate screen-Y) → (-1.27, 2.54)
        assert_pin(
            (2.54, 1.27),
            t(0.0, 0.0, 90.0, true, false),
            (-1.27, 2.54),
            "rot90+mirror_x",
        );
        // Buggy order (mirror first) would give: mirror_x on internal
        // (2.54, -1.27) → wrong axis semantics aside, rotating a pre-mirrored
        // point yields ((-1.27, -2.54) negated in the wrong slot) ≠ above.
    }

    #[test]
    fn no_transform() {
        let (x, y) = transform_pin(2.54, 0.0, t(10.0, 5.0, 0.0, false, false));
        assert!((x - 12.54).abs() < 1e-9, "x={}", x);
        assert!((y - 5.0).abs() < 1e-9, "y={}", y);
    }

    #[test]
    fn y_negation() {
        // pin at (0, 2.54) in Y-up → should be at comp_y - 2.54 in Y-down
        let (x, y) = transform_pin(0.0, 2.54, t(0.0, 0.0, 0.0, false, false));
        assert!((x).abs() < 1e-9, "x={}", x);
        assert!((y - -2.54).abs() < 1e-9, "y={}", y);
    }

    #[test]
    fn rotation_90_pin_on_x_axis() {
        // pin at (1, 0) lib → internal (1, 0) → rot90 (y,-x) → (0, -1)
        let (x, y) = transform_pin(1.0, 0.0, t(0.0, 0.0, 90.0, false, false));
        assert!((x).abs() < 1e-6, "x={}", x);
        assert!((y - -1.0).abs() < 1e-6, "y={}", y);
    }

    #[test]
    fn rotation_180() {
        let (x, y) = transform_pin(1.0, 0.0, t(0.0, 0.0, 180.0, false, false));
        assert!((x - -1.0).abs() < 1e-6, "x={}", x);
        assert!((y).abs() < 1e-6, "y={}", y);
    }

    fn assert_bbox(got: (f64, f64, f64, f64), expected: (f64, f64, f64, f64), label: &str) {
        let ok = (got.0 - expected.0).abs() < 1e-9
            && (got.1 - expected.1).abs() < 1e-9
            && (got.2 - expected.2).abs() < 1e-9
            && (got.3 - expected.3).abs() < 1e-9;
        assert!(ok, "{label}: got {got:?}, expected {expected:?}");
    }

    /// Quarter arc from 45° to 135° through 90° (center origin, r = 1).
    /// The +Y extreme (0, 1) lies mid-sweep, so the bbox must reach y = 1 even
    /// though both endpoints sit at y = √2/2 — the exact failure mode of an
    /// endpoints-only bbox.
    #[test]
    fn arc_bbox_quarter_arc_includes_axis_crossing() {
        let h = std::f64::consts::FRAC_1_SQRT_2; // √2/2
        assert_bbox(
            arc_bbox((h, h), (0.0, 1.0), (-h, h)),
            (-h, h, h, 1.0),
            "quarter 45°→135°",
        );
    }

    /// Semicircle from (2, 0) to (−2, 0) through (0, 2): the top extreme is on
    /// the arc, the bottom one is on the *other* half of the circle and must
    /// not leak into the bbox.
    #[test]
    fn arc_bbox_semicircle() {
        assert_bbox(
            arc_bbox((2.0, 0.0), (0.0, 2.0), (-2.0, 0.0)),
            (-2.0, 0.0, 2.0, 2.0),
            "upper semicircle",
        );
    }

    /// Tiny arc from 10° to 20° (r = 1): it crosses no axis, so the bbox is
    /// exactly the endpoints' box. Hand-computed: cos/sin of 10° and 20°.
    #[test]
    fn arc_bbox_tiny_arc_is_endpoint_hull() {
        let (s, m, e) = (
            (0.984_807_753_012_208, 0.173_648_177_666_930_33),
            (0.965_925_826_289_068_3, 0.258_819_045_102_520_74),
            (0.939_692_620_785_908_4, 0.342_020_143_325_668_7),
        );
        assert_bbox(
            arc_bbox(s, m, e),
            (
                0.939_692_620_785_908_4,
                0.173_648_177_666_930_33,
                0.984_807_753_012_208,
                0.342_020_143_325_668_7,
            ),
            "10°→20°",
        );
    }

    /// The same geometric quarter-circle swept the other way round: from
    /// (0, 1) down through (1, 0) to (0, −1). Mid selects the +X half, so
    /// x = 1 is on the arc and x = −1 (the far side) must be excluded.
    /// A winding-convention bug flips exactly this case.
    #[test]
    fn arc_bbox_respects_sweep_direction() {
        assert_bbox(
            arc_bbox((0.0, 1.0), (1.0, 0.0), (0.0, -1.0)),
            (0.0, -1.0, 1.0, 1.0),
            "clockwise-in-math-coords right half",
        );
    }

    /// Collinear points have no circumcircle; the three-point hull is the
    /// exact bbox of the straight segment KiCAD renders for such an arc.
    #[test]
    fn arc_bbox_collinear_degrades_to_point_hull() {
        assert_bbox(
            arc_bbox((0.0, 0.0), (1.0, 1.0), (2.0, 2.0)),
            (0.0, 0.0, 2.0, 2.0),
            "collinear",
        );
    }

    /// A real corner fillet from an Edge.Cuts outline (RoyalBlue54L NFC
    /// antenna demo, KiCAD-authored): quarter arc, center (148.94971,
    /// 71.060695), r = 1, in Y-down board coordinates. Its −Y extreme
    /// coincides with the end tangent point at y = 70.060695.
    #[test]
    fn arc_bbox_kicad_edge_cuts_fillet() {
        let got = arc_bbox(
            (147.94971, 71.060695),
            (148.242_603, 70.353_588),
            (148.94971, 70.060695),
        );
        let expected = (147.94971, 70.060695, 148.94971, 71.060695);
        let ok = (got.0 - expected.0).abs() < 1e-4
            && (got.1 - expected.1).abs() < 1e-4
            && (got.2 - expected.2).abs() < 1e-4
            && (got.3 - expected.3).abs() < 1e-4;
        assert!(ok, "fillet: got {got:?}, expected {expected:?}");
    }

    #[test]
    fn snap_grid() {
        assert_eq!(snap_to_grid(1.3, 1.27), 1.27);
        assert_eq!(snap_to_grid(2.6, 1.27), 2.54);
        assert_eq!(snap_to_grid(167.64, 1.27), 167.64);
        assert!(snap_to_grid(-0.3, 1.27).is_sign_positive());
    }

    #[test]
    fn t_junction_detection() {
        // Point in middle of horizontal segment
        assert!(point_on_segment(5.0, 0.0, 0.0, 0.0, 10.0, 0.0, 0.01));
        // Endpoint — not a T-junction (it's an end)
        assert!(point_on_segment(0.0, 0.0, 0.0, 0.0, 10.0, 0.0, 0.01));
        // Off segment
        assert!(!point_on_segment(5.0, 1.0, 0.0, 0.0, 10.0, 0.0, 0.01));
    }

    #[test]
    fn rotate_about_huge_angle_reduces_before_radians() {
        for deg in [1e308, -1e308] {
            let got = rotate_about(2.54, -1.27, 123.73, 60.6, deg);
            let expected = rotate_about(2.54, -1.27, 123.73, 60.6, deg % 360.0);
            assert!(got.0.is_finite() && got.1.is_finite(), "{deg}: {got:?}");
            assert!(
                (got.0 - expected.0).abs() < 1e-9,
                "{deg}: {got:?} vs {expected:?}"
            );
            assert!(
                (got.1 - expected.1).abs() < 1e-9,
                "{deg}: {got:?} vs {expected:?}"
            );

            let pad_got = transform_pad(2.54, -1.27, 123.73, 60.6, deg);
            assert_eq!(pad_got, got);
        }
    }

    #[test]
    fn polygons_interiors_intersect_catches_aligned_concave_overlaps_and_passes_touching() {
        // Exact counterexample pair from #1750 review: two L-shapes sharing 12 mm²
        // with aligned edges, no proper crossings, and no vertices strictly inside.
        let u1 = [
            (4.0, 2.0),
            (10.0, 2.0),
            (10.0, 4.0),
            (7.0, 4.0),
            (7.0, 9.0),
            (4.0, 9.0),
        ];
        let u2 = [
            (2.0, 2.0),
            (2.0, 9.0),
            (4.0, 9.0),
            (4.0, 4.0),
            (10.0, 4.0),
            (10.0, 2.0),
        ];
        assert!(polygons_interiors_intersect(&u1, &u2));
        assert!(polygons_interiors_intersect(&u2, &u1));

        // Same pair with reversed windings must still agree.
        let u1_rev: Vec<_> = u1.iter().copied().rev().collect();
        let u2_rev: Vec<_> = u2.iter().copied().rev().collect();
        assert!(polygons_interiors_intersect(&u1_rev, &u2));
        assert!(polygons_interiors_intersect(&u1, &u2_rev));

        // Grid oracle across aligned L, T, U, and plus shapes at integer translations.
        let shapes: &[&[(f64, f64)]] = &[
            &[
                (0.0, 0.0),
                (4.0, 0.0),
                (4.0, 2.0),
                (2.0, 2.0),
                (2.0, 5.0),
                (0.0, 5.0),
            ],
            &[
                (0.0, 0.0),
                (6.0, 0.0),
                (6.0, 2.0),
                (4.0, 2.0),
                (4.0, 5.0),
                (2.0, 5.0),
                (2.0, 2.0),
                (0.0, 2.0),
            ],
            &[
                (0.0, 0.0),
                (6.0, 0.0),
                (6.0, 4.0),
                (4.0, 4.0),
                (4.0, 2.0),
                (2.0, 2.0),
                (2.0, 4.0),
                (0.0, 4.0),
            ],
            &[
                (2.0, 0.0),
                (4.0, 0.0),
                (4.0, 2.0),
                (6.0, 2.0),
                (6.0, 4.0),
                (4.0, 4.0),
                (4.0, 6.0),
                (2.0, 6.0),
                (2.0, 4.0),
                (0.0, 4.0),
                (0.0, 2.0),
                (2.0, 2.0),
            ],
        ];
        let in_poly = |p: (f64, f64), poly: &[(f64, f64)]| {
            let mut inside = false;
            for i in 0..poly.len() {
                let v1 = poly[i];
                let v2 = poly[(i + 1) % poly.len()];
                if ((v1.1 > p.1) != (v2.1 > p.1))
                    && (p.0 < (v2.0 - v1.0) * (p.1 - v1.1) / (v2.1 - v1.1) + v1.0)
                {
                    inside = !inside;
                }
            }
            inside
        };
        for (si, a) in shapes.iter().enumerate() {
            for (sj, base_b) in shapes.iter().enumerate() {
                for dx in -4..=6 {
                    for dy in -4..=6 {
                        let b: Vec<_> = base_b
                            .iter()
                            .map(|&(x, y)| (x + dx as f64, y + dy as f64))
                            .collect();
                        // All vertices lie on integer coordinates, so every 1x1 cell
                        // centre (ix + 0.5, iy + 0.5) is an exact interior oracle.
                        let mut oracle = false;
                        'grid: for ix in -5..=12 {
                            for iy in -5..=12 {
                                let p = (ix as f64 + 0.5, iy as f64 + 0.5);
                                if in_poly(p, a) && in_poly(p, &b) {
                                    oracle = true;
                                    break 'grid;
                                }
                            }
                        }
                        assert_eq!(
                            polygons_interiors_intersect(a, &b),
                            oracle,
                            "mismatch shape {si} vs {sj} at offset ({dx}, {dy})"
                        );
                    }
                }
            }
        }
    }
}
