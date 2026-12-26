//! Compare two snapshots of one saved sheet, independent of the editor.

use super::sch_analysis::{
    ORPHAN_TOLERANCE, OVERLAP_TOLERANCE, orphan_findings, overlap_findings, pin_text_findings,
};
use super::sch_block_move::{NetComparison, snapshot_net_changes};
use super::sch_connectivity::{COINCIDENT_TOLERANCE, ConnectivityIndex, drawn_net_graph_for};
use super::sch_pin_contacts::default_contact_counts;
use super::sch_project_text::saved_label_ratios;
use super::{ToolContext, get_path, invalid_arg, opt_str_list, resolved_placed_pins_by_reference};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use copperpour_sexp::geometry::points_coincident;
use copperpour_sexp::schematic::{
    LabelKind, Wire, extract_all_net_labels, extract_buses, extract_labels, extract_wires,
    find_lib_symbol, symbol_instance,
};
use copperpour_sexp::{SexpNode, parse_sexp, text_bounds::LabelRatios};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

#[path = "sch_layout_library.rs"]
mod library;
#[path = "sch_layout_properties.rs"]
mod properties;
#[path = "sch_layout_wire_hazards.rs"]
mod wire_hazards;
pub(super) use wire_hazards::WireCrossings;
use wire_hazards::{CLEARANCE, CROSSINGS, WireHazards};

#[cfg(test)]
#[path = "sch_layout_score_tests.rs"]
mod tests;

const TIERS: [&[&str]; 4] = [
    &[
        "component_overlap",
        "label_overlap",
        "wire_overlap",
        "dangling_wire_end",
        "floating_label",
        "unconnected_pin",
    ],
    &[
        "text_overlap_text",
        "text_overlap_body",
        "wire_field_overlap",
        "wire_pin_text_overlap",
        "pin_contact",
        "short_pin_wire",
        CROSSINGS,
        CLEARANCE,
    ],
    &[
        "diagonal_wires",
        "collinear_overlaps",
        "wire_bends",
        "split_runs",
        "redundant_power_symbols",
    ],
    &["wire_length_mm"],
];

const LENGTH: &str = "wire_length_mm";

// Store length in micrometres so comparison and the displayed delta agree.
type Terms = BTreeMap<&'static str, Option<i64>>;

fn terms() -> impl Iterator<Item = &'static str> {
    TIERS.into_iter().flatten().copied()
}

fn term_json(key: &str, number: Option<i64>) -> Value {
    match number {
        Some(n) if key == LENGTH => json!(n as f64 / 1000.0),
        _ => json!(number),
    }
}

pub(super) struct Score {
    terms: Terms,
    wire_hazards: WireHazards,
    bounds_unresolved: Vec<String>,
    pin_text_unresolved: Vec<Value>,
    wire_segments: usize,
    power_symbols: Option<usize>,
}

impl Score {
    pub(super) fn added_wire_hazard(&self, baseline: &Self) -> Option<&'static str> {
        self.wire_hazards.added_since(&baseline.wire_hazards)
    }

    pub(super) fn json(&self) -> Value {
        let mut result = json!({
            "bounds_unresolved": self.bounds_unresolved,
            "pin_text_unresolved": self.pin_text_unresolved,
            "wire_segments": self.wire_segments,
            "power_symbols": self.power_symbols,
        });
        for (&key, &number) in &self.terms {
            result[key] = term_json(key, number);
        }
        result
    }
}

fn increment(score: &mut Terms, key: &str) {
    if let Some(Some(count)) = score.get_mut(key) {
        *count += 1;
    }
}

pub(super) fn measure(tree: &SexpNode, ratios: LabelRatios) -> Score {
    measure_with_stub_exclusions(tree, &BTreeSet::new(), ratios)
}

