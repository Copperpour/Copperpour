//! `replace_board_outline`'s DXF input (#2058): the LINE, ARC, CIRCLE and
//! LWPOLYLINE entities of an ASCII DXF file, joined end to end into the
//! contours the tool checks and draws. Any other entity where it reads is
//! refused by type and count, so no part of a drawing is left out unsaid.

use super::{Fault, Point, Primitive, beyond_board_limit, board_coordinate_nm};
use super::{kicad_length, mm_text, parse_point, point_text, primitive_field};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::footprint_graphics::point_schema;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::PI;

#[cfg(test)]
mod tests;

/// What KiCad itself bridges when it chains a board outline
/// (`DEFAULT_CHAINING_EPSILON_MM`).
const DEFAULT_JOIN_TOLERANCE_MM: f64 = 0.01;

/// The `$INSUNITS` values read, the name `units` gives each, and its length
/// in millimetres.
const UNITS: [(&str, &str, f64); 7] = [
    ("1", "in", 25.4),
    ("2", "ft", 304.8),
    ("4", "mm", 1.0),
    ("5", "cm", 10.0),
    ("6", "m", 1000.0),
    ("9", "mils", 0.0254),
    ("13", "um", 0.001),
];

pub(super) fn schema() -> Value {
    let mut origin = point_schema();
    origin["default"] = json!({ "x": 0, "y": 0 });
    origin["description"] = json!("Where the drawing's (0, 0) lands on the board, in mm");
    json!({
        "type": "object",
        "description": "A DXF drawing to read the contours from, in place of 'contours': the \
             LINE, ARC, CIRCLE and LWPOLYLINE entities of its model space, joined end to end. \
             Its y axis points up and the board's down, so the outline looks as drawn",
        "properties": {
            "path": { "type": "string", "description": "Path to an ASCII .dxf file" },
            "layer": {
                "type": "string",
                "description": "The DXF layer to read; all of model space when omitted"
            },
            "units": {
                "type": "string",
                "enum": UNITS.map(|(_, name, _)| name),
                "description": "The drawing's unit, required when the file's $INSUNITS gives none"
            },
            "join_tolerance_mm": {
                "type": "number",
                "minimum": 0,
                "default": DEFAULT_JOIN_TOLERANCE_MM,
                "description": "Join two ends no further apart than this; 'largest_gap_closed_mm' gives the widest gap closed"
            },
            "origin": origin
        },
        "required": ["path"],
        "additionalProperties": false
    })
}

/// Where contours read from a DXF file came from.
#[derive(Debug, Clone)]
pub(super) struct Source {
    /// The entity each primitive came from, by contour.
    entities: Vec<Vec<String>>,
    /// The unit, what was skipped and how far ends were joined, for the reply.
    pub(super) report: Value,
}

impl Source {
    /// A fault of the checks, which name a primitive by its place in
    /// `contours`, naming the entity it came from instead.
    pub(super) fn fault(&self, fault: Fault) -> Fault {
        let subject = fault.field.strip_suffix(".start").unwrap_or(&fault.field);
        // The bare argument stands for a fault between footprints' Edge.Cuts.
        let mut reason = match subject {
            "contours" => fault.reason,
            _ => format!("{subject}: {}", fault.reason),
        };
        for (i, contour) in self.entities.iter().enumerate() {
            for (j, entity) in contour.iter().enumerate() {
                reason = reason.replace(&primitive_field((i, j)), entity);
            }
            reason = reason.replace(
                &format!("contours[{i}]"),
                &format!("the contour from {}", contour[0]),
            );
        }
        Fault::new("dxf.path", reason)
    }
}

