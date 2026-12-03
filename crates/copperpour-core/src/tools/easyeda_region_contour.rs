use svgtypes::{PathParser, PathSegment};

/// More points than any straight-sided lead outline in the inspected bundles.
const MAX_POINTS: usize = 64;

// Validate on a micrometre grid, the importer's 0.001 mm precision. Points
// stay inside the KiCad signed nanometre range, so cross products fit in i64.
type Point = [i64; 2];

/// Parse an absolute `M`/`L` path closed by `Z` that traces one simple
/// polygon. Repeated points are dropped. Returns the vertices in millimetres
/// from the package origin.
pub(super) fn parse_contour(path: &str, origin: [f64; 2]) -> Option<Vec<(f64, f64)>> {
    let point = |x: f64, y: f64| {
        let x = ((x - origin[0]) * 254.0).round();
        let y = ((y - origin[1]) * 254.0).round();
        let limit = f64::from(i32::MAX) / 1000.0;
        (x.abs() <= limit && y.abs() <= limit).then_some([x as i64, y as i64])
    };
    let mut segments = PathParser::from(path);
    let Some(Ok(PathSegment::MoveTo { abs: true, x, y })) = segments.next() else {
        return None;
    };
    let mut points = vec![point(x, y)?];
    loop {
        match segments.next()?.ok()? {
            PathSegment::LineTo { abs: true, x, y } if points.len() < MAX_POINTS => {
                points.push(point(x, y)?)
            }
            PathSegment::ClosePath { .. } if segments.next().is_none() => break,
            _ => return None,
        }
    }
    points.dedup();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    is_simple_polygon(&points).then(|| {
        points
            .into_iter()
            .map(|[x, y]| (x as f64 / 1000.0, y as f64 / 1000.0))
            .collect()
    })
}

fn cross(a: Point, b: Point, c: Point) -> i64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])
}

fn segments_touch(a: Point, b: Point, c: Point, d: Point) -> bool {
    (0..2).all(|axis| {
        a[axis].min(b[axis]) <= c[axis].max(d[axis]) && c[axis].min(d[axis]) <= a[axis].max(b[axis])
    }) && cross(a, b, c).signum() * cross(a, b, d).signum() <= 0
        && cross(c, d, a).signum() * cross(c, d, b).signum() <= 0
}

/// At least three points, no edge that doubles back on the previous one, and
/// no two non-adjacent edges that touch.
fn is_simple_polygon(points: &[Point]) -> bool {
    let len = points.len();
    if len < 3 {
        return false;
    }
    for i in 0..len {
        let (a, b, c) = (points[i], points[(i + 1) % len], points[(i + 2) % len]);
        let doubles_back = cross(a, b, c) == 0
            && (a[0] - b[0]) * (c[0] - b[0]) + (a[1] - b[1]) * (c[1] - b[1]) > 0;
        if doubles_back {
            return false;
        }
        // Edge i and edge j are adjacent when j is i - 1 or i + 1.
        for j in i + 2..if i == 0 { len - 1 } else { len } {
            if segments_touch(a, b, points[j], points[(j + 1) % len]) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_simple_straight_sided_contour_is_accepted() {
        let origin = [100.0, 100.0];
        let square = vec![(0.0, 0.0), (5.08, 0.0), (5.08, 5.08), (0.0, 5.08)];
        for path in [
            "M 100 100 L 120 100 L 120 120 L 100 120 Z",
            // The closing point and repeated points are not vertices.
            "M 100 100 L 120 100 120 120 100 120 100 100 Z",
            "M 100 100 L 120 100 120 100 120 120 100 120 Z ",
        ] {
            assert_eq!(parse_contour(path, origin), Some(square.clone()), "{path}");
        }
        // A concave lead outline keeps every vertex.
        assert_eq!(
            parse_contour(
                "M 100 100 L 120 100 120 110 110 110 110 120 100 120 Z",
                origin
            ),
            Some(vec![
                (0.0, 0.0),
                (5.08, 0.0),
                (5.08, 2.54),
                (2.54, 2.54),
                (2.54, 5.08),
                (0.0, 5.08)
            ])
        );
        for path in [
            // Not closed, curved, relative, or two contours.
            "M 0 0 L 10 0 10 10 0 10",
            "M 0 0 Q 10 0 10 10 L 0 10 Z",
            "M 0 0 l 10 0 0 10 -10 0 Z",
            "M 0 0 L 10 0 10 10 0 10 Z M 20 20 L 30 20 30 30 Z",
            "L 10 0 10 10 0 10 Z",
            // Too few points, no area, doubling back, or crossing edges.
            "M 0 0 L 0 0 Z",
            "M 0 0 L 10 0 Z",
            "M 0 0 L 10 0 20 0 Z",
            "M 0 0 L 20 0 10 0 10 10 0 10 Z",
            "M 0 0 L 10 10 10 0 0 10 Z",
            "M 0 0 L 10 0 10 10 5 0 0 10 Z",
            // Outside KiCad's coordinate range.
            "M 0 0 L 1e12 0 1e12 10 0 10 Z",
        ] {
            assert_eq!(parse_contour(path, [0.0, 0.0]), None, "{path}");
        }
        // Repeated points reduce to a square, so only the cap rejects the
        // longer path.
        let repeated = |count| format!("M 0 0 L {}10 10 0 10 Z", "10 0 ".repeat(count));
        assert!(parse_contour(&repeated(MAX_POINTS - 3), [0.0, 0.0]).is_some());
        assert!(parse_contour(&repeated(MAX_POINTS), [0.0, 0.0]).is_none());
    }
}
