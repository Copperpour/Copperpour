//! Build the Rust DSN boundary from the board's `Edge.Cuts`, as KiCad's
//! `BuildBoardPolygonOutlines` does (`pcbnew/convert_shape_list_to_polygon.cpp` at 10.0.8):
//! the board's shapes and its footprints' are chained into loops, a footprint's closed
//! loop that has a pad outside it is a hole, and the outline is the one loop that is left.

mod geometry;

use super::{
    DEFAULT_OUTLINE_ARC_ERROR_UM, ExportRefusal, I64_UPPER_EXCLUSIVE, MAX_OUTLINE_ARC_SEGMENTS,
    NativeExportOnly, UM_PER_MM, finite_number, project_rule_mm,
};
use anyhow::{Context, Result, anyhow, bail};
use copperpour_ipc::builders::mm_to_nm;
use copperpour_ipc::transform::rotate_point;
use copperpour_sexp::SexpNode;
use copperpour_sexp::board::{footprint_placement, footprint_reference_str};
use geometry::{clipped_area, first_self_intersection, loops_meet, point_inside};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::Path;

/// A board coordinate in nanometres, `y` down.
type Nm = (i64, i64);
/// A DSN coordinate in micrometres, `y` up.
type Um = (i64, i64);

/// How far apart two ends may be and still join, 0.01 mm: `DEFAULT_CHAINING_EPSILON_MM`
/// (`pcbnew/board.h:92`), which `BOARD::BOARD` sets (`board.cpp:111`). Nothing at 10.0.8
/// calls `SetOutlinesChainingEpsilon`, so no saved file changes it.
const CHAINING_EPSILON_NM: i64 = 10_000;

/// A coordinate in nanometres must stay below this so that turning it and adding a
/// footprint's position cannot overflow an `i64`.
const NM_LIMIT: f64 = (1_i64 << 60) as f64;

/// How far a chord of a polygon's arc may lie from the arc, in micrometres: KiCad's
/// `ARC_HIGH_DEF` / 5 (`shape_line_chain.cpp:61-66`).
const POLYGON_ARC_ERROR_UM: f64 = 1.0;

/// An area, in square micrometres, below which a pad and a loop only touch.
const MIN_OVERLAP_UM2: f64 = 1e-2;

/// The arc tolerance the saved project sets, or the default without one.
pub(super) fn project_arc_error_um(board_path: &Path) -> Result<f64> {
    let Some((error_mm, label)) = project_rule_mm(board_path, "max_error")? else {
        return Ok(DEFAULT_OUTLINE_ARC_ERROR_UM);
    };
    let error_um = error_mm * UM_PER_MM;
    if !error_um.is_finite() || error_um <= 0.0 {
        bail!("{label} must be a positive finite number");
    }
    Ok(error_um)
}

/// What the Rust DSN carries of the board's shape: the outline, as a closed loop of DSN
/// points, and each hole, as an open one.
#[derive(Debug, PartialEq)]
pub(super) struct Boundary {
    pub(super) outline: Vec<Um>,
    pub(super) holes: Vec<Vec<Um>>,
}

/// One `Edge.Cuts` shape as KiCad holds it once its footprint's placement is applied.
/// `start` and `end` are the ends KiCad's neighbour search sees: a closed shape has them
/// too, wherever the file's shape left them.
#[derive(Clone, Debug)]
struct Shape {
    start: Nm,
    end: Nm,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    Segment,
    Arc {
        mid: Nm,
    },
    Bezier {
        control1: Nm,
        control2: Nm,
    },
    /// `start` is the centre and `end` a point of the circle.
    Circle,
    /// A rectangle from `start` to `end`, with its corner radius.
    Rect {
        radius_nm: i64,
    },
    Polygon(Vec<Nm>),
}

impl Kind {
    fn is_closed(&self) -> bool {
        matches!(self, Kind::Circle | Kind::Rect { .. } | Kind::Polygon(_))
    }
}

/// The arc tolerance, read from the saved project when a curve first needs it.
struct Tolerance<F> {
    read: F,
    value: Option<f64>,
}

impl<F: FnMut() -> Result<f64>> Tolerance<F> {
    fn um(&mut self) -> Result<f64> {
        if let Some(value) = self.value {
            return Ok(value);
        }
        let value = (self.read)()?;
        self.value = Some(value);
        Ok(value)
    }
}

/// A footprint that draws on `Edge.Cuts`: its shapes and the pads KiCad tests them against.
struct Footprint<'a> {
    name: &'a str,
    shapes: Vec<Shape>,
    node: &'a SexpNode,
    placement: Placement,
}

#[derive(Clone, Copy)]
struct Placement {
    at: Nm,
    degrees: f64,
}

impl Placement {
    /// A footprint-local point as KiCad's reader places it (`parsePCB_SHAPE`,
    /// `pcb_io_kicad_sexpr_parser.cpp:3766-3770`; `SetFPRelativePosition` for a pad,
    /// `board_item.cpp:413-424`): turned by the footprint's angle, then moved to its position.
    /// A back-side footprint has no mirror step.
    fn place(self, local: Nm) -> Nm {
        let (x, y) = rotate_point(local.0, local.1, self.degrees);
        (x + self.at.0, y + self.at.1)
    }
}

/// KiCad's `Edge.Cuts` shapes of a board file, as the shapes KiCad reads: the footprints'
/// first, in file order, each as a group, then the board's own.
fn read_shapes(tree: &SexpNode) -> Result<(Vec<Footprint<'_>>, Vec<Shape>)> {
    let mut footprints = Vec::new();
    for footprint in tree.find_all("footprint") {
        let name = footprint_reference_str(footprint).unwrap_or("a footprint");
        let nodes = footprint
            .children()
            .unwrap_or(&[])
            .iter()
            .filter(|node| is_edge_cuts_shape(node, "fp_"))
            .collect::<Vec<_>>();
        if nodes.is_empty() {
            continue;
        }
        if footprint.find("transform").is_some() {
            return Err(outline_refusal(format!(
                "{name} draws Edge.Cuts with a (transform ...) placement, which is not supported"
            )));
        }
        let (x, y, degrees) = footprint_placement(footprint)
            .map_err(|error| anyhow!("{name} draws Edge.Cuts: {error}"))?;
        let at = (
            nm(x, &format!("footprint x of {name}"))?,
            nm(y, &format!("footprint y of {name}"))?,
        );
        let placement = Placement { at, degrees };
        let shapes = nodes
            .into_iter()
            .map(|node| read_shape(node, Some(placement)))
            .collect::<Result<Vec<_>>>()
            .map_err(|error| match error.downcast::<ExportRefusal>() {
                Ok(ExportRefusal::Outline(reason)) => {
                    outline_refusal(format!("{name} draws Edge.Cuts: {reason}"))
                }
                Ok(other) => other.into(),
                Err(error) => match error.downcast::<NativeExportOnly>() {
                    Ok(NativeExportOnly(reason)) => {
                        only_native(format!("{name} draws Edge.Cuts: {reason}"))
                    }
                    Err(error) => error.context(format!("{name} draws Edge.Cuts")),
                },
            })?;
        footprints.push(Footprint {
            name,
            shapes,
            node: footprint,
            placement,
        });
    }
    let own = tree
        .children()
        .unwrap_or(&[])
        .iter()
        .filter(|node| is_edge_cuts_shape(node, "gr_"))
        .map(|node| read_shape(node, None))
        .collect::<Result<Vec<_>>>()?;
    Ok((footprints, own))
}

/// A shape KiCad collects: `PCB_SHAPE_T`, not text, on `Edge.Cuts`.
fn is_edge_cuts_shape(node: &SexpNode, prefix: &str) -> bool {
    node.head().is_some_and(|head| {
        head.strip_prefix(prefix).is_some_and(|kind| {
            matches!(
                kind,
                "line" | "arc" | "circle" | "rect" | "poly" | "curve" | "ellipse" | "ellipse_arc"
            )
        })
    }) && node.find_str("layer") == Some("Edge.Cuts")
}

fn nm(mm: f64, label: &str) -> Result<i64> {
    let mm = finite_number(Some(mm), label)?;
    if (mm * 1_000_000.0).abs() >= NM_LIMIT {
        bail!("{label} is outside the supported coordinate range");
    }
    Ok(mm_to_nm(mm))
}

