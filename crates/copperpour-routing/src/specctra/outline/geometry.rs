//! Plane geometry the outline builder asks of KiCad's polygon code. Points are DSN
//! micrometres unless a function says otherwise.

pub(super) type Point = (i64, i64);

/// Whether `point` is inside `polygon` by the even-odd ray test of KiCad's
/// `SHAPE_LINE_CHAIN_BASE::PointInside` with no accuracy (`shape_line_chain.cpp:1990-2038`
/// at 10.0.8): a ray towards +x, counting the edges whose ends straddle the point's `y`.
pub(super) fn point_inside(polygon: &[Point], point: Point) -> bool {
    let mut inside = false;
    for (index, &(x1, y1)) in polygon.iter().enumerate() {
        let (x2, y2) = polygon[(index + 1) % polygon.len()];
        if y1 == y2 || (y1 >= point.1) == (y2 >= point.1) {
            continue;
        }
        // point.0 - x1 < (x2 - x1) * (point.1 - y1) / (y2 - y1), cleared of the division.
        let left = i128::from(point.0 - x1) * i128::from(y2 - y1);
        let right = i128::from(x2 - x1) * i128::from(point.1 - y1);
        if (y2 > y1 && left < right) || (y2 < y1 && left > right) {
            inside = !inside;
        }
    }
    inside
}

fn cross(o: Point, a: Point, b: Point) -> i128 {
    i128::from(a.0 - o.0) * i128::from(b.1 - o.1) - i128::from(a.1 - o.1) * i128::from(b.0 - o.0)
}

/// Whether the segments `a` and `b` have a point in common, a shared end included
/// (`SEG::Intersect` with `aIgnoreEndpoints` false, `seg.cpp:312-437`).
pub(super) fn segments_meet(a: (Point, Point), b: (Point, Point)) -> bool {
    segment_overlap(a, b, false)
}

/// Whether the segments `a` and `b` have a point in common that is not an end of both
/// (`SEG::Intersect` with `aIgnoreEndpoints` true): two neighbours of a loop share one end
/// and do not count, a segment drawn over another does.
pub(super) fn segments_overlap(a: (Point, Point), b: (Point, Point)) -> bool {
    segment_overlap(a, b, true)
}

fn segment_overlap(a: (Point, Point), b: (Point, Point), ignore_ends: bool) -> bool {
    let ((a1, a2), (b1, b2)) = (a, b);
    if a1.0.max(a2.0) < b1.0.min(b2.0)
        || b1.0.max(b2.0) < a1.0.min(a2.0)
        || a1.1.max(a2.1) < b1.1.min(b2.1)
        || b1.1.max(b2.1) < a1.1.min(a2.1)
    {
        return false;
    }
    let (dir_a, dir_b) = ((a2.0 - a1.0, a2.1 - a1.1), (b2.0 - b1.0, b2.1 - b1.1));
    let determinant =
        i128::from(dir_b.0) * i128::from(dir_a.1) - i128::from(dir_b.1) * i128::from(dir_a.0);
    if determinant == 0 {
        if cross(a1, a2, b1) != 0 {
            return false;
        }
        // Collinear: the ranges along the axis the first segment runs most along.
        let along = |p: Point| {
            if dir_a.0.abs() >= dir_a.1.abs() {
                p.0
            } else {
                p.1
            }
        };
        let (a_range, b_range) = (
            (along(a1).min(along(a2)), along(a1).max(along(a2))),
            (along(b1).min(along(b2)), along(b1).max(along(b2))),
        );
        let (start, end) = (a_range.0.max(b_range.0), a_range.1.min(b_range.1));
        if start > end {
            return false;
        }
        let is_end = |range: (i64, i64)| start == range.0 || start == range.1;
        return !(ignore_ends && start == end && is_end(a_range) && is_end(b_range));
    }
    let offset = (b1.0 - a1.0, b1.1 - a1.1);
    let on_b =
        i128::from(dir_b.0) * i128::from(offset.1) - i128::from(dir_b.1) * i128::from(offset.0);
    let on_a =
        i128::from(dir_a.0) * i128::from(offset.1) - i128::from(dir_a.1) * i128::from(offset.0);
    let within = |parameter: i128| {
        if determinant > 0 {
            (0..=determinant).contains(&parameter)
        } else {
            (determinant..=0).contains(&parameter)
        }
    };
    if !within(on_a) || !within(on_b) {
        return false;
    }
    let at_end = |parameter: i128| parameter == 0 || parameter == determinant;
    !(ignore_ends && at_end(on_a) && at_end(on_b))
}

