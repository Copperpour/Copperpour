use serde_json::Value;
use svgtypes::{PathParser, PathSegment};

use super::footprint_coverage::{Coverage, Omission};

pub(super) enum BodyOutline {
    Absent,
    Unsupported {
        record_count: usize,
    },
    /// Opposite corners, in millimetres from the package origin. The caller
    /// records the source record's coverage once the footprint writer says
    /// whether it wrote the body.
    Rectangle {
        record: usize,
        corners: [(f64, f64); 2],
    },
}

/// ComponentShapeLayer describes the physical body in the EasyEDA preview.
/// Keep one solid, axis-aligned rectangle for the fabrication outline.
pub(super) fn parse(shapes: &[Value], origin: [f64; 2], coverage: &mut Coverage) -> BodyOutline {
    let records: Vec<_> = shapes
        .iter()
        .enumerate()
        .filter_map(|(index, record)| {
            Some((index, record.as_str()?.strip_prefix("SOLIDREGION~99~")?))
        })
        .collect();
    if records.is_empty() {
        return BodyOutline::Absent;
    }
    if let [(index, record)] = records.as_slice() {
        let fields: Vec<_> = record.split('~').collect();
        if let ["", path, "solid", ..] = fields.as_slice() {
            if let Some(corners) = parse_rectangle(path, origin) {
                return BodyOutline::Rectangle {
                    record: *index,
                    corners,
                };
            }
        }
    }
    for (index, record) in &records {
        let reason = if record.split('~').count() < 3 {
            Omission::MalformedRecord
        } else {
            Omission::UnsupportedGeometry
        };
        coverage.omit(*index, reason);
    }
    BodyOutline::Unsupported {
        record_count: records.len(),
    }
}

/// More points than any rectangle drawn with a few extra edge points needs.
const MAX_POINTS: usize = 64;

// Compare points on a micrometre grid, the importer's 0.001 mm precision.
type Point = [i64; 2];

/// Parse an absolute `M`/`L` path closed by `Z` that traces an axis-aligned
/// rectangle. Repeated points and points along an edge are allowed.
fn parse_rectangle(path: &str, origin: [f64; 2]) -> Option<[(f64, f64); 2]> {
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
    drop_points_along_edges(&mut points);

    // Four corners whose edges alternate between horizontal and vertical.
    let [a, b, c, d] = points[..] else {
        return None;
    };
    let horizontal = |p: Point, q: Point| p[1] == q[1] && p[0] != q[0];
    let vertical = |p: Point, q: Point| p[0] == q[0] && p[1] != q[1];
    let rectangle = (horizontal(a, b) && vertical(b, c) && horizontal(c, d) && vertical(d, a))
        || (vertical(a, b) && horizontal(b, c) && vertical(c, d) && horizontal(d, a));
    let mm = |p: Point| (p[0] as f64 / 1000.0, p[1] as f64 / 1000.0);
    rectangle.then(|| [mm(a), mm(c)])
}