fn is_cardinal(degrees: f64) -> bool {
    degrees % 90.0 == 0.0
}

/// The shape of `node`, a `gr_` or `fp_` `Edge.Cuts` shape, in nanometres.
fn read_shape(node: &SexpNode, placement: Option<Placement>) -> Result<Shape> {
    let kind = node.head().and_then(|head| head.get(3..)).unwrap_or("");
    let place = |local: Nm| placement.map_or(local, |placement| placement.place(local));
    let point = |tag: &str| -> Result<Nm> {
        let child = node
            .find(tag)
            .with_context(|| format!("Edge.Cuts {kind} has no {tag}"))?;
        xy(child, &format!("Edge.Cuts {kind} {tag}"))
    };
    Ok(match kind {
        "line" => Shape {
            start: place(point("start")?),
            end: place(point("end")?),
            kind: Kind::Segment,
        },
        "arc" => Shape {
            start: place(point("start")?),
            end: place(point("end")?),
            kind: Kind::Arc {
                mid: place(point("mid")?),
            },
        },
        "circle" => Shape {
            start: place(point("center")?),
            end: place(point("end")?),
            kind: Kind::Circle,
        },
        "rect" => {
            let (start, end) = (point("start")?, point("end")?);
            let radius_nm = match node.find("radius") {
                Some(radius) => nm(
                    finite_number(radius.get_f64(1), "Edge.Cuts rectangle radius")?,
                    "Edge.Cuts rectangle radius",
                )?,
                None => 0,
            };
            match placement {
                // A board's rectangle is normalized, a footprint's is not.
                None => Shape {
                    start: (start.0.min(end.0), start.1.min(end.1)),
                    end: (start.0.max(end.0), start.1.max(end.1)),
                    kind: Kind::Rect { radius_nm },
                },
                Some(placement) if is_cardinal(placement.degrees) => Shape {
                    start: place(start),
                    end: place(end),
                    kind: Kind::Rect { radius_nm },
                },
                // KiCad turns a rectangle off the right angles into a polygon when it
                // rotates it, and saves the polygon: a file never holds this.
                Some(_) => {
                    return Err(outline_refusal(
                        "Edge.Cuts rectangle in a footprint turned off the right angles, which \
                         KiCad saves as a polygon",
                    ));
                }
            }
        }
        "poly" => {
            let points = node
                .find("pts")
                .with_context(|| format!("Edge.Cuts {kind} has no pts"))?;
            let mut polygon: Vec<Nm> = Vec::new();
            for child in points.children().unwrap_or(&[]).iter().skip(1) {
                match child.head() {
                    Some("xy") => polygon.push(place(xy(child, "Edge.Cuts polygon point")?)),
                    // KiCad keeps the arc in the polygon and walks it at 1 um, one fifth of
                    // `ARC_HIGH_DEF` (`SHAPE_LINE_CHAIN::Append( aArc )` through
                    // `getArcPolygonizationMaxError`, `shape_line_chain.cpp:61-66` and
                    // `:1616-1619`), whatever the project's `max_error` is.
                    Some("arc") => {
                        let arc = |tag: &str| -> Result<Nm> {
                            let child = child
                                .find(tag)
                                .with_context(|| format!("Edge.Cuts polygon arc has no {tag}"))?;
                            xy(child, &format!("Edge.Cuts polygon arc {tag}"))
                        };
                        let (start, mid, end) = (arc("start")?, arc("mid")?, arc("end")?);
                        let um = |nm: Nm| (nm.0 as f64 / 1000.0, nm.1 as f64 / 1000.0);
                        // `outline_arc_points` takes 0.707 um off its tolerance for the
                        // rounding to the DSN's grid; KiCad's 1 um is the chord's own.
                        let walked = outline_arc_points(
                            um(start),
                            um(mid),
                            um(end),
                            POLYGON_ARC_ERROR_UM + std::f64::consts::FRAC_1_SQRT_2,
                        )?;
                        polygon.push(place(start));
                        polygon.extend(
                            walked[1..walked.len() - 1]
                                .iter()
                                .map(|&(x, y)| place((x * 1000, y * 1000))),
                        );
                        polygon.push(place(end));
                    }
                    _ => {}
                }
            }
            Shape {
                start: (0, 0),
                end: (0, 0),
                kind: Kind::Polygon(polygon),
            }
        }
        "ellipse" | "ellipse_arc" => {
            return Err(only_native(format!(
                "Edge.Cuts {kind}, which only KiCad 11's native Specctra exporter converts"
            )));
        }
        _ => {
            let curve = |tag: &str| -> Result<Nm> {
                let points = node
                    .find("pts")
                    .with_context(|| format!("Edge.Cuts {kind} has no pts"))?;
                let index = ["start", "control1", "control2", "end"]
                    .iter()
                    .position(|name| *name == tag)
                    .unwrap_or(0);
                let child = points
                    .children()
                    .unwrap_or(&[])
                    .get(index + 1)
                    .with_context(|| format!("Edge.Cuts {kind} has no {tag}"))?;
                xy(child, &format!("Edge.Cuts {kind} {tag}"))
            };
            Shape {
                start: place(curve("start")?),
                end: place(curve("end")?),
                kind: Kind::Bezier {
                    control1: place(curve("control1")?),
                    control2: place(curve("control2")?),
                },
            }
        }
    })
}

/// The `(x y)` of a node, in nanometres.
fn xy(node: &SexpNode, label: &str) -> Result<Nm> {
    Ok((
        nm(finite_number(node.get_f64(1), label)?, label)?,
        nm(finite_number(node.get_f64(2), label)?, label)?,
    ))
}

/// A board point as the DSN's whole micrometres, `y` up.
fn um_point(point: Nm) -> Um {
    let round = |value: i64| (value.abs() + 500) / 1000 * value.signum();
    (round(point.0), -round(point.1))
}

/// A board point as the DSN's micrometres, `y` up, unrounded.
fn um_point_f64(point: Nm) -> (f64, f64) {
    (point.0 as f64 / 1000.0, -(point.1 as f64) / 1000.0)
}

fn dist_sq(a: Nm, b: Nm) -> i128 {
    let (dx, dy) = (i128::from(a.0 - b.0), i128::from(a.1 - b.1));
    dx * dx + dy * dy
}

/// `close_enough` (`convert_shape_list_to_polygon.cpp:85-88`).
fn close_enough(a: Nm, b: Nm) -> bool {
    dist_sq(a, b) <= i128::from(CHAINING_EPSILON_NM).pow(2)
}

/// `closer_to_first` (`:99-102`).
fn closer_to_first(reference: Nm, first: Nm, second: Nm) -> bool {
    dist_sq(reference, first) < dist_sq(reference, second)
}

/// The end of `first` that does not join `second` (`free_end`, `:108-119`).
fn free_end(first: &Shape, second: &Shape) -> Nm {
    let gap = |point: Nm| dist_sq(point, second.start).min(dist_sq(point, second.end));
    if gap(first.start) <= gap(first.end) {
        first.end
    } else {
        first.start
    }
}

/// The ends of the shapes, in a grid of cells one chaining epsilon wide, so that the ends
/// within the epsilon of a point are among the nine cells round it. KiCad searches a KD-tree
/// (`convert_shape_list_to_polygon.cpp:192-194`, `:812-813`).
struct Ends {
    cells: HashMap<Nm, Vec<(usize, Nm)>>,
}

impl Ends {
    fn cell(point: Nm) -> Nm {
        (
            point.0.div_euclid(CHAINING_EPSILON_NM),
            point.1.div_euclid(CHAINING_EPSILON_NM),
        )
    }

    /// An end is numbered by its shape and then by start before end.
    fn new(shapes: &[Shape]) -> Self {
        let mut cells: HashMap<Nm, Vec<(usize, Nm)>> = HashMap::new();
        for (index, shape) in shapes.iter().enumerate() {
            for (side, point) in [shape.start, shape.end].into_iter().enumerate() {
                cells
                    .entry(Self::cell(point))
                    .or_default()
                    .push((2 * index + side, point));
            }
        }
        Self { cells }
    }

