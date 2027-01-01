//! Safe closed-board / headless S-expression placement, movement, rotation, and flip.

use super::FootprintLocks;
use super::edit::ambiguous_footprint_result;
use super::footprint_data::{
    apply_rotation_to_children, format_at, normalize_root_angle, quote_sexp_string,
};
use crate::mcp::protocol::CallToolResult;
use crate::tools::pcb_board::NoLiveBoard;
use crate::tools::pcb_copper_check;
use anyhow::Context;
use copperpour_ipc::transform::FootprintZoneFrame;
use copperpour_sexp::SexpEdit;
use copperpour_sexp::board::footprint_reference;
use copperpour_sexp::layers::{CopperStack, FlipLayerError, flip_layer};
use copperpour_sexp::writer::{
    apply_edits, as_written_into, direct_children_with_tag, edits_as_written_into,
    find_balanced_block, find_block_starts, find_direct_child_blocks, read_consistent_with_stage,
    write_atomic_if_unchanged,
};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};
use std::path::Path;

pub(super) fn footprint_references(content: &str) -> anyhow::Result<HashSet<String>> {
    let root = copperpour_sexp::parse_sexp(content)?;
    let footprints: Vec<&copperpour_sexp::SexpNode> = if root.head() == Some("footprint") {
        vec![&root]
    } else if root.head() == Some("kicad_pcb") {
        root.find_all("footprint")
    } else {
        anyhow::bail!("expected a footprint or kicad_pcb root");
    };

    Ok(footprints
        .into_iter()
        .filter_map(footprint_reference)
        .collect())
}

pub(crate) fn read_closed_board(path: &Path) -> Result<String, ClosedBoardError> {
    read_consistent_with_stage(path).map_err(|error| ClosedBoardError::Io(error.into()))
}

pub(super) fn board_contains_reference(
    board_path: &Path,
    reference: &str,
) -> Result<bool, ClosedBoardError> {
    let content = read_closed_board(board_path)?;
    if let Err(reason) = check_single_board_form(&content) {
        return Err(ClosedBoardError::Unusable(reason.to_string()));
    }
    Ok(footprint_references(&content)
        .map_err(ClosedBoardError::Io)?
        .contains(reference))
}

pub(crate) fn persist_board_replacement(
    board_path: &Path,
    expected: &str,
    replacement: &str,
) -> Result<(), copperpour_sexp::SexpError> {
    #[cfg(test)]
    crate::tools::write_hook::run(board_path);
    write_atomic_if_unchanged(board_path, expected, replacement)
}

#[derive(Clone, Copy)]
pub(super) enum FootprintPlacementUpdate {
    Move { x: f64, y: f64 },
    Rotate { rotation: f64 },
    Set { x: f64, y: f64, rotation: f64 },
}

/// Why a closed-board placement update could not be applied.
///
/// The handlers have to tell a caller's mistake — a reference that is not on
/// this board — from a board Copperpour declines to edit, from a genuine I/O
/// failure, and report each differently. Deciding that by matching on the
/// error's message text is exactly what [`crate::tools::with_bound_board_ipc_classified`]'s contract
/// forbids two screens up, and it left every case except the missing
/// reference surfacing as an unstructured `handler_error` (#194's class).
#[derive(Debug)]
pub(crate) enum ClosedBoardError {
    /// No footprint on this board carries that reference.
    ReferenceNotFound(String),
    /// More than one does, so "the" footprint is ambiguous.
    ReferenceAmbiguous(String),
    /// More than one does, and the tool takes a `kiid` to choose: the
    /// footprints' UUIDs, sorted, and the reason naming each one's position.
    AmbiguousTarget {
        reference: String,
        candidates: Vec<String>,
        reason: String,
    },
    /// The caller's `kiid` names no footprint, or one with another reference.
    StaleTarget { target: String, reason: String },
    /// The board is not a shape this tool will edit, before or after.
    Unusable(String),
    /// The board's copper stack gives the footprint's inner copper no
    /// mirror on the other side, or the footprint holds an item this path
    /// cannot mirror ([`UnsupportedFlip`]).
    FlipBlocked(String),
    /// One or more targeted footprints are locked on the board.
    LockedFootprints {
        operation: &'static str,
        reason: String,
    },
    /// Reading or writing failed, or the file changed under us.
    Io(anyhow::Error),
}

/// Only a staged document read can justify a read refusal. The same I/O
/// error can also come from the lock file or the replacement writer.
pub(crate) fn board_read_refusal(
    error: anyhow::Error,
    path: &Path,
) -> anyhow::Result<CallToolResult> {
    use copperpour_sexp::DocumentReadError;
    let error = match error.downcast::<DocumentReadError>()? {
        DocumentReadError::Lock(error) => return Err(error.into()),
        DocumentReadError::Document(error) => anyhow::Error::new(error),
    };
    crate::tools::sexp_read_refusal_in_chain(&error, path, "Board file", "Cannot read board")
        .ok_or(error)
}

impl ClosedBoardError {
    pub(crate) fn into_result(self, board_path: &Path) -> anyhow::Result<CallToolResult> {
        Ok(match self {
            Self::ReferenceNotFound(reference) => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "reference".to_string(),
                    reason: format!("no footprint '{reference}' on this board"),
                },
                format!(
                    "Footprint '{reference}' is not on this board, so there was nothing to \
                     update. The board file was not modified."
                ),
            ),
            Self::ReferenceAmbiguous(reference) => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "reference".to_string(),
                    reason: format!("'{reference}' appears more than once on this board"),
                },
                format!(
                    "Footprint reference '{reference}' appears more than once on the board, so \
                     it does not identify one footprint. The board file was not modified — \
                     give the duplicates distinct references first."
                ),
            ),
            Self::AmbiguousTarget {
                reference,
                candidates,
                reason,
            } => ambiguous_footprint_result(
                reference,
                candidates,
                format!("{reason}. The board file was not modified."),
            ),
            Self::StaleTarget { target, reason } => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::StaleTarget {
                    target,
                    reason: reason.clone(),
                },
                format!("{reason}. The board file was not modified."),
            ),
            Self::Unusable(reason) => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                format!("Refusing to edit the board: {reason}. The board file was not modified."),
            ),
            Self::FlipBlocked(reason) => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::PlanBlocked {
                    operation: "flip_component".to_string(),
                    reasons: vec![reason.clone()],
                },
                format!("Refusing to flip: {reason}. The board file was not modified."),
            ),
            Self::LockedFootprints { operation, reason } => CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::PlanBlocked {
                    operation: operation.to_string(),
                    reasons: vec![reason.clone()],
                },
                format!("{reason}. The board file was not modified."),
            ),
            Self::Io(error) => return board_read_refusal(error, board_path),
        })
    }
}

fn check_saved_locks<'a>(
    locks: FootprintLocks,
    targets: impl IntoIterator<Item = (&'a str, bool)>,
) -> Result<(), ClosedBoardError> {
    if let FootprintLocks::Refuse(operation) = locks {
        locks
            .check(targets)
            .map_err(|refusal| ClosedBoardError::LockedFootprints {
                operation,
                reason: refusal.reason,
            })?;
    }
    Ok(())
}

