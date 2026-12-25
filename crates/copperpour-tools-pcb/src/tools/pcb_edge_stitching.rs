//! `plan_edge_stitching`: propose a fence of stitching vias along the board's
//! edge, without changing the board (#1600).
//!
//! The answer is a plan in `apply_copper`'s `vias` shape, as
//! `plan_zone_stitching` gives; this module reads the board with its model,
//! rules and via checks (it is a child module so that it can).
//!
//! # Path
//!
//! The board's Edge.Cuts pieces (arcs already chords within
//! [`ARC_TOLERANCE_MM`]) are joined into closed rings where their ends meet
//! within KiCad's chaining tolerance ([`CHAIN_EPSILON_MM`]). When any chain
//! stays open KiCad builds no board outline, and no fence is planned. A ring
//! inside an even number of others is an outline, the rest are cut-outs. Each
//! outline is moved inward by `inset_mm`: its corners into the board stay
//! sharp, those into the outline become arcs, and whatever comes closer than
//! the inset to the outline is cut away. A neck narrower than twice the inset
//! splits the path into several loops.
//!
//! # Positions
//!
//! Each loop gets `round(length / spacing)` positions (at least one) at equal
//! steps, so the fence closes without one short gap. With `skip_existing`, a
//! through via of the net within half the spacing of a loop covers the
//! position nearest to where it projects onto the loop (`existing`). A site
//! for any other position keeps half the spacing from the planned vias (and,
//! with `skip_existing`, from the through vias of the net), is checked as
//! `plan_zone_stitching` checks a proposed via, and must lie on the board (not
//! in a cut-out). A blocked position moves along the loop, nearest first, up
//! to `max_shift_mm` and less than half a step (`shifted`); one that finds no
//! site is `dropped`, with what blocks it. A planned via therefore projects
//! back onto its own position, and planning again on the board with the plan
//! applied adds nothing. Stretches of a loop between kept vias longer than
//! `max_gap_mm` are `gaps`.

use super::*;

/// KiCad joins board outline pieces whose ends are this close
/// (`DEFAULT_CHAINING_EPSILON_MM`, `pcbnew/board.h`, used by
/// `BuildBoardPolygonOutlines`).
const CHAIN_EPSILON_MM: f64 = 0.01;

/// Points of the inset path closer than this are one point.
const PATH_EPSILON_MM: f64 = 1e-6;

/// Two Edge.Cuts rings closer than this meet: under half of KiCad's
/// nanometre, so rings a whole nanometre apart, which KiCad keeps apart,
/// do not, whatever the rounding of the distance.
const CONTACT_MM: f64 = 0.5e-6;

/// The step of the search along the path for a clear site.
const SHIFT_STEP_MM: f64 = 0.1;

/// A shift stays this much under half a step, so that a planned via, written
/// on the nanometre, projects back onto its own position.
const SHIFT_MARGIN_MM: f64 = 1e-4;

/// Upper bounds for the lengths the caller gives, in millimetres.
const MAX_SPACING_MM: f64 = 1000.0;
const MAX_INSET_MM: f64 = 100.0;
const MAX_SHIFT_MM: f64 = 100.0;
const MAX_GAP_MM: f64 = 10_000.0;

const DEFAULT_MAX_SHIFT_MM: f64 = 2.0;

/// KiCad keeps coordinates as nanometres in an `i32`
/// (`pcbnew/pcb_io/kicad_sexpr/pcb_io_kicad_sexpr_parser.cpp`, `parseBoardUnits`
/// clamps to that range), so no board KiCad loads has an Edge.Cuts point
/// farther from the origin than this, in millimetres.
const KICAD_COORD_LIMIT_MM: f64 = i32::MAX as f64 / 1e6;

/// The most Edge.Cuts length, in millimetres, this tool plans along: its grids
/// take cells in proportion to that length. KiCad's largest square board has
/// about 17 m of outline.
const MAX_EDGE_LENGTH_MM: f64 = 50_000.0;

/// The most positions one plan takes. Each position is checked against the
/// board's items, so the work grows with their number.
const MAX_POSITIONS: usize = 20_000;

/// The most Edge.Cuts pieces (an arc counts as its chords) this tool plans
/// along: its outline tests grow with their number.
const MAX_EDGE_PIECES: usize = 20_000;

/// The most pairs of Edge.Cuts segments compared, cell by cell, to find where
/// the outline crosses itself: a few million take well under a second, and a
/// real outline needs far fewer.
const MAX_CROSSING_TESTS: usize = 4_000_000;

/// Crossings are counted up to this many in all; one is enough to plan nothing.
const MAX_CROSSINGS_COUNTED: usize = 100;

/// How far below the least inset an explicit `inset_mm` may be and still be
/// taken as that inset: floating-point error in the sum, not a smaller inset.
const INSET_TOLERANCE_MM: f64 = 1e-9;

/// The most pieces the path inside the outline may take before its loops are
/// found: each corner into the outline adds an arc of chords.
const MAX_PATH_PIECES: usize = 200_000;

/// What finding the paths inside all outlines of one request may spend:
/// comparisons of raw path pieces that share a cell, and the cuts where they
/// cross, which become pieces to test. Real outlines need far less.
#[derive(Debug, Clone, Copy, PartialEq)]
struct InsetBudget {
    tests: usize,
    cuts: usize,
}

impl Default for InsetBudget {
    fn default() -> Self {
        InsetBudget {
            tests: 4_000_000,
            cuts: 400_000,
        }
    }
}

/// Why a path was not found: more raw pieces than [`MAX_PATH_PIECES`], or the
/// request's [`InsetBudget`] spent.
#[derive(Debug, Clone, Copy, PartialEq)]
enum InsetLimit {
    Pieces(usize),
    Tests,
    Cuts,
}

/// A site is checked on the nanometre, up to half a nanometre off the path
/// on each axis: the path runs this much farther inside than the inset, so
/// that a site at the least inset keeps the copper to edge clearance.
const NM_SLACK_MM: f64 = 1e-6;

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "plan_edge_stitching",
        "Propose a fence of stitching vias along the board edge, without changing the board. \
         The path is the board outline (Edge.Cuts lines, arcs, circles, rectangles, polygons and ellipses, \
         the board's and footprints') moved inside by inset_mm: corners into the board stay \
         sharp, corners into the outline become arcs, and a neck narrower than twice the inset \
         splits the path into loops. Cut-outs get no fence of their own. When an Edge.Cuts \
         chain does not close or a ring crosses itself, KiCad builds no board outline, so \
         nothing is planned ('no_outline'); nor when KiCad builds one this tool cannot model, \
         from an Edge.Cuts Bezier curve or with a cut-out across or touching the outline \
         ('unsupported_outline'). Each loop gets round(length / spacing_mm) evenly spaced positions, at \
         least one, so the fence closes without a short gap. With skip_existing (default true) a \
         through via of the net within spacing_mm / 2 of the path covers the position nearest \
         to where it projects onto the path ('existing'). A site for any other position keeps \
         spacing_mm / 2 from the vias planned before it (and, with skip_existing, from the \
         through vias of the net) and is checked as \
         plan_zone_stitching checks a proposed via: clear of other nets' pads, tracks, vias and \
         copper shapes, of every pad, of holes (hole clearance and hole to hole), of the board \
         edge (copper to edge clearance), of via keep-outs (footprints' rule areas included) and \
         of vias planned before it, by the project's clearances; and on the board, not in a \
         cut-out. A blocked position moves along the path, nearest first, up to max_shift_mm \
         (default 2) and less than half the step between positions (each loop's \
         shift_limit_mm) ('shifted', with what blocked it); one that finds no site is 'dropped', with the item in the way. So each \
         planned via projects back onto its own position, and planning again with skip_existing \
         on the board with the plan applied adds nothing. 'gaps' lists each stretch between \
         kept vias longer than max_gap_mm (default 2 x spacing_mm). \
         Via size defaults to the net's net class, as in plan_zone_stitching. inset_mm defaults \
         to the board's copper to edge clearance plus the via radius plus 0.001 mm (arcs are \
         drawn as chords within that), rounded up to 0.01 mm; a smaller one is \
         invalid_argument. Other nets' zone fills are not obstacles (a refill pours them around \
         new copper) and .kicad_dru custom rules are not evaluated. 'coverage' is 'partial', \
         naming each gap, when an Edge.Cuts chain does not close ('open_outline'), rings cross \
         ('crossing_outline'), part of the \
         inset path does not close ('open_path'), an item does not read, a pad outline is \
         approximated, or the plan adds vias on a board with copper text. Refusals are those of \
         plan_zone_stitching, and: invalid_argument for a spacing_mm below the least distance \
         planned vias keep apart (via diameter plus clearance, or drill plus hole to hole) or \
         giving more than 20000 positions, a via_drill_mm that rounds to 0 nm, or a spacing_mm, \
         inset_mm, max_shift_mm or max_gap_mm out of range; plan_blocked when the net class's \
         drill rounds to 0 nm or its via breaks the board minimums, the Edge.Cuts pieces are \
         over 50 m long or more than 20000 or too dense to check for crossings, the path takes \
         more than 200000 pieces or too much work to split, or the \
         copper to edge clearance puts the inset beyond 100 mm; malformed_file for an Edge.Cuts point outside KiCad's coordinate range. The result is a \
         proposal: dry-run 'plan' with apply_copper, apply it with dry_run false and that dry \
         run's plan_revision as expected_plan_revision, then refill_zones, and run_drc with \
         sync_live_board true to verify it. An empty plan has nothing to apply.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to the .kicad_pcb file; the sibling .kicad_pro supplies the design rules" },
                "net": { "type": "string", "default": "GND", "description": "Net of the fence's vias" },
                "spacing_mm": { "type": "number", "exclusiveMinimum": 0, "maximum": MAX_SPACING_MM, "description": "Target distance between vias along the path, in mm; each loop gets round(length / spacing_mm) evenly spaced positions, at least one" },
                "inset_mm": { "type": "number", "exclusiveMinimum": 0, "maximum": MAX_INSET_MM, "description": "How far inside the board outline the path runs, in mm; default: the board's copper to edge clearance plus the via radius plus 0.001 mm for arcs drawn as chords, rounded up to 0.01 mm, which is also the least accepted (unrounded)" },
                "via_diameter_mm": { "type": "number", "exclusiveMinimum": 0, "description": "Via pad diameter; default: the net's net class via diameter" },
                "via_drill_mm": { "type": "number", "exclusiveMinimum": 0, "description": "Via drill diameter, smaller than the diameter; default: the net's net class via drill" },
                "max_shift_mm": { "type": "number", "minimum": 0, "maximum": MAX_SHIFT_MM, "default": DEFAULT_MAX_SHIFT_MM, "description": "How far along the path a blocked position may move to a clear site, in mm; never half the step between positions or more (each loop's shift_limit_mm says how far)" },
                "max_gap_mm": { "type": "number", "exclusiveMinimum": 0, "maximum": MAX_GAP_MM, "description": "Report each stretch between kept vias longer than this, in mm; default: 2 x spacing_mm" },
                "skip_existing": { "type": "boolean", "default": true, "description": "Let a through via of the net within spacing_mm / 2 of the path cover the position nearest to where it projects onto the path; with false, existing vias are only obstacles" },
                "board_source": board_source::board_source_schema()
            },
            "required": ["board", "spacing_mm"]
        }),
        |args, ctx| async move { handle_plan_edge_stitching(args, ctx).await }
    )
    .with_board_access(BoardAccess::MixedSource)
}