    /// The ends in the cell of `point` and the eight round it, the only ones a neighbour
    /// strictly nearer than the epsilon can be: a bounded number, whatever the board holds.
    fn nearby(&self, point: Nm) -> impl Iterator<Item = &(usize, Nm)> {
        let (cell_x, cell_y) = Self::cell(point);
        (cell_x - 1..=cell_x + 1)
            .flat_map(move |x| (cell_y - 1..=cell_y + 1).map(move |y| (x, y)))
            .filter_map(|cell| self.cells.get(&cell))
            .flatten()
    }

    /// The nearest shape, other than `shape`, that is not chained yet and has an end strictly
    /// nearer than the chaining epsilon to `point`, nearest end first and the earlier end of a
    /// tie (`findNeighbours`, `:619-650`, which takes ends strictly nearer, as nanoflann does).
    fn free_neighbour(&self, shape: usize, point: Nm, chained: &[bool]) -> Option<usize> {
        let radius_sq = i128::from(CHAINING_EPSILON_NM).pow(2);
        self.nearby(point)
            .filter_map(|&(end, at)| {
                let distance = dist_sq(at, point);
                (distance < radius_sq).then_some((distance, end, end / 2))
            })
            .filter(|&(_, _, owner)| owner != shape && !chained[owner])
            .min()
            .map(|(_, _, owner)| owner)
    }
}

/// A loop of `Edge.Cuts` shapes, or the chain that did not close.
enum Contour {
    /// The closed loop's vertices, the first repeated at the end.
    Closed(Vec<Um>),
    /// The ends of a chain that did not close.
    Open(Nm, Nm),
}

/// KiCad's `doConvertOutlineToPolygon` for the contours (`:796-1043`): each closed shape
/// is a contour of its own, each other shape is chained to the shapes whose ends are within
/// the epsilon, the nearest first, from the first shape not yet chained, forwards and then
/// backwards, and a chain whose ends are within the epsilon is a closed contour.
fn contours(
    shapes: &[Shape],
    tolerance: &mut Tolerance<impl FnMut() -> Result<f64>>,
) -> Result<Vec<Contour>> {
    let ends = Ends::new(shapes);
    let mut chained = vec![false; shapes.len()];
    let mut contours = Vec::new();
    for seed in 0..shapes.len() {
        if chained[seed] {
            continue;
        }
        chained[seed] = true;
        let first = &shapes[seed];
        if first.kind.is_closed() {
            contours.push(checked_loop(close_polygon(&closed_shape(
                first, tolerance,
            )?)?)?);
            continue;
        }
        let mut chain = VecDeque::from([seed]);
        let (mut front, mut back) = (first.start, first.end);
        let mut closed = false;
        for forward in [true, false] {
            if closed {
                break;
            }
            let (mut current, mut prev) = if forward {
                (chain[chain.len() - 1], back)
            } else {
                (chain[0], front)
            };
            loop {
                if let Some(next) = ends.free_neighbour(current, prev, &chained) {
                    chained[next] = true;
                    if forward {
                        chain.push_back(next);
                    } else {
                        chain.push_front(next);
                    }
                    let shape = &shapes[next];
                    prev = if closer_to_first(prev, shape.start, shape.end) {
                        shape.end
                    } else {
                        shape.start
                    };
                    current = next;
                    continue;
                }
                let chain_point = if forward { front } else { back };
                if chain.len() > 1 && close_enough(prev, chain_point) {
                    closed = true;
                }
                if forward {
                    back = prev;
                } else {
                    front = prev;
                }
                break;
            }
        }
        contours.push(chain_contour(shapes, &chain, tolerance)?);
    }
    Ok(contours)
}

/// The contour of a chain of open shapes (`:927-986`, `processShapeSegment`, `:286-390`).
fn chain_contour(
    shapes: &[Shape],
    chain: &VecDeque<usize>,
    tolerance: &mut Tolerance<impl FnMut() -> Result<f64>>,
) -> Result<Contour> {
    let first = &shapes[chain[0]];
    let start = match chain.get(1) {
        Some(&second) => free_end(first, &shapes[second]),
        None => first.start,
    };
    let mut edges: Vec<Vec<Um>> = Vec::new();
    let mut prev = start;
    for &index in chain {
        let shape = &shapes[index];
        match &shape.kind {
            Kind::Segment => {
                let next = if closer_to_first(prev, shape.start, shape.end) {
                    shape.end
                } else {
                    shape.start
                };
                // A segment of no length adds no point (`shape_line_chain.h:538-549`).
                if next != prev {
                    edges.push(vec![um_point(prev), um_point(next)]);
                }
                prev = next;
            }
            Kind::Arc { mid } => {
                if !close_enough(prev, shape.start) && !close_enough(prev, shape.end) {
                    continue;
                }
                let end = if closer_to_first(prev, shape.end, shape.start) {
                    shape.start
                } else {
                    shape.end
                };
                edges.push(outline_arc_points(
                    um_point_f64(prev),
                    um_point_f64(*mid),
                    um_point_f64(end),
                    tolerance.um()?,
                )?);
                prev = end;
            }
            Kind::Bezier { control1, control2 } => {
                let (next, reverse) = if closer_to_first(prev, shape.start, shape.end) {
                    (shape.end, false)
                } else {
                    (shape.start, true)
                };
                let mut points = bezier_points(
                    [
                        um_point_f64(shape.start),
                        um_point_f64(*control1),
                        um_point_f64(*control2),
                        um_point_f64(shape.end),
                    ],
                    tolerance.um()?,
                )?;
                if reverse {
                    points.reverse();
                }
                // KiCad adds the curve's first point unless the chain is already on it.
                let near = if reverse { shape.end } else { shape.start };
                let from = if prev == near { 1 } else { 0 };
                let mut edge = vec![um_point(prev)];
                edge.extend(points[from..].iter().copied());
                edge.dedup();
                edges.push(edge);
                prev = next;
            }
            _ => {}
        }
    }
    if !close_enough(start, prev) {
        return Ok(Contour::Open(start, prev));
    }
    for edge in &mut edges {
        edge.dedup();
    }
    // Fewer than three distinct points, a lone short line among them: KiCad's segments run
    // over each other and it draws the bounding box.
    let distinct: BTreeSet<&Um> = edges.iter().flatten().collect();
    if distinct.len() < 3 {
        return Err(degenerate(
            "an Edge.Cuts loop has fewer than three distinct points",
        ));
    }
    // Three or more, one edge of them under a micrometre: KiCad builds the board.
    if edges.iter().any(|edge| edge.len() < 2) {
        return Err(sub_micrometre("an Edge.Cuts segment or curve"));
    }
    // The last point is the first, as KiCad moves it (`:978`).
    let first_point = edges.first().and_then(|edge| edge.first()).copied();
    if let (Some(first_point), Some(last)) = (first_point, edges.last_mut())
        && let Some(end) = last.last_mut()
    {
        *end = first_point;
    }
    checked_loop(close_outline(edges)?)
}

/// An outline KiCad's exporter replaces with the bounding box of the shapes, which the
/// native export would write in place of the board, so it is a plain error here, as it is
/// for an open outline. KiCad's run shows it for a bow tie and for a stray 0.004 mm line
/// (`specctra_outline_bowtie` and `_stray_line`); the source shows it for a loop of fewer
/// than three distinct points, a rectangle with no area and two edges that retrace each
/// other, which `checkSelfIntersections` (`:517-592`) rejects as it does a segment drawn
/// over another, and the box stands in for what fails (`:1390-1420`).
fn degenerate(what: &str) -> anyhow::Error {
    outline_refusal(format!(
        "unsupported outline: {what}, where KiCad's exporter draws the board's bounding box \
         in place of the board"
    ))
}

/// What KiCad builds as the board's own outline but the DSN's micrometre grid cannot hold,
/// which only its native export writes: a refusal the caller can take over, not a box
/// (`SHAPE_LINE_CHAIN::Append` keeps a point that differs from the last by any amount,
/// `shape_line_chain.h:538-549`).
fn sub_micrometre(what: &str) -> anyhow::Error {
    only_native(format!(
        "unsupported outline: {what} is shorter than the DSN's micrometre, which its grid \
         cannot hold; only KiCad's native Specctra exporter writes this board"
    ))
}