/// The segments of a closed loop of vertices.
pub(super) fn loop_segments(polygon: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    polygon
        .iter()
        .enumerate()
        .map(|(index, &point)| (point, polygon[(index + 1) % polygon.len()]))
}

/// Whether two closed loops share a point: KiCad's `findCrossingContours`
/// (`convert_shape_list_to_polygon.cpp:653-672`), which counts a touch as a crossing. A
/// segment is tested against the other loop's box first, as `SHAPE_LINE_CHAIN::Intersect`
/// does for its own (`shape_line_chain.cpp:1855-1859`), and only those that reach it are paired.
pub(super) fn loops_meet(a: &[Point], b: &[Point]) -> bool {
    loops_meet_counted(a, b, &mut 0)
}

/// `loops_meet`, adding to `pairs` the segment pairs it tests.
pub(super) fn loops_meet_counted(a: &[Point], b: &[Point], pairs: &mut usize) -> bool {
    let reaching = |polygon: &[Point], other: &[Point]| -> Vec<(Point, Point)> {
        let other_box = bounds(other);
        loop_segments(polygon)
            .filter(|&(from, to)| bounds_meet(bounds(&[from, to]), other_box))
            .collect()
    };
    let (left, right) = (reaching(a, b), reaching(b, a));
    left.iter().any(|&one| {
        right.iter().any(|&other| {
            *pairs += 1;
            segments_meet(one, other)
        })
    })
}

/// The point where two segments of `loops`, taken together, run over each other or cross
/// away from their shared ends, if any: KiCad's `checkSelfIntersections`
/// (`convert_shape_list_to_polygon.cpp:517-592`), which also counts a segment drawn twice.
pub(super) fn first_self_intersection(loops: &[&[Point]]) -> Option<Point> {
    let mut segments: Vec<(Point, Point)> = loops
        .iter()
        .flat_map(|polygon| loop_segments(polygon))
        .map(|(a, b)| if a <= b { (a, b) } else { (b, a) })
        .collect();
    segments.sort_by_key(|segment| segment.0 .0);
    for (index, &first) in segments.iter().enumerate() {
        let reach = first.0 .0.max(first.1 .0);
        for &second in &segments[index + 1..] {
            if second.0 .0 > reach {
                break;
            }
            if first == second || segments_overlap(first, second) {
                return Some(first.0);
            }
        }
    }
    None
}

