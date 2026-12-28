//! Wire routing between pins and points, with obstacle/overlap guards.

use super::common::saved_wire_point;
use super::pin_contact::can_confirm_pin_contact;
use super::pin_contact::contact_references_agree;
use super::pin_contact::kicad_reads_symbol_angle;
use super::pin_contact::placed_pin_definition;
use super::wires::Routed;
use super::wires::insert_wire_with_exits;
use super::wires::insert_wire_with_uuids;
use crate::mcp::protocol::CallToolResult;
use crate::tools::NamedPin;
use crate::tools::sch_connectivity::{
    COINCIDENT_TOLERANCE as TOLERANCE, NetGraph, drawn_net_graph_for, schematic_mm,
    schematic_pin_endpoint, schematic_point,
};
use crate::tools::sch_layout_score::{WireCrossings, collinear_overlap};
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::{
    geometry::round6,
    parser::parse_sexp,
    schematic::{
        SymbolBounds, SymbolGeometry, Wire, extract_buses, extract_junctions, extract_wires,
        find_lib_symbol, symbol_body_style, symbol_geometry_for_body_style, symbol_instance,
    },
    text_bounds::{LabelRatios, TextExtent, text_extents},
};
use std::collections::HashSet;

pub(crate) enum ConnectionRefusal {
    ZeroLengthSegment,
    UnprovenContact,
    PinNotPlaced,
    MissedPin,
    RepeatedSavedPosition(String),
    UnsupportedSavedOrientation(String),
    Unsafe(Vec<String>),
    /// The straight wire, or both elbows, are taken; no detour was tried.
    Blocked(Vec<String>),
}

impl ConnectionRefusal {
    pub(crate) fn reasons(self) -> Vec<String> {
        match self {
            Self::ZeroLengthSegment => vec!["KiCad would read a zero-length wire segment".into()],
            Self::UnprovenContact => vec![
                "the pin tips coincide, but contact cannot be confirmed for an electrically \
                 unconnected or unresolved pin"
                    .into(),
            ],
            Self::PinNotPlaced => {
                vec!["the requested pin position is not verified in its placed body style".into()]
            }
            Self::MissedPin => {
                vec!["KiCad would read a wire end away from its requested pin".into()]
            }
            Self::RepeatedSavedPosition(reference) => {
                vec![format!(
                    "{reference} has more than one saved position record"
                )]
            }
            Self::UnsupportedSavedOrientation(reference) => vec![format!(
                "{reference} has a saved symbol angle KiCad cannot load"
            )],
            Self::Unsafe(reasons) | Self::Blocked(reasons) => reasons,
        }
    }

    /// What a caller that could have asked for a detour is told.
    pub(crate) fn detour_hint(&self) -> Option<&'static str> {
        matches!(self, Self::Blocked(_)).then_some(
            "detour: true also tries three-leg routes around the obstacles. None was tried here.",
        )
    }

    pub(super) fn result(self, operation: &str, hint: Option<&str>) -> CallToolResult {
        let reasons = match self {
            Self::Unsafe(reasons) | Self::Blocked(reasons) => {
                return route_blocked_with(operation, reasons, hint);
            }
            other => other.reasons(),
        };
        let message = format!("{operation} did not draw a wire: {}", reasons.join("; "));
        CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::PlanBlocked {
                operation: operation.into(),
                reasons,
            },
            message,
        )
    }
}

pub(crate) enum PinRoute {
    Drawn(Routed),
    AlreadyConnected { x: f64, y: f64 },
}

/// The first placed symbol whose saved position or angle KiCad would not load as
/// our pin lookups read it.
pub(super) fn unreadable_placement(tree: &copperpour_sexp::SexpNode) -> Option<ConnectionRefusal> {
    for symbol in tree.find_all("symbol") {
        let positions = symbol.find_all("at");
        // KiCad reads every record and uses the last; our pin lookups use the first.
        if positions.len() > 1 {
            // The position can be unreadable even when the reference is intact.
            let reference = symbol
                .property_value("Reference")
                .filter(|reference| !reference.is_empty())
                .or_else(|| symbol.find_str("uuid"))
                .unwrap_or("A placed symbol");
            return Some(ConnectionRefusal::RepeatedSavedPosition(reference.into()));
        }
        if !kicad_reads_symbol_angle(positions.first().copied()) {
            let reference = copperpour_sexp::schematic::symbol_instance(symbol)
                .map_or_else(|| "A placed symbol".into(), |instance| instance.reference);
            return Some(ConnectionRefusal::UnsupportedSavedOrientation(reference));
        }
    }
    None
}