/// `points`, a closed loop with the first vertex repeated at the end, if it has three
/// distinct vertices. A loop of three or more that encloses nothing runs over itself, which
/// `first_self_intersection` finds.
fn checked_loop(points: Vec<Um>) -> Result<Contour> {
    let vertices = &points[..points.len().saturating_sub(1)];
    if vertices.iter().collect::<BTreeSet<_>>().len() < 3 {
        return Err(degenerate(
            "an Edge.Cuts loop has fewer than three distinct points",
        ));
    }
    Ok(Contour::Closed(points))
}

/// The polygon of a closed shape (`processClosedShape`, `:196-284`), in DSN points.
fn closed_shape(
    shape: &Shape,
    tolerance: &mut Tolerance<impl FnMut() -> Result<f64>>,
) -> Result<Vec<Um>> {
    Ok(match &shape.kind {
        Kind::Polygon(points) => points.iter().map(|&point| um_point(point)).collect(),
        Kind::Circle => {
            let radius_nm = (dist_sq(shape.start, shape.end) as f64).sqrt().round();
            circle_points(
                um_point_f64(shape.start),
                radius_nm / 1000.0,
                tolerance.um()?,
            )?
        }
        Kind::Rect { radius_nm } => {
            let (x0, x1) = (
                shape.start.0.min(shape.end.0),
                shape.start.0.max(shape.end.0),
            );
            let (y0, y1) = (
                shape.start.1.min(shape.end.1),
                shape.start.1.max(shape.end.1),
            );
            if x0 == x1 || y0 == y1 {
                return Err(degenerate("an Edge.Cuts rectangle has no area"));
            }
            // ROUNDRECT clamps the radius to half its shorter side
            // (`libs/kimath/src/geometry/roundrect.cpp:60-67`).
            let radius = (*radius_nm).clamp(0, ((x1 - x0).min(y1 - y0)) / 2);
            let corners = if radius == 0 {
                vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
            } else {
                let step = arc_step(radius as f64 / 1000.0, tolerance.um()?)?;
                let count = ((std::f64::consts::FRAC_PI_2 / step).ceil() as usize).max(1);
                if count > MAX_OUTLINE_ARC_SEGMENTS / 4 {
                    return Err(outline_refusal(format!(
                        "unsupported outline: Edge.Cuts rectangle's corner needs more than {} \
                         segments",
                        MAX_OUTLINE_ARC_SEGMENTS / 4
                    )));
                }
                [
                    (x0 + radius, y0 + radius, 180.0),
                    (x1 - radius, y0 + radius, 270.0),
                    (x1 - radius, y1 - radius, 0.0),
                    (x0 + radius, y1 - radius, 90.0),
                ]
                .into_iter()
                .flat_map(|(x, y, from)| {
                    (0..=count).map(move |index| {
                        let angle = (from + 90.0 * index as f64 / count as f64).to_radians();
                        (
                            x + (radius as f64 * angle.cos()).round() as i64,
                            y + (radius as f64 * angle.sin()).round() as i64,
                        )
                    })
                })
                .collect()
            };
            corners.into_iter().map(um_point).collect()
        }
        _ => Vec::new(),
    })
}

/// A closed polygon as the loop `close_outline` walks: consecutive repeats dropped.
fn close_polygon(points: &[Um]) -> Result<Vec<Um>> {
    let mut polygon: Vec<Um> = points.to_vec();
    polygon.dedup();
    while polygon.len() > 1 && polygon.first() == polygon.last() {
        polygon.pop();
    }
    if polygon.len() < 3 {
        return Err(degenerate(
            "an Edge.Cuts shape has fewer than three distinct points",
        ));
    }
    let edges = (0..polygon.len())
        .map(|index| vec![polygon[index], polygon[(index + 1) % polygon.len()]])
        .collect();
    close_outline(edges)
}

/// The loops of one conversion: each loop's vertices, with the first repeated at the end, the
/// number of loops that enclose it.
struct Loops {
    points: Vec<Vec<Um>>,
    depth: Vec<usize>,
}

impl Loops {
    fn len(&self) -> usize {
        self.points.len()
    }

    /// The loop's vertices, without the repeat of the first at the end.
    fn vertices(&self, index: usize) -> &[Um] {
        let points = &self.points[index];
        &points[..points.len() - 1]
    }

    /// Whether the loop `index` encloses `point`.
    fn encloses(&self, index: usize, point: Um) -> bool {
        point_inside(self.vertices(index), point)
    }

    /// Whether loop `index` of `self` meets loop `other` of `others`, a touch included.
    fn meets(&self, index: usize, others: &Loops, other: usize) -> bool {
        loops_meet(self.vertices(index), others.vertices(other))
    }
}

/// What KiCad's `doConvertOutlineToPolygon` makes of `shapes`: the loops, or why it fails.
enum Conversion {
    Loops(Loops),
    Failed(String),
}

fn convert(
    shapes: &[Shape],
    tolerance: &mut Tolerance<impl FnMut() -> Result<f64>>,
) -> Result<Conversion> {
    let contours = contours(shapes, tolerance)?;
    let mut closed = Vec::new();
    for contour in contours {
        match contour {
            Contour::Closed(points) => closed.push(points),
            Contour::Open(a, b) => {
                let degree = |point: Nm| {
                    shapes
                        .iter()
                        .flat_map(|shape| [shape.start, shape.end])
                        .filter(|&end| dist_sq(end, point) < i128::from(CHAINING_EPSILON_NM).pow(2))
                        .count()
                };
                let (point, degree) = if degree(a) <= degree(b) {
                    (a, degree(a))
                } else {
                    (b, degree(b))
                };
                let (x, y) = um_point(point);
                return Ok(Conversion::Failed(format!(
                    "unsupported outline: vertex ({x}, {y}) has degree {degree}, expected 2"
                )));
            }
        }
    }
    let mut loops = Loops {
        points: closed,
        depth: Vec::new(),
    };
    for index in 0..loops.len() {
        for other in 0..index {
            if loops.meets(index, &loops, other) {
                return Err(only_native(
                    "Edge.Cuts loops cross or touch, which KiCad cuts with polygon boolean \
                     operations; only its native Specctra exporter does"
                        .to_string(),
                ));
            }
        }
    }
    loops.depth = (0..loops.len())
        .map(|index| {
            let first = loops.points[index][0];
            (0..loops.len())
                .filter(|&other| other != index && loops.encloses(other, first))
                .count()
        })
        .collect();
    let all = (0..loops.len())
        .map(|index| loops.vertices(index))
        .collect::<Vec<_>>();
    if let Some((x, y)) = first_self_intersection(&all) {
        return Ok(Conversion::Failed(format!(
            "unsupported outline: Edge.Cuts intersects itself at ({x}, {y})"
        )));
    }
    Ok(Conversion::Loops(loops))
}

/// Whether a pad of `footprint` has no copper in `loops`, KiCad's `isCopperOutside`
/// (`:122-155`): the pad's shape, on each layer its padstack names, shares no area with the
/// loops' region. A loop at an even depth adds its area to the region and a loop at an odd
/// depth, a hole of the one around it, takes it away. A pad outside makes the footprint's loop a
/// hole, whichever pads cannot be placed; where none is outside, one that cannot be placed
/// refuses the footprint, the first in the file whatever the order of the others.
fn copper_outside(footprint: &Footprint<'_>, loops: &Loops) -> Result<bool> {
    let regions: Vec<(Vec<(f64, f64)>, f64)> = (0..loops.len())
        .map(|index| {
            let sign = if loops.depth[index].is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            let polygon = loops
                .vertices(index)
                .iter()
                .map(|&(x, y)| (x as f64, y as f64))
                .collect();
            (polygon, sign)
        })
        .collect();
    let mut outside = false;
    let mut refused = None;
    for pad in footprint.node.find_all("pad") {
        let shape = match pad_polygon_um(pad, footprint) {
            Ok(shape) => shape,
            Err(error) => {
                refused.get_or_insert(error);
                continue;
            }
        };
        let overlap: f64 = regions
            .iter()
            .map(|(polygon, sign)| sign * clipped_area(polygon, &shape))
            .sum();
        outside |= overlap <= MIN_OVERLAP_UM2;
    }
    match refused {
        Some(error) if !outside => Err(error),
        _ => Ok(outside),
    }
}