fn measure_with_stub_exclusions(
    tree: &SexpNode,
    required_stubs: &BTreeSet<String>,
    ratios: LabelRatios,
) -> Score {
    let wires = extract_wires(tree);
    let buses = extract_buses(tree);
    let labels = extract_all_net_labels(tree);
    let index = ConnectivityIndex::build(tree, &wires, &buses, &labels, ORPHAN_TOLERANCE);
    let pins = resolved_placed_pins_by_reference(tree);
    let (mut overlaps, _, bounds_unresolved) =
        overlap_findings(tree, &wires, OVERLAP_TOLERANCE, ratios);
    let pin_text = pin_text_findings(tree, &wires, ratios);
    overlaps.extend(pin_text.findings);

    let mut score: Terms = terms().map(|key| (key, Some(0))).collect();
    let wire_hazards = WireHazards::measure(tree, &wires);
    for (key, count) in wire_hazards.counts() {
        score.insert(key, Some(count));
    }
    let contact_counts = default_contact_counts(tree, &wires);
    score.insert(
        "pin_contact",
        contact_counts.map(|(contacts, _)| contacts as i64),
    );
    score.insert(
        "short_pin_wire",
        contact_counts.map(|(_, short)| short as i64),
    );
    if !bounds_unresolved.is_empty() {
        for key in [
            "component_overlap",
            "wire_overlap",
            "text_overlap_body",
            CLEARANCE,
        ] {
            score.insert(key, None);
        }
    }
    // Pin text that could not be measured leaves only its own term unknown:
    // the body terms rest on the symbol drawings, which it does not change.
    if !pin_text.unresolved.is_empty() {
        score.insert("wire_pin_text_overlap", None);
    }
    if pins.is_none() {
        for key in [
            "dangling_wire_end",
            "floating_label",
            "unconnected_pin",
            "wire_bends",
            "split_runs",
            "redundant_power_symbols",
        ] {
            score.insert(key, None);
        }
    }
    for finding in overlaps.iter().chain(&orphan_findings(&index)) {
        if let Some(kind) = finding["type"].as_str() {
            let key = match kind {
                "text_overlap" if finding["b"]["kind"] == "symbol_body" => "text_overlap_body",
                "text_overlap" => "text_overlap_text",
                other => other,
            };
            increment(&mut score, key);
        }
    }

    let length: f64 = wires
        .iter()
        .filter(|wire| {
            !wire
                .uuid
                .as_ref()
                .is_some_and(|uuid| required_stubs.contains(uuid))
        })
        .map(|wire| wire.length())
        .sum();
    score.insert(LENGTH, Some((length * 1000.0).round() as i64));
    for (i, a) in wires.iter().enumerate() {
        if (a.x2 - a.x1).abs() > 1e-6 && (a.y2 - a.y1).abs() > 1e-6 {
            increment(&mut score, "diagonal_wires");
        }
        for b in &wires[i + 1..] {
            if collinear_overlap(a, b) {
                increment(&mut score, "collinear_overlaps");
            }
        }
    }
    if pins.is_some() {
        let junction_index =
            ConnectivityIndex::build(tree, &wires, &buses, &labels, COINCIDENT_TOLERANCE);
        count_wire_joints(&mut score, &wires, &junction_index);
        score.insert(
            "redundant_power_symbols",
            Some(redundant_power_symbols(
                tree,
                &wires,
                &labels,
                &junction_index,
            )),
        );
    }

    let lib_symbols = tree
        .find("lib_symbols")
        .map(|node| node.find_all("symbol"))
        .unwrap_or_default();
    let power_symbols = pins.map(|instances| {
        instances
            .iter()
            .filter(|(inst, _)| {
                find_lib_symbol(&lib_symbols, inst).is_some_and(|lib| lib.find("power").is_some())
            })
            .count()
    });
    Score {
        terms: score,
        wire_hazards,
        bounds_unresolved,
        pin_text_unresolved: pin_text.unresolved,
        wire_segments: wires.len(),
        power_symbols,
    }
}

fn ends(wire: &Wire) -> [((f64, f64), (f64, f64)); 2] {
    let [a, b] = wire.ends();
    [(a, b), (b, a)]
}

