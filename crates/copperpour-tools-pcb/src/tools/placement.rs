//! `score_placement` — the objective judge for footprint placement.
//!
//! The metric lands before any placer exists on purpose: every placement
//! algorithm that follows gets scored by the same referee it did not write.
//!
//! # Verdict vs. score
//!
//! The numeric score is advisory; the verdict is not. **Hard failures** —
//! same-side courtyard-bbox overlaps and parts outside the board outline —
//! decide the verdict no matter what the number says, because a board with
//! two parts in the same physical space is unbuildable at any score. A board
//! with no Edge.Cuts outline cannot be judged "inside", so it can never pass:
//! the response says `outline_missing` explicitly rather than skipping the
//! check silently. A board where no footprint was scored (`footprints_scored`
//! is 0, every one skipped or none placed) checked nothing, so its verdict is
//! `unscored`, never `pass` (#74).
//!
//! # Outline shape (#594)
//!
//! Outside-outline and connector-edge containment is only evidence against a
//! **provably rectangular** outline (a bbox-vs-bbox check is exact against a
//! rectangle). Any other parsed Edge.Cuts geometry — concave, notched,
//! rounded, rotated, or multi-boundary — cannot be proven "inside" from a
//! bbox alone, so those checks are skipped as unproven rather than silently
//! passed: the response carries `outline_shape` (`"rectangular"`,
//! `"unproven"`, or `"missing"`) and `outline_unproven: bool`, and the
//! verdict can reach `outline_unproven` the same way it reaches
//! `outline_missing`. See [`copperpour_sexp::board::OutlineShape`]. The
//! `auto_place_from_schematic` and `refine_placement_force_directed`
//! planners go further: they refuse to plan a mutation against an unproven
//! outline at all, since a plan is an implicit containment claim, not just
//! an assessment of one.
//!
//! # Footprint-owned outline (#27)
//!
//! An imported board may draw its outline only in a mechanical footprint's
//! Edge.Cuts graphics. When the board draws none of its own, `score_placement`
//! reads the outline from footprints as KiCad builds it
//! ([`copperpour_sexp::board::footprint_outline`]) and classifies it as above;
//! `outline_source`, `outline_owners` and `outline_contours` say where it came
//! from. A footprint with no electrical pads that is that outline is the
//! board, not a part, and stays out of every part check. Nothing is written:
//! promoting the graphics to board graphics stays a manual cleanup.
//!
//! # Weight table
//!
//! The soft-score weights (overlaps ×20 capped 40, outside ×20 capped 40,
//! connector-edge ×15 capped 30, decoupling ×15 capped 30) are ported from
//! the MIT-licensed reference implementation attributed in THIRD_PARTY.md.
//!
//! Every response field is derived from the parsed board — never echoed from
//! the request (the recurring defect class this repo pins tests against).

mod courtyards;
mod design_blocks;
#[cfg(test)]
mod design_blocks_tests;
mod overview;
mod plan_status;
pub(super) mod repeat_layout;
#[cfg(test)]
mod repeat_layout_tests;
#[cfg(test)]
mod supply_pin_tests;
mod supply_pins;

pub(super) use repeat_layout::convex_hull;

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source::{self, BoardRead, BoardSource};
use crate::tools::opt_string;
use crate::tools::pcb_routing;
use crate::tools::{ToolContext, ToolDef, get_path, invalid_arg, opt_positive_f64, opt_str_list};
#[cfg(test)]
use copperpour_sexp::board::board_outline_bbox;
use copperpour_sexp::board::{
    ContourRole, CourtyardSource, FootprintCourtyard, FootprintOutline,
    OUTLINE_CHAINING_EPSILON_MM, OutlineOwner, OutlineShape, PcbConnectivityIndex, Side,
    board_outline_shape, footprint_courtyard, footprint_courtyards, footprint_outline,
    footprint_reference_str, footprints, footprints_with_hole_on_outline,
};
use copperpour_sexp::geometry::round6;
use copperpour_sexp::parser::SexpNode;
use plan_status::PlanApplicability;
use serde_json::json;
use std::collections::{BTreeSet, HashMap};

// ─── Tool definitions ────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    vec![
        tool!(
            "score_placement",
            "Score a board's footprint placement: scores 0-100 and explains every deduction, \
         naming the components behind each one. Hard failures (courtyard overlaps, parts \
         outside the outline) decide the verdict regardless of the numeric score, and a \
         board without an Edge.Cuts outline can never pass — its verdict is \
         'outline_missing'. Outside-outline and connector-edge evidence only applies against \
         a provably axis-aligned rectangular outline; a concave, notched, rounded, rotated, \
         or multi-boundary outline cannot prove containment from its bbox, so those checks \
         are skipped and the verdict is 'outline_unproven' (see 'outline_shape' in the \
         response) rather than a silent pass. A board where no footprint could be scored \
         ('footprints_scored' is 0) checked nothing, so its verdict is 'unscored', never \
         'pass'. Parts with a drill hole on or crossing the \
         outline (such as castellated half-holes) are recognized automatically as \
         edge-mounted and reported in 'edge_mounted' instead of failing 'outside_outline'; \
         pass 'edge_mounted' to declare other parts whose courtyard overhangs the outline \
         (such as a flush USB-C receptacle, or an SMD module with edge pads). Connector edge distance ('connector_edges[].edge_distance_mm') \
         is measured from the nearest courtyard edge to the outline boundary, alongside \
         'center_edge_distance_mm'. A board with no Edge.Cuts of its own takes its outline \
         from footprints' Edge.Cuts as KiCad does ('outline_source': 'footprint'), and a \
         footprint with no electrical pads that is that outline is not scored as a part. \
         'references' and 'sheet_name' (that sheet and those below it) score only the \
         footprints they choose, a footprint meeting both when both are given, each against \
         the whole board: an overlap counts when either part is chosen, and a chosen \
         capacitor is judged against any IC. A reference not on the board, or a sheet no \
         footprint is on, is refused. Pass 'decoupling_associations' to measure from \
         a capacitor pad to a named IC supply pin on the same non-ground net, even \
         on a rail with more than eight references. Invalid pairs refuse the call. \
         Reads the exact board open in KiCad when reachable and falls back to the saved file \
         only when it can say why ('board_source' selects auto, live, or saved).",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "edge_mounted": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "description": "Footprint references intentionally mounted at the board edge whose courtyard overhangs the outline (for example a flush USB-C receptacle whose courtyard extends past Edge.Cuts). Parts with a drill hole on or crossing the outline (such as castellated half-holes) are recognized automatically without needing to be listed here; copper pads alone on the edge are not."
                    },
                    "references": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1 },
                        "minItems": 1,
                        "uniqueItems": true,
                        "description": "Only these footprints, e.g. [\"U1\", \"C3\"]. A reference several footprints share scores each of them."
                    },
                    "sheet_name": {
                        "type": "string",
                        "minLength": 1,
                        "description": "Only the footprints whose symbols are on this sheet or a sheet below it, by its path, e.g. \"/Channel 1/\""
                    },
                    "decoupling_associations": {
                        "type": "array",
                        "description": "One entry per explicitly paired capacitor. Validated against the whole board, scored only for selected capacitors. Reports pin_number and the shortest pad-anchor distance in mm instead of automatic pairing and connector exemptions. Omit or pass [] for automatic checks only.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "capacitor_reference": { "type": "string", "minLength": 1, "description": "C reference, 100 nF, 1 µF or 10 µF family" },
                                "ic_reference": { "type": "string", "minLength": 1, "description": "U reference" },
                                "pin_number": { "type": "string", "minLength": 1, "description": "Supply pin's pad number on that IC, e.g. '17'" }
                            },
                            "required": ["capacitor_reference", "ic_reference", "pin_number"]
                        }
                    },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_score_placement(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "place_decoupling_caps",
            "Plan (and optionally apply) a row of decoupling capacitors beside an IC, from \
         capacitor references YOU supply — this tool never infers which caps decouple which \
         IC (a shared net, GND above all, is not evidence of that pairing). Every reference \
         must already name a footprint on the board with usable courtyard geometry; an \
         unknown or unplaceable reference is refused before anything is planned. The response's \
         plan_status is 'applicable' only when every planned target lands inside the board \
         outline AND the plan actually improves score_placement's score — otherwise it is \
         'blocked' with blocking_reasons naming why, and apply refuses before the first \
         mutation. Dry-run by default. Apply refuses while KiCad holds the board open live.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "ic_reference": { "type": "string", "description": "The IC (U*) the caps decouple" },
                    "capacitor_references": {
                        "type": "array",
                        "items": { "type": "string" },
                        "minItems": 1,
                        "description": "Exact, caller-chosen capacitor references to place (e.g. [\"C201\", \"C202\"]) — never auto-discovered"
                    },
                    "side": { "type": "string", "enum": ["auto", "left", "right", "top", "bottom"], "default": "auto", "description": "Which side of the IC the row goes on" },
                    "spacing_mm": { "type": "number", "default": 0.5, "description": "Gap between the IC courtyard and the row, and between caps" },
                    "dry_run": { "type": "boolean", "default": true, "description": "Plan without writing" }
                },
                "required": ["board", "ic_reference", "capacitor_references"]
            }),
            |args, ctx| async move { handle_place_decoupling(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ApplyModeDependent),
        repeat_layout::tool(),
        design_blocks::save_tool(),
        design_blocks::apply_tool(),
        tool!(
            "plan_bga_fanout",
            "Plan a BGA fanout: outer-ring pads escape directly; each inner pad gets a via \
         (dogbone: diagonal offset by quadrant; inline: a full pitch outward) and a stub \
         trace. The pitch is DETECTED from the pad grid and reported, never assumed. \
         'apply' executes the whole plan as one KiCad undo commit over live IPC and \
         requires the board open in KiCad. A plan that would touch copper of another net, or on a \
         net a pad with no net, is refused as plan_blocked before writing; if KiCad then stores \
         any of it, or other copper, on \
         another net, all of it is undone and the call fails with plan_blocked, or \
         ipc_outcome_unknown when that is not confirmed: inspect the board before retrying. The \
         default returns the plan for review.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "reference": { "type": "string", "description": "The BGA footprint's reference" },
                    "strategy": { "type": "string", "enum": ["dogbone", "inline"], "default": "dogbone" },
                    "apply": { "type": "boolean", "default": false }
                },
                "required": ["board", "reference"]
            }),
            |args, ctx| async move { handle_bga_fanout(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ApplyModeDependent),
        tool!(
            "auto_place_from_schematic",
            "DEPRECATED diagnostic first-placement plan: cluster footprints by shared nets (union-find), \
             lay clusters out as tight grids inside the board outline, courtyards \
             non-overlapping. Footprints locked in KiCad are never moved and act as obstacles; add more with 'locked'. A starting point for refinement, not a final layout — the \
             response says so, carries the board's score before and after the plan, and \
             reports plan_status 'blocked' because autonomous whole-board mutation is retired. \
             dry_run: false returns a structured plan_blocked error and never writes; use \
             bounded explicit move_component calls with exact-board readback instead. \
             Refuses (regardless of dry_run) when the board outline is not provably an \
             axis-aligned rectangle — a concave, notched, rounded, rotated, or multi-boundary \
             outline cannot back a containment proof; validate the saved board with KiCad DRC \
             and make small explicit single-part moves instead.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "margin_mm": { "type": "number", "default": 2.0, "description": "Clearance from the board outline" },
                    "locked": { "type": "array", "items": { "type": "string" }, "description": "Additional references that must not move. Footprints KiCad itself marks locked are always held, without needing to be listed here." },
                    "dry_run": { "type": "boolean", "default": true, "description": "Compatibility selector. Only true is supported; false returns plan_blocked without writing." }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_auto_place(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ApplyModeDependent),
        tool!(
            "refine_placement_force_directed",
            "DEPRECATED: diagnose an existing deterministic spring-embedder plan; do not \
             use this as a recommended bulk-placement workflow. Shared nets pull \
             connected parts together (power nets weighted 3x, differential pairs 5x), \
             courtyards repel, the board edge constrains. No randomness, no clocks: the \
             same input always yields the same plan, converging when the grid-snapped \
             layout stops changing. A plan is blocked when it does not converge or improve, \
             has a hard failure or off-board target, exceeds max_displacement_mm, or has no \
             displacement limit. Blocked plans can be inspected in dry-run but cannot apply. \
             Also refuses outright (regardless of dry_run) when the board outline is not \
             provably an axis-aligned rectangle — validate the saved board with KiCad DRC and \
             make small explicit single-part moves instead. \
             Locked references exert force but never move. Dry-run by default.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "references": { "type": "array", "items": { "type": "string" }, "description": "Components to refine (default: all)" },
                    "locked": { "type": "array", "items": { "type": "string" }, "description": "References that must not move" },
                    "iterations": { "type": "integer", "default": 300, "description": "Iteration ceiling" },
                    "max_displacement_mm": { "type": "number", "exclusiveMinimum": 0, "description": "Required safety limit before apply; plans moving any footprint farther are blocked" },
                    "dry_run": { "type": "boolean", "default": true }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_force_directed(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ApplyModeDependent),
        overview::tool(),
        courtyards::tool(),
    ]
}

// ─── Scoring constants ───────────────────────────────────────────────────────

/// Points per courtyard-overlap pair, and the cap on that deduction.
const OVERLAP_POINTS: i64 = 20;
const OVERLAP_CAP: i64 = 40;
/// Points per part outside the outline, and the cap.
const OUTSIDE_POINTS: i64 = 20;
const OUTSIDE_CAP: i64 = 40;
/// Points per connector too far from every board edge, and the cap.
const CONNECTOR_POINTS: i64 = 15;
const CONNECTOR_CAP: i64 = 30;
/// Points per decoupling-distance violation, and the cap.
const DECOUPLING_POINTS: i64 = 15;
const DECOUPLING_CAP: i64 = 30;
/// A connector (J*) should sit within this distance of some board edge.
const CONNECTOR_EDGE_LIMIT_MM: f64 = 10.0;

// ─── Handler ─────────────────────────────────────────────────────────────────

/// Read the saved board file via [`super::read_file_or_refusal`], classifying
/// missing boards as `file_not_found` and non-UTF-8 boards as `malformed_file`
/// — extracted so the live-IPC fallback path shares one refusal shape.
fn read_saved_board(board: &std::path::Path) -> anyhow::Result<Result<String, CallToolResult>> {
    super::read_file_or_refusal(board, "Board file", "Cannot read board")
}

pub(crate) struct ObservedBoardSnapshot {
    pub content: String,
    pub legacy_source: &'static str,
    pub domain_source: &'static str,
    pub evidence: serde_json::Value,
}

/// The board as KiCad holds it when it is open there, else the saved file,
/// resolved through [`board_source::read_board`] so exact-board targeting,
/// post-identification refusal, session-memory staleness checks, and
/// provenance evidence share one seam (#58, #595).
pub(crate) async fn live_or_saved_board(
    ctx: &ToolContext,
    board: &std::path::Path,
    source: BoardSource,
    what: &str,
) -> anyhow::Result<Result<ObservedBoardSnapshot, CallToolResult>> {
    let observation =
        board_source::read_board(ctx, board, source, what, move |client, document| {
            client.save_document_to_string_in(document)
        })
        .await?;
    match observation {
        BoardRead::Live(content) => Ok(Ok(ObservedBoardSnapshot {
            content,
            legacy_source: "ipc",
            domain_source: board_source::FROM_IPC,
            evidence: board_source::live_evidence(),
        })),
        BoardRead::Saved(why) => match read_saved_board(board)? {
            Ok(content) => Ok(Ok(ObservedBoardSnapshot {
                content,
                legacy_source: "saved_file",
                domain_source: board_source::FROM_SAVED_BOARD,
                evidence: why.evidence(),
            })),
            Err(result) => Ok(Err(result)),
        },
        BoardRead::Refused(refusal) => Ok(Err(refusal)),
    }
}

async fn handle_score_placement(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let source_selector = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let explicit_edge_mounted = match parse_edge_mounted_arg(args) {
        Ok(refs) => refs,
        Err(refusal) => return Ok(refusal),
    };
    let requests = match supply_pins::parse(args) {
        Ok(requests) => requests,
        Err(refusal) => return Ok(refusal),
    };
    let references = match opt_str_list(args, "references") {
        Ok(Some(references)) if references.is_empty() => {
            return Ok(invalid_arg("references", "must not be empty"));
        }
        Ok(Some(references)) if references.iter().any(String::is_empty) => {
            return Ok(invalid_arg(
                "references",
                "every entry must be a non-empty string",
            ));
        }
        Ok(references) => references,
        Err(refusal) => return Ok(refusal),
    };
    if let Some(references) = &references {
        let mut seen = BTreeSet::new();
        let repeated: BTreeSet<&str> = references
            .iter()
            .map(String::as_str)
            .filter(|reference| !seen.insert(*reference))
            .collect();
        if !repeated.is_empty() {
            let repeated: Vec<&str> = repeated.into_iter().collect();
            return Ok(invalid_arg(
                "references",
                format!("listed more than once: {}", repeated.join(", ")),
            ));
        }
    }
    // KiCad ends every sheet path with `/`, so `/CH1` also finds `/CH1/`
    // and below, but not `/CH10/`.
    let sheet_name = match opt_string(args, "sheet_name") {
        Ok(Some(sheet_name)) if sheet_name.is_empty() => {
            return Ok(invalid_arg("sheet_name", "must not be empty"));
        }
        Ok(Some(sheet_name)) if !sheet_name.ends_with('/') => Some(format!("{sheet_name}/")),
        Ok(sheet_name) => sheet_name,
        Err(refusal) => return Ok(refusal),
    };

    // The exact board open live in KiCad, when it is this one, is the truthful
    // source: a saved-file read here would silently score a stale snapshot
    // against moves and edits KiCad already applied but hasn't written to
    // disk yet — the failure mode #595 was filed against. The saved file
    // remains the disclosed fallback for a closed or unreachable board;
    // scoring policy itself is unchanged either way.
    let ObservedBoardSnapshot {
        content,
        legacy_source: source,
        domain_source,
        evidence,
    } = match live_or_saved_board(ctx, &board, source_selector, "placement score").await? {
        Ok(read) => read,
        Err(result) => return Ok(result),
    };
    let tree = copperpour_sexp::parse_sexp(&content)?;
    if !explicit_edge_mounted.is_empty() {
        let board_references = footprint_references(&tree);
        let missing: Vec<&str> = explicit_edge_mounted
            .iter()
            .filter(|r| !board_references.contains(r.as_str()))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            let listed = missing.join(", ");
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "edge_mounted".into(),
                    reason: format!("not on this board: {listed}"),
                },
                format!("Argument 'edge_mounted' names footprints not on this board: {listed}"),
            ));
        }
    }
    if let Some(references) = &references {
        let board_references = footprint_references(&tree);
        let missing: Vec<&str> = references
            .iter()
            .filter(|r| !board_references.contains(r.as_str()))
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Ok(invalid_arg(
                "references",
                format!("not on this board: {}", missing.join(", ")),
            ));
        }
    }
    let on_sheet = |fp: &SexpNode| match &sheet_name {
        Some(sheet_name) => fp
            .find_str("sheetname")
            .is_some_and(|held| held.starts_with(sheet_name.as_str())),
        None => true,
    };
    if let Some(sheet_name) = &sheet_name
        && !footprints(&tree).into_iter().any(on_sheet)
    {
        return Ok(invalid_arg(
            "sheet_name",
            format!("no footprint on this board is on {sheet_name} or a sheet below it"),
        ));
    }
    // Whether 'references' and 'sheet_name' choose a footprint, both when both
    // are given; with neither, every footprint is chosen.
    let is_chosen = |fp: &SexpNode| {
        references.as_ref().is_none_or(|references| {
            footprint_reference_str(fp).is_some_and(|r| references.iter().any(|named| named == r))
        }) && on_sheet(fp)
    };
    let chosen_references: Option<BTreeSet<&str>> = (references.is_some() || sheet_name.is_some())
        .then(|| {
            footprints(&tree)
                .into_iter()
                .filter(|fp| is_chosen(fp))
                .filter_map(footprint_reference_str)
                .collect()
        });

    // A board that draws no Edge.Cuts of its own may carry its outline in a
    // footprint, as an imported mechanical footprint does (#27). It is read as
    // KiCad reads it, and a footprint with no electrical pads that is the
    // outline is the board, not a part: it is left out of every part check
    // below. Mounting holes (`np_thru_hole`) are not electrical.
    let board_shape = board_outline_shape(&tree);
    let footprint_outline = footprint_outline(&tree);
    let outline_shape = match &footprint_outline {
        FootprintOutline::Recognized { shape, .. } => *shape,
        _ => board_shape,
    };
    let outline_carriers: Vec<&OutlineOwner> = match &footprint_outline {
        FootprintOutline::Recognized { owners, .. } => owners
            .iter()
            .filter(|owner| owner.electrical_pads == 0 && owner.draws_external)
            .collect(),
        _ => Vec::new(),
    };
    let is_carrier = |c: &FootprintCourtyard| {
        outline_carriers
            .iter()
            .any(|owner| owner.reference == c.reference && owner.at == Some(c.at))
    };
    // Each part beside whether its own footprint is chosen, read in one pass
    // as `footprint_courtyards` reads them: a footprint that is not chosen is
    // never taken for an equal one that is.
    let mut parts: Vec<FootprintCourtyard> = Vec::new();
    let mut selected: Vec<bool> = Vec::new();
    let mut skipped = 0usize;
    for fp in footprints(&tree) {
        match footprint_courtyard(fp) {
            None => skipped += 1,
            Some(c) if is_carrier(&c) => {}
            Some(c) => {
                parts.push(c);
                selected.push(is_chosen(fp));
            }
        }
    }
    let scored = selected.iter().filter(|&&s| s).count();
    // Containment evidence is authoritative only against a proven-rectangular
    // outline (#594): an `Unproven` shape (concave, notched, rounded,
    // rotated, or multi-boundary) still surfaces its bbox for advisory
    // display, but the outside-outline and connector-edge checks below only
    // run as pass/fail evidence for `Rectangular`.
    let outline = match outline_shape {
        OutlineShape::Rectangular { bbox } => Some(bbox),
        OutlineShape::Unproven { .. } | OutlineShape::Missing => None,
    };
    let index = PcbConnectivityIndex::build(&tree);
    let values = footprint_values(&tree);
    let pins = match supply_pins::resolve(&requests, &tree, &parts, &values, &index) {
        Ok(pins) => pins,
        Err(refusal) => return Ok(refusal),
    };

    // ── Hard failure (a): same-side courtyard-bbox overlaps ─────────────────
    // Opposite sides never collide (a Front part and a Back part share x/y but
    // not space), and AnchorOnly bboxes are position-only stand-ins with zero
    // area — a pair involving one is skipped, not scored as touching.
    let mut hard_failures: Vec<serde_json::Value> = Vec::new();
    let mut overlap_refs: BTreeSet<String> = BTreeSet::new();
    let mut overlap_pairs = 0usize;
    for (i, a) in parts.iter().enumerate() {
        for (j, b) in parts.iter().enumerate().skip(i + 1) {
            if !(selected[i] || selected[j])
                || a.bbox_source == CourtyardSource::AnchorOnly
                || b.bbox_source == CourtyardSource::AnchorOnly
                || a.layer_side != b.layer_side
            {
                continue;
            }
            let ix = a.bbox.2.min(b.bbox.2) - a.bbox.0.max(b.bbox.0);
            let iy = a.bbox.3.min(b.bbox.3) - a.bbox.1.max(b.bbox.1);
            if ix > 0.0 && iy > 0.0 && a.overlaps_courtyard(b) {
                overlap_pairs += 1;
                let (ra, rb) = (courtyard_reference(a), courtyard_reference(b));
                overlap_refs.insert(ra.to_string());
                overlap_refs.insert(rb.to_string());
                hard_failures.push(json!({
                    "kind": "courtyard_overlap",
                    "references": [ra, rb],
                    "detail": format!(
                        "{ra} and {rb} courtyard bboxes overlap by {} mm² on the {} side",
                        round3(ix * iy),
                        side_name(a.layer_side),
                    ),
                }));
            }
        }
    }

    // ── Hard failure (b): parts outside the board outline ───────────────────
    // No outline means this check is blocked, not passed: the response carries
    // `outline_missing: true` and the verdict can never be "pass".
    //
    // Edge-mounted parts (#144): footprints with a drill hole on or crossing
    // the rectangular outline (castellated half-holes, edge holes) are
    // recognized automatically. Copper alone on the edge is not, since a
    // misplaced SMD part straddling it looks the same; callers declare such
    // parts (e.g. a flush USB-C receptacle) via `edge_mounted`. An explicitly listed part is recognized
    // as edge-mounted only when its courtyard actually touches or crosses the
    // outline boundary (within `OUTLINE_CHAINING_EPSILON_MM`): a part wholly
    // outside the outline still fails `outside_outline`, and a part wholly
    // inside the outline is not echoed as `edge_mounted: true`.
    let mut outside_refs: Vec<String> = Vec::new();
    let mut edge_mounted_reports: Vec<serde_json::Value> = Vec::new();
    let mut edge_mounted_indices: BTreeSet<usize> = BTreeSet::new();
    let mut edge_mounted_warnings: Vec<String> = Vec::new();
    if let Some(outline_bbox) = outline {
        let (ox0, oy0, ox1, oy1) = outline_bbox;
        let hole_on_outline = footprints_with_hole_on_outline(&tree, outline_bbox);
        let mut seen_explicit: BTreeSet<&str> = BTreeSet::new();
        for (idx, c) in parts.iter().enumerate() {
            if !selected[idx] {
                continue;
            }
            let (x0, y0, x1, y1) = c.bbox;
            let overhangs = x0 < ox0 || y0 < oy0 || x1 > ox1 || y1 > oy1;
            let edge_distance = distance_bbox_to_outline_edge(c.bbox, outline_bbox);
            let meets_perimeter = edge_distance <= OUTLINE_CHAINING_EPSILON_MM;
            let edge_holes = hole_on_outline
                .iter()
                .find(|e| {
                    e.reference == c.reference
                        && e.at == c.at
                        && e.layer_side == c.layer_side
                        && e.rotation_deg == c.rotation_deg
                })
                .map_or(0, |e| e.edge_holes);
            let has_hole_on_outline = edge_holes > 0;
            let is_explicit = c.reference.as_deref().is_some_and(|r| {
                if explicit_edge_mounted.contains(r) {
                    seen_explicit.insert(r);
                    true
                } else {
                    false
                }
            });

            if has_hole_on_outline || (is_explicit && meets_perimeter) {
                edge_mounted_indices.insert(idx);
                let reference = courtyard_reference(c);
                let reason = match (has_hole_on_outline, is_explicit) {
                    (true, true) => "hole_on_outline_and_explicit",
                    (true, false) => "hole_on_outline",
                    (false, true) => "explicit",
                    (false, false) => unreachable!(),
                };
                let overhang_mm = round3(
                    (ox0 - x0)
                        .max(x1 - ox1)
                        .max(oy0 - y0)
                        .max(y1 - oy1)
                        .max(0.0),
                );
                edge_mounted_reports.push(json!({
                    "reference": reference,
                    "reason": reason,
                    "edge_holes": edge_holes,
                    "overhang_mm": overhang_mm,
                    "exempted_outside_outline": overhangs,
                }));
            } else if overhangs {
                let reference = courtyard_reference(c);
                if is_explicit {
                    edge_mounted_warnings.push(format!(
                        "{reference} was listed in edge_mounted, but its courtyard bbox does \
                         not touch the board outline ({ox0}, {oy0})..({ox1}, {oy1}); it still \
                         fails outside_outline."
                    ));
                }
                outside_refs.push(reference.to_string());
                hard_failures.push(json!({
                    "kind": "outside_outline",
                    "references": [reference],
                    "detail": format!(
                        "{reference} courtyard bbox ({}, {})..({}, {}) is not fully inside \
                         the board outline ({ox0}, {oy0})..({ox1}, {oy1})",
                        round3(x0), round3(y0), round3(x1), round3(y1),
                    ),
                }));
            } else if is_explicit {
                let reference = courtyard_reference(c);
                edge_mounted_warnings.push(format!(
                    "{reference} was listed in edge_mounted, but its courtyard bbox lies wholly \
                     inside the board outline (nearest edge {} mm); no outside_outline exemption \
                     was needed.",
                    round3(edge_distance),
                ));
            }
        }
        for reference in &explicit_edge_mounted {
            let named = chosen_references
                .as_ref()
                .is_none_or(|chosen| chosen.contains(reference.as_str()));
            if named && !seen_explicit.contains(reference.as_str()) {
                edge_mounted_warnings.push(format!(
                    "{reference} was listed in edge_mounted, but it was not scored as a part \
                     (outline carrier or unreadable courtyard)."
                ));
            }
        }
    }

    // ── Connector-edge check (J*) ───────────────────────────────────────────
    // Measured from the nearest courtyard edge to the outline boundary (#144),
    // not the courtyard bbox centre: a flush or deep edge connector whose
    // mouth sits on the edge reads 0 mm even when its centre is several mm in.
    // Blocked without a proven-rectangular outline, like the outside check.
    let mut connector_edges: Vec<serde_json::Value> = Vec::new();
    let mut connector_violations: Vec<(String, f64)> = Vec::new();
    if let Some(outline_bbox) = outline {
        for (idx, c) in parts.iter().enumerate() {
            let Some(reference) = c.reference.as_deref() else {
                continue;
            };
            if !selected[idx] || ref_prefix(reference) != "J" {
                continue;
            }
            let edge_distance = distance_bbox_to_outline_edge(c.bbox, outline_bbox);
            let center_edge_distance =
                distance_point_to_outline_edge(bbox_center(c.bbox), outline_bbox);
            connector_edges.push(json!({
                "reference": reference,
                "edge_distance_mm": round3(edge_distance),
                "center_edge_distance_mm": round3(center_edge_distance),
                "edge_mounted": edge_mounted_indices.contains(&idx),
            }));
            if edge_distance > CONNECTOR_EDGE_LIMIT_MM {
                connector_violations.push((reference.to_string(), edge_distance));
            }
        }
    }

    // ── Decoupling check (C* near a shared-net U*) ──────────────────────────
    let DecouplingCheck {
        violations: decoupling_violations,
        uncoupled_caps,
        interface_filter_caps,
        associations: decoupling_associations,
        unproven_caps: unproven_decoupling_caps,
    } = decoupling_check(&parts, &index, &values, &selected, &pins);

    // ── Soft score (ported weight table — see the module docs) ──────────────
    let overlap_deduction = (overlap_pairs as i64 * OVERLAP_POINTS).min(OVERLAP_CAP);
    let outside_deduction = (outside_refs.len() as i64 * OUTSIDE_POINTS).min(OUTSIDE_CAP);
    let connector_deduction =
        (connector_violations.len() as i64 * CONNECTOR_POINTS).min(CONNECTOR_CAP);
    let decoupling_deduction =
        (decoupling_violations.len() as i64 * DECOUPLING_POINTS).min(DECOUPLING_CAP);
    let score =
        (100 - overlap_deduction - outside_deduction - connector_deduction - decoupling_deduction)
            .max(0);

    let mut deductions: Vec<serde_json::Value> = Vec::new();
    if overlap_deduction > 0 {
        deductions.push(json!({
            "kind": "courtyard_overlap",
            "points": overlap_deduction,
            "references": overlap_refs.iter().collect::<Vec<_>>(),
            "detail": format!(
                "{overlap_pairs} same-side courtyard overlap pair(s) — also a hard failure"
            ),
        }));
    }
    if outside_deduction > 0 {
        deductions.push(json!({
            "kind": "outside_outline",
            "points": outside_deduction,
            "references": outside_refs,
            "detail": format!(
                "{} part(s) not fully inside the board outline — also a hard failure",
                hard_failures.iter().filter(|f| f["kind"] == "outside_outline").count(),
            ),
        }));
    }
    if connector_deduction > 0 {
        deductions.push(json!({
            "kind": "connector_edge",
            "points": connector_deduction,
            "references": connector_violations.iter().map(|(r, _)| r).collect::<Vec<_>>(),
            "detail": connector_violations
                .iter()
                .map(|(r, d)| format!(
                    "{r} courtyard edge is {} mm from the nearest board edge (limit {CONNECTOR_EDGE_LIMIT_MM} mm)",
                    round3(*d),
                ))
                .collect::<Vec<_>>()
                .join("; "),
        }));
    }
    if decoupling_deduction > 0 {
        deductions.push(json!({
            "kind": "decoupling",
            "points": decoupling_deduction,
            "references": decoupling_violations.iter().map(|v| &v.cap).collect::<Vec<_>>(),
            "detail": decoupling_violations
                .iter()
                .map(|v| format!(
                    "{} ({}, limit {} mm) is {} mm from IC {}{} via {} ({} references)",
                    v.cap,
                    v.value,
                    v.limit_mm,
                    round3(v.distance_mm),
                    v.ic,
                    pins.get(v.cap.as_str())
                        .map_or_else(String::new, |pin| format!(" pin {}", pin.pad.pad_number)),
                    v.qualifying_net,
                    v.net_reference_count,
                ))
                .collect::<Vec<_>>()
                .join("; "),
        }));
    }

    // Not the score: hard_fail, outline_missing, outline_unproven, unscored, then pass.
    let verdict = if !hard_failures.is_empty() {
        "hard_fail"
    } else if matches!(outline_shape, OutlineShape::Missing) {
        "outline_missing"
    } else if matches!(outline_shape, OutlineShape::Unproven { .. }) {
        "outline_unproven"
    } else if scored == 0 {
        "unscored"
    } else {
        "pass"
    };

    let (outline_source, owners, contours) = match &footprint_outline {
        _ if !matches!(board_shape, OutlineShape::Missing) => (Some("board"), &[][..], &[][..]),
        FootprintOutline::Recognized {
            owners, contours, ..
        } => (Some("footprint"), &owners[..], &contours[..]),
        FootprintOutline::Refused { owners, .. } => (None, &owners[..], &[][..]),
        FootprintOutline::NotApplicable => (None, &[][..], &[][..]),
    };
    let mut warnings: Vec<String> = Vec::new();
    match &footprint_outline {
        FootprintOutline::Recognized { owners, .. } => {
            warnings.push(format!(
                "The board outline is footprint-owned: the Edge.Cuts graphics of {}, read as \
                 KiCad reads them. The board is unchanged; promoting them to board graphics is \
                 a manual import-cleanup step.",
                owner_names(owners.iter().filter(|owner| owner.draws_external)),
            ));
            if !outline_carriers.is_empty() {
                warnings.push(format!(
                    "Not scored as parts, having no electrical pads and being the outline: {}.",
                    owner_names(outline_carriers.iter().copied()),
                ));
            }
        }
        FootprintOutline::Refused { owners, reason } => warnings.push(format!(
            "The Edge.Cuts graphics of {} make no board outline: {reason}.",
            owner_names(owners.iter()),
        )),
        FootprintOutline::NotApplicable => {}
    }
    warnings.extend(edge_mounted_warnings);

    let mut body = json!({
        "verdict": verdict,
        "score": score,
        "outline_missing": matches!(outline_shape, OutlineShape::Missing),
        "outline_unproven": matches!(outline_shape, OutlineShape::Unproven { .. }),
        "outline_shape": match outline_shape {
            OutlineShape::Rectangular { .. } => "rectangular",
            OutlineShape::Unproven { .. } => "unproven",
            OutlineShape::Missing => "missing",
        },
        "outline_source": outline_source,
        "outline_owners": owners
            .iter()
            .map(|owner| json!({
                "reference": owner.reference,
                "electrical_pads": owner.electrical_pads,
                "primitives": owner.primitives,
                // What its graphics are in the outline read; a refused read
                // knows only KiCad's per-footprint hole rule.
                "role": if owner.draws_external {
                    Some("outline")
                } else if owner.cutouts_only || outline_source.is_some() {
                    Some("cutout")
                } else {
                    None
                },
                "scored": !outline_carriers.contains(&owner),
            }))
            .collect::<Vec<_>>(),
        "outline_contours": contours
            .iter()
            .map(|contour| json!({
                "role": match contour.role {
                    ContourRole::External => "external",
                    ContourRole::Cutout => "cutout",
                },
                "references": contour
                    .owners
                    .iter()
                    .map(|&index| owners[index].reference.as_deref())
                    .collect::<Vec<_>>(),
                "primitives": contour.primitives,
                "bbox": {
                    "x_min": round6(contour.bbox.0),
                    "y_min": round6(contour.bbox.1),
                    "x_max": round6(contour.bbox.2),
                    "y_max": round6(contour.bbox.3),
                },
            }))
            .collect::<Vec<_>>(),
        "warnings": warnings,
        "hard_failures": hard_failures,
        "deductions": deductions,
        "edge_mounted": edge_mounted_reports,
        "connector_edges": connector_edges,
        "uncoupled_caps": uncoupled_caps,
        "unproven_decoupling_caps": unproven_decoupling_caps
            .iter()
            .map(|cap| json!({
                "reference": cap.cap,
                "value": cap.value,
                "reason": cap.reason,
            }))
            .collect::<Vec<_>>(),
        "decoupling_associations": decoupling_associations
            .iter()
            .map(|association| {
                let mut row = json!({
                    "reference": association.cap,
                    "value": association.value,
                    "ic": association.ic,
                    "qualifying_net": association.qualifying_net,
                    "net_reference_count": association.net_reference_count,
                    "distance_mm": round3(association.distance_mm),
                    "limit_mm": association.limit_mm,
                    "status": association.status,
                });
                if let Some(pin) = pins.get(association.cap.as_str()) {
                    row["pin_number"] = json!(pin.pad.pad_number);
                }
                row
            })
            .collect::<Vec<_>>(),
        "interface_filter_caps": interface_filter_caps
            .iter()
            .map(|f| json!({
                "reference": f.cap,
                "value": f.value,
                "connector": f.connector,
                "connector_distance_mm": round3(f.distance_mm),
                "limit_mm": f.limit_mm,
            }))
            .collect::<Vec<_>>(),
        "footprints_scored": scored,
        "footprints_skipped": skipped,
        "source": source,
    });
    board_source::provenance(&mut body, json!({ "placement": domain_source }), evidence);
    Ok(CallToolResult::json(&body))
}