fn only_native(message: String) -> anyhow::Error {
    NativeExportOnly(message).into()
}

fn outline_refusal(message: impl Into<String>) -> anyhow::Error {
    ExportRefusal::Outline(message.into()).into()
}

/// The copper of a pad as a convex polygon, counter-clockwise, in DSN micrometres
/// (`PAD::TransformShapeToPolygon`, `pad.cpp:2637-2740`: the shape and size of the padstack,
/// whatever layers it is on, with the hole not taken out).
fn pad_polygon_um(pad: &SexpNode, footprint: &Footprint<'_>) -> Result<Vec<(f64, f64)>> {
    use std::f64::consts::{FRAC_PI_2, PI, TAU};

    let name = footprint.name;
    let label = format!("a pad of {name}");
    let number = pad.get(1).and_then(SexpNode::as_str).unwrap_or("");
    let shape = pad.get(3).and_then(SexpNode::as_str).unwrap_or("");
    if let Some(mode) = pad
        .find("padstack")
        .map(|padstack| padstack.find_str("mode"))
        && mode != Some("normal")
    {
        return Err(only_native(format!(
            "pad {name}-{number} has a padstack that is not normal, and where it sits \
             against a footprint's Edge.Cuts only KiCad's native Specctra exporter tells"
        )));
    }
    let at = pad
        .find("at")
        .with_context(|| format!("{label} has no (at ...)"))?;
    let position = footprint
        .placement
        .place(xy(at, &format!("{label} position"))?);
    let degrees = finite_number(at.get_f64(3).or(Some(0.0)), &format!("{label} rotation"))?;
    let size = pad
        .find("size")
        .with_context(|| format!("{label} has no size"))?;
    let (width, height) = (
        nm(finite_number(size.get_f64(1), &label)?, &label)? as f64 / 2.0,
        nm(finite_number(size.get_f64(2), &label)?, &label)? as f64 / 2.0,
    );
    let ratio = |tag: &str| -> Result<f64> {
        match pad.find(tag) {
            Some(node) => finite_number(node.get_f64(1), &format!("{label} {tag}")),
            None => Ok(0.0),
        }
    };
    let mut local: Vec<(f64, f64)> = Vec::new();
    match shape {
        "circle" => {
            local.extend((0..32).map(|index| {
                let angle = TAU * f64::from(index) / 32.0;
                (width * angle.cos(), width * angle.sin())
            }));
        }
        "oval" if width == height => {
            local.extend((0..32).map(|index| {
                let angle = TAU * f64::from(index) / 32.0;
                (width * angle.cos(), width * angle.sin())
            }));
        }
        "oval" => {
            let half = width.min(height);
            let (along_x, spine) = (width > height, width.max(height) - half);
            for cap in 0..2 {
                for step in 0..=16 {
                    let angle = PI * f64::from(step) / 16.0 + PI * f64::from(cap) - FRAC_PI_2;
                    let (x, y) = (half * angle.cos(), half * angle.sin());
                    let side = if cap == 0 { spine } else { -spine };
                    local.push(if along_x {
                        (x + side, y)
                    } else {
                        (y, x + side)
                    });
                }
            }
        }
        "rect" | "roundrect" => {
            let least = width.min(height) * 2.0;
            let radius = if shape == "roundrect" {
                least * ratio("roundrect_rratio")?
            } else {
                0.0
            };
            let chamfer = least * ratio("chamfer_ratio")?;
            let chamfered = pad.find("chamfer").map_or_else(Vec::new, |node| {
                node.children()
                    .unwrap_or(&[])
                    .iter()
                    .skip(1)
                    .filter_map(SexpNode::as_str)
                    .collect::<Vec<_>>()
            });
            for (index, (sx, sy, corner)) in [
                (-1.0, -1.0, "top_left"),
                (1.0, -1.0, "top_right"),
                (1.0, 1.0, "bottom_right"),
                (-1.0, 1.0, "bottom_left"),
            ]
            .into_iter()
            .enumerate()
            {
                let cut = if chamfered.contains(&corner) {
                    chamfer
                } else {
                    radius
                };
                let (x, y) = (sx * width, sy * height);
                if cut <= 0.0 {
                    local.push((x, y));
                    continue;
                }
                // Along the edge the traversal arrives on, then along the one it leaves on.
                let (arrive, leave) = if index % 2 == 0 {
                    ((x, y - sy * cut), (x - sx * cut, y))
                } else {
                    ((x - sx * cut, y), (x, y - sy * cut))
                };
                if chamfered.contains(&corner) {
                    local.extend([arrive, leave]);
                } else {
                    let centre = (x - sx * cut, y - sy * cut);
                    let from = (arrive.1 - centre.1).atan2(arrive.0 - centre.0);
                    let to = (leave.1 - centre.1).atan2(leave.0 - centre.0);
                    let mut sweep = (to - from).rem_euclid(TAU);
                    if sweep > PI {
                        sweep -= TAU;
                    }
                    local.extend((0..=6).map(|step| {
                        let angle = from + sweep * f64::from(step) / 6.0;
                        (centre.0 + cut * angle.cos(), centre.1 + cut * angle.sin())
                    }));
                }
            }
        }
        other => {
            return Err(only_native(format!(
                "pad {name}-{number} has shape '{other}', and where it sits against a \
                 footprint's Edge.Cuts only KiCad's native Specctra exporter tells"
            )));
        }
    }
    // KiCad writes the shape's offset inside the pad's drill, `(drill ... (offset x y))`, for
    // a pad without a hole as well (`pcb_io_kicad_sexpr.cpp:1722-1743`), and turns it with the
    // pad (`PAD::ShapePos`, `pad.cpp:1586-1598`).
    let offset = match pad.find("drill").and_then(|drill| drill.find("offset")) {
        Some(offset) => xy(offset, &format!("{label} offset"))?,
        None => (0, 0),
    };
    let (offset_x, offset_y) = rotate_point(offset.0, offset.1, degrees);
    let mut polygon: Vec<(f64, f64)> = local
        .into_iter()
        .map(|(x, y)| {
            let (x, y) = rotate_point(x.round() as i64, y.round() as i64, degrees);
            let (x, y) = (x + position.0 + offset_x, y + position.1 + offset_y);
            (x as f64 / 1000.0, -(y as f64) / 1000.0)
        })
        .collect();
    let area: f64 = polygon
        .iter()
        .enumerate()
        .map(|(index, &(x, y))| {
            let (next_x, next_y) = polygon[(index + 1) % polygon.len()];
            x * next_y - next_x * y
        })
        .sum();
    if area < 0.0 {
        polygon.reverse();
    }
    Ok(polygon)
}