pub(crate) fn route_between_pins<'a>(
    content: &str,
    tree: &copperpour_sexp::SexpNode,
    from: &NamedPin,
    to: &NamedPin,
    detour: bool,
    label_ratios: LabelRatios,
    instance_paths: impl FnOnce() -> Option<&'a [String]>,
) -> anyhow::Result<Result<PinRoute, ConnectionRefusal>> {
    let (Some(from_definition), Some(to_definition)) = (
        placed_pin_definition(tree, from),
        placed_pin_definition(tree, to),
    ) else {
        return Ok(Err(ConnectionRefusal::PinNotPlaced));
    };
    let (from_tip, to_tip) = (
        schematic_pin_endpoint(&from.pin, from.t),
        schematic_pin_endpoint(&to.pin, to.t),
    );
    let touching = from_tip == to_tip;
    if touching
        && (!can_confirm_pin_contact(&from_definition, &from.pin.number)
            || !can_confirm_pin_contact(&to_definition, &to.pin.number)
            || !contact_references_agree(&from_definition, &to_definition, instance_paths))
    {
        return Ok(Err(ConnectionRefusal::UnprovenContact));
    }
    // Preserve unverified-contact refusals, but check the whole sheet before
    // reporting verified contact or drawing a route.
    if let Some(refusal) = unreadable_placement(tree) {
        return Ok(Err(refusal));
    }
    if touching {
        let (x, y) = from_tip;
        return Ok(Ok(PinRoute::AlreadyConnected { x, y }));
    }
    // Keep the planner and its unrelated-net guard on the same geometry.
    // Do not move a wire end to reach a pin the current planner models differently.
    let (from_raw, to_raw) = (from.endpoint(), to.endpoint());
    if saved_wire_point(from_raw) != from_tip || saved_wire_point(to_raw) != to_tip {
        return Ok(Err(ConnectionRefusal::MissedPin));
    }
    let options = RouteOptions {
        verify_saved_pins: true,
        detour,
        stop_at_wires: true,
        label_ratios,
    };
    let routed = route_on_sheet(content, tree, from_raw, to_raw, options, |_| true)?;
    Ok(routed.map(PinRoute::Drawn))
}

/// Route a straight wire when aligned, otherwise try the two elbows in order
/// of readability, stopping at wires already drawn to either point. Each
/// candidate still goes through T-junction detection and can join only the two
/// endpoints' own nets (#887).
///
/// The inner `Err` holds one reason per bend in horizontal-first, vertical-first
/// order, or why no candidate could be drawn or checked.
pub(crate) fn route_between(
    content: &str,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    label_ratios: LabelRatios,
) -> anyhow::Result<Result<Routed, ConnectionRefusal>> {
    let tree = parse_sexp(content)?;
    let options = RouteOptions {
        stop_at_wires: true,
        label_ratios,
        ..Default::default()
    };
    route_on_sheet(content, &tree, (x1, y1), (x2, y2), options, |_| true)
}

pub(crate) fn route_between_where(
    content: &str,
    from: (f64, f64),
    to: (f64, f64),
    label_ratios: LabelRatios,
    allows_path: impl Fn(&[(f64, f64)]) -> bool,
) -> anyhow::Result<Result<Routed, ConnectionRefusal>> {
    let tree = parse_sexp(content)?;
    let options = RouteOptions {
        label_ratios,
        ..Default::default()
    };
    route_on_sheet(content, &tree, from, to, options, allows_path)
}

#[derive(Clone, Copy, Default)]
pub(super) struct RouteOptions {
    verify_saved_pins: bool,
    /// Rank three-leg routes with the straight wire or the elbows.
    detour: bool,
    /// End a route at the first wire already drawn to its far end, and start it
    /// at the last one drawn to its near end.
    stop_at_wires: bool,
    /// Where the project places the labels a route should keep clear of.
    label_ratios: LabelRatios,
}

type Path = Vec<(f64, f64)>;

/// A route to try. `bend` is its place in the refusal's reasons, for the routes
/// that have one.
struct Candidate {
    bend: Option<usize>,
    name: &'static str,
    path: Path,
}

