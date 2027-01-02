//! `audit_reference_planes`: where the copper next to a trace's layer leaves
//! the trace without its reference net under the whole of its width (#2102).
//!
//! It reads the board with `plan_zone_stitching`'s model and rules; it is a
//! child module so that it can.
//!
//! # Reference layers
//!
//! A track layer's reference layers are the copper layers directly above and
//! below it in the saved stackup that hold a zone of the reference net. Each is
//! audited on its own: a trace between two of them needs both. Return copper
//! is the zones' fill, less the pieces KiCad marks as islands.
//! KiCad marks none of a zone that is connected nowhere, so that one counts.
//!
//! # Fill
//!
//! A saved board does not say that its fill is out of date
//! (`pcb_io_kicad_sexpr_parser.cpp`, `parseZONE` clears the refill flag). So
//! kicad-cli refills a copy, and the traces are measured against that fill. A
//! reference layer whose saved fill is missing, or interrupts the traces
//! elsewhere, is reported as not measured, whatever the refill shows.
//!
//! # Own antipads
//!
//! Every via or through pad of a trace's own net, or of its pair partner, cuts
//! an antipad into the planes it passes, and the trace starts over it. That
//! much void is no finding: the antipad is counted as copper, as large as the
//! project's clearances make it and with the necks the filler leaves bare between
//! two of them, and its length is reported apart. Void beyond it is a finding.

use super::super::net_lengths::quoted;
use super::super::placement::convex_hull;
use super::*;
use crate::tools::cli;
use crate::tools::cli_refusal::CliInput;
use crate::tools::netclass_pattern::{NetclassPattern, pcb_diff_pair_peer};
use crate::tools::{
    malformed_file_refusal, opt_str_list, read_file_or_refusal, read_optional_file_or_refusal,
    require_str,
};
use anyhow::Context;

/// Taken off each side of a trace before it is measured, so that copper ending
/// flush with the trace's edge covers it. It is the chord error of an arc, far
/// above the nanometre KiCad writes.
const EDGE_MARGIN_MM: f64 = ARC_TOLERANCE_MM;

/// An interruption shorter than this is rounding where two fills meet.
const MIN_GAP_MM: f64 = 0.001;

/// How far an interruption's end may move between the saved fill and the
/// refill before the saved fill counts as stale.
const STALE_MM: f64 = 0.01;

/// What KiCad's filler adds to a clearance, besides the board's `max_error`:
/// `m_ExtraClearance` (`common/advanced_config.cpp`, 0.0005 mm), and the
/// rounding of its polygons.
const ANTIPAD_MARGIN_MM: f64 = 0.001;

/// Chords on each side of a neck between two antipads.
const NECK_CHORDS: usize = 16;

/// The most findings one answer lists; `finding_count` has them all.
const MAX_FINDINGS: usize = 200;

pub(crate) fn tool() -> ToolDef {
    tool!(
        "audit_reference_planes",
        "Report where the named nets' traces run over a split or void in their reference \
         plane, without changing the board. A trace's reference layers are the copper layers \
         directly above and below it in the saved stackup that hold a zone of reference_net, \
         each audited on its own; the trace's whole width must lie over that zone's fill. Each \
         finding gives the net, both layers, where the trace leaves and regains the plane, and \
         the length between. The fill is the one kicad-cli gives a copy of the saved board. The \
         antipads of a trace's own vias and pads, and of its pair partner's, are not findings; \
         own_antipad_mm gives their length. 'status' is 'clear' only when nothing is \
         interrupted and all of it was measured: coverage.not_measured names a missing or \
         mismatched stackup, a layer with no reference plane beside it, a zone saved unfilled, \
         a saved fill the refill does not confirm, a zone inside a footprint under a trace, \
         which kicad-cli does not refill, a net with no traces or with zones or graphic \
         shapes, and tracks or arcs that do not read. Only zone fill counts as return copper. \
         Whether the zone itself is connected, and stitching at layer changes, are not \
         checked. Part of an antipad can be a finding around a custom or chamfered pad, and \
         where a .kicad_dru rule or a pad's own clearance enlarges it.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to the .kicad_pcb file; the sibling .kicad_pro supplies net classes and clearances" },
                "reference_net": { "type": "string", "minLength": 1, "description": "Net whose zones carry the return current, e.g. GND" },
                "nets": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "minItems": 1,
                    "uniqueItems": true,
                    "description": "Exact names of nets to audit; give nets, netclasses or both"
                },
                "netclasses": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "minItems": 1,
                    "uniqueItems": true,
                    "description": "Net classes whose nets to audit; reference_net itself is left out"
                }
            },
            "required": ["board", "reference_net"]
        }),
        |args, ctx| async move { handle_audit_reference_planes(args, ctx).await }
    )
    .with_board_access(BoardAccess::CliSaved)
}

// ─── Reading the board ───────────────────────────────────────────────────────

/// One saved track or arc of an audited net, an arc as its chords.
struct Trace {
    net: String,
    layer: String,
    uuid: Option<String>,
    points: Vec<P>,
    half_width: f64,
}

impl Trace {
    fn length(&self) -> f64 {
        self.points.windows(2).map(|p| dist(p[0], p[1])).sum()
    }
}

/// One zone of the reference net on one copper layer.
struct Plane {
    layer: String,
    zone: String,
    /// Inside a footprint, where kicad-cli refills nothing.
    in_footprint: bool,
    filled: bool,
    clearance: f64,
    min_thickness: f64,
    /// What it is drawn around; `None` when that does not read.
    outline: Option<Region>,
    copper: Vec<Region>,
}