/// The board's boundary: its outline and its holes, as KiCad builds them.
///
/// Each footprint's shapes are chained alone first; the loops of one that closes make a
/// hole when it has a pad outside them or draws more than one outline, and otherwise stay
/// with the rest, as do the shapes of one that does not close. The shapes that are left,
/// the footprints' and the board's, are chained into the loops, an outline and what lies
/// inside it (`BuildBoardPolygonOutlines`, `:1309-1445`). `max_error_um` reads the arc
/// tolerance, once, when a curve is flattened.
///
/// KiCad stands in the bounding box where it finds no outline (`:1390-1420`) and writes
/// each outline it finds as a path of the boundary (`specctra_export.cpp:1019-1038`);
/// here no outline is refused, and so is more than one.
pub(super) fn board_boundary(
    tree: &SexpNode,
    max_error_um: impl FnMut() -> Result<f64>,
) -> Result<Boundary> {
    let mut tolerance = Tolerance {
        read: max_error_um,
        value: None,
    };
    let (footprints, own) = read_shapes(tree)?;
    let mut shapes: Vec<Shape> = Vec::new();
    let mut cutouts: Vec<Loops> = Vec::new();
    for footprint in &footprints {
        // Shapes that make no loops of their own, whatever the reason, stay with the rest
        // (`:1343-1365`); the board's pass refuses them if they still make none.
        if let Ok(Conversion::Loops(loops)) = convert(&footprint.shapes, &mut tolerance) {
            let outlines = loops
                .depth
                .iter()
                .filter(|depth| depth.is_multiple_of(2))
                .count();
            if outlines > 1 || copper_outside(footprint, &loops)? {
                cutouts.push(loops);
                continue;
            }
        }
        shapes.extend(footprint.shapes.iter().cloned());
    }
    shapes.extend(own);
    if shapes.is_empty() {
        return Err(outline_refusal(format!(
            "unsupported outline: no Edge.Cuts shapes{}",
            if cutouts.is_empty() {
                ""
            } else {
                ", only the footprints' cut-outs"
            }
        )));
    }
    let board = match convert(&shapes, &mut tolerance)? {
        Conversion::Loops(loops) => loops,
        Conversion::Failed(reason) => return Err(outline_refusal(reason)),
    };
    // KiCad subtracts the cut-outs from the outline (`:1440-1441`). Where no loop meets
    // another, a loop stays when the region on its two sides differs.
    let sets: Vec<&Loops> = std::iter::once(&board).chain(&cutouts).collect();
    for (index, set) in sets.iter().enumerate() {
        for other in &sets[..index] {
            for a in 0..set.len() {
                for b in 0..other.len() {
                    if set.meets(a, other, b) {
                        return Err(only_native(
                            "an Edge.Cuts loop of a footprint's cut-out meets the board's \
                             outline or another cut-out, which KiCad cuts with polygon \
                             boolean operations; only its native Specctra exporter does"
                                .to_string(),
                        ));
                    }
                }
            }
        }
    }
    let inside = |set: usize, point: Um| {
        !(0..sets[set].len())
            .filter(|&other| sets[set].encloses(other, point))
            .count()
            .is_multiple_of(2)
    };
    // The loops that stay, each as its set and its place in it.
    let mut kept: Vec<(usize, usize)> = Vec::new();
    for (set, loops) in sets.iter().enumerate() {
        for index in 0..loops.len() {
            let point = loops.vertices(index)[0];
            let masked = (1..sets.len())
                .filter(|&other| other != set)
                .any(|other| inside(other, point));
            if !masked && (set == 0 || inside(0, point)) {
                kept.push((set, index));
            }
        }
    }
    let mut outline = None;
    let mut holes = Vec::new();
    for (position, &(set, index)) in kept.iter().enumerate() {
        let first = sets[set].vertices(index)[0];
        let depth = kept
            .iter()
            .enumerate()
            .filter(|&(other, &(other_set, other_index))| {
                other != position && sets[other_set].encloses(other_index, first)
            })
            .count();
        if !depth.is_multiple_of(2) {
            holes.push(sets[set].vertices(index).to_vec());
        } else if outline.replace(sets[set].points[index].clone()).is_some() {
            return Err(only_native(
                "unsupported outline: Edge.Cuts contains more than one loop, which KiCad's \
                 native Specctra exporter writes as one boundary path each"
                    .to_string(),
            ));
        }
    }
    Ok(Boundary {
        outline: outline
            .ok_or_else(|| outline_refusal("unsupported outline: Edge.Cuts leaves no outline"))?,
        holes,
    })
}

/// The angle one chord of radius `radius_um` may span within `max_error_um`, the 0.707 um
/// allowance covering the rounding of the points to the DSN's grid.
fn arc_step(radius_um: f64, max_error_um: f64) -> Result<f64> {
    let chord_error_um = max_error_um - std::f64::consts::FRAC_1_SQRT_2;
    if !chord_error_um.is_finite() || chord_error_um <= 0.0 {
        return Err(outline_refusal(
            "unsupported outline: board max_error is smaller than the DSN coordinate resolution",
        ));
    }
    Ok(if chord_error_um >= radius_um {
        std::f64::consts::PI
    } else {
        2.0 * (1.0 - chord_error_um / radius_um).acos()
    })
}

/// A circle as a polygon that contains it, from its +x point, its corners no more than
/// `max_error_um` outside it once rounded to the grid. KiCad's own corners lie outside the
/// circle too (the `holes` fixture's circle of 3 mm radius: 55 corners, the first written again
/// at the end, 3000.000 to 3002.585 um from its centre), so a circle that is a hole keeps its
/// whole area out of the router's reach.
fn circle_points(centre: (f64, f64), radius_um: f64, max_error_um: f64) -> Result<Vec<Um>> {
    let allowance_um = max_error_um - std::f64::consts::FRAC_1_SQRT_2;
    if !allowance_um.is_finite() || allowance_um <= 0.0 {
        return Err(outline_refusal(
            "unsupported outline: board max_error is smaller than the DSN coordinate resolution",
        ));
    }
    // The corners move out by `margin_um`, so that a chord whose corners the grid moves in
    // still passes outside the circle; the rest of the allowance is the corner's excess.
    let margin_um = (allowance_um / 2.0).min(std::f64::consts::FRAC_1_SQRT_2);
    let excess_um = allowance_um - margin_um;
    // A corner of radius r / cos(step / 2) is `excess_um` out at the widest step.
    let step = 2.0 * (radius_um / (radius_um + excess_um)).acos();
    let count = ((std::f64::consts::TAU / step).ceil() as usize).max(3);
    if count > MAX_OUTLINE_ARC_SEGMENTS {
        return Err(outline_refusal(format!(
            "unsupported outline: Edge.Cuts circle needs more than {MAX_OUTLINE_ARC_SEGMENTS} segments"
        )));
    }
    let corner_um = radius_um / (std::f64::consts::PI / count as f64).cos() + margin_um;
    (0..count)
        .map(|index| {
            let angle = std::f64::consts::TAU * index as f64 / count as f64;
            Ok((
                round_um_i64(centre.0 + corner_um * angle.cos())?,
                round_um_i64(centre.1 + corner_um * angle.sin())?,
            ))
        })
        .collect()
}

/// A cubic curve flattened into chords that stay within `max_error_um` of it, by halving
/// it until the control points of each half lie within three quarters of that of its chord:
/// a cubic stays within three quarters of its control points' distance from the chord.
fn bezier_points(control: [(f64, f64); 4], max_error_um: f64) -> Result<Vec<Um>> {
    let tolerance = max_error_um - std::f64::consts::FRAC_1_SQRT_2;
    if !tolerance.is_finite() || tolerance <= 0.0 {
        return Err(outline_refusal(
            "unsupported outline: board max_error is smaller than the DSN coordinate resolution",
        ));
    }
    let from_chord = |point: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length_sq = dx * dx + dy * dy;
        let t = if length_sq == 0.0 {
            0.0
        } else {
            (((point.0 - a.0) * dx + (point.1 - a.1) * dy) / length_sq).clamp(0.0, 1.0)
        };
        (point.0 - a.0 - t * dx).hypot(point.1 - a.1 - t * dy)
    };
    let middle = |a: (f64, f64), b: (f64, f64)| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let mut points = vec![control[0]];
    // Each half lies a quarter as far from its chord, so the halving ends within
    // log4(distance / tolerance) levels, under thirty for any coordinate the range allows,
    // and the point cap bounds how many leaves it makes.
    let mut pending = vec![control];
    while let Some(curve) = pending.pop() {
        let flat = 0.75
            * from_chord(curve[1], curve[0], curve[3])
                .max(from_chord(curve[2], curve[0], curve[3]))
            <= tolerance;
        if flat {
            points.push(curve[3]);
            if points.len() > MAX_OUTLINE_ARC_SEGMENTS {
                return Err(outline_refusal(format!(
                    "unsupported outline: Edge.Cuts curve needs more than {MAX_OUTLINE_ARC_SEGMENTS} segments"
                )));
            }
            continue;
        }
        let (ab, bc, cd) = (
            middle(curve[0], curve[1]),
            middle(curve[1], curve[2]),
            middle(curve[2], curve[3]),
        );
        let (abc, bcd) = (middle(ab, bc), middle(bc, cd));
        let split = middle(abc, bcd);
        pending.push([split, bcd, cd, curve[3]]);
        pending.push([curve[0], ab, abc, split]);
    }
    let mut rounded = points
        .into_iter()
        .map(|(x, y)| Ok((round_um_i64(x)?, round_um_i64(y)?)))
        .collect::<Result<Vec<Um>>>()?;
    rounded.dedup();
    Ok(rounded)
}