pub(crate) fn collinear_overlap(a: &Wire, b: &Wire) -> bool {
    let a_len = a.length();
    let b_len = b.length();
    // Both axes must agree: a result must not depend on record order.
    a_len > 1e-4 && b_len > 1e-4 && projects_over(a, b, a_len) && projects_over(b, a, b_len)
}

fn projects_over(a: &Wire, b: &Wire, length: f64) -> bool {
    let (dx, dy) = (a.x2 - a.x1, a.y2 - a.y1);
    let tol = 1e-4;
    let (ux, uy) = (dx / length, dy / length);
    let project = |x: f64, y: f64| {
        let (x, y) = (x - a.x1, y - a.y1);
        ((x * uy - y * ux).abs() <= tol).then_some(x * ux + y * uy)
    };
    let (Some(t1), Some(t2)) = (project(b.x1, b.y1), project(b.x2, b.y2)) else {
        return false;
    };
    t1.max(t2).min(length) - t1.min(t2).max(0.0) > tol
}

fn count_wire_joints(score: &mut Terms, wires: &[Wire], index: &ConnectivityIndex<'_>) {
    for (i, wire) in wires.iter().enumerate() {
        for ((x, y), (ax, ay)) in ends(wire) {
            if index.wire_ends_at(x, y) != 2
                || index.has_pin(x, y)
                || index.has_sheet_pin(x, y)
                || index.has_label(x, y)
                || index.has_junction(x, y)
                || index.has_no_connect(x, y)
                || index.on_bus(x, y)
                || index.has_bus_entry_wire_end(x, y)
                || index.on_wire_interior(x, y)
            {
                continue;
            }
            let other = wires[i + 1..]
                .iter()
                .flat_map(ends)
                .find(|&((bx, by), _)| points_coincident(x, y, bx, by, COINCIDENT_TOLERANCE));
            if let Some(((x2, y2), (bx, by))) = other {
                let (dx, dy) = (ax - x, ay - y);
                let (ex, ey) = (bx - x2, by - y2);
                let scale = dx.hypot(dy) * ex.hypot(ey);
                if scale == 0.0 {
                    continue;
                }
                if (dx * ey - ex * dy).abs() <= 1e-6 * scale {
                    // Collinear returns on the same side are stacked, not a split run.
                    if dx * ex + dy * ey < 0.0 {
                        increment(score, "split_runs");
                    }
                } else {
                    increment(score, "wire_bends");
                }
            }
        }
    }
}

fn redundant_power_symbols(
    tree: &SexpNode,
    wires: &[Wire],
    labels: &[copperpour_sexp::schematic::Label],
    index: &ConnectivityIndex<'_>,
) -> i64 {
    let drawn_labels = extract_labels(tree);
    let mut drawn = drawn_net_graph_for(tree, wires, &drawn_labels);
    let mut seen = HashSet::new();
    let mut duplicates = 0;
    let mut counted = HashSet::new();
    for label in labels
        .iter()
        .filter(|label| label.kind == LabelKind::PowerSymbol)
    {
        if (index.has_wire_end(label.x, label.y)
            || (index.on_wire(label.x, label.y) && index.has_junction(label.x, label.y)))
            && counted.insert((
                label.uuid.as_deref(),
                drawn.root_at(label.x, label.y),
                &label.net,
            ))
            && !seen.insert((drawn.root_at(label.x, label.y), &label.net))
        {
            duplicates += 1;
        }
    }
    duplicates
}

fn identities(tree: &SexpNode) -> Option<BTreeMap<&str, &SexpNode>> {
    let mut result = BTreeMap::new();
    for symbol in tree.find_all("symbol") {
        let uuid = symbol.find_str("uuid")?;
        symbol.find_str("lib_id")?;
        if result.insert(uuid, symbol).is_some() {
            return None;
        }
    }
    Some(result)
}

pub(super) fn cleanup_gate(
    before: &SexpNode,
    after: &SexpNode,
    requested: &[String],
) -> Vec<String> {
    gate(before, after, requested, NetComparison::Cleanup, || None)
}

