//! Pure 2D point and Bezier curve flattening helpers shared by schematic
//! shape authoring (`sch_shapes`) and PCB SVG logo import (`svg_import`).

/// A 2D point in whatever coordinate space the caller is working in (SVG
/// viewport units until scaled, millimeters after).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point2 {
    pub x: f64,
    pub y: f64,
}

impl Point2 {
    pub fn new(x: f64, y: f64) -> Self {
        Point2 { x, y }
    }
}

/// Number of straight-line segments used to approximate one Bezier curve.
/// Fixed (not adaptive) subdivision — plenty for silkscreen/copper artwork,
/// where visual fidelity at fabrication scale matters more than curve-fitting
/// precision.
pub const BEZIER_SEGMENTS: usize = 16;

/// Sample a cubic Bezier curve into `BEZIER_SEGMENTS` points (excluding the
/// start point `p0`, which the caller already has as the current position).
pub fn cubic_bezier_points(p0: Point2, p1: Point2, p2: Point2, p3: Point2) -> Vec<Point2> {
    (1..=BEZIER_SEGMENTS)
        .map(|i| {
            let t = i as f64 / BEZIER_SEGMENTS as f64;
            let mt = 1.0 - t;
            let x = mt * mt * mt * p0.x
                + 3.0 * mt * mt * t * p1.x
                + 3.0 * mt * t * t * p2.x
                + t * t * t * p3.x;
            let y = mt * mt * mt * p0.y
                + 3.0 * mt * mt * t * p1.y
                + 3.0 * mt * t * t * p2.y
                + t * t * t * p3.y;
            Point2::new(x, y)
        })
        .collect()
}

/// Elevate a quadratic Bezier (single control point) to the two control
/// points of an equivalent cubic Bezier, so quadratic curves can reuse
/// `cubic_bezier_points`. Standard exact conversion: cubic control points
/// sit 2/3 of the way from each endpoint toward the quadratic control point.
pub fn quad_to_cubic(p0: Point2, control: Point2, p2: Point2) -> (Point2, Point2) {
    let c1 = Point2::new(
        p0.x + 2.0 / 3.0 * (control.x - p0.x),
        p0.y + 2.0 / 3.0 * (control.y - p0.y),
    );
    let c2 = Point2::new(
        p2.x + 2.0 / 3.0 * (control.x - p2.x),
        p2.y + 2.0 / 3.0 * (control.y - p2.y),
    );
    (c1, c2)
}
