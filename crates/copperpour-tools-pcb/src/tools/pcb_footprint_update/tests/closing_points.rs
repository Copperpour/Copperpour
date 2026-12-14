//! #1288: a polygon's repeated closing point counts in the refresh comparison,
//! as `TotalVertices()` counts it in KiCad's parity check
//! (`shapeNeedsUpdate`, `pcbnew/drc/drc_test_provider_library_parity.cpp`),
//! but not where the loop starts (`SHAPE_LINE_CHAIN::CompareGeometry` with a
//! cyclical compare); a footprint zone's outline leaves the point out.

use super::*;
use kiapi::common::types::{
    poly_line_node::Geometry, PolyLine, PolyLineNode, PolySet, PolygonWithHoles,
};

fn node(x_nm: i64, y_nm: i64) -> PolyLineNode {
    PolyLineNode {
        geometry: Some(Geometry::Point(kiapi::common::types::Vector2 {
            x_nm,
            y_nm,
        })),
    }
}

/// A one-outline polygon through `points` (in nm), `closed` as given.
fn polygon(points: &[(i64, i64)], closed: bool) -> PolySet {
    PolySet {
        polygons: vec![PolygonWithHoles {
            outline: Some(PolyLine {
                nodes: points.iter().map(|&(x, y)| node(x, y)).collect(),
                closed,
            }),
            holes: vec![],
        }],
    }
}

fn normalized(mut set: PolySet) -> PolySet {
    normalize_polyset(&mut set);
    set
}

fn zone_normalized(mut set: PolySet) -> PolySet {
    normalize_zone_polyset(&mut set);
    set
}

const A: (i64, i64) = (0, 0);
const B: (i64, i64) = (1_000_000, 0);
const C: (i64, i64) = (0, 1_000_000);

#[test]
fn a_lost_closing_point_differs_and_where_the_loop_starts_does_not() {
    let library = normalized(polygon(&[A, B, C, A], true));
    // Held closed after a reload, held open after an open send, and
    // starting at another corner in either direction: the same loop.
    for (case, held) in [
        ("closed", polygon(&[A, B, C, A], true)),
        ("open", polygon(&[A, B, C, A], false)),
        ("other start", polygon(&[B, C, A, B], true)),
        ("reversed", polygon(&[C, B, A, C], true)),
    ] {
        assert_eq!(normalized(held), library, "{case}");
    }
    // KiCad dropped the point when it received the loop closed.
    assert_ne!(normalized(polygon(&[A, B, C], true)), library);
    // Without a repeated point on either side, the start still does not count.
    assert_eq!(
        normalized(polygon(&[A, B, C], true)),
        normalized(polygon(&[C, A, B], true))
    );
}

#[test]
fn a_footprint_zone_that_lost_its_closing_point_is_the_same_outline() {
    // A footprint zone goes out closed, so KiCad drops the point; counting it
    // would plan the zone again after every refresh.
    assert_eq!(
        zone_normalized(polygon(&[A, B, C], true)),
        zone_normalized(polygon(&[A, B, C, A], true))
    );
}