fn gate(
    before: &SexpNode,
    after: &SexpNode,
    requested: &[String],
    comparison: NetComparison,
    project_variables: impl FnOnce() -> Option<bool>,
) -> Vec<String> {
    let (Some(was), Some(now)) = (identities(before), identities(after)) else {
        return vec!["a placed symbol has missing or duplicate identity".to_owned()];
    };
    let lib_symbols = before
        .find("lib_symbols")
        .map(|node| node.find_all("symbol"))
        .unwrap_or_default();
    let mut approved = BTreeSet::new();
    let mut reasons = Vec::new();
    let sources = matches!(comparison, NetComparison::Layout)
        .then(|| properties::Source::comparison(before, after));
    for uuid in requested
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
    {
        let is_power = was
            .get(uuid)
            .and_then(|node| symbol_instance(node))
            .and_then(|inst| find_lib_symbol(&lib_symbols, &inst))
            .is_some_and(|lib| lib.find("power").is_some());
        if is_power && !now.contains_key(uuid) {
            approved.insert(uuid);
        } else {
            reasons.push(format!("{uuid} is not a removed power symbol"));
        }
    }
    for (&uuid, &symbol) in &was {
        match now.get(uuid) {
            Some(kept) => {
                let instance_changed = if sources.is_some() {
                    properties::instance_identity(kept) != properties::instance_identity(symbol)
                } else {
                    kept.find("instances") != symbol.find("instances")
                };
                if kept.find("lib_id") != symbol.find("lib_id") || instance_changed {
                    reasons.push(format!("symbol {uuid} changed its lib_id or instances"));
                }
                if sources.is_some()
                    && properties::reference(kept) != properties::reference(symbol)
                    && !(properties::saved_root_reference(symbol, before).is_some()
                        && properties::saved_root_reference(kept, after).is_some())
                {
                    reasons.push(format!("symbol {uuid} changed its placed Reference"));
                }
                let on_board = |node: &SexpNode| node.find_str("on_board") != Some("no");
                if on_board(kept) != on_board(symbol) {
                    reasons.push(format!("symbol {uuid} changed its PCB membership"));
                }
                if let Some((old, new)) = &sources {
                    let reference = properties::reference(symbol).unwrap_or("?");
                    properties::changes(
                        &format!("symbol {uuid} ({reference})"),
                        (symbol, old),
                        (kept, new),
                        &mut reasons,
                    );
                }
            }
            None if !approved.contains(uuid) => reasons.push(format!("symbol {uuid} was removed")),
            _ => {}
        }
    }
    for uuid in now.keys().filter(|uuid| !was.contains_key(*uuid)) {
        reasons.push(format!("symbol {uuid} was added"));
    }
    if let Some((old, new)) = &sources {
        properties::sheet_changes((before, old), (after, new), &mut reasons);
    }
    reasons.extend(snapshot_net_changes(before, after, &approved, comparison));
    if reasons.is_empty()
        && let Some((old, new)) = &sources
    {
        properties::uncertain_changes((old, new), project_variables(), &mut reasons);
        library::append_changes((before, &was), (after, &now), &mut reasons);
    }
    reasons
}

fn verdict(delta: &Terms, reasons: &[String]) -> &'static str {
    if !reasons.is_empty() {
        return "blocked";
    }
    let changes = |tier: &'static [&'static str]| tier.iter().filter_map(|key| delta[key]);
    if TIERS[..2]
        .iter()
        .any(|tier| changes(tier).any(|change| change > 0))
    {
        return "not_improved";
    }
    if TIERS
        .iter()
        .all(|tier| changes(tier).all(|change| change == 0))
    {
        return "unchanged";
    }
    if TIERS
        .iter()
        .map(|tier| changes(tier).sum::<i64>())
        .find(|sum| *sum != 0)
        .is_some_and(|sum| sum < 0)
    {
        "improved"
    } else {
        "not_improved"
    }
}