// ─── Shared plumbing for the placers ─────────────────────────────────────────

/// Score arbitrary board CONTENT by round-tripping through the scoring
/// handler on a temp file — one scoring implementation, zero drift between
/// "the score tool" and "the score a placer reports".
async fn score_of_content(ctx: &ToolContext, content: &str) -> anyhow::Result<serde_json::Value> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plan.kicad_pcb");
    std::fs::write(&path, content)?;
    let result = handle_score_placement(
        &json!({ "board": path.to_string_lossy(), "board_source": "saved" }),
        ctx,
    )
    .await?;
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        anyhow::bail!("score returned non-text content");
    };
    if result.is_error {
        anyhow::bail!("score_placement failed on planned content: {text}");
    }
    Ok(serde_json::from_str(text)?)
}

/// Refuse to plan against an outline whose containment cannot be proven
/// (#594): `Unproven` covers concave, notched, rounded, rotated, or
/// multi-boundary Edge.Cuts geometry, where a bbox-only planner could place
/// a part inside the bbox but outside the true board shape. Refuses
/// regardless of `dry_run`/`apply` — a "preview" that claims containment it
/// cannot prove is exactly the false-authority problem, not a safe subset of
/// it. One shared helper so every placement planner agrees on the wording.
fn outline_unproven_refusal(operation: &str, bbox: (f64, f64, f64, f64)) -> CallToolResult {
    let (x0, y0, x1, y1) = bbox;
    let reasons = vec![format!(
        "the board outline is not provably an axis-aligned rectangle (advisory bbox \
         ({x0}, {y0})..({x1}, {y1})) — automated layout cannot prove a planned position is \
         inside a concave, notched, rounded, rotated, or multi-boundary board shape; use KiCad \
         DRC to validate the saved board, and make small explicit single-part moves instead"
    )];
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons: reasons.clone(),
        },
        format!(
            "{operation} refuses to plan against an unproven outline: {}",
            reasons.join("; ")
        ),
    )
}

fn outline_missing_refusal(operation: &str) -> CallToolResult {
    let reason = "No usable board-level Edge.Cuts outline was found. These planners only read \
        board-level graphics from the saved board. For a footprint-owned outline, use explicit \
        move_component calls and validate with KiCad DRC. If the board has no outline at all, use \
        set_board_size to add an axis-aligned rectangle. If set_board_size returns source: \"ipc\", \
        save the board with save_project before rerunning the planner. Repair existing board-level \
        geometry before retrying if a rectangular outline is appropriate for the design.";
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons: vec![reason.into()],
        },
        format!("{operation} refused to plan. {reason}"),
    )
}

/// Apply Set placements to board content via the SAME transform the closed-
/// board move tools use, by way of a temp file — the plan preview and the
/// real apply cannot disagree, because they are the same code.
fn apply_placements_to_content(
    content: &str,
    placements: &[copperpour_ipc::types::IpcFootprintPlacement],
) -> anyhow::Result<String> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("plan.kicad_pcb");
    std::fs::write(&path, content)?;
    if let Err(error) = super::pcb_components::update_closed_board_footprints(&path, placements) {
        anyhow::bail!(
            "planned placement does not apply: {:?}",
            error.into_result(&path)
        );
    }
    Ok(std::fs::read_to_string(&path)?)
}

// ─── place_decoupling_caps ───────────────────────────────────────────────────

async fn handle_place_decoupling(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let ic_reference = match crate::tools::require_str(args, "ic_reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    // An empty reference names no footprint, though a board can hold some (#1926).
    if ic_reference.is_empty() {
        return Ok(invalid_arg("ic_reference", "must not be empty"));
    }
    // No inference: the caller names exactly which capacitors to place. A
    // shared net — GND above all — is not evidence of which IC a cap
    // decouples, so this tool no longer discovers candidates itself (#596).
    let requested_refs: Vec<String> = match args["capacitor_references"].as_array() {
        Some(refs) if !refs.is_empty() => {
            match refs.iter().map(|v| v.as_str()).collect::<Option<Vec<_>>>() {
                Some(strs) => strs.into_iter().map(str::to_string).collect(),
                None => {
                    return Ok(CallToolResult::error_kind(
                        ToolErrorKind::InvalidArgument {
                            field: "capacitor_references".into(),
                            reason: "every entry must be a string".into(),
                        },
                        "Argument 'capacitor_references' must be an array of strings",
                    ));
                }
            }
        }
        _ => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "capacitor_references".into(),
                    reason: "required, a non-empty array of exact capacitor references".into(),
                },
                "Argument 'capacitor_references' is required and must name at least one \
                 capacitor",
            ));
        }
    };
    if let Some(index) = requested_refs.iter().position(String::is_empty) {
        return Ok(invalid_arg(
            &format!("capacitor_references[{index}]"),
            "must not be empty",
        ));
    }
    let side = args["side"].as_str().unwrap_or("auto");
    if !["auto", "left", "right", "top", "bottom"].contains(&side) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "side".into(),
                reason: "must be auto|left|right|top|bottom".into(),
            },
            "Argument 'side' must be one of auto, left, right, top, bottom",
        ));
    }
    let spacing = args["spacing_mm"].as_f64().unwrap_or(0.5);
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);

    let content = copperpour_sexp::writer::read_consistent(&board)?;
    let tree = copperpour_sexp::parse_sexp(&content)?;
    let scan = footprint_courtyards(&tree);
    let Some(ic) = scan
        .items
        .iter()
        .find(|c| c.reference.as_deref() == Some(ic_reference.as_str()))
    else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "ic_reference".into(),
                reason: format!("'{ic_reference}' is not on this board"),
            },
            format!("No footprint '{ic_reference}' on the board"),
        ));
    };
    let ic_bbox = ic.bbox;
    let (ic_cx, ic_cy) = bbox_center(ic_bbox);

    // Exact caller-supplied references are the design-intent boundary. Do not
    // second-guess them with a C* prefix or value-family heuristic: that would
    // reintroduce the inference this change removes. Refuse only references
    // that are absent or cannot supply the courtyard geometry this planner
    // mechanically requires, naming every bad reference before planning.
    let mut duplicates: BTreeSet<String> = BTreeSet::new();
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for r in &requested_refs {
        if !seen.insert(r.as_str()) {
            duplicates.insert(r.clone());
        }
    }
    if !duplicates.is_empty() {
        let listed = duplicates.iter().cloned().collect::<Vec<_>>().join(", ");
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "capacitor_references".into(),
                reason: format!("listed more than once: {listed}"),
            },
            format!(
                "Argument 'capacitor_references' lists the same reference more than once: {listed}"
            ),
        ));
    }
    let mut caps: Vec<&FootprintCourtyard> = Vec::with_capacity(requested_refs.len());
    let board_references = footprint_references(&tree);
    let mut bad_refs: Vec<String> = Vec::new();
    for r in &requested_refs {
        let found = scan
            .items
            .iter()
            .find(|c| c.reference.as_deref() == Some(r.as_str()));
        match found {
            Some(c) => caps.push(c),
            None if board_references.contains(r.as_str()) => {
                bad_refs.push(format!("{r} (no usable courtyard geometry)"));
            }
            None => bad_refs.push(format!("{r} (not on this board)")),
        }
    }
    if !bad_refs.is_empty() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "capacitor_references".into(),
                reason: bad_refs.join("; "),
            },
            format!(
                "Argument 'capacitor_references' names references that cannot be placed: {}",
                bad_refs.join("; ")
            ),
        ));
    }
    // Row order is deterministic regardless of the order the caller listed
    // references in.
    caps.sort_by_key(|c| c.reference.clone());

    // The row: below the IC unless a side is given ("auto" picks bottom —
    // deterministic beats clever until a placer judge says otherwise).
    let resolved_side = if side == "auto" { "bottom" } else { side };
    let widths: Vec<(f64, f64)> = caps
        .iter()
        .map(|c| (c.bbox.2 - c.bbox.0, c.bbox.3 - c.bbox.1))
        .collect();
    let row_span: f64 =
        widths.iter().map(|(w, _)| w).sum::<f64>() + spacing * (caps.len() as f64 - 1.0);

    let outline_shape = board_outline_shape(&tree);
    let outline = match outline_shape {
        OutlineShape::Rectangular { bbox } => Some(bbox),
        OutlineShape::Unproven { .. } | OutlineShape::Missing => None,
    };
    let mut applicability = PlanApplicability::new();
    if matches!(outline_shape, OutlineShape::Unproven { .. }) {
        applicability.block("the board outline is unproven; bounding-box containment cannot authorize capacitor placement; use small explicit moves and KiCad validation");
    }

    let mut placements = Vec::new();
    let mut planned_moves = Vec::new();
    let mut cursor = -row_span / 2.0;
    for (cap, (w, h)) in caps.iter().zip(&widths) {
        let center_along = cursor + w / 2.0;
        cursor += w + spacing;
        let (tx, ty) = match resolved_side {
            "bottom" => (ic_cx + center_along, ic_bbox.3 + spacing + h / 2.0),
            "top" => (ic_cx + center_along, ic_bbox.1 - spacing - h / 2.0),
            "left" => (ic_bbox.0 - spacing - w / 2.0, ic_cy + center_along),
            _ => (ic_bbox.2 + spacing + w / 2.0, ic_cy + center_along),
        };
        // The move sets the ROOT anchor; correct for anchor-vs-bbox-center
        // offset so the courtyard lands where planned.
        let (bcx, bcy) = bbox_center(cap.bbox);
        let (ax, ay) = cap.at;
        let target = (tx + (ax - bcx), ty + (ay - bcy));
        let reference = cap.reference.clone().expect("filtered on reference");

        // A planned target the caller cannot see land outside the board is
        // exactly the failure mode #596 reported — refuse rather than
        // silently execute it.
        if let Some((ox0, oy0, ox1, oy1)) = outline {
            let (bx0, by0, bx1, by1) = (tx - w / 2.0, ty - h / 2.0, tx + w / 2.0, ty + h / 2.0);
            if bx0 < ox0 || by0 < oy0 || bx1 > ox1 || by1 > oy1 {
                applicability.block(format!(
                    "{reference} plans to ({}, {}), outside the board outline \
                     ({ox0}, {oy0})..({ox1}, {oy1})",
                    round3(tx),
                    round3(ty),
                ));
            }
        }

        placements.push(copperpour_ipc::types::IpcFootprintPlacement {
            reference: reference.clone(),
            x: (target.0 * 1e3).round() / 1e3,
            y: (target.1 * 1e3).round() / 1e3,
            rotation: cap.rotation_deg,
        });
        planned_moves.push(json!({
            "reference": reference,
            "from": { "x": round3(ax), "y": round3(ay) },
            "to": { "x": round3(target.0), "y": round3(target.1) },
        }));
    }

    let score_before = score_of_content(ctx, &content).await?;
    let planned_content = apply_placements_to_content(&content, &placements)?;
    let score_after = score_of_content(ctx, &planned_content).await?;

    // A plan that does not improve the board is not useful to apply, even
    // when nothing about it is unsafe on its own — the caller should decide
    // deliberately, not have a no-op (or a regression) applied silently.
    let (before_num, after_num) = (
        score_before["score"].as_i64().unwrap_or(i64::MIN),
        score_after["score"].as_i64().unwrap_or(i64::MIN),
    );
    if after_num <= before_num {
        applicability.block(format!(
            "the plan does not improve the score ({before_num} \u{2192} {after_num})"
        ));
    }
    if score_after["verdict"] == "hard_fail" && score_before["verdict"] != "hard_fail" {
        applicability.block(format!(
            "the plan introduces a hard failure the board did not have \
             (verdict {} \u{2192} hard_fail)",
            score_before["verdict"],
        ));
    }
    let (plan_status, blocking_reasons) = applicability.to_json();

    if dry_run {
        return Ok(CallToolResult::json(&json!({
            "dry_run": true,
            "ic_reference": ic_reference,
            "side": resolved_side,
            "plan_status": plan_status,
            "blocking_reasons": blocking_reasons,
            "planned_moves": planned_moves,
            "score_before": score_before["score"],
            "score_after_plan": score_after["score"],
            "verdict_after_plan": score_after["verdict"],
        })));
    }

    if applicability.is_blocked() {
        let reasons = applicability.blocking_reasons().to_vec();
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "place_decoupling_caps".into(),
                reasons: reasons.clone(),
            },
            format!(
                "place_decoupling_caps refuses to apply a blocked plan: {}",
                reasons.join("; ")
            ),
        ));
    }

    // Applying: never edit a board a live KiCad holds open.
    if let Some(refusal) =
        super::pcb_board::refuse_if_board_open_in_kicad(ctx, &board, "place_decoupling_caps")
            .await?
    {
        return Ok(refusal);
    }
    let applied = match super::pcb_components::update_closed_board_footprints(&board, &placements) {
        Ok(applied) => applied,
        Err(error) => return error.into_result(&board),
    };
    let written = copperpour_sexp::writer::read_consistent(&board)?;
    let score_written = score_of_content(ctx, &written).await?;
    Ok(CallToolResult::json(&json!({
        "dry_run": false,
        "ic_reference": ic_reference,
        "side": resolved_side,
        "plan_status": plan_status,
        "blocking_reasons": blocking_reasons,
        "applied": applied.iter().map(|p| json!({
            "reference": p.reference, "x": p.x, "y": p.y, "rotation": p.rotation
        })).collect::<Vec<_>>(),
        "score_before": score_before["score"],
        "score_after": score_written["score"],
        "verdict_after": score_written["verdict"],
    })))
}

// ─── plan_bga_fanout ─────────────────────────────────────────────────────────

async fn handle_bga_fanout(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let reference = match crate::tools::require_str(args, "reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    // An empty one would pool the pads of every footprint without a reference.
    if reference.is_empty() {
        return Ok(invalid_arg("reference", "must not be empty"));
    }
    let strategy = args["strategy"].as_str().unwrap_or("dogbone");
    if !["dogbone", "inline"].contains(&strategy) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "strategy".into(),
                reason: "must be dogbone or inline".into(),
            },
            "Argument 'strategy' must be dogbone or inline",
        ));
    }
    let apply = args["apply"].as_bool().unwrap_or(false);

    let content = copperpour_sexp::writer::read_consistent(&board)?;
    let tree = copperpour_sexp::parse_sexp(&content)?;
    let index = PcbConnectivityIndex::build(&tree);

    // Every pad of the named footprint, with its net where one exists.
    let mut pads: Vec<(String, (f64, f64), Option<String>)> = Vec::new();
    for net in index.nets() {
        for pad in index.pads_of_net(net) {
            if pad.reference == reference {
                pads.push((pad.pad_number.clone(), pad.at, Some(net.to_string())));
            }
        }
    }
    for pad in index.pads_without_net() {
        if pad.reference == reference {
            pads.push((pad.pad_number.clone(), pad.at, None));
        }
    }
    if pads.is_empty() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "reference".into(),
                reason: format!("'{reference}' has no pads on this board"),
            },
            format!("No footprint '{reference}' with pads on the board"),
        ));
    }
    pads.sort_by(|a, b| a.0.cmp(&b.0));

    // Detect the grid pitch from the pad coordinates themselves.
    let pitch = match detect_grid_pitch(&pads) {
        Some(p) => p,
        None => {
            let reason = format!("{reference}'s pads do not form a regular grid");
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "reference".into(),
                    reason: reason.clone(),
                },
                format!("{reason}. Choose a footprint with a regular BGA-style pad array."),
            ));
        }
    };
    let track_width = if pitch <= 0.65 { 0.1 } else { 0.15 };
    let (via_pad, via_drill) = (0.45, 0.2);

    // Grid membership: map each pad to (col, row); outer ring = touching the
    // grid's perimeter; inner pads get vias.
    let xs = sorted_unique(pads.iter().map(|p| p.1.0));
    let ys = sorted_unique(pads.iter().map(|p| p.1.1));
    let col_of = |x: f64| xs.iter().position(|v| (v - x).abs() < pitch / 4.0);
    let row_of = |y: f64| ys.iter().position(|v| (v - y).abs() < pitch / 4.0);
    let (cx, cy) = (
        pads.iter().map(|p| p.1.0).sum::<f64>() / pads.len() as f64,
        pads.iter().map(|p| p.1.1).sum::<f64>() / pads.len() as f64,
    );

    let mut vias = Vec::new();
    let mut stubs = Vec::new();
    let mut outer = 0usize;
    for (number, (px, py), net) in &pads {
        let (Some(col), Some(row)) = (col_of(*px), row_of(*py)) else {
            continue;
        };
        let is_outer = col == 0 || col == xs.len() - 1 || row == 0 || row == ys.len() - 1;
        if is_outer {
            outer += 1;
            continue;
        }
        let offset = pitch * 0.55;
        let (vx, vy) = match strategy {
            "dogbone" => {
                // Diagonal outward by quadrant relative to the pad-array
                // center; |offset| = 0.55 * pitch.
                let d = offset / std::f64::consts::SQRT_2;
                (px + d * (px - cx).signum(), py + d * (py - cy).signum())
            }
            _ => (px + pitch * (px - cx).signum(), *py),
        };
        let net_name = net.clone().unwrap_or_default();
        vias.push(json!({
            "pad": number,
            "x": round3(vx),
            "y": round3(vy),
            "net": net_name,
        }));
        stubs.push(json!({
            "pad": number,
            "from": { "x": round3(*px), "y": round3(*py) },
            "to": { "x": round3(vx), "y": round3(vy) },
            "net": net_name,
        }));
    }

    let plan = json!({
        "reference": reference,
        "strategy": strategy,
        "pitch_detected_mm": round3(pitch),
        "track_width_mm": track_width,
        "via_pad_mm": via_pad,
        "via_drill_mm": via_drill,
        "pads_total": pads.len(),
        "pads_outer_ring": outer,
        "vias": vias,
        "stubs": stubs,
    });

    if !apply {
        return Ok(CallToolResult::json(&plan));
    }

    // Apply is live-IPC-only: one commit, one undo step, and KiCad itself
    // adjudicates every element.
    let net_stubs: Vec<(String, f64, f64, f64, f64)> = stubs
        .iter()
        .map(|s| {
            (
                s["net"].as_str().unwrap_or_default().to_string(),
                s["from"]["x"].as_f64().expect("planned"),
                s["from"]["y"].as_f64().expect("planned"),
                s["to"]["x"].as_f64().expect("planned"),
                s["to"]["y"].as_f64().expect("planned"),
            )
        })
        .collect();
    let via_list: Vec<(String, f64, f64)> = vias
        .iter()
        .map(|v| {
            (
                v["net"].as_str().unwrap_or_default().to_string(),
                v["x"].as_f64().expect("planned"),
                v["y"].as_f64().expect("planned"),
            )
        })
        .collect();
    let planned: Vec<_> = stubs
        .iter()
        .zip(&net_stubs)
        .zip(&via_list)
        .flat_map(|((stub, (net, x1, y1, x2, y2)), (via_net, x, y))| {
            let of_pad =
                |item: &str| format!("{item} of pad {}", stub["pad"].as_str().unwrap_or("?"));
            let ends = (*x1, *y1, *x2, *y2);
            [
                pcb_routing::planned_track(&of_pad("stub"), ends, track_width, "F.Cu", net),
                pcb_routing::planned_via(&of_pad("via"), (*x, *y), via_pad, via_net),
            ]
        })
        .collect();
    let created = match super::with_bound_board_ipc_classified(ctx, &board, move |c, document| {
        if let Some(refusal) =
            pcb_routing::other_net_refusal(c, &document, "plan_bga_fanout", &planned)?
        {
            return Ok(Err(refusal));
        }
        c.apply_fanout(
            document,
            &net_stubs,
            &via_list,
            "F.Cu",
            track_width,
            via_drill,
            via_pad,
        )
        .map(Ok)
    })
    .await?
    {
        Ok(super::BoardBinding::Bound(Ok(created))) => created,
        Ok(super::BoardBinding::Bound(Err(refusal))) => return Ok(refusal),
        Ok(super::BoardBinding::Unserved { absence, message }) => {
            return Ok(super::ipc_unserved_result(absence, &message));
        }
        Err(failure) => return Ok(super::ipc_failure_result(failure)),
    };
    let created =
        match pcb_routing::written("plan_bga_fanout", created, pcb_routing::NEW_COPPER_UNDONE) {
            Ok(created) => created,
            Err(refusal) => return Ok(refusal),
        };
    let mut response = plan;
    response["applied"] = json!(true);
    response["items_created"] = json!(created.len());
    Ok(CallToolResult::json(&response))
}

// ─── auto_place_from_schematic ───────────────────────────────────────────────