/// The contours the `dxf` argument asks for. What the file holds is refused
/// here; the checks every contour meets come after, through [`Source::fault`].
pub(super) fn read(dxf: &Value) -> Result<(Vec<Vec<Primitive>>, Source), CallToolResult> {
    let path = dxf["path"]
        .as_str()
        .ok_or_else(|| Fault::new("dxf.path", "must be the path of a DXF file").into_result())?;
    let path = std::path::Path::new(path);
    let bytes = std::fs::read(path).map_err(|error| {
        CallToolResult::error_kind(
            ToolErrorKind::file_not_found(path),
            format!(
                "DXF file '{}' could not be read: {error}. Nothing was written; check the path \
                 and retry.",
                path.display()
            ),
        )
    })?;
    // Only names can hold anything but ASCII, in the drawing's own code page.
    parse(&String::from_utf8_lossy(&bytes), dxf).map_err(Fault::into_result)
}

/// A string of the `dxf` argument, `None` when it is left out.
fn optional_text<'a>(dxf: &'a Value, key: &str) -> Result<Option<&'a str>, Fault> {
    match &dxf[key] {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text)),
        _ => Err(Fault::new(format!("dxf.{key}"), "must be a string")),
    }
}

fn parse(text: &str, dxf: &Value) -> Result<(Vec<Vec<Primitive>>, Source), Fault> {
    let layer = optional_text(dxf, "layer")?;
    let tolerance_mm = match &dxf["join_tolerance_mm"] {
        Value::Null => DEFAULT_JOIN_TOLERANCE_MM,
        given => given
            .as_f64()
            .filter(|mm| *mm >= 0.0)
            .ok_or_else(|| Fault::new("dxf.join_tolerance_mm", "must be a number of 0 or more"))?,
    };
    let groups = read_groups(text)?;
    let (unit, scale) = units(section(&groups, "HEADER"), optional_text(dxf, "units")?)?;
    let (origin_x, origin_y) = match &dxf["origin"] {
        Value::Null => (0, 0),
        origin => parse_point(origin, "dxf.origin")?,
    };
    let place = |x: f64, y: f64| {
        let nm = |mm: f64| board_coordinate_nm(mm).ok_or_else(|| beyond_board_limit(mm));
        Ok((
            nm(origin_x as f64 / 1e6 + x * scale)?,
            nm(origin_y as f64 / 1e6 - y * scale)?,
        ))
    };

    let (paper_space, model_space): (Vec<Entity>, Vec<Entity>) = section(&groups, "ENTITIES")
        .chunk_by(|_, next| next.code != 0)
        .map(Entity)
        .partition(|entity| entity.text(67) == Some("1"));
    if model_space.is_empty() {
        return Err(Fault::new("dxf.path", "its model space holds no entity"));
    }
    let layers = tally(
        model_space
            .iter()
            .map(|entity| format!("on '{}'", entity.layer())),
    );
    let entities: Vec<&Entity> = match layer {
        None => model_space.iter().collect(),
        Some(layer) => {
            let blocks = blocks_drawing_on(section(&groups, "BLOCKS"), layer);
            model_space
                .iter()
                .filter(|entity| entity.layer() == layer || entity.inserts(&blocks))
                .collect()
        }
    };
    if entities.is_empty() {
        return Err(Fault::new(
            "dxf.layer",
            format!("the model space holds nothing on it, but {layers}"),
        ));
    }
    let unread = tally(
        entities
            .iter()
            .filter(|entity| !entity.is_read())
            .map(|entity| entity.kind().to_string()),
    );
    if !unread.is_empty() {
        return Err(Fault::new(
            "dxf.path",
            format!(
                "only LINE, ARC, CIRCLE and LWPOLYLINE in the drawing's plane are read, and \
                 there are others: {unread}. Redraw them as those, exploding an INSERT, or name \
                 in 'dxf.layer' the layer that holds the outline alone; the model space holds \
                 {layers}"
            ),
        ));
    }

    let pieces = entities
        .iter()
        .map(|entity| entity.primitives(scale, &place))
        .collect::<Result<Vec<_>, Fault>>()?;
    let names: Vec<String> = entities.iter().map(|entity| entity.name()).collect();
    let (joined, largest_gap) = join(&pieces, (tolerance_mm * 1e6).round() as i64, &names)?;
    let (contours, entity_names) = joined
        .into_iter()
        .map(|contour| {
            contour
                .into_iter()
                .map(|(primitive, entity)| (primitive, names[entity].clone()))
                .unzip()
        })
        .unzip();
    let report = json!({
        "units": unit,
        "skipped_paper_space_count": paper_space.len(),
        "largest_gap_closed_mm": largest_gap as f64 / 1e6,
    });
    Ok((
        contours,
        Source {
            entities: entity_names,
            report,
        },
    ))
}