/// The board as saved, as far as the audit reads it.
struct Saved {
    model: Model,
    traces: Vec<Trace>,
    planes: Vec<Plane>,
    /// The stackup's copper layers, top first; empty when none is saved.
    stackup: Vec<String>,
    /// Each audited net's copper that is not a trace, by kind.
    other_copper: BTreeMap<String, BTreeMap<&'static str, usize>>,
}

/// The board's zones, less rule areas and teardrops: a teardrop is no plane, and
/// KiCad fills a zone of its net under it all the same (`zone_filler.cpp`,
/// `subtractHigherPriorityZones`). KiCad's "fill all zones", which the refill
/// runs, leaves a footprint's own zone as it is (`zone_filler_tool.cpp`,
/// `FillAllZones`), so one saved without fill is no zone here but void. Each
/// comes with the footprint it is in.
fn zones(tree: &SexpNode) -> impl Iterator<Item = (&SexpNode, Option<&SexpNode>)> {
    let in_footprints = copperpour_sexp::board::footprints(tree)
        .into_iter()
        .flat_map(|footprint| {
            let zones = footprint.find_all("zone").into_iter();
            zones.map(move |zone| (zone, Some(footprint)))
        })
        .filter(|(zone, _)| zone_filled(zone));
    tree.find_all("zone")
        .into_iter()
        .map(|zone| (zone, None))
        .chain(in_footprints)
        .filter(|(zone, _)| zone.find("keepout").is_none() && !is_teardrop(zone))
}

/// What `zone` is drawn around, its later polygons being holes, as KiCad reads
/// them (`ZONE::AddPolygon`). `frame` is the footprint whose frame it is
/// written in, if any.
fn drawn_around(zone: &SexpNode, frame: Option<&SexpNode>) -> Option<Region> {
    let (x, y, turn) = match frame {
        Some(footprint) => copperpour_sexp::board::footprint_placement(footprint).ok()?,
        None => (0.0, 0.0, 0.0),
    };
    let polygons = zone.find_all("polygon").into_iter();
    let rings = polygons.map(|polygon| {
        let ring = pts_ring(polygon.find("pts")?)?.into_iter();
        let placed = ring.map(|p| copperpour_sexp::geometry::transform_pad(p.0, p.1, x, y, turn));
        Some(placed.collect())
    });
    Region::new(rings.collect::<Option<_>>()?)
}

fn is_teardrop(zone: &SexpNode) -> bool {
    zone.find("attr")
        .is_some_and(|attr| attr.find("teardrop").is_some())
}

/// The zones of `net`, one entry per copper layer. A filled polygon that does
/// not read is left out, so the audit reports it as void, never as copper.
fn planes(tree: &SexpNode, copper: &[String], net: &str) -> Vec<Plane> {
    let table = net_table(tree);
    let footprint_frame = copperpour_sexp::board::footprint_zones_in_footprint_frame(tree);
    let mut planes = Vec::new();
    for (zone, footprint) in zones(tree) {
        if item_net(zone, &table).as_deref() != Some(net) {
            continue;
        }
        let outline = drawn_around(zone, footprint.filter(|_| footprint_frame));
        let names = zone
            .find("layers")
            .or_else(|| zone.find("layer"))
            .map(str_children)
            .unwrap_or_default();
        let polygons = zone.find_all("filled_polygon");
        for layer in expand_copper(copper, &names) {
            planes.push(Plane {
                copper: polygons
                    .iter()
                    .filter(|polygon| {
                        polygon.find_str("layer") == Some(&layer)
                            && polygon.find_str("island") != Some("yes")
                    })
                    .filter_map(|polygon| Region::new(vec![pts_ring(polygon.find("pts")?)?]))
                    .collect(),
                layer,
                zone: zone_label(zone),
                in_footprint: footprint.is_some(),
                filled: zone_filled(zone),
                outline: outline.clone(),
                clearance: zone
                    .find("connect_pads")
                    .and_then(|connect| connect.find_f64("clearance"))
                    .unwrap_or(0.0),
                min_thickness: zone.find_f64("min_thickness").unwrap_or(0.0),
            });
        }
    }
    planes
}