async fn handle_auto_place(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let margin = args["margin_mm"].as_f64().unwrap_or(2.0);
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);
    let held_by_caller: BTreeSet<String> = args["locked"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let content = copperpour_sexp::writer::read_consistent(&board)?;
    let tree = copperpour_sexp::parse_sexp(&content)?;
    let scan = footprint_courtyards(&tree);
    let index = PcbConnectivityIndex::build(&tree);
    let outline = match board_outline_shape(&tree) {
        OutlineShape::Rectangular { bbox } => bbox,
        OutlineShape::Unproven { bbox } => {
            return Ok(outline_unproven_refusal("auto_place_from_schematic", bbox));
        }
        OutlineShape::Missing => {
            return Ok(outline_missing_refusal("auto_place_from_schematic"));
        }
    };

    // Union-find over references joined by shared nets.
    // A footprint KiCad has locked is one the user pinned deliberately. It is
    // an obstacle for this pass, never an input to it (#350) — and the caller
    // can hold more references without touching the board.
    let mut all: Vec<&FootprintCourtyard> = scan
        .items
        .iter()
        .filter(|c| c.reference.is_some())
        .collect();
    all.sort_by_key(|c| c.reference.clone());
    let is_held = |c: &FootprintCourtyard| {
        c.locked
            || c.reference
                .as_deref()
                .is_some_and(|r| held_by_caller.contains(r))
    };
    let held: Vec<&FootprintCourtyard> = all.iter().copied().filter(|c| is_held(c)).collect();
    let parts: Vec<&FootprintCourtyard> = all.iter().copied().filter(|c| !is_held(c)).collect();
    let ref_index: HashMap<&str, usize> = parts
        .iter()
        .enumerate()
        .map(|(i, c)| (c.reference.as_deref().expect("filtered"), i))
        .collect();
    let mut parent: Vec<usize> = (0..parts.len()).collect();
    fn find(parent: &mut Vec<usize>, i: usize) -> usize {
        if parent[i] != i {
            let root = find(parent, parent[i]);
            parent[i] = root;
        }
        parent[i]
    }
    for net in index.nets() {
        let mut prev: Option<usize> = None;
        for pad in index.pads_of_net(net) {
            if let Some(&i) = ref_index.get(pad.reference.as_str()) {
                if let Some(p) = prev {
                    let (a, b) = (find(&mut parent, p), find(&mut parent, i));
                    parent[a.max(b)] = a.min(b);
                }
                prev = Some(i);
            }
        }
    }

    // Clusters in deterministic order: by smallest member reference.
    let mut clusters: std::collections::BTreeMap<usize, Vec<usize>> = Default::default();
    for i in 0..parts.len() {
        let root = find(&mut parent, i);
        clusters.entry(root).or_default().push(i);
    }

    // Lay each cluster as a near-square grid; clusters flow left-to-right,
    // wrapping when the outline width is exhausted. Parts within a cluster
    // descend by courtyard area so big parts anchor their group.
    const GRID: f64 = 1.27;
    let snap = |v: f64| (v / GRID).round() * GRID;
    let (ox0, oy0, ox1, _oy1) = outline;
    let mut placements = Vec::new();
    let mut moved_parts: Vec<&FootprintCourtyard> = Vec::new();
    let mut planned_moves = Vec::new();
    let mut cursor_x = ox0 + margin;
    let mut cursor_y = oy0 + margin;
    let mut row_height: f64 = 0.0;
    for members in clusters.values() {
        let mut ordered: Vec<&FootprintCourtyard> = members.iter().map(|&i| parts[i]).collect();
        ordered.sort_by(|a, b| {
            let area = |c: &FootprintCourtyard| (c.bbox.2 - c.bbox.0) * (c.bbox.3 - c.bbox.1);
            area(b)
                .total_cmp(&area(a))
                .then_with(|| a.reference.cmp(&b.reference))
        });
        let count = ordered.len() as f64;
        let cols = count.sqrt().ceil() as usize;

        // Cluster cell size: max part dims + margin padding per cell.
        let cell_w = ordered
            .iter()
            .map(|c| c.bbox.2 - c.bbox.0)
            .fold(0.0f64, f64::max)
            + margin;
        let cell_h = ordered
            .iter()
            .map(|c| c.bbox.3 - c.bbox.1)
            .fold(0.0f64, f64::max)
            + margin;
        let cluster_w = cell_w * cols as f64;
        let rows = ordered.len().div_ceil(cols);
        let cluster_h = cell_h * rows as f64;

        if cursor_x + cluster_w > ox1 - margin {
            cursor_x = ox0 + margin;
            cursor_y += row_height + margin;
            row_height = 0.0;
        }
        row_height = row_height.max(cluster_h);

        for (slot, part) in ordered.iter().enumerate() {
            let col = slot % cols;
            let row = slot / cols;
            let target_center = (
                cursor_x + cell_w * (col as f64 + 0.5),
                cursor_y + cell_h * (row as f64 + 0.5),
            );
            let (bcx, bcy) = bbox_center(part.bbox);
            let (ax, ay) = part.at;
            let target = (
                snap(target_center.0 + (ax - bcx)),
                snap(target_center.1 + (ay - bcy)),
            );
            let reference = part.reference.clone().expect("filtered");
            moved_parts.push(part);
            placements.push(copperpour_ipc::types::IpcFootprintPlacement {
                reference: reference.clone(),
                x: target.0,
                y: target.1,
                rotation: part.rotation_deg,
            });
            planned_moves.push(json!({
                "reference": reference,
                "from": { "x": round3(ax), "y": round3(ay) },
                "to": { "x": round3(target.0), "y": round3(target.1) },
            }));
        }
        cursor_x += cluster_w + margin;
    }

    // Held footprints are obstacles, so anything the grid drops on top of one
    // is nudged off it. Same spiral-on-grid resolution the force-directed pass
    // uses, for the same reason: deterministic by construction, no RNG.
    if !held.is_empty() {
        let obstacles: Vec<Obstacle> = held
            .iter()
            .map(|c| {
                (
                    bbox_center(c.bbox),
                    (c.bbox.2 - c.bbox.0, c.bbox.3 - c.bbox.1),
                    c.layer_side,
                )
            })
            .collect();
        let overlaps = |a: (f64, f64), sa: (f64, f64), b: (f64, f64), sb: (f64, f64)| {
            (a.0 - b.0).abs() < (sa.0 + sb.0) * 0.5 && (a.1 - b.1).abs() < (sa.1 + sb.1) * 0.5
        };
        for (slot, placement) in placements.iter_mut().enumerate() {
            let part = moved_parts[slot];
            let size = (part.bbox.2 - part.bbox.0, part.bbox.3 - part.bbox.1);
            let (bcx, bcy) = bbox_center(part.bbox);
            let (ax, ay) = part.at;
            // Courtyard centre implied by the anchor this plan is proposing.
            let centre_of = |anchor: (f64, f64)| (anchor.0 + (bcx - ax), anchor.1 + (bcy - ay));
            let hits = |anchor: (f64, f64)| {
                let c = centre_of(anchor);
                obstacles
                    .iter()
                    .any(|(oc, os, side)| *side == part.layer_side && overlaps(c, size, *oc, *os))
            };
            let mut anchor = (placement.x, placement.y);
            if hits(anchor) {
                'search: for ring in 1..400 {
                    let r = ring as f64 * GRID;
                    for (dx, dy) in [
                        (r, 0.0),
                        (0.0, r),
                        (-r, 0.0),
                        (0.0, -r),
                        (r, r),
                        (-r, r),
                        (r, -r),
                        (-r, -r),
                    ] {
                        let candidate = (snap(anchor.0 + dx), snap(anchor.1 + dy));
                        if !hits(candidate) {
                            anchor = candidate;
                            break 'search;
                        }
                    }
                }
            }
            placement.x = anchor.0;
            placement.y = anchor.1;
            planned_moves[slot]["to"] = json!({ "x": round3(anchor.0), "y": round3(anchor.1) });
        }
    }

    let score_before = score_of_content(ctx, &content).await?;
    let planned_content = apply_placements_to_content(&content, &placements)?;
    let score_after = score_of_content(ctx, &planned_content).await?;
    let mut applicability = PlanApplicability::new();
    applicability.block(
        "autonomous whole-board mutation is retired; inspect this diagnostic plan, then use bounded explicit move_component calls with exact-board readback",
    );
    let (plan_status, blocking_reasons) = applicability.to_json();

    let cluster_report: Vec<serde_json::Value> = clusters
        .values()
        .map(|members| {
            json!(
                members
                    .iter()
                    .map(|&i| parts[i].reference.as_deref().expect("filtered"))
                    .collect::<Vec<_>>()
            )
        })
        .collect();

    // Say what was refused, not just what moved: a caller who expected a part
    // to be relocated needs to see that it was held, and why.
    let held_report: Vec<serde_json::Value> = held
        .iter()
        .map(|c| {
            json!({
                "reference": c.reference.as_deref().unwrap_or_default(),
                "reason": if c.locked { "locked in kicad" } else { "listed in locked" },
            })
        })
        .collect();

    if dry_run {
        return Ok(CallToolResult::json(&json!({
            "dry_run": true,
            "applied": false,
            "note": "a starting point for refinement, not a final layout",
            "source": "saved_file",
            "plan_status": plan_status,
            "blocking_reasons": blocking_reasons,
            "clusters": cluster_report,
            "planned_moves": planned_moves,
            "held": held_report.clone(),
            "score_before": score_before["score"],
            "score_after_plan": score_after["score"],
            "verdict_after_plan": score_after["verdict"],
        })));
    }

    let reasons = applicability.blocking_reasons().to_vec();
    Ok(CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "auto_place_from_schematic".into(),
            reasons: reasons.clone(),
        },
        format!(
            "auto_place_from_schematic refuses to apply a blocked plan: {}",
            reasons.join("; ")
        ),
    ))
}

// ─── refine_placement_force_directed ─────────────────────────────────────────

/// Ported spring-embedder constants (attributed in THIRD_PARTY.md).
const FD_K_SPRING: f64 = 0.4;
const FD_K_REPEL: f64 = 80.0;
const FD_K_WALL: f64 = 5.0;
const FD_DAMPING: f64 = 0.85;
const FD_MIN_DIST: f64 = 0.5;
const FD_GRID_MM: f64 = 0.5;
const FD_PATIENCE: usize = 4;

fn net_weight(net: &str) -> f64 {
    let upper = net.to_ascii_uppercase();
    if upper.is_empty() || upper == "NC" || upper.starts_with("UNCONNECTED") {
        0.0
    } else if upper.ends_with("_P") || upper.ends_with("_N") {
        5.0
    } else if ["GND", "GNDA", "GNDD", "VCC", "VDD", "VSS"].contains(&upper.as_str())
        || upper.starts_with('+')
        || upper.starts_with('-')
    {
        3.0
    } else {
        1.0
    }
}

#[derive(Debug)]
struct ForceMoveSafety {
    reference: String,
    displacement_mm: f64,
    inside_outline: bool,
    target_anchor: (f64, f64),
}

fn force_directed_applicability(
    max_displacement_mm: Option<f64>,
    converged: bool,
    iterations_run: usize,
    score_before: i64,
    score_after: i64,
    verdict_after: &str,
    moves: &[ForceMoveSafety],
) -> PlanApplicability {
    let mut applicability = PlanApplicability::new();
    if max_displacement_mm.is_none() {
        applicability
            .block("max_displacement_mm is required before this deprecated planner can apply");
    }
    for planned in moves {
        if max_displacement_mm.is_some_and(|limit| planned.displacement_mm > limit) {
            let limit = max_displacement_mm.expect("checked as some");
            applicability.block(format!(
                "{} plans a {} mm displacement, exceeding max_displacement_mm {limit}",
                planned.reference,
                round3(planned.displacement_mm),
            ));
        }
        if !planned.inside_outline {
            applicability.block(format!(
                "{} plans outside the board outline at ({}, {})",
                planned.reference,
                round3(planned.target_anchor.0),
                round3(planned.target_anchor.1),
            ));
        }
    }
    if !converged {
        applicability.block(format!(
            "the plan did not converge within {iterations_run} iterations"
        ));
    }
    if score_after <= score_before {
        applicability.block(format!(
            "the plan does not improve the score ({score_before} → {score_after})"
        ));
    }
    if verdict_after == "hard_fail" {
        applicability.block("the planned placement has a hard-fail verdict");
    }
    applicability
}

async fn handle_force_directed(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let iterations = args["iterations"].as_u64().unwrap_or(300).min(10_000) as usize;
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);
    let max_displacement_mm = match opt_positive_f64(args, "max_displacement_mm") {
        Ok(limit) => limit,
        Err(error) => return Ok(error),
    };
    let locked: BTreeSet<String> = args["locked"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let selected: Option<BTreeSet<String>> = args["references"].as_array().map(|a| {
        a.iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect()
    });
    if let Some(index) = args["references"]
        .as_array()
        .and_then(|a| a.iter().position(|v| v.as_str() == Some("")))
    {
        return Ok(invalid_arg(
            &format!("references[{index}]"),
            "must not be empty",
        ));
    }

    let content = copperpour_sexp::writer::read_consistent(&board)?;
    let tree = copperpour_sexp::parse_sexp(&content)?;
    let scan = footprint_courtyards(&tree);
    let index = PcbConnectivityIndex::build(&tree);
    let (ox0, oy0, ox1, oy1) = match board_outline_shape(&tree) {
        OutlineShape::Rectangular { bbox } => bbox,
        OutlineShape::Unproven { bbox } => {
            return Ok(outline_unproven_refusal(
                "refine_placement_force_directed",
                bbox,
            ));
        }
        OutlineShape::Missing => {
            return Ok(outline_missing_refusal("refine_placement_force_directed"));
        }
    };
    let (board_w, board_h) = (ox1 - ox0, oy1 - oy0);

    // Deterministic ordering is the whole determinism story: parts sorted by
    // reference, nets walked in the index's sorted order, no RNG, no clocks.
    let mut parts: Vec<&FootprintCourtyard> = scan
        .items
        .iter()
        .filter(|c| c.reference.is_some())
        .collect();
    parts.sort_by_key(|c| c.reference.clone());
    let ref_of = |i: usize| parts[i].reference.as_deref().expect("filtered");
    // Three ways a part is immovable, and KiCad's own lock is the one the
    // caller should not have to restate: a footprint the user pinned in the
    // editor must never be relocated by an automated pass (#350).
    let movable = |i: usize| {
        let name = ref_of(i);
        !parts[i].locked
            && !locked.contains(name)
            && selected.as_ref().map(|s| s.contains(name)).unwrap_or(true)
    };

    // Spring graph: accumulated weight per part pair sharing nets.
    let ref_index: HashMap<&str, usize> = parts
        .iter()
        .enumerate()
        .map(|(i, c)| (c.reference.as_deref().expect("filtered"), i))
        .collect();
    let mut springs: HashMap<(usize, usize), f64> = HashMap::new();
    for net in index.nets() {
        let weight = net_weight(net);
        if weight == 0.0 {
            continue;
        }
        let members: Vec<usize> = index
            .pads_of_net(net)
            .iter()
            .filter_map(|p| ref_index.get(p.reference.as_str()).copied())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        for (ai, &a) in members.iter().enumerate() {
            for &b in &members[ai + 1..] {
                *springs.entry((a.min(b), a.max(b))).or_insert(0.0) += weight;
            }
        }
    }

    let mut pos: Vec<(f64, f64)> = parts.iter().map(|c| bbox_center(c.bbox)).collect();
    let sizes: Vec<(f64, f64)> = parts
        .iter()
        .map(|c| (c.bbox.2 - c.bbox.0, c.bbox.3 - c.bbox.1))
        .collect();
    let mut vel: Vec<(f64, f64)> = vec![(0.0, 0.0); parts.len()];
    let step = board_w.min(board_h) * 0.05;
    let snap = |v: f64| (v / FD_GRID_MM).round() * FD_GRID_MM;

    let mut last_snapshot: Vec<(f64, f64)> = Vec::new();
    let mut stable = 0usize;
    let mut iterations_run = 0usize;
    let mut converged = false;
    for iteration in 0..iterations {
        iterations_run = iteration + 1;
        let temperature = step * (1.0 - iteration as f64 / iterations as f64) + 0.1;
        let mut force: Vec<(f64, f64)> = vec![(0.0, 0.0); parts.len()];

        // Pairwise repulsion, boosted sharply inside the clearance ring.
        for i in 0..parts.len() {
            for j in (i + 1)..parts.len() {
                let dx = pos[i].0 - pos[j].0;
                let dy = pos[i].1 - pos[j].1;
                let dist = dx.hypot(dy).max(FD_MIN_DIST);
                let min_clear = (sizes[i].0 + sizes[j].0) * 0.5 + 1.0;
                let mut k = FD_K_REPEL;
                if dist < min_clear {
                    k *= (min_clear / dist).powi(2);
                }
                let magnitude = k / (dist * dist);
                let (ux, uy) = (dx / dist, dy / dist);
                force[i].0 += ux * magnitude;
                force[i].1 += uy * magnitude;
                force[j].0 -= ux * magnitude;
                force[j].1 -= uy * magnitude;
            }
        }
        // Spring attraction along shared nets.
        for (&(a, b), &weight) in springs.iter().collect::<std::collections::BTreeMap<_, _>>() {
            let dx = pos[b].0 - pos[a].0;
            let dy = pos[b].1 - pos[a].1;
            let dist = dx.hypot(dy).max(FD_MIN_DIST);
            let magnitude = FD_K_SPRING * weight * dist;
            let (ux, uy) = (dx / dist, dy / dist);
            force[a].0 += ux * magnitude;
            force[a].1 += uy * magnitude;
            force[b].0 -= ux * magnitude;
            force[b].1 -= uy * magnitude;
        }
        // Walls push inward.
        for i in 0..parts.len() {
            force[i].0 += FD_K_WALL / (pos[i].0 - ox0).max(0.01);
            force[i].0 -= FD_K_WALL / (ox1 - pos[i].0).max(0.01);
            force[i].1 += FD_K_WALL / (pos[i].1 - oy0).max(0.01);
            force[i].1 -= FD_K_WALL / (oy1 - pos[i].1).max(0.01);
        }

        // Integrate: damped velocity clamped to the cooling temperature;
        // locked/unselected parts exert force but never move.
        for i in 0..parts.len() {
            if !movable(i) {
                vel[i] = (0.0, 0.0);
                continue;
            }
            vel[i].0 = (vel[i].0 + force[i].0) * FD_DAMPING;
            vel[i].1 = (vel[i].1 + force[i].1) * FD_DAMPING;
            let speed = vel[i].0.hypot(vel[i].1);
            if speed > temperature {
                let scale = temperature / speed;
                vel[i].0 *= scale;
                vel[i].1 *= scale;
            }
            pos[i].0 = (pos[i].0 + vel[i].0).clamp(ox0 + sizes[i].0 / 2.0, ox1 - sizes[i].0 / 2.0);
            pos[i].1 = (pos[i].1 + vel[i].1).clamp(oy0 + sizes[i].1 / 2.0, oy1 - sizes[i].1 / 2.0);
        }

        // Convergence: the SNAPPED layout unchanged for `patience` rounds.
        let snapshot: Vec<(f64, f64)> = pos.iter().map(|p| (snap(p.0), snap(p.1))).collect();
        if snapshot == last_snapshot {
            stable += 1;
            if stable >= FD_PATIENCE {
                converged = true;
                break;
            }
        } else {
            stable = 0;
            last_snapshot = snapshot;
        }
    }

    // Collision resolution: forces cluster connected parts, but nothing in
    // the physics forbids courtyard overlap — the reference resolved
    // candidate positions against collisions every step, and without that
    // pass the springs simply crush a net's members into one spot. Walk the
    // parts in sorted order; any part overlapping an already-settled one
    // spirals outward on the snap grid to the nearest free cell —
    // deterministic by construction.
    let overlaps = |a: (f64, f64), sa: (f64, f64), b: (f64, f64), sb: (f64, f64)| {
        (a.0 - b.0).abs() < (sa.0 + sb.0) * 0.5 && (a.1 - b.1).abs() < (sa.1 + sb.1) * 0.5
    };
    // Immovable parts are obstacles from the start — settle them all before
    // any movable part looks for a free cell, or a cap processed earlier in
    // reference order would never see the locked IC it is about to overlap.
    let mut settled: Vec<usize> = (0..parts.len()).filter(|&i| !movable(i)).collect();
    for i in 0..parts.len() {
        if !movable(i) {
            continue;
        }
        pos[i] = (snap(pos[i].0), snap(pos[i].1));
        let collides = |p: (f64, f64), settled: &[usize], pos: &[(f64, f64)]| {
            settled.iter().any(|&j| {
                parts[j].layer_side == parts[i].layer_side
                    && overlaps(p, sizes[i], pos[j], sizes[j])
            })
        };
        if collides(pos[i], &settled, &pos) {
            'search: for ring in 1..200 {
                let r = ring as f64 * FD_GRID_MM;
                for (dx, dy) in [
                    (r, 0.0),
                    (0.0, r),
                    (-r, 0.0),
                    (0.0, -r),
                    (r, r),
                    (-r, r),
                    (r, -r),
                    (-r, -r),
                ] {
                    let candidate = (
                        (pos[i].0 + dx).clamp(ox0 + sizes[i].0 / 2.0, ox1 - sizes[i].0 / 2.0),
                        (pos[i].1 + dy).clamp(oy0 + sizes[i].1 / 2.0, oy1 - sizes[i].1 / 2.0),
                    );
                    if !collides(candidate, &settled, &pos) {
                        pos[i] = candidate;
                        break 'search;
                    }
                }
            }
        }
        settled.push(i);
    }

    // Final positions: snapped centers, translated back to root anchors.
    let mut placements = Vec::new();
    let mut planned_moves = Vec::new();
    let mut move_safety = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if !movable(i) {
            continue;
        }
        let (bcx, bcy) = bbox_center(part.bbox);
        let target = (snap(pos[i].0), snap(pos[i].1));
        if (target.0 - bcx).abs() < 1e-9 && (target.1 - bcy).abs() < 1e-9 {
            continue;
        }
        let (ax, ay) = part.at;
        let reference = part.reference.clone().expect("filtered");
        let target_anchor = (
            ((target.0 + (ax - bcx)) * 1e3).round() / 1e3,
            ((target.1 + (ay - bcy)) * 1e3).round() / 1e3,
        );
        let displacement_mm = (target_anchor.0 - ax).hypot(target_anchor.1 - ay);
        let inside_outline = !(target.0 - sizes[i].0 / 2.0 < ox0
            || target.1 - sizes[i].1 / 2.0 < oy0
            || target.0 + sizes[i].0 / 2.0 > ox1
            || target.1 + sizes[i].1 / 2.0 > oy1);
        move_safety.push(ForceMoveSafety {
            reference: reference.clone(),
            displacement_mm,
            inside_outline,
            target_anchor,
        });
        placements.push(copperpour_ipc::types::IpcFootprintPlacement {
            reference: reference.clone(),
            x: target_anchor.0,
            y: target_anchor.1,
            rotation: part.rotation_deg,
        });
        planned_moves.push(json!({
            "reference": reference,
            "from": { "x": round3(ax), "y": round3(ay) },
            "to": {
                "x": round3(target_anchor.0),
                "y": round3(target_anchor.1),
            },
            "displacement_mm": round3(displacement_mm),
        }));
    }

    let score_before = score_of_content(ctx, &content).await?;
    let planned_content = apply_placements_to_content(&content, &placements)?;
    let score_after = score_of_content(ctx, &planned_content).await?;

    let (before_num, after_num) = (
        score_before["score"].as_i64().unwrap_or(i64::MIN),
        score_after["score"].as_i64().unwrap_or(i64::MIN),
    );
    let applicability = force_directed_applicability(
        max_displacement_mm,
        converged,
        iterations_run,
        before_num,
        after_num,
        score_after["verdict"].as_str().unwrap_or("unavailable"),
        &move_safety,
    );
    let (plan_status, blocking_reasons) = applicability.to_json();

    if dry_run {
        return Ok(CallToolResult::json(&json!({
            "dry_run": true,
            "iterations_run": iterations_run,
            "converged": converged,
            "plan_status": plan_status,
            "blocking_reasons": blocking_reasons,
            "planned_moves": planned_moves,
            "score_before": score_before["score"],
            "score_after_plan": score_after["score"],
            "verdict_after_plan": score_after["verdict"],
        })));
    }

    if applicability.is_blocked() {
        let reasons = applicability.blocking_reasons().to_vec();
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: "refine_placement_force_directed".into(),
                reasons: reasons.clone(),
            },
            format!(
                "refine_placement_force_directed refuses to apply a blocked plan: {}",
                reasons.join("; ")
            ),
        ));
    }

    if let Some(refusal) = super::pcb_board::refuse_if_board_open_in_kicad(
        ctx,
        &board,
        "refine_placement_force_directed",
    )
    .await?
    {
        return Ok(refusal);
    }
    let applied = match super::pcb_components::update_closed_board_footprints(&board, &placements) {
        Ok(applied) => applied,
        Err(error) => return error.into_result(&board),
    };
    let written = copperpour_sexp::writer::read_consistent(&board)?;
    let score_written = score_of_content(ctx, &written).await?;
    Ok(CallToolResult::json(&json!({
        "dry_run": false,
        "iterations_run": iterations_run,
        "converged": converged,
        "plan_status": plan_status,
        "blocking_reasons": blocking_reasons,
        "applied_count": applied.len(),
        "score_before": score_before["score"],
        "score_after": score_written["score"],
        "verdict_after": score_written["verdict"],
    })))
}

/// The dominant nearest-neighbor spacing along both axes; None when the two
/// axes disagree or no regular spacing exists.
fn detect_grid_pitch(pads: &[(String, (f64, f64), Option<String>)]) -> Option<f64> {
    let step = |mut vals: Vec<f64>| -> Option<f64> {
        vals.sort_by(f64::total_cmp);
        vals.dedup_by(|a, b| (*a - *b).abs() < 0.02);
        let deltas: Vec<f64> = vals.windows(2).map(|w| w[1] - w[0]).collect();
        let min = deltas.iter().copied().min_by(f64::total_cmp)?;
        deltas
            .iter()
            .all(|d| (d / min - (d / min).round()).abs() < 0.05)
            .then_some(min)
    };
    let px = step(pads.iter().map(|p| p.1.0).collect())?;
    let py = step(pads.iter().map(|p| p.1.1).collect())?;
    ((px - py).abs() < 0.05).then_some((px + py) / 2.0)
}

fn sorted_unique(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = values.collect();
    v.sort_by(f64::total_cmp);
    v.dedup_by(|a, b| (*a - *b).abs() < 0.02);
    v
}

// ─── Decoupling ──────────────────────────────────────────────────────────────

/// A courtyard bounding box: (x_min, y_min, x_max, y_max) in mm.
type Bbox = (f64, f64, f64, f64);

/// A held footprint as the layout sees it: centre, size, and which side it is on.
type Obstacle = ((f64, f64), (f64, f64), Side);

/// One decoupling cap that sits further from its nearest shared-net IC than
/// its value family allows.
struct DecouplingViolation {
    cap: String,
    value: String,
    ic: String,
    qualifying_net: String,
    net_reference_count: usize,
    distance_mm: f64,
    limit_mm: f64,
}

/// Evidence behind one capacitor-to-IC association. The scorer may deduct
/// only when this evidence exists; a board-wide ground rail alone is not an
/// electrical relationship between a particular capacitor and IC.
struct DecouplingAssociation {
    cap: String,
    value: String,
    ic: String,
    qualifying_net: String,
    net_reference_count: usize,
    distance_mm: f64,
    limit_mm: f64,
    status: &'static str,
}

/// A family-classified capacitor for which the scorer cannot prove which IC,
/// if any, it decouples. Unproved evidence is reported and never scored.
struct UnprovenDecouplingCap {
    cap: String,
    value: String,
    reason: String,
}

struct DecouplingCheck {
    violations: Vec<DecouplingViolation>,
    uncoupled_caps: Vec<String>,
    interface_filter_caps: Vec<InterfaceFilterCap>,
    associations: Vec<DecouplingAssociation>,
    unproven_caps: Vec<UnprovenDecouplingCap>,
}

/// One capacitor exempted from the decoupling rule because it sits on the
/// pins of a connector it shares a net with — interface/EMI filtering for a
/// cable, not a bypass cap that drifted away from its IC.
struct InterfaceFilterCap {
    cap: String,
    value: String,
    connector: String,
    distance_mm: f64,
    limit_mm: f64,
}