pub(super) fn route_on_sheet(
    content: &str,
    before: &copperpour_sexp::SexpNode,
    from: (f64, f64),
    to: (f64, f64),
    options: RouteOptions,
    allows_path: impl Fn(&[(f64, f64)]) -> bool,
) -> anyhow::Result<Result<Routed, ConnectionRefusal>> {
    let (start, end) = (saved_wire_point(from), saved_wire_point(to));
    let same_x = start.0 == end.0;
    let same_y = start.1 == end.1;
    let aligned = route_uses_straight_wire(from, to);
    // Either elbow has a zero-length leg when just one axis collapses.
    if (same_x && same_y) || (!aligned && (same_x || same_y)) {
        return Ok(Err(ConnectionRefusal::ZeroLengthSegment));
    }
    // Keep the straight-route planner's orthogonal-only preflight.
    if aligned && !same_x && !same_y {
        return Ok(Err(ConnectionRefusal::Unsafe(vec![
            "cannot check what a diagonal straight route would join; align its endpoints in saved coordinates".into(),
        ])));
    }
    let guard = if options.verify_saved_pins {
        RouteGuard::for_saved_pins(before, from, to)
    } else {
        RouteGuard::new(before, from, &[to])
    };
    let Some(mut guard) = guard else {
        return Ok(Err(ConnectionRefusal::Unsafe(vec![format!(
            "cannot check what the route would join: {}",
            crate::tools::UNRESOLVED_PIN_GEOMETRY
        )])));
    };
    guard.kicad_11 = Some(Box::new(guard.in_kicad_11(before)));
    // No route can be checked on such a sheet, a detour included.
    let checkable = !extract_wires(before).iter().any(is_near_axis_diagonal);
    let detour = options.detour && checkable;
    let ends = options
        .stop_at_wires
        .then(|| DrawnEnds::new(before, start, end));
    let stop_at_wires = |path: &Path| ends.as_ref().and_then(|ends| ends.shorten(path));

    let mut candidates = Vec::new();
    let mut refused = Vec::new();
    for (bend, (name, path)) in route_paths(from, to).into_iter().enumerate() {
        if !allows_path(&path) {
            refused.push((bend, format!("{name} route overlaps a retained wire")));
            continue;
        }
        // The whole route stays a candidate, in case the shortened one is refused.
        candidates.extend(stop_at_wires(&path).map(|path| Candidate {
            bend: None,
            name,
            path,
        }));
        candidates.push(Candidate {
            bend: Some(bend),
            name,
            path,
        });
    }
    let clutter = SheetClutter::new(before, options.label_ratios);
    let bounds = if detour {
        SymbolGeometry::envelope
    } else {
        symbol_body
    };
    if detour {
        candidates.extend(clear_detours(before, start, end, stop_at_wires));
    }
    candidates.sort_by_cached_key(|candidate| {
        // Whole micrometres, so equal lengths tie and keep the order above.
        let length = candidate
            .path
            .windows(2)
            .map(|leg| (leg[1].0 - leg[0].0).hypot(leg[1].1 - leg[0].1))
            .sum::<f64>();
        let score = clutter.score(&candidate.path, bounds);
        // Going around a crossing costs a straight wire more than the crossing does.
        let keep = candidate.name == "straight" && score.0 == 0;
        (!keep, score, (length * 1000.0).round() as i64)
    });
    for Candidate { bend, name, path } in candidates {
        match guard.draw(content, before, &format!("{name} route"), path, end)? {
            Ok(mut routed) => {
                let crossed = clutter.symbols_crossed(&routed.path, symbol_body);
                routed.symbols_crossed = crossed.map(str::to_owned).collect();
                routed.symbols_crossed.sort_unstable();
                routed.symbols_crossed.dedup();
                return Ok(Ok(routed));
            }
            Err(reason) => refused.extend(bend.map(|bend| (bend, reason))),
        }
    }
    refused.sort_by_key(|&(bend, _)| bend);
    let mut refused: Vec<_> = refused.into_iter().map(|(_, reason)| reason).collect();
    if checkable && !options.detour {
        return Ok(Err(ConnectionRefusal::Blocked(refused)));
    }
    if detour {
        refused.push(format!(
            "no three-leg detour within {} mm of either pin avoids other nets and existing wires",
            fmt_f64(f64::from(DETOUR_STEPS) * DETOUR_STEP)
        ));
    }
    Ok(Err(ConnectionRefusal::Unsafe(refused)))
}

/// The wires already drawn to each end of a route. Islands KiCad joins by name
/// alone count as separate.
struct DrawnEnds {
    from: Vec<[(i64, i64); 2]>,
    to: Vec<[(i64, i64); 2]>,
}

impl DrawnEnds {
    fn new(before: &copperpour_sexp::SexpNode, from: (f64, f64), to: (f64, f64)) -> Self {
        let wires = extract_wires(before);
        let labels = copperpour_sexp::schematic::extract_labels(before);
        let mut graph = drawn_net_graph_for(before, &wires, &labels);
        let (from, to) = (graph.root_at(from.0, from.1), graph.root_at(to.0, to.1));
        let mut drawn_to = |root| {
            wires
                .iter()
                .filter(|wire| graph.root_at(wire.x1, wire.y1) == root)
                .map(|wire| wire.ends().map(|(x, y)| schematic_point(x, y)))
                .filter(|[a, b]| a.0 == b.0 || a.1 == b.1)
                .collect()
        };
        Self {
            from: drawn_to(from),
            to: drawn_to(to),
        }
    }