impl Saved {
    /// Everything but the audited nets' own copper, which [`Self::select`]
    /// adds once the nets are known.
    fn read(tree: &SexpNode, reference_net: &str) -> anyhow::Result<Self> {
        let model = tree_model(tree, reference_net)?;
        let stackup = tree
            .find("setup")
            .and_then(|setup| setup.find("stackup"))
            .map(|stackup| stackup.find_all("layer"))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|layer| layer.get(1)?.as_str())
            .filter(|name| copperpour_sexp::layers::is_copper_name(name))
            .map(String::from)
            .collect();
        Ok(Saved {
            planes: planes(tree, &model.copper, reference_net),
            model,
            stackup,
            traces: Vec::new(),
            other_copper: BTreeMap::new(),
        })
    }

    fn select(&mut self, tree: &SexpNode, nets: &BTreeSet<String>) {
        let table = net_table(tree);
        for track in copperpour_sexp::board::tracks(tree).items {
            if let Some(net) = track.net.filter(|net| nets.contains(net)) {
                self.traces.push(Trace {
                    net,
                    layer: track.layer,
                    uuid: track.uuid,
                    points: vec![(track.x1, track.y1), (track.x2, track.y2)],
                    half_width: track.width / 2.0,
                });
            }
        }
        for arc in tree.find_all("arc") {
            // One that does not read is in the model's `skipped`.
            let trace = (|| {
                let end = |name| arc.find(name)?.finite_pair();
                let (points, _) = arc_chords(end("start")?, end("mid")?, end("end")?);
                Some(Trace {
                    net: item_net(arc, &table).filter(|net| nets.contains(net))?,
                    layer: arc.find_str("layer")?.to_string(),
                    uuid: arc.find_str("uuid").map(String::from),
                    points,
                    half_width: arc.find_f64("width").filter(|width| *width > 0.0)? / 2.0,
                })
            })();
            self.traces.extend(trace);
        }
        let shapes = tree.children().unwrap_or_default().iter();
        let shapes = shapes.filter(|node| node.head().is_some_and(|head| head.starts_with("gr_")));
        for (kind, node) in shapes
            .map(|shape| ("graphic shape", shape))
            .chain(zones(tree).map(|(zone, _)| ("zone", zone)))
        {
            if let Some(net) = item_net(node, &table).filter(|net| nets.contains(net)) {
                let kinds = self.other_copper.entry(net).or_default();
                *kinds.entry(kind).or_default() += 1;
            }
        }
    }

    /// Why the stackup does not say which copper lies beside which.
    fn stackup_fault(&self) -> Option<(&'static str, String)> {
        if self.stackup.is_empty() {
            return Some((
                "no_stackup",
                "the saved board has no stackup, so no layer's neighbours are known; set one \
                 with set_board_stackup or in Board Setup, save, and audit again"
                    .to_string(),
            ));
        }
        (self.stackup != self.model.copper).then(|| {
            (
                "stackup_mismatch",
                format!(
                    "the saved stackup's copper layers are {}, the board's are {}",
                    self.stackup.join(", "),
                    self.model.copper.join(", ")
                ),
            )
        })
    }

    /// The layers beside `layer` that hold a zone of the reference net.
    fn references(&self, layer: &str) -> Vec<&str> {
        let copper = &self.model.copper;
        let Some(at) = copper.iter().position(|name| name == layer) else {
            return Vec::new();
        };
        [at.checked_sub(1), Some(at + 1)]
            .into_iter()
            .flatten()
            .filter_map(|beside| copper.get(beside))
            .filter(|beside| self.planes.iter().any(|plane| plane.layer == **beside))
            .map(String::as_str)
            .collect()
    }

    /// Whether a trace that `plane` is a reference to passes over its fill.
    fn is_over(&self, plane: &Plane) -> bool {
        let traces = self.traces.iter();
        let mut beside = traces.filter(|trace| {
            self.references(&trace.layer)
                .contains(&plane.layer.as_str())
        });
        beside.any(|trace| {
            BBox::of(trace.points.iter().copied())
                .map(|line| line.inflate(trace.half_width))
                .is_some_and(|strip| plane.copper.iter().any(|piece| piece.bbox.overlaps(&strip)))
        })
    }
}

/// Give each net the classes its patterns name, as KiCad matches them
/// (a wildcard or a regular expression), in `assignments`.
fn assign_patterns(rules: &mut Rules, nets: &BTreeSet<String>) {
    for (pattern, class) in std::mem::take(&mut rules.patterns) {
        let pattern = NetclassPattern::new(&pattern);
        for net in nets.iter().filter(|net| pattern.names(net)) {
            let classes = rules.assignments.entry(net.clone()).or_default();
            classes.push(class.clone());
        }
    }
}

/// The nets to audit: those named, and those of each class named.
fn selected(
    named: &[String],
    classes: &[String],
    reference_net: &str,
    rules: &Rules,
    known: &BTreeSet<String>,
) -> Result<BTreeSet<String>, CallToolResult> {
    let unknown: Vec<&str> = named
        .iter()
        .filter(|net| !known.contains(*net))
        .map(String::as_str)
        .collect();
    if !unknown.is_empty() {
        let reason = format!("the board has no net named {}", quoted(&unknown));
        return Err(invalid_arg("nets", reason));
    }
    if named.iter().any(|net| net == reference_net) {
        let reason = format!("'{reference_net}' is the reference_net, which is not audited");
        return Err(invalid_arg("nets", reason));
    }
    let defined = |class: &str| rules.classes.iter().any(|known| known.name == class);
    let mut nets: BTreeSet<String> = named.iter().cloned().collect();
    for class in classes {
        if class != "Default" && !defined(class) {
            let reason = format!("the project defines no net class '{class}'");
            return Err(invalid_arg("netclasses", reason));
        }
        let members: Vec<&String> = known
            .iter()
            .filter(|net| !net.is_empty() && *net != reference_net)
            .filter(|net| {
                let of = rules.assignments.get(*net).map_or(&[][..], Vec::as_slice);
                // A net is in Default when it is in no other class.
                of.contains(class) || (class == "Default" && !of.iter().any(|name| defined(name)))
            })
            .collect();
        if members.is_empty() {
            let reason = format!("net class '{class}' holds no net of the board to audit");
            return Err(invalid_arg("netclasses", reason));
        }
        nets.extend(members.into_iter().cloned());
    }
    Ok(nets)
}

// ─── Measuring ───────────────────────────────────────────────────────────────

/// The part of segment `a`–`b` that lies in `0..=length` by `-half..=half`.
fn clipped(a: P, b: P, length: f64, half: f64) -> Option<(P, P)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (mut from, mut to) = (0.0_f64, 1.0_f64);
    for (slope, room) in [
        (-dx, a.0),
        (dx, length - a.0),
        (-dy, a.1 + half),
        (dy, half - a.1),
    ] {
        if slope < 0.0 {
            from = from.max(room / slope);
        } else if slope > 0.0 {
            to = to.min(room / slope);
        } else if room < 0.0 {
            return None;
        }
    }
    (from <= to).then(|| {
        let at = |part: f64| (a.0 + part * dx, a.1 + part * dy);
        (at(from), at(to))
    })
}