/// Check a capacitor against its explicit supply pin when given. Otherwise
/// use the nearest qualifying IC and the connector exemption below.
/// A cap sharing no net with any IC is not a
/// violation — it is reported separately as uncoupled, because "nothing to
/// decouple" and "too far from what it decouples" are different findings.
///
/// A cap sitting on the pins of a connector (J*) whose nets it belongs to is
/// interface/EMI filtering for that cable, not a bypass cap that drifted away
/// from an IC on the same rail, so it is exempted from the distance rule
/// (#411). The exemption is deliberately narrow — the cap must be within the
/// *same* family limit of the connector's courtyard that the rule would demand
/// of an IC, the connector must carry *every* named net the cap has, and where
/// the two sit on opposite faces the connector's copper must actually reach
/// the cap's face (see `nearest_interface_connector`). So a cap far from
/// everything still deducts, and so does one that merely shares ground with a
/// connector it happens to sit beside. Exemptions are returned as the third
/// list rather than dropped, so the response says the deduction was waived
/// instead of going quiet about a check that ran.
///
/// `uncoupled_caps` is intentionally untouched by the exemption: a cap that
/// shares no net with any IC never reached the distance rule in the first
/// place, and "nothing to decouple" stays the honest report for it.
///
/// Only the capacitors whose flag in `judged`, one per entry of `items`, is
/// set are checked; the ICs and connectors they are checked against are all
/// of `items`.
fn decoupling_check(
    items: &[FootprintCourtyard],
    index: &PcbConnectivityIndex,
    values: &HashMap<String, String>,
    judged: &[bool],
    pins: &HashMap<&str, supply_pins::SupplyPin<'_>>,
) -> DecouplingCheck {
    // Net set per reference, from the connectivity index — keyed by name, so
    // both file formats resolve identically.
    let mut nets_by_ref: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    // The subset of those nets a part carries on copper that reaches both
    // faces of the board — what decides whether a part on the far face is
    // electrically on these pins or only above them.
    let mut through_nets_by_ref: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut references_by_net: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for net in index.nets() {
        for pad in index.pads_of_net(net) {
            nets_by_ref
                .entry(pad.reference.as_str())
                .or_default()
                .insert(net);
            references_by_net
                .entry(net)
                .or_default()
                .insert(pad.reference.as_str());
            if pad.reaches_both_faces {
                through_nets_by_ref
                    .entry(pad.reference.as_str())
                    .or_default()
                    .insert(net);
            }
        }
    }

    let side_by_ref: HashMap<&str, Side> = items
        .iter()
        .filter_map(|c| Some((c.reference.as_deref()?, c.layer_side)))
        .collect();

    let ics = footprints_with_prefix(items, "U");
    let connectors = footprints_with_prefix(items, "J");

    let mut violations = Vec::new();
    let mut uncoupled = Vec::new();
    let mut interface_filters = Vec::new();
    let mut associations = Vec::new();
    let mut unproven = Vec::new();
    for (c, &judged) in items.iter().zip(judged) {
        let Some(reference) = c.reference.as_deref() else {
            continue;
        };
        if ref_prefix(reference) != "C" || !judged {
            continue;
        }
        let Some(value) = values.get(reference) else {
            continue; // no value to classify
        };
        let Some(limit_mm) = decoupling_limit_mm(value) else {
            continue; // not a decoupling family (22pF, 47u, …)
        };
        let cap_nets = nets_by_ref.get(reference);
        let center = bbox_center(c.bbox);
        let pin = pins.get(reference);
        let association = match pin {
            Some(pin) => Some(DecouplingMatch {
                ic: pin.pad.reference.clone(),
                qualifying_net: pin.net.to_owned(),
                net_reference_count: references_by_net[pin.net].len(),
                distance_mm: pin.distance_mm,
            }),
            None => nearest_decoupling_association(
                &ics,
                cap_nets,
                &nets_by_ref,
                &references_by_net,
                center,
            ),
        };
        match association {
            None => {
                uncoupled.push(reference.to_string());
                unproven.push(UnprovenDecouplingCap {
                    cap: reference.to_string(),
                    value: value.clone(),
                    reason: unproven_decoupling_reason(
                        cap_nets,
                        &ics,
                        &nets_by_ref,
                        &references_by_net,
                    ),
                });
            }
            Some(association) => {
                let distance_mm = association.distance_mm;
                if distance_mm <= limit_mm {
                    associations.push(DecouplingAssociation {
                        cap: reference.to_string(),
                        value: value.clone(),
                        ic: association.ic,
                        qualifying_net: association.qualifying_net,
                        net_reference_count: association.net_reference_count,
                        distance_mm,
                        limit_mm,
                        status: "within_limit",
                    });
                    continue;
                }
                // The cap is too far from the IC it shares a rail with. Before
                // deducting, ask what it is actually sitting on: a cap on a
                // shared-net connector's own pins is filtering that cable
                // (#411). Same limit, measured against the connector, so this
                // cannot swallow a cap that is far from everything.
                let filter = if pin.is_some() {
                    None // The caller has identified this as a bypass capacitor.
                } else {
                    nearest_interface_connector(
                        &connectors,
                        cap_nets,
                        side_by_ref.get(reference).copied(),
                        &nets_by_ref,
                        &through_nets_by_ref,
                        &side_by_ref,
                        center,
                    )
                    .filter(|(_, connector_distance_mm)| *connector_distance_mm <= limit_mm)
                };
                match filter {
                    Some((connector, connector_distance_mm)) => {
                        interface_filters.push(InterfaceFilterCap {
                            cap: reference.to_string(),
                            value: value.clone(),
                            connector: connector.to_string(),
                            distance_mm: connector_distance_mm,
                            limit_mm,
                        });
                        associations.push(DecouplingAssociation {
                            cap: reference.to_string(),
                            value: value.clone(),
                            ic: association.ic,
                            qualifying_net: association.qualifying_net,
                            net_reference_count: association.net_reference_count,
                            distance_mm,
                            limit_mm,
                            status: "interface_filter",
                        });
                    }
                    None => {
                        violations.push(DecouplingViolation {
                            cap: reference.to_string(),
                            value: value.clone(),
                            ic: association.ic.clone(),
                            qualifying_net: association.qualifying_net.clone(),
                            net_reference_count: association.net_reference_count,
                            distance_mm,
                            limit_mm,
                        });
                        associations.push(DecouplingAssociation {
                            cap: reference.to_string(),
                            value: value.clone(),
                            ic: association.ic,
                            qualifying_net: association.qualifying_net,
                            net_reference_count: association.net_reference_count,
                            distance_mm,
                            limit_mm,
                            status: "too_far",
                        });
                    }
                }
            }
        }
    }
    DecouplingCheck {
        violations,
        uncoupled_caps: uncoupled,
        interface_filter_caps: interface_filters,
        associations,
        unproven_caps: unproven,
    }
}

/// Footprints whose reference designator carries `prefix` exactly, paired with
/// their courtyard bboxes. An exact prefix match, so `CN3` is not a capacitor
/// and `JP1` is not a connector.
fn footprints_with_prefix<'a>(
    items: &'a [FootprintCourtyard],
    prefix: &str,
) -> Vec<(&'a str, Bbox)> {
    items
        .iter()
        .filter_map(|c| {
            let reference = c.reference.as_deref()?;
            (ref_prefix(reference) == prefix).then_some((reference, c.bbox))
        })
        .collect()
}

const MAX_DECOUPLING_NET_REFERENCES: usize = 8;

struct DecouplingMatch {
    ic: String,
    qualifying_net: String,
    net_reference_count: usize,
    distance_mm: f64,
}

fn is_ground_like_net(net: &str) -> bool {
    let normalized = net
        .trim()
        .trim_start_matches('/')
        .to_ascii_uppercase()
        .replace(['-', '_'], "");
    normalized == "0"
        || normalized == "0V"
        || normalized.starts_with("GND")
        || normalized.ends_with("GND")
        || normalized.starts_with("VSS")
}

/// Find the nearest IC with evidence stronger than a board-wide rail: at
/// least one shared, non-ground net whose distinct-reference fanout remains
/// small enough to identify a local functional relationship.
fn nearest_decoupling_association<'n>(
    candidates: &[(&str, Bbox)],
    cap_nets: Option<&BTreeSet<&'n str>>,
    nets_by_ref: &HashMap<&str, BTreeSet<&'n str>>,
    references_by_net: &HashMap<&'n str, BTreeSet<&str>>,
    center: (f64, f64),
) -> Option<DecouplingMatch> {
    let cap_nets = cap_nets?;
    candidates
        .iter()
        .filter_map(|(reference, bbox)| {
            let ic_nets = nets_by_ref.get(*reference)?;
            let (qualifying_net, net_reference_count) = cap_nets
                .intersection(ic_nets)
                .filter(|net| !is_ground_like_net(net))
                .filter_map(|net| {
                    let fanout = references_by_net.get(net)?.len();
                    (fanout <= MAX_DECOUPLING_NET_REFERENCES).then_some((*net, fanout))
                })
                .min_by(|(net_a, fanout_a), (net_b, fanout_b)| {
                    fanout_a.cmp(fanout_b).then_with(|| net_a.cmp(net_b))
                })?;
            Some(DecouplingMatch {
                ic: (*reference).to_string(),
                qualifying_net: qualifying_net.to_string(),
                net_reference_count,
                distance_mm: distance_to_bbox(center, *bbox),
            })
        })
        .min_by(|a, b| {
            a.distance_mm
                .total_cmp(&b.distance_mm)
                .then_with(|| a.net_reference_count.cmp(&b.net_reference_count))
                .then_with(|| a.ic.cmp(&b.ic))
        })
}

fn unproven_decoupling_reason<'n>(
    cap_nets: Option<&BTreeSet<&'n str>>,
    candidates: &[(&str, Bbox)],
    nets_by_ref: &HashMap<&str, BTreeSet<&'n str>>,
    references_by_net: &HashMap<&'n str, BTreeSet<&str>>,
) -> String {
    let Some(cap_nets) = cap_nets else {
        return "the capacitor has no named pad nets".into();
    };
    let non_ground: Vec<&str> = cap_nets
        .iter()
        .copied()
        .filter(|net| !is_ground_like_net(net))
        .collect();
    if non_ground.is_empty() {
        return "the capacitor exposes only ground-like nets; ground alone does not identify an IC"
            .into();
    }
    let bounded: Vec<&str> = non_ground
        .iter()
        .copied()
        .filter(|net| {
            references_by_net
                .get(net)
                .is_some_and(|references| references.len() <= MAX_DECOUPLING_NET_REFERENCES)
        })
        .collect();
    if bounded.is_empty() {
        return format!(
            "every non-ground net exceeds the conservative fanout limit of {MAX_DECOUPLING_NET_REFERENCES} references"
        );
    }
    if candidates.iter().all(|(reference, _)| {
        nets_by_ref
            .get(*reference)
            .is_none_or(|ic_nets| bounded.iter().all(|net| !ic_nets.contains(net)))
    }) {
        return "no IC shares a non-ground, low-fanout rail with the capacitor".into();
    }
    "no conservative capacitor-to-IC association could be proved".into()
}

/// The nearest connector this capacitor is filtering for, and how far its
/// courtyard bbox is from the cap's center. Same metric as the IC rule, two
/// stricter pairing conditions, both from review of #416:
///
/// * The connector must carry **every** named net the cap has, not merely one.
///   A two-terminal filter cap belongs to a cable only if both its terminals
///   do; accepting a single overlap would let any cap that drifted near any
///   connector claim the exemption on board-wide ground alone.
/// * A cap on the opposite face qualifies only where the connector's copper is
///   actually on the cap's face: the pads carrying those nets must reach both
///   faces. Board side alone cannot answer this. A plated through-hole pin is
///   as available from below as from above — the case @ncolomer measured on the
///   #411 board, where a B.Cu cap filters an F.Cu THT header — while an SMD
///   header's copper is not, however close the two look in XY.
fn nearest_interface_connector<'a, 'n>(
    connectors: &[(&'a str, Bbox)],
    cap_nets: Option<&BTreeSet<&'n str>>,
    cap_side: Option<Side>,
    nets_by_ref: &HashMap<&str, BTreeSet<&'n str>>,
    through_nets_by_ref: &HashMap<&str, BTreeSet<&'n str>>,
    side_by_ref: &HashMap<&str, Side>,
    center: (f64, f64),
) -> Option<(&'a str, f64)> {
    let cap_nets = cap_nets?;
    connectors
        .iter()
        .filter(|(reference, _)| {
            let carries_every_net = nets_by_ref
                .get(*reference)
                .is_some_and(|connector_nets| cap_nets.is_subset(connector_nets));
            if !carries_every_net {
                return false;
            }
            if side_by_ref.get(*reference).copied() == cap_side {
                return true;
            }
            through_nets_by_ref
                .get(*reference)
                .is_some_and(|through_nets| cap_nets.is_subset(through_nets))
        })
        .map(|(reference, bbox)| (*reference, distance_to_bbox(center, *bbox)))
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
}

/// Distance from a point to a courtyard BBOX's edge — zero inside it — not to
/// its center: center-to-center makes a tight limit unachievable against any
/// physically large part, since a 0402 touching a SOIC-8's courtyard would
/// read 3.8 mm and fail a 2.5 mm rule it plainly satisfies.
fn distance_to_bbox((px, py): (f64, f64), (x0, y0, x1, y1): Bbox) -> f64 {
    let dx = (x0 - px).max(0.0).max(px - x1);
    let dy = (y0 - py).max(0.0).max(py - y1);
    dx.hypot(dy)
}

/// The distance limit for a capacitor value's decoupling family, `None` for
/// values outside the three families. `100nF`/`0.1uF` bypass caps belong at
/// the pin (2.5 mm); `1uF` bulk-ish caps within 5 mm; `10uF` bulk within
/// 10 mm. Case-insensitive, tolerant of a trailing F and of `µ` for `u`.
fn decoupling_limit_mm(value: &str) -> Option<f64> {
    let normalized = value.trim().to_ascii_lowercase().replace('µ', "u");
    let family = match normalized.strip_suffix('f') {
        Some(stripped) => stripped,
        None => normalized.as_str(),
    };
    match family {
        "100n" | "0.1u" | ".1u" => Some(2.5),
        "1u" | "1000n" => Some(5.0),
        "10u" => Some(10.0),
        _ => None,
    }
}

// ─── Small helpers ───────────────────────────────────────────────────────────

/// KiCad 7 and earlier stored the value in `fp_text`.
pub(super) fn footprint_value(fp: &SexpNode) -> Option<&str> {
    let field = |tag, name: &str| {
        fp.find_all(tag)
            .into_iter()
            .rfind(|node| node.get(1).and_then(SexpNode::as_str) == Some(name))
    };
    field("property", "Value")
        .or_else(|| field("fp_text", "value"))
        .and_then(|node| node.get(2)?.as_str())
}

/// First value per reference.
fn footprint_values(tree: &SexpNode) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    for fp in footprints(tree) {
        if let (Some(r), Some(v)) = (footprint_reference_str(fp), footprint_value(fp)) {
            map.entry(r.to_string()).or_insert_with(|| v.to_string());
        }
    }
    map
}

/// Every reference authored on the board, including legacy `fp_text`
/// reference fields. This is deliberately identity-only: exact caller input
/// replaces any attempt to infer part role from a reference prefix or value.
fn footprint_references(tree: &SexpNode) -> BTreeSet<&str> {
    footprints(tree)
        .into_iter()
        .filter_map(footprint_reference_str)
        .collect()
}

/// The leading alphabetic run of a reference designator: `"C12"` → `"C"`,
/// `"CN3"` → `"CN"` (which is *not* a capacitor), `"J1"` → `"J"`. An exact
/// prefix match, so jumpers (JP) and connectors sold as CN never misclassify.
pub(crate) use copperpour_tool_api::tools::netclass_pattern::ref_prefix;

/// Reference for reporting; a footprint without one is still named in the
/// response rather than dropped from it.
fn courtyard_reference(c: &FootprintCourtyard) -> &str {
    match &c.reference {
        Some(r) => r.as_str(),
        None => "(unnamed)",
    }
}

fn owner_names<'a>(owners: impl Iterator<Item = &'a OutlineOwner>) -> String {
    owners
        .map(|owner| owner.reference.as_deref().unwrap_or("(unnamed)"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn bbox_center((x0, y0, x1, y1): (f64, f64, f64, f64)) -> (f64, f64) {
    ((x0 + x1) / 2.0, (y0 + y1) / 2.0)
}

/// Parse optional `edge_mounted` argument (array of non-empty footprint
/// references). Omitted defaults to an empty set; malformed present values
/// (including `null`, non-arrays, non-strings, and blank strings) are refused
/// with `InvalidArgument` naming `"edge_mounted"`.
fn parse_edge_mounted_arg(args: &serde_json::Value) -> Result<BTreeSet<String>, CallToolResult> {
    let Some(raw) = args.get("edge_mounted") else {
        return Ok(BTreeSet::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "edge_mounted".into(),
                reason: "must be an array of footprint reference strings".into(),
            },
            "Argument 'edge_mounted' must be an array of footprint reference strings",
        ));
    };
    let mut out = BTreeSet::new();
    for item in items {
        let Some(reference) = item.as_str().filter(|s| !s.trim().is_empty()) else {
            return Err(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "edge_mounted".into(),
                    reason: "every entry must be a non-empty footprint reference string".into(),
                },
                "Argument 'edge_mounted' must contain only non-empty strings",
            ));
        };
        out.insert(reference.to_string());
    }
    Ok(out)
}

/// Shortest Euclidean distance from axis-aligned box `bbox` to the boundary of
/// rectangular `outline`:
/// - strictly inside `outline`: distance from the nearest box face to its
///   matching outline edge (`min(x0 - ox0, ox1 - x1, y0 - oy0, oy1 - y1)`);
/// - touching or crossing `outline`'s boundary: `0.0`;
/// - strictly outside `outline`: Euclidean distance from the box to the
///   nearest outline edge or corner.
fn distance_bbox_to_outline_edge(bbox: Bbox, outline: Bbox) -> f64 {
    let (x0, y0, x1, y1) = bbox;
    let (ox0, oy0, ox1, oy1) = outline;
    if x0 >= ox0 && x1 <= ox1 && y0 >= oy0 && y1 <= oy1 {
        (x0 - ox0).min(ox1 - x1).min(y0 - oy0).min(oy1 - y1)
    } else if x1 < ox0 || x0 > ox1 || y1 < oy0 || y0 > oy1 {
        let dx = (ox0 - x1).max(x0 - ox1).max(0.0);
        let dy = (oy0 - y1).max(y0 - oy1).max(0.0);
        dx.hypot(dy)
    } else {
        0.0
    }
}

/// Shortest Euclidean distance from a point to the boundary of rectangular
/// `outline`.
fn distance_point_to_outline_edge((px, py): (f64, f64), outline: Bbox) -> f64 {
    distance_bbox_to_outline_edge((px, py, px, py), outline)
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Front => "front",
        Side::Back => "back",
    }
}

/// Millimeter values rounded to 3 decimals for reporting (matches
/// `check_clearance`'s convention).
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