    /// The part of `path` between the wires drawn to its two ends, or `None` when
    /// it meets none on the way or nothing would be left to draw.
    fn shorten(&self, path: &[(f64, f64)]) -> Option<Path> {
        let saved = path.iter().map(|&point| saved_wire_point(point));
        let points: Vec<_> = saved.map(|(x, y)| schematic_point(x, y)).collect();
        let span = |a: (i64, i64), b: (i64, i64)| (a.0 - b.0).abs() + (a.1 - b.1).abs();
        // Where the path touches the wires: how far along it, and the point.
        let touches = |wires: &[[(i64, i64); 2]]| {
            let mut touches = Vec::new();
            let mut walked = 0;
            for leg in points.windows(2) {
                let clamp = |p: (i64, i64), [a, b]: [(i64, i64); 2]| {
                    let within = |p: i64, a: i64, b: i64| p.clamp(a.min(b), a.max(b));
                    (within(p.0, a.0, b.0), within(p.1, a.1, b.1))
                };
                for &wire in wires {
                    let near = clamp(leg[0], wire);
                    let far = clamp(leg[1], wire);
                    for at in [near, far] {
                        if clamp(at, [leg[0], leg[1]]) == at {
                            touches.push((walked + span(leg[0], at), at));
                        }
                    }
                }
                walked += span(leg[0], leg[1]);
            }
            (touches, walked)
        };
        let (at_end, length) = touches(&self.to);
        let stop = at_end.into_iter().min();
        let (stop_at, _) = stop.unwrap_or((length, points[points.len() - 1]));
        let (at_start, _) = touches(&self.from);
        let start = at_start.into_iter().filter(|&(at, _)| at < stop_at).max();
        let (start_at, _) = start.unwrap_or((0, points[0]));
        if start_at == 0 && stop_at == length {
            return None;
        }
        let mut walked = 0;
        let mut shortened = vec![start.map_or(path[0], |(_, at)| schematic_mm(at))];
        for (leg, &corner) in points.windows(2).zip(&path[1..]) {
            walked += span(leg[0], leg[1]);
            if start_at < walked && walked < stop_at {
                shortened.push(corner);
            }
        }
        shortened.push(stop.map_or(path[path.len() - 1], |(_, at)| schematic_mm(at)));
        (start_at < stop_at).then_some(shortened)
    }
}

/// Detour lanes sit on whole grid steps from either end, this many each way.
const DETOUR_STEP: f64 = 1.27;
const DETOUR_STEPS: i32 = 8;

/// Every three-leg route whose middle leg runs along a lane near `from` or
/// `to`: at most 64, since each end has 16 lanes on each axis. The lanes through
/// the ends are left out: they are the elbows or the straight wire.
fn detour_paths(from: (f64, f64), to: (f64, f64)) -> Vec<Vec<(f64, f64)>> {
    let lanes = |a: f64, b: f64| {
        let mut lanes = Vec::new();
        for step in 1..=DETOUR_STEPS {
            let offset = f64::from(step) * DETOUR_STEP;
            for lane in [a - offset, a + offset, b - offset, b + offset] {
                let lane = saved_wire_point((lane, lane)).0;
                if lane != a && lane != b && !lanes.contains(&lane) {
                    lanes.push(lane);
                }
            }
        }
        lanes
    };
    let mut paths = Vec::new();
    if from.0 != to.0 {
        paths.extend(
            lanes(from.1, to.1)
                .into_iter()
                .map(|y| vec![from, (from.0, y), (to.0, y), to]),
        );
    }
    if from.1 != to.1 {
        paths.extend(
            lanes(from.0, to.0)
                .into_iter()
                .map(|x| vec![from, (x, from.1), (x, to.1), to]),
        );
    }
    paths
}

/// The [`detour_paths`], and their shortened versions, that lie along no wire or
/// bus. KiCad 11 joins overlapping wires. KiCad 10 keeps them apart with nothing
/// to show it, as does the net graph the guard reads, so the guard would let them
/// through.
fn clear_detours(
    before: &copperpour_sexp::SexpNode,
    from: (f64, f64),
    to: (f64, f64),
    shorten: impl Fn(&Path) -> Option<Path>,
) -> impl Iterator<Item = Candidate> {
    let mut drawn = extract_wires(before);
    drawn.extend(extract_buses(before));
    detour_paths(from, to)
        .into_iter()
        .flat_map(move |path| [shorten(&path), Some(path)])
        .flatten()
        .filter(move |path| {
            !path.windows(2).any(|ends| {
                let leg = Wire {
                    x1: ends[0].0,
                    y1: ends[0].1,
                    x2: ends[1].0,
                    y2: ends[1].1,
                    uuid: None,
                };
                drawn.iter().any(|wire| collinear_overlap(&leg, wire))
            })
        })
        .map(|path| Candidate {
            bend: None,
            name: "detour",
            path,
        })
}