/// Where along `a`–`b`, as distances from `a`, the strip `half` to each side
/// of it is not wholly on `copper`.
///
/// The strip is cut across wherever an edge of the copper starts or ends in it
/// and wherever edges of two pieces cross. Between two cuts the same edges run
/// side by side, so looking once into each gap between them answers for the
/// whole stretch.
fn uncovered(copper: &[&Region], a: P, b: P, half: f64) -> Vec<(f64, f64)> {
    let length = dist(a, b);
    if length <= TOUCH_MM {
        return Vec::new();
    }
    let (ux, uy) = ((b.0 - a.0) / length, (b.1 - a.1) / length);
    let in_strip = |p: P| {
        let (x, y) = (p.0 - a.0, p.1 - a.1);
        (x * ux + y * uy, y * ux - x * uy)
    };
    let on_board = |t: f64, s: f64| (a.0 + t * ux - s * uy, a.1 + t * uy + s * ux);
    let level =
        |(from, to): (P, P), t: f64| from.1 + (to.1 - from.1) * (t - from.0) / (to.0 - from.0);

    let area = BBox::of([a, b]).expect("two points").inflate(half);
    let copper: Vec<&Region> = copper
        .iter()
        .copied()
        .filter(|region| region.bbox.overlaps(&area))
        .collect();
    let mut cuts = vec![0.0, length];
    let mut edges: Vec<(usize, (P, P))> = Vec::new();
    for (piece, region) in copper.iter().enumerate() {
        let mut near: Vec<usize> = region.edges_near(&area).collect();
        near.sort_unstable();
        near.dedup();
        for edge in near {
            let (from, to) = region.edges[edge];
            if let Some((from, to)) = clipped(in_strip(from), in_strip(to), length, half) {
                cuts.extend([from.0, to.0]);
                edges.push((
                    piece,
                    if from.0 <= to.0 {
                        (from, to)
                    } else {
                        (to, from)
                    },
                ));
            }
        }
    }
    edges.sort_by(|(_, p), (_, q)| p.0.0.total_cmp(&q.0.0));
    for (i, (piece, one)) in edges.iter().enumerate() {
        for (_, other) in edges[i + 1..]
            .iter()
            .take_while(|(_, other)| other.0.0 <= one.1.0)
            .filter(|(of, _)| of != piece)
        {
            let (from, to) = (other.0.0, one.1.0.min(other.1.0));
            let before = level(*one, from) - level(*other, from);
            let after = level(*one, to) - level(*other, to);
            if before * after < 0.0 {
                cuts.push(from + (to - from) * before / (before - after));
            }
        }
    }
    cuts.sort_by(f64::total_cmp);

    let mut bare: Vec<(f64, f64)> = Vec::new();
    for pair in cuts.windows(2).filter(|pair| pair[1] > pair[0]) {
        let t = (pair[0] + pair[1]) / 2.0;
        let mut across = vec![-half, half];
        across.extend(
            edges
                .iter()
                .take_while(|(_, edge)| edge.0.0 < t)
                .filter(|(_, edge)| edge.1.0 > t)
                .map(|(_, edge)| level(*edge, t)),
        );
        across.sort_by(f64::total_cmp);
        let covered = across
            .windows(2)
            .filter(|gap| gap[1] - gap[0] > TOUCH_MM)
            .all(|gap| {
                let p = on_board(t, (gap[0] + gap[1]) / 2.0);
                copper.iter().any(|region| region.contains(p))
            });
        if !covered {
            join(&mut bare, (pair[0], pair[1]));
        }
    }
    bare
}

/// Add `next` to the stretches so far, to the last of them if it goes on.
fn join(stretches: &mut Vec<(f64, f64)>, next: (f64, f64)) {
    match stretches.last_mut() {
        Some(last) if next.0 - last.1 <= TOUCH_MM => last.1 = next.1,
        _ => stretches.push(next),
    }
}

/// A stretch of one trace without reference copper, along its centre line.
#[derive(Debug, Clone, PartialEq)]
struct Gap {
    start: P,
    end: P,
    length: f64,
}

/// Where along `trace`, as distances from its start, its width is not wholly on
/// `copper`.
fn stretches(copper: &[&Region], trace: &Trace) -> Vec<(f64, f64)> {
    let half = (trace.half_width - EDGE_MARGIN_MM).max(0.0);
    let mut stretches = Vec::new();
    let mut before = 0.0;
    for chord in trace.points.windows(2) {
        for (from, to) in uncovered(copper, chord[0], chord[1], half) {
            join(&mut stretches, (before + from, before + to));
        }
        before += dist(chord[0], chord[1]);
    }
    stretches.retain(|(from, to)| to - from >= MIN_GAP_MM);
    stretches
}

fn gap(trace: &Trace, (from, to): (f64, f64)) -> Gap {
    let at = |along: f64| {
        let mut left = along;
        for chord in trace.points.windows(2) {
            let length = dist(chord[0], chord[1]);
            if left <= length && length > 0.0 {
                let part = left / length;
                return (
                    chord[0].0 + (chord[1].0 - chord[0].0) * part,
                    chord[0].1 + (chord[1].1 - chord[0].1) * part,
                );
            }
            left -= length;
        }
        *trace.points.last().expect("a trace has points")
    };
    Gap {
        start: at(from),
        end: at(to),
        length: to - from,
    }
}