pub(super) fn update_closed_board_footprint(
    board_path: &Path,
    reference: &str,
    update: FootprintPlacementUpdate,
    locks: FootprintLocks,
) -> Result<(), ClosedBoardError> {
    let content = read_closed_board(board_path)?;
    let updated = prepare_closed_board_footprint_update(&content, reference, update, locks)?;
    persist_board_replacement(board_path, &content, &updated)
        .map_err(|e| ClosedBoardError::Io(e.into()))?;
    Ok(())
}

pub(crate) fn update_closed_board_footprints(
    board_path: &Path,
    placements: &[copperpour_ipc::types::IpcFootprintPlacement],
) -> Result<Vec<copperpour_ipc::types::IpcFootprintPlacement>, ClosedBoardError> {
    update_closed_board_footprints_with_options(board_path, placements, FootprintLocks::Include)
}

pub(super) fn update_closed_board_footprints_with_options(
    board_path: &Path,
    placements: &[copperpour_ipc::types::IpcFootprintPlacement],
    locks: FootprintLocks,
) -> Result<Vec<copperpour_ipc::types::IpcFootprintPlacement>, ClosedBoardError> {
    let content = read_closed_board(board_path)?;
    let (updated, applied) =
        place_closed_board_footprints_with_options(&content, placements, locks)?;
    persist_board_replacement(board_path, &content, &updated)
        .map_err(|error| ClosedBoardError::Io(error.into()))?;
    Ok(applied)
}

type FootprintSpan = (usize, usize);
type FootprintPose = (f64, f64, f64);

enum IndexedFootprint {
    Unique {
        span: FootprintSpan,
        placement: Option<FootprintPose>,
        locked: bool,
    },
    Ambiguous,
}

fn index_closed_board_footprints(content: &str) -> HashMap<String, IndexedFootprint> {
    let mut index = HashMap::new();
    for span in direct_children_with_tag(content, "kicad_pcb", "footprint") {
        let Ok(footprint) = copperpour_sexp::parse_sexp(&content[span.0..span.1]) else {
            continue;
        };
        let Some(reference) = footprint_reference(&footprint) else {
            continue;
        };
        match index.entry(reference) {
            Entry::Vacant(slot) => {
                let placement = copperpour_sexp::board::footprint_placement(&footprint).ok();
                let locked = copperpour_sexp::board::footprint_locked(&footprint);
                slot.insert(IndexedFootprint::Unique {
                    span,
                    placement,
                    locked,
                });
            }
            Entry::Occupied(mut slot) => {
                slot.insert(IndexedFootprint::Ambiguous);
            }
        }
    }
    index
}

struct PreparedClosedBoardBatch {
    updated: String,
    poses: Vec<(Option<FootprintPose>, Option<FootprintPose>)>,
}

fn prepare_closed_board_footprint_updates(
    content: &str,
    updates: &[(&str, FootprintPlacementUpdate)],
    locks: FootprintLocks,
) -> Result<PreparedClosedBoardBatch, ClosedBoardError> {
    if let Err(reason) = check_single_board_form(content) {
        return Err(ClosedBoardError::Unusable(reason.to_string()));
    }

    let index = index_closed_board_footprints(content);
    // Only a unique target has a lock we can attribute to this reference.
    // Keep missing, ambiguous and malformed targets in the original validation
    // loop so an earlier geometry error still precedes a later lookup failure.
    check_saved_locks(
        locks,
        updates
            .iter()
            .filter_map(|&(reference, _)| match index.get(reference) {
                Some(IndexedFootprint::Unique { locked, .. }) => Some((reference, *locked)),
                Some(IndexedFootprint::Ambiguous) | None => None,
            }),
    )?;
    let frame = board_zone_frame(content);
    let mut replacements: BTreeMap<FootprintSpan, String> = BTreeMap::new();
    let mut target_poses: HashMap<FootprintSpan, Option<FootprintPose>> = HashMap::new();
    let mut resolved: Vec<(FootprintSpan, Option<FootprintPose>)> =
        Vec::with_capacity(updates.len());

    for &(reference, update) in updates {
        let (span, current_pose) = match index.get(reference) {
            Some(IndexedFootprint::Unique {
                span, placement, ..
            }) => (*span, *placement),
            Some(IndexedFootprint::Ambiguous) => {
                return Err(ClosedBoardError::ReferenceAmbiguous(reference.to_string()));
            }
            None => return Err(ClosedBoardError::ReferenceNotFound(reference.to_string())),
        };
        let current_block = replacements
            .get(&span)
            .map(String::as_str)
            .unwrap_or(&content[span.0..span.1]);
        let (replacement, parsed) = update_footprint_placement_parsed(current_block, update, frame)
            .map_err(|error| ClosedBoardError::Unusable(format!("{error:#}")))?;
        target_poses.insert(
            span,
            copperpour_sexp::board::footprint_placement(&parsed).ok(),
        );
        replacements.insert(span, replacement);
        resolved.push((span, current_pose));
    }

    // A KiCad 10.99 `(transform …)` spans lines: in the board's line ending,
    // as `write_board_edits` writes (#1513).
    let edits: Vec<SexpEdit> = replacements
        .into_iter()
        .map(|((start, end), replacement)| SexpEdit::replace(start, end, replacement))
        .collect();
    let edits = edits_as_written_into(edits, content);
    let updated = apply_edits(content.to_string(), edits);

    // Defensive, and deliberately kept despite having no reachable trigger:
    // `update_footprint_placement` already refuses anything whose root is not
    // a `footprint`, and `apply_edits` swaps one balanced block for another,
    // so there is no input that reaches here with a broken board. Neutering it
    // changes no test, which is the honest state of affairs — it exists to
    // make "we never write a board we did not just re-validate" true by
    // construction rather than by tracing every caller.
    if let Err(reason) = check_single_board_form(&updated) {
        let what = match updates {
            [(reference, _)] => format!("updating '{reference}'"),
            _ => "updating footprints".to_string(),
        };
        return Err(ClosedBoardError::Unusable(format!(
            "{what} would have produced {reason}"
        )));
    }

    let poses = resolved
        .into_iter()
        .map(|(span, current_pose)| (current_pose, target_poses.get(&span).copied().flatten()))
        .collect();

    Ok(PreparedClosedBoardBatch { updated, poses })
}

/// The board text `content` with each footprint set to its placement, and
/// the placements as that text holds them. Nothing is read or written.
pub(crate) fn place_closed_board_footprints(
    content: &str,
    placements: &[copperpour_ipc::types::IpcFootprintPlacement],
) -> Result<(String, Vec<copperpour_ipc::types::IpcFootprintPlacement>), ClosedBoardError> {
    place_closed_board_footprints_with_options(content, placements, FootprintLocks::Include)
}