pub(super) fn cleanup_rank(baseline: &Score, candidate: &Score) -> Option<[i64; TIERS.len()]> {
    let delta = candidate.delta_from(baseline);
    (verdict(&delta, &[]) == "improved")
        .then(|| TIERS.map(|tier| tier.iter().filter_map(|key| delta[key]).sum()))
}

pub(super) fn layout_verdict(
    before: &SexpNode,
    after: &SexpNode,
    ratios: LabelRatios,
) -> &'static str {
    LayoutBaseline::new(before, ratios).verdict(after)
}

/// Reuse the served layout comparison's score and gate for multiple trials.
pub(super) struct LayoutBaseline<'a> {
    tree: &'a SexpNode,
    ratios: LabelRatios,
    score: Score,
}

impl<'a> LayoutBaseline<'a> {
    pub(super) fn new(tree: &'a SexpNode, ratios: LabelRatios) -> Self {
        Self {
            tree,
            ratios,
            score: measure(tree, ratios),
        }
    }

    pub(super) fn verdict(&self, after: &SexpNode) -> &'static str {
        verdict(
            &measure(after, self.ratios).delta_from(&self.score),
            &gate(self.tree, after, &[], NetComparison::Layout, || None),
        )
    }
}

impl Score {
    fn delta_from(&self, baseline: &Self) -> Terms {
        terms()
            .map(|key| {
                let change = self.terms[key].zip(baseline.terms[key]);
                (key, change.map(|(now, was)| now - was))
            })
            .collect()
    }
}

pub(super) struct LayoutComparison {
    score: Score,
    baseline_score: Option<Score>,
    delta: Terms,
    pub(super) verdict: Option<&'static str>,
    pub(super) reasons: Vec<String>,
}

impl LayoutComparison {
    pub(super) fn json(&self) -> Value {
        let not_compared = terms()
            .filter(|key| self.delta[key].is_none())
            .collect::<Vec<_>>();
        let delta = self.baseline_score.as_ref().map(|_| {
            self.delta
                .iter()
                .map(|(&key, &change)| (key.to_owned(), term_json(key, change)))
                .collect::<Value>()
        });
        json!({
            "score": self.score.json(),
            "baseline_score": self.baseline_score.as_ref().map(Score::json),
            "delta": delta,
            "verdict": self.verdict,
            "reasons": self.reasons,
            "not_compared": not_compared,
        })
    }
}

/// Compare complete in-memory snapshots. Callers may exclude verified mandatory lead
/// lengths from ranking, but those wires still participate in all other checks.
pub(super) fn compare_layout(
    sheet: &SexpNode,
    baseline: Option<&SexpNode>,
    removed: &[String],
    required_stubs: [&BTreeSet<String>; 2],
    ratios: LabelRatios,
) -> LayoutComparison {
    compare_layout_with_project(sheet, baseline, removed, required_stubs, ratios, || None)
}

fn compare_layout_with_project(
    sheet: &SexpNode,
    baseline: Option<&SexpNode>,
    removed: &[String],
    required_stubs: [&BTreeSet<String>; 2],
    ratios: LabelRatios,
    project_variables: impl FnOnce() -> Option<bool>,
) -> LayoutComparison {
    let [baseline_stubs, sheet_stubs] = required_stubs;
    let score = measure_with_stub_exclusions(sheet, sheet_stubs, ratios);
    let baseline_score =
        baseline.map(|tree| measure_with_stub_exclusions(tree, baseline_stubs, ratios));
    // A single-sheet score reports which terms could be measured.
    let delta = baseline_score
        .as_ref()
        .map_or_else(|| score.terms.clone(), |before| score.delta_from(before));
    let reasons = baseline.map_or_else(Vec::new, |before| {
        gate(
            before,
            sheet,
            removed,
            NetComparison::Layout,
            project_variables,
        )
    });
    let verdict = baseline.map(|_| verdict(&delta, &reasons));
    LayoutComparison {
        score,
        baseline_score,
        delta,
        verdict,
        reasons,
    }
}