/// The area within `reach` of the convex outline `points`, drawn outside it.
fn grown(points: &[P], reach: f64) -> Option<Region> {
    let disc = rounded_rect(2.0 * reach, 2.0 * reach, reach);
    let corners = points
        .iter()
        .flat_map(|p| disc.iter().map(|d| nm_key((p.0 + d.0, p.1 + d.1))))
        .collect();
    let hull = convex_hull(corners)
        .into_iter()
        .map(|(x, y)| (nm_to_mm(x), nm_to_mm(y)))
        .collect();
    Region::new(vec![hull])
}

/// The neck between two round antipads that KiCad's filler leaves bare. It
/// drops copper narrower than the zone's minimum thickness by shrinking the
/// fill by `half` of that and growing it back (`zone_filler.cpp`,
/// `fillCopperZone`), so copper reaches no further into the neck than a disc
/// of radius `half` that touches both antipads, less `margin` for the chords
/// KiCad draws it with. `None` when such a disc passes between them, or no disc
/// touches both.
fn neck((a, a_r): (P, f64), (b, b_r): (P, f64), half: f64, margin: f64) -> Option<Region> {
    let apart = dist(a, b);
    let (to_a, to_b) = (a_r + half, b_r + half);
    // The disc's centre: `along` the line from a to b, and `off` it.
    let along = (apart * apart + to_a * to_a - to_b * to_b) / (2.0 * apart);
    let off = (to_a * to_a - along * along).sqrt();
    if off.is_nan() {
        return None;
    }
    let drawn = (half - margin).max(0.0);
    let from = f64::atan2(-off, -along);
    let to = f64::atan2(-off, apart - along);
    // Its side towards the line, from where it touches a to where it touches
    // b, and the same on the other side of the line.
    let side: Vec<P> = (0..=NECK_CHORDS)
        .map(|k| {
            let angle = from + (to - from) * k as f64 / NECK_CHORDS as f64;
            let reach = (off + drawn * angle.sin()).max(0.0);
            (along + drawn * angle.cos(), reach)
        })
        .collect();
    let other = side.iter().rev().map(|&(x, y)| (x, -y));
    let (ux, uy) = ((b.0 - a.0) / apart, (b.1 - a.1) / apart);
    let ring = side
        .iter()
        .copied()
        .chain(other)
        .map(|(x, y)| (a.0 + x * ux - y * uy, a.1 + x * uy + y * ux))
        .collect();
    Region::new(vec![ring])
}

/// Whether KiCad gives a via or pad of `net` at `at` its land on `layer`, which
/// `flash` may leave to what joins it there: a track of the net, or a via other
/// than `this`, whose hole reaches the hole. Reaching only the land it would
/// have does not count (`connectivity_algo.cpp`, `CN_VISITOR::operator()`). The
/// other via's land, which may be there for a zone alone, and a pad over the
/// hole are not looked at, which errs towards a finding.
fn has_land(
    flash: Flash,
    (at, hole): (P, f64),
    (model, net, layer): (&Model, &Option<String>, &str),
    this: Option<&Via>,
) -> bool {
    let by_track = |track: &Track| {
        track.layer == layer
            && track.net == *net
            && point_segment_distance(at, track.a, track.b) <= hole + track.half_width
    };
    let by_via = |via: &Via| {
        via.net == *net
            && via.r_on(layer).is_some()
            && !this.is_some_and(|this| std::ptr::eq(this, via))
            && dist(at, via.at) <= hole + via.drill_r
    };
    match flash {
        Flash::Yes => true,
        Flash::No => false,
        Flash::IfJoined => model.tracks.iter().any(by_track) || model.vias.iter().any(by_via),
    }
}