// ─── Outline ─────────────────────────────────────────────────────────────────

/// Cluster points that lie within `eps` of each other: the index of each
/// point's cluster, and each cluster's position (its first point).
fn cluster_points(points: &[P], eps: f64) -> (Vec<usize>, Vec<P>) {
    let cell = |p: P| ((p.0 / eps).floor() as i64, (p.1 / eps).floor() as i64);
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    let mut nodes: Vec<P> = Vec::new();
    let mut of = Vec::with_capacity(points.len());
    for &p in points {
        let (cx, cy) = cell(p);
        let mut found = None;
        'search: for dx in -1..=1 {
            for dy in -1..=1 {
                if let Some(list) = grid.get(&(cx + dx, cy + dy))
                    && let Some(&n) = list.iter().find(|&&n| dist(nodes[n], p) <= eps)
                {
                    found = Some(n);
                    break 'search;
                }
            }
        }
        let n = found.unwrap_or_else(|| {
            nodes.push(p);
            grid.entry((cx, cy)).or_default().push(nodes.len() - 1);
            nodes.len() - 1
        });
        of.push(n);
    }
    (of, nodes)
}

/// The board's Edge.Cuts pieces joined into closed rings, each segment's
/// chord error (`sag`, 0 for a straight piece; segment `i` runs from point
/// `i` to the next), and how many connected chains of pieces close no ring
/// (an open or branching outline, which KiCad refuses too). Chains, not
/// pieces: an arc arrives here as many short segments.
fn chain_rings(edges: &[Edge]) -> (Vec<Vec<P>>, Vec<Vec<f64>>, usize) {
    let ends: Vec<P> = edges.iter().flat_map(|e| [e.a, e.b]).collect();
    let (of, nodes) = cluster_points(&ends, CHAIN_EPSILON_MM);
    // Each piece as a pair of nodes; one shorter than the tolerance joins
    // nothing.
    let (links, link_sag): (Vec<(usize, usize)>, Vec<f64>) = (0..edges.len())
        .map(|i| ((of[2 * i], of[2 * i + 1]), edges[i].sag))
        .filter(|((a, b), _)| a != b)
        .unzip();
    let mut at: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];
    for (i, &(a, b)) in links.iter().enumerate() {
        at[a].push(i);
        at[b].push(i);
    }
    let mut used = vec![false; links.len()];
    let mut rings = Vec::new();
    let mut sags = Vec::new();
    let mut open = 0usize;
    for first in 0..links.len() {
        if used[first] {
            continue;
        }
        // The connected pieces from `first`; a ring when every node on it
        // joins exactly two.
        let mut component = vec![first];
        used[first] = true;
        let mut k = 0;
        while k < component.len() {
            let (a, b) = links[component[k]];
            for n in [a, b] {
                for &next in &at[n] {
                    if !used[next] {
                        used[next] = true;
                        component.push(next);
                    }
                }
            }
            k += 1;
        }
        let simple = component.iter().all(|&i| {
            let (a, b) = links[i];
            at[a].len() == 2 && at[b].len() == 2
        });
        if !simple || component.len() < 3 {
            open += 1;
            continue;
        }
        // Walk the cycle.
        let (start, mut node) = links[first];
        let mut ring = vec![nodes[start]];
        let mut ring_sags = vec![link_sag[first]];
        let mut came = first;
        while node != start {
            ring.push(nodes[node]);
            let next = at[node]
                .iter()
                .copied()
                .find(|&i| i != came)
                .expect("a ring node joins two pieces");
            ring_sags.push(link_sag[next]);
            let (a, b) = links[next];
            node = if a == node { b } else { a };
            came = next;
        }
        if ring_signed_area(&ring).abs() > PATH_EPSILON_MM {
            rings.push(ring);
            sags.push(ring_sags);
        } else {
            open += 1;
        }
    }
    (rings, sags, open)
}

/// Ring segments by horizontal band, so that an even-odd test looks only at
/// the segments level with the point instead of every segment of every ring.
struct BandIndex {
    band: f64,
    segments: Vec<(P, P, usize)>,
    bands: HashMap<i64, Vec<usize>>,
}

impl BandIndex {
    fn new(rings: &[Vec<P>]) -> Self {
        let band = 0.5;
        let mut segments = Vec::new();
        let mut bands: HashMap<i64, Vec<usize>> = HashMap::new();
        for (r, ring) in rings.iter().enumerate() {
            let n = ring.len();
            for i in 0..n {
                let (a, b) = (ring[i], ring[(i + 1) % n]);
                let (lo, hi) = (a.1.min(b.1), a.1.max(b.1));
                for y in (lo / band).floor() as i64..=(hi / band).floor() as i64 {
                    bands.entry(y).or_default().push(segments.len());
                }
                segments.push((a, b, r));
            }
        }
        BandIndex {
            band,
            segments,
            bands,
        }
    }

    /// The rings `p` is inside, in ascending order, by `ring_contains`'s
    /// even-odd rule: a segment that rule counts spans `p`'s height, so it is
    /// in `p`'s band.
    fn rings_around(&self, p: P) -> Vec<usize> {
        let mut crossed: Vec<usize> = self
            .bands
            .get(&((p.1 / self.band).floor() as i64))
            .into_iter()
            .flatten()
            .filter_map(|&k| {
                let (a, b, r) = self.segments[k];
                ((a.1 > p.1) != (b.1 > p.1) && a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) > p.0)
                    .then_some(r)
            })
            .collect();
        crossed.sort_unstable();
        crossed
            .chunk_by(|x, y| x == y)
            .filter(|run| run.len() % 2 == 1)
            .map(|run| run[0])
            .collect()
    }
}

/// Whether ring `i` is an outline: inside an even number of the others.
fn outline_roles(rings: &[Vec<P>]) -> Vec<bool> {
    let index = BandIndex::new(rings);
    (0..rings.len())
        .map(|i| {
            let around = index.rings_around(rings[i][0]);
            around.iter().filter(|&&j| j != i).count() % 2 == 0
        })
        .collect()
}

/// Whether `p` is on the board: inside an odd number of the outline's rings.
fn on_board(rings: &BandIndex, p: P) -> bool {
    rings.rings_around(p).len() % 2 == 1
}