fn place_closed_board_footprints_with_options(
    content: &str,
    placements: &[copperpour_ipc::types::IpcFootprintPlacement],
    locks: FootprintLocks,
) -> Result<(String, Vec<copperpour_ipc::types::IpcFootprintPlacement>), ClosedBoardError> {
    let updates: Vec<(&str, FootprintPlacementUpdate)> = placements
        .iter()
        .map(|placement| {
            (
                placement.reference.as_str(),
                FootprintPlacementUpdate::Set {
                    x: placement.x,
                    y: placement.y,
                    rotation: placement.rotation,
                },
            )
        })
        .collect();
    let prepared = prepare_closed_board_footprint_updates(content, &updates, locks)?;
    // Report what was written, not what was asked: the file path normalizes
    // the root angle to KiCad's (-180, 180] (a requested 270 is stored as
    // -90), and the response has to say the number the file now holds.
    let mut applied = Vec::with_capacity(placements.len());
    for (placement, (_, target_pose)) in placements.iter().zip(prepared.poses) {
        let root_at = target_pose.ok_or_else(|| {
            ClosedBoardError::Unusable(format!(
                "footprint '{}' was updated but cannot be read back from the updated board",
                placement.reference
            ))
        })?;
        applied.push(copperpour_ipc::types::IpcFootprintPlacement {
            reference: placement.reference.clone(),
            x: root_at.0,
            y: root_at.1,
            rotation: root_at.2,
        });
    }
    Ok((prepared.updated, applied))
}

/// A dry run on the closed-file path: the updates are prepared exactly as an
/// apply prepares them, so the same references and board shapes are refused,
/// and each footprint's current and target pose is read from the board text
/// before and after. Nothing is written, and the copper check, which needs a
/// live KiCad, is reported as not run.
pub(super) fn closed_board_dry_run(
    board_path: &Path,
    updates: &[(String, FootprintPlacementUpdate)],
    locks: FootprintLocks,
    reason: &NoLiveBoard,
) -> anyhow::Result<CallToolResult> {
    let planned = read_closed_board(board_path).and_then(|content| {
        let borrowed: Vec<(&str, FootprintPlacementUpdate)> = updates
            .iter()
            .map(|(reference, update)| (reference.as_str(), *update))
            .collect();
        let prepared = prepare_closed_board_footprint_updates(&content, &borrowed, locks)?;
        updates
            .iter()
            .zip(prepared.poses)
            .map(
                |((reference, _), (current, target))| match (current, target) {
                    (Some(current), Some(target)) => Ok(json!({
                        "reference": reference,
                        "current": { "x": current.0, "y": current.1, "rotation": current.2 },
                        "target": { "x": target.0, "y": target.1, "rotation": target.2 },
                    })),
                    _ => Err(ClosedBoardError::Unusable(format!(
                        "footprint '{reference}' has no readable root placement"
                    ))),
                },
            )
            .collect::<Result<Vec<_>, _>>()
    });
    match planned {
        Ok(placements) => Ok(CallToolResult::json(&json!({
            "dry_run": true,
            "count": placements.len(),
            "placements": placements,
            "source": "file",
            "fallback_reason": reason.evidence(),
            "copper_check": pcb_copper_check::not_run_on_closed_board()
        }))),
        Err(error) => error.into_result(board_path),
    }
}

/// A `flip_component` dry run on a board no live KiCad holds: the flip is
/// prepared, so a refusal is the one the flip itself gives, and nothing is
/// written. The copper check cannot run here.
pub(super) fn closed_board_flip_dry_run(
    board_path: &Path,
    reference: &str,
    kiid: Option<&str>,
    target_layer: &str,
    locks: FootprintLocks,
    reason: &NoLiveBoard,
) -> anyhow::Result<CallToolResult> {
    let changed = read_closed_board(board_path).and_then(|content| {
        prepare_closed_board_footprint_side(&content, reference, kiid, target_layer, locks)
    });
    match changed {
        Ok((_, changed)) => Ok(CallToolResult::json(&json!({
            "dry_run": true,
            "reference": reference,
            "layer": target_layer,
            "changed": changed,
            "source": "file",
            "fallback_reason": reason.evidence(),
            "copper_check": pcb_copper_check::not_run_on_closed_board()
        }))),
        Err(error) => error.into_result(board_path),
    }
}

pub(super) fn prepare_closed_board_footprint_update(
    content: &str,
    reference: &str,
    update: FootprintPlacementUpdate,
    locks: FootprintLocks,
) -> Result<String, ClosedBoardError> {
    prepare_closed_board_footprint_updates(content, &[(reference, update)], locks)
        .map(|prepared| prepared.updated)
}

#[cfg(test)]
pub(super) fn update_footprint_placement(
    footprint: &str,
    update: FootprintPlacementUpdate,
) -> anyhow::Result<String> {
    Ok(update_footprint_placement_parsed(footprint, update, FootprintZoneFrame::Board)?.0)
}

/// `footprint`, a block of `board`'s or of a board with its file version, at
/// `x`, `y` and `rotation`, with everything in it carried along.
pub(crate) fn carried_footprint(
    board: &str,
    footprint: &str,
    (x, y, rotation): (f64, f64, f64),
) -> anyhow::Result<String> {
    let update = FootprintPlacementUpdate::Set { x, y, rotation };
    Ok(update_footprint_placement_parsed(footprint, update, board_zone_frame(board))?.0)
}

/// The frame `board`, a `.kicad_pcb`'s text, writes the outline of a zone a
/// footprint owns, and a footprint's `(point …)`, in. It goes by the file's
/// version, since no KiCad has the board open.
pub(super) fn board_zone_frame(board: &str) -> FootprintZoneFrame {
    let in_footprint_frame = board_header(board)
        .is_some_and(|root| copperpour_sexp::board::footprint_zones_in_footprint_frame(&root));
    if in_footprint_frame {
        FootprintZoneFrame::Footprint
    } else {
        FootprintZoneFrame::Board
    }
}

/// `board`, a `.kicad_pcb`'s text, parsed with its `(version …)` alone.
fn board_header(board: &str) -> Option<copperpour_sexp::SexpNode> {
    let &(start, end) = direct_children_with_tag(board, "kicad_pcb", "version").first()?;
    copperpour_sexp::parse_sexp(&format!("(kicad_pcb {})", &board[start..end])).ok()
}

/// The format version of `board`, a `.kicad_pcb`'s text, or 0 without one.
pub(super) fn board_version(board: &str) -> u32 {
    board_header(board).map_or(0, |root| crate::tools::solder_margins::file_version(&root))
}

/// `block`, a `(tag x y)` of a footprint's zone or point, at the place `map`
/// gives for it.
fn map_coordinate(
    block: &str,
    tag: &str,
    map: impl FnOnce(f64, f64) -> (f64, f64),
) -> anyhow::Result<String> {
    let node = copperpour_sexp::parse_sexp(block)?;
    // Exactly `(tag x y)`: with a list nested in it, a caller's two edits
    // would overlap.
    let position = match (
        node.children().map(<[_]>::len),
        node.get_f64(1),
        node.get_f64(2),
    ) {
        (Some(3), Some(x), Some(y)) => Some(map(x, y)),
        _ => None,
    };
    let (x, y) = position
        // Not finite either when the footprint's own placement is not.
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .with_context(|| format!("a footprint's zone or point has an invalid ({tag} ...)"))?;
    Ok(format_xy(tag, x, y))
}