/// The antipads KiCad's filler cuts into the zones of `layer` around the vias
/// and pads of `net` and of its pair partner (`zone_filler.cpp`,
/// `buildCopperItemClearances`): the land, where there is one, grown by the
/// largest of the two nets' class clearances, the zone's and the board's; the
/// hole grown by at least the hole clearance; and the necks between them.
///
/// Of several zones drawn around the via or pad, the smallest clearance counts,
/// whatever their priorities: a lower one fills what a higher one leaves bare
/// (`refillZoneFromCache`).
///
/// A rule or a pad's own clearance can make one smaller, so none reaches past
/// the nearest copper: void within these clearances is taken for antipad only
/// where it goes all the way round.
fn own_antipads(
    saved: &Saved,
    planes: &[Plane],
    rules: &Rules,
    (net, reference_net): (&str, &str),
    layer: &str,
) -> Vec<Region> {
    let peer = pcb_diff_pair_peer(net).map(|(_, peer)| peer);
    let own = |of: &Option<String>| {
        let of = of.as_deref();
        of == Some(net) || (of.is_some() && of == peer.as_deref())
    };
    let margin = rules.max_error + ANTIPAD_MARGIN_MM;
    let zones = || planes.iter().filter(|plane| plane.layer == layer);
    let clearance = |of: &Option<String>, at: P| {
        let around = |plane: &&Plane| plane.outline.as_ref().is_some_and(|o| o.contains(at));
        let clearances = zones().filter(around).map(|plane| plane.clearance);
        let zone = clearances.reduce(f64::min)?;
        let class = |net: Option<&str>| rules.resolve(net).clearance;
        Some(
            class(of.as_deref())
                .max(class(Some(reference_net)))
                .max(rules.min_clearance)
                .max(zone),
        )
    };
    // How far around `shape` there is no copper, looked for up to `room`.
    let free = |shape: &[P], room: f64| {
        let near = BBox::of(shape.iter().copied())
            .expect("a shape has points")
            .inflate(room);
        zones()
            .flat_map(|plane| &plane.copper)
            .filter(|piece| piece.bbox.overlaps(&near))
            .flat_map(|piece| piece.edges_near(&near).map(|edge| piece.edges[edge]))
            .map(|(a, b)| ring_seg_dist(shape, a, b))
            .fold(room, f64::min)
    };

    let mut antipads = Vec::new();
    let mut discs: Vec<(P, f64)> = Vec::new();
    for via in saved.model.vias.iter().filter(|via| own(&via.net)) {
        if let (Some(land), Some(gap)) = (via.r_on(layer), clearance(&via.net, via.at)) {
            let mut reach = via.drill_r + gap.max(rules.hole_clearance);
            let (flash, on) = (via.flash_on(layer), (&saved.model, &via.net, layer));
            if has_land(flash, (via.at, via.drill_r), on, Some(via)) {
                reach = reach.max(land + gap);
            }
            discs.push((via.at, free(&[via.at], reach) + margin));
        }
    }
    let pads = saved.model.pads.iter();
    for pad in pads.filter(|pad| pad.on(layer) && own(&pad.net)) {
        let Some(gap) = clearance(&pad.net, pad.center) else {
            continue;
        };
        // The largest disc within the land.
        let land = ring_edges(&pad.outline)
            .map(|(a, b)| point_segment_distance(pad.center, a, b))
            .fold(f64::INFINITY, f64::min);
        let slot = pad.slot_r;
        let mut reach = slot.map_or(0.0, |slot| slot + gap.max(rules.hole_clearance));
        let (flash, on) = (pad.flash_on(layer), (&saved.model, &pad.net, layer));
        if !pad.enclosed && has_land(flash, (pad.center, slot.unwrap_or(0.0)), on, None) {
            reach = reach.max(land + gap);
            let around = free(&pad.outline, gap);
            if around > 0.0 {
                antipads.extend(grown(&pad.outline, around + margin));
            }
        }
        if reach > 0.0 {
            discs.push((pad.center, free(&[pad.center], reach) + margin));
        }
    }
    antipads.extend(discs.iter().filter_map(|(at, reach)| grown(&[*at], *reach)));
    let half = zones()
        .map(|plane| plane.min_thickness / 2.0)
        .fold(f64::INFINITY, f64::min);
    for (i, one) in discs.iter().enumerate() {
        let others = discs[i + 1..].iter();
        antipads.extend(others.filter_map(|other| neck(*one, *other, half, margin)));
    }
    antipads
}

/// What one trace meets on one of its reference layers.
struct Measured {
    trace: usize,
    reference: String,
    gaps: Vec<Gap>,
    own_antipad: f64,
}

fn measure(saved: &Saved, planes: &[Plane], rules: &Rules, reference_net: &str) -> Vec<Measured> {
    let mut antipads: HashMap<(&str, &str), Vec<Region>> = HashMap::new();
    let mut measured = Vec::new();
    for (index, trace) in saved.traces.iter().enumerate() {
        for reference in saved.references(&trace.layer) {
            let beside = || planes.iter().filter(|plane| plane.layer == reference);
            let mut copper: Vec<&Region> = beside().flat_map(|plane| &plane.copper).collect();
            let void = stretches(&copper, trace);
            let mut left = Vec::new();
            if !void.is_empty() {
                let nets = (trace.net.as_str(), reference_net);
                copper.extend(
                    antipads
                        .entry((&trace.net, reference))
                        .or_insert_with(|| own_antipads(saved, planes, rules, nets, reference))
                        .iter(),
                );
                left = stretches(&copper, trace);
            }
            let total = |of: &[(f64, f64)]| of.iter().map(|(from, to)| to - from).sum::<f64>();
            measured.push(Measured {
                trace: index,
                reference: reference.to_string(),
                own_antipad: total(&void) - total(&left),
                gaps: left.into_iter().map(|along| gap(trace, along)).collect(),
            });
        }
    }
    measured
}

/// Whether two measurements of one board interrupt its traces in the same
/// places.
fn agree(one: &Measured, other: &Measured) -> bool {
    one.gaps.len() == other.gaps.len()
        && one
            .gaps
            .iter()
            .zip(&other.gaps)
            .all(|(a, b)| dist(a.start, b.start) <= STALE_MM && dist(a.end, b.end) <= STALE_MM)
}

// ─── The answer ──────────────────────────────────────────────────────────────