/// Remove points that lie strictly between their neighbours on a straight
/// edge. A point where the path doubles back stays, so the shape is rejected.
fn drop_points_along_edges(points: &mut Vec<Point>) {
    let along_edge = |points: &[Point]| {
        let len = points.len();
        (0..len).find(|&i| {
            let (a, b, c) = (
                points[(i + len - 1) % len],
                points[i],
                points[(i + 1) % len],
            );
            let cross = (b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1]);
            let dot = (a[0] - b[0]) * (c[0] - b[0]) + (a[1] - b[1]) * (c[1] - b[1]);
            cross == 0 && dot < 0
        })
    };
    while points.len() >= 3 {
        let Some(i) = along_edge(points) else { break };
        points.remove(i);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_closed_axis_aligned_rectangle_is_accepted() {
        let origin = [100.0, 100.0];
        for path in [
            "M 100 100 L 120 100 120 120 100 120 Z",
            "M 100 100 L 120 100 120 120 100 120 100 100 Z",
            // A point along an edge or a repeated point is not a corner.
            "M 100 100 L 110 100 120 100 120 120 100 120 Z",
            "M 100 100 L 120 100 120 100 120 120 100 120 Z",
        ] {
            assert_eq!(
                parse_rectangle(path, origin),
                Some([(0.0, 0.0), (5.08, 5.08)]),
                "{path}"
            );
        }
        for path in [
            "M 0 0 L 10 0 10 10 0 10",
            "M 0 0 Q 10 0 10 10 L 0 10 Z",
            "M 0 0 L 10 10 10 0 0 10 Z",
            "M 0 0 L 20 0 10 0 10 10 0 10 Z",
            "M 0 0 L 10 0 20 0 Z",
            "M 0 0 L 10 0 10 10 Z",
            "M 0 0 L 10 0 10 10 5 15 0 10 Z",
            "M 0 0 L 10 1 10 10 0 10 Z",
            "M 0 0 L 10 0 10 10 0 10 Z M 2 2 L 3 2 3 3 2 3 Z",
        ] {
            assert!(parse_rectangle(path, origin).is_none(), "{path}");
        }
        // Repeated points reduce to a rectangle, so only the cap rejects the
        // longer path.
        let repeated = |count| format!("M 0 0 L {}10 10 0 10 Z", "10 0 ".repeat(count));
        assert!(parse_rectangle(&repeated(MAX_POINTS - 3), [0.0, 0.0]).is_some());
        assert!(parse_rectangle(&repeated(MAX_POINTS), [0.0, 0.0]).is_none());
    }

    #[test]
    fn only_one_solid_layer_99_region_is_accepted() {
        let origin = [100.0, 100.0];
        let path = "M 100 100 L 120 100 120 120 100 120 Z";
        let region = |fill: &str| Value::from(format!("SOLIDREGION~99~~{path}~{fill}~gge1~~~~0"));
        let track = Value::from("TRACK~1~99~~100 100 120 100~gge2~0");
        let parse_with_coverage = |shapes: &[Value]| {
            let mut coverage = Coverage::new(shapes);
            let outline = parse(shapes, origin, &mut coverage);
            let outcomes: Vec<_> = (0..shapes.len()).map(|i| coverage.omission(i)).collect();
            (outline, outcomes)
        };

        // The caller records the converted body once it is written.
        let (outline, outcomes) = parse_with_coverage(&[track.clone(), region("solid")]);
        assert!(matches!(
            outline,
            BodyOutline::Rectangle {
                record: 1,
                corners: [(0.0, 0.0), (5.08, 5.08)]
            }
        ));
        assert_eq!(outcomes, [Some(Omission::UnsupportedRecord); 2]);

        let (outline, outcomes) = parse_with_coverage(&[region("solid"), track, region("solid")]);
        assert!(matches!(
            outline,
            BodyOutline::Unsupported { record_count: 2 }
        ));
        assert_eq!(
            outcomes,
            [
                Some(Omission::UnsupportedGeometry),
                Some(Omission::UnsupportedRecord),
                Some(Omission::UnsupportedGeometry)
            ]
        );

        let (outline, outcomes) = parse_with_coverage(&[region("cutout")]);
        assert!(matches!(
            outline,
            BodyOutline::Unsupported { record_count: 1 }
        ));
        assert_eq!(outcomes, [Some(Omission::UnsupportedGeometry)]);

        let (outline, outcomes) =
            parse_with_coverage(&[Value::from(format!("SOLIDREGION~99~~{path}"))]);
        assert!(matches!(
            outline,
            BodyOutline::Unsupported { record_count: 1 }
        ));
        assert_eq!(outcomes, [Some(Omission::MalformedRecord)]);

        assert!(matches!(parse_with_coverage(&[]).0, BodyOutline::Absent));
    }
}