/// Take what `footprint` writes in board coordinates along with it, from the
/// position `from` to `to`, turned by `turn` degrees about `to`: the outlines
/// and fills of the zones it owns and its `(point …)`s, as
/// `FOOTPRINT::SetPosition` and `FOOTPRINT::SetOrientation` do
/// (`pcbnew/footprint.cpp`, 10.0.9). In [`FootprintZoneFrame::Footprint`]
/// only the fills are in board coordinates.
pub(super) fn move_board_frame_children(
    footprint: &str,
    from: (f64, f64),
    to: (f64, f64),
    turn: f64,
    frame: FootprintZoneFrame,
) -> anyhow::Result<String> {
    if from == to && turn % 360.0 == 0.0 {
        return Ok(footprint.to_string());
    }
    let mut edits = Vec::new();
    // Every `(tag x y)` in the block, wherever it is nested.
    let mut move_coordinates = |start: usize, end: usize, tags: &[&str]| -> anyhow::Result<()> {
        for tag in tags {
            for offset in find_block_starts(&footprint[start..end], tag) {
                let (at, close) = find_balanced_block(footprint, start + offset)
                    .with_context(|| format!("unbalanced ({tag} ...) block"))?;
                let moved = map_coordinate(&footprint[at..close], tag, |x, y| {
                    copperpour_sexp::geometry::transform_pad(
                        x - from.0,
                        y - from.1,
                        to.0,
                        to.1,
                        turn,
                    )
                })?;
                edits.push(SexpEdit::replace(at, close, moved));
            }
        }
        Ok(())
    };
    let outlines_move = frame == FootprintZoneFrame::Board;
    for (start, end) in direct_children_with_tag(footprint, "footprint", "zone") {
        for (child_start, child_end, tag) in
            direct_children_with_tags(&footprint[start..end], "zone")?
        {
            if tag == "filled_polygon" || (tag == "polygon" && outlines_move) {
                // An arc is `(arc (start …) (mid …) (end …))` among the `(xy …)`s.
                move_coordinates(
                    start + child_start,
                    start + child_end,
                    &["xy", "start", "mid", "end"],
                )?;
            }
        }
    }
    if outlines_move {
        for (start, end) in direct_children_with_tag(footprint, "footprint", "point") {
            move_coordinates(start, end, &["at"])?;
        }
    }
    Ok(apply_edits(footprint.to_string(), edits))
}

fn update_footprint_placement_parsed(
    footprint: &str,
    update: FootprintPlacementUpdate,
    frame: FootprintZoneFrame,
) -> anyhow::Result<(String, copperpour_sexp::SexpNode)> {
    // The root placement is `(at ...)`, or `(transform ...)` in KiCad 10.99 files (#74).
    let at_ranges: Vec<_> = find_direct_child_blocks(footprint, "footprint")
        .into_iter()
        .filter_map(|(start, end)| {
            let head = copperpour_sexp::parse_sexp(&footprint[start..end]).ok()?;
            matches!(head.head(), Some("at" | "transform"))
                .then(|| (start, end, head.head() == Some("transform")))
        })
        .collect();
    let [(at_start, at_end, is_transform)] = at_ranges.as_slice() else {
        anyhow::bail!(
            "footprint must contain exactly one root placement (at ...) or (transform ...) block"
        );
    };
    let (old_x, old_y, old_rotation) = if *is_transform {
        copperpour_sexp::board::footprint_placement(&copperpour_sexp::parse_sexp(footprint)?)?
    } else {
        let at = copperpour_sexp::parse_sexp(&footprint[*at_start..*at_end])?;
        (
            at.get_f64(1)
                .context("footprint root placement has an invalid X position")?,
            at.get_f64(2)
                .context("footprint root placement has an invalid Y position")?,
            at.get_f64(3).unwrap_or(0.0),
        )
    };

    // A move preserves the existing orientation *exactly as spelled* — it is
    // not this tool's business to renormalise an angle the caller did not ask
    // to change. A rotation writes KiCad's spelling of the new one.
    let (x, y, rotation) = match update {
        FootprintPlacementUpdate::Move { x, y } => (x, y, old_rotation),
        FootprintPlacementUpdate::Rotate { rotation } => {
            (old_x, old_y, normalize_root_angle(rotation))
        }
        FootprintPlacementUpdate::Set { x, y, rotation } => (x, y, normalize_root_angle(rotation)),
    };

    // Replace the root `(at …)` FIRST, while `at_start`/`at_end` still index
    // the string they were measured against.
    //
    // `apply_rotation_to_children` rewrites the `(at …)` inside every pad,
    // property and fp_text, and those replacements change length — an angle
    // can gain digits, or reach zero and be dropped entirely. Rotating first
    // and splicing after left the root offsets stale by that delta whenever a
    // child `(at …)` preceded the root one, which is legal S-expression even
    // though KiCad's own writer does not emit it. A −45° property angle
    // rotating to 0 shortens by four bytes and lands the splice inside the
    // preceding block: `(at (at 10 20 75) (pad "1" …`.
    //
    // The two passes are safe in this order because they touch disjoint
    // blocks: the root `(at …)` is a direct child of `footprint`, and
    // `apply_rotation_to_children` only rewrites the first `(at …)` *inside* a
    // pad/property/fp_text — and it recomputes its own offsets against the
    // string it is given.
    let updated = apply_edits(
        footprint.to_string(),
        vec![SexpEdit::replace(
            *at_start,
            *at_end,
            if *is_transform {
                super::footprint_data::format_transform(x, y, rotation)
            } else {
                format_at(x, y, rotation)
            },
        )],
    );
    let updated = match update {
        FootprintPlacementUpdate::Move { .. } => updated,
        FootprintPlacementUpdate::Rotate { rotation }
        | FootprintPlacementUpdate::Set { rotation, .. } => {
            apply_rotation_to_children(&updated, rotation - old_rotation)
        }
    };
    let updated = move_board_frame_children(
        &updated,
        (old_x, old_y),
        (x, y),
        rotation - old_rotation,
        frame,
    )?;
    let parsed = copperpour_sexp::parse_sexp(&updated)?;
    if parsed.head() != Some("footprint") {
        anyhow::bail!("placement update changed the footprint root");
    }
    Ok((updated, parsed))
}

pub(super) fn direct_children_with_tags(
    source: &str,
    parent_tag: &str,
) -> anyhow::Result<Vec<(usize, usize, String)>> {
    find_direct_child_blocks(source, parent_tag)
        .into_iter()
        .map(|(start, end)| {
            let node = copperpour_sexp::parse_sexp(&source[start..end])?;
            let tag = node
                .head()
                .context("direct child has no S-expression tag")?
                .to_string();
            Ok((start, end, tag))
        })
        .collect()
}

/// Whether `source` has at least one direct `(child_tag …)`, without caring
/// how many or failing on a block that has none.
fn has_direct_child(source: &str, parent_tag: &str, child_tag: &str) -> bool {
    direct_children_with_tags(source, parent_tag)
        .map(|children| children.iter().any(|(_, _, tag)| tag == child_tag))
        .unwrap_or(false)
}