/// How many rings cross themselves, and how many pairs of rings cross or
/// touch each other. KiCad builds no board outline from a ring that crosses
/// itself (`checkSelfIntersections`, `pcbnew/convert_shape_list_to_polygon.cpp`);
/// within one ring a touch at a segment's end is no crossing, as for KiCad
/// (`SEG::Intersect` with its ends ignored). Two different rings count as a
/// pair when they meet at all: across, at a vertex, or along part of a
/// side, within [`CONTACT_MM`] for straight pieces. KiCad subtracts such a
/// cut-out from the board (`addHolesToPolygon`), as a notch or by merging the
/// two areas, and its DRC reports the board's outline as invalid.
///
/// A piece of an arc or circle (its `sags` entry above 0) is a chord inside
/// the true curve by up to that sag, and KiCad's own polygon of the curve
/// may stray from it by up to `max_error` (the project's `rules.max_error`).
/// So such a piece meets another ring within its sag, the other's, and
/// `max_error`: KiCad 10.0.9's DRC calls a circle 1.5 µm clear of a slanted
/// side `invalid_outline` (2 µm clear passes), which counting the chords
/// alone missed. Rings 2 µm to `max_error` apart are refused although KiCad
/// may accept them; no outline KiCad refuses is planned. A ring without a
/// `sags` entry is straight.
///
/// The counts stop at [`MAX_CROSSINGS_COUNTED`] in all; `Err` carries the
/// comparisons made when they pass [`MAX_CROSSING_TESTS`].
fn ring_crossings(
    rings: &[Vec<P>],
    sags: &[Vec<f64>],
    max_error: f64,
) -> Result<(usize, usize), usize> {
    let mut segments: Vec<(P, P)> = Vec::new();
    // Each segment's ring, its index in the ring, and the ring's length.
    let mut owner: Vec<(usize, usize, usize)> = Vec::new();
    let mut sag: Vec<f64> = Vec::new();
    for (r, ring) in rings.iter().enumerate() {
        let n = ring.len();
        for i in 0..n {
            segments.push((ring[i], ring[(i + 1) % n]));
            owner.push((r, i, n));
            sag.push(sags.get(r).and_then(|s| s.get(i)).copied().unwrap_or(0.0));
        }
    }
    // Segments as far apart as the widest contact share a cell.
    let widest = sag.iter().copied().fold(0.0, f64::max);
    let reach = if widest > 0.0 {
        2.0 * widest + max_error
    } else {
        PATH_EPSILON_MM
    };
    let index = segment_index_padded(&segments, 0.5, reach);
    let mut selves: BTreeSet<usize> = BTreeSet::new();
    let mut pairs: BTreeSet<(usize, usize)> = BTreeSet::new();
    let inside = |t: f64| t > 1e-9 && t < 1.0 - 1e-9;
    let mut tests = 0usize;
    'cells: for list in index.values() {
        for (x, &j) in list.iter().enumerate() {
            for &k in &list[x + 1..] {
                tests += 1;
                if tests > MAX_CROSSING_TESTS {
                    return Err(tests);
                }
                let ((rj, ij, n), (rk, ik, _)) = (owner[j], owner[k]);
                let pair = (rj.min(rk), rj.max(rk));
                let known = if rj == rk {
                    // Neighbours in a ring share an end.
                    let apart = ij.abs_diff(ik);
                    apart <= 1 || apart == n - 1 || selves.contains(&rj)
                } else {
                    pairs.contains(&pair)
                };
                if known {
                    continue;
                }
                let ((a, b), (c, d)) = (segments[j], segments[k]);
                let meet = if rj == rk {
                    crossing(a, b, c, d).is_some_and(|(t, u)| inside(t) && inside(u))
                } else if sag[j] > 0.0 || sag[k] > 0.0 {
                    segment_gap(a, b, c, d) <= sag[j] + sag[k] + max_error
                } else {
                    segment_gap(a, b, c, d) < CONTACT_MM
                };
                if meet {
                    if rj == rk {
                        selves.insert(rj);
                    } else {
                        pairs.insert(pair);
                    }
                    if selves.len() + pairs.len() >= MAX_CROSSINGS_COUNTED {
                        break 'cells;
                    }
                }
            }
        }
    }
    Ok((selves.len(), pairs.len()))
}

/// The least distance between segments `a`–`b` and `c`–`d`: 0 when they
/// cross, else the least distance from an end of one to the other, which
/// also covers parallel segments that overlap.
fn segment_gap(a: P, b: P, c: P, d: P) -> f64 {
    if crossing(a, b, c, d).is_some() {
        return 0.0;
    }
    let to_segment = |p: P, a: P, b: P| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length2 = dx * dx + dy * dy;
        let t = if length2 == 0.0 {
            0.0
        } else {
            (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / length2).clamp(0.0, 1.0)
        };
        (p.0 - a.0 - t * dx).hypot(p.1 - a.1 - t * dy)
    };
    to_segment(a, c, d)
        .min(to_segment(b, c, d))
        .min(to_segment(c, a, b))
        .min(to_segment(d, a, b))
}

// ─── Inset ───────────────────────────────────────────────────────────────────

/// Where segments `a`–`b` and `c`–`d` cross, as the parameters along each, or
/// `None` when they do not meet or are parallel.
fn crossing(a: P, b: P, c: P, d: P) -> Option<(f64, f64)> {
    let r = (b.0 - a.0, b.1 - a.1);
    let s = (d.0 - c.0, d.1 - c.1);
    let den = r.0 * s.1 - r.1 * s.0;
    if den.abs() < 1e-18 {
        return None;
    }
    let q = (c.0 - a.0, c.1 - a.1);
    let t = (q.0 * s.1 - q.1 * s.0) / den;
    let u = (q.0 * r.1 - q.1 * r.0) / den;
    let tol = 1e-12;
    ((-tol..=1.0 + tol).contains(&t) && (-tol..=1.0 + tol).contains(&u))
        .then_some((t.clamp(0.0, 1.0), u.clamp(0.0, 1.0)))
}

/// Distance from `p` to the nearest segment of `ring`, using `index` (segment
/// indices bucketed by cell of `cell` mm) to look only near `p` within
/// `reach`; `reach` when nothing is that close.
fn near_ring_dist(
    ring: &[P],
    index: &HashMap<(i64, i64), Vec<usize>>,
    cell: f64,
    p: P,
    reach: f64,
) -> f64 {
    let n = ring.len();
    let lo = (
        ((p.0 - reach) / cell).floor() as i64,
        ((p.1 - reach) / cell).floor() as i64,
    );
    let hi = (
        ((p.0 + reach) / cell).floor() as i64,
        ((p.1 + reach) / cell).floor() as i64,
    );
    let mut best = reach;
    for cx in lo.0..=hi.0 {
        for cy in lo.1..=hi.1 {
            if let Some(list) = index.get(&(cx, cy)) {
                for &i in list {
                    best = best.min(point_segment_distance(p, ring[i], ring[(i + 1) % n]));
                }
            }
        }
    }
    best
}

/// Bucket each segment of the closed `points` by the cells of size `cell` it
/// passes through, column by column, so a long slanted segment takes as many
/// cells as its length, not its bounding box's area. Each range is grown by
/// [`PATH_EPSILON_MM`], so that rounding at a cell's edge never leaves out the
/// cell beside it.
fn segment_index(points: &[P], cell: f64) -> HashMap<(i64, i64), Vec<usize>> {
    let n = points.len();
    let segments: Vec<(P, P)> = (0..n).map(|i| (points[i], points[(i + 1) % n])).collect();
    segment_index_of(&segments, cell)
}

/// [`segment_index`] of separate segments, by their index in `segments`.
fn segment_index_of(segments: &[(P, P)], cell: f64) -> HashMap<(i64, i64), Vec<usize>> {
    segment_index_padded(segments, cell, PATH_EPSILON_MM)
}

/// [`segment_index_of`], each segment entered in every cell within `pad`.
fn segment_index_padded(
    segments: &[(P, P)],
    cell: f64,
    pad: f64,
) -> HashMap<(i64, i64), Vec<usize>> {
    let mut index: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, &(a, b)) in segments.iter().enumerate() {
        let (x_lo, x_hi) = (a.0.min(b.0), a.0.max(b.0));
        let y_at = |x: f64| {
            if b.0 == a.0 {
                a.1
            } else {
                a.1 + (x - a.0) * (b.1 - a.1) / (b.0 - a.0)
            }
        };
        for cx in ((x_lo - pad) / cell).floor() as i64..=((x_hi + pad) / cell).floor() as i64 {
            // The segment's y range within this column.
            let (ya, yb) = if b.0 == a.0 {
                (a.1, b.1)
            } else {
                let x0 = (cx as f64 * cell).clamp(x_lo, x_hi);
                let x1 = ((cx + 1) as f64 * cell).clamp(x_lo, x_hi);
                (y_at(x0), y_at(x1))
            };
            let (y_lo, y_hi) = (ya.min(yb) - pad, ya.max(yb) + pad);
            for cy in (y_lo / cell).floor() as i64..=(y_hi / cell).floor() as i64 {
                index.entry((cx, cy)).or_default().push(i);
            }
        }
    }
    index
}