pub(super) type RoutePaths = Vec<(&'static str, Vec<(f64, f64)>)>;

/// The straight wire, or both elbows with the clearer one first.
pub(crate) fn ordered_route_paths(
    tree: &copperpour_sexp::SexpNode,
    from: (f64, f64),
    to: (f64, f64),
    label_ratios: LabelRatios,
) -> RoutePaths {
    let mut bends = route_paths(from, to);
    let clutter = SheetClutter::new(tree, label_ratios);
    bends.sort_by_cached_key(|(_, path)| clutter.score(path, symbol_body));
    bends
}

pub(super) fn route_uses_straight_wire(from: (f64, f64), to: (f64, f64)) -> bool {
    (from.0 - to.0).abs() < TOLERANCE || (from.1 - to.1).abs() < TOLERANCE
}

pub(super) fn is_near_axis_diagonal(wire: &Wire) -> bool {
    let from = (wire.x1, wire.y1);
    let to = (wire.x2, wire.y2);
    let a = crate::tools::sch_connectivity::schematic_point(from.0, from.1);
    let b = crate::tools::sch_connectivity::schematic_point(to.0, to.1);
    route_uses_straight_wire(from, to) && a.0 != b.0 && a.1 != b.1
}

pub(crate) fn route_paths(from: (f64, f64), to: (f64, f64)) -> RoutePaths {
    if route_uses_straight_wire(from, to) {
        vec![("straight", vec![from, to])]
    } else {
        vec![
            ("horizontal-first", vec![from, (to.0, from.1), to]),
            ("vertical-first", vec![from, (from.0, to.1), to]),
        ]
    }
}

/// Dots only points exactly on the route: a T of other wires close to it would
/// be joined by its dot.
pub(crate) fn draw_route(content: &str, points: &[(f64, f64)]) -> String {
    points.windows(2).fold(content.to_owned(), |c, leg| {
        let tree = parse_sexp(&c).ok();
        let exits = tree.as_ref().map(crate::tools::junction_exit_points);
        let new_uuid = copperpour_sexp::writer::new_uuid;
        let exits = exits.unwrap_or_default();
        insert_wire_with_uuids(c, tree.as_ref(), &exits, leg[0], leg[1], true, new_uuid)
    })
}

pub(crate) fn draw_route_with_drawn_pins(
    content: &str,
    points: &[(f64, f64)],
) -> anyhow::Result<String> {
    let tree = parse_sexp(content)?;
    let pins = crate::tools::drawn_symbol_pins(&tree)
        .ok_or_else(|| anyhow::anyhow!(crate::tools::UNRESOLVED_PIN_GEOMETRY))?;
    let exits = crate::tools::junction_exits(
        &pins,
        copperpour_sexp::schematic::extract_sheet_pins(&tree),
        crate::tools::sch_connectivity::bus_entry_wire_ends(
            &tree,
            &copperpour_sexp::schematic::extract_buses(&tree),
            crate::tools::sch_connectivity::COINCIDENT_TOLERANCE,
        ),
    );
    let mut content = content.to_owned();
    for leg in points.windows(2) {
        let tree = parse_sexp(&content)?;
        content = insert_wire_with_exits(content, Some(&tree), &exits, leg[0], leg[1]);
    }
    Ok(content)
}

fn symbol_body(symbol: &SymbolGeometry) -> Option<SymbolBounds> {
    symbol.body
}

/// What a route can cross on a sheet.
struct SheetClutter {
    symbols: Vec<(String, SymbolGeometry)>,
    texts: Vec<TextExtent>,
    wires: WireCrossings,
}

impl SheetClutter {
    fn new(tree: &copperpour_sexp::SexpNode, label_ratios: LabelRatios) -> Self {
        let libraries = tree
            .find("lib_symbols")
            .map(|node| node.find_all("symbol"))
            .unwrap_or_default();
        let symbols = tree
            .find_all("symbol")
            .into_iter()
            .filter_map(|placed| {
                let instance = symbol_instance(placed)?;
                let library = find_lib_symbol(&libraries, &instance)?;
                let style = symbol_body_style(placed);
                let geometry = symbol_geometry_for_body_style(library, &instance, style)?;
                Some((instance.reference, geometry))
            })
            .collect();
        Self {
            symbols,
            texts: text_extents(tree, label_ratios),
            wires: WireCrossings::new(tree),
        }
    }

    /// The symbols whose `bounds` the route enters, by the body interior and
    /// outward pin-tip rule of `check_schematic_overlaps`.
    fn symbols_crossed<'a>(
        &'a self,
        path: &[(f64, f64)],
        bounds: fn(&SymbolGeometry) -> Option<SymbolBounds>,
    ) -> impl Iterator<Item = &'a str> {
        let path = written(path);
        self.symbols
            .iter()
            .filter(move |(_, symbol)| {
                bounds(symbol).is_some_and(|body| {
                    path.windows(2).any(|leg| {
                        body.segment_enters(leg[0], leg[1])
                            && !symbol.wire_leaves_pin(leg[0], leg[1])
                    })
                })
            })
            .map(|(reference, _)| reference.as_str())
    }

    /// The symbols whose `bounds` a route enters, then the text runs and then the
    /// wires it crosses.
    fn score(
        &self,
        path: &[(f64, f64)],
        bounds: fn(&SymbolGeometry) -> Option<SymbolBounds>,
    ) -> (usize, usize, usize) {
        let symbols = self.symbols_crossed(path, bounds).count();
        let path = written(path);
        let texts = self
            .texts
            .iter()
            .filter(|text| {
                let bounds = text.wire_crossing_bounds();
                path.windows(2)
                    .any(|leg| bounds.segment_enters(leg[0], leg[1]))
            })
            .count();
        (symbols, texts, self.wires.count(&path))
    }
}