fn exactly_one_direct_child(
    source: &str,
    parent_tag: &str,
    child_tag: &str,
) -> anyhow::Result<(usize, usize)> {
    let matches: Vec<_> = direct_children_with_tags(source, parent_tag)?
        .into_iter()
        .filter_map(|(start, end, tag)| (tag == child_tag).then_some((start, end)))
        .collect();
    let [(start, end)] = matches.as_slice() else {
        anyhow::bail!("{parent_tag} must contain exactly one direct ({child_tag} ...) block");
    };
    Ok((*start, *end))
}

fn at_components(block: &str) -> anyhow::Result<(f64, f64, f64, Vec<String>)> {
    let at = copperpour_sexp::parse_sexp(block)?;
    if at.head() != Some("at") {
        anyhow::bail!("expected an (at ...) block");
    }
    let x = at
        .get_f64(1)
        .context("(at ...) has an invalid X position")?;
    let y = at
        .get_f64(2)
        .context("(at ...) has an invalid Y position")?;
    let children = at.children().unwrap_or_default();
    let angle = at.get_f64(3).unwrap_or(0.0);
    let suffix_start = if at.get_f64(3).is_some() { 4 } else { 3 };
    let suffix = children
        .iter()
        .skip(suffix_start)
        .map(|child| {
            child
                .as_str()
                .map(str::to_string)
                .context("(at ...) contains a non-atomic suffix")
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok((x, y, angle, suffix))
}

fn format_at_with_suffix(x: f64, y: f64, angle: f64, suffix: &[String]) -> String {
    let mut formatted = format_at(x, y, angle);
    if !suffix.is_empty() {
        formatted.insert_str(formatted.len() - 1, &format!(" {}", suffix.join(" ")));
    }
    formatted
}

fn format_xy(tag: &str, x: f64, y: f64) -> String {
    let at = format_at(x, y, 0.0);
    format!("({tag}{})", &at["(at".len()..at.len() - 1])
}

fn normalize_angle(angle: f64) -> f64 {
    angle.rem_euclid(360.0)
}

fn flip_layer_block(block: &str, stack: CopperStack) -> anyhow::Result<String> {
    let layer = copperpour_sexp::parse_sexp(block)?;
    let name = layer
        .get(1)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .context("(layer ...) has no layer name")?;
    Ok(format!(
        "(layer {})",
        quote_sexp_string(&flip_layer(name, stack)?)
    ))
}

fn flip_layers_block(block: &str, stack: CopperStack) -> anyhow::Result<String> {
    let layers = copperpour_sexp::parse_sexp(block)?;
    let names = layers
        .children()
        .unwrap_or_default()
        .iter()
        .skip(1)
        .map(|child| {
            let name = child
                .as_str()
                .context("(layers ...) contains a non-atomic layer name")?;
            Ok(quote_sexp_string(&flip_layer(name, stack)?))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(format!("(layers {})", names.join(" ")))
}

fn toggle_text_mirror(effects: &str) -> anyhow::Result<String> {
    let justify = direct_children_with_tags(effects, "effects")?
        .into_iter()
        .filter_map(|(start, end, tag)| (tag == "justify").then_some((start, end)))
        .collect::<Vec<_>>();
    match justify.as_slice() {
        [] => Ok(apply_edits(
            effects.to_string(),
            vec![SexpEdit::insert(effects.len() - 1, " (justify mirror)")],
        )),
        [(start, end)] => {
            let node = copperpour_sexp::parse_sexp(&effects[*start..*end])?;
            let mut values = node
                .children()
                .unwrap_or_default()
                .iter()
                .skip(1)
                .map(|child| {
                    child
                        .as_str()
                        .map(str::to_string)
                        .context("(justify ...) contains a non-atomic value")
                })
                .collect::<anyhow::Result<Vec<_>>>()?;
            if let Some(index) = values.iter().position(|value| value == "mirror") {
                values.remove(index);
            } else {
                values.push("mirror".to_string());
            }
            let replacement = if values.is_empty() {
                String::new()
            } else {
                format!("(justify {})", values.join(" "))
            };
            Ok(apply_edits(
                effects.to_string(),
                vec![SexpEdit::replace(*start, *end, replacement)],
            ))
        }
        _ => anyhow::bail!("text effects contain duplicate (justify ...) blocks"),
    }
}

fn flip_text_block(block: &str, tag: &str, stack: CopperStack) -> anyhow::Result<String> {
    let (at_start, at_end) = exactly_one_direct_child(block, tag, "at")?;
    let (x, y, angle, suffix) = at_components(&block[at_start..at_end])?;
    let (layer_start, layer_end) = exactly_one_direct_child(block, tag, "layer")?;
    let layer_block = &block[layer_start..layer_end];
    let layer = copperpour_sexp::parse_sexp(layer_block)?;
    let layer_name = layer
        .get(1)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .context("(layer ...) has no layer name")?;
    let flipped_layer_name = flip_layer(layer_name, stack)?;
    let (effects_start, effects_end) = exactly_one_direct_child(block, tag, "effects")?;
    let effects = if flipped_layer_name == layer_name {
        block[effects_start..effects_end].to_string()
    } else {
        toggle_text_mirror(&block[effects_start..effects_end])?
    };
    Ok(apply_edits(
        block.to_string(),
        vec![
            SexpEdit::replace(
                at_start,
                at_end,
                format_at_with_suffix(x, -y, normalize_angle(180.0 - angle), &suffix),
            ),
            SexpEdit::replace(
                layer_start,
                layer_end,
                format!("(layer {})", quote_sexp_string(&flipped_layer_name)),
            ),
            SexpEdit::replace(effects_start, effects_end, effects),
        ],
    ))
}

fn flip_graphic_block(block: &str, tag: &str, stack: CopperStack) -> anyhow::Result<String> {
    let point_tags: &[&str] = match tag {
        "fp_line" | "fp_rect" => &["start", "end"],
        "fp_circle" => &["center", "end"],
        "fp_arc" => &["start", "mid", "end"],
        _ => anyhow::bail!("unsupported footprint graphic '{tag}'"),
    };
    let mut edits = Vec::new();
    let mut points = Vec::new();
    for point_tag in point_tags {
        let (start, end) = exactly_one_direct_child(block, tag, point_tag)?;
        let point = copperpour_sexp::parse_sexp(&block[start..end])?;
        points.push((
            start,
            end,
            point
                .get_f64(1)
                .with_context(|| format!("({point_tag} ...) has an invalid X position"))?,
            -point
                .get_f64(2)
                .with_context(|| format!("({point_tag} ...) has an invalid Y position"))?,
        ));
    }
    let source_order: Vec<usize> = if tag == "fp_arc" {
        vec![2, 1, 0]
    } else {
        (0..points.len()).collect()
    };
    for (target_index, point_tag) in point_tags.iter().enumerate() {
        let (target_start, target_end, _, _) = points[target_index];
        let (_, _, x, y) = points[source_order[target_index]];
        edits.push(SexpEdit::replace(
            target_start,
            target_end,
            format_xy(point_tag, x, y),
        ));
    }
    edits.push(flip_graphic_layer(block, tag, stack)?);
    Ok(apply_edits(block.to_string(), edits))
}

/// The edit that flips a graphic's layer: its `(layer …)`, or the
/// `(layers <outer copper> <its mask>)` of copper whose solder mask is open
/// (#1187), each layer flipped. KiCad's `PCB_SHAPE::Flip` moves the copper to
/// the other side and keeps the mask flag and margin (`pcbnew/pcb_shape.cpp`),
/// so the file then lists the other side's copper and mask. Any other layer
/// list, or a graphic with both clauses, is refused by name.
fn flip_graphic_layer(block: &str, tag: &str, stack: CopperStack) -> anyhow::Result<SexpEdit> {
    let node = copperpour_sexp::parse_sexp(block)?;
    let layer = copperpour_sexp::layers::graphic_layer(&node)
        .map_err(|reason| anyhow::anyhow!("{tag}: {reason}"))?;
    let (clause, flip): (_, fn(&str, CopperStack) -> anyhow::Result<String>) = if layer.solder_mask
    {
        ("layers", flip_layers_block)
    } else {
        ("layer", flip_layer_block)
    };
    let (start, end) = exactly_one_direct_child(block, tag, clause)?;
    Ok(SexpEdit::replace(
        start,
        end,
        flip(&block[start..end], stack)?,
    ))
}

fn flip_poly_block(block: &str, stack: CopperStack) -> anyhow::Result<String> {
    let (pts_start, pts_end) = exactly_one_direct_child(block, "fp_poly", "pts")?;
    let pts = &block[pts_start..pts_end];
    let mut point_edits = Vec::new();
    for (start, end, tag) in direct_children_with_tags(pts, "pts")? {
        if tag != "xy" {
            return Err(unsupported_flip(format!(
                "fp_poly contains unsupported point block '{tag}'"
            )));
        }
        let point = copperpour_sexp::parse_sexp(&pts[start..end])?;
        let x = point.get_f64(1).context("(xy ...) has an invalid X")?;
        let y = point.get_f64(2).context("(xy ...) has an invalid Y")?;
        point_edits.push(SexpEdit::replace(start, end, format_xy("xy", x, -y)));
    }
    let mirrored_pts = apply_edits(pts.to_string(), point_edits);
    Ok(apply_edits(
        block.to_string(),
        vec![
            SexpEdit::replace(pts_start, pts_end, mirrored_pts),
            flip_graphic_layer(block, "fp_poly", stack)?,
        ],
    ))
}

/// Mirror a `(point …)` of a footprint at height `root_y` about the
/// footprint's position, as `FOOTPRINT::Flip` does through `PCB_POINT::Flip`
/// (`pcbnew/pcb_point.cpp`). KiCad 10.0.9 also moves it to the other side's
/// layer. KiCad's `master` (`ba4bf2f51f`), which writes
/// [`FootprintZoneFrame::Footprint`], mirrors it in that frame and keeps its
/// layer.
fn flip_point_block(
    block: &str,
    root_y: f64,
    stack: CopperStack,
    frame: FootprintZoneFrame,
) -> anyhow::Result<String> {
    let (axis, other_side) = match frame {
        FootprintZoneFrame::Board => (root_y, true),
        FootprintZoneFrame::Footprint => (0.0, false),
    };
    let (start, end) = exactly_one_direct_child(block, "point", "at")?;
    let at = map_coordinate(&block[start..end], "at", |x, y| (x, 2.0 * axis - y))?;
    let mut edits = vec![SexpEdit::replace(start, end, at)];
    if other_side {
        let (start, end) = exactly_one_direct_child(block, "point", "layer")?;
        let layer = flip_layer_block(&block[start..end], stack)?;
        edits.push(SexpEdit::replace(start, end, layer));
    }
    Ok(apply_edits(block.to_string(), edits))
}

fn contains_descendant_tag(node: &copperpour_sexp::SexpNode, tag: &str) -> bool {
    node.children().is_some_and(|children| {
        children
            .iter()
            .any(|child| child.head() == Some(tag) || contains_descendant_tag(child, tag))
    })
}

fn flip_pad_block(block: &str, stack: CopperStack) -> anyhow::Result<String> {
    let pad = copperpour_sexp::parse_sexp(block)?;
    if pad.get(3).and_then(copperpour_sexp::SexpNode::as_str) == Some("custom") {
        return Err(unsupported_flip(
            "custom pads are not supported by closed-board footprint flipping",
        ));
    }
    // KiCad mirrors a per-layer padstack's copper entries; this does not.
    if contains_descendant_tag(&pad, "padstack") {
        return Err(unsupported_flip(
            "per-layer padstacks are not supported by closed-board footprint flipping",
        ));
    }
    for unsupported in ["offset", "rect_delta", "chamfer_ratio", "primitives"] {
        if contains_descendant_tag(&pad, unsupported) {
            return Err(unsupported_flip(format!(
                "pad geometry containing ({unsupported} ...) is not supported by closed-board footprint flipping"
            )));
        }
    }
    let (at_start, at_end) = exactly_one_direct_child(block, "pad", "at")?;
    let (x, y, angle, suffix) = at_components(&block[at_start..at_end])?;
    let (layers_start, layers_end) = exactly_one_direct_child(block, "pad", "layers")?;
    Ok(apply_edits(
        block.to_string(),
        vec![
            SexpEdit::replace(
                at_start,
                at_end,
                format_at_with_suffix(x, -y, normalize_angle(-angle), &suffix),
            ),
            SexpEdit::replace(
                layers_start,
                layers_end,
                flip_layers_block(&block[layers_start..layers_end], stack)?,
            ),
        ],
    ))
}

/// Refuse a `(model …)` whose placement a flip would have to move.
///
/// This guard applies only to the closed-board file-fallback path. An open
/// board flips through KiCad's own native `FlipItems` IPC command (10.0.6+),
/// which transforms a model's Y offset and X/Y rotation correctly, so that
/// path never reaches this function. The closed-board path directly edits
/// the `.kicad_pcb` file and leaves `(model …)` untouched, which is silently
/// wrong for any model where those are non-zero. Rather than guess the
/// transform — reproducing KiCad's own `FOOTPRINT::Flip` 3D-model math is out
/// of scope for the file fallback (issue #604) — this refuses, consistent
/// with how the rest of this path treats geometry it cannot mirror.
///
/// The cost of refusing is close to nothing. Across all **14,818** footprints
/// in KiCad 10's standard libraries that carry a `(model …)`: `offset.y` is
/// non-zero in **3**, and `rotate.x`/`rotate.y` in **none**. The three are
/// `RaspberryPi_Pico_Common_THT` (-24.13 mm, badly wrong if ignored) and two
/// sub-0.04 mm cases. The 84 footprints with a non-zero `rotate.z` are
/// unaffected either way, since a flip does not touch Z.
pub(super) fn refuse_model_a_flip_would_move(block: &str) -> anyhow::Result<()> {
    let model = copperpour_sexp::parse_sexp(block)?;
    for (tag, fields) in [("offset", ["x", "y", "z"]), ("rotate", ["x", "y", "z"])] {
        let Some(node) = model.find_all(tag).into_iter().next() else {
            continue;
        };
        let Some(xyz) = node.find_all("xyz").into_iter().next() else {
            continue;
        };
        // A flip negates offset.y, rotate.x and rotate.y; Z and offset.x ride
        // along unchanged, so a non-zero value there is not a problem.
        let moved: &[usize] = if tag == "offset" { &[2] } else { &[1, 2] };
        for &index in moved {
            let value = xyz.get_f64(index).unwrap_or(0.0);
            if value != 0.0 {
                return Err(unsupported_flip(format!(
                    "the 3D model's {tag}.{} is {value}, and a flip would have to move it; \
                     flipping this footprint would leave the model where it was",
                    fields[index - 1]
                )));
            }
        }
    }
    Ok(())
}

/// Why the closed-board flip does not mirror a valid footprint's item.
#[derive(Debug)]
struct UnsupportedFlip(String);

impl std::fmt::Display for UnsupportedFlip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UnsupportedFlip {}

fn unsupported_flip(reason: impl Into<String>) -> anyhow::Error {
    UnsupportedFlip(reason.into()).into()
}

/// Turn `footprint` over to the other side of the board about its own
/// position. `frame` is the one its board writes its `(point …)`s in
/// ([`board_zone_frame`]).
pub(super) fn flip_footprint_block(
    footprint: &str,
    stack: CopperStack,
    frame: FootprintZoneFrame,
) -> anyhow::Result<String> {
    let root = copperpour_sexp::parse_sexp(footprint)?;
    if root.head() != Some("footprint") {
        anyhow::bail!("expected a footprint root");
    }
    // KiCad 10.99 spells the root placement `(transform ...)`; children stay mirrored as before (#74).
    let (root_placement, root_y) = if root.find("transform").is_some() {
        let (start, end) = exactly_one_direct_child(footprint, "footprint", "transform")?;
        let (x, y, angle) = copperpour_sexp::board::footprint_placement(&root)?;
        let flipped = normalize_root_angle(-angle);
        let placement = super::footprint_data::format_transform(x, y, flipped);
        ((start, end, placement), y)
    } else {
        let (start, end) = exactly_one_direct_child(footprint, "footprint", "at")?;
        let (x, y, angle, suffix) = at_components(&footprint[start..end])?;
        let flipped = normalize_root_angle(-angle);
        let placement = format_at_with_suffix(x, y, flipped, &suffix);
        ((start, end, placement), y)
    };
    let (root_layer_start, root_layer_end) =
        exactly_one_direct_child(footprint, "footprint", "layer")?;
    let mut edits = vec![
        SexpEdit::replace(root_placement.0, root_placement.1, root_placement.2),
        SexpEdit::replace(
            root_layer_start,
            root_layer_end,
            flip_layer_block(&footprint[root_layer_start..root_layer_end], stack)?,
        ),
    ];

    for (start, end, tag) in direct_children_with_tags(footprint, "footprint")? {
        let block = &footprint[start..end];
        let replacement = match tag.as_str() {
            // A property with no `(at …)` carries no geometry, so there is
            // nothing to mirror and it passes through untouched.
            //
            // This is not an edge case. KiCad writes
            // `(property ki_fp_filters "R_* Resistor_*")` — a bare token, no
            // position, no layer — into every footprint it places from a
            // library: 779 of them across the 19 boards shipped in
            // `share/kicad/demos`. Requiring exactly one `(at …)` on every
            // property therefore refused practically every real board with
            // "property must contain exactly one direct (at ...) block",
            // which is what the first live run of this tool hit. The
            // synthetic fixture has only positioned properties, so nothing
            // offline could have caught it.
            "property" if !has_direct_child(block, "property", "at") => None,
            "property" | "fp_text" => Some(flip_text_block(block, &tag, stack)?),
            "fp_line" | "fp_rect" | "fp_circle" | "fp_arc" => {
                Some(flip_graphic_block(block, &tag, stack)?)
            }
            "fp_poly" => Some(flip_poly_block(block, stack)?),
            "pad" => Some(flip_pad_block(block, stack)?),
            "point" => Some(flip_point_block(block, root_y, stack, frame)?),
            "model" => {
                refuse_model_a_flip_would_move(block)?;
                None
            }
            unsupported if unsupported.starts_with("fp_") || unsupported == "zone" => {
                return Err(unsupported_flip(format!(
                    "unsupported footprint child '{unsupported}' prevents a safe closed-board flip"
                )));
            }
            _ => None,
        };
        if let Some(replacement) = replacement {
            edits.push(SexpEdit::replace(start, end, replacement));
        }
    }

    let flipped = apply_edits(footprint.to_string(), edits);
    let parsed = copperpour_sexp::parse_sexp(&flipped)?;
    if parsed.head() != Some("footprint") {
        anyhow::bail!("flip changed the footprint root");
    }
    Ok(flipped)
}

fn footprint_layer(footprint: &str) -> anyhow::Result<String> {
    let (start, end) = exactly_one_direct_child(footprint, "footprint", "layer")?;
    let layer = copperpour_sexp::parse_sexp(&footprint[start..end])?;
    layer
        .get(1)
        .and_then(copperpour_sexp::SexpNode::as_str)
        .map(str::to_string)
        .context("footprint layer has no name")
}

/// A footprint the closed-board flip may mean: its span, UUID, reference and
/// position in millimetres.
struct ClosedBoardTarget {
    span: (usize, usize),
    uuid: String,
    reference: Option<String>,
    at: (f64, f64),
    locked: bool,
}

/// The footprint to flip, chosen as the live flip chooses it
/// (`select_footprint_target` in copperpour-ipc): the one with UUID `kiid`
/// when given, so long as it still carries `reference`, otherwise the one
/// footprint carrying `reference`. `targets` are the footprints carrying
/// `reference`, or with `kiid` the ones with that UUID.
fn select_closed_board_target(
    mut targets: Vec<ClosedBoardTarget>,
    reference: &str,
    kiid: Option<&str>,
) -> Result<ClosedBoardTarget, ClosedBoardError> {
    if let Some(kiid) = kiid {
        return match targets.len() {
            0 => Err(ClosedBoardError::StaleTarget {
                target: kiid.to_string(),
                reason: format!(
                    "No placed footprint on the board has KIID '{kiid}' (expected reference \
                     '{reference}')"
                ),
            }),
            1 => match targets[0].reference.as_deref() {
                Some(observed) if observed == reference => Ok(targets.remove(0)),
                observed => Err(ClosedBoardError::StaleTarget {
                    target: kiid.to_string(),
                    reason: format!(
                        "Footprint KIID '{kiid}' currently has reference '{}', not \
                         '{reference}'",
                        observed.unwrap_or_default()
                    ),
                }),
            },
            n => Err(ClosedBoardError::Unusable(format!(
                "the board lists {n} footprints with UUID '{kiid}'"
            ))),
        };
    }
    match targets.len() {
        0 => Err(ClosedBoardError::ReferenceNotFound(reference.to_string())),
        1 => Ok(targets.remove(0)),
        count => {
            // Distinct UUIDs let the caller pick one with `kiid`; a UUID
            // missing or listed twice leaves nothing to pick by.
            targets.sort_by(|a, b| a.uuid.cmp(&b.uuid));
            let distinct = targets.windows(2).all(|pair| pair[0].uuid != pair[1].uuid);
            if !distinct || targets.iter().any(|target| target.uuid.is_empty()) {
                return Err(ClosedBoardError::ReferenceAmbiguous(reference.to_string()));
            }
            let listed: Vec<_> = targets
                .iter()
                .map(|target| {
                    format!(
                        "{} at ({:.3}, {:.3}) mm",
                        target.uuid, target.at.0, target.at.1
                    )
                })
                .collect();
            Err(ClosedBoardError::AmbiguousTarget {
                reference: reference.to_string(),
                candidates: targets.into_iter().map(|target| target.uuid).collect(),
                reason: format!(
                    "Footprint reference '{reference}' matches {count} placed footprints; pass \
                     kiid to choose one: {}",
                    listed.join(", ")
                ),
            })
        }
    }
}

pub(super) fn prepare_closed_board_footprint_side(
    content: &str,
    reference: &str,
    kiid: Option<&str>,
    target_layer: &str,
    locks: FootprintLocks,
) -> Result<(String, bool), ClosedBoardError> {
    if let Err(reason) = check_single_board_form(content) {
        return Err(ClosedBoardError::Unusable(reason.to_string()));
    }
    let mut targets = Vec::new();
    let mut layer_table = None;
    for (start, end, tag) in
        direct_children_with_tags(content, "kicad_pcb").map_err(ClosedBoardError::Io)?
    {
        if tag == "layers" && layer_table.replace(&content[start..end]).is_some() {
            return Err(ClosedBoardError::Unusable(
                "the board has more than one (layers ...) table".to_string(),
            ));
        }
        if tag != "footprint" {
            continue;
        }
        let footprint = copperpour_sexp::parse_sexp(&content[start..end])
            .map_err(|e| ClosedBoardError::Io(e.into()))?;
        // KiCad reads a footprint's `tstamp`, in older files, as its KIID too.
        let uuid = footprint
            .find_str("uuid")
            .or_else(|| footprint.find_str("tstamp"))
            .unwrap_or_default()
            .to_string();
        let footprint_ref = footprint_reference(&footprint);
        let named = match kiid {
            Some(kiid) => uuid == kiid,
            None => footprint_ref.as_deref() == Some(reference),
        };
        if named {
            let at = copperpour_sexp::board::footprint_placement(&footprint).unwrap_or_default();
            targets.push(ClosedBoardTarget {
                span: (start, end),
                uuid,
                reference: footprint_ref,
                at: (at.0, at.1),
                locked: copperpour_sexp::board::footprint_locked(&footprint),
            });
        }
    }
    let target = select_closed_board_target(targets, reference, kiid)?;
    let label = if reference.is_empty() {
        target.uuid.as_str()
    } else {
        reference
    };
    check_saved_locks(locks, [(label, target.locked)])?;
    let (start, end) = target.span;
    let block = &content[start..end];
    let current_layer = footprint_layer(block).map_err(ClosedBoardError::Io)?;
    if !matches!(current_layer.as_str(), "F.Cu" | "B.Cu") {
        return Err(ClosedBoardError::Unusable(format!(
            "footprint '{reference}' sits on root layer '{current_layer}', which is neither \
             side of the board"
        )));
    }
    if current_layer == target_layer {
        return Ok((content.to_string(), false));
    }
    // With no table, KiCad's default board has two copper layers.
    let stack = match layer_table {
        Some(table) => {
            let table =
                copperpour_sexp::parse_sexp(table).map_err(|e| ClosedBoardError::Io(e.into()))?;
            let layers = copperpour_sexp::layers::table_layers(&table);
            CopperStack::from_layer_names(layers.iter().map(|layer| layer.name.as_str()))
        }
        None => CopperStack::new(2),
    }
    .map_err(|error| ClosedBoardError::FlipBlocked(error.to_string()))?;
    let flipped = flip_footprint_block(block, stack, board_zone_frame(content));
    let flipped = flipped.map_err(|error| {
        let blocked = error.is::<UnsupportedFlip>()
            || matches!(
                error.downcast_ref(),
                Some(FlipLayerError::InnerLayerNotOnBoard { .. })
            );
        if blocked {
            ClosedBoardError::FlipBlocked(format!("footprint '{reference}': {error:#}"))
        } else {
            ClosedBoardError::Unusable(format!("{error:#}"))
        }
    })?;
    if footprint_layer(&flipped).map_err(ClosedBoardError::Io)? != target_layer {
        return Err(ClosedBoardError::Unusable(format!(
            "flipping '{reference}' did not produce target layer '{target_layer}'"
        )));
    }
    // In the board's line ending, as the placement update above (#1513).
    let updated = apply_edits(
        content.to_string(),
        vec![SexpEdit::replace(
            start,
            end,
            as_written_into(&flipped, content),
        )],
    );
    if let Err(reason) = check_single_board_form(&updated) {
        return Err(ClosedBoardError::Unusable(format!(
            "flipping '{reference}' would have produced {reason}"
        )));
    }
    Ok((updated, true))
}

pub(super) fn set_closed_board_footprint_side(
    board_path: &Path,
    reference: &str,
    kiid: Option<&str>,
    target_layer: &str,
    locks: FootprintLocks,
) -> Result<bool, ClosedBoardError> {
    let content = read_closed_board(board_path)?;
    let (updated, changed) =
        prepare_closed_board_footprint_side(&content, reference, kiid, target_layer, locks)?;
    if changed {
        persist_board_replacement(board_path, &content, &updated)
            .map_err(|e| ClosedBoardError::Io(e.into()))?;
    }
    Ok(changed)
}

/// Verify `content` is exactly one `(kicad_pcb …)` form and nothing else.
///
/// Checking only that *a* balanced block exists is too weak to back the promise
/// above: `find_balanced_block` skips whatever precedes the first paren, so
/// leading garbage would pass, as would a well-formed form that is not a board
/// at all.
pub(crate) fn check_single_board_form(content: &str) -> Result<(), String> {
    let trimmed = content.trim();
    let (start, end) = find_balanced_block(trimmed, 0)
        .ok_or_else(|| "the result is not a balanced S-expression".to_string())?;

    if start != 0 {
        return Err(format!(
            "{} bytes of content precede the opening paren",
            start
        ));
    }
    if end != trimmed.len() {
        return Err(format!(
            "{} bytes of content follow the closing paren",
            trimmed.len() - end
        ));
    }
    if !trimmed[1..].trim_start().starts_with("kicad_pcb") {
        return Err("the root expression is not (kicad_pcb …)".to_string());
    }
    Ok(())
}

/// Prefix every non-empty line with `indent`, joining them with `eol`.
pub(super) fn indent_block(block: &str, indent: &str, eol: &str) -> String {
    // `lines()` strips a trailing \r along with the \n, so rejoining with `eol`
    // re-imposes one convention on a block that may have arrived with another —
    // a CRLF library footprint going into an LF board, or the reverse.
    block
        .lines()
        .map(|l| {
            if l.trim().is_empty() {
                String::new()
            } else {
                format!("{indent}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join(eol)
}