/// The closed loops `d` inside `ring`: every point of them `d` from the ring
/// and inside it. Each loop runs the ring's way round after the ring is made
/// positive (clockwise on screen, KiCad's y pointing down). The count is of
/// the kept pieces' chains that do not close: they are left out, and the
/// answer says so. Splitting the raw offset where it crosses itself spends
/// `budget`, shared by the outlines of one request.
fn inset_path(
    ring: &[P],
    d: f64,
    budget: &mut InsetBudget,
) -> Result<(Vec<Vec<P>>, usize), InsetLimit> {
    let mut ring: Vec<P> = ring.to_vec();
    ring.dedup_by(|b, a| dist(*a, *b) < PATH_EPSILON_MM);
    while ring.len() > 1 && dist(ring[0], ring[ring.len() - 1]) < PATH_EPSILON_MM {
        ring.pop();
    }
    if ring.len() < 3 {
        return Ok((Vec::new(), 0));
    }
    if ring_signed_area(&ring) < 0.0 {
        ring.reverse();
    }
    let n = ring.len();
    let dir = |i: usize| {
        let (a, b) = (ring[i], ring[(i + 1) % n]);
        let l = dist(a, b);
        ((b.0 - a.0) / l, (b.1 - a.1) / l)
    };
    // The inside is left of each edge.
    let normal = |u: P| (-u.1, u.0);

    // The raw offset: each edge moved inward, whole; at a corner into the
    // board the two moved edges are joined straight (closer than `d` to the
    // corner, so cut away below) and the corner forms where they cross; a
    // corner into the outline is an arc of radius `d` round it, drawn outside
    // the arc so that no point of it is closer than `d`. Joining at the moved
    // edges' meeting point instead would miss the corner when an edge is
    // shorter than its moved neighbours reach, and puts the point of a sharp
    // corner far outside the ring.
    let mut raw: Vec<P> = Vec::new();
    for (j, &v) in ring.iter().enumerate() {
        let (ui, uj) = (dir((j + n - 1) % n), dir(j));
        let (ni, nj) = (normal(ui), normal(uj));
        let a = (v.0 + d * ni.0, v.1 + d * ni.1);
        let b = (v.0 + d * nj.0, v.1 + d * nj.1);
        let turn = ui.0 * uj.1 - ui.1 * uj.0;
        let along = ui.0 * uj.0 + ui.1 * uj.1;
        if turn > 1e-12 {
            raw.push(a);
            raw.push(b);
        } else if turn < -1e-12 || along < 0.0 {
            let start = ni.1.atan2(ni.0);
            let mut sweep = nj.1.atan2(nj.0) - start;
            // Into the outline the normal turns clockwise (negative).
            while sweep > 0.0 {
                sweep -= std::f64::consts::TAU;
            }
            while sweep <= -std::f64::consts::TAU {
                sweep += std::f64::consts::TAU;
            }
            let max_step = 2.0 * (1.0 - ARC_TOLERANCE_MM / d).clamp(-1.0, 1.0).acos();
            let steps =
                ((sweep.abs() / max_step.max(1e-3)).ceil() as usize).clamp(1, MAX_ARC_CHORDS);
            let half = sweep.abs() / steps as f64 / 2.0;
            // Chords tangent to the arc: their ends on radius d / cos(half).
            let r_out = d / half.cos();
            raw.push(a);
            for k in 0..steps {
                let t = start + sweep * (k as f64 + 0.5) / steps as f64;
                raw.push((v.0 + r_out * t.cos(), v.1 + r_out * t.sin()));
            }
            raw.push(b);
        } else {
            raw.push(a);
        }
    }
    raw.dedup_by(|b, a| dist(*a, *b) < PATH_EPSILON_MM);
    while raw.len() > 1 && dist(raw[0], raw[raw.len() - 1]) < PATH_EPSILON_MM {
        raw.pop();
    }
    let m = raw.len();
    if m < 3 {
        return Ok((Vec::new(), 0));
    }
    if m > MAX_PATH_PIECES {
        return Err(InsetLimit::Pieces(m));
    }

    // Split the raw offset where it crosses itself. Cells of a fixed size, so
    // that only pieces near each other are compared whatever the inset.
    let raw_index = segment_index(&raw, 0.5);
    let mut cuts: Vec<Vec<f64>> = vec![vec![0.0, 1.0]; m];
    for list in raw_index.values() {
        for (x, &i) in list.iter().enumerate() {
            for &k in &list[x + 1..] {
                budget.tests = budget.tests.checked_sub(1).ok_or(InsetLimit::Tests)?;
                let (i, k) = (i.min(k), i.max(k));
                if k == i || k == i + 1 || (i == 0 && k == m - 1) {
                    continue;
                }
                if let Some((t, u)) = crossing(raw[i], raw[(i + 1) % m], raw[k], raw[(k + 1) % m]) {
                    budget.cuts = budget.cuts.checked_sub(2).ok_or(InsetLimit::Cuts)?;
                    cuts[i].push(t);
                    cuts[k].push(u);
                }
            }
        }
    }

    // Keep the pieces that are inside the ring and `d` from it.
    let ring_cell = (d * 2.0).max(0.5);
    let ring_index = segment_index(&ring, ring_cell);
    let ring_bands = BandIndex::new(std::slice::from_ref(&ring));
    let mut pieces: Vec<(P, P)> = Vec::new();
    for i in 0..m {
        let (a, b) = (raw[i], raw[(i + 1) % m]);
        let mut ts = std::mem::take(&mut cuts[i]);
        ts.sort_by(f64::total_cmp);
        ts.dedup_by(|y, x| (*y - *x).abs() < 1e-12);
        for w in ts.windows(2) {
            let p = (a.0 + w[0] * (b.0 - a.0), a.1 + w[0] * (b.1 - a.1));
            let q = (a.0 + w[1] * (b.0 - a.0), a.1 + w[1] * (b.1 - a.1));
            if dist(p, q) < PATH_EPSILON_MM {
                continue;
            }
            let mid = ((p.0 + q.0) / 2.0, (p.1 + q.1) / 2.0);
            if !ring_bands.rings_around(mid).is_empty()
                && near_ring_dist(&ring, &ring_index, ring_cell, mid, d) >= d - PATH_EPSILON_MM
            {
                pieces.push((p, q));
            }
        }
    }

    Ok(chain_pieces(&pieces))
}

/// Pieces chained into closed loops, each from its end to a piece starting
/// there, and how many chains do not close.
fn chain_pieces(pieces: &[(P, P)]) -> (Vec<Vec<P>>, usize) {
    let starts: Vec<P> = pieces.iter().map(|(p, _)| *p).collect();
    let ends: Vec<P> = pieces.iter().map(|(_, q)| *q).collect();
    let all: Vec<P> = starts.iter().chain(ends.iter()).copied().collect();
    let (of, _) = cluster_points(&all, PATH_EPSILON_MM * 10.0);
    let count = pieces.len();
    let mut from: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, &node) in of[..count].iter().enumerate() {
        from.entry(node).or_default().push(i);
    }
    let mut used = vec![false; count];
    let mut loops = Vec::new();
    let mut open = 0usize;
    for first in 0..count {
        if used[first] {
            continue;
        }
        used[first] = true;
        let start_node = of[first];
        let mut points = vec![pieces[first].0];
        let mut node = of[count + first];
        while node != start_node
            && let Some(next) = from
                .get(&node)
                .and_then(|list| list.iter().copied().find(|&i| !used[i]))
        {
            used[next] = true;
            points.push(pieces[next].0);
            node = of[count + next];
        }
        if node != start_node {
            open += 1;
        } else if points.len() >= 3 && ring_signed_area(&points) > PATH_EPSILON_MM {
            loops.push(points);
        }
    }
    (loops, open)
}

/// The stretches between kept positions round a loop of `length`, each from
/// one kept position to the next; a position shifted past the loop's start
/// or end is taken round it first.
fn loop_stretches(kept: &[f64], length: f64) -> Vec<(f64, f64)> {
    let mut kept: Vec<f64> = kept.iter().map(|s| s.rem_euclid(length)).collect();
    kept.sort_by(f64::total_cmp);
    if kept.is_empty() {
        return vec![(0.0, length)];
    }
    kept.iter()
        .enumerate()
        .map(|(i, &s)| (s, kept.get(i + 1).copied().unwrap_or(kept[0] + length)))
        .collect()
}

// ─── Positions along a loop ──────────────────────────────────────────────────

/// A closed path, measured: `cum[i]` is the length from its first point to
/// point `i`.
struct LoopPath {
    points: Vec<P>,
    cum: Vec<f64>,
    length: f64,
}

impl LoopPath {
    /// The loop started at its point with the smallest y, then x, compared on
    /// the nanometre so that rounding noise does not pick the start.
    fn new(mut points: Vec<P>) -> Self {
        let first = (0..points.len())
            .min_by_key(|&i| (mm_to_nm(points[i].1), mm_to_nm(points[i].0)))
            .unwrap_or(0);
        points.rotate_left(first);
        let n = points.len();
        let mut cum = Vec::with_capacity(n);
        let mut length = 0.0;
        for i in 0..n {
            cum.push(length);
            length += dist(points[i], points[(i + 1) % n]);
        }
        LoopPath {
            points,
            cum,
            length,
        }
    }