pub(super) fn read_saved_sheet(path: &Path) -> Result<(String, SexpNode), CallToolResult> {
    let source = decode_saved_source(path, read_saved_bytes(path)?)?;
    let tree = parse_saved_sheet(path, &source)?;
    Ok((source, tree))
}

fn malformed_sheet(path: &Path, reason: String) -> CallToolResult {
    let message = format!("Cannot read schematic {}: {reason}", path.display());
    CallToolResult::error_kind(
        ToolErrorKind::MalformedFile {
            path: path.display().to_string(),
            reason,
        },
        message,
    )
}

pub(super) fn read_saved_bytes(path: &Path) -> Result<Vec<u8>, CallToolResult> {
    // The writers replace atomically; a single open reads one saved version
    // without creating the cooperative lockfile used by read_schematic.
    std::fs::read(path).map_err(|err| unreadable_sheet(path, err))
}

pub(super) fn unreadable_sheet(path: &Path, error: std::io::Error) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::file_not_found(path),
        format!("Cannot read schematic {}: {error}", path.display()),
    )
}

pub(super) fn decode_saved_source(path: &Path, bytes: Vec<u8>) -> Result<String, CallToolResult> {
    String::from_utf8(bytes).map_err(|err| malformed_sheet(path, err.utf8_error().to_string()))
}

pub(super) fn parse_saved_sheet(path: &Path, source: &str) -> Result<SexpNode, CallToolResult> {
    let tree = parse_sexp(source).map_err(|err| malformed_sheet(path, err.to_string()))?;
    if tree.head() != Some("kicad_sch") || tree.find_str("version").is_none() {
        return Err(malformed_sheet(
            path,
            "expected a KiCad schematic sheet".to_owned(),
        ));
    }
    Ok(tree)
}

pub(super) async fn handle_compare_schematic_layout(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "schematic")?;
    let baseline = if args["baseline"].is_null() {
        None
    } else {
        Some(get_path(args, "baseline")?)
    };
    let removed = match opt_str_list(args, "removed_power_symbol_uuids") {
        Ok(list) => list.unwrap_or_default(),
        Err(error) => return Ok(error),
    };
    if baseline.is_none() && !removed.is_empty() {
        return Ok(invalid_arg(
            "removed_power_symbol_uuids",
            "requires a baseline",
        ));
    }
    let (source, sheet) = match read_saved_sheet(&path) {
        Ok(sheet) => sheet,
        Err(error) => return Ok(error),
    };
    let saved_baseline = match baseline.as_deref().map(read_saved_sheet).transpose() {
        Ok(tree) => tree,
        Err(error) => return Ok(error),
    };
    let project_variables = || {
        let (before_path, (before_source, before)) =
            baseline.as_deref().zip(saved_baseline.as_ref())?;
        if ![before_source.as_str(), source.as_str()]
            .iter()
            .any(|source| source.contains("${KIPRJMOD}"))
            || (before == &sheet && before_path == path)
        {
            return None;
        }
        Some(properties::same_project_variables(
            (before_path, before_source, before),
            (&path, &source, &sheet),
        ))
    };
    let no_stubs = BTreeSet::new();
    // Both snapshots are of this sheet, wherever the baseline's copy is kept.
    let (ratios, text_ratios) = saved_label_ratios(&path);
    let comparison = compare_layout_with_project(
        &sheet,
        saved_baseline.as_ref().map(|(_, tree)| tree),
        &removed,
        [&no_stubs; 2],
        ratios,
        project_variables,
    );
    let mut body = comparison.json();
    body["text_ratios"] = text_ratios;
    let score = &comparison.score;
    let clearances_counted = score.terms[CLEARANCE].is_some();
    body["wire_hazard_locations"] = score
        .wire_hazards
        .locations(&extract_wires(&sheet), clearances_counted);
    Ok(CallToolResult::json(&body))
}