/// The coordinates `format_wire` will write.
fn written(path: &[(f64, f64)]) -> Path {
    path.iter().map(|&(x, y)| (round6(x), round6(y))).collect()
}

/// The refusal for a route that [`route_between`] could not draw.
pub(crate) fn route_blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
    route_blocked_with(operation, reasons, None)
}

fn route_blocked_with(operation: &str, reasons: Vec<String>, hint: Option<&str>) -> CallToolResult {
    let mut message = format!(
        "{operation} refuses to draw a wire that joins another net: {}",
        reasons.join("; ")
    );
    if let Some(hint) = hint {
        message = format!("{message}. {hint}");
    }
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons,
        },
        message,
    )
}

/// What a sheet held before a wire from `from`, built once for every bend or
/// direction tried. Wire ends are not terminals: a net is joined through what it
/// carries, and a net of bare wires has nothing to short.
pub(crate) struct RouteGuard {
    /// The nets at `from` and `also`, and those of any wire one lies on: a route
    /// ending mid-span is dotted there, so tapping a wire is the caller's ask.
    allowed: Vec<crate::tools::sch_connectivity::NetRoot>,
    a: (f64, f64),
    /// What sits at each point, in sheet order, so one join is reported once.
    terminals: Vec<Terminal>,
    /// The same guard with KiCad 11's joins, for drawing a route.
    kicad_11: Option<Box<RouteGuard>>,
    /// Join pins and wire ends to a wire they lie on without a dot.
    joins_undotted: bool,
    /// Named-pin routes use the selected pin functions to derive power drivers.
    saved_pins: Option<crate::tools::PlacedPinsByReference>,
}

#[derive(Clone)]
pub(super) struct Terminal {
    at: (f64, f64),
    descs: Vec<String>,
    root: crate::tools::sch_connectivity::NetRoot,
    /// ` on net X`, or empty when nothing names the net.
    net: String,
}

impl RouteGuard {
    /// `None` when a placed symbol's pins cannot be resolved: the guard would
    /// not see them, and a route over them would join them unchecked.
    pub(crate) fn new(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
    ) -> Option<Self> {
        let pins = crate::tools::resolved_placed_pins_by_reference(before)?;
        Some(Self::with_pins(before, from, also, pins, None, false))
    }

    pub(crate) fn for_drawn_pins(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
    ) -> Option<Self> {
        let pins = crate::tools::drawn_symbol_pins(before)?;
        Some(Self::with_pins(before, from, also, pins, None, false))
    }

    /// A split starts on an existing electrical root, not on every wire
    /// crossing that point. Adding a junction must not connect another root.
    pub(in crate::tools) fn for_drawn_anchor(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
    ) -> Option<Self> {
        let mut guard = Self::for_drawn_pins(before, from, &[])?;
        // `with_pins` lists the root at `from` first.
        guard.allowed.truncate(1);
        Some(guard)
    }

    fn for_saved_pins(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        to: (f64, f64),
    ) -> Option<Self> {
        let pins = crate::tools::drawn_pins_for_power_drivers(before)
            .into_iter()
            .collect::<Option<_>>()?;
        Some(Self::with_pins(before, from, &[to], pins, None, true))
    }

    pub(super) fn for_power(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
        power_net: &str,
    ) -> Self {
        Self::with_pins(
            before,
            from,
            also,
            crate::tools::sch_pin_contacts::clearance_pin_inventory(before).0,
            Some(power_net),
            false,
        )
    }

