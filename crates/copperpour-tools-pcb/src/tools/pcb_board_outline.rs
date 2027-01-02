//! `replace_board_outline`: replace the board's own Edge.Cuts shapes with
//! closed contours of lines and arcs (#47), or contours that footprints'
//! Edge.Cuts lines and arcs close, as a card edge's do. Contours that do not
//! close exactly, hold an item too small or too far out for KiCad, or cross
//! are refused before anything is written. `dxf` reads them from a DXF file.

mod dxf;

use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::handler::ToolFailureCapture;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::footprint_graphics::{point_schema, primitive_schema};
use crate::tools::pcb_board::{
    BoardWrite, NoLiveBoard, attempt_ipc_write_in, block_origin, block_tag, format_gr_arc,
    format_gr_line, graphic_json, graphic_kind,
};
use crate::tools::{ToolContext, ToolDef, get_path};
use copperpour_ipc::builders::{self, mm_to_nm, nm_to_mm};
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::transform::rotate_point;
use copperpour_sexp::board::footprint_reference;
use copperpour_sexp::ellipse::Ellipse;
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, as_written_into, find_block_with_leading_whitespace,
    find_direct_child_blocks, read_consistent,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::path::Path;

/// A point in KiCad's board unit, the nanometre.
type Point = (i64, i64);

const EDGE_CUTS: &str = "Edge.Cuts";

/// The stroke `add_board_outline` and `set_board_size` draw Edge.Cuts with.
const STROKE_WIDTH_MM: f64 = 0.05;

/// KiCad's DRC reports an Edge.Cuts line or arc this size or smaller as a
/// malformed outline (`minSizeForValideGraphics` in
/// `DRC_TEST_PROVIDER_MISC::testOutline`, measured as
/// `TestBoardOutlinesGraphicItems` measures it).
const MIN_SIZE_NM: i64 = 1_000;

/// KiCad's board reader clamps a coordinate beyond this (`INT_LIMIT` in
/// `pcb_io_kicad_sexpr_parser.cpp`).
pub const COORDINATE_LIMIT_NM: i64 = i32::MAX as i64 - 10;

/// The crossing check follows an arc by chords that stray no further than
/// this from it: KiCad's smallest outline item.
const CHORD_ERROR_NM: f64 = 1_000.0;

/// How far off the drawn circle the readback lets an arc's mid point lie.
/// KiCad may store an arc reversed, its mid point then the arc's own midpoint
/// worked out from a centre kept to the nanometre (`EDA_SHAPE::SetArcGeometry`).
const ARC_MID_TOLERANCE_NM: i64 = 10;

/// The graphic kinds KiCad builds a board outline from.
/// `shape` is KiCad 11's ellipses (`graphic_kind`).
const SHAPE_KINDS: [&str; 7] = ["line", "rect", "arc", "circle", "poly", "curve", "shape"];

/// The footprint-owned shapes KiCad also reads on Edge.Cuts.
const FOOTPRINT_SHAPE_TAGS: [&str; 8] = [
    "fp_line",
    "fp_rect",
    "fp_arc",
    "fp_circle",
    "fp_poly",
    "fp_curve",
    "fp_ellipse",
    "fp_ellipse_arc",
];

pub(crate) fn tool() -> ToolDef {
    let mut line = serde_json::Map::new();
    line.insert("start".to_string(), point_schema());
    line.insert("end".to_string(), point_schema());
    let mut arc = line.clone();
    arc.insert("mid".to_string(), point_schema());

    tool!(
        "replace_board_outline",
        "Replace the board outline: delete every board-owned shape on Edge.Cuts and draw \
         the contours given, made of lines and arcs, or read from the DXF file 'dxf' names; \
         give one of the two. A contour closes by itself, or its \
         end meets Edge.Cuts lines and arcs footprints own, as a card edge's, that lead to \
         its start or to another contour's. A dry run, the default, lists what would be \
         deleted and returns a plan_revision; apply with dry_run=false and that \
         plan_revision as expected_plan_revision. Before writing it refuses a contour that \
         does not close exactly, a line or arc of 0.001 mm or less, and primitives that \
         cross or touch other than at their shared joint, and any plan while a \
         footprint's Edge.Cuts cannot be placed. A contour inside an outline is a \
         cut-out; 'contours' gives each contour's role and the references of the \
         footprints that close it. \
         Edge.Cuts shapes owned by footprints are left alone and counted; those that close \
         a contour are checked with it. In a DXF file, ends within join_tolerance_mm are \
         joined, and any entity but LINE, ARC, CIRCLE and LWPOLYLINE is refused by type and \
         count. One undoable commit on the board KiCad holds open, \
         else the saved file; the outline is read back after the write.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "contours": {
                    "type": "array",
                    "minItems": 1,
                    "description": "Give either contours or dxf, not both. Contours in mm, each an ordered list of lines and arcs: each primitive's end is the next one's start, and the last one's end the first one's start or the end of an Edge.Cuts line or arc a footprint owns",
                    "items": {
                        "type": "array",
                        "minItems": 1,
                        "items": {
                            "oneOf": [
                                primitive_schema("line", line, &["type", "start", "end"]),
                                primitive_schema("arc", arc, &["type", "start", "mid", "end"])
                            ]
                        }
                    }
                },
                "dxf": dxf::schema(),
                "dry_run": {
                    "type": "boolean",
                    "default": true,
                    "description": "Check the contours and list what would be replaced without writing"
                },
                "expected_plan_revision": {
                    "type": "string",
                    "description": "Required for apply; exact plan_revision returned by a current dry run"
                }
            },
            "required": ["board"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_replace_board_outline(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback)
}

// ─── The contours ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
enum Primitive {
    Line {
        start: Point,
        end: Point,
    },
    Arc {
        start: Point,
        mid: Point,
        end: Point,
    },
}

impl Primitive {
    fn start(&self) -> Point {
        match *self {
            Self::Line { start, .. } | Self::Arc { start, .. } => start,
        }
    }

    fn end(&self) -> Point {
        match *self {
            Self::Line { end, .. } | Self::Arc { end, .. } => end,
        }
    }

    /// The same primitive followed from its end to its start.
    fn reversed(self) -> Self {
        match self {
            Self::Line { start, end } => Self::Line {
                start: end,
                end: start,
            },
            Self::Arc { start, mid, end } => Self::Arc {
                start: end,
                mid,
                end: start,
            },
        }
    }

    /// The same primitive, an arc given so that KiCad stores it as sent:
    /// turning from +x towards +y, its mid point near halfway. KiCad swaps the
    /// ends of an arc whose mid point is more than a radius from halfway
    /// between them in that direction (`EDA_SHAPE::SetArcGeometry`), and works
    /// the mid point out again from a centre it may round to 100 nm
    /// (`CalcArcCenter`). That moves an arc running the other way off the one
    /// asked for, and turns one with its mid point near an end into the rest
    /// of its circle (#2020).
    fn as_kicad_stores(self) -> Self {
        let Self::Arc { start, mid, end } = self else {
            return self;
        };
        let (start, end) = if orient(start, mid, end) < 0 {
            (end, start)
        } else {
            (start, end)
        };
        let circle = ArcCircle::of(start, mid, end);
        let (x, y) = circle.point_at(circle.start_angle + circle.sweep / 2.0);
        // Half a radius keeps clear of KiCad's limit, which its own rounding
        // blurs.
        let mid = if (x - mid.0 as f64).hypot(y - mid.1 as f64) > circle.radius / 2.0 {
            (x.round() as i64, y.round() as i64)
        } else {
            mid
        };
        Self::Arc { start, mid, end }
    }

    /// The primitive with each of its points moved by `place`.
    fn map(self, place: impl Fn(Point) -> Point) -> Self {
        match self {
            Self::Line { start, end } => Self::Line {
                start: place(start),
                end: place(end),
            },
            Self::Arc { start, mid, end } => Self::Arc {
                start: place(start),
                mid: place(mid),
                end: place(end),
            },
        }
    }
}

/// Whether a contour's last primitive ends where its first starts.
fn closes(contour: &[Primitive]) -> bool {
    contour.last().map(Primitive::end) == contour.first().map(Primitive::start)
}

/// Why the contours cannot be drawn, under the argument path that names the
/// fault, as `contours[1][3].end`.
#[derive(Debug)]
struct Fault {
    field: String,
    reason: String,
}

impl Fault {
    fn new(field: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            reason: reason.into(),
        }
    }

    fn into_result(self) -> CallToolResult {
        CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: self.field.clone(),
                reason: self.reason.clone(),
            },
            format!(
                "Argument '{}' is invalid: {}. Nothing was written.",
                self.field, self.reason
            ),
        )
    }
}

/// A check's refusal. It names a primitive by its place in `contours`; one
/// read from a DXF file is named by the entity it came from.
fn refused(fault: Fault, source: Option<&dxf::Source>) -> CallToolResult {
    match source {
        Some(source) => source.fault(fault),
        None => fault,
    }
    .into_result()
}

fn primitive_field(at: (usize, usize)) -> String {
    format!("contours[{}][{}]", at.0, at.1)
}

/// The contours to draw, and where they came from when `dxf` gives them.
fn requested_contours(
    args: &Value,
) -> Result<(Vec<Vec<Primitive>>, Option<dxf::Source>), CallToolResult> {
    match (!args["contours"].is_null(), !args["dxf"].is_null()) {
        (true, true) => Err(
            Fault::new("contours", "provide either 'contours' or 'dxf', not both").into_result(),
        ),
        (false, false) => {
            Err(Fault::new("contours", "either 'contours' or 'dxf' is required").into_result())
        }
        (true, false) => parse_contours(&args["contours"])
            .map(|contours| (contours, None))
            .map_err(Fault::into_result),
        (false, true) => dxf::read(&args["dxf"]).map(|(contours, source)| (contours, Some(source))),
    }
}

fn parse_contours(value: &Value) -> Result<Vec<Vec<Primitive>>, Fault> {
    let contours = value
        .as_array()
        .filter(|contours| !contours.is_empty())
        .ok_or_else(|| Fault::new("contours", "must be a non-empty array of contours"))?;
    contours
        .iter()
        .enumerate()
        .map(|(i, contour)| {
            contour
                .as_array()
                .filter(|primitives| !primitives.is_empty())
                .ok_or_else(|| {
                    Fault::new(
                        format!("contours[{i}]"),
                        "must be a non-empty array of lines and arcs",
                    )
                })?
                .iter()
                .enumerate()
                .map(|(j, primitive)| parse_primitive(primitive, &primitive_field((i, j))))
                .collect()
        })
        .collect()
}

fn parse_primitive(value: &Value, field: &str) -> Result<Primitive, Fault> {
    let point = |key: &str| parse_point(&value[key], &format!("{field}.{key}"));
    match value["type"].as_str() {
        Some("line") => Ok(Primitive::Line {
            start: point("start")?,
            end: point("end")?,
        }),
        Some("arc") => Ok(Primitive::Arc {
            start: point("start")?,
            mid: point("mid")?,
            end: point("end")?,
        }),
        _ => Err(Fault::new(
            format!("{field}.type"),
            "must be 'line' or 'arc'",
        )),
    }
}

/// A point in millimetres, rounded to the nanometre as KiCad's board reader
/// rounds (`parseBoardUnits`).
fn parse_point(value: &Value, field: &str) -> Result<Point, Fault> {
    let coordinate = |axis: &str| {
        let field = format!("{field}.{axis}");
        let mm = value[axis]
            .as_f64()
            .ok_or_else(|| Fault::new(&field, "must be a number of millimetres"))?;
        board_coordinate_nm(mm).ok_or_else(|| Fault::new(&field, beyond_board_limit(mm)))
    };
    Ok((coordinate("x")?, coordinate("y")?))
}

/// Millimetres rounded to the nanometre, as KiCad's board reader rounds
/// (`parseBoardUnits`), within the range a board holds. It rounds and checks
/// the range itself rather than calling `mm_to_nm`, whose cast would turn NaN
/// into 0 before any check saw it.
pub(super) fn board_coordinate_nm(mm: f64) -> Option<i64> {
    let nm = (mm * 1e6).round();
    (nm.abs() <= COORDINATE_LIMIT_NM as f64).then_some(nm as i64)
}

/// The diagnostic for a coordinate `board_coordinate_nm` rejects.
pub(super) fn beyond_board_limit(mm: f64) -> String {
    format!(
        "{mm} mm is beyond the ±{} mm KiCad keeps on a board",
        mm_text(COORDINATE_LIMIT_NM)
    )
}

/// Millimetres as exact text, as KiCad writes a board unit.
pub use copperpour_tool_api::tools::mm_text;

fn point_text((x, y): Point) -> String {
    format!("({}, {})", mm_text(x), mm_text(y))
}

/// A vector's length as KiCad measures it, rounded to the nanometre
/// (`VECTOR2::EuclideanNorm`).
fn kicad_length(from: Point, to: Point) -> i64 {
    ((to.0 - from.0) as f64)
        .hypot((to.1 - from.1) as f64)
        .round() as i64
}

/// Twice the signed area of the triangle `a b c`: positive when `c` lies
/// left of `a → b`, zero when the three are on one line. Exact.
fn orient(a: Point, b: Point, c: Point) -> i128 {
    let (bx, by) = ((b.0 - a.0) as i128, (b.1 - a.1) as i128);
    let (cx, cy) = ((c.0 - a.0) as i128, (c.1 - a.1) as i128);
    bx * cy - by * cx
}

// ─── The checks ───────────────────────────────────────────────────────────────

/// Whether a contour bounds board or cuts it out, read as KiCad reads nesting:
/// inside an even number of other contours is an outline, inside an odd number
/// a cut-out (`addOutlinesToPolygon`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Role {
    Outline,
    Cutout,
}

impl Role {
    fn as_str(self) -> &'static str {
        match self {
            Self::Outline => "outline",
            Self::Cutout => "cutout",
        }
    }
}

/// What the checks find: the closed loops the contours make, and each
/// contour's role and the footprints whose Edge.Cuts close it.
#[derive(Debug)]
struct Checked {
    loops: Loops,
    roles: Vec<Role>,
    footprints: Vec<Vec<String>>,
}

/// The checks the contours alone allow, made before the board is read.
fn check_primitives(contours: &[Vec<Primitive>]) -> Result<(), Fault> {
    check_sizes(contours)?;
    check_joints(contours)
}

/// The checks of the loops the contours make with the board's footprints'
/// Edge.Cuts lines and arcs.
fn check_contours(
    contours: &[Vec<Primitive>],
    edges: &[FootprintEdge],
    curves: &[FootprintCurve],
) -> Result<Checked, Fault> {
    let loops = close_contours(contours, edges, curves)?;
    check_footprint_sizes(&loops, edges)?;
    let chords = chords(&loops.primitives);
    check_crossings(&loops, &chords, edges)?;
    let loop_roles = roles(&loops.primitives, &chords);
    let mut roles = vec![Role::Outline; contours.len()];
    let mut footprints = vec![Vec::new(); contours.len()];
    for (pieces, role) in loops.pieces.iter().zip(loop_roles) {
        let mut owners: Vec<String> = Vec::new();
        for piece in pieces {
            if let Piece::Footprint(k) = *piece
                && !owners.contains(&edges[k].reference)
            {
                owners.push(edges[k].reference.clone());
            }
        }
        for piece in pieces {
            if let Piece::Drawn(i, 0) = *piece {
                roles[i] = role;
                footprints[i] = owners.clone();
            }
        }
    }
    Ok(Checked {
        loops,
        roles,
        footprints,
    })
}