/// Walk `edges` into one closed loop, or say why they are not one.
fn close_outline(mut edges: Vec<Vec<(i64, i64)>>) -> Result<Vec<(i64, i64)>> {
    // Two edges are enough for a D-shaped board (one line, one arc). The chain that made
    // the edges is closed, so every vertex has an even degree: more than two is a loop
    // that passes through a vertex twice, and the enclosed-area check after the walk
    // refuses two edges that only retrace each other.
    if edges.is_empty() {
        return Err(outline_refusal("unsupported outline: no Edge.Cuts edges"));
    }

    // Stable edge order makes the chosen direction deterministic even when
    // KiCad serializes the outline primitives in a different order.
    edges.sort_by(|left, right| {
        let canonical = |points: &[(i64, i64)]| {
            let forward = points.to_vec();
            let reverse = points.iter().rev().copied().collect::<Vec<_>>();
            if forward <= reverse { forward } else { reverse }
        };
        canonical(left).cmp(&canonical(right))
    });

    let mut adjacency: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for (index, points) in edges.iter().enumerate() {
        let start = *points.first().context("outline edge has no points")?;
        let end = *points.last().context("outline edge has no points")?;
        adjacency.entry(start).or_default().push(index);
        adjacency.entry(end).or_default().push(index);
    }
    for (point, incident_edges) in &mut adjacency {
        incident_edges.sort_unstable();
        if incident_edges.len() > 2 {
            // KiCad builds a loop that passes through a vertex twice: its segments share
            // an end, which `checkSelfIntersections` lets pass (`libs/kimath/src/geometry/seg.cpp:407-413`).
            return Err(only_native(format!(
                "unsupported outline: Edge.Cuts passes through vertex ({}, {}) {} times, which \
                 KiCad builds as a pinched outline; only its native Specctra exporter writes it",
                point.0,
                point.1,
                incident_edges.len() / 2
            )));
        }
        if incident_edges.len() != 2 {
            return Err(outline_refusal(format!(
                "unsupported outline: vertex ({}, {}) has degree {}, expected 2",
                point.0,
                point.1,
                incident_edges.len()
            )));
        }
    }

    let start = *adjacency.keys().next().context("outline has no vertices")?;
    let mut ordered = vec![start];
    let mut current = start;
    let mut used_edges = BTreeSet::new();
    loop {
        let edge_index = adjacency[&current]
            .iter()
            .copied()
            .find(|index| !used_edges.contains(index))
            .ok_or_else(|| {
                outline_refusal("unsupported outline: Edge.Cuts is not one closed loop")
            })?;
        used_edges.insert(edge_index);
        let points = &edges[edge_index];
        let directed = if points.first() == Some(&current) {
            points.clone()
        } else if points.last() == Some(&current) {
            points.iter().rev().copied().collect()
        } else {
            return Err(outline_refusal(
                "unsupported outline: Edge.Cuts edge is disconnected",
            ));
        };
        ordered.extend(directed.into_iter().skip(1));
        current = *ordered.last().context("outline has no points")?;
        if current == start {
            break;
        }
    }
    if used_edges.len() != edges.len() {
        return Err(outline_refusal(
            "unsupported outline: Edge.Cuts contains more than one loop",
        ));
    }
    // Two straight lines between the same two points, or one arc drawn twice,
    // walk back over themselves: the loop is closed but encloses nothing.
    if edges.len() == 2 {
        let doubled_area: i128 = ordered
            .windows(2)
            .map(|edge| {
                i128::from(edge[0].0) * i128::from(edge[1].1)
                    - i128::from(edge[1].0) * i128::from(edge[0].1)
            })
            .sum();
        if doubled_area == 0 {
            return Err(degenerate("two Edge.Cuts edges enclose no area"));
        }
    }
    Ok(ordered)
}