/// How often each name comes, as `2 ARC, 1 SPLINE`.
fn tally(names: impl Iterator<Item = String>) -> String {
    let mut counts = BTreeMap::<String, usize>::new();
    for name in names {
        *counts.entry(name).or_default() += 1;
    }
    let counts: Vec<String> = counts
        .iter()
        .map(|(name, count)| format!("{count} {name}"))
        .collect();
    counts.join(", ")
}

// ─── The file ─────────────────────────────────────────────────────────────────

/// A DXF group: its code on one line of the file, its value on the next.
struct Group<'a> {
    code: i32,
    value: &'a str,
    line: usize,
}

impl Group<'_> {
    fn is(&self, code: i32, value: &str) -> bool {
        self.code == code && self.value == value
    }
}

fn read_groups(text: &str) -> Result<Vec<Group<'_>>, Fault> {
    let mut groups = Vec::new();
    let mut lines = text.lines().zip(1..);
    while let Some((code, line)) = lines.next() {
        let code = code.trim().parse().map_err(|_| {
            Fault::new(
                "dxf.path",
                format!("line {line} holds no DXF group code, so it is not an ASCII DXF file"),
            )
        })?;
        let Some((value, _)) = lines.next() else {
            break;
        };
        let group = Group {
            code,
            value: value.trim(),
            line,
        };
        if group.is(0, "EOF") {
            return Ok(groups);
        }
        // 999 is a comment.
        if group.code != 999 {
            groups.push(group);
        }
    }
    Err(Fault::new(
        "dxf.path",
        "it ends before its EOF record, so part of the drawing may be missing",
    ))
}

/// What a section holds, nothing when the file has none by that name.
fn section<'a, 'b>(groups: &'b [Group<'a>], name: &str) -> &'b [Group<'a>] {
    let Some(start) = groups
        .windows(2)
        .position(|pair| pair[0].is(0, "SECTION") && pair[1].is(2, name))
    else {
        return &[];
    };
    let body = &groups[start + 2..];
    let end = body.iter().position(|group| group.is(0, "ENDSEC"));
    &body[..end.unwrap_or(body.len())]
}

/// The blocks that draw on `layer`, themselves or through a block they insert.
/// What a block draws on layer 0 takes the layer of the INSERT instead.
fn blocks_drawing_on<'a>(blocks: &[Group<'a>], layer: &str) -> BTreeSet<&'a str> {
    let mut drawing = BTreeSet::new();
    if layer == "0" {
        return drawing;
    }
    loop {
        let found = drawing.len();
        let mut block = None;
        for entity in blocks.chunk_by(|_, next| next.code != 0).map(Entity) {
            if entity.kind() == "BLOCK" {
                block = entity.text(2);
            } else if entity.kind() != "ENDBLK"
                && (entity.layer() == layer || entity.inserts(&drawing))
            {
                drawing.extend(block);
            }
        }
        if drawing.len() == found {
            return drawing;
        }
    }
}