    /// The point `s` along the path from its start, round the loop.
    fn at(&self, s: f64) -> P {
        let s = s.rem_euclid(self.length);
        let i = match self.cum.binary_search_by(|c| c.total_cmp(&s)) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let n = self.points.len();
        let (a, b) = (self.points[i], self.points[(i + 1) % n]);
        let l = dist(a, b);
        let t = if l > 0.0 { (s - self.cum[i]) / l } else { 0.0 };
        (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))
    }

    /// The length along the path to its point nearest `p`, and how far `p` is
    /// from that point.
    #[cfg(test)]
    fn project(&self, p: P) -> (f64, f64) {
        let mut best = (0.0, f64::INFINITY);
        for i in 0..self.points.len() {
            let (s, off) = self.project_segment(i, p);
            if off < best.1 {
                best = (s, off);
            }
        }
        best
    }

    /// [`LoopPath::project`] onto segment `i` alone.
    fn project_segment(&self, i: usize, p: P) -> (f64, f64) {
        let n = self.points.len();
        let (a, b) = (self.points[i], self.points[(i + 1) % n]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l2 = dx * dx + dy * dy;
        let t = if l2 > 0.0 {
            (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let off = dist(p, (a.0 + t * dx, a.1 + t * dy));
        (self.cum[i] + t * l2.sqrt(), off)
    }
}

/// The `plan_blocked` answer for a path [`inset_path`] did not find within
/// its limits.
fn inset_limit_refusal(limit: InsetLimit, inset: f64) -> CallToolResult {
    let budget = InsetBudget::default();
    let reason = match limit {
        InsetLimit::Pieces(pieces) => format!(
            "the path {inset} mm inside the outline takes {pieces} pieces before its loops are \
             found, more than the {MAX_PATH_PIECES} this tool takes (each corner into the \
             outline adds an arc)"
        ),
        InsetLimit::Tests => format!(
            "finding the paths {inset} mm inside the outlines takes more than {} comparisons \
             of their pieces",
            budget.tests
        ),
        InsetLimit::Cuts => format!(
            "the paths {inset} mm inside the outlines cross themselves more than {} times",
            budget.cuts / 2
        ),
    };
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "plan_edge_stitching".to_string(),
            reasons: vec![reason.clone()],
        },
        format!("No fence is planned: {reason}. A smaller inset_mm takes fewer."),
    )
}

/// The segments of every loop by grid cell, so that a via finds the loop
/// nearest it by looking only at the segments around it.
struct LoopSegments {
    cell: f64,
    owner: Vec<(usize, usize)>,
    index: HashMap<(i64, i64), Vec<usize>>,
}

impl LoopSegments {
    /// Cells at least `reach` wide, so that a query looks at 3 x 3 of them.
    fn new(paths: &[LoopPath], reach: f64) -> Self {
        let cell = reach.max(0.5);
        let mut segments = Vec::new();
        let mut owner = Vec::new();
        for (l, path) in paths.iter().enumerate() {
            let n = path.points.len();
            for i in 0..n {
                segments.push((path.points[i], path.points[(i + 1) % n]));
                owner.push((l, i));
            }
        }
        let index = segment_index_of(&segments, cell);
        LoopSegments { cell, owner, index }
    }

    /// As projecting `p` onto each loop and taking the nearest, with its
    /// length along that loop, when that loop is less than `reach` from `p`:
    /// a segment that close passes through a cell round `p`. Ties go to the
    /// lower loop, then the lower segment, as a scan of every segment would.
    fn nearest(&self, paths: &[LoopPath], p: P, reach: f64) -> Option<(usize, f64, f64)> {
        let span = |v: f64| {
            ((v - reach) / self.cell).floor() as i64..=((v + reach) / self.cell).floor() as i64
        };
        let mut candidates: Vec<usize> = span(p.0)
            .flat_map(|cx| span(p.1).map(move |cy| (cx, cy)))
            .filter_map(|cell| self.index.get(&cell))
            .flatten()
            .copied()
            .collect();
        candidates.sort_unstable();
        candidates.dedup();
        let mut best: Option<(usize, f64, f64)> = None;
        for k in candidates {
            let (l, i) = self.owner[k];
            let (s, off) = paths[l].project_segment(i, p);
            if off < reach && best.is_none_or(|(_, _, b)| off < b) {
                best = Some((l, s, off));
            }
        }
        best
    }
}

/// Vias by grid cell, so that those near a point are found without looking
/// at every via: each position would otherwise scan all the vias planned
/// before it.
struct ViaGrid {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<usize>>,
}

impl ViaGrid {
    fn new(cell: f64) -> Self {
        ViaGrid {
            cell,
            cells: HashMap::new(),
        }
    }

    fn key(&self, p: P) -> (i64, i64) {
        (
            (p.0 / self.cell).floor() as i64,
            (p.1 / self.cell).floor() as i64,
        )
    }

    fn insert(&mut self, i: usize, p: P) {
        let key = self.key(p);
        self.cells.entry(key).or_default().push(i);
    }

    /// The vias in the cells `area` touches, in ascending order: a superset
    /// of those inside it.
    fn in_area(&self, area: &BBox) -> Vec<usize> {
        let (x0, y0) = self.key((area.min_x, area.min_y));
        let (x1, y1) = self.key((area.max_x, area.max_y));
        let mut found: Vec<usize> = (x0..=x1)
            .flat_map(|x| (y0..=y1).map(move |y| (x, y)))
            .filter_map(|key| self.cells.get(&key))
            .flatten()
            .copied()
            .collect();
        found.sort_unstable();
        found
    }
}

/// `p` on the nanometre `apply_copper` writes it at.
fn on_nm_point(p: P) -> P {
    (on_nm(p.0), on_nm(p.1))
}

fn point_json(p: P) -> Value {
    json!({ "x": round3(p.0), "y": round3(p.1) })
}

/// What a site along the path is for the fence.
#[derive(Debug, Clone, Copy)]
enum Site {
    /// A via can go here.
    Clear,
    Blocked(SiteBlock),
}

/// What keeps a via out of a site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SiteBlock {
    Item(Blocker),
    /// The site is inside a cut-out, off the board.
    Cutout,
}

fn block_json(model: &Model, planner: &Planner<'_>, block: SiteBlock) -> Value {
    match block {
        SiteBlock::Cutout => json!({ "kind": "cutout" }),
        SiteBlock::Item(Blocker::Keepout(i)) => {
            let k = &model.keepouts[i];
            json!({ "kind": "rule_area", "layers": k.layers, "bbox": k.bbox.json() })
        }
        SiteBlock::Item(Blocker::Pad { pad, hole }) => {
            let pad = &model.pads[pad];
            json!({
                "kind": if hole { "hole" } else { "pad" },
                "pad": pad.label(),
                "net": pad.net,
            })
        }
        SiteBlock::Item(Blocker::Via(i)) => {
            let via = &model.vias[i];
            json!({ "kind": "via", "net": via.net, "position": point_json(via.at) })
        }
        SiteBlock::Item(Blocker::Planned(i)) => {
            json!({ "kind": "planned_via", "position": point_json(planner.planned[i].at) })
        }
        SiteBlock::Item(Blocker::Track(i)) => {
            let t = &model.tracks[i];
            json!({ "kind": "track", "net": t.net, "layer": t.layer })
        }
        SiteBlock::Item(Blocker::Edge(_)) => json!({ "kind": "board_edge" }),
        SiteBlock::Item(Blocker::Area(i)) => {
            let a = &model.areas[i];
            json!({ "kind": "copper_shape", "net": a.net, "layer": a.layer })
        }
    }
}

// ─── Arguments ───────────────────────────────────────────────────────────────

/// A length in millimetres the caller may leave out: above 0 (or at least 0
/// with `zero_ok`) and at most `max`.
fn optional_length(
    args: &Value,
    key: &str,
    max: f64,
    zero_ok: bool,
) -> Result<Option<f64>, CallToolResult> {
    match &args[key] {
        Value::Null => Ok(None),
        value => match value.as_f64() {
            Some(n) if (n > 0.0 || zero_ok && n == 0.0) && n <= max && n.is_finite() => Ok(Some(n)),
            _ => Err(invalid_arg(
                key,
                format!(
                    "must be a number of millimetres {} 0 and at most {max}",
                    if zero_ok {
                        "of at least"
                    } else {
                        "greater than"
                    }
                ),
            )),
        },
    }
}

struct EdgeArgs {
    net: String,
    spacing: f64,
    inset: Option<f64>,
    via_diameter: Option<f64>,
    via_drill: Option<f64>,
    max_shift: f64,
    max_gap: f64,
    skip_existing: bool,
}