/// What the audit could not measure, as `coverage.not_measured`.
fn not_measured(saved: &Saved, nets: &BTreeSet<String>, stale: &BTreeSet<&str>) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some((reason, detail)) = saved.stackup_fault() {
        out.push(json!({ "reason": reason, "detail": detail }));
    } else {
        for layer in &saved.model.copper {
            let on: BTreeSet<&str> = saved
                .traces
                .iter()
                .filter(|trace| trace.layer == *layer)
                .map(|trace| trace.net.as_str())
                .collect();
            if !on.is_empty() && saved.references(layer).is_empty() {
                out.push(json!({
                    "reason": "no_reference_plane",
                    "layer": layer,
                    "nets": on,
                    "detail": "no copper layer directly beside this one holds a zone of the \
                               reference net",
                }));
            }
        }
    }
    for layer in audited_references(saved) {
        let unfilled: Vec<&str> = saved
            .planes
            .iter()
            .filter(|plane| plane.layer == layer && !plane.filled)
            .map(|plane| plane.zone.as_str())
            .collect();
        if !unfilled.is_empty() {
            out.push(json!({
                "reason": "unfilled_zone",
                "layer": layer,
                "detail": format!(
                    "saved without fill: {}; what is reported here is from a refill of a copy. \
                     Refill the zones, save, and audit again",
                    quoted(&unfilled)
                ),
            }));
        } else if stale.contains(layer) {
            out.push(json!({
                "reason": "stale_fill",
                "layer": layer,
                "detail": "the saved fill interrupts the traces in other places than a refill of \
                           a copy, which is what is reported here. Refill the zones, save, and \
                           audit again",
            }));
        }
        let kept: Vec<&str> = saved
            .planes
            .iter()
            .filter(|plane| plane.in_footprint && plane.layer == layer && saved.is_over(plane))
            .map(|plane| plane.zone.as_str())
            .collect();
        if !kept.is_empty() {
            out.push(json!({
                "reason": "footprint_zone",
                "layer": layer,
                "detail": format!(
                    "kicad-cli refills no zone inside a footprint, so the fill saved for {} is \
                     what is measured, and nothing says whether it is out of date",
                    quoted(&kept)
                ),
            }));
        }
    }
    for net in nets {
        if !saved.traces.iter().any(|trace| trace.net == *net) {
            out.push(json!({
                "reason": "no_traces",
                "net": net,
                "detail": "the net has no track or arc",
            }));
        }
    }
    for (net, kinds) in &saved.other_copper {
        out.push(json!({
            "reason": "copper_not_traces",
            "net": net,
            "detail": format!("only tracks and arcs are measured; the net also has {}", counted(kinds)),
        }));
    }
    let unread: BTreeMap<&'static str, usize> = ["track", "arc"]
        .into_iter()
        .filter_map(|kind| Some((kind, *saved.model.skipped.get(kind)?)))
        .collect();
    if !unread.is_empty() {
        out.push(json!({
            "reason": "unreadable_items",
            "detail": format!("items of any net that do not read: {}", counted(&unread)),
        }));
    }
    out
}

fn counted(kinds: &BTreeMap<&'static str, usize>) -> String {
    let counts = kinds
        .iter()
        .map(|(kind, count)| format!("{count} {kind}{}", if *count == 1 { "" } else { "s" }));
    counts.collect::<Vec<_>>().join(", ")
}

/// Every layer that is a reference to some trace; none without a stackup to
/// say so.
fn audited_references(saved: &Saved) -> BTreeSet<&str> {
    if saved.stackup_fault().is_some() {
        return BTreeSet::new();
    }
    let layers: BTreeSet<&str> = saved.traces.iter().map(|t| t.layer.as_str()).collect();
    layers
        .into_iter()
        .flat_map(|layer| saved.references(layer))
        .collect()
}

fn report(
    saved: &Saved,
    nets: &BTreeSet<String>,
    reference_net: &str,
    measured: &[Measured],
    stale: &BTreeSet<&str>,
) -> Value {
    // Adding 0.0 turns the -0.0 an empty sum gives into 0.0.
    let total = |lengths: &mut dyn Iterator<Item = f64>| round3(lengths.sum()) + 0.0;
    let mut layers = Vec::new();
    for layer in &saved.model.copper {
        let on = |index: usize| saved.traces[index].layer == *layer;
        let traces: Vec<&Trace> = saved.traces.iter().filter(|t| t.layer == *layer).collect();
        if traces.is_empty() {
            continue;
        }
        let reference_layers: BTreeSet<&str> = measured
            .iter()
            .filter(|m| on(m.trace))
            .map(|m| m.reference.as_str())
            .collect();
        let reference_layers: Vec<Value> = reference_layers
            .into_iter()
            .map(|reference| {
                let here = || {
                    measured
                        .iter()
                        .filter(|m| on(m.trace) && m.reference == reference)
                };
                json!({
                    "layer": reference,
                    "finding_count": here().map(|m| m.gaps.len()).sum::<usize>(),
                    "interrupted_mm": total(&mut here().flat_map(|m| &m.gaps).map(|g| g.length)),
                    "own_antipad_mm": total(&mut here().map(|m| m.own_antipad)),
                })
            })
            .collect();
        layers.push(json!({
            "layer": layer,
            "track_count": traces.len(),
            "length_mm": total(&mut traces.iter().map(|t| t.length())),
            "reference_layers": reference_layers,
        }));
    }

    let mut findings: Vec<(&Trace, &str, &Gap)> = measured
        .iter()
        .flat_map(|m| {
            let trace = &saved.traces[m.trace];
            m.gaps
                .iter()
                .map(move |gap| (trace, m.reference.as_str(), gap))
        })
        .collect();
    findings.sort_by(|a, b| b.2.length.total_cmp(&a.2.length));
    let count = findings.len();
    let point = |p: P| json!({ "x": round3(p.0), "y": round3(p.1) });
    let findings: Vec<Value> = findings
        .into_iter()
        .take(MAX_FINDINGS)
        .map(|(trace, reference, gap)| {
            json!({
                "net": trace.net,
                "layer": trace.layer,
                "reference_layer": reference,
                "start": point(gap.start),
                "end": point(gap.end),
                "length_mm": round3(gap.length),
                "track_uuid": trace.uuid,
            })
        })
        .collect();

    let not_measured = not_measured(saved, nets, stale);
    let complete = not_measured.is_empty();
    json!({
        "status": match (count, complete) {
            (0, true) => "clear",
            (0, false) => "incomplete",
            _ => "crossings",
        },
        "reference_net": reference_net,
        "nets": nets,
        "layers": layers,
        "finding_count": count,
        "findings": findings,
        "truncated": count > MAX_FINDINGS,
        "coverage": {
            "status": if complete { "complete" } else { "partial" },
            "not_measured": not_measured,
        },
    })
}