/// The drawing's unit by name and its millimetres. The file's own `$INSUNITS`
/// counts; the caller's `stated` unit only fills its absence.
fn units(header: &[Group], stated: Option<&str>) -> Result<(&'static str, f64), Fault> {
    let given = header
        .windows(2)
        .find(|pair| pair[0].is(9, "$INSUNITS"))
        .map(|pair| pair[1].value)
        .filter(|&value| value != "0");
    let by_name = |name: &str| UNITS.into_iter().find(|unit| unit.1 == name);
    let Some(given) = given else {
        let (_, name, mm) = stated.and_then(by_name).ok_or_else(|| {
            Fault::new(
                "dxf.units",
                "required, as the file's $INSUNITS gives no unit: state the one it is drawn in",
            )
        })?;
        return Ok((name, mm));
    };
    let (_, name, mm) = UNITS
        .into_iter()
        .find(|unit| unit.0 == given)
        .ok_or_else(|| {
            Fault::new(
                "dxf.path",
                format!(
                    "its $INSUNITS is {given}, and only {} are read: export it in one of them",
                    UNITS.map(|(_, name, _)| name).join(", ")
                ),
            )
        })?;
    match stated {
        Some(stated) if stated != name => Err(Fault::new(
            "dxf.units",
            format!("it is '{stated}', but the file's $INSUNITS says '{name}'"),
        )),
        _ => Ok((name, mm)),
    }
}

// ─── The entities ─────────────────────────────────────────────────────────────

/// An entity's groups, its type first.
struct Entity<'a, 'b>(&'b [Group<'a>]);