fn edge_args(args: &Value) -> Result<EdgeArgs, CallToolResult> {
    let net = match &args["net"] {
        Value::Null => "GND".to_string(),
        Value::String(s) if !s.is_empty() => s.clone(),
        _ => return Err(invalid_arg("net", "must be a non-empty net name")),
    };
    let spacing = optional_length(args, "spacing_mm", MAX_SPACING_MM, false)?.ok_or_else(|| {
        invalid_arg(
            "spacing_mm",
            "is required: the target distance between vias along the path, in mm",
        )
    })?;
    let skip_existing = match &args["skip_existing"] {
        Value::Null => true,
        Value::Bool(b) => *b,
        _ => return Err(invalid_arg("skip_existing", "must be true or false")),
    };
    Ok(EdgeArgs {
        net,
        spacing,
        inset: optional_length(args, "inset_mm", MAX_INSET_MM, false)?,
        via_diameter: optional_size(args, "via_diameter_mm")?,
        via_drill: optional_size(args, "via_drill_mm")?,
        max_shift: optional_length(args, "max_shift_mm", MAX_SHIFT_MM, true)?
            .unwrap_or(DEFAULT_MAX_SHIFT_MM),
        max_gap: optional_length(args, "max_gap_mm", MAX_GAP_MM, false)?.unwrap_or(2.0 * spacing),
        skip_existing,
    })
}

// ─── Handler ─────────────────────────────────────────────────────────────────

async fn handle_plan_edge_stitching(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board_path = match canonical_board(args) {
        Ok(path) => path,
        Err(refusal) => return Ok(refusal),
    };
    let input = match edge_args(args) {
        Ok(input) => input,
        Err(refusal) => return Ok(refusal),
    };
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let rules = match Rules::load(&board_path)? {
        Ok(rules) => rules,
        Err(refusal) => return Ok(refusal),
    };
    let observed = board_source::read_board(ctx, &board_path, source, "board read", {
        let net = input.net.clone();
        move |client, document| live_model(client, document, &net)
    })
    .await?;
    let (model, board_from, evidence) = match observed {
        BoardRead::Live(model) => (model, board_source::FROM_IPC, board_source::live_evidence()),
        BoardRead::Saved(why) => {
            let content = match super::super::read_file_or_refusal(
                &board_path,
                "Board file",
                "Cannot read board",
            )? {
                Ok(content) => content,
                Err(refusal) => return Ok(refusal),
            };
            let parsed = {
                let net = input.net.clone();
                tokio::task::spawn_blocking(move || saved_model(&content, &net)).await?
            };
            match parsed {
                Ok(model) => (model, board_source::FROM_SAVED_BOARD, why.evidence()),
                Err(error) => {
                    return Ok(CallToolResult::error_kind(
                        ToolErrorKind::MalformedFile {
                            path: board_path.display().to_string(),
                            reason: error.to_string(),
                        },
                        format!(
                            "Could not read the saved board {}: {error}",
                            board_path.display()
                        ),
                    ));
                }
            }
        }
        BoardRead::Refused(refusal) => return Ok(refusal),
    };

    // The outline's extent and length bound the work and the grids below:
    // refuse a board KiCad could not hold, and more outline than they take.
    let out_of_range = |p: &P| p.0.abs().max(p.1.abs()) > KICAD_COORD_LIMIT_MM;
    if let Some(p) = model
        .edges
        .iter()
        .flat_map(|e| [e.a, e.b])
        .find(out_of_range)
    {
        let reason = format!(
            "the Edge.Cuts point ({}, {}) mm is outside KiCad's coordinate range \
             (±{KICAD_COORD_LIMIT_MM} mm)",
            p.0, p.1
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::MalformedFile {
                path: board_path.display().to_string(),
                reason: reason.clone(),
            },
            format!(
                "The board {} cannot be planned on: {reason}, so KiCad cannot load it.",
                board_path.display()
            ),
        ));
    }
    let edge_length: f64 = model.edges.iter().map(|e| dist(e.a, e.b)).sum();
    if edge_length > MAX_EDGE_LENGTH_MM {
        let reason = format!(
            "the Edge.Cuts pieces are {} mm long in all, more than the {MAX_EDGE_LENGTH_MM} mm \
             this tool plans along",
            round3(edge_length)
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "plan_edge_stitching".to_string(),
                reasons: vec![reason.clone()],
            },
            format!("No fence is planned: {reason}."),
        ));
    }
    if model.edges.len() > MAX_EDGE_PIECES {
        let reason = format!(
            "the Edge.Cuts outline has {} pieces (an arc counts as its chords), more than the \
             {MAX_EDGE_PIECES} this tool plans along",
            model.edges.len()
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "plan_edge_stitching".to_string(),
                reasons: vec![reason.clone()],
            },
            format!("No fence is planned: {reason}."),
        ));
    }

    let net = input.net.clone();
    if !model.nets.contains(&net) {
        let known: Vec<&str> = model.nets.iter().take(40).map(String::as_str).collect();
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "net".to_string(),
                reason: format!("the board has no net '{net}'"),
            },
            format!(
                "The board has no net '{net}' (net names are case-sensitive). Nets on the board \
                 include: {}.",
                known.join(", ")
            ),
        ));
    }

    let resolved = rules.resolve(Some(&net));
    let via_diameter_mm = input.via_diameter.unwrap_or(resolved.via_diameter);
    let via_drill_mm = input.via_drill.unwrap_or(resolved.via_drill);
    if let Some((field, sizes)) = via_size_fault(&rules, via_diameter_mm, via_drill_mm) {
        if input.via_drill.is_none() && input.via_diameter.is_none() {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "plan_edge_stitching".to_string(),
                    reasons: vec![format!("net class '{}': {sizes}", resolved.class)],
                },
                format!(
                    "Net '{net}' takes its via size from net class '{}', and {sizes}. Fix the \
                     class or the board minimums in Board Setup, or pass via_diameter_mm and \
                     via_drill_mm.",
                    resolved.class
                ),
            ));
        }
        let field = match (
            field,
            input.via_diameter.is_some(),
            input.via_drill.is_some(),
        ) {
            ("via_drill_mm", _, true) | ("via_diameter_mm", false, true) => "via_drill_mm",
            _ if input.via_diameter.is_some() => "via_diameter_mm",
            _ => "via_drill_mm",
        };
        return Ok(invalid_arg(field, &sizes));
    }
    // A drill under half a nanometre rounds to none, which apply_copper
    // refuses. The checks above compare the rounded sizes and pass it when
    // the board's minimum through hole is 0.
    if mm_to_nm(via_drill_mm) <= 0 {
        let reason = format!("the via drill ({via_drill_mm} mm) rounds to 0 nm");
        if input.via_drill.is_none() {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "plan_edge_stitching".to_string(),
                    reasons: vec![format!("net class '{}': {reason}", resolved.class)],
                },
                format!(
                    "Net '{net}' takes its via drill from net class '{}', and {reason}. Fix the \
                     class in Board Setup, or pass via_drill_mm.",
                    resolved.class
                ),
            ));
        }
        return Ok(invalid_arg("via_drill_mm", &reason));
    }

    // Planned vias of the net keep the copper clearance and hole to hole
    // apart (plan_zone_stitching's site check, `via_site_blocker`), so
    // positions closer than that could not all take a via.
    let least_spacing = (on_nm(via_diameter_mm) + resolved.clearance.max(rules.min_clearance))
        .max(on_nm(via_drill_mm) + rules.hole_to_hole);
    if mm_to_nm(input.spacing) < mm_to_nm(least_spacing) {
        return Ok(invalid_arg(
            "spacing_mm",
            format!(
                "{} mm is less than the least distance planned vias keep apart, {} mm (the via \
                 diameter plus the clearance, or the drill plus hole to hole)",
                input.spacing,
                round3(least_spacing)
            ),
        ));
    }

    // The via's copper keeps the copper to edge clearance from the edge.
    // Arcs are chords within ARC_TOLERANCE_MM of the true edge, and the edge
    // check counts that error against the via, so the path keeps it too;
    // compared on the nanometre. The default rounds up to 0.01 mm.
    let via_r = on_nm(via_diameter_mm) / 2.0;
    let min_inset = rules.copper_edge_clearance + via_r + ARC_TOLERANCE_MM;
    if min_inset > MAX_INSET_MM {
        let reason = format!(
            "the board's copper to edge clearance ({} mm) puts the path more than \
             {MAX_INSET_MM} mm inside the outline (KiCad's Board Setup takes at most 25 mm)",
            rules.copper_edge_clearance
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "plan_edge_stitching".to_string(),
                reasons: vec![reason.clone()],
            },
            format!("No fence is planned: {reason}."),
        ));
    }
    let inset = match input.inset {
        // Unrounded: an inset that rounds up to the least one is still
        // smaller, and the path's nanometre of slack would not cover it.
        Some(inset) if inset < min_inset - INSET_TOLERANCE_MM => {
            return Ok(invalid_arg(
                "inset_mm",
                format!(
                    "{inset} mm puts the via's copper closer to the edge than the board's copper \
                     to edge clearance ({} mm) allows: use at least {} mm (the clearance, the \
                     via radius {} mm and {ARC_TOLERANCE_MM} mm for arcs drawn as chords)",
                    rules.copper_edge_clearance,
                    round3(min_inset),
                    round3(via_r)
                ),
            ));
        }
        Some(inset) => inset,
        None => (min_inset * 100.0 - 1e-9).ceil() / 100.0,
    };

    let planned = tokio::task::spawn_blocking(move || {
        plan_fence(
            &model,
            &rules,
            &resolved,
            Fence {
                net: &net,
                spacing: input.spacing,
                inset,
                inset_from_argument: input.inset.is_some(),
                via_diameter_mm,
                via_drill_mm,
                size_from_argument: input.via_diameter.is_some() || input.via_drill.is_some(),
                max_shift: input.max_shift,
                max_gap: input.max_gap,
                skip_existing: input.skip_existing,
            },
            &board_path,
            board_from,
            evidence,
        )
    })
    .await?;
    Ok(match planned {
        Ok(body) => CallToolResult::json(&body),
        Err(refusal) => refusal,
    })
}