// ─── The tool ────────────────────────────────────────────────────────────────

/// The board `content` read from `board_path`, as kicad-cli saves a copy of it
/// with its zones refilled, beside the project and its custom rules. Creepage
/// rules are left out: the zone filler reads none, and they are slow to check.
async fn refilled(
    cli: &str,
    board_path: &Path,
    content: &str,
    project: Option<String>,
    custom_rules: Option<String>,
) -> anyhow::Result<String> {
    let dir = tempfile::tempdir()?;
    let name = board_path
        .file_name()
        .context("the board path names no file")?;
    let copy = dir.path().join(name);
    tokio::fs::write(&copy, content).await?;
    if let Some(text) = project {
        tokio::fs::write(copy.with_extension("kicad_pro"), text).await?;
    }
    if let Some(text) = custom_rules {
        let text = cli::strip_creepage_constraints(&text).unwrap_or(text);
        tokio::fs::write(copy.with_extension("kicad_dru"), text).await?;
    }
    cli::refill_and_save_board(cli, &copy).await?;
    Ok(tokio::fs::read_to_string(&copy).await?)
}

async fn handle_audit_reference_planes(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = match canonical_board(args) {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    let reference_net = match require_str(args, "reference_net") {
        Ok(net) => net.to_string(),
        Err(refusal) => return Ok(refusal),
    };
    let (named, classes) = match (opt_str_list(args, "nets"), opt_str_list(args, "netclasses")) {
        (Ok(named), Ok(classes)) => (named.unwrap_or_default(), classes.unwrap_or_default()),
        (Err(refusal), _) | (_, Err(refusal)) => return Ok(refusal),
    };
    if named.is_empty() && classes.is_empty() {
        return Ok(invalid_arg(
            "nets",
            "name the nets to audit in nets, netclasses or both",
        ));
    }
    let content = match read_file_or_refusal(&board_path, "Board file", "Cannot read board")? {
        Ok(content) => content,
        Err(refusal) => return Ok(refusal),
    };
    let beside = |extension: &str| {
        let path = board_path.with_extension(extension);
        read_optional_file_or_refusal(&path, &format!("Cannot read .{extension}"))
    };
    let (project, custom_rules) = match (beside("kicad_pro")?, beside("kicad_dru")?) {
        (Ok(project), Ok(custom_rules)) => (project, custom_rules),
        (Err(refusal), _) | (_, Err(refusal)) => return Ok(refusal),
    };
    // The text the refill gets too, so both go by the same clearances.
    let project_path = board_path.with_extension("kicad_pro");
    let mut rules = match Rules::parse(project_path, project.as_deref()) {
        Ok(rules) => rules,
        Err(refusal) => return Ok(refusal),
    };

    // Parsing and measuring are CPU work bounded by the board; keep them off
    // the request executor.
    let net = reference_net.clone();
    let read = tokio::task::spawn_blocking(move || {
        let tree = parse_board(&content)?;
        let mut saved = Saved::read(&tree, &net)?;
        if !saved.model.nets.contains(&net) {
            let reason = format!("the board has no net named '{net}'");
            return Ok(Err(invalid_arg("reference_net", reason)));
        }
        assign_patterns(&mut rules, &saved.model.nets);
        let nets = match selected(&named, &classes, &net, &rules, &saved.model.nets) {
            Ok(nets) => nets,
            Err(refusal) => return Ok(Err(refusal)),
        };
        saved.select(&tree, &nets);
        anyhow::Ok(Ok((content, saved, rules, nets)))
    })
    .await?;
    let (content, saved, rules, nets) = match read {
        Ok(Ok(read)) => read,
        Ok(Err(refusal)) => return Ok(refusal),
        Err(error) => {
            return Ok(malformed_file_refusal(
                &board_path,
                "Cannot read board",
                error.to_string(),
            ));
        }
    };

    let rules_source = rules.source;
    let refill = if audited_references(&saved).is_empty() {
        None
    } else {
        let kicad_cli = &ctx.config.kicad_cli;
        match refilled(kicad_cli, &board_path, &content, project, custom_rules).await {
            Ok(content) => Some(content),
            Err(error) => {
                let board = CliInput {
                    path: &board_path,
                    field: "board",
                    operation: "audit_reference_planes",
                };
                return board.cli_refusal(error.as_ref(), kicad_cli).ok_or(error);
            }
        }
    };
    let fill_source = refill.as_ref().map(|_| board_source::FROM_KICAD_CLI);
    let mut body = tokio::task::spawn_blocking(move || {
        let Some(refill) = refill else {
            let none = BTreeSet::new();
            return anyhow::Ok(report(&saved, &nets, &reference_net, &[], &none));
        };
        let refill = planes(
            &parse_board(&refill).context("read the board kicad-cli refilled")?,
            &saved.model.copper,
            &reference_net,
        );
        let before = measure(&saved, &saved.planes, &rules, &reference_net);
        let measured = measure(&saved, &refill, &rules, &reference_net);
        let stale = before
            .iter()
            .zip(&measured)
            .filter(|(before, now)| !agree(before, now))
            .map(|(_, now)| now.reference.as_str())
            .collect();
        Ok(report(&saved, &nets, &reference_net, &measured, &stale))
    })
    .await??;
    board_source::provenance(
        &mut body,
        json!({
            "board": board_source::FROM_SAVED_BOARD,
            "fill": fill_source,
            "rules": rules_source,
            "findings": board_source::FROM_DERIVED,
        }),
        board_source::saved_board_and_project_evidence(ctx, &board_path),
    );
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "pcb_reference_planes_tests.rs"]
mod tests;