impl<'a> Entity<'a, '_> {
    fn kind(&self) -> &'a str {
        self.0[0].value
    }

    fn name(&self) -> String {
        format!("the {} at line {}", self.kind(), self.0[0].line)
    }

    fn text(&self, code: i32) -> Option<&'a str> {
        let group = self.0[1..].iter().find(|group| group.code == code)?;
        Some(group.value)
    }

    fn layer(&self) -> &'a str {
        self.text(8).unwrap_or("0")
    }

    /// Whether the entity puts one of `blocks` in the drawing.
    fn inserts(&self, blocks: &BTreeSet<&str>) -> bool {
        self.kind() == "INSERT" && self.text(2).is_some_and(|name| blocks.contains(name))
    }

    fn fault(&self, reason: impl std::fmt::Display) -> Fault {
        Fault::new("dxf.path", format!("{} {reason}", self.name()))
    }

    fn number(&self, group: &Group) -> Result<f64, Fault> {
        group.value.parse().map_err(|_| {
            self.fault(format!(
                "holds '{}' where group {} takes a number",
                group.value, group.code
            ))
        })
    }

    /// The number under `code`, or `default` when the entity leaves it out.
    fn optional(&self, code: i32, default: f64) -> Result<f64, Fault> {
        match self.0[1..].iter().find(|group| group.code == code) {
            Some(group) => self.number(group),
            None => Ok(default),
        }
    }

    fn required(&self, code: i32) -> Result<f64, Fault> {
        match self.0[1..].iter().find(|group| group.code == code) {
            Some(group) => self.number(group),
            None => Err(self.fault(format!("has no group {code}"))),
        }
    }

    /// Whether the entity's own x axis runs against the drawing's: all but a
    /// LINE are given in object coordinates, which an extrusion direction of
    /// -z mirrors. `None` when it does not lie along the drawing's plane.
    fn mirrored(&self) -> Option<bool> {
        let along = |tilt: f64| tilt.abs() < 1e-9;
        if self.kind() == "LINE" {
            let rise = self.optional(31, 0.0).ok()? - self.optional(30, 0.0).ok()?;
            return along(rise).then_some(false);
        }
        let x = self.optional(210, 0.0).ok()?;
        let y = self.optional(220, 0.0).ok()?;
        let z = self.optional(230, 1.0).ok()?;
        (along(x) && along(y)).then_some(z < 0.0)
    }

    fn is_read(&self) -> bool {
        matches!(self.kind(), "LINE" | "ARC" | "CIRCLE" | "LWPOLYLINE") && self.mirrored().is_some()
    }

    /// The entity as lines and arcs, each ending where the next one starts.
    fn primitives(
        &self,
        scale: f64,
        place: &impl Fn(f64, f64) -> Result<Point, String>,
    ) -> Result<Vec<Primitive>, Fault> {
        let mirrored = self.mirrored().unwrap_or_default();
        let place = |x: f64, y: f64| {
            place(if mirrored { -x } else { x }, y).map_err(|beyond| {
                self.fault(format!(
                    "does not fit, in its unit and from 'dxf.origin': {beyond}"
                ))
            })
        };
        if self.kind() == "LINE" {
            return Ok(vec![Primitive::Line {
                start: place(self.required(10)?, self.required(20)?)?,
                end: place(self.required(11)?, self.required(21)?)?,
            }]);
        }
        if self.kind() == "LWPOLYLINE" {
            return self.polyline(scale, &place);
        }
        let (x, y, radius) = (self.required(10)?, self.required(20)?, self.required(40)?);
        let at = |angle: f64| place(x + radius * angle.cos(), y + radius * angle.sin());
        let arc = |from: f64, sweep: f64| {
            Ok(Primitive::Arc {
                start: at(from)?,
                mid: at(from + sweep / 2.0)?,
                end: at(from + sweep)?,
            })
        };
        let circle = || Ok(vec![arc(0.0, PI)?, arc(PI, PI)?]);
        if self.kind() == "CIRCLE" {
            return circle();
        }
        // An ARC runs counter-clockwise from its start angle, in degrees.
        let (from, to) = (self.required(50)?, self.required(51)?);
        let sweep = (to - from).rem_euclid(360.0);
        if sweep == 0.0 && from != to {
            return circle();
        }
        Ok(vec![arc(from.to_radians(), sweep.to_radians())?])
    }

    fn polyline(
        &self,
        scale: f64,
        place: &impl Fn(f64, f64) -> Result<Point, Fault>,
    ) -> Result<Vec<Primitive>, Fault> {
        // Each vertex as x, y and the bulge of the segment that leaves it.
        let mut vertices: Vec<(f64, Option<f64>, f64)> = Vec::new();
        for group in &self.0[1..] {
            match (group.code, vertices.last_mut()) {
                (10, _) => vertices.push((self.number(group)?, None, 0.0)),
                (20, Some(vertex)) => vertex.1 = Some(self.number(group)?),
                (42, Some(vertex)) => vertex.2 = self.number(group)?,
                _ => {}
            }
        }
        if self.optional(70, 0.0)? as i64 & 1 == 1 {
            vertices.extend(vertices.first().copied());
        }
        let y = |y: Option<f64>| y.ok_or_else(|| self.fault("has a vertex without a group 20"));
        let mut segments = Vec::new();
        for pair in vertices.windows(2) {
            let ((x0, y0, bulge), (x1, y1, _)) = (pair[0], pair[1]);
            let (y0, y1) = (y(y0)?, y(y1)?);
            let (start, end) = (place(x0, y0)?, place(x1, y1)?);
            // A vertex given twice, as one that repeats a closed polyline's
            // first, draws nothing.
            if start == end {
                continue;
            }
            let (dx, dy) = (x1 - x0, y1 - y0);
            // The bulge is the tangent of a quarter of the arc's angle, so the
            // arc rises half the chord times it, to the right of the chord
            // when positive. Under a nanometre there is no arc.
            if (bulge * dx.hypot(dy) / 2.0 * scale * 1e6).abs() < 1.0 {
                segments.push(Primitive::Line { start, end });
                continue;
            }
            let mid = place((x0 + x1 + bulge * dy) / 2.0, (y0 + y1 - bulge * dx) / 2.0)?;
            segments.push(Primitive::Arc { start, mid, end });
        }
        if segments.is_empty() {
            return Err(self.fault("has fewer than two vertices apart"));
        }
        Ok(segments)
    }
}

// ─── The joints ───────────────────────────────────────────────────────────────

/// A primitive and the index of the entity it came from.
type Traced = (Primitive, usize);