/// The area `subject` shares with the convex polygon `clip`, in the units squared of the
/// points: Sutherland-Hodgman, with `subject` of any shape and `clip` counter-clockwise.
pub(super) fn clipped_area(subject: &[(f64, f64)], clip: &[(f64, f64)]) -> f64 {
    let mut polygon = subject.to_vec();
    for (index, &a) in clip.iter().enumerate() {
        let b = clip[(index + 1) % clip.len()];
        let side = |p: (f64, f64)| (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
        let input = std::mem::take(&mut polygon);
        for (at, &p) in input.iter().enumerate() {
            let q = input[(at + 1) % input.len()];
            let (side_p, side_q) = (side(p), side(q));
            if side_p >= 0.0 {
                polygon.push(p);
            }
            if (side_p >= 0.0) != (side_q >= 0.0) {
                let t = side_p / (side_p - side_q);
                polygon.push((p.0 + t * (q.0 - p.0), p.1 + t * (q.1 - p.1)));
            }
        }
        if polygon.is_empty() {
            return 0.0;
        }
    }
    signed_area(&polygon).abs()
}

fn signed_area(polygon: &[(f64, f64)]) -> f64 {
    polygon
        .iter()
        .enumerate()
        .map(|(index, &(x, y))| {
            let (next_x, next_y) = polygon[(index + 1) % polygon.len()];
            x * next_y - next_x * y
        })
        .sum::<f64>()
        / 2.0
}

/// A box round some points: (min x, min y, max x, max y).
pub(super) type Bounds = (i64, i64, i64, i64);

pub(super) fn bounds(points: &[Point]) -> Bounds {
    points.iter().fold(
        (i64::MAX, i64::MAX, i64::MIN, i64::MIN),
        |(x0, y0, x1, y1), &(x, y)| (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
    )
}

/// Whether two boxes share a point, an edge or a corner included.
pub(super) fn bounds_meet(a: Bounds, b: Bounds) -> bool {
    a.0 <= b.2 && b.0 <= a.2 && a.1 <= b.3 && b.1 <= a.3
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQUARE: [Point; 4] = [(0, 0), (10, 0), (10, 10), (0, 10)];

    #[test]
    fn a_point_is_inside_by_the_ray_to_plus_x() {
        assert!(point_inside(&SQUARE, (5, 5)));
        assert!(!point_inside(&SQUARE, (15, 5)));
        assert!(!point_inside(&SQUARE, (-1, 5)));
        // A ray through a vertex counts the edge that straddles the point's y only once.
        let diamond = [(0, 5), (5, 0), (10, 5), (5, 10)];
        assert!(point_inside(&diamond, (4, 5)));
        assert!(!point_inside(&diamond, (11, 5)));
        // A concave loop: the notch is outside.
        let notched = [
            (0, 0),
            (10, 0),
            (10, 10),
            (6, 10),
            (6, 4),
            (4, 4),
            (4, 10),
            (0, 10),
        ];
        assert!(point_inside(&notched, (2, 5)));
        assert!(!point_inside(&notched, (5, 8)));
    }

    #[test]
    fn segments_meet_where_they_cross_touch_or_overlap() {
        let a = ((0, 0), (10, 10));
        assert!(segments_meet(a, ((0, 10), (10, 0))), "crossing");
        assert!(segments_meet(a, ((5, 5), (5, 20))), "a T-junction");
        assert!(segments_meet(a, ((10, 10), (20, 0))), "one shared end");
        assert!(segments_meet(a, ((5, 5), (20, 20))), "collinear overlap");
        assert!(
            segments_meet(a, ((10, 10), (20, 20))),
            "collinear, touching ends"
        );
        assert!(!segments_meet(a, ((11, 11), (20, 20))), "collinear, apart");
        assert!(!segments_meet(a, ((0, 1), (9, 10))), "parallel");
        assert!(
            !segments_meet(a, ((0, 10), (4, 6))),
            "a crossing short of the segment"
        );
    }

    #[test]
    fn neighbours_sharing_an_end_do_not_overlap_but_a_segment_drawn_over_another_does() {
        let a = ((0, 0), (10, 0));
        assert!(!segments_overlap(a, ((10, 0), (10, 10))), "a shared end");
        assert!(
            !segments_overlap(a, ((10, 0), (20, 0))),
            "collinear, sharing an end"
        );
        assert!(segments_overlap(a, ((5, 0), (15, 0))), "collinear overlap");
        assert!(segments_overlap(a, ((5, -5), (5, 5))), "a crossing");
        assert!(segments_overlap(a, ((5, 0), (5, 5))), "a T-junction");
        assert!(segments_overlap(a, a), "the same segment");
    }

    #[test]
    fn loops_meet_when_they_cross_touch_or_one_shares_a_vertex() {
        let shifted = |dx: i64, dy: i64| SQUARE.map(|(x, y)| (x + dx, y + dy));
        assert!(loops_meet(&SQUARE, &shifted(5, 5)), "crossing");
        assert!(loops_meet(&SQUARE, &shifted(10, 0)), "a shared side");
        assert!(loops_meet(&SQUARE, &shifted(10, 10)), "a shared vertex");
        assert!(!loops_meet(&SQUARE, &shifted(20, 0)), "apart");
        let inner = [(2, 2), (8, 2), (8, 8), (2, 8)];
        assert!(!loops_meet(&SQUARE, &inner), "one inside the other");
    }

    #[test]
    fn a_segment_drawn_twice_or_crossed_is_a_self_intersection() {
        assert_eq!(first_self_intersection(&[&SQUARE]), None);
        let bowtie = [(0, 0), (10, 10), (10, 0), (0, 10)];
        assert!(first_self_intersection(&[&bowtie]).is_some());
        // Two loops sharing a side run over each other.
        let beside = SQUARE.map(|(x, y)| (x + 10, y));
        assert!(first_self_intersection(&[&SQUARE, &beside]).is_some());
        // Two loops that share only a corner do not.
        let corner = SQUARE.map(|(x, y)| (x + 10, y + 10));
        assert_eq!(first_self_intersection(&[&SQUARE, &corner]), None);
    }

    #[test]
    fn a_hole_is_tested_only_against_the_outline_segments_that_reach_its_box() {
        let ring = |count: i64, radius: f64, centre: f64| -> Vec<Point> {
            (0..count)
                .map(|index| {
                    let angle = std::f64::consts::TAU * index as f64 / count as f64;
                    (
                        (centre + radius * angle.cos()).round() as i64,
                        (centre + radius * angle.sin()).round() as i64,
                    )
                })
                .collect()
        };
        let outline = ring(20_000, 100_000.0, 0.0);
        // Inside the outline and clear of it: no segment of the outline reaches the hole's
        // box, and each of the hole's reaches the outline's.
        let hole = ring(45, 3_000.0, 0.0);
        let mut pairs = 0;
        assert!(!loops_meet_counted(&outline, &hole, &mut pairs));
        assert_eq!(pairs, 0);
        // Across the outline, the outline's segments near the hole are all there are to test.
        let across: Vec<Point> = ring(45, 3_000.0, 0.0)
            .into_iter()
            .map(|(x, y)| (x + 100_000, y))
            .collect();
        let mut pairs = 0;
        assert!(loops_meet_counted(&outline, &across, &mut pairs));
        assert!(pairs < 45 * 200, "{pairs} pairs");
        assert!(loops_meet(&outline, &across));
    }

    #[test]
    fn the_area_two_polygons_share_is_clipped() {
        let square = |x: f64, y: f64, side: f64| {
            vec![(x, y), (x + side, y), (x + side, y + side), (x, y + side)]
        };
        let clip = square(0.0, 0.0, 10.0);
        assert!((clipped_area(&square(5.0, 5.0, 10.0), &clip) - 25.0).abs() < 1e-9);
        assert!((clipped_area(&square(2.0, 2.0, 4.0), &clip) - 16.0).abs() < 1e-9);
        assert_eq!(clipped_area(&square(20.0, 0.0, 5.0), &clip), 0.0);
        // A concave subject: an L of area 75 against the whole of the clip.
        let l = vec![
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 5.0),
            (5.0, 5.0),
            (5.0, 10.0),
            (0.0, 10.0),
        ];
        assert!((clipped_area(&l, &clip) - 75.0).abs() < 1e-9);
    }

    #[test]
    fn boxes_meet_on_an_edge() {
        let (a, b) = (bounds(&SQUARE), bounds(&SQUARE.map(|(x, y)| (x + 10, y))));
        assert!(bounds_meet(a, b));
        assert!(!bounds_meet(a, bounds(&SQUARE.map(|(x, y)| (x + 11, y)))));
    }
}