    fn with_pins(
        before: &copperpour_sexp::SexpNode,
        from: (f64, f64),
        also: &[(f64, f64)],
        pins: crate::tools::PlacedPinsByReference,
        power_net: Option<&str>,
        saved: bool,
    ) -> Self {
        use crate::tools::sch_connectivity::{
            net_graph_for, saved_route_net_graph, schematic_point, schematic_point_on_wire,
        };
        use copperpour_sexp::schematic::{LabelKind, extract_sheet_pins};
        let labels = Self::labels(before, saved);
        let wires = extract_wires(before);
        let mut graph = if saved {
            saved_route_net_graph(before, &wires, &labels, &pins)
        } else {
            net_graph_for(before, &wires, &labels)
        };

        let mut terminals: Vec<Terminal> = Vec::new();
        let mut index: std::collections::HashMap<(i64, i64), usize> = Default::default();
        let mut push = |at: (f64, f64), desc: String| match index.get(&schematic_point(at.0, at.1))
        {
            Some(&i) => terminals[i].descs.push(desc),
            None => {
                let root = graph.root_at(at.0, at.1);
                let net = graph
                    .name_of_root(root)
                    .map(|n| format!(" on net {n}"))
                    .unwrap_or_default();
                index.insert(schematic_point(at.0, at.1), terminals.len());
                terminals.push(Terminal {
                    at,
                    descs: vec![desc],
                    root,
                    net,
                });
            }
        };
        for (inst, pins) in &pins {
            for (pin, t) in pins {
                push(
                    schematic_pin_endpoint(pin, *t),
                    format!("{} pin {}", inst.reference, pin.number),
                );
            }
        }
        // Named-pin routing gets its electrical drivers from the effective
        // placed pins. Keep the saved power marks in diagnostics as well.
        let power_marks = if saved {
            crate::tools::sch_connectivity::saved_power_labels(before)
        } else {
            Vec::new()
        };
        for label in labels.iter().chain(&power_marks) {
            let kind = match label.kind {
                LabelKind::NetLabel => "label",
                LabelKind::GlobalLabel => "global label",
                LabelKind::HierarchicalLabel => "hierarchical label",
                LabelKind::PowerSymbol => "power symbol",
            };
            push((label.x, label.y), format!("{kind} {}", label.net));
        }
        for at in extract_sheet_pins(before) {
            push(at, "a sheet pin".into());
        }

        let ends: Vec<_> = std::iter::once(from)
            .chain(also.iter().copied())
            .map(saved_wire_point)
            .collect();
        let mut allowed: Vec<_> = ends.iter().map(|p| graph.root_at(p.0, p.1)).collect();
        if power_net.is_none() {
            for w in &wires {
                if ends.iter().any(|&p| schematic_point_on_wire(p, w)) {
                    allowed.push(graph.root_at(w.x1, w.y1));
                }
            }
        }
        allowed.extend(
            labels
                .iter()
                .filter(|l| Some(l.net.as_str()) == power_net)
                .map(|l| graph.root_at(l.x, l.y)),
        );
        RouteGuard {
            allowed,
            a: ends[0],
            terminals,
            kicad_11: None,
            joins_undotted: false,
            saved_pins: saved.then_some(pins),
        }
    }

    /// This guard for the sheet `before` as KiCad 11 connects it.
    fn in_kicad_11(&self, before: &copperpour_sexp::SexpNode) -> Self {
        let mut guard = RouteGuard {
            allowed: Vec::new(),
            a: self.a,
            terminals: self.terminals.clone(),
            kicad_11: None,
            joins_undotted: true,
            saved_pins: self.saved_pins.clone(),
        };
        let mut graph = guard.graph(before, &extract_wires(before));
        let mut root = |(x, y): (f64, f64)| graph.root_at(x, y);
        guard.allowed = self
            .allowed
            .iter()
            .map(|&old| root(schematic_mm(old)))
            .collect();
        for terminal in &mut guard.terminals {
            terminal.root = root(terminal.at);
        }
        guard
    }

    fn labels(
        tree: &copperpour_sexp::SexpNode,
        saved: bool,
    ) -> Vec<copperpour_sexp::schematic::Label> {
        if saved {
            // The saved graph derives power drivers from their actual pin tips.
            copperpour_sexp::schematic::extract_labels(tree)
        } else {
            crate::tools::sch_connectivity::saved_net_labels(tree)
        }
    }