/// The pieces joined end to end, each end to its partner, and the widest gap
/// that closed. A contour left open is for the checks, which may close it
/// through a footprint's Edge.Cuts.
fn join(
    pieces: &[Vec<Primitive>],
    tolerance: i64,
    names: &[String],
) -> Result<(Vec<Vec<Traced>>, i64), Fault> {
    // A piece's start is end 2k, its other end 2k + 1.
    let ends: Vec<Point> = pieces
        .iter()
        .flat_map(|piece| [piece[0].start(), piece[piece.len() - 1].end()])
        .collect();
    let partner = partners(&ends, tolerance, names)?;
    let mut placed = vec![false; pieces.len()];
    let mut contours = Vec::new();
    let mut largest_gap = 0;
    for first in 0..pieces.len() {
        if placed[first] {
            continue;
        }
        // Back to where the contour starts, or once round a closed one.
        let mut head = 2 * first;
        while let Some(other) = partner[head] {
            head = other ^ 1;
            if head == 2 * first {
                break;
            }
        }
        let mut contour: Vec<Traced> = Vec::new();
        let mut at = head;
        let closes = loop {
            let piece = at / 2;
            placed[piece] = true;
            let joint = contour.len();
            if at % 2 == 0 {
                contour.extend(pieces[piece].iter().map(|&primitive| (primitive, piece)));
            } else {
                let reversed = pieces[piece].iter().rev();
                contour.extend(reversed.map(|primitive| (primitive.reversed(), piece)));
            }
            if joint > 0 {
                largest_gap = largest_gap.max(meet(&mut contour, joint - 1, joint));
            }
            match partner[at ^ 1] {
                Some(next) if next != head => at = next,
                other => break other.is_some(),
            }
        };
        // One line or arc cannot close on itself; the checks say how far its
        // ends are apart.
        if closes && contour.len() > 1 {
            let last = contour.len() - 1;
            largest_gap = largest_gap.max(meet(&mut contour, last, 0));
        }
        contours.push(contour);
    }
    Ok((contours, largest_gap))
}

/// The end each end joins: a closed piece's its own other end, else the one
/// other at the same point, else the one other within `tolerance` of it among
/// those with none. More than one leaves no telling which way the contour goes.
fn partners(ends: &[Point], tolerance: i64, names: &[String]) -> Result<Vec<Option<usize>>, Fault> {
    let mut partner: Vec<Option<usize>> = (0..ends.len())
        .map(|end| (ends[end] == ends[end ^ 1]).then_some(end ^ 1))
        .collect();
    for reach in [0, tolerance] {
        let mut order: Vec<usize> = (0..ends.len())
            .filter(|&end| partner[end].is_none())
            .collect();
        order.sort_by_key(|&end| ends[end].0);
        for (n, &a) in order.iter().enumerate() {
            for &b in &order[n + 1..] {
                if ends[b].0 - ends[a].0 > reach {
                    break;
                }
                if kicad_length(ends[a], ends[b]) > reach {
                    continue;
                }
                for (end, other) in [(a, b), (b, a)] {
                    if let Some(third) = partner[end].replace(other) {
                        return Err(Fault::new(
                            "dxf.path",
                            format!(
                                "{}, {} and {} all end within {} mm of {} on the board, and a \
                                 contour joins ends two by two; if the drawing has them apart, \
                                 give a smaller 'dxf.join_tolerance_mm'",
                                names[end / 2],
                                names[other / 2],
                                names[third / 2],
                                mm_text(tolerance),
                                point_text(ends[end])
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(partner)
}

/// Makes `contour[a]` end where `contour[b]` starts, and returns the gap that
/// closed. A line gives way to an arc, which keeps its radius.
fn meet(contour: &mut [Traced], a: usize, b: usize) -> i64 {
    let (end, start) = (contour[a].0.end(), contour[b].0.start());
    if let Primitive::Line { end, .. } = &mut contour[a].0 {
        *end = start;
    } else {
        let (Primitive::Line { start, .. } | Primitive::Arc { start, .. }) = &mut contour[b].0;
        *start = end;
    }
    kicad_length(end, start)
}