/// Flatten a KiCad three-point arc into chords that stay within the board's
/// `max_error`. A 0.707 µm allowance covers rounding the board's input points
/// to the exporter’s micrometre coordinate grid.
pub(super) fn outline_arc_points(
    start: (f64, f64),
    mid: (f64, f64),
    end: (f64, f64),
    max_error_um: f64,
) -> Result<Vec<(i64, i64)>> {
    use std::f64::consts::{PI, TAU};

    if start == end || start == mid || mid == end {
        return Err(outline_refusal(
            "unsupported outline: Edge.Cuts arc has coincident points",
        ));
    }
    let (bx, by) = (mid.0 - start.0, mid.1 - start.1);
    let (cx, cy) = (end.0 - start.0, end.1 - start.1);
    let cross = bx * cy - by * cx;
    let span = bx.hypot(by).max(cx.hypot(cy)).max((cx - bx).hypot(cy - by));
    if !cross.is_finite() || cross.abs() <= f64::EPSILON * span * span * 16.0 {
        return Err(outline_refusal(
            "unsupported outline: Edge.Cuts arc points are collinear",
        ));
    }

    // Circumcentre relative to start; using local coordinates avoids loss of
    // precision for boards whose origin is far from the outline.
    let b2 = bx * bx + by * by;
    let c2 = cx * cx + cy * cy;
    let ux = (cy * b2 - by * c2) / (2.0 * cross);
    let uy = (bx * c2 - cx * b2) / (2.0 * cross);
    let radius = ux.hypot(uy);
    if !radius.is_finite() || radius <= 0.0 {
        return Err(outline_refusal(
            "unsupported outline: Edge.Cuts arc has no finite radius",
        ));
    }

    let angle = |x: f64, y: f64| (y - uy).atan2(x - ux);
    let start_angle = angle(0.0, 0.0);
    let to_mid = (angle(bx, by) - start_angle).rem_euclid(TAU);
    let to_end = (angle(cx, cy) - start_angle).rem_euclid(TAU);
    let sweep = if to_mid <= to_end {
        to_end
    } else {
        to_end - TAU
    };
    let chord_error_um = max_error_um - std::f64::consts::FRAC_1_SQRT_2;
    if !chord_error_um.is_finite() || chord_error_um <= 0.0 {
        return Err(outline_refusal(
            "unsupported outline: board max_error is smaller than the DSN coordinate resolution",
        ));
    }
    let max_step = if chord_error_um >= radius {
        PI
    } else {
        2.0 * (1.0 - chord_error_um / radius).acos()
    };
    if !max_step.is_finite() || max_step <= 0.0 {
        return Err(outline_refusal(
            "unsupported outline: board max_error cannot represent an Edge.Cuts arc",
        ));
    }
    let segment_count = (sweep.abs() / max_step).ceil().max(1.0) as usize;
    if segment_count > MAX_OUTLINE_ARC_SEGMENTS {
        return Err(outline_refusal(format!(
            "unsupported outline: Edge.Cuts arc needs more than {MAX_OUTLINE_ARC_SEGMENTS} segments"
        )));
    }

    let mut points = Vec::with_capacity(segment_count + 1);
    let start_point = (round_um_i64(start.0)?, round_um_i64(start.1)?);
    let end_point = (round_um_i64(end.0)?, round_um_i64(end.1)?);
    points.push(start_point);
    for index in 1..segment_count {
        let theta = start_angle + sweep * index as f64 / segment_count as f64;
        let point = (
            round_um_i64(start.0 + ux + radius * theta.cos())?,
            round_um_i64(start.1 + uy + radius * theta.sin())?,
        );
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    if points.last() != Some(&end_point) {
        points.push(end_point);
    }
    if points.len() < 2 {
        return Err(sub_micrometre("an Edge.Cuts arc"));
    }
    Ok(points)
}

fn round_um_i64(value_um: f64) -> Result<i64> {
    let rounded = value_um.round();
    // `i64::MAX as f64` rounds up to 2^63, so the upper bound is exclusive.
    if !rounded.is_finite() || rounded < i64::MIN as f64 || rounded >= I64_UPPER_EXCLUSIVE {
        return Err(outline_refusal(
            "unsupported outline: flattened Edge.Cuts arc exceeds coordinate range",
        ));
    }
    Ok(rounded as i64)
}

pub(super) fn closed_outline(outline: &[(i64, i64)]) -> Vec<(i64, i64)> {
    outline.iter().chain(outline.first()).copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MM: i64 = 1_000_000;

    fn segment(from: (i64, i64), to: (i64, i64)) -> Shape {
        Shape {
            start: (from.0 * MM, from.1 * MM),
            end: (to.0 * MM, to.1 * MM),
            kind: Kind::Segment,
        }
    }

    fn tolerance() -> Tolerance<impl FnMut() -> Result<f64>> {
        Tolerance {
            read: || Ok(5.0),
            value: None,
        }
    }

    /// The grid finds the neighbour a scan of every end does: the nearest end strictly
    /// within the epsilon, the earlier end of a tie, and not an end of the shape itself or
    /// of one chained already.
    #[test]
    fn the_end_grid_finds_what_a_scan_of_every_end_finds() {
        let mut shapes = Vec::new();
        let mut state = 12_345_u64;
        let mut next = |limit: i64| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as i64) % limit
        };
        // Ends in a 60 um square, so that many lie within the 10 um epsilon of each other,
        // some on the same nanometre and some across the grid's cell lines.
        for _ in 0..200 {
            let start = (next(60_000) - 30_000, next(60_000) - 30_000);
            let end = (next(60_000) - 30_000, next(60_000) - 30_000);
            shapes.push(Shape {
                start,
                end,
                kind: Kind::Segment,
            });
        }
        let ends = Ends::new(&shapes);
        let mut chained = vec![false; shapes.len()];
        for index in (0..shapes.len()).step_by(7) {
            chained[index] = true;
        }
        for shape in 0..shapes.len() {
            for point in [
                shapes[shape].start,
                shapes[shape].end,
                (0, 0),
                (9_999, -9_999),
            ] {
                let scanned = shapes
                    .iter()
                    .enumerate()
                    .flat_map(|(owner, shape)| {
                        [(shape.start, 2 * owner), (shape.end, 2 * owner + 1)]
                    })
                    .filter_map(|(at, end)| {
                        let distance = dist_sq(at, point);
                        (distance < i128::from(CHAINING_EPSILON_NM).pow(2)).then_some((
                            distance,
                            end,
                            end / 2,
                        ))
                    })
                    .filter(|&(_, _, owner)| owner != shape && !chained[owner])
                    .min()
                    .map(|(_, _, owner)| owner);
                assert_eq!(
                    ends.free_neighbour(shape, point, &chained),
                    scanned,
                    "{shape} at {point:?}"
                );
            }
        }
    }

    /// The ends a lookup looks at are those of the nine cells round it, a number that does
    /// not grow with the board: at each end of an outline of twenty thousand segments.
    #[test]
    fn the_end_grid_looks_at_a_bounded_number_of_ends() {
        let ring: Vec<Shape> = (0..20_000_i64)
            .map(|index| {
                let at = |step: i64| {
                    let angle = std::f64::consts::TAU * step as f64 / 20_000.0;
                    (
                        (100_000_000.0 * angle.cos()).round() as i64,
                        (100_000_000.0 * angle.sin()).round() as i64,
                    )
                };
                Shape {
                    start: at(index),
                    end: at(index + 1),
                    kind: Kind::Segment,
                }
            })
            .collect();
        let ends = Ends::new(&ring);
        let most = ring
            .iter()
            .flat_map(|shape| [shape.start, shape.end])
            .map(|point| ends.nearby(point).count())
            .max()
            .unwrap();
        // Each end belongs to two shapes and the segments are 31 um long, the cells 10 um wide.
        assert!(most <= 8, "{most} ends looked at");
    }

    /// An end exactly one epsilon away is not a neighbour, and one a nanometre inside it is,
    /// across a cell line of the grid as well as within a cell.
    #[test]
    fn a_neighbour_is_strictly_inside_the_epsilon() {
        for base in [0, 5_000, 10_000 - 1, -3] {
            let shapes = [
                segment((0, 0), (1, 0)),
                Shape {
                    start: (base, 0),
                    end: (base, MM),
                    kind: Kind::Segment,
                },
            ];
            let ends = Ends::new(&shapes);
            let chained = [false; 2];
            let point = (base - CHAINING_EPSILON_NM, 0);
            assert_eq!(ends.free_neighbour(0, point, &chained), None, "{base}");
            let point = (base - CHAINING_EPSILON_NM + 1, 0);
            assert_eq!(ends.free_neighbour(0, point, &chained), Some(1), "{base}");
        }
    }

    /// KiCad takes the neighbour of an end among every shape's ends, a closed shape's too,
    /// and a closed shape has none of its own to chain on: a polygon's ends are the board's
    /// origin, and so a line that ends there is chained to it. The polygon adds no edge, so
    /// the chain closes without it, and the polygon is no loop of its own.
    #[test]
    fn a_closed_shape_is_a_chain_neighbour_by_its_ends_and_adds_no_edge() {
        let triangle = [
            segment((10, 0), (0, 0)),
            segment((10, 0), (10, 10)),
            segment((10, 10), (0, 0)),
        ];
        let polygon = Shape {
            start: (0, 0),
            end: (0, 0),
            kind: Kind::Polygon(vec![
                (50 * MM, 50 * MM),
                (60 * MM, 50 * MM),
                (60 * MM, 60 * MM),
            ]),
        };
        let shapes = [
            triangle[0].clone(),
            polygon.clone(),
            triangle[1].clone(),
            triangle[2].clone(),
        ];
        let built = contours(&shapes, &mut tolerance()).unwrap();
        assert_eq!(built.len(), 1);
        let Contour::Closed(points) = &built[0] else {
            panic!("the triangle did not close");
        };
        assert_eq!(points.len(), 4, "{points:?}");
        // The same shapes without the polygon close the same triangle.
        let plain = contours(&triangle, &mut tolerance()).unwrap();
        let Contour::Closed(plain_points) = &plain[0] else {
            panic!("the triangle did not close");
        };
        assert_eq!(plain_points.len(), 4);
    }

    /// An arc whose ends are neither within the epsilon of where the chain is, which only a
    /// chain through a closed shape's ends can reach, is skipped as KiCad skips it
    /// (`processShapeSegment`'s `SHAPE_T::ARC` case, `:927-986`).
    #[test]
    fn an_arc_far_from_the_chain_is_skipped() {
        let far_arc = Shape {
            start: (100 * MM, 100 * MM),
            end: (110 * MM, 100 * MM),
            kind: Kind::Arc {
                mid: (105 * MM, 95 * MM),
            },
        };
        let shapes = [
            segment((0, 0), (10, 0)),
            far_arc,
            segment((10, 0), (10, 10)),
            segment((10, 10), (0, 0)),
        ];
        let chain = VecDeque::from([0, 1, 2, 3]);
        let Contour::Closed(points) = chain_contour(&shapes, &chain, &mut tolerance()).unwrap()
        else {
            panic!("the triangle did not close");
        };
        assert_eq!(points.len(), 4, "{points:?}");
    }

    /// A board's rectangle is read with its corners in order, a footprint's as it is drawn
    /// (placed): its start and end are where a chain meets it.
    #[test]
    fn a_board_rectangle_is_normalized_and_a_footprints_is_not() {
        let node = copperpour_sexp::parse_sexp(
            "(gr_rect (start 130 70) (end 80 30) (layer \"Edge.Cuts\"))",
        )
        .unwrap();
        let board = read_shape(&node, None).unwrap();
        assert_eq!(
            (board.start, board.end),
            ((80 * MM, 30 * MM), (130 * MM, 70 * MM))
        );
        let footprint = copperpour_sexp::parse_sexp(
            "(fp_rect (start 30 20) (end -30 -20) (layer \"Edge.Cuts\"))",
        )
        .unwrap();
        let placement = Placement {
            at: (100 * MM, 50 * MM),
            degrees: 180.0,
        };
        let placed = read_shape(&footprint, Some(placement)).unwrap();
        assert_eq!(
            (placed.start, placed.end),
            ((70 * MM, 30 * MM), (130 * MM, 70 * MM))
        );
    }
}