    /// Draw `points`, a route to `to`, on the sheet `before` was parsed from, or
    /// say what the `candidate` route would join.
    fn draw(
        &self,
        content: &str,
        before: &copperpour_sexp::SexpNode,
        candidate: &str,
        points: Vec<(f64, f64)>,
        to: (f64, f64),
    ) -> anyhow::Result<Result<Routed, String>> {
        let routed = draw_route(content, &points);
        let after = parse_sexp(&routed)?;
        if let Some(reason) = self.refusal_in(candidate, &after) {
            return Ok(Err(reason));
        }
        let kicad_11 = self.kicad_11.as_ref();
        if let Some(reason) = kicad_11.and_then(|guard| guard.refusal_in(candidate, &after)) {
            let why = "in KiCad 11, which needs no junction dot";
            return Ok(Err(format!("{reason} {why}")));
        }
        // A route that stops at a wire needs a dot there, and the writer leaves one
        // out beside an existing dot KiCad 10 reads as another point. Two islands of
        // one name are not joined by it.
        let drawn_ends = [points[0], points[points.len() - 1]].map(saved_wire_point);
        if drawn_ends != [self.a, to] {
            let labels = copperpour_sexp::schematic::extract_labels(&after);
            let mut graph = drawn_net_graph_for(&after, &extract_wires(&after), &labels);
            if graph.root_at(self.a.0, self.a.1) != graph.root_at(to.0, to.1) {
                return Ok(Err(format!("the {candidate} would not reach its end")));
            }
        }
        // A sheet can hold wires and dots after the ones the writer inserts. New
        // wires have fresh UUIDs, and no dot is written where one already was.
        let old_wires: HashSet<_> = extract_wires(before).into_iter().map(|w| w.uuid).collect();
        let mut wires = extract_wires(&after);
        wires.retain(|wire| !old_wires.contains(&wire.uuid));
        let old_junctions = extract_junctions(before);
        let mut junctions = extract_junctions(&after);
        junctions.retain(|dot| !old_junctions.contains(dot));
        Ok(Ok(Routed {
            content: routed,
            path: points,
            wires,
            junctions,
            symbols_crossed: Vec::new(),
        }))
    }

    /// Why the `candidate` sheet in `after` is refused, or `None` when its
    /// geometry can be checked and it joins no foreign terminals.
    pub(crate) fn refusal(&self, candidate: &str, after: &str) -> anyhow::Result<Option<String>> {
        Ok(self.refusal_in(candidate, &parse_sexp(after)?))
    }

    pub(super) fn refusal_in(
        &self,
        candidate: &str,
        after: &copperpour_sexp::SexpNode,
    ) -> Option<String> {
        match self.checked_foreign_joins(after) {
            Ok(joined) => (!joined.is_empty())
                .then(|| format!("the {candidate} would join {}", joined.join(", "))),
            Err(reason) => Some(format!("the {candidate} {reason}")),
        }
    }

    fn checked_foreign_joins(
        &self,
        after: &copperpour_sexp::SexpNode,
    ) -> Result<Vec<String>, &'static str> {
        let wires = extract_wires(after);
        // The route writer and its junction checks are not qualified for
        // almost-orthogonal wires. Do not clear a route on these sheets.
        if wires.iter().any(is_near_axis_diagonal) {
            return Err("cannot be checked on a sheet with a near-axis diagonal wire");
        }
        Ok(self.foreign_joins_with_wires(after, &wires))
    }

    /// Cleanup apply needs individual terminal diagnostics. An uncheckable
    /// route must also return a reason so it cannot be cleared for writing.
    pub(crate) fn foreign_joins(&self, after: &copperpour_sexp::SexpNode) -> Vec<String> {
        self.checked_foreign_joins(after)
            .unwrap_or_else(|reason| vec![format!("the cleanup route {reason}")])
    }

    /// Each point whose items `after` puts on `a`'s net although they were on
    /// no allowed net before.
    fn foreign_joins_with_wires(
        &self,
        after: &copperpour_sexp::SexpNode,
        wires: &[Wire],
    ) -> Vec<String> {
        let mut graph = self.graph(after, wires);
        let routed = graph.root_at(self.a.0, self.a.1);
        self.terminals
            .iter()
            .filter(|t| !self.allowed.contains(&t.root) && graph.root_at(t.at.0, t.at.1) == routed)
            .map(|t| {
                format!(
                    "{} at ({}, {}){}",
                    t.descs.join(" and "),
                    fmt_f64(t.at.0),
                    fmt_f64(t.at.1),
                    t.net
                )
            })
            .collect()
    }

    fn graph(&self, sheet: &copperpour_sexp::SexpNode, wires: &[Wire]) -> NetGraph {
        use crate::tools::sch_connectivity::{net_graph_for, saved_route_net_graph};
        let labels = Self::labels(sheet, self.saved_pins.is_some());
        let mut graph = match &self.saved_pins {
            Some(pins) => saved_route_net_graph(sheet, wires, &labels, pins),
            None => net_graph_for(sheet, wires, &labels),
        };
        if self.joins_undotted {
            graph.join_undotted(self.terminals.iter().map(|t| t.at), wires);
        }
        graph
    }
}

#[cfg(test)]
mod clean_route_tests;
#[cfg(test)]
mod coincident_route_tests;
#[cfg(test)]
mod detour_tests;
#[cfg(test)]
mod diagonal_route_join_tests;
#[cfg(test)]
mod near_miss_tests;
#[cfg(test)]
mod saved_route_power_tests;