fn check_sizes(contours: &[Vec<Primitive>]) -> Result<(), Fault> {
    for (i, contour) in contours.iter().enumerate() {
        for (j, primitive) in contour.iter().enumerate() {
            let field = primitive_field((i, j));
            match *primitive {
                Primitive::Line { start, end } => {
                    let length = kicad_length(start, end);
                    if length <= MIN_SIZE_NM {
                        return Err(Fault::new(
                            field,
                            format!(
                                "the line is {} mm long; KiCad reports an Edge.Cuts line of \
                                 0.001 mm or less as a malformed outline",
                                mm_text(length)
                            ),
                        ));
                    }
                }
                Primitive::Arc { start, mid, end } => {
                    if orient(start, mid, end) == 0 {
                        return Err(Fault::new(
                            field,
                            "its start, mid and end lie on one line, so they draw no arc",
                        ));
                    }
                    // KiCad holds an arc's centre as a board point (`EDA_SHAPE`).
                    let circle = ArcCircle::of(start, mid, end);
                    let limit = COORDINATE_LIMIT_NM as f64;
                    if circle.center.0.abs() > limit || circle.center.1.abs() > limit {
                        return Err(Fault::new(
                            field,
                            format!(
                                "the arc is so nearly straight that its centre lies beyond the \
                                 ±{} mm KiCad keeps on a board; draw it as a line",
                                mm_text(COORDINATE_LIMIT_NM)
                            ),
                        ));
                    }
                    // Measured through the mid point given, which KiCad keeps
                    // and measures through (`GetArcMid`) unless it stores the
                    // arc reversed; then it measures through the arc's own
                    // midpoint, which is longer.
                    let size = kicad_length(start, mid) + kicad_length(mid, end);
                    if size <= MIN_SIZE_NM {
                        return Err(Fault::new(
                            field,
                            format!(
                                "the arc measures {} mm start to mid to end; KiCad reports an \
                                 Edge.Cuts arc of 0.001 mm or less as a malformed outline",
                                mm_text(size)
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(())
}

/// The footprints' lines and arcs in the loops, held to the sizes a drawn one
/// is before any arc is divided into chords: KiCad's DRC measures every
/// Edge.Cuts shape, footprints' included (`TestBoardOutlinesGraphicItems`).
fn check_footprint_sizes(loops: &Loops, edges: &[FootprintEdge]) -> Result<(), Fault> {
    for piece in loops.pieces.iter().flatten() {
        if let Piece::Footprint(k) = *piece
            && let Err(fault) = check_sizes(&[vec![edges[k].geometry]])
        {
            return Err(Fault::new(
                "contours",
                format!(
                    "{} closes a contour, but {}",
                    edge_name(&edges[k]),
                    fault.reason
                ),
            ));
        }
    }
    Ok(())
}

/// Each primitive ends exactly where the next one starts. KiCad would bridge
/// a gap of up to 0.01 mm (`DEFAULT_CHAINING_EPSILON_MM`); this tool closes
/// one only between ends read from a DXF file, before this check.
/// How a contour closes is [`close_contours`]'s.
fn check_joints(contours: &[Vec<Primitive>]) -> Result<(), Fault> {
    for (i, contour) in contours.iter().enumerate() {
        for (j, pair) in contour.windows(2).enumerate() {
            let (end, start) = (pair[0].end(), pair[1].start());
            if end != start {
                return Err(Fault::new(
                    format!("{}.start", primitive_field((i, j + 1))),
                    format!(
                        "it starts at {}, {} mm from where {} ends at {}",
                        point_text(start),
                        mm_text(kicad_length(end, start)),
                        primitive_field((i, j)),
                        point_text(end)
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Where a primitive of a loop comes from: a contour's own, or a footprint's
/// Edge.Cuts line or arc by its index among the board's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Piece {
    Drawn(usize, usize),
    Footprint(usize),
}

/// The closed loops the contours make, each primitive followed in the loop's
/// direction, with where it comes from.
#[derive(Debug, Default)]
struct Loops {
    primitives: Vec<Vec<Primitive>>,
    pieces: Vec<Vec<Piece>>,
}

fn edge_name(edge: &FootprintEdge) -> String {
    let kind = match edge.geometry {
        Primitive::Line { .. } => "line",
        Primitive::Arc { .. } => "arc",
    };
    format!("{}'s Edge.Cuts {kind} {}", edge.reference, edge.uuid)
}

fn piece_name(piece: Piece, edges: &[FootprintEdge]) -> String {
    match piece {
        Piece::Drawn(i, j) => primitive_field((i, j)),
        Piece::Footprint(k) => edge_name(&edges[k]),
    }
}

/// The loops the contours make. A contour that closes by itself is one. A
/// contour that does not goes on from its end through footprints' Edge.Cuts
/// lines and arcs, each starting exactly where the last ends, to its own start
/// or to another such contour's, which goes on in turn, as KiCad chains a
/// footprint's Edge.Cuts that do not close into the board outline
/// (`BuildBoardPolygonOutlines`). At every point exactly one way may go on,
/// and no footprint's Edge.Cuts curve may end there: KiCad chains a curve by
/// its ends as it chains a line or arc, and this tool follows no curve.
fn close_contours(
    contours: &[Vec<Primitive>],
    edges: &[FootprintEdge],
    curves: &[FootprintCurve],
) -> Result<Loops, Fault> {
    let start = |i: usize| contours[i][0].start();
    let end = |i: usize| contours[i][contours[i].len() - 1].end();
    let mut loops = Loops::default();
    let mut placed = vec![false; contours.len()];
    let mut taken = vec![false; edges.len()];
    for first in 0..contours.len() {
        if placed[first] {
            continue;
        }
        let (mut primitives, mut pieces) = (Vec::new(), Vec::new());
        let mut current = first;
        loop {
            placed[current] = true;
            primitives.extend(contours[current].iter().copied());
            pieces.extend((0..contours[current].len()).map(|j| Piece::Drawn(current, j)));
            if closes(&contours[current]) {
                break;
            }
            let mut at = end(current);
            let mut from_footprint = false;
            let next = loop {
                if let Some(curve) = curves.iter().find(|curve| curve.ends.contains(&at)) {
                    return Err(Fault::new(
                        format!("contours[{current}]"),
                        format!(
                            "on the way on from its end, {}'s Edge.Cuts curve {} ends at {}; \
                             KiCad chains a curve there as it chains a line or arc, and this \
                             tool follows only lines and arcs",
                            curve.reference,
                            curve.uuid,
                            point_text(at)
                        ),
                    ));
                }
                let edge_ways: Vec<usize> = (0..edges.len())
                    .filter(|&k| {
                        !taken[k]
                            && (edges[k].geometry.start() == at || edges[k].geometry.end() == at)
                    })
                    .collect();
                // A contour goes on into footprints' Edge.Cuts first.
                let contour_ways: Vec<usize> = (0..contours.len())
                    .filter(|&k| from_footprint && !closes(&contours[k]) && start(k) == at)
                    .collect();
                match (edge_ways.as_slice(), contour_ways.as_slice()) {
                    (&[k], []) => {
                        taken[k] = true;
                        let geometry = edges[k].geometry;
                        let geometry = if geometry.start() == at {
                            geometry
                        } else {
                            geometry.reversed()
                        };
                        at = geometry.end();
                        primitives.push(geometry);
                        pieces.push(Piece::Footprint(k));
                        from_footprint = true;
                    }
                    ([], &[k]) => break k,
                    ([], []) if !from_footprint => return Err(open_end(contours, edges, current)),
                    ([], []) => {
                        return Err(Fault::new(
                            format!("contours[{current}]"),
                            format!(
                                "from its end, footprints' Edge.Cuts lead to {}, where no open \
                                 contour starts and no other Edge.Cuts line or arc of a \
                                 footprint ends",
                                point_text(at)
                            ),
                        ));
                    }
                    _ => {
                        let ways: Vec<String> = edge_ways
                            .iter()
                            .map(|&k| edge_name(&edges[k]))
                            .chain(contour_ways.iter().map(|k| format!("contours[{k}]")))
                            .collect();
                        return Err(Fault::new(
                            format!("contours[{current}]"),
                            format!(
                                "more than one way goes on from its end: {} all meet at {}",
                                ways.join(", "),
                                point_text(at)
                            ),
                        ));
                    }
                }
            };
            if next == first {
                break;
            }
            current = next;
        }
        loops.primitives.push(primitives);
        loops.pieces.push(pieces);
    }
    Ok(loops)
}

/// The refusal of a contour whose end no footprint's Edge.Cuts line or arc
/// meets, naming the nearest end one has.
fn open_end(contours: &[Vec<Primitive>], edges: &[FootprintEdge], i: usize) -> Fault {
    let (end, start) = (
        contours[i][contours[i].len() - 1].end(),
        contours[i][0].start(),
    );
    let mut reason = format!(
        "the contour does not close: it ends at {} and starts at {}, {} mm apart",
        point_text(end),
        point_text(start),
        mm_text(kicad_length(end, start))
    );
    let nearest = edges
        .iter()
        .flat_map(|edge| [(edge, edge.geometry.start()), (edge, edge.geometry.end())])
        .min_by_key(|&(_, point)| kicad_length(end, point));
    if let Some((edge, point)) = nearest {
        reason.push_str(&format!(
            "; no Edge.Cuts line or arc of a footprint ends there, the nearest end being {} at \
             {}, {} mm away",
            edge_name(edge),
            point_text(point),
            mm_text(kicad_length(end, point))
        ));
    }
    Fault::new(format!("{}.start", primitive_field((i, 0))), reason)
}

/// One straight piece of a primitive: a line, or a chord of an arc.
#[derive(Debug, Clone, Copy)]
struct Chord {
    a: Point,
    b: Point,
    /// The loop and primitive it belongs to.
    at: (usize, usize),
}

impl Chord {
    fn x_range(&self) -> (i64, i64) {
        (self.a.0.min(self.b.0), self.a.0.max(self.b.0))
    }

    fn y_range(&self) -> (i64, i64) {
        (self.a.1.min(self.b.1), self.a.1.max(self.b.1))
    }
}

/// An arc as its circle: centre, radius, the angle of its start and its
/// signed sweep, positive from +x towards +y.
struct ArcCircle {
    center: (f64, f64),
    radius: f64,
    start_angle: f64,
    sweep: f64,
}

impl ArcCircle {
    fn of(start: Point, mid: Point, end: Point) -> Self {
        // The circumcentre, relative to `start`, from exact sums.
        let (bx, by) = ((mid.0 - start.0) as i128, (mid.1 - start.1) as i128);
        let (cx, cy) = ((end.0 - start.0) as i128, (end.1 - start.1) as i128);
        let turn = orient(start, mid, end);
        let d = (2 * turn) as f64;
        let (b2, c2) = (bx * bx + by * by, cx * cx + cy * cy);
        let ux = (cy * b2 - by * c2) as f64 / d;
        let uy = (bx * c2 - cx * b2) as f64 / d;
        let center = (start.0 as f64 + ux, start.1 as f64 + uy);
        let angle = |p: Point| (p.1 as f64 - center.1).atan2(p.0 as f64 - center.0);
        let (from, to) = (angle(start), angle(end));
        let sweep = if turn > 0 {
            (to - from).rem_euclid(TAU)
        } else {
            -(from - to).rem_euclid(TAU)
        };
        Self {
            center,
            radius: ux.hypot(uy),
            start_angle: from,
            sweep,
        }
    }

    fn point_at(&self, angle: f64) -> (f64, f64) {
        (
            self.center.0 + self.radius * angle.cos(),
            self.center.1 + self.radius * angle.sin(),
        )
    }

    fn spans(&self, angle: f64) -> bool {
        let along = if self.sweep > 0.0 {
            (angle - self.start_angle).rem_euclid(TAU)
        } else {
            (self.start_angle - angle).rem_euclid(TAU)
        };
        along <= self.sweep.abs()
    }
}

/// The arc's chords, at least two, each within [`CHORD_ERROR_NM`] of it; the
/// first starts on its start and the last ends on its end, exactly.
fn arc_points(start: Point, mid: Point, end: Point) -> Vec<Point> {
    let circle = ArcCircle::of(start, mid, end);
    let step = if circle.radius <= CHORD_ERROR_NM {
        PI
    } else {
        2.0 * (1.0 - CHORD_ERROR_NM / circle.radius).acos()
    };
    let count = ((circle.sweep.abs() / step).ceil() as usize).max(2);
    let mut points = vec![start];
    for k in 1..count {
        let (x, y) = circle.point_at(circle.start_angle + circle.sweep * k as f64 / count as f64);
        let point = (x.round() as i64, y.round() as i64);
        if points.last() != Some(&point) {
            points.push(point);
        }
    }
    if points.last() != Some(&end) {
        points.push(end);
    }
    points
}

/// Every contour as chords, in contour order.
fn chords(contours: &[Vec<Primitive>]) -> Vec<Chord> {
    let mut chords = Vec::new();
    for (i, contour) in contours.iter().enumerate() {
        for (j, primitive) in contour.iter().enumerate() {
            let points = match *primitive {
                Primitive::Line { start, end } => vec![start, end],
                Primitive::Arc { start, mid, end } => arc_points(start, mid, end),
            };
            chords.extend(points.windows(2).map(|pair| Chord {
                a: pair[0],
                b: pair[1],
                at: (i, j),
            }));
        }
    }
    chords
}

fn on_segment(a: Point, b: Point, p: Point) -> bool {
    orient(a, b, p) == 0
        && a.0.min(b.0) <= p.0
        && p.0 <= a.0.max(b.0)
        && a.1.min(b.1) <= p.1
        && p.1 <= a.1.max(b.1)
}

/// Whether two segments share any point, touching included. Exact.
fn segments_meet(p: (Point, Point), q: (Point, Point)) -> bool {
    let d1 = orient(q.0, q.1, p.0).signum();
    let d2 = orient(q.0, q.1, p.1).signum();
    let d3 = orient(p.0, p.1, q.0).signum();
    let d4 = orient(p.0, p.1, q.1).signum();
    (d1 * d2 < 0 && d3 * d4 < 0)
        || on_segment(q.0, q.1, p.0)
        || on_segment(q.0, q.1, p.1)
        || on_segment(p.0, p.1, q.0)
        || on_segment(p.0, p.1, q.1)
}

/// A point the two segments share, to name where they meet.
fn meeting_point(p: (Point, Point), q: (Point, Point)) -> Point {
    for (end, other) in [(p.0, q), (p.1, q), (q.0, p), (q.1, p)] {
        if on_segment(other.0, other.1, end) {
            return end;
        }
    }
    let r = ((p.1.0 - p.0.0) as f64, (p.1.1 - p.0.1) as f64);
    let s = ((q.1.0 - q.0.0) as f64, (q.1.1 - q.0.1) as f64);
    let t =
        (((q.0.0 - p.0.0) as f64) * s.1 - ((q.0.1 - p.0.1) as f64) * s.0) / (r.0 * s.1 - r.1 * s.0);
    (
        (p.0.0 as f64 + t * r.0).round() as i64,
        (p.0.1 as f64 + t * r.1).round() as i64,
    )
}

/// The joints two primitives share as neighbours in one contour: one, or two
/// when the contour is just the pair of them.
fn shared_joints(contours: &[Vec<Primitive>], x: (usize, usize), y: (usize, usize)) -> Vec<Point> {
    if x.0 != y.0 {
        return Vec::new();
    }
    let contour = &contours[x.0];
    let mut joints = Vec::new();
    if (x.1 + 1) % contour.len() == y.1 {
        joints.push(contour[x.1].end());
    }
    if (y.1 + 1) % contour.len() == x.1 {
        joints.push(contour[y.1].end());
    }
    joints
}

/// Where two chords of different primitives meet other than at a joint the
/// primitives share; `None` when they do not.
fn contact(c: &Chord, d: &Chord, joints: &[Point]) -> Option<Point> {
    if !segments_meet((c.a, c.b), (d.a, d.b)) {
        return None;
    }
    for &joint in joints {
        let c_other = if c.a == joint {
            c.b
        } else if c.b == joint {
            c.a
        } else {
            continue;
        };
        let d_other = if d.a == joint {
            d.b
        } else if d.b == joint {
            d.a
        } else {
            continue;
        };
        if orient(joint, c_other, d_other) != 0 {
            // Two segments from one point on different lines meet only there.
            return None;
        }
        let along = (c_other.0 - joint.0) as i128 * (d_other.0 - joint.0) as i128
            + (c_other.1 - joint.1) as i128 * (d_other.1 - joint.1) as i128;
        // On one line: they run on from the joint in opposite directions, or
        // one doubles back along the other.
        return (along > 0).then_some(joint);
    }
    Some(meeting_point((c.a, c.b), (d.a, d.b)))
}

/// No two primitives cross or touch, in one loop or across two, except
/// neighbours at their shared joint. Arcs are followed by their chords, swept
/// in x order as KiCad sweeps its own (`checkSelfIntersections`).
fn check_crossings(loops: &Loops, chords: &[Chord], edges: &[FootprintEdge]) -> Result<(), Fault> {
    let mut order: Vec<usize> = (0..chords.len()).collect();
    order.sort_by_key(|&k| chords[k].x_range().0);
    for (n, &k) in order.iter().enumerate() {
        let c = &chords[k];
        let (c_x, c_y) = (c.x_range(), c.y_range());
        for &l in &order[n + 1..] {
            let d = &chords[l];
            if d.x_range().0 > c_x.1 {
                break;
            }
            let d_y = d.y_range();
            if c.at == d.at || d_y.0 > c_y.1 || c_y.0 > d_y.1 {
                continue;
            }
            if let Some(point) = contact(c, d, &shared_joints(&loops.primitives, c.at, d.at)) {
                let piece = |at: (usize, usize)| loops.pieces[at.0][at.1];
                let (first, second) = (piece(c.at).min(piece(d.at)), piece(c.at).max(piece(d.at)));
                let reason = |subject: &str| {
                    format!(
                        "{subject} crosses or touches {} at {}; contours may meet only where one \
                         primitive ends and the next starts",
                        piece_name(second, edges),
                        point_text(point)
                    )
                };
                return Err(match first {
                    Piece::Drawn(i, j) => Fault::new(primitive_field((i, j)), reason("it")),
                    Piece::Footprint(_) => {
                        Fault::new("contours", reason(&piece_name(first, edges)))
                    }
                });
            }
        }
    }
    Ok(())
}

/// Whether `p` lies inside the closed chord loop of one contour, by its
/// winding number. Exact; `p` is never on the loop once the crossings are
/// checked.
fn encloses(loop_chords: &[&Chord], p: Point) -> bool {
    let mut winding = 0i32;
    for chord in loop_chords {
        let (a, b) = (chord.a, chord.b);
        if a.1 <= p.1 {
            if b.1 > p.1 && orient(a, b, p) > 0 {
                winding += 1;
            }
        } else if b.1 <= p.1 && orient(a, b, p) < 0 {
            winding -= 1;
        }
    }
    winding != 0
}

fn roles(contours: &[Vec<Primitive>], chords: &[Chord]) -> Vec<Role> {
    let loops: Vec<Vec<&Chord>> = (0..contours.len())
        .map(|i| chords.iter().filter(|chord| chord.at.0 == i).collect())
        .collect();
    (0..contours.len())
        .map(|i| {
            let p = contours[i][0].start();
            let around = (0..contours.len())
                .filter(|&j| j != i && encloses(&loops[j], p))
                .count();
            if around % 2 == 0 {
                Role::Outline
            } else {
                Role::Cutout
            }
        })
        .collect()
}

/// The box around the contours, arcs' bulges included, in nanometres.
fn bounds(contours: &[Vec<Primitive>]) -> (f64, f64, f64, f64) {
    let mut points: Vec<(f64, f64)> = Vec::new();
    for primitive in contours.iter().flatten() {
        let (start, end) = (primitive.start(), primitive.end());
        points.push((start.0 as f64, start.1 as f64));
        points.push((end.0 as f64, end.1 as f64));
        if let Primitive::Arc { start, mid, end } = *primitive {
            let circle = ArcCircle::of(start, mid, end);
            for quarter in 0..4 {
                let angle = quarter as f64 * FRAC_PI_2 - PI;
                if circle.spans(angle) {
                    let (x, y) = circle.point_at(angle);
                    points.push((x.round(), y.round()));
                }
            }
        }
    }
    points.iter().fold(
        (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
        |(x0, y0, x1, y1), &(x, y)| (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
    )
}

// ─── The board's Edge.Cuts ────────────────────────────────────────────────────

/// A board-owned shape on Edge.Cuts, as the board text holds it.
struct EdgeShape {
    uuid: String,
    kind: &'static str,
    origin: Option<(f64, f64)>,
    /// The block's byte range with its leading whitespace, so deleting it
    /// leaves no blank line.
    span: (usize, usize),
    /// A line or an arc, read in nanometres; `None` for any other kind.
    geometry: Option<Primitive>,
}

struct EdgeCuts {
    shapes: Vec<EdgeShape>,
    /// Shapes footprints own on Edge.Cuts, which KiCad adds to the outline
    /// and this tool leaves alone.
    footprint_shapes: usize,
    /// The lines and arcs among them, which may close a contour.
    footprint_edges: Vec<FootprintEdge>,
    /// The curves among them, which no contour's way on may meet.
    footprint_curves: Vec<FootprintCurve>,
    /// Footprints owning Edge.Cuts shapes whose placement does not read, each
    /// with the reason: their shapes are in neither list above.
    unplaced_footprints: Vec<String>,
}

/// A line or an arc a footprint owns on Edge.Cuts, where KiCad places it on
/// the board.
#[derive(Debug, Clone)]
struct FootprintEdge {
    reference: String,
    uuid: String,
    geometry: Primitive,
}

/// The ends of a curve a footprint owns on Edge.Cuts, where KiCad places
/// them on the board.
#[derive(Debug, Clone)]
struct FootprintCurve {
    reference: String,
    uuid: String,
    ends: [Point; 2],
}

fn node_point(node: &SexpNode, tag: &str) -> Option<Point> {
    let point = node.find(tag)?;
    Some((mm_to_nm(point.get_f64(1)?), mm_to_nm(point.get_f64(2)?)))
}

fn shape_geometry(node: &SexpNode) -> Option<Primitive> {
    match node.head()? {
        "gr_line" | "fp_line" => Some(Primitive::Line {
            start: node_point(node, "start")?,
            end: node_point(node, "end")?,
        }),
        "gr_arc" | "fp_arc" => Some(Primitive::Arc {
            start: node_point(node, "start")?,
            mid: node_point(node, "mid")?,
            end: node_point(node, "end")?,
        }),
        _ => None,
    }
}

fn on_edge_cuts(node: &SexpNode) -> bool {
    node.find_str("layer") == Some(EDGE_CUTS)
}

/// Where KiCad places a footprint-local point when it reads the board: turned
/// by the footprint's angle, then moved to its position (`parsePCB_SHAPE`).
/// The placement is `(at x y [rot])`, or KiCad 10.99's `(transform …)`; one
/// this cannot follow, or beyond the board's range, is refused with its reason.
fn footprint_place(footprint: &SexpNode) -> Result<impl Fn(Point) -> Point + use<>, String> {
    let (x, y, angle) =
        copperpour_sexp::board::footprint_placement(footprint).map_err(|e| e.to_string())?;
    let nm = |mm: f64| board_coordinate_nm(mm).ok_or_else(|| beyond_board_limit(mm));
    let (x, y) = (nm(x)?, nm(y)?);
    Ok(move |(px, py): Point| {
        let (px, py) = rotate_point(px, py, angle);
        (px.saturating_add(x), py.saturating_add(y))
    })
}

/// A footprint's Edge.Cuts line or arc, `place`d where KiCad places it when it
/// reads the board. `None` for another shape.
fn footprint_edge(
    footprint: &SexpNode,
    shape: &SexpNode,
    place: &impl Fn(Point) -> Point,
) -> Option<FootprintEdge> {
    let geometry = shape_geometry(shape)?.map(place);
    Some(FootprintEdge {
        reference: footprint_reference(footprint).unwrap_or_default(),
        uuid: shape.find_str("uuid").unwrap_or_default().to_string(),
        geometry,
    })
}

/// A footprint's Edge.Cuts curve by its ends, where KiCad places them: the
/// first and last of a Bézier's four `pts` (`parsePCB_SHAPE`), or an
/// elliptical arc's. `None` for another shape.
fn footprint_curve(
    footprint: &SexpNode,
    shape: &SexpNode,
    place: &impl Fn(Point) -> Point,
) -> Option<FootprintCurve> {
    let ends = match shape.head()? {
        "fp_curve" => {
            let pts = shape.find("pts")?.find_all("xy");
            let &[start, _, _, end] = pts.as_slice() else {
                return None;
            };
            let point = |xy: &SexpNode| Some((mm_to_nm(xy.get_f64(1)?), mm_to_nm(xy.get_f64(2)?)));
            [point(start)?, point(end)?]
        }
        "fp_ellipse_arc" => {
            let (start, end) = Ellipse::read(shape)?.ends();
            [start, end].map(|(x, y)| (mm_to_nm(x), mm_to_nm(y)))
        }
        _ => return None,
    };
    Some(FootprintCurve {
        reference: footprint_reference(footprint).unwrap_or_default(),
        uuid: shape.find_str("uuid").unwrap_or_default().to_string(),
        ends: ends.map(place),
    })
}

/// The Edge.Cuts shapes of a board's text: the saved file, or the board KiCad
/// holds, as KiCad serialises it.
fn read_edge_cuts(content: &str) -> EdgeCuts {
    let mut shapes = Vec::new();
    let mut footprint_shapes = 0;
    let mut footprint_edges = Vec::new();
    let mut footprint_curves = Vec::new();
    let mut unplaced_footprints = Vec::new();
    for (start, end) in find_direct_child_blocks(content, "kicad_pcb") {
        let block = &content[start..end];
        if !block.contains(EDGE_CUTS) {
            continue;
        }
        let Some(tag) = block_tag(block) else {
            continue;
        };
        if tag == "footprint" {
            if let Ok(footprint) = parse_sexp(block) {
                let edges: Vec<&SexpNode> = footprint
                    .children()
                    .unwrap_or_default()
                    .iter()
                    .filter(|child| {
                        child
                            .head()
                            .is_some_and(|head| FOOTPRINT_SHAPE_TAGS.contains(&head))
                            && on_edge_cuts(child)
                    })
                    .collect();
                footprint_shapes += edges.len();
                if edges.is_empty() {
                    continue;
                }
                match footprint_place(&footprint) {
                    Ok(place) => {
                        for child in edges {
                            footprint_edges.extend(footprint_edge(&footprint, child, &place));
                            footprint_curves.extend(footprint_curve(&footprint, child, &place));
                        }
                    }
                    Err(reason) => unplaced_footprints.push(format!(
                        "footprint {} owns Edge.Cuts shapes but its placement does not read: {reason}",
                        footprint_reference(&footprint)
                            .as_deref()
                            .unwrap_or("without a reference")
                    )),
                }
            }
            continue;
        }
        let Some(kind) = graphic_kind(tag).filter(|kind| SHAPE_KINDS.contains(kind)) else {
            continue;
        };
        let Ok(node) = parse_sexp(block) else {
            continue;
        };
        if !on_edge_cuts(&node) {
            continue;
        }
        shapes.push(EdgeShape {
            uuid: node.find_str("uuid").unwrap_or_default().to_string(),
            kind,
            origin: block_origin(&node),
            span: find_block_with_leading_whitespace(content, start).unwrap_or((start, end)),
            geometry: shape_geometry(&node),
        });
    }
    EdgeCuts {
        shapes,
        footprint_shapes,
        footprint_edges,
        footprint_curves,
        unplaced_footprints,
    }
}

/// The refusal when a footprint's Edge.Cuts shapes could not be placed: a
/// contour checked without them could cross them.
fn unplaced_footprints_refusal(existing: &EdgeCuts) -> Option<CallToolResult> {
    if existing.unplaced_footprints.is_empty() {
        return None;
    }
    let reasons = existing.unplaced_footprints.clone();
    let message = format!(
        "{}. A new outline cannot be checked against Edge.Cuts that are not placed; \
         nothing was planned or written.",
        reasons.join("; ")
    );
    Some(CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "replace_board_outline".to_string(),
            reasons,
        },
        message,
    ))
}

/// What a dry run promises an apply: the board's Edge.Cuts shapes as read
/// from `source`, and the contours to draw.
fn plan_revision(
    board_path: &Path,
    source: &str,
    content: &str,
    existing: &EdgeCuts,
    contours: &[Vec<Primitive>],
) -> anyhow::Result<String> {
    let mut digest = Sha256::new();
    digest.update(source.as_bytes());
    digest.update([0]);
    digest.update(board_path.canonicalize()?.to_string_lossy().as_bytes());
    for shape in &existing.shapes {
        digest.update([0]);
        digest.update(content[shape.span.0..shape.span.1].trim().as_bytes());
    }
    for contour in contours {
        digest.update([1]);
        for primitive in contour {
            digest.update(format!("{primitive:?}").as_bytes());
        }
    }
    // A contour footprints close rests on their Edge.Cuts too.
    if !contours.iter().all(|contour| closes(contour)) {
        for edge in &existing.footprint_edges {
            digest.update([2]);
            digest.update(format!("{edge:?}").as_bytes());
        }
        for curve in &existing.footprint_curves {
            digest.update([3]);
            digest.update(format!("{curve:?}").as_bytes());
        }
    }
    Ok(format!("sha256:{}", encode_hex(&digest.finalize())))
}

/// The answer both paths give, before what applying adds to it.
fn plan_body(
    contours: &[Vec<Primitive>],
    checked: &Checked,
    existing: &EdgeCuts,
    revision: &str,
    dry_run: bool,
    source: Option<&dxf::Source>,
) -> serde_json::Map<String, Value> {
    let count = |contour: &[Primitive], arcs: bool| {
        contour
            .iter()
            .filter(|primitive| matches!(primitive, Primitive::Arc { .. }) == arcs)
            .count()
    };
    let (x_min, y_min, x_max, y_max) = bounds(&checked.loops.primitives);
    let round = |nm: f64| nm.round() / 1e6;
    let rows = contours.iter().enumerate().map(|(i, contour)| {
        let mut row = json!({
            "role": checked.roles[i].as_str(),
            "line_count": count(contour, false),
            "arc_count": count(contour, true),
        });
        if !checked.footprints[i].is_empty() {
            row["references"] = json!(checked.footprints[i]);
        }
        row
    });
    let body = json!({
        "dry_run": dry_run,
        "plan_revision": revision,
        "contour_count": contours.len(),
        "contours": rows.collect::<Vec<_>>(),
        "line_count": contours.iter().map(|contour| count(contour, false)).sum::<usize>(),
        "arc_count": contours.iter().map(|contour| count(contour, true)).sum::<usize>(),
        "x_min": round(x_min), "y_min": round(y_min),
        "x_max": round(x_max), "y_max": round(y_max),
        "width": round(x_max - x_min), "height": round(y_max - y_min),
        "replaced_count": existing.shapes.len(),
        "replaced": existing.shapes.iter()
            .map(|shape| graphic_json(&shape.uuid, shape.kind, EDGE_CUTS, shape.origin))
            .collect::<Vec<_>>(),
        "footprint_edge_cuts_count": existing.footprint_shapes,
    });
    match body {
        Value::Object(mut map) => {
            if let Some(source) = source {
                map.insert("dxf".to_string(), source.report.clone());
            }
            map
        }
        _ => unreachable!("json! of an object"),
    }
}

fn same_shape(drawn: &Primitive, read: &Primitive) -> bool {
    let same_ends =
        |a: Point, b: Point, c: Point, d: Point| (a == c && b == d) || (a == d && b == c);
    match (*drawn, *read) {
        (Primitive::Line { start, end }, Primitive::Line { start: s, end: e }) => {
            same_ends(start, end, s, e)
        }
        // The mid point read back is any point of the drawn arc: KiCad may
        // store an arc the other way round, with its own midpoint.
        (
            Primitive::Arc { start, mid, end },
            Primitive::Arc {
                start: s,
                mid: m,
                end: e,
            },
        ) => same_ends(start, end, s, e) && on_arc(&ArcCircle::of(start, mid, end), m),
        _ => false,
    }
}

fn on_arc(circle: &ArcCircle, p: Point) -> bool {
    let (dx, dy) = (p.0 as f64 - circle.center.0, p.1 as f64 - circle.center.1);
    (dx.hypot(dy) - circle.radius).abs() <= ARC_MID_TOLERANCE_NM as f64
        && circle.spans(dy.atan2(dx))
}

// An issue report keeps only a fingerprint, and the served message can hold
// the path, counts and coordinates. A report is fingerprinted by one of these
// fixed texts instead, so it names its cause; the test
// `outline_reports_name_their_cause` lists the fingerprints (#2020).
const SHAPE_COUNT_DIFFERS: &str = "Edge.Cuts shape count differs after the write";
const SHAPE_DIFFERS: &str = "an Edge.Cuts shape differs after the write";
const READ_FAILED: &str = "the board could not be read back after the write";
const FILE_NOT_VERIFIED: &str = "the replaced board file could not be verified";

/// Why the board read back after the write does not hold exactly the
/// contours drawn, as the text to report it by and the reason to serve;
/// `None` when it does.
fn readback_mismatch(
    contours: &[Vec<Primitive>],
    after: &EdgeCuts,
) -> Option<(&'static str, String)> {
    let drawn: Vec<&Primitive> = contours.iter().flatten().collect();
    if after.shapes.len() != drawn.len() {
        return Some((
            SHAPE_COUNT_DIFFERS,
            format!(
                "Edge.Cuts holds {} board shapes after the write, not the {} drawn",
                after.shapes.len(),
                drawn.len()
            ),
        ));
    }
    let mut unread: Vec<Option<Primitive>> =
        after.shapes.iter().map(|shape| shape.geometry).collect();
    for (k, primitive) in drawn.iter().enumerate() {
        let found = unread.iter().position(|read| {
            read.as_ref()
                .is_some_and(|read| same_shape(primitive, read))
        });
        match found {
            Some(index) => unread[index] = None,
            None => {
                return Some((
                    SHAPE_DIFFERS,
                    format!("no Edge.Cuts shape read back matches primitive {k} ({primitive:?})"),
                ));
            }
        }
    }
    None
}

const STALE_PLAN: &str = "The plan revision is stale: the board's Edge.Cuts shapes, the contours, or where \
     the board is read from changed since the dry run. Nothing was written; run the dry \
     run again and apply its plan_revision.";

fn readback_uncertain(board_path: &Path, reason: impl Into<String>) -> CallToolResult {
    crate::tools::mutation_outcome_uncertain(board_path, "replace_board_outline", reason)
}

// ─── The writes ───────────────────────────────────────────────────────────────

/// One primitive as a KiCad board shape, in exact nanometres.
fn ipc_item(primitive: &Primitive) -> prost_types::Any {
    use kiapi::common::types::{
        GraphicArcAttributes, GraphicSegmentAttributes, Vector2, graphic_shape::Geometry,
    };
    let vector = |(x_nm, y_nm): Point| Some(Vector2 { x_nm, y_nm });
    let geometry = match primitive.as_kicad_stores() {
        Primitive::Line { start, end } => Geometry::Segment(GraphicSegmentAttributes {
            start: vector(start),
            end: vector(end),
        }),
        Primitive::Arc { start, mid, end } => Geometry::Arc(GraphicArcAttributes {
            start: vector(start),
            mid: vector(mid),
            end: vector(end),
        }),
    };
    // The builder takes millimetres and truncates them; the geometry is set
    // in nanometres so the joints KiCad receives are the ones checked.
    let mut shape = builders::board_segment(EDGE_CUTS, STROKE_WIDTH_MM, 0.0, 0.0, 0.0, 0.0);
    if let Some(graphic) = shape.shape.as_mut() {
        graphic.geometry = Some(geometry);
    }
    builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
}

fn format_primitives(contours: &[Vec<Primitive>]) -> String {
    contours
        .iter()
        .flatten()
        .map(|primitive| match primitive.as_kicad_stores() {
            Primitive::Line { start, end } => format_gr_line(
                nm_to_mm(start.0),
                nm_to_mm(start.1),
                nm_to_mm(end.0),
                nm_to_mm(end.1),
                EDGE_CUTS,
                STROKE_WIDTH_MM,
            ),
            Primitive::Arc { start, mid, end } => format_gr_arc(
                (nm_to_mm(start.0), nm_to_mm(start.1)),
                (nm_to_mm(mid.0), nm_to_mm(mid.1)),
                (nm_to_mm(end.0), nm_to_mm(end.1)),
                EDGE_CUTS,
                STROKE_WIDTH_MM,
            ),
        })
        .collect()
}

async fn handle_replace_board_outline(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);
    let expected = args["expected_plan_revision"].as_str().map(str::to_string);
    if !dry_run && expected.is_none() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "expected_plan_revision".to_string(),
                reason: "required when dry_run is false".to_string(),
            },
            "Apply requires the plan revision returned by a current dry run.",
        ));
    }
    let (contours, source) = match requested_contours(args) {
        Ok(requested) => requested,
        Err(refusal) => return Ok(refusal),
    };
    if let Err(fault) = check_primitives(&contours) {
        return Ok(refused(fault, source.as_ref()));
    }

    let (live_path, live_contours, live_source, live_expected) = (
        board_path.clone(),
        contours.clone(),
        source.clone(),
        expected.clone(),
    );
    let mut capture = ToolFailureCapture::Default;
    let attempt = attempt_ipc_write_in(
        ctx,
        &board_path,
        "board outline replacement",
        move |client, document| {
            let result = replace_live(
                client,
                document,
                &live_path,
                &live_contours,
                live_source.as_ref(),
                live_expected.as_deref().filter(|_| !dry_run),
                &mut capture,
            )?;
            Ok((result, capture))
        },
    )
    .await?;
    let (result, capture) = match attempt {
        BoardWrite::Ipc(answer) => answer,
        BoardWrite::Refused(result) => return Ok(result),
        BoardWrite::File(reason) => {
            let result = replace_in_file(
                &board_path,
                &contours,
                source.as_ref(),
                expected.as_deref().filter(|_| !dry_run),
                &reason,
                &mut capture,
            )?;
            (result, capture)
        }
    };
    // Applied here: the live write's blocking thread cannot reach this call.
    capture.apply_to_current_call();
    Ok(result)
}

/// The plan on the board KiCad holds, or, given the revision a dry run
/// returned, the replacement in one commit, read back.
fn replace_live(
    client: &KiCadIpcClient,
    document: kiapi::common::types::DocumentSpecifier,
    board_path: &Path,
    contours: &[Vec<Primitive>],
    source: Option<&dxf::Source>,
    expected: Option<&str>,
    capture: &mut ToolFailureCapture,
) -> anyhow::Result<CallToolResult> {
    let before = client.save_document_to_string_in(document.clone())?;
    let existing = read_edge_cuts(&before);
    if let Some(refusal) = unplaced_footprints_refusal(&existing) {
        return Ok(refusal);
    }
    let checked = match check_contours(
        contours,
        &existing.footprint_edges,
        &existing.footprint_curves,
    ) {
        Ok(checked) => checked,
        Err(fault) => return Ok(refused(fault, source)),
    };
    let revision = plan_revision(board_path, "ipc", &before, &existing, contours)?;
    let mut body = plan_body(
        contours,
        &checked,
        &existing,
        &revision,
        expected.is_none(),
        source,
    );
    body.insert("source".to_string(), json!("ipc"));
    let Some(expected) = expected else {
        return Ok(CallToolResult::json(&body));
    };
    if expected != revision {
        return Ok(crate::tools::stale_plan_result(board_path, STALE_PLAN));
    }
    let ids: Vec<String> = existing
        .shapes
        .iter()
        .map(|shape| shape.uuid.clone())
        .collect();
    if ids.iter().any(String::is_empty) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "replace_board_outline".to_string(),
                reasons: vec!["KiCad serialised an Edge.Cuts shape with no identifier".to_string()],
            },
            "KiCad serialised an Edge.Cuts shape with no identifier, so it cannot be deleted; \
             nothing was written."
                .to_string(),
        ));
    }
    let items: Vec<prost_types::Any> = contours.iter().flatten().map(ipc_item).collect();

    let mut stale = false;
    let committed =
        client.run_commit_recovering_in(document.clone(), "Replace board outline", |client| {
            // The gate that counts: the outline as it stands inside the commit.
            let current = client.save_document_to_string_in(document.clone())?;
            let now = plan_revision(
                board_path,
                "ipc",
                &current,
                &read_edge_cuts(&current),
                contours,
            )?;
            if now != revision {
                stale = true;
                anyhow::bail!("the board's Edge.Cuts changed before the KiCad commit");
            }
            client.delete_items_in(document.clone(), ids)?;
            client.create_items_in_returning(document.clone(), items)
        });
    if stale {
        return match committed {
            Err(error)
                if error
                    .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
                    .is_some() =>
            {
                Err(error)
            }
            Err(_) => Ok(crate::tools::stale_plan_result(board_path, STALE_PLAN)),
            Ok(_) => Err(anyhow::anyhow!(
                "a stale outline plan committed; the board must be inspected"
            )),
        };
    }
    let created = committed?;
    let drawn: Vec<String> = created
        .iter()
        .filter_map(|item| {
            use prost::Message;
            kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).ok()
        })
        .filter_map(|shape| shape.id.map(|id| id.value))
        .collect();

    let after = match client.save_document_to_string_in(document) {
        Ok(after) => after,
        Err(error) => {
            *capture = ToolFailureCapture::ReportAs(READ_FAILED);
            return Ok(readback_uncertain(
                board_path,
                format!("the board could not be read back: {error:#}"),
            ));
        }
    };
    if let Some((cause, reason)) = readback_mismatch(contours, &read_edge_cuts(&after)) {
        *capture = ToolFailureCapture::ReportAs(cause);
        return Ok(readback_uncertain(board_path, reason));
    }
    body.insert("drawn".to_string(), json!(drawn));
    body.insert("readback_verified".to_string(), json!(true));
    Ok(CallToolResult::json(&body))
}

/// As [`replace_live`], on the saved file when no live KiCad holds the board.
fn replace_in_file(
    board_path: &Path,
    contours: &[Vec<Primitive>],
    source: Option<&dxf::Source>,
    expected: Option<&str>,
    reason: &NoLiveBoard,
    capture: &mut ToolFailureCapture,
) -> anyhow::Result<CallToolResult> {
    let content = read_consistent(board_path)?;
    let existing = read_edge_cuts(&content);
    if let Some(refusal) = unplaced_footprints_refusal(&existing) {
        return Ok(refusal);
    }
    let checked = match check_contours(
        contours,
        &existing.footprint_edges,
        &existing.footprint_curves,
    ) {
        Ok(checked) => checked,
        Err(fault) => return Ok(refused(fault, source)),
    };
    let revision = plan_revision(board_path, "file", &content, &existing, contours)?;
    let mut body = plan_body(
        contours,
        &checked,
        &existing,
        &revision,
        expected.is_none(),
        source,
    );
    body.insert("source".to_string(), json!("file"));
    body.insert("fallback_reason".to_string(), reason.evidence());
    let Some(expected) = expected else {
        return Ok(CallToolResult::json(&body));
    };
    if expected != revision {
        return Ok(crate::tools::stale_plan_result(board_path, STALE_PLAN));
    }

    let mut edits: Vec<SexpEdit> = existing
        .shapes
        .iter()
        .map(|shape| SexpEdit::delete(shape.span.0, shape.span.1))
        .collect();
    let close = content.rfind(')').unwrap_or(content.len());
    // In the board's line ending, as pcbnew saved it (#1513).
    let primitives = as_written_into(&format_primitives(contours), &content);
    edits.push(SexpEdit::insert(close, primitives));
    let next = apply_edits(content.clone(), edits);
    if let Some(failure) = crate::tools::replace_if_unchanged(
        board_path,
        "board",
        "replace_board_outline",
        &content,
        next,
    )? {
        // Names the uncertain outcome; the refusals are not captured at all.
        *capture = ToolFailureCapture::ReportAs(FILE_NOT_VERIFIED);
        return Ok(failure);
    }

    let after = match read_consistent(board_path) {
        Ok(after) => after,
        Err(error) => {
            *capture = ToolFailureCapture::ReportAs(READ_FAILED);
            return Ok(readback_uncertain(
                board_path,
                format!("the board could not be read back: {error}"),
            ));
        }
    };
    let after = read_edge_cuts(&after);
    if let Some((cause, mismatch)) = readback_mismatch(contours, &after) {
        *capture = ToolFailureCapture::ReportAs(cause);
        return Ok(readback_uncertain(board_path, mismatch));
    }
    body.insert(
        "drawn".to_string(),
        json!(
            after
                .shapes
                .iter()
                .map(|shape| shape.uuid.clone())
                .collect::<Vec<_>>()
        ),
    );
    body.insert("readback_verified".to_string(), json!(true));
    body.insert("warning".to_string(), json!(reason.warning()));
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::pcb_board::board_mock::{
        board_document, ctx_talking_to, spawn_kicad_holding_board,
    };
    use std::sync::{Arc, Mutex};

    fn line(start: (f64, f64), end: (f64, f64)) -> Value {
        json!({"type": "line", "start": {"x": start.0, "y": start.1}, "end": {"x": end.0, "y": end.1}})
    }

    fn arc(start: (f64, f64), mid: (f64, f64), end: (f64, f64)) -> Value {
        json!({
            "type": "arc",
            "start": {"x": start.0, "y": start.1},
            "mid": {"x": mid.0, "y": mid.1},
            "end": {"x": end.0, "y": end.1}
        })
    }

    /// The straight edge along y = `y` from x = `x0` to `x1`, the half circle
    /// bulging towards +y.
    fn half_disc(x0: f64, x1: f64, y: f64) -> Value {
        let (centre, radius) = ((x0 + x1) / 2.0, (x1 - x0) / 2.0);
        json!([
            line((x0, y), (x1, y)),
            arc((x1, y), (centre, y + radius), (x0, y))
        ])
    }

    fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64) -> Value {
        json!([
            line((x0, y0), (x1, y0)),
            line((x1, y0), (x1, y1)),
            line((x1, y1), (x0, y1)),
            line((x0, y1), (x0, y0))
        ])
    }

    fn circle(cx: f64, cy: f64, r: f64) -> Value {
        json!([
            arc((cx - r, cy), (cx, cy - r), (cx + r, cy)),
            arc((cx + r, cy), (cx, cy + r), (cx - r, cy))
        ])
    }

    /// A rectangle with tangent corner arcs, its mid points rounded to the
    /// nanometre as a caller's would be.
    fn rounded_rectangle(x0: f64, y0: f64, x1: f64, y1: f64, r: f64) -> Value {
        let d = r * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
        json!([
            line((x0 + r, y0), (x1 - r, y0)),
            arc((x1 - r, y0), (x1 - d, y0 + d), (x1, y0 + r)),
            line((x1, y0 + r), (x1, y1 - r)),
            arc((x1, y1 - r), (x1 - d, y1 - d), (x1 - r, y1)),
            line((x1 - r, y1), (x0 + r, y1)),
            arc((x0 + r, y1), (x0 + d, y1 - d), (x0, y1 - r)),
            line((x0, y1 - r), (x0, y0 + r)),
            arc((x0, y0 + r), (x0 + d, y0 + d), (x0 + r, y0))
        ])
    }

    fn checked(contours: Value) -> Result<Vec<Role>, Fault> {
        closed_through(contours, &[]).map(|checked| checked.roles)
    }

    /// The checks of `contours` on a board whose footprints own `edges`.
    fn closed_through(contours: Value, edges: &[FootprintEdge]) -> Result<Checked, Fault> {
        let contours = parse_contours(&contours)?;
        check_primitives(&contours)?;
        check_contours(&contours, edges, &[])
    }

    fn refusal(contours: Value) -> Fault {
        checked(contours).expect_err("the contours should be refused")
    }

    #[test]
    fn a_half_disc_is_one_outline() {
        assert_eq!(
            checked(json!([half_disc(0.0, 100.0, 0.0)])).unwrap(),
            [Role::Outline]
        );
    }

    #[test]
    fn nesting_alternates_outline_and_cutout_as_kicad_reads_it() {
        let roles = checked(json!([
            rectangle(0.0, 0.0, 100.0, 100.0),
            circle(50.0, 50.0, 20.0),
            rectangle(45.0, 45.0, 55.0, 55.0),
            rectangle(200.0, 0.0, 250.0, 50.0)
        ]))
        .unwrap();
        assert_eq!(
            roles,
            [Role::Outline, Role::Cutout, Role::Outline, Role::Outline]
        );
    }

    #[test]
    fn tangent_corners_meet_only_at_their_joints() {
        assert_eq!(
            checked(json!([rounded_rectangle(0.0, 0.0, 80.0, 50.0, 3.0)])).unwrap(),
            [Role::Outline]
        );
        assert_eq!(
            checked(json!([rounded_rectangle(10.0, 10.0, 12.0, 11.0, 0.4)])).unwrap(),
            [Role::Outline]
        );
    }

    #[test]
    fn a_nanometre_gap_at_a_joint_is_refused() {
        let fault = refusal(json!([[
            line((0.0, 0.0), (10.0, 0.0)),
            line((10.000001, 0.0), (10.0, 10.0)),
            line((10.0, 10.0), (0.0, 0.0))
        ]]));
        assert_eq!(fault.field, "contours[0][1].start");
        assert!(
            fault
                .reason
                .contains("0.000001 mm from where contours[0][0] ends"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn an_open_contour_is_refused() {
        let fault = refusal(json!([[
            line((0.0, 0.0), (10.0, 0.0)),
            line((10.0, 0.0), (10.0, 10.0)),
            line((10.0, 10.0), (0.0, 0.5))
        ]]));
        assert_eq!(fault.field, "contours[0][0].start");
        assert!(fault.reason.contains("does not close"), "{}", fault.reason);
    }

    // ─── Closed through footprints ───────────────────────────────────────────

    /// `reference`'s Edge.Cuts lines and arcs where KiCad places them, named
    /// `<reference>-<index>`.
    fn footprint(reference: &str, primitives: Value) -> Vec<FootprintEdge> {
        let mut contours = parse_contours(&json!([primitives])).unwrap();
        contours
            .remove(0)
            .into_iter()
            .enumerate()
            .map(|(k, geometry)| FootprintEdge {
                reference: reference.to_string(),
                uuid: format!("{reference}-{k}"),
                geometry,
            })
            .collect()
    }

    /// A card edge: the tongue from x0 to x1 on the board edge y, `depth` deep,
    /// its lines listed out of order and two of them drawn backwards.
    fn tongue(reference: &str, x0: f64, x1: f64, y: f64, depth: f64) -> Vec<FootprintEdge> {
        footprint(
            reference,
            json!([
                line((x1, y + depth), (x0, y + depth)),
                line((x0, y), (x0, y + depth)),
                line((x1, y), (x1, y + depth))
            ]),
        )
    }

    /// The 100 x 50 board around a tongue from x 20 to 80 on its bottom edge,
    /// drawn from the tongue's right end to its left.
    fn around_a_tongue() -> Value {
        json!([
            line((80.0, 50.0), (100.0, 50.0)),
            line((100.0, 50.0), (100.0, 0.0)),
            line((100.0, 0.0), (0.0, 0.0)),
            line((0.0, 0.0), (0.0, 50.0)),
            line((0.0, 50.0), (20.0, 50.0))
        ])
    }

    #[test]
    fn a_contour_closes_through_a_footprints_edge_cuts() {
        let edges = tongue("J1", 20.0, 80.0, 50.0, 5.0);
        let checked = closed_through(json!([around_a_tongue()]), &edges).unwrap();
        assert_eq!(checked.roles, [Role::Outline]);
        assert_eq!(checked.footprints, [["J1"]]);
        assert_eq!(
            checked.loops.pieces[0][5..],
            [
                Piece::Footprint(1),
                Piece::Footprint(0),
                Piece::Footprint(2)
            ]
        );
        assert_eq!(
            bounds(&checked.loops.primitives),
            (0.0, 0.0, 100_000_000.0, 55_000_000.0)
        );
    }

    #[test]
    fn contours_close_through_several_footprints_into_one_outline() {
        let mut edges = tongue("J1", 20.0, 80.0, 50.0, 5.0);
        edges.extend(tongue("J2", 30.0, 70.0, 0.0, -5.0));
        let checked = closed_through(
            json!([
                [
                    line((80.0, 50.0), (100.0, 50.0)),
                    line((100.0, 50.0), (100.0, 0.0)),
                    line((100.0, 0.0), (70.0, 0.0))
                ],
                circle(50.0, 25.0, 5.0),
                [
                    line((30.0, 0.0), (0.0, 0.0)),
                    line((0.0, 0.0), (0.0, 50.0)),
                    line((0.0, 50.0), (20.0, 50.0))
                ]
            ]),
            &edges,
        )
        .unwrap();
        assert_eq!(checked.roles, [Role::Outline, Role::Cutout, Role::Outline]);
        assert_eq!(
            checked.footprints,
            [vec!["J2", "J1"], vec![], vec!["J2", "J1"]]
        );
        assert_eq!(checked.loops.primitives.len(), 2);
    }

    #[test]
    fn an_end_off_a_footprints_edge_cuts_is_refused_naming_the_nearest() {
        let mut contour = around_a_tongue();
        contour[4] = line((0.0, 50.0), (20.000001, 50.0));
        let fault = closed_through(json!([contour]), &tongue("J1", 20.0, 80.0, 50.0, 5.0))
            .expect_err("a nanometre off is refused");
        assert_eq!(fault.field, "contours[0][0].start");
        assert!(
            fault.reason.contains(
                "the nearest end being J1's Edge.Cuts line J1-1 at (20, 50), 0.000001 mm away"
            ),
            "{}",
            fault.reason
        );
    }

    /// They lead to where only a contour that closes by itself starts.
    #[test]
    fn footprints_edge_cuts_leading_nowhere_are_refused() {
        let mut edges = tongue("J1", 20.0, 80.0, 50.0, 5.0);
        edges.pop();
        let fault = closed_through(
            json!([around_a_tongue(), rectangle(80.0, 55.0, 90.0, 60.0)]),
            &edges,
        )
        .expect_err("a tongue missing its side closes nothing");
        assert_eq!(fault.field, "contours[0]");
        assert!(
            fault.reason.contains("lead to (80, 55)"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn a_fork_in_the_way_on_is_refused() {
        let mut edges = tongue("J1", 20.0, 80.0, 50.0, 5.0);
        edges.extend(footprint("J3", json!([line((20.0, 50.0), (10.0, 55.0))])));
        let fault = closed_through(json!([around_a_tongue()]), &edges)
            .expect_err("two ways on are refused");
        assert_eq!(fault.field, "contours[0]");
        assert!(
            fault.reason.contains(
                "J1's Edge.Cuts line J1-1, J3's Edge.Cuts line J3-0 all meet at (20, 50)"
            ),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn footprints_edge_cuts_crossing_each_other_are_refused() {
        let edges = footprint(
            "J1",
            json!([
                line((20.0, 50.0), (80.0, 55.0)),
                line((80.0, 55.0), (20.0, 55.0)),
                line((20.0, 55.0), (80.0, 50.0))
            ]),
        );
        let fault = closed_through(json!([around_a_tongue()]), &edges)
            .expect_err("a crossed tongue is refused");
        assert_eq!(fault.field, "contours");
        assert!(
            fault
                .reason
                .contains("J1's Edge.Cuts line J1-0 crosses or touches J1's Edge.Cuts line J1-2"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn contours_meeting_with_no_footprint_between_are_refused() {
        let fault = refusal(json!([
            [
                line((0.0, 0.0), (10.0, 0.0)),
                line((10.0, 0.0), (10.0, 10.0))
            ],
            [
                line((10.0, 10.0), (0.0, 10.0)),
                line((0.0, 10.0), (0.0, 0.0))
            ]
        ]));
        assert_eq!(fault.field, "contours[0][0].start");
        assert!(fault.reason.contains("does not close"), "{}", fault.reason);
    }

    #[test]
    fn a_contour_crossing_the_footprint_edge_cuts_that_close_it_is_refused() {
        let mut contour = around_a_tongue();
        contour[4] = line((0.0, 50.0), (50.0, 60.0));
        contour
            .as_array_mut()
            .unwrap()
            .push(line((50.0, 60.0), (20.0, 50.0)));
        let fault = closed_through(json!([contour]), &tongue("J1", 20.0, 80.0, 50.0, 5.0))
            .expect_err("crossing the tongue is refused");
        assert!(fault.field.starts_with("contours[0]["), "{}", fault.field);
        assert!(
            fault
                .reason
                .contains("crosses or touches J1's Edge.Cuts line"),
            "{}",
            fault.reason
        );
    }

    /// A footprint's line or arc that closes a contour is held to the sizes a
    /// drawn one is; one that closes none is not checked.
    #[test]
    fn footprints_edge_cuts_kicad_cannot_hold_are_refused_where_they_close_a_contour() {
        let shallow = tongue("J1", 20.0, 80.0, 50.0, 0.001);
        let fault = closed_through(json!([around_a_tongue()]), &shallow)
            .expect_err("a side of 0.001 mm is refused");
        assert_eq!(fault.field, "contours");
        assert!(
            fault.reason.contains(
                "J1's Edge.Cuts line J1-1 closes a contour, but the line is 0.001 mm long"
            ),
            "{}",
            fault.reason
        );
        assert!(closed_through(json!([rectangle(0.0, 0.0, 10.0, 10.0)]), &shallow).is_ok());

        // As in `an_arc_whose_centre_kicad_cannot_hold_is_refused`: chords
        // within 0.001 mm of it would never end.
        let straight = footprint(
            "J2",
            json!([arc((0.0, 0.0), (50.0, 0.000001), (100.000001, 0.000002))]),
        );
        let fault = closed_through(
            json!([[
                line((100.000001, 0.000002), (100.0, 10.0)),
                line((100.0, 10.0), (0.0, 0.0))
            ]]),
            &straight,
        )
        .expect_err("an arc whose centre KiCad cannot hold is refused");
        assert_eq!(fault.field, "contours");
        assert!(
            fault
                .reason
                .contains("J2's Edge.Cuts arc J2-0 closes a contour, but the arc is so nearly"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn a_line_of_kicads_minimum_or_less_is_refused() {
        let sliver = |side: f64| {
            json!([[
                line((0.0, 0.0), (10.0, 0.0)),
                line((10.0, 0.0), (10.0, side)),
                line((10.0, side), (0.0, 0.0))
            ]])
        };
        let fault = refusal(sliver(0.001));
        assert_eq!(fault.field, "contours[0][1]");
        assert!(fault.reason.contains("0.001 mm long"), "{}", fault.reason);
        assert!(checked(sliver(0.0011)).is_ok());
    }

    #[test]
    fn an_arc_of_kicads_minimum_or_less_is_refused() {
        let fault = refusal(json!([[
            arc((0.0, 0.0), (0.0004, 0.0002), (0.0008, 0.0)),
            line((0.0008, 0.0), (0.0, 0.0))
        ]]));
        assert_eq!(fault.field, "contours[0][0]");
        assert!(
            fault.reason.contains("0.000894 mm start to mid to end"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn an_arc_is_measured_through_the_mid_point_given() {
        // Through the arc's own midpoint it would measure 0.00108 mm, but
        // KiCad keeps this mid and measures through it.
        let fault = refusal(json!([[
            arc((0.0, 0.0), (0.000028, 0.000056), (0.0009, 0.0)),
            line((0.0009, 0.0), (0.0, 0.0))
        ]]));
        assert_eq!(fault.field, "contours[0][0]");
        assert!(
            fault.reason.contains("0.000937 mm start to mid to end"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn an_arc_whose_centre_kicad_cannot_hold_is_refused() {
        // A nanometre off a straight line: its centre is about 1e17 mm away,
        // and chords within 0.001 mm of it would never end.
        let fault = refusal(json!([[
            arc((0.0, 0.0), (50.0, 0.000001), (100.000001, 0.000002)),
            line((100.000001, 0.000002), (100.0, 10.0)),
            line((100.0, 10.0), (0.0, 0.0))
        ]]));
        assert_eq!(fault.field, "contours[0][0]");
        assert!(
            fault.reason.contains("centre lies beyond"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn an_arc_through_three_points_on_a_line_is_refused() {
        let fault = refusal(json!([[
            line((0.0, 0.0), (10.0, 0.0)),
            arc((10.0, 0.0), (5.0, 0.0), (0.0, 0.0))
        ]]));
        assert_eq!(fault.field, "contours[0][1]");
        assert!(fault.reason.contains("lie on one line"), "{}", fault.reason);
    }

    #[test]
    fn a_coordinate_kicad_would_clamp_is_refused() {
        let fault = refusal(json!([rectangle(0.0, 0.0, 3000.0, 10.0)]));
        assert_eq!(fault.field, "contours[0][0].end.x");
        assert!(fault.reason.contains("2147.483637"), "{}", fault.reason);
    }

    #[test]
    fn a_contour_crossing_itself_is_refused() {
        let fault = refusal(json!([[
            line((0.0, 0.0), (10.0, 10.0)),
            line((10.0, 10.0), (10.0, 0.0)),
            line((10.0, 0.0), (0.0, 10.0)),
            line((0.0, 10.0), (0.0, 0.0))
        ]]));
        assert_eq!(fault.field, "contours[0][0]");
        assert!(
            fault.reason.contains("contours[0][2] at (5, 5)"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn overlapping_contours_are_refused() {
        let fault = refusal(json!([
            rectangle(0.0, 0.0, 10.0, 10.0),
            rectangle(5.0, 5.0, 15.0, 15.0)
        ]));
        assert!(
            fault.reason.contains("crosses or touches contours[1]"),
            "{}",
            fault.reason
        );
    }

    #[test]
    fn a_cutout_touching_the_outline_is_refused() {
        let fault = refusal(json!([
            rectangle(0.0, 0.0, 100.0, 100.0),
            [
                line((50.0, 0.0), (60.0, 10.0)),
                line((60.0, 10.0), (40.0, 10.0)),
                line((40.0, 10.0), (50.0, 0.0))
            ]
        ]));
        assert_eq!(fault.field, "contours[0][0]");
        assert!(fault.reason.contains("at (50, 0)"), "{}", fault.reason);
    }

    #[test]
    fn a_line_doubling_back_is_refused_and_a_straight_run_is_not() {
        let fault = refusal(json!([[
            line((0.0, 0.0), (10.0, 0.0)),
            line((10.0, 0.0), (5.0, 0.0)),
            line((5.0, 0.0), (5.0, 5.0)),
            line((5.0, 5.0), (0.0, 0.0))
        ]]));
        assert_eq!(fault.field, "contours[0][0]");
        let fault = refusal(json!([[
            line((0.0, 0.0), (10.0, 0.0)),
            line((10.0, 0.0), (0.0, 0.0))
        ]]));
        assert!(
            fault.reason.contains("touches contours[0][1]"),
            "{}",
            fault.reason
        );
        assert!(
            checked(json!([[
                line((0.0, 0.0), (5.0, 0.0)),
                line((5.0, 0.0), (10.0, 0.0)),
                line((10.0, 0.0), (10.0, 10.0)),
                line((10.0, 10.0), (0.0, 0.0))
            ]]))
            .is_ok()
        );
    }

    #[test]
    fn a_contour_poking_through_an_arc_is_refused() {
        let fault = refusal(json!([
            half_disc(-50.0, 50.0, 0.0),
            rectangle(-1.0, 45.0, 1.0, 55.0)
        ]));
        assert!(
            fault.field == "contours[0][1]" && fault.reason.contains("contours[1]"),
            "{fault:?}"
        );
    }

    #[test]
    fn a_crossing_ten_micrometres_deep_into_an_arc_is_found() {
        // The arc tops out at y = 50; the rectangle's lower edge sits 0.01 mm
        // inside it, so its sides cross the arc about 7.5 µm in.
        let fault = refusal(json!([
            half_disc(-50.0, 50.0, 0.0),
            rectangle(-0.5, 49.99, 0.5, 60.0)
        ]));
        assert!(fault.reason.contains("contours[1]"), "{fault:?}");
        assert!(
            checked(json!([
                half_disc(-50.0, 50.0, 0.0),
                rectangle(-0.5, 50.01, 0.5, 60.0)
            ]))
            .is_ok()
        );
    }

    #[test]
    fn the_box_takes_in_an_arcs_bulge() {
        let contours = parse_contours(&json!([half_disc(10.0, 30.0, 5.0)])).unwrap();
        let (x0, y0, x1, y1) = bounds(&contours);
        assert_eq!((x0, y0, x1, y1), (10e6, 5e6, 30e6, 15e6));
    }

    #[test]
    fn millimetres_are_written_exactly() {
        assert_eq!(mm_text(299_999), "0.299999");
        assert_eq!(mm_text(-1_500_000), "-1.5");
        assert_eq!(mm_text(2_000_000), "2");
        assert_eq!(
            parse_point(&json!({"x": 0.3, "y": -0.0000004}), "p").unwrap(),
            (300_000, 0)
        );
    }

    #[test]
    fn a_read_back_arc_may_be_reversed_with_any_mid_point_on_it() {
        // A half circle about (5, 0) mm through (8, 4) mm.
        let drawn = Primitive::Arc {
            start: (0, 0),
            mid: (8_000_000, 4_000_000),
            end: (10_000_000, 0),
        };
        let reversed = |mid| Primitive::Arc {
            start: (10_000_000, 0),
            mid,
            end: (0, 0),
        };
        assert!(same_shape(&drawn, &reversed((5_000_000, 5_000_000))));
        assert!(same_shape(
            &drawn,
            &reversed((5_000_000, 5_000_000 + ARC_MID_TOLERANCE_NM))
        ));
        assert!(!same_shape(
            &drawn,
            &reversed((5_000_000, 5_000_000 + ARC_MID_TOLERANCE_NM + 1))
        ));
        assert!(
            !same_shape(&drawn, &reversed((5_000_000, -5_000_000))),
            "the other half"
        );
    }

    // ─── On a saved board ────────────────────────────────────────────────────

    /// A board KiCad 10.0.6 made and saved: a rounded outline, a footprint
    /// with a slot on Edge.Cuts, and texts on F.SilkS and Edge.Cuts.
    const BOARD: &str =
        include_str!("../../../copperpour-core/tests/fixtures/board_outline_kicad10.kicad_pcb");

    /// Boards KiCad 10.0.8 saved whose only Edge.Cuts are MECH1's, a footprint
    /// at (100, 100) drawing an outline of 11 lines and 8 arcs and a cut-out
    /// (issue #27). In `OPEN_OUTLINE` its outline lacks the right edge from
    /// (170, 53) to (170, 147); `MECH1_ROTATED` turns it 30°, `MECH1_BACK`
    /// flips it and turns it 150°.
    const OPEN_OUTLINE: &str = include_str!(
        "../../../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/open_outline.kicad_pcb"
    );
    const MECH1_ROTATED: &str = include_str!(
        "../../../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/mech1_rotated.kicad_pcb"
    );
    const MECH1_BACK: &str = include_str!(
        "../../../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/mech1_back.kicad_pcb"
    );
    /// The same two boards re-saved by KiCad 10.99, which places a footprint
    /// with `(transform …)` (`kicad_10_99_footprint_frame/README.md`).
    const MECH1_ROTATED_10_99: &str = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/mech1_rotated.kicad_pcb"
    );
    const MECH1_BACK_10_99: &str = include_str!(
        "../../../copperpour-sexp/tests/fixtures/kicad_10_99_footprint_frame/mech1_back.kicad_pcb"
    );
    /// CURVE1 alone at (100, 100): its Edge.Cuts are a 20 mm square whose left
    /// side is a Bézier, from (90, 110) to (90, 90).
    const CURVE_OUTLINE: &str = include_str!(
        "../../../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/curve_outline.kicad_pcb"
    );

    /// The edge `OPEN_OUTLINE` lacks.
    fn right_edge() -> Value {
        json!([[line((170.0, 53.0), (170.0, 147.0))]])
    }

    /// `OPEN_OUTLINE` with MECH1 turned half a turn about (170, 100), the
    /// middle of the edge it lacks, to (240, 100): its outline's ends swap
    /// places, and it closes the same right edge around another shape. Only
    /// the footprint's place changes: pcbnew 10.0.8 holding this text saves
    /// MECH1's lines and arcs with the same points, in another order.
    fn turned_open_outline() -> String {
        let at = "\t\t(at 100 100)\n";
        assert_eq!(OPEN_OUTLINE.matches(at).count(), 1);
        OPEN_OUTLINE.replace(at, "\t\t(at 240 100 180)\n")
    }

    /// The outline's four lines and four arcs in `BOARD`, in file order.
    const OUTLINE: [&str; 8] = [
        "80edbc7e-cfe2-4a25-8a20-50f6482b355a",
        "d65cb623-1a39-4ce1-b085-f6d28c25ed89",
        "5c5a0563-f438-47a3-b716-ae29a96ff9cb",
        "cb0492d0-0236-402c-8517-3004c6fffded",
        "9381393c-54d8-41c0-996d-bbd7bff0976a",
        "fcda717d-f245-4248-9001-6b9aaa541cab",
        "844e3a41-ac63-45da-ae74-5da2309a8ae2",
        "20fade57-bab5-4d53-b70f-de40265164a6",
    ];

    /// What the tool must leave on `BOARD`: the footprint's Edge.Cuts slot,
    /// the silkscreen text and the text on Edge.Cuts.
    const KEPT: [&str; 3] = [
        "43d37a15-8750-41b9-9cc8-721c18b000e4",
        "323f9e8d-3648-434d-8fec-16fa74d87abb",
        "a29de0ab-5535-43c9-a5ee-8839b9ac95ff",
    ];

    /// `BOARD` with one outline line moved 1 mm.
    fn moved_board() -> String {
        let moved = BOARD.replace("(end 97 0)", "(end 97 1)");
        assert_ne!(moved, BOARD);
        moved
    }

    fn board_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        copperpour_tool_api::test_support::temp_file("board.kicad_pcb", content)
    }

    fn body(result: &CallToolResult) -> Value {
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
            }
            other => panic!("expected text content, got {other:?}"),
        }
    }

    async fn call(args: Value, ctx: &ToolContext) -> CallToolResult {
        handle_replace_board_outline(&args, ctx).await.unwrap()
    }

    use copperpour_tool_api::test_support::test_ctx as file_ctx;

    /// A 100 mm by 80 mm board with 3 mm corners at (100, 100), the corners'
    /// mid points given to four decimals.
    fn rounded_by_four_decimals() -> Value {
        json!([
            line((103.0, 100.0), (197.0, 100.0)),
            arc((197.0, 100.0), (199.1213, 100.8787), (200.0, 103.0)),
            line((200.0, 103.0), (200.0, 177.0)),
            arc((200.0, 177.0), (199.1213, 179.1213), (197.0, 180.0)),
            line((197.0, 180.0), (103.0, 180.0)),
            arc((103.0, 180.0), (100.8787, 179.1213), (100.0, 177.0)),
            line((100.0, 177.0), (100.0, 103.0)),
            arc((100.0, 103.0), (100.8787, 100.8787), (103.0, 100.0))
        ])
    }

    /// A half disc of radius 25 mm about (100, 100), its arc given by `mid`.
    fn half_disc_through(mid: (f64, f64)) -> Value {
        json!([
            line((75.0, 100.0), (125.0, 100.0)),
            arc((125.0, 100.0), mid, (75.0, 100.0))
        ])
    }

    /// `contour` followed the other way round.
    fn backwards(contour: &Value) -> Value {
        let mut primitives = contour.as_array().unwrap().clone();
        primitives.reverse();
        for primitive in &mut primitives {
            let start = primitive["start"].take();
            primitive["start"] = primitive["end"].take();
            primitive["end"] = start;
        }
        json!(primitives)
    }

    #[tokio::test]
    async fn a_dry_run_lists_the_outline_and_writes_nothing() {
        let (_dir, board) = board_file(BOARD);
        let result = call(
            json!({"board": board, "contours": [half_disc(0.0, 100.0, 0.0)]}),
            &file_ctx(),
        )
        .await;
        assert!(!result.is_error, "{}", body(&result));
        let answer = body(&result);
        assert_eq!(answer["dry_run"], true);
        assert_eq!(answer["source"], "file");
        assert_eq!(answer["replaced_count"], 8);
        assert_eq!(answer["replaced"][0]["uuid"], OUTLINE[0]);
        assert_eq!(answer["footprint_edge_cuts_count"], 1);
        assert_eq!(
            answer["contours"],
            json!([{"role": "outline", "line_count": 1, "arc_count": 1}])
        );
        assert_eq!(
            (answer["x_min"].clone(), answer["y_max"].clone()),
            (json!(0.0), json!(50.0))
        );
        assert!(
            answer["plan_revision"]
                .as_str()
                .unwrap()
                .starts_with("sha256:")
        );
        assert!(answer.get("drawn").is_none());
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    #[tokio::test]
    async fn an_apply_replaces_only_the_boards_edge_cuts_shapes() {
        let (_dir, board) = board_file(BOARD);
        let ctx = file_ctx();
        let contours = json!([half_disc(0.0, 100.0, 0.0), circle(20.0, 20.0, 0.3)]);
        let plan = body(&call(json!({"board": board, "contours": contours}), &ctx).await);
        let result = call(
            json!({
                "board": board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &ctx,
        )
        .await;
        assert!(!result.is_error, "{}", body(&result));
        let answer = body(&result);
        assert_eq!(answer["readback_verified"], true);
        assert_eq!(answer["drawn"].as_array().unwrap().len(), 4);
        assert_eq!(answer["contours"][1]["role"], "cutout");
        assert!(answer["warning"].is_string());

        let after = std::fs::read_to_string(&board).unwrap();
        for gone in OUTLINE {
            assert!(!after.contains(gone), "{gone} survived: {after}");
        }
        for kept in KEPT {
            assert!(after.contains(kept), "{kept} was removed: {after}");
        }
        assert!(after.contains("(start 20.3 20)"), "{after}");
        let edge = read_edge_cuts(&after);
        assert_eq!(edge.shapes.len(), 4);
        assert_eq!(edge.footprint_shapes, 1);
        parse_sexp(&after).expect("the board still parses");
    }

    /// The saved file holds every arc the way KiCad stores it, so KiCad keeps
    /// the arc when it opens the board (#2020).
    #[tokio::test]
    async fn an_apply_writes_arcs_the_way_kicad_stores_them() {
        let cases = [
            (
                rounded_by_four_decimals(),
                vec![
                    "(start 197 100) (mid 199.1213 100.8787) (end 200 103)",
                    "(start 200 177) (mid 199.1213 179.1213) (end 197 180)",
                    "(start 103 180) (mid 100.8787 179.1213) (end 100 177)",
                    "(start 100 103) (mid 100.8787 100.8787) (end 103 100)",
                ],
            ),
            (
                half_disc_through((107.0, 124.0)),
                vec!["(start 125 100) (mid 107 124) (end 75 100)"],
            ),
            (
                half_disc_through((124.0, 107.0)),
                vec!["(start 125 100) (mid 100 125) (end 75 100)"],
            ),
        ];
        for (contour, arcs) in cases {
            for contour in [backwards(&contour), contour] {
                let (_dir, board) = board_file(BOARD);
                let ctx = file_ctx();
                let contours = json!([contour]);
                let plan = body(&call(json!({"board": board, "contours": contours}), &ctx).await);
                let result = call(
                    json!({
                        "board": board,
                        "contours": contours,
                        "dry_run": false,
                        "expected_plan_revision": plan["plan_revision"]
                    }),
                    &ctx,
                )
                .await;
                assert!(!result.is_error, "{}", body(&result));
                let after = std::fs::read_to_string(&board).unwrap();
                let after = after.split_whitespace().collect::<Vec<_>>().join(" ");
                for arc in &arcs {
                    assert!(after.contains(arc), "{arc} is not in {after}");
                }
            }
        }
    }

    /// On a board pcbnew saved in CRLF, the new outline goes in in CRLF too
    /// (#1513).
    #[tokio::test]
    async fn an_apply_on_a_crlf_board_writes_crlf() {
        let (_dir, board) = board_file(&BOARD.replace("\r\n", "\n").replace('\n', "\r\n"));
        let ctx = file_ctx();
        let contours = json!([half_disc(0.0, 100.0, 0.0), circle(20.0, 20.0, 0.3)]);
        let plan = body(&call(json!({"board": board, "contours": contours}), &ctx).await);
        let result = call(
            json!({
                "board": board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &ctx,
        )
        .await;
        assert!(!result.is_error, "{}", body(&result));
        let after = std::fs::read_to_string(&board).unwrap();
        assert_eq!(read_edge_cuts(&after).shapes.len(), 4);
        let other_breaks = after.replace("\r\n", "");
        assert!(
            !other_breaks.contains(['\n', '\r']),
            "a line break other than CRLF: {after:?}"
        );
    }

    #[tokio::test]
    async fn an_apply_needs_the_dry_runs_revision() {
        let (_dir, board) = board_file(BOARD);
        let result = call(
            json!({"board": board, "contours": [half_disc(0.0, 100.0, 0.0)], "dry_run": false}),
            &file_ctx(),
        )
        .await;
        assert!(result.is_error);
        assert!(body(&result).to_string().contains("expected_plan_revision"));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    #[tokio::test]
    async fn a_stale_revision_writes_nothing() {
        let (_dir, board) = board_file(BOARD);
        let ctx = file_ctx();
        let contours = json!([half_disc(0.0, 100.0, 0.0)]);
        let plan = body(&call(json!({"board": board, "contours": contours}), &ctx).await);
        let moved = moved_board();
        std::fs::write(&board, &moved).unwrap();
        let result = call(
            json!({
                "board": board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &ctx,
        )
        .await;
        assert!(result.is_error);
        assert!(
            body(&result).to_string().contains("stale"),
            "{}",
            body(&result)
        );
        assert_eq!(std::fs::read_to_string(&board).unwrap(), moved);
    }

    #[tokio::test]
    async fn a_refused_contour_writes_nothing() {
        let (_dir, board) = board_file(BOARD);
        let result = call(
            json!({
                "board": board,
                "contours": [[line((0.0, 0.0), (10.0, 0.0)), line((10.0, 0.0), (0.0, 1.0))]],
                "dry_run": false,
                "expected_plan_revision": "sha256:any"
            }),
            &file_ctx(),
        )
        .await;
        assert!(result.is_error);
        assert!(body(&result).to_string().contains("contours[0][0].start"));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    // ─── From a DXF file ─────────────────────────────────────────────────────

    /// The board whose Edge.Cuts KiCad plotted to the two `edge_stitching_*.dxf`
    /// (`dxf_outline/README.md`).
    const PLOTTED: &str =
        include_str!("../../../copperpour-core/tests/fixtures/edge_stitching_kicad10.kicad_pcb");

    fn dxf_fixture(name: &str) -> String {
        format!(
            "{}/../copperpour-core/tests/fixtures/dxf_outline/{name}",
            env!("CARGO_MANIFEST_DIR")
        )
    }

    /// Plotted in millimetres or in inches, the drawing puts back every line
    /// and arc of the board's own outline to the nanometre.
    #[tokio::test]
    async fn a_dxf_kicad_plotted_draws_the_outline_it_was_plotted_from() {
        for (file, units) in [
            ("edge_stitching_mm.dxf", "mm"),
            ("edge_stitching_in.dxf", "in"),
        ] {
            let (_dir, board) = board_file(PLOTTED);
            let mut args = json!({
                "board": board,
                "dxf": { "path": dxf_fixture(file), "layer": "Edge.Cuts" }
            });
            let plan = body(&call(args.clone(), &file_ctx()).await);
            assert_eq!(plan["replaced_count"], 13, "{plan}");
            let roles: Vec<&Value> = plan["contours"]
                .as_array()
                .unwrap()
                .iter()
                .map(|contour| &contour["role"])
                .collect();
            assert_eq!(roles, ["outline", "cutout", "cutout"], "{plan}");
            assert_eq!(
                (
                    &plan["x_min"],
                    &plan["y_min"],
                    &plan["x_max"],
                    &plan["y_max"]
                ),
                (&json!(100.0), &json!(50.0), &json!(160.0), &json!(90.0))
            );
            assert_eq!(
                plan["dxf"],
                json!({
                    "units": units,
                    "skipped_paper_space_count": 0,
                    "largest_gap_closed_mm": 0.0
                })
            );
            assert_eq!(std::fs::read_to_string(&board).unwrap(), PLOTTED);

            args["dry_run"] = json!(false);
            args["expected_plan_revision"] = plan["plan_revision"].clone();
            let applied = body(&call(args, &file_ctx()).await);
            assert_eq!(applied["readback_verified"], true, "{applied}");
            let written = read_edge_cuts(&std::fs::read_to_string(&board).unwrap());
            assert_eq!(written.shapes.len(), 18);
            let original = read_edge_cuts(PLOTTED);
            let plotted: Vec<Primitive> =
                original.shapes.iter().filter_map(|s| s.geometry).collect();
            assert_eq!(plotted.len(), 12);
            for primitive in plotted {
                assert!(
                    written
                        .shapes
                        .iter()
                        .filter_map(|shape| shape.geometry)
                        .any(|read| same_shape(&primitive, &read)),
                    "{file} lacks {primitive:?}"
                );
            }
        }
    }

    /// Without a layer the plot holds J1's drill circle twice, on Edge.Cuts
    /// and on F.Fab. The checks `contours` meets refuse that, naming the
    /// entities and not a place in an argument the caller never gave.
    #[tokio::test]
    async fn a_served_dxf_the_checks_refuse_is_named_by_its_entities() {
        let (_dir, board) = board_file(PLOTTED);
        let (is_error, answer, _) = crate::test_support::served_tool(
            "replace_board_outline",
            json!({ "board": board, "dxf": { "path": dxf_fixture("edge_stitching_mm.dxf") } }),
        )
        .await;
        assert!(is_error, "{answer}");
        assert_eq!(answer["error"]["kind"], "invalid_argument", "{answer}");
        assert_eq!(answer["error"]["field"], "dxf.path", "{answer}");
        let reason = answer["error"]["reason"].as_str().unwrap();
        assert!(reason.starts_with("the CIRCLE at line "), "{reason}");
        assert!(
            reason.contains("crosses or touches the CIRCLE at line "),
            "{reason}"
        );
        assert!(!reason.contains("contours["), "{reason}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), PLOTTED);
    }

    /// The edge `OPEN_OUTLINE` lacks, drawn in a DXF: MECH1's Edge.Cuts close
    /// it as they close `contours`.
    #[tokio::test]
    async fn a_dxf_left_open_closes_through_a_footprints_edge_cuts() {
        let (dir, board) = board_file(OPEN_OUTLINE);
        let edge = "0 SECTION 2 ENTITIES 0 LINE 10 170 20 -53 11 170 21 -147 0 ENDSEC 0 EOF";
        let path = dir.path().join("edge.dxf");
        std::fs::write(&path, edge.replace(' ', "\n")).unwrap();
        let args = json!({ "board": board, "dxf": { "path": path, "units": "mm" } });
        let plan = body(&call(args, &file_ctx()).await);
        assert_eq!(
            plan["contours"],
            json!([{"role": "outline", "line_count": 1, "arc_count": 0, "references": ["MECH1"]}]),
            "{plan}"
        );
    }

    #[tokio::test]
    async fn a_dxf_changed_after_the_dry_run_writes_nothing() {
        let (dir, board) = board_file(PLOTTED);
        let drawing = std::fs::read_to_string(dxf_fixture("edge_stitching_mm.dxf")).unwrap();
        let in_mm = "$INSUNITS\n  70\n4\n";
        assert!(drawing.contains(in_mm));
        let path = dir.path().join("outline.dxf");
        std::fs::write(&path, &drawing).unwrap();
        let mut args = json!({ "board": board, "dxf": { "path": path, "layer": "Edge.Cuts" } });
        let plan = body(&call(args.clone(), &file_ctx()).await);

        std::fs::write(&path, drawing.replace(in_mm, "$INSUNITS\n  70\n5\n")).unwrap();
        args["dry_run"] = json!(false);
        args["expected_plan_revision"] = plan["plan_revision"].clone();
        let result = call(args, &file_ctx()).await;
        assert!(result.is_error);
        assert_eq!(body(&result)["error"]["kind"], "stale_target");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), PLOTTED);
    }

    #[tokio::test]
    async fn a_missing_dxf_and_a_doubled_or_absent_source_write_nothing() {
        let (dir, board) = board_file(BOARD);
        let missing = json!({ "path": dir.path().join("missing.dxf") });
        let contours = json!([rectangle(0.0, 0.0, 10.0, 10.0)]);
        for (args, kind, text) in [
            (
                json!({ "dxf": missing }),
                "file_not_found",
                "could not be read",
            ),
            (
                json!({ "dxf": missing, "contours": contours }),
                "invalid_argument",
                "either 'contours' or 'dxf', not both",
            ),
            (
                json!({}),
                "invalid_argument",
                "either 'contours' or 'dxf' is required",
            ),
        ] {
            let mut args = args;
            args["board"] = json!(board);
            let result = call(args, &file_ctx()).await;
            assert!(result.is_error);
            let body = body(&result);
            assert_eq!(body["error"]["kind"], kind, "{body}");
            assert!(body["message"].as_str().unwrap().contains(text), "{body}");
        }
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    /// The boxes KiCad 10.0.8 gives MECH1's outline and its cut-out once it
    /// has read each board (`footprint_outline_kicad10/README.md`, *Oracle*).
    /// The outline is symmetric about MECH1's origin and the cut-out is not,
    /// so the cut-out's box shows a flip read the wrong way round.
    #[test]
    fn footprint_edge_cuts_are_read_where_kicad_places_them() {
        type Bounds = (f64, f64, f64, f64);
        let mm = |(x0, y0, x1, y1): Bounds| (x0 / 1e6, y0 / 1e6, x1 / 1e6, y1 / 1e6);
        let inside = |(x0, y0, x1, y1): Bounds, k: Bounds| {
            x0 >= k.0 - 1e-6 && y0 >= k.1 - 1e-6 && x1 <= k.2 + 1e-6 && y1 <= k.3 + 1e-6
        };
        for (name, board, outline, cut_out) in [
            (
                "turned",
                MECH1_ROTATED,
                (15.476298, 22.796806, 184.523702, 177.203194),
                (78.21171, 114.118624, 102.147274, 131.862137),
            ),
            (
                "flipped and turned",
                MECH1_BACK,
                (15.476298, 22.796806, 184.523701, 177.203193),
                (97.852725, 114.118624, 121.788291, 131.862136),
            ),
            (
                "turned, KiCad 10.99",
                MECH1_ROTATED_10_99,
                (15.476298, 22.796806, 184.523702, 177.203194),
                (78.21171, 114.118624, 102.147274, 131.862137),
            ),
            (
                "flipped and turned, KiCad 10.99",
                MECH1_BACK_10_99,
                (15.476298, 22.796806, 184.523701, 177.203193),
                (97.852725, 114.118624, 121.788291, 131.862136),
            ),
        ] {
            let edges = read_edge_cuts(board).footprint_edges;
            assert_eq!(edges.len(), 27, "{name}");
            assert!(edges.iter().all(|edge| edge.reference == "MECH1"), "{name}");
            let geometry: Vec<Primitive> = edges.iter().map(|edge| edge.geometry).collect();
            let cut: Vec<Primitive> = geometry
                .iter()
                .copied()
                .filter(|&primitive| inside(mm(bounds(&[vec![primitive]])), cut_out))
                .collect();
            assert_eq!(cut.len(), 8, "{name}: the cut-out's lines and arcs");
            for (read, kicad) in [
                (mm(bounds(&[geometry])), outline),
                (mm(bounds(&[cut])), cut_out),
            ] {
                assert!(
                    inside(read, kicad) && inside(kicad, read),
                    "{name}: {read:?} for {kicad:?}"
                );
            }
        }
    }

    /// CURVE1's lines lead from (90, 90) round to (90, 110), closing a contour
    /// drawn on their left, and its Bézier ends on both points.
    #[test]
    fn a_footprints_edge_cuts_curve_on_the_way_on_is_refused() {
        let footprints = read_edge_cuts(CURVE_OUTLINE);
        let contours = parse_contours(&json!([[
            line((90.0, 110.0), (60.0, 110.0)),
            line((60.0, 110.0), (60.0, 90.0)),
            line((60.0, 90.0), (90.0, 90.0))
        ]]))
        .unwrap();
        let fault = check_contours(
            &contours,
            &footprints.footprint_edges,
            &footprints.footprint_curves,
        )
        .expect_err("the curve meets the way on");
        assert_eq!(fault.field, "contours[0]");
        assert!(
            fault.reason.contains(
                "CURVE1's Edge.Cuts curve 5ce0a107-aac4-465e-9ad5-2dc21f53ecce ends at (90, 90)"
            ),
            "{}",
            fault.reason
        );
    }

    /// MECH1 draws a line and half an ellipse between the same two points, so a
    /// contour that ends on the line ends on the arc too (#1901).
    #[test]
    fn a_footprints_elliptical_arc_on_the_way_on_is_refused() {
        let footprints = read_edge_cuts(include_str!(
            "../../../copperpour-sexp/tests/fixtures/elliptical_outline_kicad11/footprint_ellipses.kicad_pcb"
        ));
        let [edge] = footprints.footprint_edges.as_slice() else {
            panic!("MECH1's line alone is an edge");
        };
        let (start, end) = (edge.geometry.start(), edge.geometry.end());
        for (from, to) in [(start, end), (end, start)] {
            let contours = vec![vec![Primitive::Line {
                start: from,
                end: to,
            }]];
            let fault = check_contours(
                &contours,
                &footprints.footprint_edges,
                &footprints.footprint_curves,
            )
            .expect_err("the elliptical arc meets the way on");
            assert!(
                fault.reason.contains("MECH1's Edge.Cuts curve"),
                "{}",
                fault.reason
            );
        }
    }

    /// A plan footprints close goes stale when a curve of theirs moves, as
    /// when a line or arc does.
    #[test]
    fn a_footprints_curve_is_in_an_open_contours_plan_revision() {
        let (_dir, board) = board_file(CURVE_OUTLINE);
        let moved = CURVE_OUTLINE.replace("(xy -10 10) (xy -15 5)", "(xy -10 11) (xy -15 5)");
        assert_ne!(moved, CURVE_OUTLINE);
        let open = parse_contours(&json!([[line((0.0, 0.0), (10.0, 0.0))]])).unwrap();
        let revision =
            |text: &str| plan_revision(&board, "file", text, &read_edge_cuts(text), &open).unwrap();
        assert_ne!(revision(CURVE_OUTLINE), revision(&moved));
    }

    #[tokio::test]
    async fn an_outline_a_footprint_closes_is_drawn_and_read_back() {
        let (_dir, board) = board_file(OPEN_OUTLINE);
        let ctx = file_ctx();
        let plan = body(&call(json!({"board": board, "contours": right_edge()}), &ctx).await);
        assert_eq!(
            plan["contours"],
            json!([{"role": "outline", "line_count": 1, "arc_count": 0, "references": ["MECH1"]}]),
            "{plan}"
        );
        assert_eq!(
            [
                &plan["x_min"],
                &plan["y_min"],
                &plan["x_max"],
                &plan["y_max"]
            ],
            [&json!(30.0), &json!(50.0), &json!(170.0), &json!(150.0)]
        );
        assert_eq!(plan["replaced_count"], 0);
        assert_eq!(plan["footprint_edge_cuts_count"], 26);

        let result = call(
            json!({
                "board": board,
                "contours": right_edge(),
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &ctx,
        )
        .await;
        assert!(!result.is_error, "{}", body(&result));
        assert_eq!(body(&result)["readback_verified"], true);
        let after = std::fs::read_to_string(&board).unwrap();
        assert_eq!(read_edge_cuts(&after).shapes.len(), 1);
        assert!(after.contains("(start 170 53)"), "{after}");
    }

    /// A plan for contours that close by themselves rests on no footprint's
    /// Edge.Cuts.
    #[tokio::test]
    async fn a_footprint_turned_after_the_dry_run_leaves_a_closed_plan_standing() {
        let (_dir, board) = board_file(OPEN_OUTLINE);
        let ctx = file_ctx();
        let contours = json!([rectangle(0.0, 0.0, 10.0, 10.0)]);
        let plan = body(&call(json!({"board": board, "contours": contours}), &ctx).await);
        std::fs::write(&board, turned_open_outline()).unwrap();
        let result = call(
            json!({
                "board": board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &ctx,
        )
        .await;
        assert!(!result.is_error, "{}", body(&result));
    }

    #[tokio::test]
    async fn a_served_end_off_a_footprints_edge_cuts_is_refused_without_a_report() {
        let (_dir, board) = board_file(OPEN_OUTLINE);
        let (is_error, answer, captured) = crate::test_support::served_tool(
            "replace_board_outline",
            json!({
                "board": board,
                "contours": [[line((170.0, 53.0), (170.0, 147.000001))]]
            }),
        )
        .await;
        assert!(is_error, "{answer}");
        assert_eq!(answer["error"]["kind"], "invalid_argument", "{answer}");
        assert_eq!(answer["error"]["field"], "contours[0][0].start", "{answer}");
        assert!(
            answer
                .to_string()
                .contains("at (170, 147), 0.000001 mm away"),
            "{answer}"
        );
        assert_eq!(captured, 0, "{answer}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), OPEN_OUTLINE);
    }

    /// KiCad's DRC reads what the tool writes over `BOARD`'s outline as a
    /// valid outline, and KiCad's own load and save, which stores each arc as
    /// creating one over IPC does, keeps every primitive within the
    /// readback's tolerance.
    ///
    ///     KICAD_CLI=… cargo test -p copperpour-tools-pcb --lib kicad_reads_the_written -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "needs a real kicad-cli on PATH"]
    async fn kicad_reads_the_written_outlines_as_drawn() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let notched = json!([
            line((0.0, 0.0), (20.0, 0.0)),
            arc((20.0, 0.0), (30.0, 10.0), (40.0, 0.0)),
            line((40.0, 0.0), (60.0, 0.0)),
            line((60.0, 0.0), (60.0, 40.0)),
            line((60.0, 40.0), (0.0, 40.0)),
            line((0.0, 40.0), (0.0, 0.0))
        ]);
        let uneven = json!([
            line((0.0, 0.0), (20.0, 0.0)),
            arc((20.0, 0.0), (31.234567, 7.654321), (40.0, 0.0)),
            line((40.0, 0.0), (60.0, 0.0)),
            line((60.0, 0.0), (60.0, 40.0)),
            arc((60.0, 40.0), (29.876543, 47.123457), (0.0, 40.0)),
            line((0.0, 40.0), (0.0, 0.0))
        ]);
        let cases = [
            ("half disc", json!([half_disc(0.0, 100.0, 0.0)])),
            ("notch", json!([notched])),
            ("uneven arcs", json!([uneven])),
            ("corners", json!([rounded_by_four_decimals()])),
            (
                "corners backwards",
                json!([backwards(&rounded_by_four_decimals())]),
            ),
            (
                "mid point near an end",
                json!([half_disc_through((124.0, 107.0))]),
            ),
            (
                "mid point near an end, backwards",
                json!([backwards(&half_disc_through((124.0, 107.0)))]),
            ),
            (
                "rounded with a hole",
                json!([
                    rounded_rectangle(0.0, 0.0, 80.0, 50.0, 3.0),
                    circle(10.0, 10.0, 1.6)
                ]),
            ),
            (
                "island in a cut-out, and a second board",
                json!([
                    rectangle(0.0, 0.0, 100.0, 100.0),
                    circle(50.0, 50.0, 20.0),
                    rectangle(45.0, 45.0, 55.0, 55.0),
                    half_disc(120.0, 160.0, 0.0)
                ]),
            ),
        ];
        for (name, contours) in cases {
            let (_dir, board) = board_file(BOARD);
            let ctx = file_ctx();
            let plan = body(&call(json!({"board": board, "contours": contours}), &ctx).await);
            let applied = call(
                json!({
                    "board": board,
                    "contours": contours,
                    "dry_run": false,
                    "expected_plan_revision": plan["plan_revision"]
                }),
                &ctx,
            )
            .await;
            assert!(!applied.is_error, "{name}: {}", body(&applied));

            let report = crate::tools::cli::run_drc(&cli, &board, false)
                .await
                .expect("kicad-cli pcb drc");
            let malformed: Vec<String> = report
                .all()
                .filter(|violation| violation.rule == "invalid_outline")
                .map(|violation| violation.description.clone())
                .collect();
            assert!(malformed.is_empty(), "{name}: {malformed:?}");

            let saved = std::process::Command::new(&cli)
                .args(["pcb", "upgrade", "--force"])
                .arg(&board)
                .output()
                .expect("kicad-cli pcb upgrade");
            assert!(saved.status.success(), "{name}: {saved:?}");
            let drawn = parse_contours(&contours).unwrap();
            let after = read_edge_cuts(&std::fs::read_to_string(&board).unwrap());
            for primitive in drawn.iter().flatten() {
                let Primitive::Arc { start, mid, end } = *primitive else {
                    continue;
                };
                let circle = ArcCircle::of(start, mid, end);
                let held: Vec<(i64, i64, f64, bool)> = after
                    .shapes
                    .iter()
                    .filter_map(|shape| match shape.geometry {
                        Some(Primitive::Arc {
                            start: s,
                            mid: m,
                            end: e,
                        }) if (s, e) == (start, end) || (s, e) == (end, start) => {
                            let off = (m.0 as f64 - circle.center.0)
                                .hypot(m.1 as f64 - circle.center.1)
                                - circle.radius;
                            Some((m.0 - mid.0, m.1 - mid.1, off, s == end))
                        }
                        _ => None,
                    })
                    .collect();
                eprintln!(
                    "{name}: arc {start:?} → {end:?}, held as (mid moved by, nm off the circle, reversed) {held:?}"
                );
            }
            assert_eq!(readback_mismatch(&drawn, &after), None, "{name}");
        }
    }

    /// KiCad's DRC finds MECH1's outline open, and closed once the tool has
    /// drawn the edge it lacks, with MECH1 as saved and turned half a turn.
    ///
    ///     KICAD_CLI=… cargo test -p copperpour-tools-pcb --lib kicad_closes_the_outline -- --ignored --nocapture
    #[tokio::test]
    #[ignore = "needs a real kicad-cli on PATH"]
    async fn kicad_closes_the_outline_a_footprint_and_the_drawn_edge_make() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let malformed = |board: std::path::PathBuf| {
            let cli = cli.clone();
            async move {
                let report = crate::tools::cli::run_drc(&cli, &board, false)
                    .await
                    .expect("kicad-cli pcb drc");
                report
                    .all()
                    .filter(|violation| violation.rule == "invalid_outline")
                    .map(|violation| violation.description.clone())
                    .collect::<Vec<String>>()
            }
        };
        for (name, text) in [
            ("as saved", OPEN_OUTLINE.to_string()),
            ("turned", turned_open_outline()),
        ] {
            let (_dir, board) = board_file(&text);
            assert!(!malformed(board.clone()).await.is_empty(), "{name}");
            let ctx = file_ctx();
            let plan = body(&call(json!({"board": board, "contours": right_edge()}), &ctx).await);
            let applied = call(
                json!({
                    "board": board,
                    "contours": right_edge(),
                    "dry_run": false,
                    "expected_plan_revision": plan["plan_revision"]
                }),
                &ctx,
            )
            .await;
            assert!(!applied.is_error, "{name}: {}", body(&applied));
            let left = malformed(board.clone()).await;
            assert!(left.is_empty(), "{name}: {left:?}");
        }
    }

    // ─── On a board KiCad holds ──────────────────────────────────────────────

    /// The board text a mock KiCad holds.
    struct Held {
        text: String,
        /// `(n, text)`: after `n` more reads, KiCad holds `text`, as when
        /// the user edits the board between Copperpour's reads.
        change: Option<(usize, String)>,
    }

    /// A KiCad holding `board` whose text is `held`: it serialises that text,
    /// deletes blocks by UUID and appends created shapes the way KiCad 10
    /// writes them: an arc whose mid point is more than a radius from halfway,
    /// going from +x towards +y, has its ends swapped and its mid point worked
    /// out again, here `mid_shift` nanometres off in y. `log` records each
    /// command.
    fn spawn_kicad(
        board: &Path,
        held: Arc<Mutex<Held>>,
        log: Arc<Mutex<Vec<String>>>,
        mid_shift: i64,
    ) -> crate::test_support::MockIpcServer {
        use kiapi::common::commands;
        use prost::Message;
        let document = board_document(&board.to_string_lossy());
        spawn_kicad_holding_board(board, move |command| {
            let url = command.type_url.rsplit('.').next().unwrap().to_string();
            log.lock().unwrap().push(url.clone());
            let mut held = held.lock().unwrap();
            let held = &mut *held;
            let text = &mut held.text;
            match url.as_str() {
                "SaveDocumentToString" => {
                    match held.change.take() {
                        Some((0, next)) => *text = next,
                        Some((reads, next)) => held.change = Some((reads - 1, next)),
                        None => {}
                    }
                    Some(builders::pack_any(
                        &commands::SavedDocumentResponse {
                            document: Some(document.clone()),
                            contents: text.clone(),
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    ))
                }
                "BeginCommit" => Some(builders::pack_any(
                    &commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "commit-1".to_string(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                )),
                "EndCommit" => Some(builders::pack_any(
                    &commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                )),
                "DeleteItems" => {
                    let request = commands::DeleteItems::decode(command.value.as_slice()).unwrap();
                    for id in request.item_ids {
                        let shape = read_edge_cuts(text)
                            .shapes
                            .into_iter()
                            .find(|shape| shape.uuid == id.value)
                            .expect("a held shape");
                        text.replace_range(shape.span.0..shape.span.1, "");
                    }
                    Some(builders::pack_any(
                        &commands::DeleteItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            deleted_items: vec![],
                        },
                        "kiapi.common.commands.DeleteItemsResponse",
                    ))
                }
                "CreateItems" => {
                    use kiapi::common::types::graphic_shape::Geometry;
                    let request = commands::CreateItems::decode(command.value.as_slice()).unwrap();
                    let mut created = Vec::new();
                    for (n, item) in request.items.into_iter().enumerate() {
                        let mut shape =
                            kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                                .unwrap();
                        let uuid = format!("created-{n}");
                        let xy = |v: &Option<kiapi::common::types::Vector2>| {
                            let v = v.as_ref().unwrap();
                            format!("{} {}", mm_text(v.x_nm), mm_text(v.y_nm))
                        };
                        let block = match shape
                            .shape
                            .as_ref()
                            .and_then(|s| s.geometry.as_ref())
                            .unwrap()
                        {
                            Geometry::Segment(s) => format!(
                                "\n\t(gr_line\n\t\t(start {})\n\t\t(end {})\n\t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"{uuid}\")\n\t)",
                                xy(&s.start),
                                xy(&s.end)
                            ),
                            Geometry::Arc(a) => {
                                let point = |v: &Option<kiapi::common::types::Vector2>| {
                                    let v = v.as_ref().unwrap();
                                    (v.x_nm, v.y_nm)
                                };
                                let mid = point(&a.mid);
                                let circle = ArcCircle::of(point(&a.start), mid, point(&a.end));
                                let (x, y) = circle.point_at(
                                    circle.start_angle + circle.sweep.rem_euclid(TAU) / 2.0,
                                );
                                let off = (x - mid.0 as f64).hypot(y - mid.1 as f64);
                                let (from, mid, to) = if off > circle.radius {
                                    let x = (2.0 * circle.center.0 - x).round() as i64;
                                    let y = (2.0 * circle.center.1 - y).round() as i64;
                                    (&a.end, (x, y + mid_shift), &a.start)
                                } else {
                                    (&a.start, mid, &a.end)
                                };
                                format!(
                                    "\n\t(gr_arc\n\t\t(start {})\n\t\t(mid {} {})\n\t\t(end {})\n\t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"{uuid}\")\n\t)",
                                    xy(from),
                                    mm_text(mid.0),
                                    mm_text(mid.1),
                                    xy(to)
                                )
                            }
                            other => panic!("unexpected shape {other:?}"),
                        };
                        let close = text.rfind(')').unwrap();
                        text.insert_str(close, &block);
                        shape.id = Some(kiapi::common::types::Kiid { value: uuid });
                        created.push(commands::ItemCreationResult {
                            status: Some(commands::ItemStatus {
                                code: commands::ItemStatusCode::IscOk as i32,
                                error_message: String::new(),
                            }),
                            item: Some(builders::pack_any(
                                &shape,
                                "kiapi.board.types.BoardGraphicShape",
                            )),
                        });
                    }
                    Some(builders::pack_any(
                        &commands::CreateItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            created_items: created,
                        },
                        "kiapi.common.commands.CreateItemsResponse",
                    ))
                }
                _ => None,
            }
        })
    }

    struct Live {
        _dir: tempfile::TempDir,
        board: std::path::PathBuf,
        held: Arc<Mutex<Held>>,
        log: Arc<Mutex<Vec<String>>>,
        server: crate::test_support::MockIpcServer,
        ctx: ToolContext,
    }

    fn live(mid_shift: i64) -> Live {
        live_holding(BOARD, mid_shift)
    }

    fn live_holding(text: &str, mid_shift: i64) -> Live {
        let (dir, board) = board_file("(kicad_pcb)\n");
        let held = Arc::new(Mutex::new(Held {
            text: text.to_string(),
            change: None,
        }));
        let log = Arc::new(Mutex::new(Vec::new()));
        let server = spawn_kicad(&board, held.clone(), log.clone(), mid_shift);
        let ctx = ctx_talking_to(server.address().to_string());
        Live {
            _dir: dir,
            board,
            held,
            log,
            server,
            ctx,
        }
    }

    async fn plan_then_apply(live: &Live, contours: &Value) -> CallToolResult {
        let plan = call(
            json!({"board": live.board, "contours": contours}),
            &live.ctx,
        )
        .await;
        assert!(!plan.is_error, "{}", body(&plan));
        call(
            json!({
                "board": live.board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": body(&plan)["plan_revision"]
            }),
            &live.ctx,
        )
        .await
    }

    #[tokio::test]
    async fn a_live_dry_run_reads_the_board_kicad_holds() {
        let live = live(0);
        let result = call(
            json!({"board": live.board, "contours": [half_disc(0.0, 100.0, 0.0)]}),
            &live.ctx,
        )
        .await;
        let answer = body(&result);
        assert_eq!(answer["source"], "ipc", "{answer}");
        assert_eq!(answer["replaced_count"], 8);
        let log = live.log.lock().unwrap();
        assert!(
            !log.iter().any(|command| command == "BeginCommit"),
            "{log:?}"
        );
        assert_eq!(
            std::fs::read_to_string(&live.board).unwrap(),
            "(kicad_pcb)\n"
        );
    }

    #[tokio::test]
    async fn a_live_apply_is_one_commit_read_back() {
        let live = live(3);
        let result = plan_then_apply(&live, &json!([half_disc(0.0, 100.0, 0.0)])).await;
        let answer = body(&result);
        assert!(!result.is_error, "{answer}");
        assert_eq!(answer["source"], "ipc");
        assert_eq!(answer["readback_verified"], true);
        assert_eq!(answer["drawn"], json!(["created-0", "created-1"]));
        let log = live.log.lock().unwrap();
        let commits: Vec<&String> = log
            .iter()
            .filter(|command| {
                matches!(
                    command.as_str(),
                    "BeginCommit" | "DeleteItems" | "CreateItems" | "EndCommit"
                )
            })
            .collect();
        assert_eq!(
            commits,
            ["BeginCommit", "DeleteItems", "CreateItems", "EndCommit"]
        );
        let held = &live.held.lock().unwrap().text;
        for gone in OUTLINE {
            assert!(!held.contains(gone), "{gone} survived: {held}");
        }
        for kept in KEPT {
            assert!(held.contains(kept), "{kept} was removed: {held}");
        }
    }

    #[tokio::test]
    async fn a_live_read_back_that_differs_is_reported_uncertain() {
        let live = live(0);
        // Read four times up to the commit's own check, KiCad then holds the
        // old outline again.
        live.held.lock().unwrap().change = Some((4, BOARD.to_string()));
        let result = plan_then_apply(&live, &json!([half_disc(0.0, 100.0, 0.0)])).await;
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("mutation_outcome_uncertain"),
            "{}",
            body(&result)
        );
    }

    /// Whichever way round a contour runs and wherever on its arc a mid point
    /// lies, KiCad is sent arcs it stores as they are (#2020).
    #[tokio::test]
    async fn a_live_outline_reads_back_whichever_way_its_arcs_run() {
        for contour in [
            rounded_by_four_decimals(),
            half_disc_through((124.0, 107.0)),
        ] {
            for contour in [backwards(&contour), contour] {
                let live = live(ARC_MID_TOLERANCE_NM + 5);
                let result = plan_then_apply(&live, &json!([contour])).await;
                assert!(!result.is_error, "{}", body(&result));
            }
        }
    }

    #[tokio::test]
    async fn a_live_outline_changed_before_the_commit_is_stale() {
        let live = live(0);
        let contours = json!([half_disc(0.0, 100.0, 0.0)]);
        let plan = body(
            &call(
                json!({"board": live.board, "contours": contours}),
                &live.ctx,
            )
            .await,
        );
        live.held.lock().unwrap().text = moved_board();
        let result = call(
            json!({
                "board": live.board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &live.ctx,
        )
        .await;
        assert!(result.is_error);
        assert!(
            body(&result).to_string().contains("stale"),
            "{}",
            body(&result)
        );
        let log = live.log.lock().unwrap();
        assert!(
            !log.iter().any(|command| command == "BeginCommit"),
            "{log:?}"
        );
    }

    #[tokio::test]
    async fn a_footprint_turned_after_the_dry_run_makes_its_plan_stale() {
        let live = live_holding(OPEN_OUTLINE, 0);
        let plan = body(
            &call(
                json!({"board": live.board, "contours": right_edge()}),
                &live.ctx,
            )
            .await,
        );
        assert_eq!(
            plan["contours"][0]["references"],
            json!(["MECH1"]),
            "{plan}"
        );
        live.held.lock().unwrap().text = turned_open_outline();
        let turned = body(
            &call(
                json!({"board": live.board, "contours": right_edge()}),
                &live.ctx,
            )
            .await,
        );
        assert_eq!(turned["x_max"], 310.0, "MECH1 now closes it on the right");
        let result = call(
            json!({
                "board": live.board,
                "contours": right_edge(),
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &live.ctx,
        )
        .await;
        assert!(result.is_error);
        assert!(
            body(&result).to_string().contains("stale"),
            "{}",
            body(&result)
        );
        let log = live.log.lock().unwrap();
        assert!(
            !log.iter().any(|command| command == "BeginCommit"),
            "{log:?}"
        );
    }

    #[tokio::test]
    async fn an_outline_changed_inside_the_commit_is_stale_and_dropped() {
        let live = live(0);
        let contours = json!([half_disc(0.0, 100.0, 0.0)]);
        let plan = body(
            &call(
                json!({"board": live.board, "contours": contours}),
                &live.ctx,
            )
            .await,
        );
        // The apply reads before the commit, again for the recovery snapshot,
        // and then inside the commit, where the outline has changed.
        live.held.lock().unwrap().change = Some((2, moved_board()));
        let result = call(
            json!({
                "board": live.board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &live.ctx,
        )
        .await;
        assert!(result.is_error);
        assert!(
            body(&result).to_string().contains("stale"),
            "{}",
            body(&result)
        );
        let log = live.log.lock().unwrap();
        assert!(
            log.iter().any(|command| command == "BeginCommit"),
            "{log:?}"
        );
        assert!(
            !log.iter().any(|command| command == "DeleteItems"),
            "{log:?}"
        );
    }

    #[tokio::test]
    async fn live_edge_shape_without_uuid_refuses_with_plan_blocked() {
        let live = live(0);
        let text = live.held.lock().unwrap().text.clone();
        // Strip all uuids so KiCad's serialized Edge.Cuts shapes have no identifier.
        let stripped = text.replace("(uuid \"", "(no_uuid \"");
        live.held.lock().unwrap().text = stripped;
        let contours = json!([half_disc(0.0, 100.0, 0.0)]);
        let plan = body(
            &call(
                json!({"board": live.board, "contours": contours}),
                &live.ctx,
            )
            .await,
        );
        let result = call(
            json!({
                "board": live.board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan["plan_revision"]
            }),
            &live.ctx,
        )
        .await;
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("plan_blocked"),
            "{}",
            body(&result)
        );
    }

    /// MECH1 as KiCad 10.99 saved it, its placement made one the tool cannot
    /// follow, each with the reason the refusal gives.
    fn mech1_unplaced() -> [(&'static str, String, &'static str); 7] {
        let transform = "\t\t(transform\n\t\t\t(translate 100 100)\n\t\t\t(rotate 30)\n\t\t\t(scale 1 1)\n\t\t)\n";
        let edit = |from: &str, to: &str| {
            assert_eq!(MECH1_ROTATED_10_99.matches(from).count(), 1, "{from}");
            MECH1_ROTATED_10_99.replace(from, to)
        };
        [
            (
                "a stretch",
                edit("(scale 1 1)", "(scale 2 1)"),
                "MECH1 owns Edge.Cuts shapes but its placement does not read: footprint transform scale 2 1 is not supported",
            ),
            (
                "beyond the board's range",
                edit("(translate 100 100)", "(translate 1e300 100)"),
                "mm is beyond the",
            ),
            (
                "not a number",
                edit("(translate 100 100)", "(translate nan 100)"),
                "MECH1 owns Edge.Cuts shapes but its placement does not read: footprint x is not a finite number",
            ),
            (
                "no placement",
                edit(transform, ""),
                "MECH1 owns Edge.Cuts shapes but its placement does not read: footprint has no position",
            ),
            (
                "a flip",
                edit(transform, &format!("{transform}\t\t(flip yes)\n")),
                "MECH1 owns Edge.Cuts shapes but its placement does not read: footprint (flip ...) placement is not supported",
            ),
            (
                "both forms",
                edit(transform, &format!("\t\t(at 100 100 30)\n{transform}")),
                "MECH1 owns Edge.Cuts shapes but its placement does not read: footprint has both (at ...) and (transform ...)",
            ),
            (
                "no reference",
                edit(
                    "(property \"Reference\" \"MECH1\"",
                    "(property \"Ref\" \"MECH1\"",
                )
                .replace("(scale 1 1)", "(scale 2 1)"),
                "footprint without a reference owns Edge.Cuts shapes but its placement does not read",
            ),
        ]
    }

    #[tokio::test]
    async fn footprint_edge_cuts_whose_placement_does_not_read_refuse_the_plan() {
        for (case, edited, reason) in mech1_unplaced() {
            let existing = read_edge_cuts(&edited);
            assert_eq!(existing.footprint_shapes, 27, "{case}");
            assert!(existing.footprint_edges.is_empty(), "{case}");
            assert_eq!(existing.unplaced_footprints.len(), 1, "{case}");

            let (_dir, board) = board_file(&edited);
            let (is_error, answer, captured) = crate::test_support::served_tool(
                "replace_board_outline",
                json!({"board": board, "contours": [half_disc(0.0, 100.0, 0.0)]}),
            )
            .await;
            assert!(is_error, "{case}: {answer}");
            assert_eq!(answer["error"]["kind"], "plan_blocked", "{case}: {answer}");
            assert!(answer.to_string().contains(reason), "{case}: {answer}");
            assert_eq!(captured, 0, "{case}: {answer}");
            assert_eq!(std::fs::read_to_string(&board).unwrap(), edited, "{case}");
        }
    }

    #[tokio::test]
    async fn a_live_footprint_unplaced_after_the_dry_run_refuses_the_apply() {
        let live = live_holding(MECH1_ROTATED_10_99, 0);
        let handler = crate::test_handler(copperpour_tool_api::tools::ServerConfig {
            ipc_address: live.server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        let capture_sink = crate::test_support::RecordingCaptureSink::install(&handler);
        let contours = json!([half_disc(0.0, 100.0, 0.0)]);
        let plan = crate::test_support::served_call(
            &handler,
            "replace_board_outline",
            json!({"board": live.board, "contours": contours}),
        )
        .await;
        let plan_body = body(&plan);
        assert!(!plan.is_error, "{plan_body}");
        assert_eq!(plan_body["source"], "ipc", "{plan_body}");
        assert_eq!(capture_sink.captured().len(), 0);
        let (_, edited, reason) = mech1_unplaced().into_iter().next().unwrap();
        live.held.lock().unwrap().text = edited.clone();
        let result = crate::test_support::served_call(
            &handler,
            "replace_board_outline",
            json!({
                "board": live.board,
                "contours": contours,
                "dry_run": false,
                "expected_plan_revision": plan_body["plan_revision"]
            }),
        )
        .await;
        assert!(result.is_error, "{}", body(&result));
        let answer = body(&result);
        assert_eq!(answer["error"]["kind"], "plan_blocked", "{answer}");
        assert!(
            answer["error"]["reasons"]
                .as_array()
                .is_some_and(|reasons| reasons
                    .iter()
                    .any(|r| r.as_str().is_some_and(|s| s.contains(reason)))),
            "{answer}"
        );
        assert!(
            answer["message"]
                .as_str()
                .is_some_and(|m| m.contains(reason)),
            "{answer}"
        );
        assert_eq!(capture_sink.captured().len(), 0, "{answer}");
        let log = live.log.lock().unwrap();
        assert!(
            !log.iter().any(|command| command == "BeginCommit"),
            "{log:?}"
        );
        assert_eq!(live.held.lock().unwrap().text, edited);
    }
}