// ─── Tests ───────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// KiCad-authored fixture: SOIC-8 U1, 0402 C1/C2 on VCC/GND, R1, J1
    /// header, BGA U2, TP1/TP2, 60×45 outline, routed VCC.
    pub(super) const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-sexp/tests/fixtures/placement/placement_fixture.kicad_pcb"
    );

    use copperpour_tool_api::test_support::test_ctx;

    async fn score(board: &std::path::Path) -> serde_json::Value {
        let result = handle_score_placement(&json!({ "board": board }), &test_ctx())
            .await
            .unwrap();
        assert!(!result.is_error, "score_placement errored: {result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        serde_json::from_str(text).unwrap()
    }

    /// Expectations computed BY HAND from the fixture's own coordinates
    /// (all footprints are F.Cu; outline bbox is (0, 0)..(60, 45)):
    ///
    /// - U1 (SOIC-8) at (25, 20), courtyard lines span local
    ///   x −3.700001..3.699999, y −2.700001..2.7 → board bbox
    ///   (21.299999, 17.299999)..(28.699999, 22.7),
    ///   center (24.999999, 19.9999995) ≈ (25, 20).
    /// - C1 "100nF" at (20, 15) rot 0, courtyard rect
    ///   (−0.91, −0.460001)..(0.91, 0.46) → center (20, 14.9999995).
    ///   Distance to U1 center: √(4.999999² + 5.0²) = 7.0710… mm > 2.5 mm
    ///   → decoupling violation.
    /// - C2 "100nF" at (30, 15) rot 90, courtyard rect ±(0.91, 0.46)
    ///   rotates to x 30 ± 0.46, y 15 ∓ 0.91 → center exactly (30, 15).
    ///   Distance to U1 center: √(5.000001² + 4.9999995²) = 7.0710… mm
    ///   > 2.5 mm → decoupling violation. Both caps share VCC and GND with
    ///   U1 (pads 8 and 4); U2's pads carry no nets, so U1 is the only
    ///   candidate IC. → 2 violations × 15 = 30 points (at the cap).
    /// - J1 at (5, 20) rot 90, courtyard rect (−1.77, −1.770001)..(1.77, 9.39);
    ///   the 90° transform maps local (x, y) → (5 + y, 20 − x), so the board
    ///   bbox is (3.229999, 18.23)..(14.39, 21.77) and the center is
    ///   (8.8099995, 20). Nearest-edge distance:
    ///   min(8.81, 60−8.81, 20, 45−20) = 8.81 mm ≤ 10 mm → no violation.
    /// - No same-side courtyard-bbox pair intersects (closest: U1 max_x
    ///   28.699999 vs C2 min_x 29.54) and every bbox is inside the outline
    ///   → no hard failures.
    ///
    /// Score: 100 − 30 (decoupling) = 70, verdict "pass".
    #[tokio::test]
    async fn kicad_fixture_passes_at_70_with_only_the_decoupling_deduction() {
        let response = score(std::path::Path::new(FIXTURE)).await;

        assert_eq!(response["verdict"], "pass", "{response}");
        assert_eq!(response["score"], 70);
        assert_eq!(response["outline_missing"], false);
        assert_eq!(response["hard_failures"].as_array().unwrap().len(), 0);
        assert_eq!(response["footprints_scored"], 8);
        assert_eq!(response["footprints_skipped"], 0);
        assert_eq!(response["uncoupled_caps"].as_array().unwrap().len(), 0);

        // Exactly one deduction: decoupling, 30 points, naming both caps.
        let deductions = response["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{response}");
        assert_eq!(deductions[0]["kind"], "decoupling");
        assert_eq!(deductions[0]["points"], 30);
        let refs = deductions[0]["references"].as_array().unwrap();
        assert!(refs.contains(&json!("C1")) && refs.contains(&json!("C2")));
        let detail = deductions[0]["detail"].as_str().unwrap();
        // Hand arithmetic under the courtyard-EDGE metric: C1 center (20, 15)
        // to U1 bbox (21.3, 17.3)..(28.7, 22.7) → dx 1.3, dy 2.3 →
        // √(1.69 + 5.29) ≈ 2.642 mm, just over the 2.5 mm rule. C2 mirrors it.
        // (Center-to-center read 7.071 mm — physically meaningless against a
        // large IC, which is why the metric changed.)
        assert!(
            detail.contains("2.642"),
            "hand-computed edge distance: {detail}"
        );
        assert!(detail.contains("U1"), "must name the IC: {detail}");

        let associations = response["decoupling_associations"].as_array().unwrap();
        assert_eq!(associations.len(), 2, "{response}");
        for association in associations {
            assert_eq!(association["ic"], "U1", "{association}");
            assert_eq!(association["qualifying_net"], "VCC", "{association}");
            assert_eq!(association["net_reference_count"], 4, "{association}");
            assert_eq!(association["status"], "too_far", "{association}");
        }
        assert_eq!(
            response["unproven_decoupling_caps"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "{response}"
        );

        // J1's hand-computed courtyard-edge (3.23 mm) and centre (8.81 mm)
        // distances to the left edge x=0, reported even though it passes.
        let edges = response["connector_edges"].as_array().unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0]["reference"], "J1");
        assert_eq!(edges[0]["edge_distance_mm"], 3.23);
        assert_eq!(edges[0]["center_edge_distance_mm"], 8.81);
        assert_eq!(edges[0]["edge_mounted"], false);
        assert_eq!(response["edge_mounted"], json!([]));

        // No live KiCad in this test — the saved file is the disclosed source.
        assert_eq!(response["source"], "saved_file");
    }

    #[tokio::test]
    async fn score_reads_legacy_capacitor_values_on_a_kicad_7_board() {
        let board = std::path::Path::new(FIXTURE).with_file_name("legacy_values.kicad_pcb");
        let response = score(&board).await;

        // C35 is in the 1 uF family, C37 (10N) isn't. Neither has a matching IC.
        assert_eq!(response["uncoupled_caps"], json!(["C35"]));
        assert_eq!(
            response["unproven_decoupling_caps"],
            json!([{
                "reference": "C35",
                "value": "1µ",
                "reason": "no IC shares a non-ground, low-fanout rail with the capacitor"
            }])
        );
    }

    #[test]
    fn legacy_reference_and_value_fall_back_independently() {
        let tree = copperpour_sexp::parse_sexp(
            r#"(kicad_pcb
                (footprint "C" (fp_text reference "C1")
                    (fp_text value "100nF") (property "Value" ""))
                (footprint "C" (property "Reference" "C2")
                    (fp_text value "1uF") (fp_text user "10uF")))"#,
        )
        .unwrap();
        let values = footprint_values(&tree);
        assert_eq!(values["C1"], "");
        assert_eq!(values["C2"], "1uF");
    }

    /// #754: a global ground rail is connectivity, not evidence that this
    /// particular capacitor belongs to this particular IC. C1's VCC pad is
    /// moved to J1's /SIG_IN net, leaving GND as its only shared net with U1.
    /// C2 keeps the fixture's proven low-fanout VCC relationship and remains
    /// the sole deduction. The served response must disclose why C1 was not
    /// scored rather than silently guessing or treating it as a pass.
    #[tokio::test]
    async fn served_score_does_not_infer_a_decoupling_relationship_from_ground_alone() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        let board = write_variant(
            &dir,
            "ground_only_relationship.kicad_pcb",
            rewrite_footprint_nets(&fixture, "C1", &[("VCC", "/SIG_IN")]),
        );

        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 754,
                "method": "tools/call",
                "params": {
                    "name": "score_placement",
                    "arguments": { "board": board.to_string_lossy() }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();

        assert_eq!(response["isError"], json!(false), "{body}");
        assert_eq!(body["score"], 85, "only C2 may deduct: {body}");
        assert_eq!(body["deductions"][0]["references"], json!(["C2"]));
        assert_eq!(body["uncoupled_caps"], json!(["C1"]), "{body}");
        assert_eq!(body["decoupling_associations"].as_array().unwrap().len(), 1);
        assert_eq!(body["decoupling_associations"][0]["reference"], "C2");
        let unproven = body["unproven_decoupling_caps"].as_array().unwrap();
        assert_eq!(unproven.len(), 1, "{body}");
        assert_eq!(unproven[0]["reference"], "C1");
        assert!(
            unproven[0]["reason"]
                .as_str()
                .unwrap()
                .contains("no IC shares a non-ground, low-fanout rail"),
            "{body}"
        );
    }

    /// #595: when the exact board is open live in KiCad, `score_placement`
    /// must score the live snapshot — not a stale saved file — and disclose
    /// that it did. The file on disk here is deliberately near-empty so a
    /// score/footprint-count match with the fixture only holds if the live
    /// snapshot, not the file, was scored.
    #[tokio::test]
    async fn a_board_open_live_in_kicad_is_scored_from_the_live_snapshot() {
        use copperpour_ipc::proto::kiapi;
        use prost::Message;

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb (version 20240108) (generator copperpour))",
        )
        .unwrap();
        let live = std::fs::read_to_string(FIXTURE).unwrap();

        let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(&board, {
            let live = live.clone();
            move |command| {
                if command.type_url.ends_with("SaveDocumentToString") {
                    kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice())
                        .expect("well-formed SaveDocumentToString request");
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            contents: live.clone(),
                            document: None,
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    ))
                } else {
                    None
                }
            }
        });
        let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

        let result = handle_score_placement(&json!({ "board": board.to_string_lossy() }), &ctx)
            .await
            .unwrap();
        assert!(!result.is_error, "score_placement errored: {result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let response: serde_json::Value = serde_json::from_str(text).unwrap();

        assert_eq!(response["source"], "ipc");
        assert_eq!(response["footprints_scored"], 8, "{response}");
        assert_eq!(response["score"], 70, "{response}");
    }

    /// #690: the binding step already resolved the board, so serializing it
    /// must address that document rather than ask KiCad which board is open
    /// a second time.
    #[tokio::test]
    async fn a_live_score_asks_which_board_once_and_serializes_that_document() {
        use copperpour_ipc::proto::kiapi;
        use prost::Message;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb (version 20240108) (generator copperpour))",
        )
        .unwrap();
        let live = std::fs::read_to_string(FIXTURE).unwrap();
        let resolved =
            crate::tools::pcb_board::board_mock::board_document(&board.to_string_lossy());

        let lookups = Arc::new(AtomicUsize::new(0));
        let saved = Arc::new(Mutex::new(Vec::new()));
        let server = crate::test_support::MockIpcServer::spawn("counting-lookups", {
            let (lookups, saved, resolved) = (lookups.clone(), saved.clone(), resolved.clone());
            move |request| {
                let command = request.message.expect("a command");
                let body = if command.type_url.ends_with("GetOpenDocuments") {
                    lookups.fetch_add(1, Ordering::Relaxed);
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::GetOpenDocumentsResponse {
                            documents: vec![resolved.clone()],
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    ))
                } else if command.type_url.ends_with("SaveDocumentToString") {
                    let request = kiapi::common::commands::SaveDocumentToString::decode(
                        command.value.as_slice(),
                    )
                    .unwrap();
                    saved.lock().unwrap().push(request.document);
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            contents: live.clone(),
                            document: None,
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    ))
                } else {
                    None
                };
                kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: kiapi::common::ApiStatusCode::AsOk as i32,
                        error_message: String::new(),
                    }),
                    header: None,
                    message: body,
                }
            }
        });
        let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

        let result = handle_score_placement(&json!({ "board": board.to_string_lossy() }), &ctx)
            .await
            .unwrap();
        assert!(!result.is_error, "score_placement errored: {result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let response: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(response["source"], "ipc", "{response}");
        assert_eq!(response["score"], 70, "{response}");

        assert_eq!(
            lookups.load(Ordering::Relaxed),
            1,
            "the serialization reuses the document the binding step resolved"
        );
        assert_eq!(
            *saved.lock().unwrap(),
            [Some(resolved)],
            "the one SaveDocumentToString names the document GetOpenDocuments returned"
        );
    }

    /// #595's exact reported failure mode, reproduced directly: the saved
    /// file is the clean fixture (no collision, would score 70), but KiCad
    /// holds this exact board live with C2 already moved onto C1 — the same
    /// courtyard-collision-inducing move `overlapping_courtyards_are_a_hard_fail_naming_the_pair`
    /// uses. A saved-file-only read would report a clean board; scoring the
    /// live snapshot must report the hard failure instead.
    #[tokio::test]
    async fn a_live_move_that_creates_a_collision_is_reported_not_the_clean_saved_file() {
        use copperpour_ipc::proto::kiapi;

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let clean = std::fs::read_to_string(FIXTURE).unwrap();
        std::fs::write(&board, &clean).unwrap();

        assert_eq!(clean.matches("(at 30 15 90)").count(), 1);
        let live_after_move = clean.replace("(at 30 15 90)", "(at 20 15 90)");

        let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(&board, {
            let live_after_move = live_after_move.clone();
            move |command| {
                if command.type_url.ends_with("SaveDocumentToString") {
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            contents: live_after_move.clone(),
                            document: None,
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    ))
                } else {
                    None
                }
            }
        });
        let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());

        let result = handle_score_placement(&json!({ "board": board.to_string_lossy() }), &ctx)
            .await
            .unwrap();
        assert!(!result.is_error, "score_placement errored: {result:?}");
        let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
            panic!("expected text content");
        };
        let response: serde_json::Value = serde_json::from_str(text).unwrap();

        assert_eq!(response["source"], "ipc", "{response}");
        assert_eq!(
            response["verdict"], "hard_fail",
            "the saved file alone is clean; only the live snapshot has the collision: {response}"
        );
        assert_eq!(response["score"], 50, "{response}");
        let failures = response["hard_failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{response}");
        assert_eq!(failures[0]["kind"], "courtyard_overlap");
        let refs = failures[0]["references"].as_array().unwrap();
        assert!(refs.contains(&json!("C1")) && refs.contains(&json!("C2")));
    }

    /// Served `tools/call` coverage (not a direct handler call): proves
    /// `score_placement` is wired through the real MCP dispatch layer with
    /// the same live-vs-saved behavior, using the identical live-move
    /// collision scenario above.
    #[tokio::test]
    async fn served_score_placement_reports_the_live_collision_over_the_clean_saved_file() {
        use copperpour_ipc::proto::kiapi;

        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        let clean = std::fs::read_to_string(FIXTURE).unwrap();
        std::fs::write(&board, &clean).unwrap();
        let live_after_move = clean.replace("(at 30 15 90)", "(at 20 15 90)");

        let server = crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(&board, {
            let live_after_move = live_after_move.clone();
            move |command| {
                if command.type_url.ends_with("SaveDocumentToString") {
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::SavedDocumentResponse {
                            contents: live_after_move.clone(),
                            document: None,
                        },
                        "kiapi.common.commands.SavedDocumentResponse",
                    ))
                } else {
                    None
                }
            }
        });

        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: server.address().to_string(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 595,
                "method": "tools/call",
                "params": {
                    "name": "score_placement",
                    "arguments": { "board": board.to_string_lossy() }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();

        assert_eq!(response["isError"], json!(false), "{body}");
        assert_eq!(body["source"], "ipc", "{body}");
        assert_eq!(body["verdict"], "hard_fail", "{body}");
        assert_eq!(body["score"], 50, "{body}");
    }

    /// Synthetic variant derived from the KiCad-authored fixture by string
    /// surgery: C2's root anchor moves from (30, 15) to C1's (20, 15). At
    /// rot 90 that puts C2's courtyard bbox at (19.54, 14.09)..(20.46, 15.91),
    /// which intersects C1's (19.09, 14.539999)..(20.91, 15.46) by
    /// 0.92 × 0.920001 ≈ 0.846 mm² — a same-side hard failure. Score:
    /// 100 − 20 (1 overlap pair) − 30 (both caps still 7.07 mm from U1) = 50.
    #[tokio::test]
    async fn overlapping_courtyards_are_a_hard_fail_naming_the_pair() {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        assert_eq!(
            fixture.matches("(at 30 15 90)").count(),
            1,
            "surgery anchor must be unique (C2's root at)"
        );
        let moved = fixture.replace("(at 30 15 90)", "(at 20 15 90)");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overlap.kicad_pcb");
        std::fs::write(&path, moved).unwrap();

        let response = score(&path).await;
        assert_eq!(response["verdict"], "hard_fail", "{response}");
        assert_eq!(response["score"], 50);

        let failures = response["hard_failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{response}");
        assert_eq!(failures[0]["kind"], "courtyard_overlap");
        let refs = failures[0]["references"].as_array().unwrap();
        assert!(refs.contains(&json!("C1")) && refs.contains(&json!("C2")));
        let detail = failures[0]["detail"].as_str().unwrap();
        assert!(detail.contains("0.846"), "hand-computed area: {detail}");
    }

    /// Regression for the rectangular fast path (#594): the fixture's
    /// four-`gr_line` outline classifies as `Rectangular`, so moving C1's
    /// root anchor from (20, 15) far outside the 60×45 outline must still
    /// reach `outside_outline` as a hard failure — containment evidence for
    /// a proven rectangle is unaffected by the new `Unproven` classification.
    #[tokio::test]
    async fn rectangular_outline_still_reaches_outside_outline_hard_fail() {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        let moved = fixture.replace("(at 20 15)", "(at 200 15)");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("outside.kicad_pcb");
        std::fs::write(&path, moved).unwrap();

        let response = score(&path).await;
        assert_eq!(response["outline_shape"], "rectangular", "{response}");
        assert_eq!(response["outline_unproven"], false, "{response}");
        assert_eq!(response["verdict"], "hard_fail", "{response}");
        let failures = response["hard_failures"].as_array().unwrap();
        assert!(
            failures.iter().any(|f| f["kind"] == "outside_outline"
                && f["references"].as_array().unwrap().contains(&json!("C1"))),
            "{response}"
        );
    }

    /// Synthetic variant derived from the KiCad-authored fixture: retagging
    /// the four Edge.Cuts lines removes the outline. The outside and
    /// connector-edge checks are blocked (not passed), the response says so,
    /// and the verdict can never be "pass" — only the decoupling deduction
    /// still fires, so the score is 70 while the verdict is not.
    #[tokio::test]
    async fn a_board_without_an_outline_never_passes() {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        assert_eq!(fixture.matches("(layer \"Edge.Cuts\")").count(), 4);
        let stripped = fixture.replace("(layer \"Edge.Cuts\")", "(layer \"Dwgs.User\")");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no_outline.kicad_pcb");
        std::fs::write(&path, stripped).unwrap();

        let response = score(&path).await;
        assert_eq!(response["verdict"], "outline_missing", "{response}");
        assert_ne!(response["verdict"], "pass");
        assert_eq!(response["outline_missing"], true);
        assert_eq!(response["score"], 70);
        // Edge distances cannot be computed without an outline.
        assert_eq!(response["connector_edges"].as_array().unwrap().len(), 0);
        assert_eq!(response["hard_failures"].as_array().unwrap().len(), 0);
    }

    /// Every footprint skipped (no F./B. side) on a proven rectangle checks nothing, so it is `unscored`, not `pass` (#74).
    #[tokio::test]
    async fn a_board_with_no_scored_footprint_never_passes() {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        let sideless = fixture.replace("\t\t(layer \"F.Cu\")", "\t\t(layer \"Dwgs.User\")");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("all_skipped.kicad_pcb");
        std::fs::write(&path, sideless).unwrap();

        let response = score(&path).await;
        assert_eq!(response["outline_shape"], "rectangular", "{response}");
        assert_eq!(response["footprints_scored"], 0, "{response}");
        assert_eq!(response["footprints_skipped"], 8, "{response}");
        assert_eq!(response["hard_failures"], json!([]), "{response}");
        assert_eq!(response["verdict"], "unscored", "{response}");
    }

    /// KiCad-authored fixture (#593, see
    /// `copperpour-sexp/tests/fixtures/gr_poly_outline.README.md`): a single
    /// 12-vertex, non-rectangular `gr_poly` Edge.Cuts outline, copied from a
    /// real project board into a fresh board and saved by pcbnew — not
    /// manufactured by string surgery. It has no footprints, so this exercises
    /// `score_placement`'s public path purely for outline recognition: the
    /// board must not be treated as outline-missing (gr_poly recognition
    /// from #593 stands), but its concave shape is not a provable rectangle,
    /// so containment is unproven (#594) — it must never reach a silent
    /// "pass".
    const GR_POLY_FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-sexp/tests/fixtures/gr_poly_outline.kicad_pcb"
    );

    #[tokio::test]
    async fn gr_poly_outline_is_recognized_but_unproven_through_the_public_scoring_path() {
        let response = score(std::path::Path::new(GR_POLY_FIXTURE)).await;

        assert_eq!(response["outline_missing"], false, "{response}");
        assert_eq!(response["outline_unproven"], true, "{response}");
        assert_eq!(response["outline_shape"], "unproven", "{response}");
        assert_eq!(response["verdict"], "outline_unproven", "{response}");
        assert_ne!(response["verdict"], "pass");
        assert_eq!(response["score"], 100);
        assert_eq!(response["footprints_scored"], 0);
        assert_eq!(response["hard_failures"].as_array().unwrap().len(), 0);
        assert_eq!(response["connector_edges"].as_array().unwrap().len(), 0);

        // Cross-check against copperpour-sexp's own bbox for the same file
        // (hand-computed in the fixture's README from its 12 `xy` vertices).
        let content = std::fs::read_to_string(GR_POLY_FIXTURE).unwrap();
        let tree = copperpour_sexp::parse_sexp(&content).unwrap();
        assert_eq!(
            board_outline_bbox(&tree),
            Some((103.42, 78.96, 154.48, 116.96))
        );
    }

    /// Served `tools/call` coverage (not a direct handler call) for #594's
    /// `outline_unproven` verdict, over the same real-KiCad concave `gr_poly`
    /// fixture used above.
    #[tokio::test]
    async fn served_score_placement_reports_outline_unproven_for_a_non_rectangular_board() {
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 594,
                "method": "tools/call",
                "params": {
                    "name": "score_placement",
                    "arguments": { "board": GR_POLY_FIXTURE }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();

        assert_eq!(response["isError"], json!(false), "{body}");
        assert_eq!(body["outline_missing"], false, "{body}");
        assert_eq!(body["outline_unproven"], true, "{body}");
        assert_eq!(body["outline_shape"], "unproven", "{body}");
        assert_eq!(body["verdict"], "outline_unproven", "{body}");
        assert_ne!(body["verdict"], "pass");
    }

    /// Boards built, turned and flipped by KiCad 10.0.8's pcbnew whose only
    /// Edge.Cuts graphics are footprints' (#27); see that directory's README.
    fn footprint_outline_fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
            "../copperpour-sexp/tests/fixtures/footprint_outline_kicad10/{name}.kicad_pcb"
        ))
    }

    /// Issue #27's case: MECH1, padless, draws the whole outline, and its
    /// courtyard on that outline made it overlap every part. The outline is
    /// read from it, MECH1 is not scored as a part, and the board is not
    /// touched.
    #[tokio::test]
    async fn a_footprint_owned_outline_is_the_board_and_its_padless_carrier_no_part() {
        let path = footprint_outline_fixture("mech1");
        let before = std::fs::read(&path).unwrap();
        let response = score(&path).await;
        assert_eq!(
            std::fs::read(&path).unwrap(),
            before,
            "the board must be unchanged"
        );

        assert_eq!(response["outline_missing"], false, "{response}");
        assert_eq!(response["outline_source"], "footprint", "{response}");
        assert_eq!(response["outline_shape"], "unproven", "{response}");
        assert_eq!(response["verdict"], "outline_unproven", "{response}");
        assert_eq!(response["hard_failures"], json!([]), "{response}");
        assert_eq!(response["score"], 100, "{response}");
        assert_eq!(response["footprints_scored"], 4, "{response}");
        // Owners come in file order, which KiCad sets on each save.
        let mut owners = response["outline_owners"].as_array().unwrap().clone();
        owners.sort_by_key(|owner| owner["reference"].as_str().unwrap().to_owned());
        assert_eq!(
            owners,
            vec![
                json!({"reference": "MECH1", "electrical_pads": 0, "primitives": 27, "role": "outline", "scored": false}),
                json!({"reference": "SLOT1", "electrical_pads": 2, "primitives": 1, "role": "cutout", "scored": true}),
            ],
            "{response}"
        );
        assert_eq!(
            response["outline_contours"],
            json!([
                {"role": "external", "references": ["MECH1"], "primitives": 19,
                 "bbox": {"x_min": 30.0, "y_min": 50.0, "x_max": 170.0, "y_max": 150.0}},
                {"role": "cutout", "references": ["MECH1"], "primitives": 8,
                 "bbox": {"x_min": 67.875, "y_min": 111.3335, "x_max": 92.125, "y_max": 118.6665}},
                {"role": "cutout", "references": ["SLOT1"], "primitives": 1,
                 "bbox": {"x_min": 137.0, "y_min": 69.0, "x_max": 143.0, "y_max": 71.0}},
            ]),
            "{response}"
        );
        let warnings = response["warnings"].to_string();
        assert!(
            warnings.contains("Edge.Cuts graphics of MECH1")
                && warnings.contains("manual import-cleanup")
                && warnings.contains("having no electrical pads and being the outline: MECH1."),
            "{response}"
        );
    }

    /// MECH1 flipped to the back with two mounting holes: holes are not
    /// electrical pads, so it is still the board and not a part.
    #[tokio::test]
    async fn a_carrier_with_mounting_holes_only_is_not_a_part() {
        let response = score(&footprint_outline_fixture("mech1_back")).await;
        assert_eq!(response["outline_source"], "footprint", "{response}");
        assert_eq!(
            response["outline_owners"],
            json!([{"reference": "MECH1", "electrical_pads": 0, "primitives": 27,
                    "role": "outline", "scored": false}]),
            "{response}"
        );
        assert_eq!(response["footprints_scored"], 0, "{response}");
    }

    /// MECH1 without its right edge makes no outline, as KiCad's DRC says
    /// (`invalid_outline`): the outline stays missing, the warning names the
    /// gap, and MECH1 stays a part.
    #[tokio::test]
    async fn an_open_footprint_outline_stays_missing_and_says_where() {
        let response = score(&footprint_outline_fixture("open_outline")).await;
        assert_eq!(response["outline_missing"], true, "{response}");
        assert_eq!(response["outline_source"], json!(null), "{response}");
        assert_eq!(response["verdict"], "outline_missing", "{response}");
        assert_eq!(response["footprints_scored"], 1, "{response}");
        assert_eq!(response["outline_contours"], json!([]), "{response}");
        assert!(
            response["warnings"][0].as_str().unwrap().starts_with(
                "The Edge.Cuts graphics of MECH1 make no board outline: an open end at (170.000, "
            ),
            "{response}"
        );
    }

    /// A card-edge footprint whose four lines are the card: a proven
    /// rectangle, so containment and the connector edge are checked, and the
    /// connector, which has pads, is still a part.
    #[tokio::test]
    async fn a_card_edge_outline_is_a_proven_rectangle_and_its_connector_a_part() {
        let response = score(&footprint_outline_fixture("card_edge")).await;
        assert_eq!(response["outline_source"], "footprint", "{response}");
        assert_eq!(response["outline_shape"], "rectangular", "{response}");
        assert_eq!(response["footprints_scored"], 3, "{response}");
        let owners = response["outline_owners"].as_array().unwrap();
        let j1 = owners.iter().find(|o| o["reference"] == "J1").unwrap();
        assert_eq!(
            (&j1["role"], &j1["scored"]),
            (&json!("outline"), &json!(true))
        );
        assert_eq!(
            response["connector_edges"][0]["reference"], "J1",
            "{response}"
        );
        // SLOT1, off the card, is a part outside the proven rectangle.
        assert_eq!(response["verdict"], "hard_fail", "{response}");
        assert_eq!(
            response["hard_failures"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| (f["kind"].clone(), f["references"].clone()))
                .collect::<Vec<_>>(),
            vec![(json!("outside_outline"), json!(["SLOT1"]))],
            "{response}"
        );
        assert_eq!(
            response["warnings"].as_array().unwrap().len(),
            1,
            "{response}"
        );
    }

    /// A slot whose pads lie outside it, alone: holes only, so no outline.
    /// The slot stays a part, and the warning says why.
    #[tokio::test]
    async fn a_board_whose_footprints_cut_holes_only_has_no_outline() {
        let response = score(&footprint_outline_fixture("slot_only")).await;
        assert_eq!(response["outline_missing"], true, "{response}");
        assert_eq!(response["outline_source"], json!(null), "{response}");
        assert_eq!(
            response["outline_owners"],
            json!([{"reference": "SLOT1", "electrical_pads": 2, "primitives": 1,
                    "role": "cutout", "scored": true}]),
            "{response}"
        );
        assert_eq!(response["footprints_scored"], 1, "{response}");
        assert!(
            response["warnings"][0]
                .as_str()
                .unwrap()
                .ends_with("make no board outline: they are cut-outs only; none bounds the board."),
            "{response}"
        );
    }

    /// Two padless footprints that each draw half the outline are both the
    /// board; a padless slot inside it is a cut-out, and stays a part.
    #[tokio::test]
    async fn every_footprint_drawing_the_edge_is_a_carrier_and_a_cutout_one_is_not() {
        let response = score(&footprint_outline_fixture("split_outline")).await;
        assert_eq!(response["outline_source"], "footprint", "{response}");
        let mut owners = response["outline_owners"].as_array().unwrap().clone();
        owners.sort_by_key(|owner| owner["reference"].as_str().unwrap().to_owned());
        assert_eq!(
            owners
                .iter()
                .map(|o| (
                    o["reference"].clone(),
                    o["role"].clone(),
                    o["scored"].clone()
                ))
                .collect::<Vec<_>>(),
            vec![
                (json!("HALF_A"), json!("outline"), json!(false)),
                (json!("HALF_B"), json!("outline"), json!(false)),
                (json!("SLOTN"), json!("cutout"), json!(true)),
            ],
            "{response}"
        );
        let mut external = response["outline_contours"][0]["references"].clone();
        external
            .as_array_mut()
            .unwrap()
            .sort_by_key(|r| r.to_string());
        assert_eq!(external, json!(["HALF_A", "HALF_B"]), "{response}");
        assert_eq!(response["footprints_scored"], 1, "{response}");
    }

    /// A board that draws its own Edge.Cuts reads them as before, and says so.
    #[tokio::test]
    async fn a_board_that_draws_its_own_outline_names_the_board_as_its_source() {
        let response = score(std::path::Path::new(FIXTURE)).await;
        assert_eq!(response["outline_source"], "board", "{response}");
        assert_eq!(response["outline_owners"], json!([]), "{response}");
        assert_eq!(response["warnings"], json!([]), "{response}");
    }

    /// Move ONE footprint's root anchor by string surgery on the
    /// KiCad-authored fixture, the way
    /// `overlapping_courtyards_are_a_hard_fail_naming_the_pair` does: the
    /// geometry changes, every KiCad-written detail around it does not.
    fn fixture_with_moved_root(from: &str, to: &str) -> String {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        assert_eq!(
            fixture.matches(from).count(),
            1,
            "surgery anchor must be unique: {from}"
        );
        fixture.replace(from, to)
    }

    /// The line range of ONE footprint's block: from its `(footprint …)` header
    /// down to that footprint's own closing paren. Shared by the rewriters so
    /// they cannot disagree about where a footprint ends.
    fn footprint_block_range(lines: &[&str], reference: &str) -> (usize, usize) {
        let marker = format!(r#"(property "Reference" "{reference}""#);
        let r = lines
            .iter()
            .position(|l| l.contains(&marker))
            .expect("reference not present in fixture");
        let start = lines[..r]
            .iter()
            .rposition(|l| l.trim_start().starts_with("(footprint "))
            .expect("reference has no enclosing footprint");
        let end = start
            + lines[start..]
                .iter()
                .position(|l| *l == "\t)")
                .expect("footprint block never closes");
        (start, end)
    }

    /// Replace EVERY occurrence of each pattern inside one footprint's block,
    /// unlike `rewrite_inside_footprint`, which demands exactly one hit per
    /// pattern. A footprint's layer names repeat once per pad and per graphic,
    /// which is precisely what flipping a part to the far face has to rewrite.
    fn replace_all_inside_footprint(
        content: &str,
        reference: &str,
        rewrites: &[(&str, &str)],
    ) -> String {
        let lines: Vec<&str> = content.lines().collect();
        let (start, end) = footprint_block_range(&lines, reference);
        let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        for (from, to) in rewrites {
            let mut hits = 0usize;
            for line in &mut out[start..=end] {
                if line.contains(from) {
                    *line = line.replace(from, to);
                    hits += 1;
                }
            }
            assert!(hits > 0, "{from} never appears inside {reference}");
        }
        let nl = String::from_utf8(vec![10]).unwrap();
        out.join(&nl)
    }

    /// Move one footprint to the far face the way KiCad's own flip does —
    /// every front layer it draws on becomes the back one, `(layer "F.Cu")`
    /// included, which is where `FootprintCourtyard::layer_side` is read from.
    /// The courtyard survives the move: the scan accepts `B.CrtYd` alongside
    /// `F.CrtYd` (board.rs:596), so the bbox and every distance in these tests
    /// are unchanged by the flip.
    fn flip_footprint_to_back(content: &str, reference: &str) -> String {
        replace_all_inside_footprint(
            content,
            reference,
            &[
                (r#""F.Cu""#, r#""B.Cu""#),
                (r#""F.Mask""#, r#""B.Mask""#),
                (r#""F.Paste""#, r#""B.Paste""#),
                (r#""F.SilkS""#, r#""B.SilkS""#),
                (r#""F.CrtYd""#, r#""B.CrtYd""#),
                (r#""F.Fab""#, r#""B.Fab""#),
            ],
        )
    }

    /// Turn one footprint's plated-through pads into single-face SMD pads,
    /// leaving its geometry and nets alone. `*.Cu` is KiCad's "every copper
    /// layer" wildcard, which is what makes a through-hole pin reachable from
    /// the far face at all.
    fn make_pads_surface_mount(content: &str, reference: &str) -> String {
        replace_all_inside_footprint(
            content,
            reference,
            &[(r#"(layers "*.Cu" "*.Mask")"#, r#"(layers "F.Cu" "F.Mask")"#)],
        )
    }

    /// Rewrite text inside ONE footprint's block, leaving every other footprint
    /// alone. Line-scoped like `lock_footprint`: find the block enclosing the
    /// Reference property, stop at that footprint's own closing paren, so a
    /// string several parts share is only rewritten here.
    fn rewrite_inside_footprint(
        content: &str,
        reference: &str,
        rewrites: &[(String, String)],
    ) -> String {
        let lines: Vec<&str> = content.lines().collect();
        let (start, end) = footprint_block_range(&lines, reference);
        let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        let mut rewritten = 0usize;
        for line in &mut out[start..=end] {
            for (from, to) in rewrites {
                if line.contains(from.as_str()) {
                    *line = line.replace(from.as_str(), to.as_str());
                    rewritten += 1;
                    break;
                }
            }
        }
        assert_eq!(
            rewritten,
            rewrites.len(),
            "every rewrite must land inside {reference}"
        );
        let nl = String::from_utf8(vec![10]).unwrap();
        out.join(&nl)
    }

    /// Retag one footprint's pad nets, by net name.
    fn rewrite_footprint_nets(content: &str, reference: &str, rewrites: &[(&str, &str)]) -> String {
        let rewrites: Vec<(String, String)> = rewrites
            .iter()
            .map(|(from, to)| (format!(r#"(net "{from}")"#), format!(r#"(net "{to}")"#)))
            .collect();
        rewrite_inside_footprint(content, reference, &rewrites)
    }

    /// Retag one footprint's `Value` property — the field `decoupling_limit_mm`
    /// classifies a capacitor's family from, so a fixture cap can be moved to
    /// another family without inventing a second board.
    fn rewrite_footprint_value(content: &str, reference: &str, from: &str, to: &str) -> String {
        let rewrites = vec![(
            format!(r#"(property "Value" "{from}""#),
            format!(r#"(property "Value" "{to}""#),
        )];
        rewrite_inside_footprint(content, reference, &rewrites)
    }

    fn write_variant(dir: &tempfile::TempDir, name: &str, content: String) -> std::path::PathBuf {
        let path = dir.path().join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    /// #411: a 100nF cap sitting on a connector's own VCC/GND pins is
    /// interface/EMI filtering for that cable, not a bypass cap that wandered
    /// away from the MCU across the board. It used to cost 15 points and name
    /// the distant IC in the detail.
    ///
    /// Surgery: C1's root anchor moves from (20, 15) to (16, 20), beside J1 —
    /// the fixture's 4-pin header, whose pads carry VCC, GND and /SIG_IN, so
    /// it shares both of C1's nets. Hand arithmetic from the fixture's own
    /// coordinates:
    ///
    /// - C1's courtyard rect (−0.91, −0.460001)..(0.91, 0.46) puts its bbox at
    ///   (15.09, 19.539999)..(16.91, 20.46), center (16, 19.9999995).
    /// - J1's bbox is (3.229999, 18.23)..(14.39, 21.77) (hand-computed in
    ///   `kicad_fixture_passes_at_70_with_only_the_decoupling_deduction`), so
    ///   0.7 mm of clear air separates the two bboxes — no courtyard overlap.
    /// - Cap center to J1's bbox edge: dx = 16 − 14.39 = 1.61, dy = 0 (the
    ///   center's y is inside J1's y span) → 1.61 mm ≤ the 2.5 mm 100nF limit
    ///   → interface filtering.
    /// - Cap center to U1's bbox (21.299999, 17.299999)..(28.699999, 22.7):
    ///   dx = 5.3, dy = 0 → 5.3 mm > 2.5 mm, which is the deduction this
    ///   exemption suppresses.
    ///
    /// C2 is untouched at (30, 15): 2.642 mm from U1 (still over the limit)
    /// and 15.61 mm from J1, so it still deducts. The exemption silences one
    /// cap, not the check. Score: 100 − 15 = 85.
    #[tokio::test]
    async fn a_cap_on_a_shared_net_connector_is_interface_filtering_not_a_decoupling_defect() {
        let dir = tempfile::tempdir().unwrap();
        let board = write_variant(
            &dir,
            "cap_on_connector.kicad_pcb",
            fixture_with_moved_root("(at 20 15)", "(at 16 20)"),
        );

        let response = score(&board).await;
        assert_eq!(response["verdict"], "pass", "{response}");
        assert_eq!(response["hard_failures"].as_array().unwrap().len(), 0);
        assert_eq!(response["score"], 85, "only C2 still deducts: {response}");

        // The surviving deduction names C2 alone — C1 is gone from it.
        let deductions = response["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{response}");
        assert_eq!(deductions[0]["kind"], "decoupling");
        assert_eq!(deductions[0]["points"], 15);
        assert_eq!(deductions[0]["references"], json!(["C2"]));
        assert!(
            !deductions[0]["detail"].as_str().unwrap().contains("C1"),
            "{response}"
        );

        // The waiver is reported, not silent: a check that ran and was
        // exempted must be distinguishable from a check that never fired.
        let filters = response["interface_filter_caps"].as_array().unwrap();
        assert_eq!(filters.len(), 1, "{response}");
        assert_eq!(filters[0]["reference"], "C1");
        assert_eq!(filters[0]["value"], "100nF");
        assert_eq!(filters[0]["connector"], "J1");
        assert_eq!(filters[0]["connector_distance_mm"], 1.61);
        assert_eq!(filters[0]["limit_mm"], 2.5);

        // C1 shares VCC/GND with U1, so it was never "nothing to decouple".
        assert_eq!(response["uncoupled_caps"].as_array().unwrap().len(), 0);
    }

    /// The exemption must not become a way to switch the rule off. Same
    /// surgery, 2 mm further: C1 lands at (18, 20), which is 3.61 mm from J1's
    /// bbox and 3.3 mm from U1's — over the 2.5 mm limit on BOTH counts. A cap
    /// that is far from everything is still a placement defect, so both caps
    /// deduct and the score stays at the fixture's 70.
    #[tokio::test]
    async fn a_cap_far_from_both_its_ic_and_the_connector_still_deducts() {
        let dir = tempfile::tempdir().unwrap();
        let board = write_variant(
            &dir,
            "cap_far_from_both.kicad_pcb",
            fixture_with_moved_root("(at 20 15)", "(at 18 20)"),
        );

        let response = score(&board).await;
        assert_eq!(response["score"], 70, "{response}");
        let deductions = response["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{response}");
        assert_eq!(deductions[0]["kind"], "decoupling");
        assert_eq!(deductions[0]["points"], 30);
        let refs = deductions[0]["references"].as_array().unwrap();
        assert!(
            refs.contains(&json!("C1")) && refs.contains(&json!("C2")),
            "{response}"
        );
        let detail = deductions[0]["detail"].as_str().unwrap();
        assert!(
            detail.contains("3.3"),
            "hand-computed C1 distance: {detail}"
        );
        assert_eq!(
            response["interface_filter_caps"].as_array().unwrap().len(),
            0
        );
    }

    /// Proximity alone is not the exemption — the cap has to be on nets the
    /// connector actually carries. C1 sits at (16, 20), 1.61 mm from J1 exactly
    /// as in the #411 repro, but J1's VCC and GND pads are retagged to nets J1
    /// already owns (/SIG_IN and its unconnected pin 4), leaving J1 and C1
    /// net-disjoint. C1 still shares VCC/GND with U1 at 5.3 mm, so the
    /// deduction stands and both caps are named.
    #[tokio::test]
    async fn a_cap_beside_a_connector_it_shares_no_net_with_still_deducts() {
        let dir = tempfile::tempdir().unwrap();
        let moved = fixture_with_moved_root("(at 20 15)", "(at 16 20)");
        let retagged = rewrite_footprint_nets(
            &moved,
            "J1",
            &[("VCC", "/SIG_IN"), ("GND", "unconnected-(J1-Pin_4-Pad4)")],
        );
        let board = write_variant(&dir, "cap_beside_foreign_connector.kicad_pcb", retagged);

        let response = score(&board).await;
        assert_eq!(response["score"], 70, "{response}");
        let deductions = response["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{response}");
        assert_eq!(deductions[0]["points"], 30);
        let refs = deductions[0]["references"].as_array().unwrap();
        assert!(
            refs.contains(&json!("C1")) && refs.contains(&json!("C2")),
            "{response}"
        );
        assert!(
            deductions[0]["detail"].as_str().unwrap().contains("5.3"),
            "{response}"
        );
        assert_eq!(
            response["interface_filter_caps"].as_array().unwrap().len(),
            0
        );
    }

    /// A cap on the FAR face of a plated-through connector is still filtering
    /// that cable (@ncolomer's board on #411: C1 on B.Cu under an F.Cu JST
    /// header). The connector's copper is present on both faces, so a cap
    /// below its pins is electrically on them; only horizontal distance
    /// decides. Same 1.61 mm geometry as the #411 repro, C1 flipped to the
    /// back: J1's pads are `(layers "*.Cu" "*.Mask")`, so the exemption holds
    /// and the score stays 85.
    #[tokio::test]
    async fn a_cap_on_the_far_face_of_a_through_hole_connector_is_still_interface_filtering() {
        let dir = tempfile::tempdir().unwrap();
        let moved = fixture_with_moved_root("(at 20 15)", "(at 16 20)");
        let flipped = flip_footprint_to_back(&moved, "C1");
        let board = write_variant(&dir, "cap_under_tht_connector.kicad_pcb", flipped);

        let response = score(&board).await;
        assert_eq!(response["score"], 85, "{response}");
        let deductions = response["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{response}");
        assert_eq!(deductions[0]["references"], json!(["C2"]));

        let filters = response["interface_filter_caps"].as_array().unwrap();
        assert_eq!(filters.len(), 1, "{response}");
        assert_eq!(filters[0]["reference"], "C1");
        assert_eq!(filters[0]["connector"], "J1");
        assert_eq!(filters[0]["connector_distance_mm"], 1.61);
    }

    /// The far-face allowance is the through-hole copper, not the geometry.
    /// Identical board to the test above, except J1's pads are retagged from
    /// `*.Cu` to `F.Cu` — an SMD header, whose copper a cap on B.Cu cannot
    /// touch however close it looks from above. The exemption must not fire,
    /// so C1 deducts again at its 5.3 mm from U1 and the score returns to 70.
    #[tokio::test]
    async fn a_cap_on_the_far_face_of_a_surface_mount_connector_is_not_interface_filtering() {
        let dir = tempfile::tempdir().unwrap();
        let moved = fixture_with_moved_root("(at 20 15)", "(at 16 20)");
        let flipped = flip_footprint_to_back(&moved, "C1");
        let smd_header = make_pads_surface_mount(&flipped, "J1");
        let board = write_variant(&dir, "cap_under_smd_connector.kicad_pcb", smd_header);

        let response = score(&board).await;
        assert_eq!(response["score"], 70, "{response}");
        let deductions = response["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{response}");
        assert_eq!(deductions[0]["points"], 30);
        let refs = deductions[0]["references"].as_array().unwrap();
        assert!(
            refs.contains(&json!("C1")) && refs.contains(&json!("C2")),
            "{response}"
        );
        assert!(
            deductions[0]["detail"].as_str().unwrap().contains("5.3"),
            "{response}"
        );
        assert_eq!(
            response["interface_filter_caps"].as_array().unwrap().len(),
            0
        );
    }

    /// One shared net is not enough. A two-terminal filter cap belongs to the
    /// cable only if the connector carries BOTH of its nets; sharing just the
    /// board-wide ground makes any cap that drifts near any connector look
    /// like interface filtering. J1's VCC pad is retagged to /SIG_IN, a net J1
    /// already owns, leaving GND as the single overlap with C1. Geometry is
    /// untouched — 1.61 mm from J1, 5.3 mm from U1 — so only the net rule can
    /// decide, and it deducts.
    #[tokio::test]
    async fn a_cap_sharing_only_ground_with_the_connector_still_deducts() {
        let dir = tempfile::tempdir().unwrap();
        let moved = fixture_with_moved_root("(at 20 15)", "(at 16 20)");
        let ground_only = rewrite_footprint_nets(&moved, "J1", &[("VCC", "/SIG_IN")]);
        let board = write_variant(&dir, "cap_sharing_only_ground.kicad_pcb", ground_only);

        let response = score(&board).await;
        assert_eq!(response["score"], 70, "{response}");
        let deductions = response["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{response}");
        assert_eq!(deductions[0]["points"], 30);
        let refs = deductions[0]["references"].as_array().unwrap();
        assert!(
            refs.contains(&json!("C1")) && refs.contains(&json!("C2")),
            "{response}"
        );
        assert!(
            deductions[0]["detail"].as_str().unwrap().contains("5.3"),
            "{response}"
        );
        assert_eq!(
            response["interface_filter_caps"].as_array().unwrap().len(),
            0
        );
    }

    /// The exemption deliberately leaves `uncoupled_caps` alone. C1 sits on
    /// J1's pins, but its own pads are retagged to J1's other two nets, so it
    /// shares nothing with any IC: it never reaches the distance rule, and
    /// "nothing to decouple" stays the honest report for it rather than being
    /// relabelled as a waived deduction. C2 still deducts → 85.
    #[tokio::test]
    async fn a_connector_cap_sharing_no_net_with_any_ic_is_still_reported_uncoupled() {
        let dir = tempfile::tempdir().unwrap();
        let moved = fixture_with_moved_root("(at 20 15)", "(at 16 20)");
        let retagged = rewrite_footprint_nets(
            &moved,
            "C1",
            &[("VCC", "/SIG_IN"), ("GND", "unconnected-(J1-Pin_4-Pad4)")],
        );
        let board = write_variant(&dir, "connector_cap_uncoupled.kicad_pcb", retagged);

        let response = score(&board).await;
        assert_eq!(response["uncoupled_caps"], json!(["C1"]), "{response}");
        assert_eq!(
            response["interface_filter_caps"].as_array().unwrap().len(),
            0
        );
        assert_eq!(response["score"], 85, "{response}");
        assert_eq!(response["deductions"][0]["references"], json!(["C2"]));
    }

    /// `interface_filter_caps` means "a deduction was waived", not "a cap is
    /// near a connector" — a cap that satisfies the decoupling rule outright
    /// is reported by neither list.
    ///
    /// Two surgeries put one cap inside both limits at once, which the stock
    /// fixture cannot do (U1 and J1 are 6.91 mm apart in x): U1's anchor moves
    /// from (25, 20) to (19, 20) — bbox (15.299999, 17.299999)..(22.699999,
    /// 22.7), still 0.91 mm clear of J1's bbox — and C1's from (20, 15) to
    /// (14, 16), above both (below is R1's spot at (15, 25)). Hand arithmetic:
    /// C1's center (14, 15.9999995) is dx 1.3 / dy 1.3 → 1.838 mm from U1's
    /// bbox and dx 0 / dy 2.23 → 2.23 mm from J1's, both inside the 2.5 mm
    /// limit. C2 is now 7.654 mm from the relocated U1, so it alone deducts
    /// → 85.
    #[tokio::test]
    async fn a_cap_within_both_limits_is_neither_a_violation_nor_a_reported_waiver() {
        let dir = tempfile::tempdir().unwrap();
        let moved_ic = fixture_with_moved_root("(at 25 20)", "(at 19 20)");
        assert_eq!(moved_ic.matches("(at 20 15)").count(), 1);
        let board = write_variant(
            &dir,
            "cap_within_both_limits.kicad_pcb",
            moved_ic.replace("(at 20 15)", "(at 14 16)"),
        );

        let response = score(&board).await;
        assert_eq!(response["verdict"], "pass", "{response}");
        assert_eq!(response["score"], 85, "{response}");
        assert_eq!(response["deductions"][0]["references"], json!(["C2"]));
        assert!(
            response["deductions"][0]["detail"]
                .as_str()
                .unwrap()
                .contains("7.654"),
            "{response}"
        );
        // C1 broke no rule, so nothing was waived on its behalf.
        assert_eq!(
            response["interface_filter_caps"].as_array().unwrap().len(),
            0,
            "{response}"
        );
        assert_eq!(response["uncoupled_caps"].as_array().unwrap().len(), 0);
    }

    /// The exemption is measured against the cap's OWN family limit, not
    /// against the 2.5 mm of the 100nF family every other test here uses. With
    /// only 100nF caps on the board, a hard-coded `2.5` and `limit_mm` are
    /// indistinguishable, and the claim that this exemption can never be looser
    /// than the rule it waives would be untested.
    ///
    /// So: C1's Value becomes `1uF` (family limit 5.0 mm) and its anchor moves
    /// from (20, 15) to (16, 15) — off the U1/J1 axis, because the 6.91 mm gap
    /// between J1's bbox and U1's cannot hold a point that is both > 5 mm from
    /// U1 and > 2.5 mm from J1 on a straight line between them. Hand arithmetic
    /// from the fixture's own coordinates, cap center (16, 14.9999995):
    ///
    /// - To J1's bbox (3.229999, 18.23)..(14.39, 21.77): dx = 16 − 14.39 =
    ///   1.61, dy = 18.23 − 15 = 3.23 → √(2.5921 + 10.4329) = 3.609 mm. That is
    ///   ABOVE 2.5 mm and BELOW the 1uF limit of 5.0 mm — the whole point.
    /// - To U1's bbox (21.299999, 17.299999)..(28.699999, 22.7): dx = 5.3,
    ///   dy = 2.3 → √(28.09 + 5.29) = 5.778 mm > 5.0 mm, so the cap really does
    ///   reach the exemption instead of passing the IC rule outright.
    /// - C1's bbox (15.09, 14.539999)..(16.91, 15.46) touches nothing: J1
    ///   starts at y 18.23, U1 at x 21.3, R1 sits at (15, 25).
    ///
    /// Real code exempts C1 (3.609 ≤ 5.0) and scores 85 with C2 alone. A build
    /// that compares against a hard-coded 2.5 deducts for C1 and scores 70.
    #[tokio::test]
    async fn the_exemption_uses_the_caps_own_family_limit_not_the_100nf_one() {
        let dir = tempfile::tempdir().unwrap();
        let moved = fixture_with_moved_root("(at 20 15)", "(at 16 15)");
        let board = write_variant(
            &dir,
            "bulk_cap_on_connector.kicad_pcb",
            rewrite_footprint_value(&moved, "C1", "100nF", "1uF"),
        );

        let response = score(&board).await;
        assert_eq!(response["verdict"], "pass", "{response}");
        assert_eq!(response["hard_failures"].as_array().unwrap().len(), 0);
        assert_eq!(
            response["score"], 85,
            "C1 is 3.609 mm from J1, inside its own 5.0 mm limit: {response}"
        );

        let filters = response["interface_filter_caps"].as_array().unwrap();
        assert_eq!(filters.len(), 1, "{response}");
        assert_eq!(filters[0]["reference"], "C1");
        assert_eq!(filters[0]["value"], "1uF");
        assert_eq!(filters[0]["connector"], "J1");
        // Both numbers matter: the distance is over the 100nF family's 2.5 mm,
        // and the limit reported is this cap's own 5.0 mm.
        assert_eq!(filters[0]["connector_distance_mm"], 3.609);
        assert_eq!(filters[0]["limit_mm"], 5.0);

        // C2 is untouched 100nF and still deducts — the families do not bleed.
        assert_eq!(response["deductions"][0]["references"], json!(["C2"]));
        assert_eq!(response["deductions"][0]["points"], 15);
        assert_eq!(response["uncoupled_caps"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_missing_board_file_is_a_structured_file_not_found() {
        let result = handle_score_placement(
            &json!({ "board": "Z:/nope/definitely_absent.kicad_pcb" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("file_not_found")
        );
    }

    async fn text_of(result: &CallToolResult) -> serde_json::Value {
        copperpour_tool_api::test_support::result_json(result)
    }

    use copperpour_tool_api::test_support::result_text;

    fn fixture_copy(dir: &tempfile::TempDir) -> std::path::PathBuf {
        let path = dir.path().join("board.kicad_pcb");
        std::fs::copy(FIXTURE, &path).unwrap();
        path
    }

    #[tokio::test]
    async fn served_decoupling_blocks_unproven_containment_without_writing() {
        // Combine footprints and the concave outline from two KiCad-written
        // fixtures. Retag the original rectangular edges so only the real
        // concave polygon defines the outline.
        let outline = std::fs::read_to_string(GR_POLY_FIXTURE).unwrap();
        let polygon = &outline
            [outline.find("\t(gr_poly").unwrap()..outline.find("\t(embedded_fonts").unwrap()];
        let mut content = std::fs::read_to_string(FIXTURE)
            .unwrap()
            .replace("(layer \"Edge.Cuts\")", "(layer \"Dwgs.User\")");
        content.insert_str(content.rfind(')').unwrap(), polygon);
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("unproven.kicad_pcb");
        std::fs::write(&board, content).unwrap();
        let before = std::fs::read(&board).unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        for (id, dry_run) in [(5944, true), (5945, false)] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": id, "method": "tools/call",
                    "params": { "name": "place_decoupling_caps", "arguments": {
                        "board": board.to_string_lossy(), "ic_reference": "U1",
                        "capacitor_references": ["C1", "C2"], "dry_run": dry_run
                    }}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            if dry_run {
                assert_eq!(response["isError"], false, "{body}");
                assert_eq!(body["verdict_after_plan"], "outline_unproven", "{body}");
                assert_eq!(body["plan_status"], "blocked", "{body}");
                assert!(
                    body["blocking_reasons"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|reason| reason.as_str().unwrap().contains("outline is unproven")),
                    "{body}"
                );
            } else {
                assert_eq!(response["isError"], true, "{body}");
                assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
                assert_eq!(
                    body["error"]["operation"], "place_decoupling_caps",
                    "{body}"
                );
            }
            assert_eq!(std::fs::read(&board).unwrap(), before);
        }
    }

    fn ctx_with_open_board(
        board: &std::path::Path,
    ) -> (ToolContext, crate::test_support::MockIpcServer) {
        let server =
            crate::tools::pcb_board::board_mock::spawn_kicad_holding_board(board, |_| None);
        let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());
        (ctx, server)
    }

    /// The decoupling planner must clear the fixture's only deduction: C1/C2
    /// currently sit 7.071 mm from U1 (score 70); a row below U1's courtyard
    /// clears the decoupling check entirely (confirmed by direct run: score
    /// goes 70 → 100, verdict "pass"). #596 requires the caller to name the
    /// exact capacitors — no net-sharing discovery — and the response must
    /// report `plan_status: "applicable"` with no blocking reasons for this
    /// legitimately improving plan.
    #[tokio::test]
    async fn decoupling_plan_moves_caps_beside_u1_and_reports_honest_scores() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U1",
                "capacitor_references": ["C1", "C2"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let response = text_of(&result).await;
        assert_eq!(response["dry_run"], true);
        assert_eq!(response["side"], "bottom");
        assert_eq!(response["plan_status"], "applicable", "{response}");
        assert_eq!(
            response["blocking_reasons"].as_array().unwrap().len(),
            0,
            "{response}"
        );
        let moves = response["planned_moves"].as_array().unwrap();
        assert_eq!(moves.len(), 2, "C1 and C2: {response}");
        for mv in moves {
            let y = mv["to"]["y"].as_f64().unwrap();
            assert!(
                (23.0..25.0).contains(&y),
                "cap lands just below U1's courtyard (y_max 22.7): {mv}"
            );
            let x = mv["to"]["x"].as_f64().unwrap();
            assert!((23.0..27.0).contains(&x), "row centered on U1 x=25: {mv}");
        }
        assert_eq!(response["score_before"], 70);
        assert_eq!(response["score_after_plan"], 100, "{response}");
        assert_eq!(response["verdict_after_plan"], "pass");
    }

    #[tokio::test]
    async fn decoupling_plan_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let args = json!({
            "board": board.to_string_lossy(),
            "ic_reference": "U1",
            "capacitor_references": ["C1", "C2"],
        });
        let a = text_of(&handle_place_decoupling(&args, &test_ctx()).await.unwrap()).await;
        let b = text_of(&handle_place_decoupling(&args, &test_ctx()).await.unwrap()).await;
        assert_eq!(a, b);
    }

    /// Caller-supplied order must not change the plan: the row is always
    /// laid out in reference order.
    #[tokio::test]
    async fn decoupling_plan_ignores_requested_reference_order() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let forward = json!({
            "board": board.to_string_lossy(),
            "ic_reference": "U1",
            "capacitor_references": ["C1", "C2"],
        });
        let reversed = json!({
            "board": board.to_string_lossy(),
            "ic_reference": "U1",
            "capacitor_references": ["C2", "C1"],
        });
        let a = text_of(
            &handle_place_decoupling(&forward, &test_ctx())
                .await
                .unwrap(),
        )
        .await;
        let b = text_of(
            &handle_place_decoupling(&reversed, &test_ctx())
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(a, b);
    }

    #[tokio::test]
    async fn decoupling_refuses_an_absent_ic() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U99",
                "capacitor_references": ["C1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
    }

    #[tokio::test]
    async fn decoupling_refuses_a_missing_capacitor_references_argument() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_place_decoupling(
            &json!({ "board": board.to_string_lossy(), "ic_reference": "U1" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        assert!(result_text(&result).contains("capacitor_references"));
    }

    #[tokio::test]
    async fn decoupling_refuses_an_empty_capacitor_references_list() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U1",
                "capacitor_references": [],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
    }

    /// #596: this tool never discovers candidates by net — an unrelated cap
    /// (however tempting a shared GND makes it) is only ever placed if the
    /// caller names it, and a nonexistent reference is a structured error
    /// naming exactly what was wrong, not a silent skip.
    #[tokio::test]
    async fn decoupling_refuses_an_unknown_reference() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U1",
                "capacitor_references": ["C404"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
        let text = result_text(&result);
        assert!(text.contains("C404"), "{text}");
    }

    /// Exact caller selection is the design-intent boundary. A present
    /// footprint is accepted without a reference-prefix or value-family
    /// heuristic, even when its designator is not C*.
    #[tokio::test]
    async fn decoupling_does_not_second_guess_an_exact_existing_reference() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U1",
                "capacitor_references": ["R1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let body = text_of(&result).await;
        assert_eq!(body["planned_moves"][0]["reference"], "R1", "{body}");
    }

    #[tokio::test]
    async fn decoupling_refuses_a_duplicate_capacitor_reference() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U1",
                "capacitor_references": ["C1", "C1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("invalid_argument")
        );
    }

    /// A plan that cannot possibly help — reapplying the same row to a board
    /// it was already applied to — must be BLOCKED, not silently accepted:
    /// the second dry run reports `plan_status: "blocked"` naming the lack
    /// of improvement, and apply refuses before writing anything.
    #[tokio::test]
    async fn decoupling_blocks_a_plan_that_does_not_improve_the_score() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let args = json!({
            "board": board.to_string_lossy(),
            "ic_reference": "U1",
            "capacitor_references": ["C1", "C2"],
            "dry_run": false,
        });
        let first = text_of(&handle_place_decoupling(&args, &test_ctx()).await.unwrap()).await;
        assert_eq!(first["plan_status"], "applicable", "{first}");
        assert_eq!(first["score_after"], 100, "{first}");

        let before_second = std::fs::read(&board).unwrap();
        let second_dry = text_of(
            &handle_place_decoupling(
                &json!({
                    "board": board.to_string_lossy(),
                    "ic_reference": "U1",
                    "capacitor_references": ["C1", "C2"],
                }),
                &test_ctx(),
            )
            .await
            .unwrap(),
        )
        .await;
        assert_eq!(second_dry["plan_status"], "blocked", "{second_dry}");
        let reasons = second_dry["blocking_reasons"].as_array().unwrap();
        assert!(
            reasons
                .iter()
                .any(|r| r.as_str().unwrap().contains("does not improve")),
            "{second_dry}"
        );

        let second_apply = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U1",
                "capacitor_references": ["C1", "C2"],
                "dry_run": false,
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(second_apply.is_error, "{second_apply:?}");
        assert_eq!(
            std::fs::read(&board).unwrap(),
            before_second,
            "a blocked apply must not write"
        );
    }

    /// #596's own repro: a row whose planned targets fall outside the board
    /// outline must be blocked, naming the offending reference and its
    /// planned coordinates, not silently executed.
    #[tokio::test]
    async fn decoupling_blocks_a_plan_landing_outside_the_board_outline() {
        let dir = tempfile::tempdir().unwrap();
        let board = write_variant(
            &dir,
            "u1_near_bottom_edge.kicad_pcb",
            fixture_with_moved_root("(at 25 20)", "(at 25 42)"),
        );
        let result = handle_place_decoupling(
            &json!({
                "board": board.to_string_lossy(),
                "ic_reference": "U1",
                "capacitor_references": ["C1", "C2"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let response = text_of(&result).await;
        assert_eq!(response["plan_status"], "blocked", "{response}");
        let reasons = response["blocking_reasons"].as_array().unwrap();
        assert!(
            reasons
                .iter()
                .any(|r| r.as_str().unwrap().contains("outside the board outline")),
            "{response}"
        );
    }

    /// The public MCP route must expose the same refusal reasons during dry
    /// run and apply, and a refused apply must leave the board byte-identical.
    #[tokio::test]
    async fn served_decoupling_block_is_structured_and_does_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let board = write_variant(
            &dir,
            "u1_near_bottom_edge.kicad_pcb",
            fixture_with_moved_root("(at 25 20)", "(at 25 42)"),
        );
        let before = std::fs::read(&board).unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let call = |id, dry_run| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": "place_decoupling_caps",
                    "arguments": {
                        "board": board.to_string_lossy(),
                        "ic_reference": "U1",
                        "capacitor_references": ["C1", "C2"],
                        "dry_run": dry_run
                    }
                }
            })
        };

        let dry_response = handler
            .handle_message(call(596, true))
            .await
            .unwrap()
            .result
            .unwrap();
        let dry_body: serde_json::Value =
            serde_json::from_str(dry_response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(dry_response["isError"], json!(false), "{dry_body}");
        assert_eq!(dry_body["plan_status"], "blocked", "{dry_body}");
        let dry_reasons = dry_body["blocking_reasons"].clone();
        assert!(dry_reasons.as_array().is_some_and(|r| !r.is_empty()));

        let apply_response = handler
            .handle_message(call(597, false))
            .await
            .unwrap()
            .result
            .unwrap();
        let apply_body: serde_json::Value =
            serde_json::from_str(apply_response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(apply_response["isError"], json!(true), "{apply_body}");
        assert_eq!(apply_body["error"]["kind"], "plan_blocked", "{apply_body}");
        assert_eq!(apply_body["error"]["operation"], "place_decoupling_caps");
        assert_eq!(apply_body["error"]["reasons"], dry_reasons);
        assert_eq!(
            std::fs::read(&board).unwrap(),
            before,
            "a plan_blocked refusal must not write"
        );
    }

    #[tokio::test]
    async fn decoupling_apply_refuses_the_exact_open_board() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let before = std::fs::read(&board).unwrap();
        let (ctx, _server) = ctx_with_open_board(&board);
        let result = handle_place_decoupling(
            &json!({
                "board": board,
                "ic_reference": "U1",
                "capacitor_references": ["C1", "C2"],
                "dry_run": false,
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error);
        assert!(result_text(&result).contains("place_decoupling_caps"));
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn decoupling_apply_proceeds_when_a_different_board_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let other = dir.path().join("other.kicad_pcb");
        std::fs::write(&other, "").unwrap();
        let before = std::fs::read(&board).unwrap();
        let (ctx, _server) = ctx_with_open_board(&other);
        let result = handle_place_decoupling(
            &json!({
                "board": board,
                "ic_reference": "U1",
                "capacitor_references": ["C1", "C2"],
                "dry_run": false,
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{result:?}");
        assert_ne!(std::fs::read(&board).unwrap(), before);
    }

    /// U2 is Analog_BGA-28 with a 4x7 grid at 0.8 mm pitch. Hand count:
    /// perimeter pads = 2*4 + 2*7 - 4 = 18, inner = 28 - 18 = 10 vias.
    /// Dogbone via offset magnitude = 0.55 * 0.8 = 0.44 mm; track width for
    /// pitch 0.8 (> 0.65) is 0.15 mm.
    #[tokio::test]
    async fn bga_fanout_plans_ten_dogbone_vias_at_the_detected_pitch() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_bga_fanout(
            &json!({ "board": board.to_string_lossy(), "reference": "U2" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let plan = text_of(&result).await;
        assert_eq!(plan["pads_total"], 28, "{plan}");
        assert_eq!(plan["pads_outer_ring"], 18);
        assert_eq!(plan["vias"].as_array().unwrap().len(), 10);
        assert_eq!(plan["pitch_detected_mm"], 0.8);
        assert_eq!(plan["track_width_mm"], 0.15);
        for (via, stub) in plan["vias"]
            .as_array()
            .unwrap()
            .iter()
            .zip(plan["stubs"].as_array().unwrap())
        {
            let dx = stub["to"]["x"].as_f64().unwrap() - stub["from"]["x"].as_f64().unwrap();
            let dy = stub["to"]["y"].as_f64().unwrap() - stub["from"]["y"].as_f64().unwrap();
            let magnitude = dx.hypot(dy);
            assert!(
                (magnitude - 0.44).abs() < 0.005,
                "dogbone offset must be 0.55*pitch = 0.44 mm, got {magnitude} for {via}"
            );
        }
    }

    /// The auto-placer must produce a legal layout on the fixture: all 8
    /// parts planned, everything inside the 60x45 outline minus margin, no
    /// planned courtyard overlaps — asserted by re-scoring the PLANNED
    /// content, which reuses the hard-failure checker as the witness.
    #[tokio::test]
    async fn auto_place_plans_a_legal_deterministic_layout() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let args = json!({ "board": board.to_string_lossy() });
        let a = text_of(&handle_auto_place(&args, &test_ctx()).await.unwrap()).await;
        assert_eq!(a["dry_run"], true);
        assert_eq!(a["applied"], false);
        assert_eq!(a["source"], "saved_file");
        assert_eq!(a["plan_status"], "blocked");
        assert!(
            a["blocking_reasons"][0]
                .as_str()
                .unwrap()
                .contains("autonomous whole-board mutation is retired")
        );
        assert_eq!(a["planned_moves"].as_array().unwrap().len(), 8, "{a}");
        assert_ne!(
            a["verdict_after_plan"], "hard_fail",
            "planned layout must be legal: {a}"
        );
        let b = text_of(&handle_auto_place(&args, &test_ctx()).await.unwrap()).await;
        assert_eq!(a, b, "same input, same plan");
    }

    #[tokio::test]
    async fn auto_place_apply_is_retired_and_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let before = std::fs::read(&board).unwrap();
        let result = handle_auto_place(&json!({"board": board, "dry_run": false}), &test_ctx())
            .await
            .unwrap();

        assert!(result.is_error);
        let body: serde_json::Value = serde_json::from_str(result_text(&result)).unwrap();
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(
            body["error"]["operation"], "auto_place_from_schematic",
            "{body}"
        );
        assert!(
            body["error"]["reasons"][0]
                .as_str()
                .unwrap()
                .contains("autonomous whole-board mutation is retired")
        );
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn served_auto_place_apply_is_structured_and_never_writes() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let before = std::fs::read(&board).unwrap();

        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 7541,
                "method": "tools/call",
                "params": {
                    "name": "auto_place_from_schematic",
                    "arguments": { "board": board.to_string_lossy(), "dry_run": false }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();

        assert_eq!(response["isError"], json!(true), "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(
            body["error"]["operation"], "auto_place_from_schematic",
            "{body}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), before, "must not mutate");
    }

    /// #594: a non-rectangular outline cannot back a containment proof, so
    /// `auto_place_from_schematic` must refuse to plan against it — a
    /// BLOCKED refusal, not a plan — regardless of `dry_run`/`apply`.
    #[tokio::test]
    async fn auto_place_refuses_an_unproven_outline_dry_run() {
        let before = std::fs::read(GR_POLY_FIXTURE).unwrap();
        let result = handle_auto_place(
            &json!({ "board": GR_POLY_FIXTURE, "dry_run": true }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(result.is_error, "{result:?}");
        assert!(
            result_text(&result).contains("auto_place_from_schematic"),
            "{result:?}"
        );
        assert_eq!(std::fs::read(GR_POLY_FIXTURE).unwrap(), before);
    }

    #[tokio::test]
    async fn auto_place_refuses_an_unproven_outline_apply() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("gr_poly.kicad_pcb");
        std::fs::copy(GR_POLY_FIXTURE, &board).unwrap();
        let before = std::fs::read(&board).unwrap();
        let result = handle_auto_place(
            &json!({ "board": board.to_string_lossy(), "dry_run": false }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(result.is_error, "{result:?}");
        assert!(
            result_text(&result).contains("auto_place_from_schematic"),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), before, "must not mutate");
    }

    /// #594, mirroring `auto_place_refuses_an_unproven_outline_dry_run` for
    /// `refine_placement_force_directed`.
    #[tokio::test]
    async fn force_directed_refuses_an_unproven_outline_dry_run() {
        let before = std::fs::read(GR_POLY_FIXTURE).unwrap();
        let result = handle_force_directed(
            &json!({ "board": GR_POLY_FIXTURE, "dry_run": true }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(result.is_error, "{result:?}");
        assert!(
            result_text(&result).contains("refine_placement_force_directed"),
            "{result:?}"
        );
        assert_eq!(std::fs::read(GR_POLY_FIXTURE).unwrap(), before);
    }

    #[tokio::test]
    async fn force_directed_refuses_an_unproven_outline_apply() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("gr_poly.kicad_pcb");
        std::fs::copy(GR_POLY_FIXTURE, &board).unwrap();
        let before = std::fs::read(&board).unwrap();
        let result = handle_force_directed(
            &json!({ "board": board.to_string_lossy(), "dry_run": false }),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(result.is_error, "{result:?}");
        assert!(
            result_text(&result).contains("refine_placement_force_directed"),
            "{result:?}"
        );
        assert_eq!(std::fs::read(&board).unwrap(), before, "must not mutate");
    }

    /// Served `tools/call` coverage (not a direct handler call) for #594's
    /// planner refusal: `auto_place_from_schematic` must refuse an unproven
    /// outline through the real MCP dispatch layer, for both `dry_run` and
    /// `apply`, and the apply attempt must leave the board byte-identical.
    #[tokio::test]
    async fn served_auto_place_refuses_an_unproven_outline_and_does_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("gr_poly.kicad_pcb");
        std::fs::copy(GR_POLY_FIXTURE, &board).unwrap();
        let before = std::fs::read(&board).unwrap();

        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let call = |id, dry_run| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": "auto_place_from_schematic",
                    "arguments": { "board": board.to_string_lossy(), "dry_run": dry_run }
                }
            })
        };

        for (id, dry_run) in [(5940, true), (5941, false)] {
            let response = handler
                .handle_message(call(id, dry_run))
                .await
                .unwrap()
                .result
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();

            assert_eq!(
                response["isError"],
                json!(true),
                "dry_run={dry_run}: {body}"
            );
            assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
            assert_eq!(body["error"]["operation"], "auto_place_from_schematic");
            assert_eq!(
                std::fs::read(&board).unwrap(),
                before,
                "dry_run={dry_run}: an unproven-outline refusal must not write"
            );
        }
    }

    /// Served twin of `served_auto_place_refuses_an_unproven_outline_and_does_not_write`
    /// for `refine_placement_force_directed`, the other planner that shares
    /// the same `outline_unproven_refusal` helper.
    #[tokio::test]
    async fn served_force_directed_refuses_an_unproven_outline_and_does_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("gr_poly.kicad_pcb");
        std::fs::copy(GR_POLY_FIXTURE, &board).unwrap();
        let before = std::fs::read(&board).unwrap();

        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let call = |id, dry_run| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": "refine_placement_force_directed",
                    "arguments": { "board": board.to_string_lossy(), "dry_run": dry_run }
                }
            })
        };

        for (id, dry_run) in [(5942, true), (5943, false)] {
            let response = handler
                .handle_message(call(id, dry_run))
                .await
                .unwrap()
                .result
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();

            assert_eq!(
                response["isError"],
                json!(true),
                "dry_run={dry_run}: {body}"
            );
            assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
            assert_eq!(
                body["error"]["operation"],
                "refine_placement_force_directed"
            );
            assert_eq!(
                std::fs::read(&board).unwrap(),
                before,
                "dry_run={dry_run}: an unproven-outline refusal must not write"
            );
        }
    }

    #[tokio::test]
    async fn force_directed_apply_refuses_the_exact_open_board() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let before = std::fs::read(&board).unwrap();
        let (ctx, _server) = ctx_with_open_board(&board);
        let result = handle_force_directed(
            &json!({
                "board": board,
                "references": ["C1"],
                "max_displacement_mm": 20.0,
                "dry_run": false
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error);
        assert!(result_text(&result).contains("refine_placement_force_directed"));
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn force_directed_apply_proceeds_when_a_different_board_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let other = dir.path().join("other.kicad_pcb");
        std::fs::write(&other, "").unwrap();
        let before = std::fs::read(&board).unwrap();
        let (ctx, _server) = ctx_with_open_board(&other);
        let result = handle_force_directed(
            &json!({
                "board": board,
                "references": ["C1"],
                "max_displacement_mm": 20.0,
                "dry_run": false
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(!result.is_error, "{result:?}");
        assert_ne!(std::fs::read(&board).unwrap(), before);
    }

    /// Lock a footprint the way KiCad does, and neither planner may move it
    /// (#350). Before this, `auto_place_from_schematic` relocated every
    /// footprint on the board, locked or not, with no way to exempt one.
    ///
    /// The lock is written exactly as pcbnew writes it — `(locked yes)` as the
    /// footprint's first child, at the file's own indentation — copied from a
    /// KiCad-authored demo board rather than invented here.
    fn lock_footprint(board: &std::path::Path, reference: &str) {
        let content = std::fs::read_to_string(board).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        let marker = format!(r#"(property "Reference" "{reference}""#);
        let r = lines
            .iter()
            .position(|l| l.contains(&marker))
            .expect("reference not present in fixture");
        let f = lines[..r]
            .iter()
            .rposition(|l| l.trim_start().starts_with("(footprint "))
            .expect("reference has no enclosing footprint");
        let indent: String = lines[f + 1]
            .chars()
            .take_while(|c| c.is_whitespace())
            .collect();
        let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        out.insert(f + 1, format!("{indent}(locked yes)"));
        let nl = String::from_utf8(vec![10]).unwrap();
        std::fs::write(board, out.join(&nl)).unwrap();
    }

    #[tokio::test]
    async fn auto_place_holds_footprints_kicad_locked() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let args = json!({ "board": board.to_string_lossy() });
        let moved_u1 = |v: &serde_json::Value| {
            v["planned_moves"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["reference"] == "U1")
        };

        // Premise: unlocked, U1 is one of the parts this planner relocates.
        // Without this the test could pass against a planner that moves nothing.
        let before = text_of(&handle_auto_place(&args, &test_ctx()).await.unwrap()).await;
        assert!(
            moved_u1(&before),
            "premise failed, U1 must move unlocked: {before}"
        );

        lock_footprint(&board, "U1");
        let after = text_of(&handle_auto_place(&args, &test_ctx()).await.unwrap()).await;
        assert!(!moved_u1(&after), "locked U1 was still relocated: {after}");
        assert!(
            after["held"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["reference"] == "U1" && h["reason"] == "locked in kicad"),
            "the response must say what it refused to move: {after}"
        );
        assert_eq!(
            after["planned_moves"].as_array().unwrap().len(),
            7,
            "the other seven parts still place: {after}"
        );
    }

    /// The force-directed pass reads the board's own lock too, so a caller who
    /// never passes `locked` still cannot shove a pinned part around.
    #[tokio::test]
    async fn force_directed_holds_footprints_kicad_locked() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let args = json!({ "board": board.to_string_lossy() });
        let moved_u1 = |v: &serde_json::Value| {
            v["planned_moves"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["reference"] == "U1")
        };
        let before = text_of(&handle_force_directed(&args, &test_ctx()).await.unwrap()).await;
        assert!(
            moved_u1(&before),
            "premise failed, U1 must move unlocked: {before}"
        );

        lock_footprint(&board, "U1");
        let after = text_of(&handle_force_directed(&args, &test_ctx()).await.unwrap()).await;
        assert!(!moved_u1(&after), "locked U1 was still relocated: {after}");
    }

    /// The same hold, requested by the caller instead of by the board.
    #[tokio::test]
    async fn auto_place_honours_the_locked_argument() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let args = json!({ "board": board.to_string_lossy(), "locked": ["U1"] });
        let a = text_of(&handle_auto_place(&args, &test_ctx()).await.unwrap()).await;
        for mv in a["planned_moves"].as_array().unwrap() {
            assert_ne!(mv["reference"], "U1", "caller-locked reference moved: {mv}");
        }
        assert!(
            a["held"]
                .as_array()
                .unwrap()
                .iter()
                .any(|h| h["reference"] == "U1" && h["reason"] == "listed in locked"),
            "{a}"
        );
    }

    /// Determinism and safety of the spring embedder: run-twice identical,
    /// locked parts never move, and the plan never introduces hard failures
    /// the board did not have.
    #[tokio::test]
    async fn force_directed_is_deterministic_and_respects_locks() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let args = json!({
            "board": board.to_string_lossy(),
            "locked": ["U1"],
        });
        let a = text_of(&handle_force_directed(&args, &test_ctx()).await.unwrap()).await;
        let b = text_of(&handle_force_directed(&args, &test_ctx()).await.unwrap()).await;
        assert_eq!(a, b, "same seedless input, same plan");
        assert!(a["iterations_run"].as_u64().unwrap() >= 1);
        assert!(a["converged"].is_boolean(), "honest convergence field");
        for mv in a["planned_moves"].as_array().unwrap() {
            assert_ne!(mv["reference"], "U1", "locked reference moved: {mv}");
        }
        assert_ne!(
            a["verdict_after_plan"], "hard_fail",
            "refinement must not create hard failures: {a}"
        );
    }

    #[test]
    fn force_directed_applicability_names_every_blocking_condition() {
        let applicability = force_directed_applicability(
            Some(1.0),
            false,
            300,
            70,
            70,
            "hard_fail",
            &[ForceMoveSafety {
                reference: "C1".into(),
                displacement_mm: 12.5,
                inside_outline: false,
                target_anchor: (-1.0, 46.0),
            }],
        );
        let reasons = applicability.blocking_reasons().join("\n");
        for expected in [
            "C1 plans a 12.5 mm displacement, exceeding max_displacement_mm 1",
            "C1 plans outside the board outline at (-1, 46)",
            "the plan did not converge within 300 iterations",
            "the plan does not improve the score (70 → 70)",
            "the planned placement has a hard-fail verdict",
        ] {
            assert!(
                reasons.contains(expected),
                "missing {expected:?}: {reasons}"
            );
        }
    }

    #[test]
    fn force_directed_applicability_requires_a_displacement_limit() {
        let applicability = force_directed_applicability(None, true, 12, 70, 85, "pass", &[]);
        assert_eq!(
            applicability.blocking_reasons(),
            &["max_displacement_mm is required before this deprecated planner can apply"]
        );
    }

    /// #597: the public MCP route must disclose why a force-directed plan is
    /// blocked and refuse the matching apply before the first footprint write.
    #[tokio::test]
    async fn served_force_directed_block_is_structured_and_does_not_write() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let before = std::fs::read(&board).unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let call = |id, dry_run| {
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": "refine_placement_force_directed",
                    "arguments": {
                        "board": board.to_string_lossy(),
                        "iterations": 1,
                        "dry_run": dry_run
                    }
                }
            })
        };

        let dry_response = handler
            .handle_message(call(597, true))
            .await
            .unwrap()
            .result
            .unwrap();
        let dry_body: serde_json::Value =
            serde_json::from_str(dry_response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(dry_response["isError"], json!(false), "{dry_body}");
        assert_eq!(dry_body["plan_status"], "blocked", "{dry_body}");
        let dry_reasons = dry_body["blocking_reasons"].clone();
        assert!(
            dry_reasons
                .as_array()
                .is_some_and(|reasons| reasons.iter().any(|reason| reason
                    .as_str()
                    .is_some_and(|reason| reason.contains("did not converge")))),
            "{dry_body}"
        );
        assert!(
            dry_reasons
                .as_array()
                .is_some_and(|reasons| reasons.iter().any(|reason| reason
                    .as_str()
                    .is_some_and(|reason| reason.contains("max_displacement_mm")))),
            "{dry_body}"
        );

        let apply_response = handler
            .handle_message(call(598, false))
            .await
            .unwrap()
            .result
            .unwrap();
        let apply_body: serde_json::Value =
            serde_json::from_str(apply_response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(apply_response["isError"], json!(true), "{apply_body}");
        assert_eq!(apply_body["error"]["kind"], "plan_blocked", "{apply_body}");
        assert_eq!(
            apply_body["error"]["operation"],
            "refine_placement_force_directed"
        );
        assert_eq!(apply_body["error"]["reasons"], dry_reasons);
        assert_eq!(
            std::fs::read(&board).unwrap(),
            before,
            "a plan_blocked refusal must not write"
        );
    }

    #[tokio::test]
    async fn force_directed_blocks_a_move_over_the_declared_displacement_limit() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_force_directed(
            &json!({
                "board": board.to_string_lossy(),
                "iterations": 1,
                "max_displacement_mm": 0.001,
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(
            !result.is_error,
            "dry-run still returns the diagnostic plan"
        );
        let response = text_of(&result).await;
        assert_eq!(response["plan_status"], "blocked", "{response}");
        assert!(
            response["blocking_reasons"]
                .as_array()
                .is_some_and(|reasons| reasons.iter().any(|reason| reason
                    .as_str()
                    .is_some_and(|reason| reason.contains("exceeding max_displacement_mm")))),
            "{response}"
        );
        assert!(
            response["planned_moves"]
                .as_array()
                .is_some_and(|moves| moves
                    .iter()
                    .all(|planned| planned["displacement_mm"].is_number())),
            "{response}"
        );
    }

    /// A bounded plan that settles and improves the shared placement score is
    /// still usable; #597 retires unsafe bulk cleanup, not the public API.
    #[tokio::test]
    async fn force_directed_applicable_plan_still_applies() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let dry_args = json!({
            "board": board.to_string_lossy(),
            "references": ["C1"],
            "max_displacement_mm": 20.0,
        });
        let dry = text_of(&handle_force_directed(&dry_args, &test_ctx()).await.unwrap()).await;
        assert_eq!(dry["plan_status"], "applicable", "{dry}");
        assert!(dry["converged"].as_bool().is_some_and(|value| value));
        assert!(dry["score_after_plan"].as_i64() > dry["score_before"].as_i64());

        let result = handle_force_directed(
            &json!({
                "board": board.to_string_lossy(),
                "references": ["C1"],
                "max_displacement_mm": 20.0,
                "dry_run": false,
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let applied = text_of(&result).await;
        assert_eq!(applied["plan_status"], "applicable", "{applied}");
        assert_eq!(applied["applied_count"], 1, "{applied}");
    }

    #[tokio::test]
    async fn bga_fanout_refuses_an_absent_reference() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let result = handle_bga_fanout(
            &json!({ "board": board.to_string_lossy(), "reference": "U77" }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn served_placement_refusals_report_structured_error_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let without_outline = std::fs::read_to_string(&board)
            .unwrap()
            .replace("(layer \"Edge.Cuts\")", "(layer \"Dwgs.User\")");
        let no_outline = write_variant(&dir, "no_outline.kicad_pcb", without_outline);
        let footprint_outline = dir.path().join("mech1.kicad_pcb");
        std::fs::copy(footprint_outline_fixture("mech1"), &footprint_outline).unwrap();
        let handler = crate::test_handler(crate::tools::ServerConfig {
            ipc_address: format!("ipc://{}", dir.path().join("no-editor.sock").display()),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let mut cases = vec![
            (
                "plan_bga_fanout",
                &board,
                json!({"board": board, "reference": "R1"}),
                "invalid_argument",
                "field",
                "reference",
            ),
            (
                "plan_bga_fanout",
                &board,
                json!({"board": board, "reference": "U2", "apply": true}),
                "editor_unavailable",
                "editor",
                "pcb",
            ),
        ];
        for path in [&no_outline, &footprint_outline] {
            for name in [
                "auto_place_from_schematic",
                "refine_placement_force_directed",
            ] {
                cases.push((
                    name,
                    path,
                    json!({"board": path, "dry_run": false}),
                    "plan_blocked",
                    "operation",
                    name,
                ));
            }
        }
        for (id, (name, path, arguments, kind, field, value)) in cases.into_iter().enumerate() {
            let before = std::fs::read(path).unwrap();
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": {"name": name, "arguments": arguments},
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            assert_eq!(response["isError"], true, "{name}: {response}");
            let payload = response["content"][0]["text"].as_str().unwrap();
            let body: serde_json::Value = serde_json::from_str(payload)
                .unwrap_or_else(|_| panic!("{name} returned a plain-text refusal: {payload}"));
            assert_eq!(body["error"]["kind"], kind, "{name}: {body}");
            assert_eq!(body["error"][field], value, "{name}: {body}");
            if kind == "editor_unavailable" {
                assert!(body["recovery"].is_object(), "{body}");
            }
            if kind == "plan_blocked" {
                let reason = body["error"]["reasons"][0].as_str().unwrap();
                for expected in [
                    "board-level Edge.Cuts",
                    "These planners only read board-level graphics from the saved board.",
                    "For a footprint-owned outline, use explicit move_component calls",
                    "If the board has no outline at all, use set_board_size",
                    "If set_board_size returns source: \"ipc\", save the board with save_project \
                     before rerunning the planner.",
                ] {
                    assert!(
                        reason.contains(expected),
                        "{name} on {}: {reason:?} is missing {expected:?}",
                        path.display()
                    );
                }
            }
            assert_eq!(std::fs::read(path).unwrap(), before, "{name} wrote to disk");
        }
    }

    #[tokio::test]
    async fn bga_fanout_apply_reports_an_endpoint_without_a_pcb_editor() {
        use copperpour_ipc::proto::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};

        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let before = std::fs::read(&board).unwrap();
        let server = crate::test_support::MockIpcServer::spawn("fanout-no-editor", |request| {
            assert!(
                request
                    .message
                    .unwrap()
                    .type_url
                    .ends_with("GetOpenDocuments")
            );
            ApiResponse {
                status: Some(ApiResponseStatus {
                    status: ApiStatusCode::AsUnhandled as i32,
                    error_message: "No PCB editor here".into(),
                }),
                header: None,
                message: None,
            }
        });
        let ctx = crate::tools::pcb_board::board_mock::ctx_talking_to(server.address().to_string());
        let result = handle_bga_fanout(
            &json!({"board": board, "reference": "U2", "apply": true}),
            &ctx,
        )
        .await
        .unwrap();
        let body = text_of(&result).await;
        assert!(result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
        assert_eq!(body["recovery"]["cause"], "no_pcb_editor_at_endpoint");
        assert_eq!(body["recovery"]["mutation_outcome"], "none");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    /// KiCad stores a via of another net on the fanout's: the whole fanout is
    /// removed, the via put back and the call refused (#2154).
    #[tokio::test]
    async fn bga_fanout_apply_puts_back_copper_kicad_moved_to_another_net() {
        use crate::tools::pcb_board::board_mock::{
            ItemStore, copper_check_reads, ctx_talking_to, spawn_kicad_holding_items,
        };
        use copperpour_ipc::builders::{build_via, net, pack_any};
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let other = |name: &str| {
            let mut via = build_via(name, 0, 5.0, 5.0, 0.3, 0.6);
            via.net = Some(net(name, 0));
            via.id = Some(copperpour_ipc::proto::kiapi::common::types::Kiid {
                value: "other-via".into(),
            });
            pack_any(&via, "kiapi.board.types.Via")
        };
        let store = Arc::new(Mutex::new(ItemStore {
            items: vec![other("GND")],
            ..Default::default()
        }));
        let server = spawn_kicad_holding_items(
            &board,
            vec!["", "GND"],
            store.clone(),
            |_| {},
            move |command, store| {
                if command.type_url.ends_with("EndCommit") && store.deletes == 0 {
                    store.items[0] = other("BGA_A1");
                }
                copper_check_reads(command)
            },
        );
        let result = handle_bga_fanout(
            &json!({"board": board, "reference": "U2", "apply": true}),
            &ctx_talking_to(server.address().to_string()),
        )
        .await
        .unwrap();
        let body = text_of(&result).await;
        assert!(result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(
            body["error"]["reasons"],
            json!(["via 'other-via': KiCad moved it from 'GND' to 'BGA_A1'"])
        );
        let store = store.lock().unwrap();
        assert_eq!((store.creates, store.deletes, store.items.len()), (1, 1, 1));
        let held = &store.items[0];
        let held = <copperpour_ipc::proto::kiapi::board::types::Via as prost::Message>::decode(
            held.value.as_slice(),
        )
        .unwrap();
        assert_eq!(held.net.unwrap().name, "GND");
    }

    #[tokio::test]
    async fn bga_fanout_apply_reports_an_unconfirmed_publish() {
        use crate::tools::pcb_board::board_mock::{
            board_document, copper_check_reads, ctx_talking_to,
        };
        use copperpour_ipc::builders::pack_any;
        use copperpour_ipc::proto::kiapi::common::{
            ApiResponse, ApiResponseStatus, ApiStatusCode, commands as cmd, types,
        };
        use prost::Message;
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let board = fixture_copy(&dir);
        let before = std::fs::read(&board).unwrap();
        let document = board_document(&board.to_string_lossy());
        let commands = Arc::new(Mutex::new(Vec::new()));
        let observed = commands.clone();
        let server =
            crate::test_support::MockIpcServer::spawn("fanout-unknown-publish", move |request| {
                let command = request.message.unwrap();
                let name = command.type_url.rsplit('.').next().unwrap();
                observed.lock().unwrap().push(name.to_string());
                let bytes = command.value.as_slice();
                let message = match name {
                    "GetOpenDocuments" => pack_any(
                        &cmd::GetOpenDocumentsResponse {
                            documents: vec![document.clone()],
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    ),
                    "BeginCommit" => pack_any(
                        &cmd::BeginCommitResponse {
                            id: Some(types::Kiid {
                                value: "fanout".into(),
                            }),
                        },
                        "kiapi.common.commands.BeginCommitResponse",
                    ),
                    "GetItems" => pack_any(
                        &cmd::GetItemsResponse {
                            status: types::ItemRequestStatus::IrsOk as i32,
                            ..Default::default()
                        },
                        "kiapi.common.commands.GetItemsResponse",
                    ),
                    "CreateItems" => {
                        let create = cmd::CreateItems::decode(bytes).unwrap();
                        assert_eq!(create.header.unwrap().document, Some(document.clone()));
                        assert_eq!(create.items.len(), 20);
                        let accepted = cmd::ItemCreationResult {
                            status: Some(cmd::ItemStatus {
                                code: cmd::ItemStatusCode::IscOk as i32,
                                error_message: String::new(),
                            }),
                            item: None,
                        };
                        pack_any(
                            &cmd::CreateItemsResponse {
                                header: None,
                                status: types::ItemRequestStatus::IrsOk as i32,
                                created_items: vec![accepted; 20],
                            },
                            "kiapi.common.commands.CreateItemsResponse",
                        )
                    }
                    "EndCommit" => {
                        let end = cmd::EndCommit::decode(bytes).unwrap();
                        assert_eq!(end.action(), cmd::CommitAction::CmaCommit);
                        assert_eq!(end.id.unwrap().value, "fanout");
                        assert_eq!(end.header.unwrap().document, Some(document.clone()));
                        // KiCad received the publish, but the reply cannot establish its outcome.
                        return ApiResponse::default();
                    }
                    _ => copper_check_reads(&command)
                        .unwrap_or_else(|| panic!("unexpected command {name}")),
                };
                ApiResponse {
                    status: Some(ApiResponseStatus {
                        status: ApiStatusCode::AsOk as i32,
                        error_message: String::new(),
                    }),
                    header: None,
                    message: Some(message),
                }
            });
        let ctx = ctx_talking_to(server.address().to_string());
        let result = handle_bga_fanout(
            &json!({"board": board, "reference": "U2", "apply": true}),
            &ctx,
        )
        .await
        .unwrap();
        let body = text_of(&result).await;
        assert!(result.is_error, "{body}");
        assert_eq!(body["error"]["kind"], "ipc_outcome_unknown", "{body}");
        assert_eq!(body["error"]["board_state"], "unknown");
        assert_eq!(body["error"]["retry_safe"], false);
        assert_eq!(body["recovery"]["mutation_outcome"], "unknown");
        assert_eq!(
            *commands.lock().unwrap(),
            [
                "GetOpenDocuments",
                "GetBoardEnabledLayers",
                "GetItems",
                "GetItems",
                "GetItems",
                "GetItems",
                "BeginCommit",
                "GetItems",
                "CreateItems",
                "EndCommit"
            ]
        );
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    const EDGE_MOUNTED_FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-sexp/tests/fixtures/placement/edge_mounted_kicad10.kicad_pcb"
    );

    /// Issue #144 reproduction: castellated headers (J3 front, J4 back) and an
    /// edge-centred mounting hole (H1) have holes crossing Edge.Cuts and
    /// must be auto-recognized as edge-mounted; a flush USB-C receptacle (J1)
    /// whose courtyard overhangs by 0.505 mm must pass when named in
    /// `edge_mounted`; and `connector_edges[].edge_distance_mm` must measure
    /// from the nearest courtyard edge (0.0 for J1, 2.03 for J2) rather than
    /// the courtyard bbox centre (3.965 for J1, 12.69 for J2).
    #[tokio::test]
    async fn edge_mounted_board_passes_with_explicit_usb_and_auto_castellated_parts() {
        // Without explicit `edge_mounted`: J3 (front castellated), J4 (back
        // castellated), and H1 (edge mounting hole) are auto-detected, leaving
        // only J1 (courtyard-only USB-C overhang) as an `outside_outline`
        // hard failure. J2 passes connector-edge under courtyard-edge (2.03 mm
        // <= 10 mm) despite its centre sitting 12.69 mm in.
        let without_arg = score(std::path::Path::new(EDGE_MOUNTED_FIXTURE)).await;
        assert_eq!(without_arg["verdict"], "hard_fail", "{without_arg}");
        assert_eq!(without_arg["score"], 80, "{without_arg}");
        let failures = without_arg["hard_failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{without_arg}");
        assert_eq!(failures[0]["kind"], "outside_outline");
        assert_eq!(failures[0]["references"], json!(["J1"]));
        assert_eq!(
            without_arg["deductions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|d| d["kind"].as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["outside_outline"],
            "J2 must not incur a connector_edge deduction under courtyard-edge distance: {without_arg}"
        );

        let mut auto_mounted = without_arg["edge_mounted"].as_array().unwrap().clone();
        auto_mounted.sort_by_key(|e| e["reference"].as_str().unwrap().to_owned());
        assert_eq!(
            auto_mounted,
            vec![
                json!({"reference": "H1", "reason": "hole_on_outline", "edge_holes": 1, "overhang_mm": 3.45, "exempted_outside_outline": true}),
                json!({"reference": "J3", "reason": "hole_on_outline", "edge_holes": 8, "overhang_mm": 1.77, "exempted_outside_outline": true}),
                json!({"reference": "J4", "reason": "hole_on_outline", "edge_holes": 8, "overhang_mm": 1.77, "exempted_outside_outline": true}),
            ],
            "{without_arg}"
        );

        // With `edge_mounted: ["J1"]`: the whole board reaches `pass` at 100.
        let result = handle_score_placement(
            &json!({
                "board": EDGE_MOUNTED_FIXTURE,
                "edge_mounted": ["J1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let response = text_of(&result).await;
        assert_eq!(response["verdict"], "pass", "{response}");
        assert_eq!(response["score"], 100, "{response}");
        assert_eq!(response["hard_failures"], json!([]), "{response}");
        assert_eq!(response["deductions"], json!([]), "{response}");

        let mut mounted = response["edge_mounted"].as_array().unwrap().clone();
        mounted.sort_by_key(|e| e["reference"].as_str().unwrap().to_owned());
        assert_eq!(
            mounted,
            vec![
                json!({"reference": "H1", "reason": "hole_on_outline", "edge_holes": 1, "overhang_mm": 3.45, "exempted_outside_outline": true}),
                json!({"reference": "J1", "reason": "explicit", "edge_holes": 0, "overhang_mm": 0.505, "exempted_outside_outline": true}),
                json!({"reference": "J3", "reason": "hole_on_outline", "edge_holes": 8, "overhang_mm": 1.77, "exempted_outside_outline": true}),
                json!({"reference": "J4", "reason": "hole_on_outline", "edge_holes": 8, "overhang_mm": 1.77, "exempted_outside_outline": true}),
            ],
            "{response}"
        );

        let mut conn_edges = response["connector_edges"].as_array().unwrap().clone();
        conn_edges.sort_by_key(|e| e["reference"].as_str().unwrap().to_owned());
        assert_eq!(
            conn_edges,
            vec![
                json!({"reference": "J1", "edge_distance_mm": 0.0, "center_edge_distance_mm": 3.965, "edge_mounted": true}),
                json!({"reference": "J2", "edge_distance_mm": 2.03, "center_edge_distance_mm": 12.69, "edge_mounted": false}),
                json!({"reference": "J3", "edge_distance_mm": 0.0, "center_edge_distance_mm": 0.0, "edge_mounted": true}),
                json!({"reference": "J4", "edge_distance_mm": 0.0, "center_edge_distance_mm": 0.0, "edge_mounted": true}),
            ],
            "{response}"
        );

        // Listing a part that also has pads on the outline reports the combined
        // reason cleanly rather than losing either signal.
        let both = handle_score_placement(
            &json!({
                "board": EDGE_MOUNTED_FIXTURE,
                "edge_mounted": ["J1", "J3"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let both_body = text_of(&both).await;
        let j3 = both_body["edge_mounted"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["reference"] == "J3")
            .unwrap();
        assert_eq!(j3["reason"], "hole_on_outline_and_explicit", "{both_body}");
    }

    /// Explicitly naming a part in `edge_mounted` must NOT rubber-stamp a
    /// footprint parked wholly off the board: its courtyard does not touch the
    /// outline, so it still fails `outside_outline`, emits a warning, and
    /// reports a positive Euclidean `edge_distance_mm` instead of a negative
    /// number.
    #[tokio::test]
    async fn explicit_edge_mounted_does_not_exempt_a_part_wholly_outside_the_outline() {
        let content = std::fs::read_to_string(EDGE_MOUNTED_FIXTURE).unwrap();
        assert_eq!(content.matches("(at 3.675 22.5 -90)").count(), 1);
        let parked = content.replace("(at 3.675 22.5 -90)", "(at 200 22.5 -90)");
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(&dir, "parked_usb.kicad_pcb", parked);

        let result = handle_score_placement(
            &json!({
                "board": path.to_string_lossy(),
                "edge_mounted": ["J1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let body = text_of(&result).await;
        assert_eq!(body["verdict"], "hard_fail", "{body}");
        assert!(
            body["hard_failures"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["kind"] == "outside_outline" && f["references"] == json!(["J1"])),
            "{body}"
        );
        assert!(
            !body["edge_mounted"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["reference"] == "J1"),
            "wholly off-board part must not be listed in edge_mounted: {body}"
        );
        assert!(
            body["warnings"].as_array().unwrap().iter().any(|w| w
                .as_str()
                .unwrap()
                .contains("J1 was listed in edge_mounted")),
            "{body}"
        );
        let j1_edge = body["connector_edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["reference"] == "J1")
            .unwrap();
        // J1 moved from x=3.675 to x=200 (shift +196.325): courtyard min_x =
        // -0.505 + 196.325 = 195.82, so distance to right edge x=60 is 135.82 mm.
        assert_eq!(j1_edge["edge_distance_mm"], 135.82, "{j1_edge}");
        assert_eq!(j1_edge["edge_mounted"], false, "{j1_edge}");
        assert!(
            body["deductions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["kind"] == "connector_edge" && d["references"] == json!(["J1"])),
            "{body}"
        );
    }

    /// Edge-mounted exemption waives `outside_outline` only: a same-side
    /// courtyard overlap involving an edge-mounted part is still a hard failure.
    #[tokio::test]
    async fn edge_mounted_part_still_hard_fails_same_side_courtyard_overlap() {
        let content = std::fs::read_to_string(EDGE_MOUNTED_FIXTURE).unwrap();
        assert_eq!(content.matches("(at 25 22.5)").count(), 1);
        // Move R1 onto J3's top-edge courtyard (16.23..37.55, -1.77..1.77).
        let overlapped = content.replace("(at 25 22.5)", "(at 25 1)");
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(&dir, "edge_overlap.kicad_pcb", overlapped);

        let result = handle_score_placement(
            &json!({
                "board": path.to_string_lossy(),
                "edge_mounted": ["J1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body = text_of(&result).await;
        assert_eq!(body["verdict"], "hard_fail", "{body}");
        assert!(
            body["hard_failures"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["kind"] == "courtyard_overlap"
                    && f["references"].as_array().unwrap().contains(&json!("J3"))
                    && f["references"].as_array().unwrap().contains(&json!("R1"))),
            "{body}"
        );
    }

    /// A connector whose nearest courtyard edge still sits > 10 mm from every
    /// board edge still triggers a `connector_edge` deduction under the new
    /// metric.
    #[tokio::test]
    async fn deep_interior_connector_still_triggers_connector_edge_deduction() {
        let content = std::fs::read_to_string(EDGE_MOUNTED_FIXTURE).unwrap();
        assert_eq!(content.matches("(at 38.42 22.5 90)").count(), 1);
        // Move J2 to (20, 30), clear of R1 at (25, 22.5) and J4 at y=45:
        // courtyard spans x=18.23..39.55, y=28.23..31.77. Nearest outline edge
        // is bottom edge y=45 at 13.23 mm (> 10 mm limit); centre is 15.0 mm in.
        let deep = content.replace("(at 38.42 22.5 90)", "(at 20 30 90)");
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(&dir, "deep_connector.kicad_pcb", deep);

        let result = handle_score_placement(
            &json!({
                "board": path.to_string_lossy(),
                "edge_mounted": ["J1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        let body = text_of(&result).await;
        assert_eq!(body["verdict"], "pass", "{body}");
        assert_eq!(body["score"], 85, "{body}");
        let j2 = body["connector_edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["reference"] == "J2")
            .unwrap();
        assert_eq!(j2["edge_distance_mm"], 13.23, "{j2}");
        assert_eq!(j2["center_edge_distance_mm"], 15.0, "{j2}");
        let deduction = body["deductions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["kind"] == "connector_edge")
            .unwrap();
        assert_eq!(deduction["points"], 15, "{deduction}");
        assert_eq!(deduction["references"], json!(["J2"]), "{deduction}");
        assert!(
            deduction["detail"]
                .as_str()
                .unwrap()
                .contains("J2 courtyard edge is 13.23 mm"),
            "{deduction}"
        );
    }

    /// Contract input validation for `edge_mounted`: malformed types, blank
    /// strings, and references absent from the board all return structured
    /// `invalid_argument` naming `"edge_mounted"`.
    #[tokio::test]
    async fn score_placement_refuses_invalid_or_unknown_edge_mounted_argument() {
        for bad_value in [
            json!("J1"),
            json!(null),
            json!([123]),
            json!([""]),
            json!(["   "]),
            json!(["J99"]),
        ] {
            let result = handle_score_placement(
                &json!({
                    "board": EDGE_MOUNTED_FIXTURE,
                    "edge_mounted": bad_value,
                }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(
                result.is_error,
                "expected error for {bad_value}: {result:?}"
            );
            let body = text_of(&result).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "edge_mounted", "{body}");
        }
    }

    /// Served `tools/call` dispatch coverage for issue #144: verifies the
    /// advertised schema accepts `edge_mounted`, passes the board with J1
    /// declared, reports courtyard-edge distances, and refuses unknown
    /// references with structured `invalid_argument`.
    #[tokio::test]
    async fn served_score_placement_accepts_edge_mounted_and_reports_courtyard_edge_distances() {
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();

        let ok_resp = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 144,
                "method": "tools/call",
                "params": {
                    "name": "score_placement",
                    "arguments": {
                        "board": EDGE_MOUNTED_FIXTURE,
                        "edge_mounted": ["J1"]
                    }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(ok_resp["isError"], json!(false), "{ok_resp}");
        let body: serde_json::Value =
            serde_json::from_str(ok_resp["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["verdict"], "pass", "{body}");
        assert_eq!(body["score"], 100, "{body}");
        let j1 = body["connector_edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["reference"] == "J1")
            .unwrap();
        assert_eq!(j1["edge_distance_mm"], 0.0, "{j1}");
        assert_eq!(j1["center_edge_distance_mm"], 3.965, "{j1}");
        assert_eq!(j1["edge_mounted"], true, "{j1}");

        // Unknown reference is refused cleanly through served dispatch.
        let bad_resp = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 145,
                "method": "tools/call",
                "params": {
                    "name": "score_placement",
                    "arguments": {
                        "board": EDGE_MOUNTED_FIXTURE,
                        "edge_mounted": ["DOES_NOT_EXIST"]
                    }
                }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(bad_resp["isError"], json!(true), "{bad_resp}");
        let bad_body: serde_json::Value =
            serde_json::from_str(bad_resp["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(bad_body["error"]["kind"], "invalid_argument", "{bad_body}");
        assert_eq!(bad_body["error"]["field"], "edge_mounted", "{bad_body}");
    }

    /// `score_placement` on `board` with `scope` (`references` and
    /// `sheet_name`) added to its arguments.
    pub(super) async fn score_scoped(
        board: &std::path::Path,
        scope: serde_json::Value,
    ) -> serde_json::Value {
        let mut arguments = json!({ "board": board });
        for (key, value) in scope.as_object().unwrap() {
            arguments[key] = value.clone();
        }
        let result = handle_score_placement(&arguments, &test_ctx())
            .await
            .unwrap();
        assert!(!result.is_error, "score_placement errored: {result:?}");
        text_of(&result).await
    }

    const REPEAT_LAYOUT_FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-core/tests/fixtures/repeat_layout_kicad10.kicad_pcb"
    );

    /// `references` on `FIXTURE` (whole board 70: C1 and C2 each past the
    /// 2.5 mm limit from U1, 15 points apiece, and no other deduction).
    /// Named alone, C1 is the only cap judged, still against U1, which is
    /// not named: 100 − 15 = 85, one footprint scored. R1 and J1 are no
    /// capacitors and J1 sits 3.23 mm from the left edge (limit 10 mm,
    /// courtyard (3.229999, 18.23)..(14.39, 21.77) in the 60 × 45 outline),
    /// so naming them scores 100.
    #[tokio::test]
    async fn references_score_only_the_named_footprints_against_the_whole_board() {
        let board = std::path::Path::new(FIXTURE);
        let body = score_scoped(board, json!({ "references": ["C1"] })).await;
        assert_eq!(body["score"], 85, "{body}");
        assert_eq!(body["footprints_scored"], 1, "{body}");
        let deductions = body["deductions"].as_array().unwrap();
        assert_eq!(deductions.len(), 1, "{body}");
        assert_eq!(deductions[0]["kind"], "decoupling", "{body}");
        assert_eq!(deductions[0]["points"], 15, "{body}");
        assert_eq!(deductions[0]["references"], json!(["C1"]), "{body}");
        let associations = body["decoupling_associations"].as_array().unwrap();
        assert_eq!(associations.len(), 1, "{body}");
        assert_eq!(associations[0]["reference"], "C1", "{body}");
        assert_eq!(associations[0]["ic"], "U1", "{body}");

        let body = score_scoped(board, json!({ "references": ["R1", "J1"] })).await;
        assert_eq!(body["verdict"], "pass", "{body}");
        assert_eq!(body["score"], 100, "{body}");
        assert_eq!(body["footprints_scored"], 2, "{body}");
        let connectors = body["connector_edges"].as_array().unwrap();
        assert_eq!(connectors.len(), 1, "{body}");
        assert_eq!(connectors[0]["reference"], "J1", "{body}");
    }

    /// On the overlap board of
    /// `overlapping_courtyards_are_a_hard_fail_naming_the_pair` (C2 moved onto
    /// C1: one overlap pair, both caps past the limit from U1), naming C1
    /// alone still fails the pair it is in, and only C1's own decoupling
    /// counts: 100 − 20 − 15 = 65. Naming R1, which overlaps nothing, passes
    /// at 100 with one footprint scored.
    #[tokio::test]
    async fn a_pair_counts_when_either_part_is_named() {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        assert_eq!(fixture.matches("(at 30 15 90)").count(), 1);
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(
            &dir,
            "overlap.kicad_pcb",
            fixture.replace("(at 30 15 90)", "(at 20 15 90)"),
        );

        let body = score_scoped(&path, json!({ "references": ["C1"] })).await;
        assert_eq!(body["verdict"], "hard_fail", "{body}");
        assert_eq!(body["score"], 65, "{body}");
        let failures = body["hard_failures"].as_array().unwrap();
        assert_eq!(failures.len(), 1, "{body}");
        assert_eq!(failures[0]["kind"], "courtyard_overlap", "{body}");
        let mut pair: Vec<_> = failures[0]["references"].as_array().unwrap().clone();
        pair.sort_by_key(|r| r.as_str().unwrap().to_owned());
        assert_eq!(pair, [json!("C1"), json!("C2")], "{body}");

        let body = score_scoped(&path, json!({ "references": ["R1"] })).await;
        assert_eq!(body["verdict"], "pass", "{body}");
        assert_eq!(body["score"], 100, "{body}");
        assert_eq!(body["footprints_scored"], 1, "{body}");
    }

    /// `FIXTURE` with C1 moved to (200, 15), outside the 60 × 45 outline, and
    /// J1 moved to (14, 30) (rotated 90°): its courtyard (12.23, 28.23)..
    /// (23.39, 31.77) lies 12.23 mm from the nearest edge, over the 10 mm
    /// limit. Naming R1, which is inside and no connector, finds neither:
    /// 100. Naming C1 and J1 finds both and C1's decoupling (far from U1):
    /// 100 − 20 (outside) − 15 (connector) − 15 (decoupling) = 50.
    #[tokio::test]
    async fn outline_and_connector_checks_cover_the_named_parts_only() {
        let fixture = std::fs::read_to_string(FIXTURE).unwrap();
        assert_eq!(fixture.matches("(at 20 15)").count(), 1);
        assert_eq!(fixture.matches("(at 5 20 90)").count(), 1);
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(
            &dir,
            "outside_and_far.kicad_pcb",
            fixture
                .replace("(at 20 15)", "(at 200 15)")
                .replace("(at 5 20 90)", "(at 14 30 90)"),
        );

        let body = score_scoped(&path, json!({ "references": ["R1"] })).await;
        assert_eq!(body["verdict"], "pass", "{body}");
        assert_eq!(body["score"], 100, "{body}");
        assert_eq!(body["connector_edges"], json!([]), "{body}");

        let body = score_scoped(&path, json!({ "references": ["C1", "J1"] })).await;
        assert_eq!(body["verdict"], "hard_fail", "{body}");
        assert_eq!(body["score"], 50, "{body}");
        assert_eq!(body["footprints_scored"], 2, "{body}");
        let kinds: Vec<_> = body["deductions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| (d["kind"].as_str().unwrap(), d["references"].clone()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("outside_outline", json!(["C1"])),
                ("connector_edge", json!(["J1"])),
                ("decoupling", json!(["C1"])),
            ],
            "{body}"
        );
    }

    /// In `edge_mounted_kicad10.kicad_pcb` (whole board 100 with J1 declared),
    /// naming R1 alone, which lies wholly inside the outline, keeps R1's own
    /// warning and reports nothing of J1, which is listed in `edge_mounted`
    /// and flush with the outline but not named: no warning, no report.
    #[tokio::test]
    async fn an_edge_mounted_part_that_is_not_named_gets_no_warning() {
        let body = score_scoped(
            std::path::Path::new(EDGE_MOUNTED_FIXTURE),
            json!({ "references": ["R1"], "edge_mounted": ["J1", "R1"] }),
        )
        .await;
        assert_eq!(body["score"], 100, "{body}");
        assert_eq!(body["footprints_scored"], 1, "{body}");
        assert_eq!(body["edge_mounted"], json!([]), "{body}");
        let warnings = body["warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{body}");
        assert!(
            warnings[0]
                .as_str()
                .unwrap()
                .starts_with("R1 was listed in edge_mounted, but its courtyard bbox lies wholly"),
            "{body}"
        );
    }

    /// `repeat_layout_kicad10.kicad_pcb`: R1, R2, R3 on `/Channel 1/`, R4 on
    /// `/Channel 1/Stage/`, R13 on `/`, R14 on no sheet, the other eight on
    /// Channels 2 and 3. `/Channel 1`, given without its closing `/`, scores
    /// the footprints on that sheet and below it: R1 R2 R3 R4.
    #[tokio::test]
    async fn a_sheet_scores_its_footprints_and_those_below_it() {
        let body = score_scoped(
            std::path::Path::new(REPEAT_LAYOUT_FIXTURE),
            json!({ "sheet_name": "/Channel 1" }),
        )
        .await;
        assert_eq!(body["footprints_scored"], 4, "{body}");
    }

    /// With R13 moved by surgery onto `/Channel 10/`, a sheet whose name
    /// `/Channel 1` begins, `/Channel 1` still scores its four footprints,
    /// and `/Channel 10` scores R13 alone.
    #[tokio::test]
    async fn a_sheet_does_not_score_a_sheet_whose_name_it_begins() {
        let fixture = std::fs::read_to_string(REPEAT_LAYOUT_FIXTURE).unwrap();
        assert_eq!(fixture.matches("(sheetname \"/\")").count(), 1);
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(
            &dir,
            "channel_10.kicad_pcb",
            fixture.replace("(sheetname \"/\")", "(sheetname \"/Channel 10/\")"),
        );
        let body = score_scoped(&path, json!({ "sheet_name": "/Channel 1" })).await;
        assert_eq!(body["footprints_scored"], 4, "{body}");
        let body = score_scoped(&path, json!({ "sheet_name": "/Channel 10" })).await;
        assert_eq!(body["footprints_scored"], 1, "{body}");
    }

    /// With R5 (on `/Channel 2/`) renamed R2 and moved by surgery onto R2 (on
    /// `/Channel 1/`), the two footprints have equal courtyards but are on
    /// different sheets. Each sheet still scores its own four footprints, all
    /// outside the outline, and the other sheet's R2 adds no failure of its
    /// own.
    #[tokio::test]
    async fn a_sheet_does_not_score_an_equal_footprint_on_another_sheet() {
        let fixture = std::fs::read_to_string(REPEAT_LAYOUT_FIXTURE).unwrap();
        assert_eq!(fixture.matches("(at 140 100 90)").count(), 1);
        assert_eq!(fixture.matches("(property \"Reference\" \"R5\"").count(), 1);
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(
            &dir,
            "equal_courtyards.kicad_pcb",
            fixture
                .replace("(at 140 100 90)", "(at 112 100 90)")
                .replace(
                    "(property \"Reference\" \"R5\"",
                    "(property \"Reference\" \"R2\"",
                ),
        );
        for (sheet_name, outside) in [
            ("/Channel 1", ["R2", "R1", "R4", "R3"]),
            ("/Channel 2", ["R6", "R2", "R8", "R7"]),
        ] {
            let body = score_scoped(&path, json!({ "sheet_name": sheet_name })).await;
            assert_eq!(body["footprints_scored"], 4, "{sheet_name}: {body}");
            let outside_outline = body["deductions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|d| d["kind"] == "outside_outline")
                .map(|d| d["references"].clone());
            assert_eq!(
                outside_outline,
                Some(json!(outside)),
                "{sheet_name}: {body}"
            );
        }
    }

    /// Given both, a footprint must meet both: of R4 (on `/Channel 1/Stage/`)
    /// and R13 (on `/`), only R4 is on `/Channel 1`. Of R13 alone, none is, so
    /// nothing is scored and the verdict is `unscored`, not `pass`.
    #[tokio::test]
    async fn references_and_a_sheet_must_both_be_met() {
        let board = std::path::Path::new(REPEAT_LAYOUT_FIXTURE);
        let body = score_scoped(
            board,
            json!({ "references": ["R4", "R13"], "sheet_name": "/Channel 1" }),
        )
        .await;
        assert_eq!(body["footprints_scored"], 1, "{body}");

        let body = score_scoped(
            board,
            json!({ "references": ["R13"], "sheet_name": "/Channel 1" }),
        )
        .await;
        assert_eq!(body["verdict"], "unscored", "{body}");
        assert_eq!(body["footprints_scored"], 0, "{body}");
    }

    /// Called directly, past the schema, a malformed argument is refused on
    /// its field, before the board is read: the board named here does not
    /// exist, and the refusal is not a file error.
    #[tokio::test]
    async fn a_malformed_scope_is_refused_before_the_board_is_read() {
        let mut unexpected: Vec<String> = Vec::new();
        for (field, value, reason) in [
            ("references", json!("R1"), "expected an array of strings"),
            ("references", json!([1]), "every entry must be a string"),
            ("references", json!([]), "must not be empty"),
            (
                "references",
                json!([""]),
                "every entry must be a non-empty string",
            ),
            (
                "references",
                json!(["R1", "R2", "R1"]),
                "listed more than once: R1",
            ),
            ("sheet_name", json!(5), "must be a string"),
            ("sheet_name", json!(""), "must not be empty"),
        ] {
            let mut arguments = json!({ "board": "/nonexistent/none.kicad_pcb" });
            arguments[field] = value.clone();
            let result = handle_score_placement(&arguments, &test_ctx())
                .await
                .unwrap();
            let body = text_of(&result).await;
            let refusal = json!({
                "is_error": result.is_error,
                "kind": body["error"]["kind"],
                "field": body["error"]["field"],
                "reason": body["error"]["reason"],
            });
            if refusal
                != json!({
                    "is_error": true,
                    "kind": "invalid_argument",
                    "field": field,
                    "reason": reason,
                })
            {
                unexpected.push(format!("{field} {value}: {refusal}"));
            }
        }
        assert!(unexpected.is_empty(), "{unexpected:#?}");
    }

    /// Each served refusal names its kind, field and reason without triggering
    /// issue capture.
    #[tokio::test]
    async fn scope_refusals_name_their_field_and_add_no_report() {
        let handler = crate::test_handler(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: true,
            eager_toolsets: false,
        })
        .await
        .unwrap();
        let reporter = crate::test_support::RecordingCaptureSink::install(&handler);

        let mut unexpected: Vec<String> = Vec::new();
        for (arguments, field, reason) in [
            (
                json!({ "references": ["R1", "R99"] }),
                "references",
                "not on this board: R99",
            ),
            (
                json!({ "references": [] }),
                "references",
                "[] has less than 1 item",
            ),
            (
                json!({ "references": ["R1", "R1"] }),
                "references",
                "[\"R1\",\"R1\"] has non-unique elements",
            ),
            (
                json!({ "references": [""] }),
                "references[0]",
                "\"\" is shorter than 1 character",
            ),
            (
                json!({ "sheet_name": "/Channel 9/" }),
                "sheet_name",
                "no footprint on this board is on /Channel 9/ or a sheet below it",
            ),
            (
                json!({ "sheet_name": "" }),
                "sheet_name",
                "\"\" is shorter than 1 character",
            ),
        ] {
            let mut arguments = arguments;
            arguments["board"] = json!(FIXTURE);
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": { "name": "score_placement", "arguments": arguments }
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            let refusal = json!({
                "is_error": response["isError"],
                "kind": body["error"]["kind"],
                "field": body["error"]["field"],
                "reason": body["error"]["reason"],
            });
            if refusal
                != json!({
                    "is_error": true,
                    "kind": "invalid_argument",
                    "field": field,
                    "reason": reason,
                })
            {
                unexpected.push(format!("{field}: {refusal}"));
            }
            assert!(reporter.captured().is_empty(), "{body}");
        }
        assert!(unexpected.is_empty(), "{unexpected:#?}");
    }

    /// Sibling caller verification: `score_of_content` (shared by
    /// `place_decoupling_caps`, `auto_place_from_schematic`, and
    /// `refine_placement_force_directed`) routes through `handle_score_placement`,
    /// so boards with auto-detected castellated/edge-hole parts no longer
    /// report `hard_fail` when planners evaluate them.
    #[tokio::test]
    async fn planner_score_of_content_recognizes_auto_edge_mounted_parts() {
        let content = std::fs::read_to_string(EDGE_MOUNTED_FIXTURE).unwrap();
        // Move J1 inward by 1 mm so only the auto-detected parts (J3, J4, H1)
        // overhang the outline.
        let inward_j1 = content.replace("(at 3.675 22.5 -90)", "(at 4.675 22.5 -90)");
        let scored = score_of_content(&test_ctx(), &inward_j1).await.unwrap();
        assert_eq!(scored["verdict"], "pass", "{scored}");
        assert_eq!(scored["score"], 100, "{scored}");
        assert_eq!(
            scored["edge_mounted"].as_array().unwrap().len(),
            3,
            "{scored}"
        );
    }

    /// An interior part listed in `edge_mounted` is not echoed as
    /// `edge_mounted: true` (response fields derive from board geometry), emits
    /// a warning, and still incurs `connector_edge` if > 10 mm from every edge.
    #[tokio::test]
    async fn explicit_edge_mounted_on_an_interior_part_warns_and_does_not_echo_edge_mounted() {
        let content = std::fs::read_to_string(EDGE_MOUNTED_FIXTURE).unwrap();
        let deep = content.replace("(at 38.42 22.5 90)", "(at 20 30 90)");
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(&dir, "interior_explicit.kicad_pcb", deep);

        let result = handle_score_placement(
            &json!({
                "board": path.to_string_lossy(),
                "edge_mounted": ["J1", "J2", "R1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!result.is_error, "{result:?}");
        let body = text_of(&result).await;
        assert_eq!(body["verdict"], "pass", "{body}");
        assert_eq!(body["score"], 85, "{body}");

        let mounted_refs: Vec<&str> = body["edge_mounted"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["reference"].as_str().unwrap())
            .collect();
        assert!(mounted_refs.contains(&"J1"), "{body}");
        assert!(!mounted_refs.contains(&"J2"), "{body}");
        assert!(!mounted_refs.contains(&"R1"), "{body}");

        let j2 = body["connector_edges"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["reference"] == "J2")
            .unwrap();
        assert_eq!(j2["edge_mounted"], false, "{j2}");
        assert_eq!(j2["edge_distance_mm"], 13.23, "{j2}");

        let warnings = body["warnings"].to_string();
        assert!(
            warnings.contains(
                "J2 was listed in edge_mounted, but its courtyard bbox lies wholly inside"
            ) && warnings.contains(
                "R1 was listed in edge_mounted, but its courtyard bbox lies wholly inside"
            ),
            "{body}"
        );
    }

    /// `edge_mounted` on an unproven outline still validates unknown references
    /// and preserves `outline_unproven` without silently passing.
    #[tokio::test]
    async fn edge_mounted_on_unproven_outline_validates_refs_and_preserves_unproven_verdict() {
        let path = footprint_outline_fixture("mech1");
        let ok = handle_score_placement(
            &json!({
                "board": path.to_string_lossy(),
                "edge_mounted": ["R1"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(!ok.is_error, "{ok:?}");
        let body = text_of(&ok).await;
        assert_eq!(body["verdict"], "outline_unproven", "{body}");
        assert_eq!(body["edge_mounted"], json!([]), "{body}");

        let bad = handle_score_placement(
            &json!({
                "board": path.to_string_lossy(),
                "edge_mounted": ["NO_SUCH_PART"],
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        assert!(bad.is_error, "{bad:?}");
        let bad_body = text_of(&bad).await;
        assert_eq!(bad_body["error"]["kind"], "invalid_argument", "{bad_body}");
        assert_eq!(bad_body["error"]["field"], "edge_mounted", "{bad_body}");
    }

    /// A misplaced SMD part straddling the edge is not edge-mounted: moving R1
    /// (no Edge.Cuts of its own) onto the right edge of J1's footprint-owned
    /// 80..120 × 85..115 outline (`card_edge`) puts its copper pad 2 on x=120,
    /// but it has no hole, so R1 still fails `outside_outline` beside SLOT1.
    #[tokio::test]
    async fn smd_part_straddling_the_outline_still_fails_outside_outline() {
        let content = std::fs::read_to_string(footprint_outline_fixture("card_edge")).unwrap();
        // R1 is the only footprint with exact `(at 100 100)` (J1 has `(at 100 100 90)`).
        assert_eq!(content.matches("(at 100 100)").count(), 1);
        // R1 pad 2 sits at local (+0.8, 0), size 0.8×0.95, courtyard ±1.5×±0.75:
        // placing R1 at (119.2, 100) centres pad 2 on x=120 with 0.7 mm courtyard overhang.
        let on_edge = content.replace("(at 100 100)", "(at 119.2 100)");
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(&dir, "card_edge_r1_on_edge.kicad_pcb", on_edge);

        let body = score(&path).await;
        assert_eq!(body["outline_source"], "footprint", "{body}");
        assert_eq!(body["outline_shape"], "rectangular", "{body}");
        assert_eq!(body["verdict"], "hard_fail", "{body}");
        let mut outside = body["hard_failures"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["kind"] == "outside_outline")
            .flat_map(|f| f["references"].as_array().unwrap().clone())
            .collect::<Vec<_>>();
        outside.sort_by_key(|r| r.as_str().unwrap().to_owned());
        assert_eq!(outside, vec![json!("R1"), json!("SLOT1")], "{body}");
        assert_eq!(body["edge_mounted"], json!([]), "{body}");
    }

    /// Back-to-back footprints sharing `(reference, at)` on opposite sides must
    /// not alias: the `F.Cu` footprint with a pad on the edge is edge-mounted,
    /// while the `B.Cu` footprint at the same anchor with no pad on the edge
    /// still fails `outside_outline`.
    #[tokio::test]
    async fn back_to_back_footprints_at_same_anchor_do_not_alias_hole_on_outline() {
        let board = "(kicad_pcb\n\
            \t(version 20260206)\n\
            \t(gr_rect (start 0 0) (end 40 30) (layer \"Edge.Cuts\"))\n\
            \t(footprint \"front_edge\"\n\
            \t\t(layer \"F.Cu\")\n\
            \t\t(at 0 15 0)\n\
            \t\t(fp_rect (start -1 -1) (end 2 1) (layer \"F.CrtYd\"))\n\
            \t\t(pad \"1\" thru_hole circle (at 0 0) (size 1.6 1.6) (drill 1.0) (layers \"*.Cu\"))\n\
            \t)\n\
            \t(footprint \"back_overhang_no_edge_pad\"\n\
            \t\t(layer \"B.Cu\")\n\
            \t\t(at 0 15 0)\n\
            \t\t(fp_rect (start -1 -1) (end 4 1) (layer \"B.CrtYd\"))\n\
            \t\t(pad \"1\" smd rect (at 3 0) (size 1 1) (layers \"B.Cu\"))\n\
            \t)\n\
            )";
        let dir = tempfile::tempdir().unwrap();
        let path = write_variant(&dir, "back_to_back.kicad_pcb", board.to_string());

        let body = score(&path).await;
        assert_eq!(body["verdict"], "hard_fail", "{body}");
        assert_eq!(
            body["edge_mounted"].as_array().unwrap().len(),
            1,
            "only the F.Cu footprint has a pad on the edge: {body}"
        );
        assert_eq!(
            body["hard_failures"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|f| f["kind"] == "outside_outline")
                .count(),
            1,
            "the B.Cu footprint at the same anchor must still fail outside_outline: {body}"
        );
    }

    /// KiCad-saved board with `RF_Module:ESP32-S3-WROOM-1`'s 8-line T-shaped
    /// `F.CrtYd` rotated 90° at `(60, 60)` and `C1` (`C_0603_1608Metric`) in the
    /// rotated notch at `(65, 44)`: sits inside `U1`'s AABB (and inside an
    /// unrotated `U1`'s antenna bar, pinning rotation) but outside the rotated T
    /// polygon, so it must pass, while body/bar overlaps hard-fail (#1749).
    #[tokio::test]
    async fn t_shaped_courtyard_notch_is_clear_while_body_overlap_hard_fails() {
        let fixture = include_str!(
            "../../../copperpour-core/tests/fixtures/t_courtyard_rotated_kicad10.kicad_pcb"
        );
        let move_c1 = |c1_x: f64, c1_y: f64| {
            let moved = fixture.replacen("(at 65 44)", &format!("(at {c1_x} {c1_y})"), 1);
            assert_ne!(moved, fixture, "C1 placement must exist in fixture");
            moved
        };
        let dir = tempfile::tempdir().unwrap();

        // 1. Fixture as saved by KiCad: C1 at (65, 44) in the 90°-rotated notch
        //    [53.25..73.45, 36..50.25] -> pass.
        let clear_path = write_variant(&dir, "t_clear.kicad_pcb", fixture.to_string());
        let clear = score(&clear_path).await;
        assert_eq!(clear["verdict"], "pass", "{clear}");
        assert_eq!(clear["hard_failures"], json!([]), "{clear}");

        // 2. C1 at (65, 49.52): bottom edge (49.52 + 0.73 = 50.25) touches U1's
        //    narrow body flush with zero area overlap -> pass.
        let touching_path = write_variant(&dir, "t_touching.kicad_pcb", move_c1(65.0, 49.52));
        let touching = score(&touching_path).await;
        assert_eq!(touching["verdict"], "pass", "{touching}");

        // 3. C1 at (65, 50.0): overlaps U1's rotated narrow body (y >= 50.25) -> hard_fail.
        let hit_body_path = write_variant(&dir, "t_hit_body.kicad_pcb", move_c1(65.0, 50.0));
        let hit_body = score(&hit_body_path).await;
        assert_eq!(hit_body["verdict"], "hard_fail", "{hit_body}");
        assert_eq!(
            hit_body["hard_failures"][0]["kind"], "courtyard_overlap",
            "{hit_body}"
        );

        // 4. C1 at (53.0, 44.0): overlaps U1's rotated antenna bar (x <= 53.25) -> hard_fail.
        let hit_bar_path = write_variant(&dir, "t_hit_bar.kicad_pcb", move_c1(53.0, 44.0));
        let hit_bar = score(&hit_bar_path).await;
        assert_eq!(hit_bar["verdict"], "hard_fail", "{hit_bar}");
        assert_eq!(
            hit_bar["hard_failures"][0]["kind"], "courtyard_overlap",
            "{hit_bar}"
        );
    }
}