struct Fence<'a> {
    net: &'a str,
    spacing: f64,
    inset: f64,
    inset_from_argument: bool,
    via_diameter_mm: f64,
    via_drill_mm: f64,
    size_from_argument: bool,
    max_shift: f64,
    max_gap: f64,
    skip_existing: bool,
}

/// The fence for `model`'s outline, as the tool's answer, or the refusal of a
/// spacing that gives more positions than [`MAX_POSITIONS`].
fn plan_fence(
    model: &Model,
    rules: &Rules,
    resolved: &Resolved,
    fence: Fence<'_>,
    board_path: &Path,
    board_from: &'static str,
    evidence: Value,
) -> Result<Value, CallToolResult> {
    let net = fence.net;
    let (rings, sags, open_chains) = chain_rings(&model.edges);
    let (self_crossing, crossing_pairs) =
        ring_crossings(&rings, &sags, rules.max_error).map_err(|tests| {
            let reason = format!(
                "checking the Edge.Cuts outline for crossings takes more than \
             {MAX_CROSSING_TESTS} segment comparisons (stopped at {tests}): its pieces lie \
             too densely"
            );
            CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: "plan_edge_stitching".to_string(),
                    reasons: vec![reason.clone()],
                },
                format!("No fence is planned: {reason}."),
            )
        })?;
    // Edge.Cuts pieces the model cannot read (a Bézier curve), which KiCad
    // chains into the outline.
    let unreadable = model.skipped.get("board edge").copied().unwrap_or(0);
    let outline_sound =
        open_chains == 0 && self_crossing == 0 && crossing_pairs == 0 && unreadable == 0;
    let roles = outline_roles(&rings);
    let bands = BandIndex::new(&rings);
    let outline_count = roles.iter().filter(|o| **o).count();
    let mut planner = Planner::new(
        model,
        net,
        rules,
        resolved,
        (fence.via_diameter_mm, fence.via_drill_mm),
        Vec::new(),
    );
    // Through vias of the net: what can stand in for a fence via.
    let through: Vec<usize> = (0..model.vias.len())
        .filter(|&i| {
            let via = &model.vias[i];
            via.net.as_deref() == Some(net) && via.layers.len() == model.copper.len()
        })
        .collect();
    // Cells as wide as half the spacing and as the reach of a via's copper,
    // so that a search looks at a few cells round a point.
    let cell = (fence.spacing / 2.0)
        .max(planner.reach(BBox::of([(0.0, 0.0)]).expect("point")).max_x + planner.via_r);
    let (mut through_grid, mut planned_grid) = (ViaGrid::new(cell), ViaGrid::new(cell));
    for &v in &through {
        through_grid.insert(v, model.vias[v].at);
    }

    let mut loops_json = Vec::new();
    let mut plan_vias = Vec::new();
    let (mut existing, mut shifted, mut dropped, mut gaps) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut loop_index = 0usize;
    let mut open_paths = 0usize;
    // KiCad builds no board outline when any chain stays open
    // (`doConvertOutlineToPolygon` returns false on an open contour,
    // `pcbnew/convert_shape_list_to_polygon.cpp`) or a ring crosses itself
    // (`checkSelfIntersections`), so neither is a fence planned: a closed
    // cut-out would otherwise be fenced as an outline. Nor is one on an
    // outline KiCad builds but this tool cannot model: with pieces it cannot
    // read, or with a cut-out across or touching the outline, which KiCad
    // subtracts from the board (`addHolesToPolygon`).
    let mut paths: Vec<LoopPath> = Vec::new();
    let mut budget = InsetBudget::default();
    for (ring, _) in rings
        .iter()
        .zip(&roles)
        .filter(|(_, outline)| **outline && outline_sound)
    {
        let (loops, open) = match inset_path(ring, fence.inset + NM_SLACK_MM, &mut budget) {
            Ok(found) => found,
            Err(limit) => return Err(inset_limit_refusal(limit, fence.inset)),
        };
        open_paths += open;
        paths.extend(loops.into_iter().map(LoopPath::new));
    }
    // Each loop's position count and step.
    let steps: Vec<(usize, f64)> = paths
        .iter()
        .map(|path| {
            let count = ((path.length / fence.spacing).round() as usize).max(1);
            (count, path.length / count as f64)
        })
        .collect();
    let positions: usize = steps.iter().map(|&(count, _)| count).sum();
    if positions > MAX_POSITIONS {
        let length: f64 = paths.iter().map(|path| path.length).sum();
        return Err(invalid_arg(
            "spacing_mm",
            format!(
                "{} mm gives {positions} positions on {} loop(s) {} mm long in all, and this \
                 tool plans at most {MAX_POSITIONS}: use a spacing of about {} mm or more",
                fence.spacing,
                paths.len(),
                round3(length),
                (length / MAX_POSITIONS as f64 * 1000.0).ceil() / 1000.0
            ),
        ));
    }
    // With skip_existing, each through via of the net within half the spacing
    // of a loop stands in for the position nearest to where it projects onto
    // the loop nearest it (with its length along that loop). A planned via is
    // never shifted half a step or more, so it projects back onto its own
    // position: planning again on the board with the plan applied finds every
    // planned position covered and adds nothing.
    let mut assigned: Vec<Vec<Vec<(usize, f64)>>> = steps
        .iter()
        .map(|&(count, _)| vec![Vec::new(); count])
        .collect();
    if fence.skip_existing {
        // Only the loop segments round each via are looked at.
        let reach = fence.spacing / 2.0;
        let segments = LoopSegments::new(&paths, reach);
        for &v in &through {
            if let Some((l, s, _)) = segments.nearest(&paths, model.vias[v].at, reach) {
                let (count, step) = steps[l];
                assigned[l][((s / step).round() as usize) % count].push((v, s));
            }
        }
    }
    for (path, (&(count, step), assigned)) in paths.iter().zip(steps.iter().zip(&assigned)) {
        // How many search steps a blocked position may move each way: up to
        // max_shift_mm, and less than half a step.
        let tries = ((fence.max_shift.min(step / 2.0 - SHIFT_MARGIN_MM)) / SHIFT_STEP_MM + 1e-9)
            .floor()
            .max(0.0) as usize;
        // Lengths along the loop of the kept vias, for the gaps.
        let mut kept: Vec<f64> = Vec::new();
        for (k, covering) in assigned.iter().enumerate() {
            let s0 = k as f64 * step;
            let p0 = on_nm_point(path.at(s0));
            if let Some(&(v, _)) = covering.iter().min_by(|a, b| {
                dist(model.vias[a.0].at, p0).total_cmp(&dist(model.vias[b.0].at, p0))
            }) {
                existing.push(json!({
                    "loop": loop_index,
                    "index": k,
                    "position": point_json(p0),
                    "via": point_json(model.vias[v].at),
                }));
                kept.extend(covering.iter().map(|&(_, s)| s));
                continue;
            }
            // The items that can matter to a site within the shift limit,
            // the planned vias among them through the grid.
            let area = BBox::of([p0])
                .expect("point")
                .inflate(tries as f64 * SHIFT_STEP_MM + PATH_EPSILON_MM);
            let mut near = planner.near(area);
            let reach = planner.reach(area);
            near.planned = Some(
                planned_grid
                    .in_area(&reach.inflate(planner.via_r))
                    .into_iter()
                    .filter(|&i| {
                        let via = &planner.planned[i];
                        BBox::of([via.at])
                            .expect("point")
                            .inflate(via.r_max())
                            .overlaps(&reach)
                    })
                    .collect(),
            );
            // A site keeps half the spacing from the planned vias and, with
            // skip_existing, from the through vias of the net, and must be
            // on the board and clear.
            let site = |planner: &Planner<'_>, p: P| -> Site {
                let half = BBox::of([p]).expect("point").inflate(fence.spacing / 2.0);
                if fence.skip_existing
                    && let Some(v) = through_grid
                        .in_area(&half)
                        .into_iter()
                        .find(|&v| dist(model.vias[v].at, p) < fence.spacing / 2.0)
                {
                    return Site::Blocked(SiteBlock::Item(Blocker::Via(v)));
                }
                if let Some(i) = planned_grid
                    .in_area(&half)
                    .into_iter()
                    .find(|&i| dist(planner.planned[i].at, p) < fence.spacing / 2.0)
                {
                    return Site::Blocked(SiteBlock::Item(Blocker::Planned(i)));
                }
                if !on_board(&bands, p) {
                    return Site::Blocked(SiteBlock::Cutout);
                }
                match planner.via_site_blocker(p, &near) {
                    Some(block) => Site::Blocked(SiteBlock::Item(block)),
                    None => Site::Clear,
                }
            };
            let first = match site(&planner, p0) {
                Site::Clear => None,
                Site::Blocked(block) => Some(block),
            };
            let chosen = match first {
                None => Some((s0, p0, 0.0)),
                Some(_) => (1..=tries)
                    .flat_map(|j| [1.0, -1.0].map(|sign| sign * j as f64 * SHIFT_STEP_MM))
                    .map(|by| (s0 + by, on_nm_point(path.at(s0 + by)), by))
                    .find(|&(_, p, _)| matches!(site(&planner, p), Site::Clear)),
            };
            match chosen {
                Some((s, p, by)) => {
                    if let Some(block) = first {
                        shifted.push(json!({
                            "loop": loop_index,
                            "index": k,
                            "from": point_json(p0),
                            "to": point_json(p),
                            "shift_mm": round3(by),
                            "blocked_by": block_json(model, &planner, block),
                        }));
                    }
                    planned_grid.insert(planner.planned.len(), p);
                    planner.planned.push(Via::uniform(
                        p,
                        planner.via_r,
                        planner.drill_r,
                        model.copper.clone(),
                        Some(net.to_string()),
                    ));
                    plan_vias.push(json!({
                        "position": { "x": p.0, "y": p.1 },
                        "size": fence.via_diameter_mm,
                        "drill": fence.via_drill_mm,
                        "net": net,
                    }));
                    kept.push(s);
                }
                None => dropped.push(json!({
                    "loop": loop_index,
                    "index": k,
                    "position": point_json(p0),
                    "blocked_by": block_json(
                        model,
                        &planner,
                        first.expect("only a blocked site searches")
                    ),
                })),
            }
        }
        let stretches = loop_stretches(&kept, path.length);
        for (a, b) in stretches {
            if b - a > fence.max_gap {
                gaps.push(json!({
                    "loop": loop_index,
                    "from": point_json(path.at(a)),
                    "to": point_json(path.at(b)),
                    "length_mm": round3(b - a),
                }));
            }
        }
        loops_json.push(json!({
            "index": loop_index,
            "length_mm": round3(path.length),
            "position_count": count,
            "step_mm": round3(step),
            "shift_limit_mm": round3(tries as f64 * SHIFT_STEP_MM),
            "start": point_json(path.points[0]),
        }));
        loop_index += 1;
    }

    let status = if unreadable > 0 {
        "unsupported_outline"
    } else if outline_count == 0 || open_chains > 0 || self_crossing > 0 {
        "no_outline"
    } else if crossing_pairs > 0 {
        "unsupported_outline"
    } else if loops_json.is_empty() {
        "no_path"
    } else if !plan_vias.is_empty() {
        "planned"
    } else if !existing.is_empty() {
        "already_stitched"
    } else {
        "nothing_placed"
    };
    let note = match status {
        "unsupported_outline" if unreadable > 0 => format!(
            "{unreadable} Edge.Cuts piece(s) cannot be read here (a Bézier curve, see \
             'skipped_items'). KiCad joins them into the board outline, so the outline is not \
             known and no fence is planned. Draw those pieces as lines and arcs, or place the \
             fence by hand."
        ),
        "unsupported_outline" => format!(
            "{crossing_pairs} pair(s) of Edge.Cuts rings cross or touch each other. KiCad cuts such a \
             cut-out out of the board's edge, which this tool does not model, so no fence is \
             planned. Draw the cut-out inside the outline or as part of it \
             (replace_board_outline), or place the fence by hand."
        ),
        "no_outline" if self_crossing > 0 && open_chains == 0 => format!(
            "{self_crossing} Edge.Cuts ring(s) cross themselves, and KiCad builds no board \
             outline from one, so no fence is planned. Redraw the outline so that it does not \
             cross itself (replace_board_outline) and plan again."
        ),
        "no_outline" if open_chains > 0 => format!(
            "{open_chains} chain(s) of Edge.Cuts pieces do not close, and KiCad builds no board \
             outline from an open one, so no fence is planned. Close the outline \
             (replace_board_outline) and plan again."
        ),
        "no_outline" => "No closed board outline: there are no Edge.Cuts pieces that join \
             into a closed ring. Draw the outline (replace_board_outline) and plan again."
            .to_string(),
        "no_path" if open_paths > 0 => format!(
            "The path {} mm inside the outline does not close into a loop (coverage \
             'open_path'), so no position is planned on it.",
            fence.inset
        ),
        "no_path" => format!(
            "The board is too small for a path {} mm inside its outline.",
            fence.inset
        ),
        "planned" => format!(
            "{} via(s) of net '{net}' proposed along {} loop(s). This is a proposal: dry-run plan \
             with apply_copper, apply it with dry_run false and that dry run's plan_revision as \
             expected_plan_revision, then refill_zones, and run_drc with sync_live_board true \
             (it saves the live board, so DRC checks the applied plan).",
            plan_vias.len(),
            loops_json.len()
        ),
        "already_stitched" if dropped.is_empty() => format!(
            "Existing vias of net '{net}' already cover every position; there is nothing to add."
        ),
        "already_stitched" => format!(
            "Existing vias of net '{net}' cover every position that has a clear site; the other \
             {} have none (see 'dropped'). There is nothing to add.",
            dropped.len()
        ),
        _ => "No position has a clear site (see 'dropped'); the plan is empty: there is \
              nothing to apply."
            .to_string(),
    };

    let mut not_checked = vec![
        "other nets' zone fills (refill_zones pours them again around new copper)".to_string(),
        "custom rules in the .kicad_dru".to_string(),
    ];
    for (what, count) in &model.approximated {
        not_checked.push(format!("{count} {what}"));
    }
    if model.copper_text > 0 {
        not_checked.push(format!(
            "{} copper text item(s) (text, text boxes, dimensions and visible fields on \
             copper layers): their extent is KiCad's font layout, so run_drc checks them",
            model.copper_text
        ));
    }
    let mut coverage_gaps = Vec::new();
    if open_chains > 0 {
        coverage_gaps.push("open_outline");
    }
    if self_crossing > 0 || crossing_pairs > 0 {
        coverage_gaps.push("crossing_outline");
    }
    if open_paths > 0 {
        coverage_gaps.push("open_path");
    }
    if !model.skipped.is_empty() {
        coverage_gaps.push("skipped_items");
    }
    if !model.approximated.is_empty() {
        coverage_gaps.push("approximated_pads");
    }
    if model.copper_text > 0 && !plan_vias.is_empty() {
        coverage_gaps.push("copper_text");
    }

    let rules_json = json!({
        "source": rules.source,
        "project_file": rules.project.display().to_string(),
        "net_class": resolved.class,
        "clearance_mm": resolved.clearance.max(rules.min_clearance),
        "via_diameter_mm": fence.via_diameter_mm,
        "via_drill_mm": fence.via_drill_mm,
        "via_size_source": if fence.size_from_argument { "argument" } else { "net_class" },
        "hole_clearance_mm": rules.hole_clearance,
        "hole_to_hole_mm": rules.hole_to_hole,
        "min_clearance_mm": rules.min_clearance,
        "copper_edge_clearance_mm": rules.copper_edge_clearance,
    });
    let mut body = json!({
        "board": board_path.display().to_string(),
        "net": net,
        "status": status,
        "note": note,
        "spacing_mm": fence.spacing,
        "inset_mm": fence.inset,
        "inset_source": if fence.inset_from_argument { "argument" } else { "copper_edge_clearance" },
        "max_shift_mm": fence.max_shift,
        "max_gap_mm": fence.max_gap,
        "outline": {
            "outline_count": outline_count,
            "cutout_count": rings.len() - outline_count,
            "open_chain_count": open_chains,
            "self_crossing_count": self_crossing,
            "crossing_pair_count": crossing_pairs,
            "unreadable_piece_count": unreadable,
        },
        "loops": loops_json,
        "planned_count": plan_vias.len(),
        "existing_count": existing.len(),
        "shifted_count": shifted.len(),
        "dropped_count": dropped.len(),
        "gap_count": gaps.len(),
        "plan": { "vias": plan_vias },
        "existing": existing,
        "shifted": shifted,
        "dropped": dropped,
        "gaps": gaps,
        "rules": rules_json,
        "coverage": {
            "status": if coverage_gaps.is_empty() { "complete" } else { "partial" },
            "gaps": coverage_gaps,
        },
        "not_checked": not_checked,
        "skipped_items": model.skipped,
        "approximated_pads": model.approximated,
    });
    board_source::provenance(
        &mut body,
        json!({
            "board": board_from,
            "rules": rules.source,
            "plan": board_source::FROM_DERIVED,
        }),
        evidence,
    );
    Ok(body)
}

#[cfg(test)]
#[path = "pcb_edge_stitching_tests.rs"]
mod tests;
