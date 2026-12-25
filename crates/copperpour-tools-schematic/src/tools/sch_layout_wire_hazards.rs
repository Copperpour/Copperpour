//! Geometry shared by layout scoring and the cleanup planner's per-edit guard.

use super::super::sch_analysis::wire_json;
use super::super::sch_connectivity::{
    DRAWN_UNITS_PER_MM, schematic_mm, schematic_point, schematic_point_on_wire,
};
use super::collinear_overlap;
use copperpour_sexp::SexpNode;
use copperpour_sexp::geometry::{round6, segment_distance};
use copperpour_sexp::schematic::{
    SymbolBounds, SymbolGeometry, SymbolInstance, Wire, extract_junctions, extract_wires,
    find_lib_symbol, symbol_body_style, symbol_geometry_for_body_style, symbol_instance,
    symbol_parts_for_body_style,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const CROSSINGS: &str = "undotted_wire_crossings";
pub(super) const CLEARANCE: &str = "wire_symbol_clearance";
const CLEARANCE_MM: f64 = 0.381;
const MAX_LOCATIONS: usize = 50;

type GridPoint = (i64, i64);
type Span = [GridPoint; 2];

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Line {
    direction: GridPoint,
    offset: i128,
}

impl Line {
    fn of([a, b]: Span) -> Self {
        let (dx, dy) = difference(b, a);
        let (mut divisor, mut remainder) = (dx.abs(), dy.abs());
        while remainder != 0 {
            (divisor, remainder) = (remainder, divisor % remainder);
        }
        let direction = (dx / divisor, dy / divisor);
        Self {
            direction,
            offset: cross(direction, a),
        }
    }
}

fn difference(a: GridPoint, b: GridPoint) -> GridPoint {
    (a.0 - b.0, a.1 - b.1)
}

fn cross(a: GridPoint, b: GridPoint) -> i128 {
    i128::from(a.0) * i128::from(b.1) - i128::from(a.1) * i128::from(b.0)
}

fn wire_span(wire: &Wire) -> Option<Span> {
    let mut ends = [
        schematic_point(wire.x1, wire.y1),
        schematic_point(wire.x2, wire.y2),
    ];
    ends.sort_unstable();
    (ends[0] != ends[1]).then_some(ends)
}

/// Merge wire records along a straight drawn line. A split at the crossing
/// doesn't hide either continuation, and stacked records don't multiply it.
fn straight_spans(wires: &[Wire]) -> Vec<(Line, Span)> {
    let mut lines = BTreeMap::<Line, Vec<Span>>::new();
    for span in wires.iter().filter_map(wire_span) {
        lines.entry(Line::of(span)).or_default().push(span);
    }
    let mut merged: Vec<(Line, Span)> = Vec::new();
    for (line, mut spans) in lines {
        spans.sort_unstable();
        for [lo, hi] in spans {
            match merged.last_mut() {
                Some((last_line, [_, end])) if *last_line == line && lo <= *end => {
                    *end = (*end).max(hi);
                }
                _ => merged.push((line, [lo, hi])),
            }
        }
    }
    merged
}

fn undotted_crossing([a, b]: Span, [c, d]: Span, dots: &BTreeSet<GridPoint>) -> bool {
    let ab = difference(b, a);
    let cd = difference(d, c);
    let ac = difference(c, a);
    let (determinant, t, u) = (cross(ab, cd), cross(ac, cd), cross(ac, ab));
    // Both parameters must lie strictly between 0 and 1. Parallel lines
    // have determinant zero, and an ordinary T has an endpoint at the hit.
    let interior = |n| (determinant.min(0) + 1..determinant.max(0)).contains(&n);
    if !interior(t) || !interior(u) {
        return false;
    }
    // A fractional-IU crossing can't coincide with a stored junction.
    let (dx, dy) = (t * i128::from(ab.0), t * i128::from(ab.1));
    dx % determinant != 0
        || dy % determinant != 0
        || !dots.contains(&(
            a.0 + (dx / determinant) as i64,
            a.1 + (dy / determinant) as i64,
        ))
}

fn undotted_crossings(wires: &[Wire], dots: &BTreeSet<GridPoint>) -> BTreeSet<(Line, Line)> {
    let spans = straight_spans(wires);
    let mut crossings = BTreeSet::new();
    for (i, &(a, ab)) in spans.iter().enumerate() {
        for &(b, cd) in &spans[i + 1..] {
            if undotted_crossing(ab, cd, dots) {
                crossings.insert((a, b));
            }
        }
    }
    crossings
}

/// Where two lines that are not parallel meet, in drawn units.
fn meeting_point(a: Line, b: Line) -> (f64, f64) {
    let determinant = cross(a.direction, b.direction) as f64;
    let along = |a_axis: i64, b_axis: i64| {
        let (a_axis, b_axis) = (i128::from(a_axis), i128::from(b_axis));
        (a.offset * b_axis - b.offset * a_axis) as f64 / determinant
    };
    (
        along(a.direction.0, b.direction.0),
        along(a.direction.1, b.direction.1),
    )
}

fn span_reaches([from, to]: Span, (x, y): (f64, f64)) -> bool {
    // A crossing between drawn units is not an exact float.
    let within =
        |a: i64, b: i64, at: f64| (a.min(b) as f64 - 1e-3..=a.max(b) as f64 + 1e-3).contains(&at);
    within(from.0, to.0, x) && within(from.1, to.1, y)
}

/// A sheet's drawn wires, to count the ones a proposed route would cross.
pub(in crate::tools) struct WireCrossings {
    spans: Vec<(Line, Span)>,
    dots: BTreeSet<GridPoint>,
}

impl WireCrossings {
    pub(in crate::tools) fn new(tree: &SexpNode) -> Self {
        Self {
            spans: straight_spans(&extract_wires(tree)),
            dots: junction_points(tree),
        }
    }

    pub(in crate::tools) fn count(&self, path: &[(f64, f64)]) -> usize {
        path.windows(2)
            .map(|leg| {
                let leg = [leg[0], leg[1]].map(|(x, y)| schematic_point(x, y));
                self.spans
                    .iter()
                    .filter(|&&(_, wire)| undotted_crossing(leg, wire, &self.dots))
                    .count()
            })
            .sum()
    }
}

fn junction_points(tree: &SexpNode) -> BTreeSet<GridPoint> {
    extract_junctions(tree)
        .into_iter()
        .map(|(x, y)| schematic_point(x, y))
        .collect()
}

fn close_to_body(body: SymbolBounds, [from, to]: Span) -> bool {
    let [from, to] = [schematic_mm(from), schematic_mm(to)];
    // The tolerance only removes floating-point noise at the threshold.
    let limit = CLEARANCE_MM - 1e-9;
    let (dx, dy) = body.overlap_depth(SymbolBounds::spanning(from, to));
    if dx < -CLEARANCE_MM || dy < -CLEARANCE_MM {
        return false;
    }
    let corners = [
        (body.min_x, body.min_y),
        (body.min_x, body.max_y),
        (body.max_x, body.max_y),
        (body.max_x, body.min_y),
    ];
    body.clip_segment(from, to).is_some()
        || (0..4).any(|i| segment_distance(from, to, corners[i], corners[(i + 1) % 4]) < limit)
}

fn ordinary_attachment(
    wire: &Wire,
    [from, to]: Span,
    geometry: &SymbolGeometry,
    body: SymbolBounds,
    dots: &BTreeSet<GridPoint>,
    outline: &[Wire],
) -> bool {
    geometry.wire_leaves_pin((wire.x1, wire.y1), (wire.x2, wire.y2))
        || (!body.segment_enters(schematic_mm(from), schematic_mm(to))
            && !outline.iter().any(|edge| collinear_overlap(wire, edge))
            && geometry.pins.iter().any(|pin| {
                let tip = schematic_point(pin.tip.0, pin.tip.1);
                let zero_length = tip == schematic_point(pin.root.0, pin.root.1);
                (zero_length && (tip == from || tip == to))
                    || (dots.contains(&tip) && schematic_point_on_wire(pin.tip, wire))
            }))
}

// Zero-length pins on power symbols often land on an otherwise empty
// edge of their bounds. Check actual straight outline strokes there.
fn outline_edges(library: &SexpNode, instance: &SymbolInstance, style: u32) -> Vec<Wire> {
    let transform = instance.pin_transform();
    let mut edges = Vec::new();
    let mut push = |(x1, y1), (x2, y2)| {
        let (x1, y1) = copperpour_sexp::geometry::transform_pin(x1, y1, transform);
        let (x2, y2) = copperpour_sexp::geometry::transform_pin(x2, y2, transform);
        edges.push(Wire {
            x1,
            y1,
            x2,
            y2,
            uuid: None,
        });
    };
    let point = |node: &SexpNode| node.get_f64(1).zip(node.get_f64(2));
    for part in symbol_parts_for_body_style(library, instance.unit, style) {
        for rectangle in part
            .find_all("rectangle")
            .into_iter()
            .chain(part.find_all("text_box"))
        {
            let Some(((x1, y1), (x2, y2))) = rectangle
                .find("start")
                .and_then(point)
                .zip(rectangle.find("end").and_then(point))
            else {
                continue;
            };
            push((x1, y1), (x1, y2));
            push((x1, y2), (x2, y2));
            push((x2, y2), (x2, y1));
            push((x2, y1), (x1, y1));
        }
        for polyline in part.find_all("polyline") {
            let Some(points) = polyline.find("pts") else {
                continue;
            };
            for pair in points.find_all("xy").windows(2) {
                if let Some((from, to)) = point(pair[0]).zip(point(pair[1])) {
                    push(from, to);
                }
            }
        }
    }
    edges
}

struct Clearance {
    symbol: Option<String>,
    reference: String,
    unit: u32,
    wire: Value,
    body: SymbolBounds,
    line: Line,
    span: Span,
}

impl Clearance {
    fn adds_violation(&self, previous: &[Self]) -> bool {
        let mut covered: Vec<_> = previous
            .iter()
            .filter(|old| {
                old.symbol == self.symbol && old.body == self.body && old.line == self.line
            })
            .map(|old| old.span)
            .collect();
        covered.sort_unstable();
        // Compare the drawn geometry, not wire UUIDs: cleanup redraws entire
        // runs, even where the only change is the length of a distant leg.
        let [mut lo, hi] = self.span;
        for [start, end] in covered {
            let gap_end = start.min(hi);
            if lo < gap_end && close_to_body(self.body, [lo, gap_end]) {
                return true;
            }
            lo = lo.max(end);
            if lo >= hi {
                return false;
            }
        }
        close_to_body(self.body, [lo, hi])
    }
}

pub(super) struct WireHazards {
    crossings: BTreeSet<(Line, Line)>,
    clearances: Vec<Clearance>,
}

impl WireHazards {
    pub(super) fn measure(tree: &SexpNode, wires: &[Wire]) -> Self {
        let dots = junction_points(tree);
        let library = tree
            .find("lib_symbols")
            .map(|node| node.find_all("symbol"))
            .unwrap_or_default();
        let wires_with_spans: Vec<_> = wires
            .iter()
            .filter_map(|wire| Some((wire, wire_span(wire)?)))
            .collect();
        let mut clearances = Vec::new();
        for placed in tree.find_all("symbol") {
            let Some(instance) = symbol_instance(placed) else {
                continue;
            };
            let style = symbol_body_style(placed);
            let Some(lib) = find_lib_symbol(&library, &instance) else {
                continue;
            };
            let Some(geometry) = symbol_geometry_for_body_style(lib, &instance, style) else {
                continue;
            };
            let Some(body) = geometry.body else {
                continue;
            };
            let outline = outline_edges(lib, &instance, style);
            for &(wire, span) in &wires_with_spans {
                if close_to_body(body, span)
                    && !ordinary_attachment(wire, span, &geometry, body, &dots, &outline)
                {
                    clearances.push(Clearance {
                        symbol: instance.uuid.clone(),
                        reference: instance.reference.clone(),
                        unit: instance.unit,
                        wire: wire_json(wire),
                        body,
                        line: Line::of(span),
                        span,
                    });
                }
            }
        }
        Self {
            crossings: undotted_crossings(wires, &dots),
            clearances,
        }
    }

    pub(super) fn counts(&self) -> [(&'static str, i64); 2] {
        [
            (CROSSINGS, self.crossings.len() as i64),
            (CLEARANCE, self.clearances.len() as i64),
        ]
    }

    /// Where each counted hazard is: up to `MAX_LOCATIONS` per count, with the
    /// saved wires that draw it. Clearances are null when their count is, because
    /// some symbol could not be measured.
    pub(super) fn locations(&self, wires: &[Wire], clearances_counted: bool) -> Value {
        let crossings = self.crossings.iter().take(MAX_LOCATIONS).map(|&(a, b)| {
            let (x, y) = meeting_point(a, b);
            let drawn: Vec<_> = wires
                .iter()
                .filter(|wire| {
                    wire_span(wire).is_some_and(|span| {
                        let line = Line::of(span);
                        (line == a || line == b) && span_reaches(span, (x, y))
                    })
                })
                .map(wire_json)
                .collect();
            let [x, y] = [x, y].map(|at| round6(at / DRAWN_UNITS_PER_MM));
            json!({"x": x, "y": y, "wires": drawn})
        });
        let clearances = clearances_counted.then_some(&self.clearances);
        let near_misses = clearances.map(|found| {
            let located = found.iter().take(MAX_LOCATIONS).map(|near| {
                json!({
                    "wire": near.wire,
                    "symbol": {
                        "reference": near.reference,
                        "unit": near.unit,
                        "symbol_uuid": near.symbol,
                    },
                })
            });
            located.collect::<Vec<_>>()
        });
        json!({
            CROSSINGS: crossings.collect::<Vec<_>>(),
            CLEARANCE: near_misses,
            "truncated": self.crossings.len() > MAX_LOCATIONS
                || clearances.is_some_and(|found| found.len() > MAX_LOCATIONS),
        })
    }

    pub(super) fn added_since(&self, previous: &Self) -> Option<&'static str> {
        if !self.crossings.is_subset(&previous.crossings) {
            Some(CROSSINGS)
        } else if self
            .clearances
            .iter()
            .any(|finding| finding.adds_violation(&previous.clearances))
        {
            Some(CLEARANCE)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use copperpour_sexp::schematic::PinSegment;

    type Point = (f64, f64);

    fn span(from: Point, to: Point) -> Span {
        [from, to].map(|(x, y)| schematic_point(x, y))
    }

    fn wire((x1, y1): Point, (x2, y2): Point) -> Wire {
        Wire {
            x1,
            y1,
            x2,
            y2,
            uuid: None,
        }
    }

    #[test]
    fn splitting_a_straight_wire_preserves_the_crossing_unless_it_has_a_dot() {
        let wires = [
            wire((5.0, 5.0), (0.0, 0.0)),
            wire((5.0, 5.0), (10.0, 10.0)),
            wire((5.0, 0.0), (5.0, 10.0)),
        ];
        let mut dots = BTreeSet::from([schematic_point(5.0001, 5.0)]);
        assert_eq!(undotted_crossings(&wires, &dots).len(), 1);
        dots.insert(schematic_point(5.0, 5.0));
        assert!(undotted_crossings(&wires, &dots).is_empty());
    }

    #[test]
    fn fractional_crossings_cannot_use_a_nearby_dot() {
        let diagonal = [(0, 0), (3, 3)];
        let dots = BTreeSet::from([(1, 1)]);
        // In each case just one coordinate at the intersection is fractional.
        assert!(undotted_crossing(
            [(0, 0), (4, 2)],
            [(1, 0), (1, 4)],
            &BTreeSet::from([(1, 0)])
        ));
        assert!(undotted_crossing(
            [(0, 0), (2, 4)],
            [(0, 1), (4, 1)],
            &BTreeSet::from([(0, 1)])
        ));
        assert!(!undotted_crossing(diagonal, [(1, 0), (1, 4)], &dots));
    }

    #[test]
    fn a_centerline_at_or_above_the_clearance_limit_passes() {
        let body = SymbolBounds::spanning((0.0, 0.0), (1.0, 2.0));
        for (x, expected) in [(1.3809, true), (1.381, false), (1.3811, false)] {
            assert_eq!(close_to_body(body, span((x, 0.5), (x, 1.5))), expected);
        }
        // The nearest point is the upper right corner. A square keepout
        // would incorrectly fail the farther of these two segments.
        for (x, expected) in [(1.2, true), (1.25, false)] {
            assert_eq!(close_to_body(body, span((x, 2.3), (x, 3.0))), expected);
        }
    }

    #[test]
    fn locations_stop_at_the_limit_and_name_only_the_wires_that_cross_there() {
        let columns = MAX_LOCATIONS + 1;
        // The second row wire is in line with the first but reaches no column.
        let mut wires = vec![
            wire((0.0, 0.0), (columns as f64 + 1.0, 0.0)),
            wire((columns as f64 + 5.0, 0.0), (columns as f64 + 9.0, 0.0)),
        ];
        wires.extend((1..=columns).map(|x| wire((x as f64, -1.0), (x as f64, 1.0))));
        let located = |wires: &[Wire]| {
            WireHazards {
                crossings: undotted_crossings(wires, &BTreeSet::new()),
                clearances: Vec::new(),
            }
            .locations(wires, true)
        };
        let over = located(&wires);
        let crossings = over[CROSSINGS].as_array().unwrap();
        assert_eq!(crossings.len(), MAX_LOCATIONS);
        assert!(
            crossings
                .iter()
                .all(|at| { at["y"] == 0.0 && at["wires"].as_array().unwrap().len() == 2 })
        );
        assert_eq!(over["truncated"], true);

        wires.pop();
        let full = located(&wires);
        assert_eq!(full[CROSSINGS].as_array().unwrap().len(), MAX_LOCATIONS);
        assert_eq!(full["truncated"], false);

        // The same limit holds for clearances alone.
        for (count, truncated) in [(MAX_LOCATIONS + 1, true), (MAX_LOCATIONS, false)] {
            let clearances = (0..count).map(|index| {
                let span = span((index as f64, 0.0), (index as f64, 1.0));
                Clearance {
                    symbol: None,
                    reference: format!("R{index}"),
                    unit: 1,
                    wire: Value::Null,
                    body: SymbolBounds::spanning((0.0, 0.0), (1.0, 1.0)),
                    line: Line::of(span),
                    span,
                }
            });
            let hazards = WireHazards {
                crossings: BTreeSet::new(),
                clearances: clearances.collect(),
            };
            let located = hazards.locations(&[], true);
            assert_eq!(located[CLEARANCE].as_array().unwrap().len(), MAX_LOCATIONS);
            assert_eq!(located["truncated"], truncated);
        }
    }

    #[test]
    fn a_crossing_names_only_the_wires_of_its_own_two_lines() {
        // Three wires cross at (2, 0). The last is in line with the second but
        // does not reach that point.
        let wires = [
            wire((0.0, 0.0), (4.0, 0.0)),
            wire((2.0, -2.0), (2.0, 2.0)),
            wire((1.0, 1.0), (3.0, -1.0)),
            wire((2.0, 5.0), (2.0, 7.0)),
        ];
        let hazards = WireHazards {
            crossings: undotted_crossings(&wires, &BTreeSet::new()),
            clearances: Vec::new(),
        };
        let located = hazards.locations(&wires, true);
        let crossings = located[CROSSINGS].as_array().unwrap();
        assert_eq!(crossings.len(), 3, "{located}");
        for at in crossings {
            assert_eq!((&at["x"], &at["y"]), (&json!(2.0), &json!(0.0)), "{at}");
            assert_eq!(at["wires"].as_array().unwrap().len(), 2, "{at}");
        }
    }

    #[test]
    fn shortening_or_extending_a_far_end_does_not_create_a_near_miss() {
        let body = SymbolBounds::spanning((0.0, 0.0), (1.0, 2.0));
        let on_line = |from, to| {
            let span = span((1.25, from), (1.25, to));
            Clearance {
                symbol: None,
                reference: String::new(),
                unit: 1,
                wire: Value::Null,
                body,
                line: Line::of(span),
                span,
            }
        };
        let after = on_line(-4.0, 4.0);
        assert!(!after.adds_violation(&[on_line(-5.0, 0.0), on_line(0.0, 3.0)]));
        assert!(after.adds_violation(&[on_line(-5.0, 0.0), on_line(1.0, 3.0)]));
        assert!(after.adds_violation(&[on_line(0.0, 3.0)]));
        assert!(after.adds_violation(&[on_line(-5.0, 1.0)]));
    }

    #[test]
    fn an_own_pin_exempts_an_outward_wire_but_not_a_wire_through_the_body() {
        let body = SymbolBounds::spanning((0.0, 0.0), (1.0, 2.0));
        let tip = (1.25, 1.0);
        let geometry = SymbolGeometry {
            body: Some(body),
            pins: vec![PinSegment {
                tip,
                root: (1.0, 1.0),
            }],
        };
        for (to, attachment) in [((3.0, 1.0), true), ((0.5, 1.0), false)] {
            let wire = wire(tip, to);
            let span = wire_span(&wire).unwrap();
            assert!(close_to_body(body, span));
            assert_eq!(
                ordinary_attachment(&wire, span, &geometry, body, &BTreeSet::new(), &[]),
                attachment
            );
        }
    }

    #[test]
    fn a_zero_length_pin_can_attach_at_an_endpoint_or_a_dotted_tee() {
        let body = SymbolBounds::spanning((0.0, 0.0), (1.0, 2.0));
        let tip = (1.0, 2.0);
        let geometry = SymbolGeometry {
            body: Some(body),
            pins: vec![PinSegment { tip, root: tip }],
        };
        let junction = BTreeSet::from([schematic_point(tip.0, tip.1)]);
        let outline = [wire((0.0, 2.0), tip)];
        for (wire, dots, exempt) in [
            (wire((3.0, 2.0), tip), BTreeSet::new(), true),
            (wire((0.0, 3.0), (2.0, 1.0)), junction.clone(), true),
            (wire((0.0, 3.0), (2.0, 1.0)), BTreeSet::new(), false),
            (wire((-1.0, 2.0), tip), BTreeSet::new(), false),
            (wire((-1.0, 2.0), (3.0, 2.0)), junction, false),
        ] {
            let span = wire_span(&wire).unwrap();
            assert!(close_to_body(body, span));
            assert_eq!(
                ordinary_attachment(&wire, span, &geometry, body, &dots, &outline),
                exempt
            );
        }
    }

    #[test]
    fn the_unused_demorgan_body_does_not_count_toward_clearance() {
        let tree = copperpour_sexp::parse_sexp(include_str!(
            "../../../copperpour-core/tests/fixtures/wire_end_junctions_kicad10.kicad_sch"
        ))
        .unwrap();
        // The standard 74LS00 body reaches x=194.2934; its De Morgan
        // body reaches x=194.31. The wire clears only the active body.
        let wires = [wire((194.68, 100.33), (194.68, 102.87))];
        assert_eq!(
            WireHazards::measure(&tree, &wires).counts()[1],
            (CLEARANCE, 0)
        );
    }

    #[test]
    fn straight_outline_edges_follow_the_active_symbol_drawing() {
        let tree = copperpour_sexp::parse_sexp(include_str!(
            "../../../copperpour-core/tests/fixtures/region_cleanup_kicad10/crowded/crowded.kicad_sch"
        ))
        .unwrap();
        let library = tree.find("lib_symbols").unwrap().find_all("symbol");
        let instances: Vec<_> = tree
            .find_all("symbol")
            .into_iter()
            .filter_map(symbol_instance)
            .collect();
        for (reference, segment, overlaps) in [
            ("U1", wire((121.92, 81.28), (132.08, 81.28)), true),
            ("#PWR01", wire((106.68, 76.2), (119.38, 76.2)), false),
            ("#PWR01", wire((119.38, 76.2), (119.38, 73.66)), true),
        ] {
            let instance = instances
                .iter()
                .find(|symbol| symbol.reference == reference)
                .unwrap();
            let library = find_lib_symbol(&library, instance).unwrap();
            assert_eq!(
                outline_edges(library, instance, 1)
                    .iter()
                    .any(|edge| collinear_overlap(&segment, edge)),
                overlaps,
                "{reference}"
            );
        }
    }
}
