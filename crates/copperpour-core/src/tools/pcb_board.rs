//! `pcb_board` toolset — board setup, layers, outlines, zones, and board-level items.
//!
//! Most operations use S-expression file manipulation so they work without a running
//! KiCad instance. `get_board_info`, `get_layer_list` and `get_board_extents`
//! read through the board-source seam (`board_source`), which preserves bound
//! live query failures. Each reports which source it used —
//! the file is the last save, so it disagrees with the IPC-backed writers here
//! whenever KiCad holds unsaved edits.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::board_source::{self, BoardSource};
use crate::tools::live_board::{self, LiveBoard};
use crate::tools::sch_annotate::opt_bool;
use crate::tools::sch_hierarchy::{paper_dimensions, PAPER_SIZES};
use crate::tools::title_block_args::{self, TitleBlockUpdate};
#[cfg(test)]
use crate::tools::with_board_ipc_classified;
use crate::tools::{
    get_path, invalid_arg, opt_str_list, require_f64, require_str, ToolContext, ToolDef,
};
use copperpour_ipc::builders;
use copperpour_sexp::{
    geometry::round6,
    parser::{parse_sexp, SexpNode},
    paths::display_path,
    schematic::parse_at,
    title_block::{self, TitleBlock},
    writer::{
        apply_edits, find_block_starts, find_block_with_leading_whitespace,
        find_direct_child_blocks, new_uuid, read_consistent, SexpEdit,
    },
    SexpError,
};
use serde_json::json;
use std::path::Path;

// Build the 4 Edge.Cuts segments forming a rectangle, packed as Any for create_items.
fn rect_outline_items(x1: f64, y1: f64, x2: f64, y2: f64, w: f64) -> Vec<prost_types::Any> {
    let sides = [
        (x1, y1, x2, y1),
        (x2, y1, x2, y2),
        (x2, y2, x1, y2),
        (x1, y2, x1, y1),
    ];
    sides
        .iter()
        .map(|&(a, b, c, d)| {
            builders::pack_any(
                &builders::board_segment("Edge.Cuts", w, a, b, c, d),
                "kiapi.board.types.BoardGraphicShape",
            )
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
enum OutlinePrimitive {
    Line {
        start: (f64, f64),
        end: (f64, f64),
    },
    Arc {
        start: (f64, f64),
        mid: (f64, f64),
        end: (f64, f64),
    },
}

fn push_outline_line(primitives: &mut Vec<OutlinePrimitive>, start: (f64, f64), end: (f64, f64)) {
    if (start.0 - end.0).abs() > f64::EPSILON || (start.1 - end.1).abs() > f64::EPSILON {
        primitives.push(OutlinePrimitive::Line { start, end });
    }
}

fn rounded_rectangle_outline(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    radius: f64,
) -> Result<Vec<OutlinePrimitive>, (&'static str, String)> {
    if ![x1, y1, x2, y2, radius].into_iter().all(f64::is_finite) {
        return Err((
            "corner_radius",
            "coordinates and corner_radius must be finite".to_string(),
        ));
    }
    let (left, right) = (x1.min(x2), x1.max(x2));
    let (top, bottom) = (y1.min(y2), y1.max(y2));
    let width = right - left;
    let height = bottom - top;
    if width <= 0.0 {
        return Err(("x2", "must differ from x1".to_string()));
    }
    if height <= 0.0 {
        return Err(("y2", "must differ from y1".to_string()));
    }
    if radius < 0.0 {
        return Err(("corner_radius", "must be zero or greater".to_string()));
    }
    let maximum = width.min(height) / 2.0;
    if radius > maximum {
        return Err((
            "corner_radius",
            format!("{radius} mm exceeds half the shorter side ({maximum} mm)"),
        ));
    }

    if radius == 0.0 {
        return Ok(vec![
            OutlinePrimitive::Line {
                start: (left, top),
                end: (right, top),
            },
            OutlinePrimitive::Line {
                start: (right, top),
                end: (right, bottom),
            },
            OutlinePrimitive::Line {
                start: (right, bottom),
                end: (left, bottom),
            },
            OutlinePrimitive::Line {
                start: (left, bottom),
                end: (left, top),
            },
        ]);
    }

    let diagonal_offset = radius * (1.0 - std::f64::consts::FRAC_1_SQRT_2);
    let mut primitives = Vec::with_capacity(8);

    push_outline_line(&mut primitives, (left + radius, top), (right - radius, top));
    primitives.push(OutlinePrimitive::Arc {
        start: (right - radius, top),
        mid: (right - diagonal_offset, top + diagonal_offset),
        end: (right, top + radius),
    });
    push_outline_line(
        &mut primitives,
        (right, top + radius),
        (right, bottom - radius),
    );
    primitives.push(OutlinePrimitive::Arc {
        start: (right, bottom - radius),
        mid: (right - diagonal_offset, bottom - diagonal_offset),
        end: (right - radius, bottom),
    });
    push_outline_line(
        &mut primitives,
        (right - radius, bottom),
        (left + radius, bottom),
    );
    primitives.push(OutlinePrimitive::Arc {
        start: (left + radius, bottom),
        mid: (left + diagonal_offset, bottom - diagonal_offset),
        end: (left, bottom - radius),
    });
    push_outline_line(
        &mut primitives,
        (left, bottom - radius),
        (left, top + radius),
    );
    primitives.push(OutlinePrimitive::Arc {
        start: (left, top + radius),
        mid: (left + diagonal_offset, top + diagonal_offset),
        end: (left + radius, top),
    });
    Ok(primitives)
}

fn outline_items(primitives: &[OutlinePrimitive], width: f64) -> Vec<prost_types::Any> {
    primitives
        .iter()
        .map(|primitive| {
            let shape = match primitive {
                OutlinePrimitive::Line { start, end } => {
                    builders::board_segment("Edge.Cuts", width, start.0, start.1, end.0, end.1)
                }
                OutlinePrimitive::Arc { start, mid, end } => builders::board_arc(
                    "Edge.Cuts",
                    width,
                    start.0,
                    start.1,
                    mid.0,
                    mid.1,
                    end.0,
                    end.1,
                ),
            };
            builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
        })
        .collect()
}

/// What a board-mutating tool should do after its IPC attempt.
pub(crate) enum BoardWrite<T = ()> {
    /// KiCAD applied the change; report `"source": "ipc"`. Carries whatever the
    /// IPC call returned, for tools that echo it back — the placed footprint,
    /// for instance.
    Ipc(T),
    /// No live KiCad is holding this board and it was not observed live
    /// during the current server session; proceed with the S-expression path.
    /// Carries *why*, because the caller's user has a different next move for
    /// each — start KiCad, or open this board in the one already running.
    File(NoLiveBoard),
    /// KiCAD answered and refused. The caller must return this result and must
    /// NOT touch the file.
    Refused(CallToolResult),
}

/// Why no live KiCad took the write, for the callers that say so.
#[derive(Debug)]
pub(crate) enum NoLiveBoard {
    /// The request never reached KiCad.
    Unreachable,
    /// KiCad answered and holds another project, or none. Carries that
    /// answer, which names the boards it does hold.
    NotOpen(String),
}

impl NoLiveBoard {
    /// The premise sentence an IPC-only tool leads its refusal with.
    pub(crate) fn premise(&self) -> String {
        match self {
            Self::Unreachable => "KiCad IPC is unreachable.".to_string(),
            Self::NotOpen(answer) => format!("KiCad is reachable but {answer}."),
        }
    }

    /// Stable machine-readable evidence for why a direct file edit was allowed.
    pub(crate) fn evidence(&self) -> serde_json::Value {
        match self {
            Self::Unreachable => json!({
                "kind": "transport_unreachable",
                "message": "KiCad IPC is unreachable and no exact-board sibling lock was present."
            }),
            Self::NotOpen(answer) => json!({
                "kind": "board_not_open",
                "message": answer
            }),
        }
    }

    /// User-facing warning derived from the same classification that unlocked
    /// the file path. Do not collapse these cases: their recovery steps differ.
    pub(crate) fn warning(&self) -> String {
        let observed = match self {
            Self::Unreachable => {
                "KiCad IPC was unreachable, so Copperpour could not contact a live editor; no exact-board sibling lock was present.".to_string()
            }
            Self::NotOpen(answer) => format!("KiCad was reachable, and {answer}"),
        };
        format!(
            "{observed} This board has not been observed live during the current Copperpour server \
             session, so Copperpour edited the saved board file directly. If KiCad crashed or was \
             force-quit before this server started, reconcile any unsaved work before relying on \
             this change. Reload the file in KiCad before editing it there."
        )
    }
}

/// Run `f` over IPC against the board named by `board_path`, deciding what the
/// caller may do next.
///
/// Two failure modes that used to look alike are kept apart here, both of which
/// silently corrupted work before:
///
/// * The board reached over IPC is whichever one KiCAD has open, so a request
///   naming a *different* board would edit the wrong one — `ensure_board_is_active`
///   rejects that up front (issue: `add_board_outline` writing into the open board).
/// * A file-only edit is invisible to a KiCAD holding this board open and is
///   discarded by its next save. So the fallback gate is the typed transport
///   classification, never a text match. A KiCad that answers — even with an
///   error — fails closed unless it proves this board is not open. An unreachable
///   transport permits the file path when this server has never observed the
///   board live, or when a previously observed exact-board lock has vanished
///   after a clean editor close.
/// * A reachable KiCAD that does not hold this board is a third answer, not a
///   refusal: it has no unsaved state for a board it never opened, so the file
///   is authoritative and the edit proceeds there.
pub(crate) async fn attempt_ipc_write<T, F>(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    what: &str,
    f: F,
) -> anyhow::Result<BoardWrite<T>>
where
    T: Send + 'static,
    F: FnOnce(&copperpour_ipc::client::KiCadIpcClient) -> anyhow::Result<T> + Send + 'static,
{
    attempt_ipc_write_in(ctx, board_path, what, move |client, _| f(client)).await
}

/// The refusal for a write that reached KiCad's project manager with no PCB
/// editor open (#83): what was observed, and how to get the write through.
///
/// It offers only the PCB Editor. Quitting KiCad is not offered: the
/// live-only writers (`update_footprints_from_library`,
/// `update_pcb_from_schematic`, `repair_corrupted_footprints`) never edit the
/// file, and a board this session saw live is refused on the file path too.
fn no_pcb_editor_write_refusal(what: &str) -> String {
    format!(
        "The {what} was not written: KiCad is running but {}. The board file was not \
         modified. Open this board in the PCB Editor and retry.",
        crate::tools::BoardEditorAbsence::NoPcbEditor.observed()
    )
}

/// As [`attempt_ipc_write`], handing `f` the document KiCad identified as
/// the requested board, for commands that name their document.
pub(crate) async fn attempt_ipc_write_in<T, F>(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    what: &str,
    f: F,
) -> anyhow::Result<BoardWrite<T>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
{
    write_through_gate(ctx, board_path, what, |_| None, f).await
}

/// As [`attempt_ipc_write_in`], for a write whose `f` can refuse a request
/// itself ([`copperpour_ipc::PreflightRefusal`]): `kind_of` gives that
/// refusal the structured kind a client matches, naming the tool's own
/// argument (#240).
pub(crate) async fn attempt_ipc_write_naming<T, F, K>(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    what: &str,
    kind_of: K,
    f: F,
) -> anyhow::Result<BoardWrite<T>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
    K: FnOnce(&copperpour_ipc::PreflightRefusal) -> ToolErrorKind + Send,
{
    write_through_gate(ctx, board_path, what, |refusal| Some(kind_of(refusal)), f).await
}

async fn write_through_gate<T, F, K>(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    what: &str,
    kind_of: K,
    f: F,
) -> anyhow::Result<BoardWrite<T>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
    K: FnOnce(&copperpour_ipc::PreflightRefusal) -> Option<ToolErrorKind> + Send,
{
    Ok(match live_board::observe(ctx, board_path, f).await? {
        LiveBoard::Answered(value) => BoardWrite::Ipc(value),
        // Copperpour refused the write itself, and KiCad kept nothing of it:
        // not a rejection, so not worded as KiCad's (#240).
        LiveBoard::Preflight(refusal) => {
            let kind = kind_of(&refusal);
            BoardWrite::Refused(preflight_refusal_result(what, &refusal, kind))
        }
        LiveBoard::Recovered(message) => {
            BoardWrite::Refused(crate::tools::ipc_recovered_result(&message))
        }
        LiveBoard::Uncertain(message) => {
            BoardWrite::Refused(crate::tools::ipc_uncertain_result(&message))
        }
        LiveBoard::Malformed(message) => {
            BoardWrite::Refused(crate::tools::malformed_reply_result(&message))
        }
        LiveBoard::ItemRejected(failure) => {
            BoardWrite::Refused(crate::tools::ipc_failure_result(failure))
        }
        // An endpoint that served no board still refuses, as a rejection
        // does. Whether a write should instead treat a proven-absent editor
        // as permission is mixelpixx/Konnect#577's question, not this one's. Only the
        // explanation differs: with no PCB editor behind the endpoint, no
        // editor can be holding this board, so the refusal says what was
        // observed instead of claiming one might (#83).
        LiveBoard::Unserved {
            absence: crate::tools::BoardEditorAbsence::NoPcbEditor,
            message,
            ..
        } => BoardWrite::Refused(CallToolResult::error_kind_with_recovery(
            ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: message.clone(),
            },
            no_pcb_editor_write_refusal(what),
            super::ipc_recovery::for_board_editor_absence(
                crate::tools::BoardEditorAbsence::NoPcbEditor,
                &message,
            ),
        )),
        LiveBoard::Rejected { message, status } => {
            let what_failed = if status.is_some() {
                format!("KiCAD rejected the {what} over IPC: {message}. The board file was not modified — KiCAD is reachable and may hold this board open")
            } else {
                format!("The live {what} failed: {message}. The board file was not modified — KiCad may hold this board open")
            };
            let recovery =
                super::ipc_recovery::for_ipc_failure(&copperpour_ipc::IpcFailure::Rejected {
                    message: message.clone(),
                    status,
                });
            BoardWrite::Refused(CallToolResult::error_kind_with_recovery(
                ToolErrorKind::HandlerError { reason: message },
                format!(
                    "{what_failed}, so editing the file directly could be silently overwritten."
                ),
                recovery,
            ))
        }
        LiveBoard::Unserved {
            absence, message, ..
        } => BoardWrite::Refused(CallToolResult::error_kind_with_recovery(
            ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: message.clone(),
            },
            format!(
                "The live {what} failed: {message}. The board file was not modified — KiCad may \
                 hold this board open, so editing the file directly could be silently overwritten."
            ),
            super::ipc_recovery::for_board_editor_absence(absence, &message),
        )),
        LiveBoard::NotOpen { message, .. } => BoardWrite::File(NoLiveBoard::NotOpen(message)),
        LiveBoard::Unresolved(error) => {
            BoardWrite::Refused(crate::tools::ipc_target_error_result(&error))
        }
        // A lock outranks the never-reached verdict: it is persistent evidence
        // that an editor may hold newer state even where no IPC session ever did.
        LiveBoard::NeverReached { .. } => match board_lock_refusal(board_path) {
            Some(refusal) => BoardWrite::Refused(refusal),
            None => BoardWrite::File(NoLiveBoard::Unreachable),
        },
        // A lock outranks this verdict too, but only when the transport is
        // what went away: it is then the more specific evidence, and
        // `reason` is machine-readable, so which one a client sees must not
        // depend on how the arms were folded.
        LiveBoard::LostAfterObservation {
            situation,
            ipc_unreachable,
        } => BoardWrite::Refused(lost_board_refusal(board_path, situation, ipc_unreachable)),
    })
}

/// The result for a refusal Copperpour made inside a live write, before
/// KiCad kept any of it: worded as Copperpour's own, never as KiCad's
/// rejection, and with `kind` when the tool names the argument it is about.
pub(crate) fn preflight_refusal_result(
    what: &str,
    refusal: &copperpour_ipc::PreflightRefusal,
    kind: Option<ToolErrorKind>,
) -> CallToolResult {
    let message = format!(
        "The {what} was not written: {}. The board file was not modified.",
        refusal.reason
    );
    let kind =
        kind.unwrap_or_else(|| preflight_refusal_kind(what, refusal, |_, field| field.to_string()));
    if refusal.kicad_status.is_some() {
        CallToolResult::error_kind_with_recovery(
            kind,
            message,
            super::ipc_recovery::for_preflight_refusal(refusal),
        )
    } else {
        CallToolResult::error_kind(kind, message)
    }
}

/// The statuses KiCad answers before it handles a command at all: `AS_BUSY`
/// while a modal dialog, an interactive tool or a zone refill holds the
/// editor, `AS_NOT_READY` while KiCad starts.
pub(crate) const UNREADY_STATUSES: [&str; 2] = ["AS_BUSY", "AS_NOT_READY"];

/// Why KiCad cannot take requests, and what the caller does about it, for one
/// of [`UNREADY_STATUSES`].
pub(crate) fn unready(status: &str) -> (&'static str, &'static str) {
    if status == "AS_BUSY" {
        (
            "KiCad is busy",
            "Finish the dialog, tool or zone fill that holds it, then retry.",
        )
    } else {
        (
            "KiCad is not ready",
            "Wait until it has started, closing any startup dialog, then retry.",
        )
    }
}

/// The structured kind of a [`copperpour_ipc::PreflightRefusal`] made inside
/// `tool`. `argument(reference, name)` is the tool's own name for argument
/// `name` (`rotation` or `reference`) of the footprint `reference`, such as
/// `placements[1].rotation`. A refusal with no argument at fault names the
/// tool instead.
pub(crate) fn preflight_refusal_kind(
    tool: &str,
    refusal: &copperpour_ipc::PreflightRefusal,
    argument: impl Fn(&str, &str) -> String,
) -> ToolErrorKind {
    use copperpour_ipc::PreflightCause;
    let invalid = |field: String| ToolErrorKind::InvalidArgument {
        field,
        reason: refusal.reason.clone(),
    };
    match &refusal.cause {
        PreflightCause::Rotation { reference } => invalid(argument(reference, "rotation")),
        PreflightCause::MissingReferences { references } => invalid(argument(
            references.first().map_or("", String::as_str),
            "reference",
        )),
        PreflightCause::DuplicateReference { reference } => {
            invalid(argument(reference, "reference"))
        }
        // The footprint is a valid argument: Copperpour cannot carry one of
        // its items, as `set_active_layer` reports what it cannot do.
        PreflightCause::UnsupportedItem { .. } => ToolErrorKind::UnsupportedCapability {
            capability: tool.to_string(),
            kicad_version: None,
        },
        PreflightCause::CheckIncomplete => ToolErrorKind::PlanBlocked {
            operation: tool.to_string(),
            reasons: vec![refusal.reason.clone()],
        },
    }
}

/// A board observed live and now out of reach. When the transport is what
/// went away, a sibling lock is the more specific evidence and names itself in
/// `reason` — which is machine-readable, so which one a client sees must not
/// depend on how the gate folded its arms.
fn lost_board_refusal(
    board_path: &std::path::Path,
    situation: &str,
    ipc_unreachable: bool,
) -> CallToolResult {
    ipc_unreachable
        .then(|| board_lock_refusal(board_path))
        .flatten()
        .unwrap_or_else(|| {
            unsafe_file_fallback(board_path, live_board::PREVIOUSLY_OBSERVED_LIVE, situation)
        })
}

/// The refusal both write gates share. `reason` is stable machine-readable
/// evidence; `situation` explains that evidence and the recovery boundary to
/// a person.
fn unsafe_file_fallback(
    board_path: &std::path::Path,
    reason: &str,
    situation: &str,
) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::UnsafeFileFallback {
            path: board_path.display().to_string(),
            reason: reason.to_string(),
        },
        format!(
            "{situation} The saved board file may be older than unsaved editor state, so \
             Copperpour did not modify it. Reopen or recover the board in KiCad, reconcile it, \
             and save the authoritative state. If KiCad was deliberately closed cleanly, \
             restart Copperpour only after confirming that the saved file is authoritative."
        ),
    )
}

/// Apply `edits` to `content` and replace `board_path` with the result only
/// while it still holds `content`, the bytes the edits were built from. A
/// board that KiCad's autosave, an editor or another call saved in between is
/// refused as `conflict` instead of being overwritten with an edit of the
/// older read.
pub(crate) fn write_board_edits(
    board_path: &Path,
    operation: &str,
    content: String,
    edits: Vec<SexpEdit>,
) -> anyhow::Result<Option<CallToolResult>> {
    let next = apply_edits(content.clone(), edits);
    crate::tools::replace_if_unchanged(board_path, "board", operation, &content, next)
}

/// Replace a board's project file with `project` only while it still holds
/// `read`, the text it was parsed from (#153), so a project file that KiCad,
/// another call or another server rewrote in between is not put back.
///
/// KiCad's project lock is asked again here, at the write: a KiCad that
/// opened the project after the caller's check leaves the bytes unchanged,
/// and would revert the write on its next save (#804).
pub(crate) fn write_project_if_unchanged(
    project_path: &Path,
    operation: &str,
    read: &str,
    project: &serde_json::Value,
) -> anyhow::Result<Option<CallToolResult>> {
    if let Some(refusal) = refuse_if_project_locked_by_kicad(project_path, "change") {
        return Ok(Some(refusal));
    }
    // KiCad's own writer emits 2-space-indented JSON with alphabetical keys;
    // serde_json's pretty printer matches both, so the diff stays minimal.
    let next = format!("{}\n", serde_json::to_string_pretty(project)?);
    crate::tools::replace_if_unchanged(project_path, "project file", operation, read, next)
}

/// A KiCad sibling lock is persistent evidence that the saved board may not be
/// authoritative even when this server has never reached the editor. Lock
/// contents do not prove process ownership or freshness, so both an observed
/// lock and an inspection failure veto the unreachable-IPC file fallback.
pub(super) fn board_lock_refusal(board_path: &std::path::Path) -> Option<CallToolResult> {
    board_lock_refusal_from(board_path, live_board::editor_lock(board_path))
}

fn board_lock_refusal_from(
    board_path: &std::path::Path,
    observed: live_board::EditorLock,
) -> Option<CallToolResult> {
    match observed {
        live_board::EditorLock::Absent => None,
        live_board::EditorLock::Present(lock_path) => Some(unsafe_file_fallback(
            board_path,
            "kicad_lock_present",
            &format!(
                "KiCad sibling lock '{}' is present; its contents cannot prove whether an editor \
                 still owns newer in-memory state.",
                display_path(&lock_path)
            ),
        )),
        live_board::EditorLock::Unreadable(lock_path, error) => Some(unsafe_file_fallback(
            board_path,
            "kicad_lock_unreadable",
            &format!(
                "KiCad sibling lock '{}' could not be inspected ({error}); its absence cannot be \
                 established.",
                display_path(&lock_path)
            ),
        )),
    }
}

/// Refuse a write to a board's project file while a KiCad program holds the
/// project (#804).
///
/// pcbnew, Eeschema and the project manager each create
/// `~<project>.kicad_pro.lck` beside the project, and pcbnew and Eeschema
/// rewrite the project file from their own copy when they save, so a change
/// written while one of them holds it is reported and then reverted.
/// [`refuse_if_board_open_in_kicad`] cannot see Eeschema, which holds no
/// board. The lock does not say which program holds it, so every lock
/// refuses: telling the project manager's lock from an editor's would take
/// process inspection. A lock that cannot be inspected refuses too.
pub(crate) fn refuse_if_project_locked_by_kicad(
    project_path: &std::path::Path,
    what: &str,
) -> Option<CallToolResult> {
    project_lock_refusal_from(project_path, what, live_board::project_lock(project_path))
}

fn project_lock_refusal_from(
    project_path: &std::path::Path,
    what: &str,
    observed: live_board::EditorLock,
) -> Option<CallToolResult> {
    let (reason, situation) = match observed {
        live_board::EditorLock::Absent => return None,
        live_board::EditorLock::Present(lock_path) => (
            "kicad_project_lock_present",
            format!(
                "KiCad's project lock '{}' is present, so a KiCad program holds this project.",
                display_path(&lock_path)
            ),
        ),
        live_board::EditorLock::Unreadable(lock_path, error) => (
            "kicad_project_lock_unreadable",
            format!(
                "KiCad's project lock '{}' could not be inspected ({error}), so a KiCad program \
                 holding this project cannot be ruled out.",
                display_path(&lock_path)
            ),
        ),
    };
    Some(CallToolResult::error_kind(
        ToolErrorKind::UnsafeFileFallback {
            path: project_path.display().to_string(),
            reason: reason.to_string(),
        },
        format!(
            "{situation} pcbnew and Eeschema rewrite the project file from their own copy when \
             they save, so a {what} written to it now would be reverted. Copperpour did not modify \
             the project file. Close the project in KiCad, or make the change there, and retry. \
             If no KiCad program has this project open, the lock was left behind by a crash: \
             delete it and retry."
        ),
    ))
}

/// Refuse a direct file edit when KiCAD is reachable AND holds this very
/// board open: pcbnew saves from its in-memory state, so the file edit would
/// be silently discarded on its next save — success reported, nothing kept
/// (#192). For tools with no IPC implementation this guard is the honest
/// alternative to [`attempt_ipc_write`]'s fallback. A reachable KiCAD holding
/// a *different* board (or none) does not interfere with this file. An
/// unreachable transport also proceeds after shared board-session evidence
/// proves a clean close of this previously observed board.
pub(crate) async fn refuse_if_board_open_in_kicad(
    ctx: &ToolContext,
    board_path: &std::path::Path,
    what: &str,
) -> anyhow::Result<Option<CallToolResult>> {
    Ok(
        match live_board::observe(ctx, board_path, |_, _| Ok(())).await? {
            LiveBoard::Answered(()) => Some(CallToolResult::error_kind(
                ToolErrorKind::Conflict {
                    paths: vec![board_path.display().to_string()],
                },
                format!(
                    "KiCAD currently holds this board open, and a {what} written to the file would \
                     be discarded by KiCAD's next save. Close the board in KiCAD (or make the edit \
                     there) and retry — this tool has no IPC path for a live board yet."
                ),
            )),
            // KiCad answered at all, so it may hold this board; a rejection is
            // not the proof of absence this guard needs, and it is not proof of
            // presence either. It refuses nothing.
            //
            // An endpoint that served no board lands here for the same reason
            // it does in `attempt_ipc_write`: preserved as it was before those
            // cases had names, not decided. These two gates disagree about what
            // it permits, and that disagreement is #577's to settle.
            LiveBoard::Rejected { .. }
            | LiveBoard::Preflight(_)
            | LiveBoard::Unserved { .. }
            | LiveBoard::NotOpen { .. } => None,
            LiveBoard::Uncertain(message) => Some(crate::tools::ipc_uncertain_result(&message)),
            LiveBoard::Malformed(message) => Some(crate::tools::malformed_reply_result(&message)),
            LiveBoard::ItemRejected(
                failure @ copperpour_ipc::IpcFailure::ItemRejected {
                    rollback: copperpour_ipc::client::ItemRejectionRollback::Unconfirmed,
                    ..
                },
            ) => Some(crate::tools::ipc_failure_result(failure)),
            LiveBoard::ItemRejected(_) => None,
            LiveBoard::Recovered(message) => Some(crate::tools::ipc_recovered_result(&message)),
            LiveBoard::Unresolved(error) => Some(crate::tools::ipc_target_error_result(&error)),
            LiveBoard::NeverReached { .. } => board_lock_refusal(board_path),
            LiveBoard::LostAfterObservation {
                situation,
                ipc_unreachable,
            } => Some(lost_board_refusal(board_path, situation, ipc_unreachable)),
        },
    )
}

// ─── Zone construction, shared by `add_zone` and its `add_copper_pour` alias ──

/// KiCad's own defaults for a freshly drawn zone. Shared by both tools so the
/// two cannot hand out different copper for the same request — they used to
/// disagree on `min_width` (0.2 vs 0.25).
pub(crate) const DEFAULT_ZONE_CLEARANCE_MM: f64 = 0.2;
pub(crate) const DEFAULT_ZONE_MIN_WIDTH_MM: f64 = 0.2;

/// Warning for a board operation that has no live IPC implementation. Its
/// preflight established only that no live KiCad is holding this board.
pub(crate) const FILE_ONLY_EDIT_WARNING: &str =
    "No live KiCad is holding this board, and it has not been observed live during the current \
     Copperpour server session, and no KiCad sibling lock was present, so Copperpour edited the saved \
     board file directly. If KiCad crashed or was force-quit before this server started without \
     leaving a lock, reconcile any unsaved work before relying on this change. Reload the file in \
     KiCad before editing it there.";

/// The `pad_connection` argument in both the representations it needs: the IPC
/// enum and the token KiCad's `(connect_pads …)` takes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PadConnection {
    Solid,
    Thermal,
    /// Thermal reliefs on plated through-hole pads, other pads solid
    /// (KiCad 10.0.8 `pcbnew/drc/drc_engine.cpp:989-1007`).
    ThermalPth,
    None,
}

impl PadConnection {
    /// `thermal` is KiCad's default for a new zone, so it is ours.
    fn parse(value: Option<&str>) -> Result<Self, String> {
        match value.unwrap_or("thermal") {
            "solid" => Ok(Self::Solid),
            "thermal" => Ok(Self::Thermal),
            "thermal_pth" => Ok(Self::ThermalPth),
            "none" => Ok(Self::None),
            other => Err(format!(
                "Unknown pad_connection '{other}'. Expected 'solid', 'thermal', 'thermal_pth' or 'none'."
            )),
        }
    }

    fn as_ipc(self) -> copperpour_ipc::gen::kiapi::board::types::ZoneConnectionStyle {
        use copperpour_ipc::gen::kiapi::board::types::ZoneConnectionStyle;
        match self {
            Self::Solid => ZoneConnectionStyle::ZcsFull,
            Self::Thermal => ZoneConnectionStyle::ZcsThermal,
            Self::ThermalPth => ZoneConnectionStyle::ZcsPthThermal,
            Self::None => ZoneConnectionStyle::ZcsNone,
        }
    }

    /// The connection KiCad reports for a zone over IPC; `None` for one this
    /// tool does not name, such as `ZCS_INHERITED`.
    pub(crate) fn from_ipc(value: i32) -> Option<Self> {
        use copperpour_ipc::gen::kiapi::board::types::ZoneConnectionStyle;
        match ZoneConnectionStyle::try_from(value).ok()? {
            ZoneConnectionStyle::ZcsFull => Some(Self::Solid),
            ZoneConnectionStyle::ZcsThermal => Some(Self::Thermal),
            ZoneConnectionStyle::ZcsPthThermal => Some(Self::ThermalPth),
            ZoneConnectionStyle::ZcsNone => Some(Self::None),
            _ => None,
        }
    }

    /// The token between `connect_pads` and its `(clearance …)`. Thermal is
    /// spelled by writing nothing at all — that is how the file format says
    /// "the default".
    fn sexp_token(self) -> &'static str {
        match self {
            Self::Solid => " yes",
            Self::Thermal => "",
            Self::ThermalPth => " thru_hole_only",
            Self::None => " no",
        }
    }

    /// The connection a saved `(connect_pads …)` gives, read as KiCad 10.0.8's
    /// parser reads it: no token is thermal (`pcb_io_kicad_sexpr_parser.cpp:8012`,
    /// `:8086-8116`). `None` for a token it does not take.
    pub(crate) fn from_sexp_token(token: Option<&str>) -> Option<Self> {
        match token {
            None => Some(Self::Thermal),
            Some("yes") => Some(Self::Solid),
            Some("thru_hole_only") => Some(Self::ThermalPth),
            Some("no") => Some(Self::None),
            Some(_) => None,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Solid => "solid",
            Self::Thermal => "thermal",
            Self::ThermalPth => "thermal_pth",
            Self::None => "none",
        }
    }
}

/// The `island_removal` argument: which isolated islands of a zone's fill
/// KiCad removes (`ISLAND_REMOVAL_MODE`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum IslandRemoval {
    Always,
    Never,
    /// Those smaller than the zone's minimum island area.
    Area,
}

impl IslandRemoval {
    /// `always` is KiCad's default for a new zone (`zone_settings.cpp:81`), so
    /// it is ours.
    fn parse(value: &serde_json::Value) -> Result<Self, CallToolResult> {
        match value {
            serde_json::Value::Null => Ok(Self::Always),
            serde_json::Value::String(name) => match name.as_str() {
                "always" => Ok(Self::Always),
                "never" => Ok(Self::Never),
                "area" => Ok(Self::Area),
                other => Err(invalid_arg(
                    "island_removal",
                    &format!("unknown value '{other}'; expected 'always', 'never' or 'area'"),
                )),
            },
            _ => Err(invalid_arg(
                "island_removal",
                "must be 'always', 'never' or 'area'",
            )),
        }
    }

    fn as_ipc(self) -> copperpour_ipc::gen::kiapi::board::types::IslandRemovalMode {
        use copperpour_ipc::gen::kiapi::board::types::IslandRemovalMode;
        match self {
            Self::Always => IslandRemovalMode::IrmAlways,
            Self::Never => IslandRemovalMode::IrmNever,
            Self::Area => IslandRemovalMode::IrmArea,
        }
    }

    /// The mode KiCad reports for a zone over IPC; `None` for `IRM_UNKNOWN`.
    pub(crate) fn from_ipc(value: i32) -> Option<Self> {
        use copperpour_ipc::gen::kiapi::board::types::IslandRemovalMode;
        match IslandRemovalMode::try_from(value).ok()? {
            IslandRemovalMode::IrmAlways => Some(Self::Always),
            IslandRemovalMode::IrmNever => Some(Self::Never),
            IslandRemovalMode::IrmArea => Some(Self::Area),
            IslandRemovalMode::IrmUnknown => None,
        }
    }

    /// `(island_removal_mode N)`: `ISLAND_REMOVAL_MODE`'s value.
    fn file_mode(self) -> u8 {
        match self {
            Self::Always => 0,
            Self::Never => 1,
            Self::Area => 2,
        }
    }

    /// The mode a saved `(island_removal_mode N)` gives, read as KiCad 10.0.8's
    /// parser reads it: a value it does not take leaves `always`
    /// (`pcb_io_kicad_sexpr_parser.cpp:8006-8007`, `:8262-8269`).
    pub(crate) fn from_file_mode(mode: i64) -> Self {
        match mode {
            1 => Self::Never,
            2 => Self::Area,
            _ => Self::Always,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Never => "never",
            Self::Area => "area",
        }
    }
}

/// KiCad's minimum island area for a new zone, in mm² (`zone_settings.cpp:82`).
pub(crate) const DEFAULT_MIN_ISLAND_AREA_MM2: f64 = 10.0;

/// The largest island area a KiCad board file holds, in mm²: KiCad 10.0.8
/// reads `(island_area_min …)` as an `int` of mm² × 10⁶, clamped at
/// `INT_MAX - 10` (`pcb_io_kicad_sexpr_parser.cpp:94`, `:217-227`, `:8271-8276`).
pub(crate) const MAX_MIN_ISLAND_AREA_MM2: f64 = (i32::MAX - 10) as f64 / 1_000_000.0;

/// A zone's thermal relief and island removal, as `add_zone`'s arguments give
/// them, KiCad's defaults for those left out, a spoke no narrower than
/// `min_width`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ZoneFill {
    thermal_gap: f64,
    thermal_spoke_width: f64,
    islands: IslandRemoval,
    /// Only with [`IslandRemoval::Area`].
    min_island_area_mm2: Option<f64>,
}

impl ZoneFill {
    fn from_args(args: &serde_json::Value, min_width: f64) -> Result<Self, CallToolResult> {
        let thermal_gap = optional_positive_mm(args, "thermal_gap")?
            .unwrap_or(copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM);
        // KiCad's fill draws no spoke narrower than the zone's minimum width
        // (`zone_filler.cpp:3499-3501`). A spoke width left out is at least
        // min_width, as KiCad raises a pad's own spoke width to it
        // (`drc_engine.cpp:1264-1272`); one given narrower is refused, as
        // KiCad's zone dialog refuses it (`panel_zone_properties.cpp:418-422`).
        let thermal_spoke_width = match optional_positive_mm(args, "thermal_spoke_width")? {
            None => copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM.max(min_width),
            Some(width)
                if copperpour_ipc::builders::mm_to_nm(width)
                    < copperpour_ipc::builders::mm_to_nm(min_width) =>
            {
                return Err(invalid_arg(
                    "thermal_spoke_width",
                    &format!(
                        "{width} mm is narrower than min_width ({min_width} mm); KiCad's fill \
                         draws no spoke narrower than a zone's minimum width. Pass a \
                         thermal_spoke_width of at least min_width."
                    ),
                ));
            }
            Some(width) => width,
        };
        let islands = IslandRemoval::parse(&args["island_removal"])?;
        let area = match &args["min_island_area_mm2"] {
            serde_json::Value::Null => None,
            value => match value.as_f64().filter(|area| area.is_finite()) {
                Some(area) if (0.0..=MAX_MIN_ISLAND_AREA_MM2).contains(&area) => Some(area),
                _ => {
                    return Err(invalid_arg(
                        "min_island_area_mm2",
                        &format!(
                            "must be a number of mm² from 0 to {MAX_MIN_ISLAND_AREA_MM2}, the \
                             largest island area a KiCad board file holds"
                        ),
                    ))
                }
            },
        };
        let min_island_area_mm2 = match (islands, area) {
            (IslandRemoval::Area, area) => Some(area.unwrap_or(DEFAULT_MIN_ISLAND_AREA_MM2)),
            (_, None) => None,
            (_, Some(_)) => {
                return Err(invalid_arg(
                    "min_island_area_mm2",
                    "applies only with island_removal 'area'",
                ))
            }
        };
        Ok(Self {
            thermal_gap,
            thermal_spoke_width,
            islands,
            min_island_area_mm2,
        })
    }

    /// The tokens KiCad 10.0.8 writes inside a zone's `(fill …)` after its
    /// fill state, in its order (`pcb_io_kicad_sexpr.cpp:3000-3033`).
    fn sexp(&self) -> String {
        let area = match self.min_island_area_mm2 {
            Some(area) => format!(" (island_area_min {area})"),
            None => String::new(),
        };
        format!(
            "(thermal_gap {}) (thermal_bridge_width {}) (island_removal_mode {}){area}",
            self.thermal_gap,
            self.thermal_spoke_width,
            self.islands.file_mode()
        )
    }
}

/// The JSON schema both zone tools advertise. One definition so `add_zone` and
/// `add_copper_pour` cannot drift apart again.
pub(crate) fn zone_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "board":      { "type": "string", "description": "Path to the .kicad_pcb file" },
            "net_name":   { "type": "string", "description": "Net name (e.g. 'GND')" },
            "layer":      { "type": "string", "description": "Copper layer (e.g. 'F.Cu')" },
            "points": {
                "type": "array",
                "description": "Polygon vertices as [{x, y}], in mm",
                "items": { "type": "object", "properties": { "x": { "type": "number" }, "y": { "type": "number" } }, "required": ["x", "y"] }
            },
            "clearance":  { "type": "number", "description": "Zone clearance in mm", "default": DEFAULT_ZONE_CLEARANCE_MM },
            "min_width":  { "type": "number", "description": "Minimum fill width in mm", "default": DEFAULT_ZONE_MIN_WIDTH_MM },
            "name":       { "type": "string", "description": "Optional zone name, as shown in pcbnew's zone properties" },
            "priority":   { "type": "integer", "description": "Higher priority wins where zones overlap", "default": 0, "minimum": 0 },
            "pad_connection": {
                "type": "string",
                "description": "How the pour attaches to pads on its net; 'thermal_pth' gives plated through-hole pads thermal reliefs and other pads solid copper",
                "enum": ["solid", "thermal", "thermal_pth", "none"],
                "default": "thermal"
            },
            "thermal_gap": { "type": "number", "description": "Gap between a pad and the pour round its thermal relief, in mm", "default": copperpour_ipc::builders::ZONE_THERMAL_RELIEF_MM, "exclusiveMinimum": 0 },
            "thermal_spoke_width": { "type": "number", "description": "Width of thermal relief spokes in mm, at least min_width: KiCad's fill draws no narrower spoke. Left out, 0.5 or min_width if wider", "exclusiveMinimum": 0 },
            "island_removal": {
                "type": "string",
                "description": "Which isolated islands of the fill KiCad removes: all, none, or those smaller than min_island_area_mm2",
                "enum": ["always", "never", "area"],
                "default": "always"
            },
            "min_island_area_mm2": { "type": "number", "description": "With island_removal 'area' only, the smallest island kept, in mm²; 10 if left out", "minimum": 0, "maximum": MAX_MIN_ISLAND_AREA_MM2 }
        },
        "required": ["board", "net_name", "layer", "points"]
    })
}

// ─── Board graphics ───────────────────────────────────────────────────────────

/// The graphic kinds `delete_graphics` names, in the vocabulary both the live
/// and the file reader answer in.
///
/// `shape` is the live path's fallback for a shape KiCad sends with no
/// geometry (`copperpour_ipc::client::shape_kind_and_origin`); it is in the list
/// so that everything the tool can *report* is also something a `types` filter
/// can *select* — otherwise such an item would be undeletable by kind.
const GRAPHIC_KINDS: [&str; 10] = [
    "line",
    "rect",
    "arc",
    "circle",
    "poly",
    "curve",
    "shape",
    "text",
    "textbox",
    "dimension",
];

/// The kind name for a board file's top-level graphic block, or `None` for
/// anything that is not a graphic — footprints, zones, tracks, the setup
/// block. `(image …)` is deliberately absent: KiCad 10's `ReferenceImage`
/// message is an empty placeholder, so the live path cannot see one and
/// deleting it from the file only would make the two paths disagree.
pub(super) fn graphic_kind(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "gr_line" => "line",
        "gr_rect" => "rect",
        "gr_arc" => "arc",
        "gr_circle" => "circle",
        "gr_poly" => "poly",
        "gr_curve" => "curve",
        "gr_text" => "text",
        "gr_text_box" => "textbox",
        "dimension" => "dimension",
        _ => return None,
    })
}

/// The head tag of a `(tag …)` block, without parsing it.
pub(crate) fn block_tag(block: &str) -> Option<&str> {
    let after_paren = block.strip_prefix('(')?;
    let end = after_paren
        .find(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .unwrap_or(after_paren.len());
    Some(&after_paren[..end])
}

/// A graphic read out of a board file, with the byte range to cut to delete it.
struct FileGraphic {
    uuid: String,
    kind: &'static str,
    layer: String,
    origin: Option<(f64, f64)>,
    /// Byte range of the block including its leading whitespace, so deleting
    /// it leaves no blank line behind.
    span: (usize, usize),
}

/// The first defining point of a graphic block: a segment's `start`, a
/// circle's `center`, a text's `at`, or a polygon's first vertex.
pub(super) fn block_origin(node: &SexpNode) -> Option<(f64, f64)> {
    for tag in ["start", "center", "at"] {
        if let Some(point) = node.find(tag) {
            if let (Some(x), Some(y)) = (point.get_f64(1), point.get_f64(2)) {
                return Some((x, y));
            }
        }
    }
    let xy = node.find("pts")?.find("xy")?;
    Some((xy.get_f64(1)?, xy.get_f64(2)?))
}

/// Every top-level graphic in a board file, in file order.
///
/// Only direct children of `(kicad_pcb …)` count: a `gr_line` inside a
/// footprint belongs to that footprint, and this tool must never cut one out.
fn read_file_graphics(content: &str) -> Vec<FileGraphic> {
    find_direct_child_blocks(content, "kicad_pcb")
        .into_iter()
        .filter_map(|(start, end)| {
            // Read the head tag out of the slice before parsing: a board's
            // top-level blocks are overwhelmingly footprints, segments, vias,
            // and zones, and building an AST for each of those just to throw
            // it away parses most of the file for nothing.
            let kind = graphic_kind(block_tag(&content[start..end])?)?;
            let node = parse_sexp(&content[start..end]).ok()?;
            Some(FileGraphic {
                uuid: node.find_str("uuid").unwrap_or_default().to_string(),
                kind,
                layer: node.find_str("layer").unwrap_or_default().to_string(),
                origin: block_origin(&node),
                span: find_block_with_leading_whitespace(content, start).unwrap_or((start, end)),
            })
        })
        .collect()
}

/// The `delete_graphics` filter: a graphic matches when it satisfies every
/// filter given (unset filters match everything).
#[derive(Clone)]
struct GraphicFilter {
    uuids: Option<Vec<String>>,
    kinds: Option<Vec<String>>,
    layer: Option<String>,
}

impl GraphicFilter {
    fn matches(&self, uuid: &str, kind: &str, layer: &str) -> bool {
        self.uuids
            .as_ref()
            .is_none_or(|wanted| wanted.iter().any(|w| w == uuid))
            && self
                .kinds
                .as_ref()
                .is_none_or(|wanted| wanted.iter().any(|w| w == kind))
            && self.layer.as_ref().is_none_or(|wanted| wanted == layer)
    }

    fn is_empty(&self) -> bool {
        self.uuids.is_none() && self.kinds.is_none() && self.layer.is_none()
    }
}

// ─── S-expression format helpers ──────────────────────────────────────────────

pub(super) fn format_gr_line(
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    layer: &str,
    width: f64,
) -> String {
    let uuid = new_uuid();
    format!(
        "\n  (gr_line\n    (start {x1} {y1})\n    (end {x2} {y2})\n    \
         (stroke (width {width}) (type solid))\n    (layer \"{layer}\")\n    (uuid \"{uuid}\")\n  )"
    )
}

pub(super) fn format_gr_arc(
    start: (f64, f64),
    mid: (f64, f64),
    end: (f64, f64),
    layer: &str,
    width: f64,
) -> String {
    let uuid = new_uuid();
    format!(
        "\n  (gr_arc\n    (start {} {})\n    (mid {} {})\n    (end {} {})\n    \
         (stroke (width {width}) (type solid))\n    (layer \"{layer}\")\n    (uuid \"{uuid}\")\n  )",
        start.0, start.1, mid.0, mid.1, end.0, end.1
    )
}

fn format_outline(primitives: &[OutlinePrimitive], layer: &str, width: f64) -> String {
    primitives
        .iter()
        .map(|primitive| match primitive {
            OutlinePrimitive::Line { start, end } => {
                format_gr_line(start.0, start.1, end.0, end.1, layer, width)
            }
            OutlinePrimitive::Arc { start, mid, end } => {
                format_gr_arc(*start, *mid, *end, layer, width)
            }
        })
        .collect::<Vec<_>>()
        .join("")
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct GrTextEffects {
    size: f64,
    thickness: f64,
    mirror: bool,
    bold: bool,
    italic: bool,
}

fn format_gr_text(
    text: &str,
    [x, y, rot]: [f64; 3],
    layer: &str,
    effects: GrTextEffects,
    uuid: &str,
) -> String {
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    let size = effects.size;
    let thickness = effects.thickness;
    let bold = if effects.bold { " (bold yes)" } else { "" };
    let italic = if effects.italic { " (italic yes)" } else { "" };
    let justify = if effects.mirror {
        " (justify mirror)"
    } else {
        ""
    };
    format!(
        "\n  (gr_text \"{escaped}\"\n    (at {x} {y} {rot})\n    (layer \"{layer}\")\n    \
         (effects (font (size {size} {size}) (thickness {thickness}){bold}{italic}){justify})\n    \
         (uuid \"{uuid}\")\n  )"
    )
}

/// Every unplated mounting-hole footprint KiCad 10 ships in `MountingHole.pretty`
/// without a pad, keyed by drill diameter, spelled exactly as the library
/// spells it (#462).
///
/// Two conventions coexist in that library and neither is derivable from the
/// number: round sizes are `MountingHole_3mm` (no `.0`), metric-clearance
/// sizes carry the screw (`MountingHole_3.2mm_M3`), and a plain
/// `MountingHole_3.2mm` does not exist at all. Formatting the drill as
/// `{:.1}mm` wrote a name for the default call and for every integer size
/// that no stock KiCad resolves. Where a drill has both a plain and a screw
/// variant (2.7 mm), the plain one is used: the caller named a hole, not a
/// screw.
///
/// `every_shipped_name_exists_in_the_installed_library` checks this table
/// against the installed KiCad when one is present.
const MOUNTING_HOLE_NAMES: &[(f64, &str)] = &[
    (2.0, "MountingHole_2mm"),
    (2.1, "MountingHole_2.1mm"),
    (2.2, "MountingHole_2.2mm_M2"),
    (2.5, "MountingHole_2.5mm"),
    (2.7, "MountingHole_2.7mm"),
    (3.0, "MountingHole_3mm"),
    (3.2, "MountingHole_3.2mm_M3"),
    (3.5, "MountingHole_3.5mm"),
    (3.7, "MountingHole_3.7mm"),
    (4.0, "MountingHole_4mm"),
    (4.3, "MountingHole_4.3mm_M4"),
    (4.5, "MountingHole_4.5mm"),
    (5.0, "MountingHole_5mm"),
    (5.3, "MountingHole_5.3mm_M5"),
    (5.5, "MountingHole_5.5mm"),
    (6.0, "MountingHole_6mm"),
    (6.4, "MountingHole_6.4mm_M6"),
    (6.5, "MountingHole_6.5mm"),
    (8.4, "MountingHole_8.4mm_M8"),
];

#[derive(Clone)]
struct MountingHoleSpec {
    drill_diameter_mm: f64,
    reference: String,
    lib_id: String,
}

impl MountingHoleSpec {
    fn new(drill_diameter_mm: f64, reference: String) -> Option<Self> {
        mounting_hole_lib_id(drill_diameter_mm).map(|lib_id| Self {
            drill_diameter_mm,
            reference,
            lib_id,
        })
    }
}

/// Library identifier a mounting hole is placed under, or `None` when KiCad 10
/// ships no footprint for that drill. Shared by the IPC and file paths so the
/// two cannot drift.
fn mounting_hole_lib_id(drill_diameter_mm: f64) -> Option<String> {
    MOUNTING_HOLE_NAMES
        .iter()
        .find(|(drill, _)| (drill - drill_diameter_mm).abs() < 1e-6)
        .map(|(_, name)| format!("MountingHole:{name}"))
}

/// Structured refusal for a drill KiCad ships no mounting hole for. Writing a
/// name that does not resolve was the defect; the alternative is to say so
/// before touching the board.
fn mounting_hole_refusal(drill_diameter_mm: f64) -> CallToolResult {
    let shipped = MOUNTING_HOLE_NAMES
        .iter()
        .map(|(drill, _)| format!("{drill}"))
        .collect::<Vec<_>>()
        .join(", ");
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::InvalidArgument {
            field: "drill_diameter".to_string(),
            reason: format!(
                "KiCad 10 ships no MountingHole footprint for a {drill_diameter_mm} mm drill; shipped \
                 drills are {shipped} mm"
            ),
        },
        format!(
            "No stock KiCad mounting hole has a {drill_diameter_mm} mm drill, so a footprint under that \
             name would not resolve. Shipped drill sizes: {shipped} mm. Nothing was written."
        ),
    )
}

/// Pad diameter of a `drill_d` mounting hole: equal to the drill, as KiCad's
/// own plain `MountingHole_*` footprints are — an unplated hole with no
/// annulus. The old `drill + 0.5` annulus matched no library footprint, so a
/// hole placed under a library name disagreed with that library's pad.
fn mounting_hole_pad_size(drill_diameter_mm: f64) -> f64 {
    drill_diameter_mm
}

/// The `Library:Footprint` id the board file carries for `reference`, read
/// back from the saved text rather than echoed from the request.
fn written_footprint_lib_id(content: &str, reference: &str) -> anyhow::Result<Option<String>> {
    let tree = copperpour_sexp::parse_sexp(content)?;
    let matches = tree
        .find_all("footprint")
        .into_iter()
        .filter_map(|fp| {
            let named = fp.find_all("property").into_iter().any(|property| {
                property.get(1).and_then(|n| n.as_str()) == Some("Reference")
                    && property.get(2).and_then(|n| n.as_str()) == Some(reference)
            });
            if named {
                fp.get(1).and_then(|n| n.as_str()).map(str::to_string)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [] => Ok(None),
        [lib_id] => Ok(Some(lib_id.clone())),
        _ => anyhow::bail!("footprint reference '{reference}' is ambiguous after placement"),
    }
}

fn insert_mounting_hole_file(
    board_path: &Path,
    spec: &MountingHoleSpec,
    prepared: &super::pcb_components::PreparedFootprintPlacement,
) -> Result<String, CallToolResult> {
    if let Err(error) = prepared.insert_into_board(board_path) {
        if error.to_string().contains("already exists on the board") {
            return Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: "reference".to_string(),
                    reason: format!(
                        "footprint reference '{}' already exists on the board",
                        spec.reference
                    ),
                },
                format!(
                    "Footprint reference '{}' already exists on the board. Nothing was written.",
                    spec.reference
                ),
            ));
        }
        if let Some(path) = crate::tools::readback_mismatch_path(&error) {
            return Err(crate::tools::readback_mismatch_result(
                path,
                "add_mounting_hole",
            ));
        }
        if let Some(refusal) = crate::tools::sexp_read_refusal_in_chain(
            &error,
            board_path,
            "Board file",
            "Cannot read board",
        ) {
            return Err(refusal);
        }
        let kind = match error.downcast_ref::<copperpour_sexp::SexpError>() {
            Some(copperpour_sexp::SexpError::Conflict { path, .. }) => ToolErrorKind::Conflict {
                paths: vec![path.display().to_string()],
            },
            Some(copperpour_sexp::SexpError::Parse { .. }) => ToolErrorKind::MalformedFile {
                path: board_path.display().to_string(),
                reason: format!("{error:#}"),
            },
            _ => ToolErrorKind::HandlerError {
                reason: format!("{error:#}"),
            },
        };
        return Err(CallToolResult::error_kind(
            kind,
            format!(
                "Could not add mounting hole {} to {}: {error:#}",
                spec.reference,
                board_path.display()
            ),
        ));
    }

    verify_mounting_hole_readback(board_path, &spec.reference)
}

fn verify_mounting_hole_readback(
    board_path: &Path,
    reference: &str,
) -> Result<String, CallToolResult> {
    let written = match std::fs::read_to_string(board_path) {
        Ok(written) => written,
        Err(error) => {
            let message = format!(
                "Mounting hole {reference} was committed but {} could not be read back: {error}",
                board_path.display()
            );
            return Err(CallToolResult::error_kind(
                ToolErrorKind::MutationOutcomeUncertain {
                    operation: "add_mounting_hole".to_string(),
                    path: board_path.display().to_string(),
                    reason: format!("could not read back after commit: {error}"),
                },
                message,
            ));
        }
    };
    match written_footprint_lib_id(&written, reference) {
        Ok(Some(lib_id)) => Ok(lib_id),
        Ok(None) => Err(CallToolResult::error_kind(
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "add_mounting_hole".to_string(),
                path: board_path.display().to_string(),
                reason: format!("mounting hole '{reference}' is absent from readback"),
            },
            format!(
                "Mounting hole {reference} was committed but is absent from readback of {}",
                board_path.display()
            ),
        )),
        Err(error) => Err(CallToolResult::error_kind(
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "add_mounting_hole".to_string(),
                path: board_path.display().to_string(),
                reason: format!("readback was ambiguous: {error:#}"),
            },
            format!(
                "Mounting hole {reference} was committed but readback from {} was ambiguous: {error:#}",
                board_path.display()
            ),
        )),
    }
}

/// Footprint-local Y offset of the Reference/Value text of a mounting hole.
fn mounting_hole_text_offset(drill_diameter_mm: f64) -> f64 {
    drill_diameter_mm + 1.5
}

/// The single NPTH pad of a mounting hole, in footprint-local coordinates —
/// the IPC-path equivalent of the `(pad "" np_thru_hole …)` node that
/// [`format_npth_footprint`] writes.
fn mounting_hole_pad(drill_diameter_mm: f64) -> copperpour_ipc::IpcPadDefinition {
    let pad_size = mounting_hole_pad_size(drill_diameter_mm);
    copperpour_ipc::IpcPadDefinition {
        number: String::new(),
        pad_type: "np_thru_hole".to_string(),
        shape: "circle".to_string(),
        x: 0.0,
        y: 0.0,
        rotation: 0.0,
        size_x: pad_size,
        size_y: pad_size,
        drill_x: Some(drill_diameter_mm),
        drill_y: Some(drill_diameter_mm),
        drill_oval: false,
        layers: vec!["*.Cu".to_string(), "*.Mask".to_string()],
        roundrect_ratio: 0.0,
        metadata: Default::default(),
        custom: None,
    }
}

fn format_npth_footprint(x: f64, y: f64, spec: &MountingHoleSpec) -> String {
    let fp_uuid = new_uuid();
    let ref_uuid = new_uuid();
    let val_uuid = new_uuid();
    let pad_uuid = new_uuid();
    let pad_size = mounting_hole_pad_size(spec.drill_diameter_mm);
    let reference = &spec.reference;
    let lib_id = &spec.lib_id;
    let drill_diameter_mm = spec.drill_diameter_mm;
    format!(
        "\n  (footprint \"{lib_id}\"\n    \
         (layer \"F.Cu\")\n    (at {x} {y})\n    \
         (attr exclude_from_pos_files)\n    \
         (property \"Reference\" \"{reference}\"\n      (at 0 {offset} 0)\n      (layer \"F.SilkS\")\n      (uuid \"{ref_uuid}\")\n    )\n    \
         (property \"Value\" \"MountingHole\"\n      (at 0 -{offset} 0)\n      (layer \"F.Fab\")\n      (uuid \"{val_uuid}\")\n    )\n    \
         (pad \"\" np_thru_hole circle (at 0 0) (size {pad_size} {pad_size})\n      \
         (drill {drill_diameter_mm})\n      (layers \"*.Cu\" \"*.Mask\")\n      (uuid \"{pad_uuid}\")\n    )\n    \
         (uuid \"{fp_uuid}\")\n  )",
        offset = mounting_hole_text_offset(drill_diameter_mm)
    )
}

/// A zone S-expression in the same format the rest of the board uses: KiCad 10
/// gets `(net "GND")` and `(layers …)`, legacy boards keep the id +
/// `(net_name …)` pair and singular `(layer …)`. The net reference comes from
/// [`copperpour_sexp::net::net_ref_for_write`] — resolved structurally, never by
/// string offset, which is how zones used to land on net 0 (#192).
///
/// Only the fallback path writes this; the live-KiCad path goes through
/// [`copperpour_ipc::builders::build_zone`], and the two are kept in step by
/// taking the same [`ZoneFill`] and sharing the hatch-pitch constant.
#[allow(clippy::too_many_arguments)]
fn format_zone_polygon(
    net: &copperpour_sexp::net::NetRef,
    layer: &str,
    clearance: f64,
    min_width: f64,
    points: &[(f64, f64)],
    name: &str,
    priority: u32,
    connection: PadConnection,
    fill: &ZoneFill,
) -> String {
    let uuid = new_uuid();
    let pts: String = points
        .iter()
        .map(|(x, y)| format!("\n      (xy {x} {y})"))
        .collect();
    // KiCad omits both of these at their defaults, and so do we: an explicit
    // `(priority 0)` is legal but is not what pcbnew writes.
    let name_node = if name.is_empty() {
        String::new()
    } else {
        let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\n    (name \"{escaped}\")")
    };
    let priority_node = if priority == 0 {
        String::new()
    } else {
        format!("\n    (priority {priority})")
    };
    let connect = connection.sexp_token();
    let hatch_pitch = copperpour_ipc::builders::ZONE_BORDER_PITCH_MM;
    format!(
        "\n  (zone {net_nodes} {layer_node}{name_node} (uuid \"{uuid}\"){priority_node}\n    \
         (hatch edge {hatch_pitch})\n    (connect_pads{connect} (clearance {clearance}))\n    \
         (min_thickness {min_width})\n    \
         (fill yes {fill})\n    \
         (polygon (pts{pts}\n    ))\n  )",
        net_nodes = net.zone_net_nodes(),
        layer_node = net.zone_layer_node(layer),
        fill = fill.sexp(),
    )
}

/// A standalone filled polygon graphic (`gr_poly`), not tied to a net or zone
/// fill — used for imported artwork rather than copper pours.
fn format_gr_poly(points: &[(f64, f64)], layer: &str) -> String {
    let uuid = new_uuid();
    let pts: String = points
        .iter()
        .map(|(x, y)| format!("\n      (xy {x} {y})"))
        .collect();
    format!(
        "\n  (gr_poly\n    (pts{pts}\n    )\n    \
         (stroke (width 0) (type solid))\n    (fill solid)\n    \
         (layer \"{layer}\")\n    (uuid \"{uuid}\")\n  )"
    )
}

/// Byte offset of the `)` that closes the block opening at `open_pos`.
///
/// Balances parens while skipping quoted strings, so it is independent of how
/// the file is indented — KiCad 9 writes two spaces, KiCad 10 writes tabs, and
/// a probe for either is wrong on the other.
fn close_of_block(content: &str, open_pos: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (i, c) in content[open_pos..].char_indices() {
        if in_str {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_str = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open_pos + i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The leading whitespace of the first entry inside the block at `open_pos`,
/// so an inserted sibling matches the file it is written into.
fn entry_indent(content: &str, open_pos: usize) -> Option<String> {
    let after = &content[open_pos..];
    let nl = after.find('\n')?;
    let line = &after[nl + 1..];
    let indent: String = line
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    (!indent.is_empty() && line[indent.len()..].starts_with('(')).then_some(indent)
}

// ─── Tool definitions ─────────────────────────────────────────────────────────

pub fn tools() -> Vec<ToolDef> {
    let mut tools = vec![
        tool!(
            "set_board_size",
            "Set a rectangular board outline of the given dimensions on the Edge.Cuts layer. \
             Every board-level line segment on Edge.Cuts is replaced, line-drawn cut-outs and \
             notches included, so one call resizes the board; 'replaced_segments' in the result \
             says how many segments went. If Edge.Cuts holds any other shape (an arc, circle, \
             rectangle, polygon or curve), or on a saved file text or a text box, the call is \
             refused before anything is written: change the outline with replace_board_outline, \
             or call delete_graphics(layer='Edge.Cuts') first if the rectangle is really wanted.",
            json!({
                "type": "object",
                "properties": {
                    "board":    { "type": "string", "description": "Path to .kicad_pcb file" },
                    "width":    { "type": "number", "description": "Board width in mm" },
                    "height":   { "type": "number", "description": "Board height in mm" },
                    "origin_x": { "type": "number", "description": "Left edge X coordinate", "default": 0 },
                    "origin_y": { "type": "number", "description": "Top edge Y coordinate", "default": 0 }
                },
                "required": ["board", "width", "height"]
            }),
            |args, ctx| async move { handle_set_board_size(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "get_board_info",
            "Return metadata about the PCB: title, revision, company, layer count, paper size, \
             and the number of distinct nets (excluding the unconnected pseudo-net). \
             Prefers the exact board open in KiCad; a failed live query is returned, \
             never replaced with saved state. board_source selects auto, live or saved. \
             'source', 'sources' and 'source_evidence' disclose the observation. \
             Paper size always comes from the file, and is null \
             when the file cannot be read. A custom (User) size also reports its \
             dimensions in millimetres under 'paper_size_mm' on both paths.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_board_info(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
        tool!(
            "set_board_title_block",
            "Set fields of the board's title block, which ${TITLE}, ${ISSUE_DATE}, \
             ${REVISION}, ${COMPANY} and ${COMMENT1}..${COMMENT9} resolve from. An \
             omitted field keeps its value, an empty string clears it, and values are \
             stored verbatim. Writes the board KiCad holds open (KiCad 10.0.1 or newer; \
             older answers unsupported_capability), where the change is unsaved and has \
             no undo step, else the saved file. Returns the title block read back after \
             the write, the fields that changed, and 'source'.",
            title_block_args::schema("board", "Path to .kicad_pcb file", serde_json::Map::new()),
            |args, ctx| async move { handle_set_board_title_block(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "set_board_page",
            "Set the paper size (A0-A5, A-E, USLetter, USLegal, USLedger) and orientation \
             of a board KiCad does not hold open, in its saved file; nothing on the board \
             moves. KiCad 10 has no command that sets a live board's page, so a board KiCad \
             holds open is refused with unsupported_capability: change it in the PCB \
             Editor's File > Page Settings, or close the board and retry. Returns 'paper' \
             and 'paper_size_mm' read back from the file, as get_board_info reports them, \
             with 'portrait', and 'changed', false when the file already said so and was \
             left alone.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "size": {
                        "type": "string",
                        "description": "Paper size, e.g. 'A4', 'A3', 'A2', 'USLetter'",
                        "enum": PAPER_SIZES.iter().map(|(name, _, _)| *name).collect::<Vec<_>>()
                    },
                    "portrait": {
                        "type": "boolean",
                        "description": "Portrait instead of the default landscape",
                        "default": false
                    }
                },
                "required": ["board", "size"]
            }),
            |args, ctx| async move { handle_set_board_page(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "get_board_extents",
            "Return the box enclosing the board's items: footprints (without their \
             text), graphics, tracks, vias and zones, plus board text and dimensions \
             when KiCad measures them. Reads the board KiCad holds open where it can, \
             so unsaved edits count; 'board_source' selects that. An answer from the \
             saved file names, in 'unmeasured_item_counts', what it could not measure. \
             A live answer names, in 'unavailable_item_classes', each item class KiCad \
             would not list, with KiCad's answer: KiCad 10 refuses generators, and \
             releases before 10.0.7 also refuse tables.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_board_extents(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "get_layer_list",
            "Return the board's enabled layers with their names and types. Reads the \
             board KiCad holds open where it can, so an unsaved stackup change is \
              visible; 'board_source' selects that. A layer's id, type, and user_name \
              are file-backed. 'display_name_source' identifies a live or saved name \
              or a canonical fallback.",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                    "board_source": board_source::board_source_schema()
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_get_layer_list(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::MixedSource),
        tool!(
            "add_layer",
            "Add a new inner copper or technical layer to the board layer stack, under the \
             id KiCad gives its name. Refuses a layer the board already has.",
            json!({
                "type": "object",
                "properties": {
                    "board":       { "type": "string" },
                    "layer_name":  { "type": "string", "description": "KiCAD layer name (e.g. 'In1.Cu')" },
                    "layer_type":  { "type": "string", "description": "Copper: 'signal' (default), 'power', 'mixed', 'jumper'. User.1..User.45: 'user' (default), 'front', 'back'. Other layers: 'user'" }
                },
                "required": ["board", "layer_name"]
            }),
            |args, ctx| async move { handle_add_layer(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly),
        tool!(
            "set_active_layer",
            "Request an editor active-layer change. The bundled stable KiCad IPC protocol does not expose this editor-session operation, so this tool currently returns unsupported_capability without modifying the board file. It never writes an (active_layer ...) token because KiCad 10 board files do not support one.",
            json!({
                "type": "object",
                "properties": {
                    "board":  { "type": "string" },
                    "layer":  { "type": "string", "description": "KiCAD layer name (e.g. 'F.Cu')" }
                },
                "required": ["board", "layer"]
            }),
            |args, ctx| async move { handle_set_active_layer(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::Unsupported),
        tool!(
            "add_board_outline",
            "Add a rectangular board outline on Edge.Cuts, optionally using circular rounded \
             corners. This appends: on a board that already has an outline it leaves two \
             overlapping rectangles and a DRC failure, so replacing one means calling \
             delete_graphics(layer='Edge.Cuts') first.",
            json!({
                "type": "object",
                "properties": {
                    "board":          { "type": "string" },
                    "x1":             { "type": "number", "description": "Top-left X in mm" },
                    "y1":             { "type": "number", "description": "Top-left Y in mm" },
                    "x2":             { "type": "number", "description": "Bottom-right X in mm" },
                    "y2":             { "type": "number", "description": "Bottom-right Y in mm" },
                    "corner_radius":  { "type": "number", "minimum": 0, "description": "Circular corner radius in mm; must not exceed half the shorter side (0 = sharp)", "default": 0 }
                },
                "required": ["board", "x1", "y1", "x2", "y2"]
            }),
            |args, ctx| async move { handle_add_board_outline(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        super::pcb_board_outline::tool(),
        tool!(
            "delete_graphics",
            "Delete board graphics — lines, rectangles, arcs, circles, polygons, curves, text, \
             text boxes, and dimensions — that match every filter given. At least one of \
             'uuids', 'layer', or 'types' is required; 'dry_run' lists what would go without \
             deleting anything, and the UUIDs it reports can be passed straight back as 'uuids'. \
             Footprints, zones, tracks, vias, and graphics belonging to a footprint are never \
             touched, and neither are reference images (KiCad's API cannot identify one). \
             This clears an outline before add_board_outline, which appends: calling it twice \
             without deleting the old Edge.Cuts graphics first leaves two overlapping \
             outlines. set_board_size replaces every Edge.Cuts line segment itself, \
             line-drawn cut-outs included, and refuses when Edge.Cuts holds other shapes. \
             Acts on the board open in KiCad when it is \
             reachable, else on the file — 'source' says which.",
            json!({
                "type": "object",
                "properties": {
                    "board":   { "type": "string", "description": "Path to .kicad_pcb file" },
                    "layer":   { "type": "string", "description": "Only graphics on this layer (e.g. 'Edge.Cuts')" },
                    "uuids": {
                        "type": "array",
                        "description": "Only graphics with these UUIDs",
                        "items": { "type": "string" }
                    },
                    "types": {
                        "type": "array",
                        "description": "Only graphics of these kinds",
                        "items": { "type": "string", "enum": GRAPHIC_KINDS }
                    },
                    "dry_run": {
                        "type": "boolean",
                        "description": "List the matches without deleting them",
                        "default": false
                    }
                },
                "required": ["board"]
            }),
            |args, ctx| async move { handle_delete_graphics(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "add_mounting_hole",
            "Add an NPTH mounting hole footprint at the specified position, under the \
             MountingHole library name stock KiCad 10 ships for that drill (3.2 → \
             MountingHole_3.2mm_M3, 3 → MountingHole_3mm). A drill KiCad ships no \
             footprint for is refused. Places KiCad's own library footprint when the \
             library resolves; otherwise an equivalent unplated hole under the same name.",
            json!({
                "type": "object",
                "properties": {
                    "board":          { "type": "string" },
                    "x":              { "type": "number", "description": "X position in mm" },
                    "y":              { "type": "number", "description": "Y position in mm" },
                    "drill_diameter": { "type": "number", "description": "Drill diameter in mm. Must be one KiCad 10 ships a MountingHole footprint for: 2, 2.1, 2.2, 2.5, 2.7, 3, 3.2, 3.5, 3.7, 4, 4.3, 4.5, 5, 5.3, 5.5, 6, 6.4, 6.5 or 8.4.", "default": 3.2 },
                    "reference":      { "type": "string", "description": "Designator for the hole (e.g. 'H1')", "default": "H1" }
                },
                "required": ["board", "x", "y"]
            }),
            |args, ctx| async move { handle_add_mounting_hole(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "add_board_text",
            "Add a silkscreen or fabrication text string to the board.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string" },
                    "text":      { "type": "string" },
                    "x":         { "type": "number" },
                    "y":         { "type": "number" },
                    "layer":     { "type": "string", "description": "Layer name", "default": "F.SilkS" },
                    "size":      { "type": "number", "exclusiveMinimum": 0, "description": "Font size in mm", "default": 1.0 },
                    "rotation":  { "type": "number", "description": "Rotation in degrees", "default": 0 },
                    "thickness": { "type": "number", "exclusiveMinimum": 0, "description": "Stroke thickness in mm (default: size * 0.15)" },
                    "mirror":    { "type": "boolean", "description": "Mirror the glyphs; set true on back layers (e.g. B.SilkS) so text reads correctly from the back", "default": false },
                    "bold":      { "type": "boolean", "description": "Render text bold", "default": false },
                    "italic":    { "type": "boolean", "description": "Render text italic", "default": false }
                },
                "required": ["board", "text", "x", "y"]
            }),
            |args, ctx| async move { handle_add_board_text(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "add_zone",
            "Add a copper fill zone polygon on a specified layer and net. Tries KiCAD IPC \
             first — with KiCAD live on this board the zone is created through the API and \
             refilled, so it shows up at once and is undoable there. Only when no live KiCAD \
             answers does it fall back to inserting the (zone …) S-expression into the file, \
             and that result carries a warning, because a file-only edit is invisible to an \
             open pcbnew and is lost on its next save. Refuses a net the board does not \
             declare rather than binding copper to net 0, and a layer the live board has not \
             enabled. A KiCad too busy to create the zone refuses as plan_blocked, nothing \
             created; if KiCad creates the zone but is too busy to refill it, the result has \
             zones_refilled: false and a warning: run refill_zones later rather than adding the \
             zone again.",
            zone_schema(),
            |args, ctx| async move { handle_add_zone(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        tool!(
            "import_svg_logo",
            "Import an SVG file as filled silkscreen or copper artwork (a logo, icon, or other \
             graphic). Curved paths are flattened into polygon outlines since KiCAD's board \
             format doesn't support Bezier curves in filled shapes. Tries KiCAD IPC first, \
             falls back to a direct file edit if KiCAD isn't running.",
            json!({
                "type": "object",
                "properties": {
                    "board":     { "type": "string", "description": "Path to .kicad_pcb file" },
                    "svg":       { "type": "string", "description": "Path to the .svg file to import" },
                    "width_mm":  { "type": "number", "description": "Target width in mm of the SVG's viewport (aspect ratio preserved)" },
                    "x":         { "type": "number", "description": "X position of the SVG viewport's top-left corner in mm", "default": 0 },
                    "y":         { "type": "number", "description": "Y position of the SVG viewport's top-left corner in mm", "default": 0 },
                    "layer":     { "type": "string", "description": "Target layer", "default": "F.SilkS" }
                },
                "required": ["board", "svg", "width_mm"]
            }),
            |args, ctx| async move { handle_import_svg_logo(args, ctx).await }
        )
        .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback),
        super::board_stackup::tool(),
        super::board_stackup_set::tool(),
        super::footprint_fields::tool(),
    ];
    tools.extend(super::pcb_board_zones::tools());
    tools
}

// ─── Handlers ─────────────────────────────────────────────────────────────────

/// What replacing the board outline over IPC found and did.
enum OutlineIpcOutcome {
    /// Outline replaced; carries how many old Edge.Cuts segments were removed.
    Replaced(usize),
    /// The existing outline holds something a rectangle cannot honestly
    /// replace (an arc, polygon, rounded rect…). Nothing was written.
    NotPlainSegments(String),
}

/// Partition a live board's `KotPcbShape` items into Edge.Cuts segment KIIDs
/// and the kinds of any non-segment Edge.Cuts shapes.
///
/// Pure so it can be tested without a live KiCAD; the decode is guarded by the
/// type URL per the #244 rule — a pad-shaped `Any` must not be mistaken for a
/// shape.
fn partition_edge_cuts_shapes(items: &[prost_types::Any]) -> (Vec<String>, Vec<&'static str>) {
    use copperpour_ipc::gen::kiapi;
    use prost::Message;

    let mut segment_ids = Vec::new();
    let mut other_kinds = Vec::new();
    for item in items {
        if !builders::any_is(item, "kiapi.board.types.BoardGraphicShape") {
            continue;
        }
        let Ok(shape) = kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
        else {
            continue;
        };
        if shape.layer != kiapi::board::types::BoardLayer::BlEdgeCuts as i32 {
            continue;
        }
        use kiapi::common::types::graphic_shape::Geometry;
        match shape.shape.as_ref().and_then(|s| s.geometry.as_ref()) {
            Some(Geometry::Segment(_)) => {
                if let Some(id) = shape.id.as_ref().filter(|id| !id.value.is_empty()) {
                    segment_ids.push(id.value.clone());
                }
            }
            Some(Geometry::Rectangle(_)) => other_kinds.push("rectangle"),
            Some(Geometry::Arc(_)) => other_kinds.push("arc"),
            Some(Geometry::Circle(_)) => other_kinds.push("circle"),
            Some(Geometry::Polygon(_)) => other_kinds.push("polygon"),
            Some(Geometry::Bezier(_)) => other_kinds.push("bezier"),
            None => other_kinds.push("unknown shape"),
        }
    }
    (segment_ids, other_kinds)
}

/// The refusal both write paths share when the outline is not plain segments.
fn outline_not_replaceable(kinds: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "set_board_size".to_string(),
            reasons: vec![format!(
                "existing board outline includes {kinds} on Edge.Cuts"
            )],
        },
        format!(
            "The existing board outline includes {kinds} on Edge.Cuts, which a plain \
             rectangle cannot honestly replace — Copperpour refused before writing \
             anything. Edit the outline in pcbnew, or delete the old outline first \
             if the rectangle is really what you want."
        ),
    )
}

async fn handle_set_board_size(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let width = match require_f64(args, "width") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let height = match require_f64(args, "height") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let ox = args["origin_x"].as_f64().unwrap_or(0.0);
    let oy = args["origin_y"].as_f64().unwrap_or(0.0);

    let x2 = ox + width;
    let y2 = oy + height;
    let w = 0.05_f64;

    // Try IPC first (live board in KiCAD, undo-aware); fall through to file
    // edit. Both paths REPLACE the existing outline: since the first release
    // this tool only ever appended, so every resize added a second rectangle
    // to Edge.Cuts and the board failed DRC with a self-intersecting outline
    // while the tool reported success (#314).
    let items = rect_outline_items(ox, oy, x2, y2, w);
    let fallback_reason = match attempt_ipc_write(ctx, &board_path, "board size", move |c| {
        let existing =
            c.get_items(copperpour_ipc::gen::kiapi::common::types::KiCadObjectType::KotPcbShape)?;
        let (segment_ids, other_kinds) = partition_edge_cuts_shapes(&existing);
        if !other_kinds.is_empty() {
            return Ok(OutlineIpcOutcome::NotPlainSegments(other_kinds.join(", ")));
        }
        let removed = segment_ids.len();
        c.run_commit("Set board size", |c| {
            c.delete_items(segment_ids.clone())?;
            c.create_items(items.clone()).map(|_| ())
        })?;
        Ok(OutlineIpcOutcome::Replaced(removed))
    })
    .await?
    {
        BoardWrite::Ipc(OutlineIpcOutcome::Replaced(removed)) => {
            return Ok(CallToolResult::json(&json!({
                "width": width, "height": height,
                "x1": ox, "y1": oy, "x2": x2, "y2": y2,
                "replaced_segments": removed,
                "source": "ipc"
            })))
        }
        // The refusal is Copperpour's, not KiCAD's — do not route it through the
        // Refused arm, whose wording attributes the rejection to KiCAD (#230).
        BoardWrite::Ipc(OutlineIpcOutcome::NotPlainSegments(kinds)) => {
            return Ok(outline_not_replaceable(&kinds))
        }
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::File(reason) => reason,
    };

    let content = read_consistent(&board_path)?;

    // Locate every existing top-level Edge.Cuts graphic. Plain `gr_line`s are
    // replaced; anything else refuses, because silently deleting an arc or
    // polygon outline would be guessing at design intent.
    let mut edits = Vec::new();
    let mut removed = 0usize;
    let mut other_kinds: Vec<String> = Vec::new();
    for (start, end) in find_direct_child_blocks(&content, "kicad_pcb") {
        let block = &content[start..end];
        let tag = block
            .trim_start_matches('(')
            .split_whitespace()
            .next()
            .unwrap_or("");
        if !tag.starts_with("gr_") || !block.contains("\"Edge.Cuts\"") {
            continue;
        }
        if tag == "gr_line" {
            let (ws_start, _) =
                find_block_with_leading_whitespace(&content, start).unwrap_or((start, end));
            edits.push(SexpEdit::replace(ws_start, end, String::new()));
            removed += 1;
        } else {
            other_kinds.push(tag.trim_start_matches("gr_").to_string());
        }
    }
    if !other_kinds.is_empty() {
        return Ok(outline_not_replaceable(&other_kinds.join(", ")));
    }

    let lines = format!(
        "{}{}{}{}",
        format_gr_line(ox, oy, x2, oy, "Edge.Cuts", w),
        format_gr_line(x2, oy, x2, y2, "Edge.Cuts", w),
        format_gr_line(x2, y2, ox, y2, "Edge.Cuts", w),
        format_gr_line(ox, y2, ox, oy, "Edge.Cuts", w),
    );
    let close_pos = content.rfind(')').unwrap_or(content.len());
    edits.push(SexpEdit::insert(close_pos, lines));
    if let Some(conflict) = write_board_edits(&board_path, "set_board_size", content, edits)? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "width": width, "height": height,
        "x1": ox, "y1": oy, "x2": x2, "y2": y2,
        "replaced_segments": removed,
        "source": "file",
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

/// The board file, read and parsed — `None` when either fails. The paper
/// helpers take an already-parsed tree so every field of one
/// `get_board_info` answer comes from a single parse of the file.
///
/// The two failure modes are not the same answer: a board that parses and
/// carries no `(paper …)` really is A4, which is KiCad's default, while a board
/// we could not read tells us nothing. Returning `"A4"` for the second is the
/// "plausible answer rather than a failure" this change refuses elsewhere, so
/// `paper` reports `null` instead — and `paper_size_mm` with it.
fn parsed_board(board_path: &std::path::Path) -> Option<SexpNode> {
    let content = std::fs::read_to_string(board_path).ok()?;
    parse_sexp(&content).ok()
}

/// The paper size named in an already-parsed board tree — `"A4"` when there is
/// no `(paper …)` at all, which is KiCad's default.
fn paper_name(tree: &SexpNode) -> String {
    tree.find("paper")
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("A4")
        .to_string()
}

/// The page dimensions in millimetres from an already-parsed tree, for sizes
/// whose name does not imply them (`(paper "User" 431.8 279.4)`). `None` for
/// named sizes and for an absent `(paper …)` — a named size is its own answer,
/// and a missing node has nothing to measure. Taking the tree rather than the
/// path keeps this on the caller's parse: the file branch of
/// `handle_get_board_info` already holds one, and re-reading here could race
/// the read that produced it.
fn paper_size_mm(tree: &SexpNode) -> Option<(f64, f64)> {
    let paper = tree.find("paper")?;
    Some((paper.get_f64(2)?, paper.get_f64(3)?))
}

async fn handle_get_board_info(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;

    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    // Share the readers' exact-board and freshness policy: a bound live query
    // failure must never become a successful saved snapshot (#468).
    let observation = board_source::read_board(
        ctx,
        &board_path,
        source,
        "board metadata",
        move |c, document| {
            Ok((
                c.get_title_block_in(document.clone())?,
                c.get_enabled_layers_in(document.clone())?,
                // Net 0 is KiCad's unconnected pseudo-net and GetNets returns it.
                // The tool description promises a count without it and the file
                // path already excludes it (copperpour_sexp::net::count_distinct_nets),
                // so a board with nothing wired must not read as one net.
                c.get_nets_in(document)?
                    .iter()
                    .filter(|net| net.netcode != 0)
                    .count(),
            ))
        },
    )
    .await?;
    let saved = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Saved(why) => why,
        board_source::BoardRead::Live((title_block, enabled, nets)) => {
            // Paper always comes from the file — KiCad's API exposes no page
            // settings — through the same parsed-tree helpers the file path uses,
            // so a custom User size reports its dimensions on both paths (#219).
            let paper_tree = parsed_board(&board_path);
            let mut body = json!({
                "file": board_path.display().to_string(),
                "title": title_block.title,
                "date": title_block.date,
                "revision": title_block.revision,
                "company": title_block.company,
                "paper": paper_tree.as_ref().map(paper_name),
                "paper_size_mm": paper_tree
                    .as_ref()
                    .and_then(paper_size_mm)
                    .map(|(w, h)| json!({"width": w, "height": h})),
                "layer_count": enabled.layers.len(),
                "copper_layer_count": enabled.copper_layer_count,
                "net_count": nets,
                "source": "ipc"
            });
            board_source::provenance(
                &mut body,
                json!({
                    "metadata": board_source::FROM_IPC,
                    "paper": if paper_tree.is_some() {
                        board_source::FROM_SAVED_BOARD
                    } else {
                        board_source::FROM_UNAVAILABLE
                    },
                }),
                board_source::live_evidence(),
            );
            return Ok(CallToolResult::json(&body));
        }
    };

    // One read+parse feeds every field of the file answer. An unreadable or
    // unparseable file is a hard error here: unlike the paper fields, which
    // report null rather than guess A4 (see parsed_board), the rest of the
    // response has no honest answer at all.
    let tree = match parsed_board(&board_path) {
        Some(tree) => tree,
        None => anyhow::bail!("could not read or parse {}", board_path.display()),
    };

    let tb = tree.find("title_block");
    let title = tb
        .and_then(|t| t.find("title"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let date = tb
        .and_then(|t| t.find("date"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let rev = tb
        .and_then(|t| t.find("rev"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let company = tb
        .and_then(|t| t.find("company"))
        .and_then(|n| n.get(1))
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();

    // A layer is `(0 "F.Cu" signal)`, keyed by its ordinal rather than by a
    // tag, so find_all("") — which matches on the head — never matched one and
    // this was always 0. See copperpour_sexp::layers.
    let layer_count = copperpour_sexp::layers::layers(&tree).len();
    // Shared with validate_for_manufacturing and estimate_cost (#461).
    let copper_layer_count = copperpour_sexp::layers::copper_layer_count(&tree);
    let paper = paper_name(&tree);

    // Not find_all("net"): that counts only direct children of (kicad_pcb …),
    // i.e. the top-level net table — which KiCad 10 does not write at all, so
    // every KiCad 10 board reported 0. Collect from wherever the nets actually
    // are and de-duplicate; see copperpour_sexp::net.
    let net_count = copperpour_sexp::net::count_distinct_nets(&tree);

    let mut body = json!({
        "file": board_path.display().to_string(),
        "title": title, "date": date, "revision": rev, "company": company,
        "paper": paper,
        "paper_size_mm": paper_size_mm(&tree)
            .map(|(w, h)| json!({"width": w, "height": h})),
        "layer_count": layer_count,
        "copper_layer_count": copper_layer_count,
        "net_count": net_count,
        "source": "file"
    });
    board_source::provenance(
        &mut body,
        json!({
            "metadata": board_source::FROM_SAVED_BOARD,
            "paper": board_source::FROM_SAVED_BOARD,
        }),
        saved.evidence(),
    );
    Ok(CallToolResult::json(&body))
}

/// What KiCad did with a title-block write.
enum TitleBlockIpcOutcome {
    /// A fresh read returned the intended block, `changed` from the one read
    /// before the write.
    Applied {
        after: Box<TitleBlock>,
        changed: Vec<&'static str>,
    },
    /// KiCad answered `AS_UNHANDLED`/`AS_UNIMPLEMENTED`: it predates 10.0.1.
    Unsupported { kicad_version: Option<String> },
    /// KiCad accepted the write, but a fresh read did not return the intended
    /// block, or failed.
    Uncertain { reason: String },
}

/// Merge `update` into the open board's title block. KiCad's handler replaces
/// all thirteen fields, so the block is read first and sent whole.
fn set_title_block_over_ipc(
    client: &copperpour_ipc::client::KiCadIpcClient,
    document: copperpour_ipc::gen::kiapi::common::types::DocumentSpecifier,
    update: &TitleBlockUpdate,
) -> anyhow::Result<TitleBlockIpcOutcome> {
    let before = client.get_title_block_in(document.clone())?;
    let intended = update.applied_to(&before);
    if intended == before {
        return Ok(TitleBlockIpcOutcome::Applied {
            after: Box::new(before),
            changed: Vec::new(),
        });
    }
    if let Err(error) = client.set_title_block_in(document.clone(), &intended) {
        if copperpour_ipc::client::ApiStatusError::from_error(&error)
            .is_some_and(|status| status.is_unsupported())
        {
            return Ok(TitleBlockIpcOutcome::Unsupported {
                kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
            });
        }
        return Err(error);
    }
    Ok(match client.get_title_block_in(document) {
        Ok(after) if after == intended => TitleBlockIpcOutcome::Applied {
            changed: after.changed_from(&before),
            after: Box::new(after),
        },
        Ok(after) => TitleBlockIpcOutcome::Uncertain {
            reason: format!(
                "KiCad's title block reads back differing from the request in {}",
                after.changed_from(&intended).join(", ")
            ),
        },
        Err(error) => TitleBlockIpcOutcome::Uncertain {
            reason: format!("the title block could not be read back: {error:#}"),
        },
    })
}

async fn handle_set_board_title_block(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "set_board_title_block";
    let board_path = get_path(args, "board")?;
    let update = match TitleBlockUpdate::from_arguments(args) {
        Ok(update) => update,
        Err(error) => return Ok(error),
    };

    let ipc_update = update.clone();
    let fallback_reason =
        match attempt_ipc_write_in(ctx, &board_path, "title block", move |c, d| {
            set_title_block_over_ipc(c, d, &ipc_update)
        })
        .await?
        {
            BoardWrite::Ipc(TitleBlockIpcOutcome::Applied { after, changed }) => {
                return Ok(CallToolResult::json(&json!({
                    "file": board_path.display().to_string(),
                    "title_block": title_block_args::to_json(&after),
                    "changed": changed,
                    "source": "ipc",
                    "saved": false,
                    // Nothing to undo or save when nothing changed.
                    "undo": (!changed.is_empty()).then_some(
                        "KiCad records no undo step for a title-block change. Save the board \
                         in KiCad to keep it."
                    )
                })));
            }
            BoardWrite::Ipc(TitleBlockIpcOutcome::Unsupported { kicad_version }) => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::UnsupportedCapability {
                        capability: OPERATION.to_string(),
                        kicad_version,
                    },
                    "The running KiCad does not handle SetTitleBlockInfo, which the PCB editor \
                 gained in KiCad 10.0.1. It may hold this board open, so the board file was \
                 not modified. Update KiCad, or set the title block in File > Page Settings.",
                ));
            }
            BoardWrite::Ipc(TitleBlockIpcOutcome::Uncertain { reason }) => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::MutationOutcomeUncertain {
                        operation: OPERATION.to_string(),
                        path: board_path.display().to_string(),
                        reason: reason.clone(),
                    },
                    format!(
                        "KiCad accepted the title-block write for '{}', but {reason}. Inspect the \
                     title block in KiCad (File > Page Settings) before retrying.",
                        board_path.display()
                    ),
                ));
            }
            BoardWrite::Refused(refusal) => return Ok(refusal),
            BoardWrite::File(reason) => reason,
        };

    let written = copperpour_sexp::transact_atomic(&board_path, |current| {
        let before = title_block::read(&parse_sexp(current)?)?;
        let intended = update.applied_to(&before);
        let next = if intended == before {
            current.to_string()
        } else {
            title_block::replace(current, &intended)?
        };
        Ok((next, (before, intended)))
    });
    let (before, intended) = match written {
        Ok(written) => written,
        Err(error @ SexpError::InvalidValue(_)) => {
            return Ok(title_block_args::unrepresentable(&board_path, &error))
        }
        Err(error) => return Err(error.into()),
    };
    if intended == before {
        return Ok(CallToolResult::json(&json!({
            "file": board_path.display().to_string(),
            "title_block": title_block_args::to_json(&before),
            "changed": [],
            "source": "file",
            "saved": true,
            "fallback_reason": fallback_reason.evidence(),
            "warning": fallback_reason.warning()
        })));
    }
    let after = match title_block_args::read_back(&board_path, &intended) {
        Ok(after) => after,
        Err(reason) => {
            return Ok(crate::tools::mutation_outcome_uncertain(
                &board_path,
                OPERATION,
                reason,
            ))
        }
    };

    Ok(CallToolResult::json(&json!({
        "file": board_path.display().to_string(),
        "title_block": title_block_args::to_json(&after),
        "changed": after.changed_from(&before),
        "source": "file",
        "saved": true,
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

/// The `(paper …)` token KiCad 10 writes for a named size
/// (`PAGE_INFO::Format`): the name quoted, then `portrait` when it is.
fn paper_token(size: &str, portrait: bool) -> String {
    if portrait {
        format!("(paper \"{size}\" portrait)")
    } else {
        format!("(paper \"{size}\")")
    }
}

/// Whether a parsed board's `(paper …)` says `portrait`, which KiCad writes
/// after a named size and never after a `User` one's dimensions.
fn paper_is_portrait(tree: &SexpNode) -> bool {
    tree.find("paper")
        .and_then(SexpNode::children)
        .is_some_and(|items| {
            items
                .iter()
                .skip(2)
                .any(|item| matches!(item, SexpNode::Atom(word) if word == "portrait"))
        })
}

/// `source` with its page set to `token`, or `None` when the board already
/// holds exactly that token.
///
/// The existing `(paper …)` node is replaced whole, whatever its form — named,
/// portrait, or `"User"` with dimensions — as is the `(page …)` a KiCad 5
/// board holds instead. A board with neither is A4 to KiCad, and gets the
/// token where KiCad writes it: directly after `(general …)`, or after the
/// last of the header nodes when there is no `(general …)`, on its own line,
/// indented as the board's other top-level nodes are.
fn with_paper(source: &str, token: &str) -> Result<Option<String>, SexpError> {
    let children = find_direct_child_blocks(source, "kicad_pcb");
    let tag = |&(start, end): &(usize, usize)| block_tag(&source[start..end]).unwrap_or_default();
    let mut out = source.to_string();

    if let Some(&(start, end)) = children
        .iter()
        .find(|child| matches!(tag(child), "paper" | "page"))
    {
        if source[start..end] == *token {
            return Ok(None);
        }
        out.replace_range(start..end, token);
        return Ok(Some(out));
    }

    let &(_, anchor_end) = children
        .iter()
        .find(|child| tag(child) == "general")
        .or_else(|| {
            children
                .iter()
                .rev()
                .find(|child| matches!(tag(child), "version" | "generator" | "generator_version"))
        })
        .ok_or_else(|| {
            SexpError::MissingNode("(general …) or (version …) in (kicad_pcb …)".into())
        })?;
    let indent = find_block_starts(source, "kicad_pcb")
        .first()
        .and_then(|&root| entry_indent(source, root))
        .unwrap_or_else(|| "\t".to_string());
    out.insert_str(anchor_end, &format!("\n{indent}{token}"));
    Ok(Some(out))
}

/// The saved board after a page write, parsed; `Err` says how its page
/// differs from `size` in the requested orientation.
fn read_back_page(board_path: &Path, size: &str, portrait: bool) -> Result<SexpNode, String> {
    let source = read_consistent(board_path).map_err(|error| error.to_string())?;
    let tree = parse_sexp(&source).map_err(|error| error.to_string())?;
    let orientation = |portrait| if portrait { "portrait" } else { "landscape" };
    let (saved, saved_portrait) = (paper_name(&tree), paper_is_portrait(&tree));
    if saved != size || saved_portrait != portrait {
        return Err(format!(
            "the saved board's paper reads back as {saved} {}, not the requested {size} {}",
            orientation(saved_portrait),
            orientation(portrait)
        ));
    }
    Ok(tree)
}

async fn handle_set_board_page(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "set_board_page";
    let board_path = get_path(args, "board")?;
    let size = match require_str(args, "size") {
        Ok(size) => size.to_string(),
        Err(refusal) => return Ok(refusal),
    };
    // `User` is not in the table: a custom size is not offered, as
    // set_schematic_page offers none.
    if let Err(refusal) = paper_dimensions(&size) {
        return Ok(refusal);
    }
    let portrait = match opt_bool(args, "portrait") {
        Ok(portrait) => portrait,
        Err(refusal) => return Ok(refusal),
    };

    // KiCad 10 has no command that sets a board's page, so the gate is asked
    // only whether KiCad holds this board: the closure sends nothing. Its own
    // refusals pass through, and only a board no live KiCad holds reaches the
    // file, which an open editor would overwrite on its next save.
    let fallback_reason = match attempt_ipc_write_in(
        ctx,
        &board_path,
        "page settings change",
        |_, _| Ok(()),
    )
    .await?
    {
        BoardWrite::Ipc(()) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::UnsupportedCapability {
                    capability: OPERATION.to_string(),
                    kicad_version: None,
                },
                format!(
                    "KiCad holds '{}' open, and KiCad 10 has no command that sets a \
                     board's page settings, so the board file was not modified: KiCad would \
                     overwrite the change on its next save. Set the paper in the PCB Editor \
                     (File > Page Settings), or close the board in KiCad and retry.",
                    board_path.display()
                ),
            ));
        }
        BoardWrite::Refused(refusal) => return Ok(refusal),
        BoardWrite::File(reason) => reason,
    };

    let token = paper_token(&size, portrait);
    // The unchanged board's tree when the file already holds `token`.
    let unchanged = copperpour_sexp::transact_atomic(&board_path, |current| {
        let before = parse_sexp(current)?;
        Ok(match with_paper(current, &token)? {
            Some(next) => (next, None),
            None => (current.to_string(), Some(before)),
        })
    });
    let unchanged = match unchanged {
        Ok(unchanged) => unchanged,
        Err(error) => return Err(error.into()),
    };
    let (tree, changed) = match unchanged {
        Some(tree) => (tree, false),
        None => {
            // Test seam: another program saving between the write and the
            // read-back.
            #[cfg(test)]
            crate::tools::write_hook::run(&board_path);
            match read_back_page(&board_path, &size, portrait) {
                Ok(tree) => (tree, true),
                Err(reason) => {
                    return Ok(crate::tools::mutation_outcome_uncertain(
                        &board_path,
                        OPERATION,
                        reason,
                    ))
                }
            }
        }
    };

    Ok(CallToolResult::json(&json!({
        "file": board_path.display().to_string(),
        "paper": paper_name(&tree),
        "paper_size_mm": paper_size_mm(&tree).map(|(w, h)| json!({"width": w, "height": h})),
        "portrait": paper_is_portrait(&tree),
        "changed": changed,
        "source": "file",
        "saved": true,
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

async fn handle_get_board_extents(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    // Addressed to the requested board, not the first open one: the seam binds
    // the exact document before the closure runs. A failure is no longer
    // swallowed into a silent file answer (#688); the seam decides whether the
    // saved file may stand in and says why.
    let observation = board_source::read_board(
        ctx,
        &board_path,
        source,
        "board extents",
        |client, document| client.get_board_bounds_in(document),
    )
    .await?;

    let live = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Saved(why) => return Ok(saved_board_extents(&board_path, &why)),
        board_source::BoardRead::Live(bounds) => bounds,
    };
    let item_count: usize = live.measured.values().sum();
    Ok(board_extents_body(
        live.extents.map(|e| (e.min.x, e.min.y, e.max.x, e.max.y)),
        BoardExtentsCounts {
            item_count,
            measured: json!(live.measured),
            unmeasured: json!({}),
            unavailable: live
                .unavailable
                .iter()
                .map(unavailable_item_class)
                .collect(),
            skipped: 0,
            shared_kiids: live.shared_kiid_count,
        },
        "ipc",
        board_source::FROM_IPC,
        board_source::live_evidence(),
    ))
}

/// What a `get_board_extents` answer counted, on either path.
struct BoardExtentsCounts {
    item_count: usize,
    measured: serde_json::Value,
    unmeasured: serde_json::Value,
    /// Classes a live read could not list; a saved read lists every item and
    /// names what it cannot measure in `unmeasured` instead.
    unavailable: Vec<serde_json::Value>,
    skipped: usize,
    shared_kiids: usize,
}

/// One class a live read could not measure, with the evidence for it: KiCad's
/// own refusal, or how many items it listed that this protocol cannot read.
pub(crate) fn unavailable_item_class(
    class: &copperpour_ipc::IpcUnavailableItemClass,
) -> serde_json::Value {
    match &class.reason {
        copperpour_ipc::UnavailableReason::Refused { status, message } => json!({
            "class": class.class,
            "reason": "refused",
            "kiapi_status": status,
            "message": message,
        }),
        copperpour_ipc::UnavailableReason::Undecodable { listed_count } => json!({
            "class": class.class,
            "reason": "undecodable",
            "listed_count": listed_count,
        }),
    }
}

/// One response shape for both sources. `bounds` is `None` only when nothing
/// was measured, and then every coordinate is `null` rather than a zero box
/// that reads as a board at the origin.
fn board_extents_body(
    bounds: Option<copperpour_sexp::bounds::Bbox>,
    counts: BoardExtentsCounts,
    legacy_source: &str,
    bounds_source: &str,
    evidence: serde_json::Value,
) -> CallToolResult {
    let (x_min, y_min, x_max, y_max) = match bounds {
        Some((x0, y0, x1, y1)) => (json!(x0), json!(y0), json!(x1), json!(y1)),
        None => (json!(null), json!(null), json!(null), json!(null)),
    };
    let mut body = json!({
        "x_min": x_min, "y_min": y_min,
        "x_max": x_max, "y_max": y_max,
        "width": bounds.map(|(x0, _, x1, _)| x1 - x0),
        "height": bounds.map(|(_, y0, _, y1)| y1 - y0),
        "item_count": counts.item_count,
        "measured_item_counts": counts.measured,
        "unmeasured_item_counts": counts.unmeasured,
        "unavailable_item_classes": counts.unavailable,
        "skipped_item_count": counts.skipped,
        "shared_kiid_count": counts.shared_kiids,
        "source": legacy_source,
    });
    board_source::provenance(&mut body, json!({ "bounds": bounds_source }), evidence);
    CallToolResult::json(&body)
}

/// The saved board, measured the way KiCad measures a live one
/// ([`copperpour_sexp::bounds`]), with what the file cannot be measured for named.
fn saved_board_extents(
    board_path: &std::path::Path,
    why: &board_source::SavedBoard,
) -> CallToolResult {
    let content = match std::fs::read_to_string(board_path) {
        Ok(content) => content,
        Err(error) => {
            let reason = error.to_string();
            let kind = if error.kind() == std::io::ErrorKind::NotFound {
                ToolErrorKind::file_not_found(board_path)
            } else {
                ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                }
            };
            return CallToolResult::error_kind(
                kind,
                format!(
                    "The board extents could not be read from '{}': {reason}.",
                    board_path.display()
                ),
            );
        }
    };
    let tree = match parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => {
            let reason = error.to_string();
            return CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                format!(
                    "The board extents could not be read from '{}': {reason}.",
                    board_path.display()
                ),
            );
        }
    };
    let bounds = copperpour_sexp::bounds::board_item_bounds(&tree);
    board_extents_body(
        bounds.union(),
        BoardExtentsCounts {
            item_count: bounds.items.len(),
            measured: json!(bounds.measured()),
            unmeasured: json!(bounds.not_measured),
            unavailable: Vec::new(),
            skipped: bounds.skipped,
            shared_kiids: 0,
        },
        "file",
        board_source::FROM_SAVED_BOARD,
        why.evidence(),
    )
}

enum SavedStackupError {
    Io(std::io::Error),
    Malformed(String),
}

impl std::fmt::Display for SavedStackupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Malformed(reason) => write!(f, "{reason}"),
        }
    }
}

/// The stackup as the saved board file declares it, or why it could not be
/// read. A live answer still wants this: KiCad's IPC API reports which layers
/// are enabled and what each is called, but not a layer's `signal`/`power`/
/// `user` type, which stays file-backed and is reported as such.
fn saved_stackup(
    board_path: &std::path::Path,
) -> Result<Vec<copperpour_sexp::layers::Layer>, SavedStackupError> {
    let content = std::fs::read_to_string(board_path).map_err(SavedStackupError::Io)?;
    let tree = parse_sexp(&content).map_err(|e| SavedStackupError::Malformed(format!("{e}")))?;
    if tree.find("layers").is_none() {
        return Err(SavedStackupError::Malformed(
            "no (layers) section in the board file".to_string(),
        ));
    }
    Ok(copperpour_sexp::layers::layers(&tree))
}

/// One reported layer. `on_file` is the matching `(layers …)` entry, which
/// carries the saved ordinal id, type, and user name. A layer that the saved
/// board does not carry has `null` in these fields.
fn layer_json(
    name: &str,
    display_name: &str,
    display_name_source: &str,
    on_file: Option<&copperpour_sexp::layers::Layer>,
) -> serde_json::Value {
    json!({
        "id": on_file.map(|saved| saved.id),
        "name": name,
        "display_name": display_name,
        "display_name_source": display_name_source,
        "type": on_file.map(|saved| saved.kind.clone()),
        "user_name": on_file.and_then(|saved| saved.user_name.clone()),
        "copper": copperpour_sexp::layers::is_copper_name(name),
    })
}

/// The `get_layer_list` payload. One builder, so the response shape cannot
/// depend on which board source answered.
fn layer_list_body(
    layers: Vec<serde_json::Value>,
    copper_layer_count: usize,
    sources: serde_json::Value,
    evidence: serde_json::Value,
    note: Option<String>,
) -> CallToolResult {
    let mut body = json!({
        "count": layers.len(),
        "copper_layer_count": copper_layer_count,
        "layers": layers,
    });
    board_source::provenance(&mut body, sources, evidence);
    if let Some(note) = note {
        body["file_backed_fields_note"] = json!(note);
    }
    CallToolResult::json(&body)
}

/// The saved stackup, reported as itself.
fn saved_layer_list(
    board_path: &std::path::Path,
    why: &board_source::SavedBoard,
) -> CallToolResult {
    let stack = match saved_stackup(board_path) {
        Ok(stack) => stack,
        Err(error) => {
            let reason = error.to_string();
            let kind = match &error {
                SavedStackupError::Io(io_err) if io_err.kind() == std::io::ErrorKind::NotFound => {
                    ToolErrorKind::file_not_found(board_path)
                }
                SavedStackupError::Io(_) => ToolErrorKind::HandlerError {
                    reason: reason.clone(),
                },
                SavedStackupError::Malformed(_) => ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
            };
            return CallToolResult::error_kind(
                kind,
                format!(
                    "The layer list could not be read from '{}': {reason}.",
                    board_path.display()
                ),
            );
        }
    };
    let layers: Vec<serde_json::Value> = stack
        .iter()
        .map(|layer| {
            let display_name = layer.user_name.as_deref().unwrap_or(&layer.name);
            layer_json(
                &layer.name,
                display_name,
                board_source::FROM_SAVED_BOARD,
                Some(layer),
            )
        })
        .collect();
    layer_list_body(
        layers,
        copperpour_sexp::layers::copper(&stack).len(),
        json!({
            "enabled_layers": board_source::FROM_SAVED_BOARD,
            "layer_ids": board_source::FROM_SAVED_BOARD,
            "layer_names": board_source::FROM_SAVED_BOARD,
            "layer_user_names": board_source::FROM_SAVED_BOARD,
            "layer_types": board_source::FROM_SAVED_BOARD,
            "copper_layer_count": board_source::FROM_DERIVED,
        }),
        why.evidence(),
        None,
    )
}

async fn handle_get_layer_list(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };

    let observation = board_source::read_board(
        ctx,
        &board_path,
        source,
        "layer list",
        |client, document| client.get_enabled_layers_with_names_in(document),
    )
    .await?;

    // Read the file only once an answer is going to be built from it. A
    // refusal never touches it, and parsing a board to reach the `(layers …)`
    // block near its top means reading every footprint, track and zone below.
    let enabled = match observation {
        board_source::BoardRead::Refused(refusal) => return Ok(refusal),
        board_source::BoardRead::Saved(why) => return Ok(saved_layer_list(&board_path, &why)),
        board_source::BoardRead::Live(enabled) => enabled,
    };

    // KiCad names the enabled set by its own layer enum, which is not the
    // ordinal the file writes, so the file's entry is joined by canonical name
    // rather than by id.
    let saved = saved_stackup(&board_path);
    let stack = saved.as_deref().unwrap_or(&[]);
    let layer_names_source = if enabled
        .layers
        .iter()
        .all(|layer| layer.display_name.is_some())
    {
        board_source::FROM_IPC
    } else {
        "per_layer"
    };
    let layers: Vec<serde_json::Value> = enabled
        .layers
        .iter()
        .map(|layer| {
            let (display_name, source) = layer
                .display_name
                .as_deref()
                .map_or((layer.name.as_str(), board_source::FROM_DERIVED), |name| {
                    (name, board_source::FROM_IPC)
                });
            layer_json(
                &layer.name,
                display_name,
                source,
                stack.iter().find(|saved| saved.name == layer.name),
            )
        })
        .collect();
    let file_backed = if saved.is_ok() {
        board_source::FROM_SAVED_BOARD
    } else {
        board_source::FROM_UNAVAILABLE
    };
    Ok(layer_list_body(
        layers,
        enabled.copper_layer_count as usize,
        json!({
            "enabled_layers": board_source::FROM_IPC,
            "layer_ids": file_backed,
            "layer_names": layer_names_source,
            "layer_user_names": file_backed,
            "layer_types": file_backed,
            "copper_layer_count": board_source::FROM_IPC,
        }),
        board_source::live_evidence(),
        saved.err().map(|reason| {
            format!(
                "The saved board file could not be read ({reason}), so the layer id, type and \
                 saved user name are null."
            )
        }),
    ))
}

async fn handle_add_layer(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let layer_name = match require_str(args, "layer_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    // Fail closed on a name KiCad does not define. The layer set is closed, and
    // a board carrying an unknown name does not open at all — so writing one
    // returns success and hands back a file the user cannot load. Verified
    // against KiCAD 10: `(53 "User.8" user)` loads, `(53 "TestLayer" user)` is
    // refused with "Failed to load board". A canonical name has the id KiCad
    // gives it, which is the one written.
    let Some(new_id) = copperpour_sexp::layers::kicad_id(&layer_name) else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_name".to_string(),
                reason: format!("'{layer_name}' is not a canonical KiCad layer name"),
            },
            format!(
                "'{layer_name}' is not a KiCAD layer name, and a board containing one \
                 cannot be opened. Names are fixed: F.Cu, B.Cu, In1.Cu..In30.Cu, \
                 User.1..User.45, and the technical layers (Edge.Cuts, F.Mask, …). \
                 To give a layer your own label, add the canonical layer and set its \
                 user name — `(53 \"User.8\" user \"{layer_name}\")`."
            ),
        ));
    };

    // The types KiCad 10 writes for the layer (`formatBoardLayers`): a copper
    // type on copper, `user`, `front` or `back` on `User.<n>`, and `user` on
    // the rest. The first is the default.
    let layer_types: &[&str] = if copperpour_sexp::layers::is_copper_name(&layer_name) {
        &["signal", "power", "mixed", "jumper"]
    } else if layer_name.starts_with("User.") {
        &["user", "front", "back"]
    } else {
        &["user"]
    };
    let layer_type = args["layer_type"].as_str().unwrap_or(layer_types[0]);
    if !layer_types.contains(&layer_type) {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_type".to_string(),
                reason: format!("KiCad does not give {layer_name} the type '{layer_type}'"),
            },
            format!(
                "KiCad does not give {layer_name} the type '{layer_type}'; it takes one of \
                 {}. Nothing was written.",
                layer_types.join(", ")
            ),
        ));
    }

    let content = read_consistent(&board_path)?;

    // Find the (layers ...) block and insert before its closing paren
    let layers_pos = match content.find("(layers") {
        Some(p) => p,
        None => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: "No (layers) section found".to_string(),
                },
                "No (layers) section found".to_string(),
            ))
        }
    };

    // Close of the layers block, by paren balance. The previous probe looked for
    // a literal "\n  )", which a tab-indented KiCad 10 file never contains; the
    // fallback then found the first ')' in the block — the close of the *first
    // layer entry* — and the new layer was written inside it.
    let close = match close_of_block(&content, layers_pos) {
        Some(p) => p,
        None => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: "Unbalanced (layers) block; refusing to write".to_string(),
                },
                "Unbalanced (layers) block; refusing to write".to_string(),
            ))
        }
    };

    // A layer the table already has is refused, not written a second time.
    let tree = match parse_sexp(&content) {
        Ok(tree) => tree,
        Err(error) => {
            let reason = error.to_string();
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: board_path.display().to_string(),
                    reason: reason.clone(),
                },
                reason,
            ));
        }
    };
    if copperpour_sexp::layers::layers(&tree)
        .iter()
        .any(|layer| layer.name == layer_name)
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "layer_name".to_string(),
                reason: format!("'{layer_name}' is already in the board's layer table"),
            },
            format!("'{layer_name}' is already in the board's layer table. Nothing was written."),
        ));
    }
    // Insert after the last entry rather than immediately before the close, so
    // the newline and indent that already sit in front of `)` stay in front of
    // it and the block keeps KiCad's own layout.
    let insert_pos = content[..close].trim_end().len();

    // Match whatever the file already indents entries with, rather than
    // hardcoding spaces into a file that may be tab-indented.
    let indent = entry_indent(&content, layers_pos).unwrap_or_else(|| "    ".to_string());
    let new_layer = format!("\n{indent}({new_id} \"{layer_name}\" {layer_type})");
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_layer",
        content,
        vec![SexpEdit::insert(insert_pos, new_layer)],
    )? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "added_layer": layer_name, "id": new_id, "type": layer_type
    })))
}

async fn handle_set_active_layer(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let layer = match require_str(args, "layer") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    Ok(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::UnsupportedCapability {
            capability: "set_active_layer".to_string(),
            kicad_version: None,
        },
        format!(
            "Cannot set active layer '{layer}' for '{}': active layer is editor-session state, and the bundled stable KiCad IPC protocol does not expose a supported mutation or readback. The board file was not changed.",
            board_path.display()
        ),
    ))
}

#[cfg(test)]
mod active_layer_refusal_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::{BoardAccess, ServerConfig};
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    fn body(result: &CallToolResult) -> serde_json::Value {
        let text = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text,
            other => panic!("expected text result, got {other:?}"),
        };
        serde_json::from_str(text).expect("structured tool result")
    }

    #[tokio::test]
    async fn set_active_layer_is_typed_unsupported_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("safe.kicad_pcb");
        let original = b"(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(setup\n\t\t(pad_to_mask_clearance 0)\n\t)\n)\n";
        std::fs::write(&board, original).unwrap();

        let result = handle_set_active_layer(
            &json!({"board": board.to_str().unwrap(), "layer": "B.Cu"}),
            &test_ctx(),
        )
        .await
        .unwrap();

        assert!(result.is_error);
        let body = body(&result);
        assert_eq!(body["error"]["kind"], "unsupported_capability");
        assert_eq!(body["error"]["capability"], "set_active_layer");
        assert!(body["message"].as_str().unwrap().contains("not changed"));
        assert_eq!(std::fs::read(&board).unwrap(), original);
    }

    #[test]
    fn set_active_layer_catalogue_discloses_refusal_and_no_file_write_contract() {
        let tool = tools()
            .into_iter()
            .find(|tool| tool.name == "set_active_layer")
            .expect("registered tool");

        assert_eq!(tool.board_access, BoardAccess::Unsupported);
        assert!(tool.description.contains("unsupported_capability"));
        assert!(tool.description.contains("never writes"));
        assert!(!tool.description.contains("recorded in the board file"));
    }
}

async fn handle_add_board_outline(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let corner_radius = match args.get("corner_radius") {
        None | Some(serde_json::Value::Null) => 0.0,
        Some(value) => match value.as_f64() {
            Some(radius) => radius,
            None => {
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "corner_radius".to_string(),
                        reason: "must be a number".to_string(),
                    },
                    "Argument 'corner_radius' must be a number",
                ));
            }
        },
    };
    let primitives = match rounded_rectangle_outline(x1, y1, x2, y2, corner_radius) {
        Ok(primitives) => primitives,
        Err((field, reason)) => {
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: field.to_string(),
                    reason: reason.clone(),
                },
                format!("Argument '{field}' is invalid: {reason}"),
            ));
        }
    };
    let w = 0.05_f64;
    let line_count = primitives
        .iter()
        .filter(|primitive| matches!(primitive, OutlinePrimitive::Line { .. }))
        .count();
    let arc_count = primitives.len() - line_count;

    let items = outline_items(&primitives, w);
    let fallback_reason = match attempt_ipc_write(ctx, &board_path, "board outline", move |c| {
        c.create_items(items).map(|_| ())
    })
    .await?
    {
        BoardWrite::Ipc(()) => {
            return Ok(CallToolResult::json(&json!({
                "x1": x1, "y1": y1, "x2": x2, "y2": y2,
                "width": (x2-x1).abs(), "height": (y2-y1).abs(),
                "corner_radius": corner_radius,
                "line_count": line_count, "arc_count": arc_count,
                "source": "ipc"
            })))
        }
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::File(reason) => reason,
    };

    let outline = format_outline(&primitives, "Edge.Cuts", w);

    let content = read_consistent(&board_path)?;
    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_board_outline",
        content,
        vec![SexpEdit::insert(close_pos, outline)],
    )? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "x1": x1, "y1": y1, "x2": x2, "y2": y2,
        "width": (x2-x1).abs(), "height": (y2-y1).abs(),
        "corner_radius": corner_radius,
        "line_count": line_count, "arc_count": arc_count,
        "source": "file",
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

pub(super) fn graphic_json(
    uuid: &str,
    kind: &str,
    layer: &str,
    origin: Option<(f64, f64)>,
) -> serde_json::Value {
    json!({
        "uuid": uuid,
        "type": kind,
        "layer": layer,
        "x": origin.map(|(x, _)| x),
        "y": origin.map(|(_, y)| y),
    })
}

async fn handle_delete_graphics(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let uuids = match opt_str_list(args, "uuids") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let kinds = match opt_str_list(args, "types") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let layer = args["layer"].as_str().map(str::to_string);
    let dry_run = args["dry_run"].as_bool().unwrap_or(false);

    if let Some(unknown) = kinds
        .iter()
        .flatten()
        .find(|kind| !GRAPHIC_KINDS.contains(&kind.as_str()))
    {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "types".to_string(),
                reason: format!("unknown graphic type '{unknown}'"),
            },
            format!(
                "Unknown graphic type '{unknown}'. Valid types: {}.",
                GRAPHIC_KINDS.join(", ")
            ),
        ));
    }

    let filter = GraphicFilter {
        uuids,
        kinds,
        layer,
    };
    // An unfiltered call would wipe every graphic on the board. That is never
    // what a caller means by omitting the arguments, so it has to be spelled
    // out — layer by layer, or by UUID.
    if filter.is_empty() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "filter".to_string(),
                reason: "at least one of 'uuids', 'layer', or 'types' is required".to_string(),
            },
            "delete_graphics needs a filter: pass 'layer' (e.g. 'Edge.Cuts'), 'uuids', \
             or 'types'. Run it with dry_run to see what a filter would match."
                .to_string(),
        ));
    }

    // The board KiCad holds first. The fallback gate is the typed transport
    // classification plus session memory: file mode is available only when
    // this server has never observed the requested board live.
    let ipc_board = board_path.clone();
    let ipc_filter = filter.clone();
    let attempt = attempt_ipc_write(ctx, &board_path, "graphic deletion", move |c| {
        let document = c.find_open_board(&ipc_board)?;
        let matched: Vec<copperpour_ipc::IpcGraphic> = c
            .get_board_graphics_in(document.clone())?
            .into_iter()
            .filter(|g| ipc_filter.matches(&g.uuid, &g.kind, &g.layer))
            .collect();
        if !dry_run {
            if let Some(anonymous) = matched.iter().find(|g| g.uuid.is_empty()) {
                anyhow::bail!(
                    "KiCad returned a {} on {} with no identifier, so it cannot be deleted; \
                     nothing was deleted",
                    anonymous.kind,
                    anonymous.layer
                );
            }
            c.delete_items_in(document, matched.iter().map(|g| g.uuid.clone()).collect())?;
        }
        Ok(matched)
    })
    .await?;

    let (graphics, source, fallback_reason) = match attempt {
        BoardWrite::Ipc(matched) => (
            matched
                .iter()
                .map(|g| {
                    graphic_json(
                        &g.uuid,
                        &g.kind,
                        &g.layer,
                        g.origin.as_ref().map(|p| (p.x, p.y)),
                    )
                })
                .collect::<Vec<_>>(),
            "ipc",
            None,
        ),
        BoardWrite::Refused(result) => return Ok(result),
        BoardWrite::File(reason) => {
            let content = read_consistent(&board_path)?;
            let matched: Vec<FileGraphic> = read_file_graphics(&content)
                .into_iter()
                .filter(|g| filter.matches(&g.uuid, g.kind, &g.layer))
                .collect();
            let graphics = matched
                .iter()
                .map(|g| graphic_json(&g.uuid, g.kind, &g.layer, g.origin))
                .collect::<Vec<_>>();

            if !dry_run && !matched.is_empty() {
                let edits = matched
                    .iter()
                    .map(|g| SexpEdit::delete(g.span.0, g.span.1))
                    .collect();
                if let Some(conflict) =
                    write_board_edits(&board_path, "delete_graphics", content, edits)?
                {
                    return Ok(conflict);
                }
            }
            (graphics, "file", Some(reason))
        }
    };

    Ok(CallToolResult::json(&json!({
        "count": graphics.len(),
        "deleted": if dry_run { 0 } else { graphics.len() },
        "dry_run": dry_run,
        "graphics": graphics,
        "source": source,
        "fallback_reason": fallback_reason.as_ref().map(NoLiveBoard::evidence),
        "warning": if source == "file" && !dry_run {
            fallback_reason.as_ref().map(NoLiveBoard::warning)
        } else {
            None
        }
    })))
}

async fn handle_add_mounting_hole(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let drill_diameter_mm = args["drill_diameter"].as_f64().unwrap_or(3.2);
    let reference = args["reference"].as_str().unwrap_or("H1").to_string();

    // The name must be one stock KiCad resolves (#462). A drill with no
    // shipped footprint is refused here, before any transport is dialled or
    // any byte written.
    let Some(spec) = MountingHoleSpec::new(drill_diameter_mm, reference) else {
        return Ok(mounting_hole_refusal(drill_diameter_mm));
    };

    // Prefer KiCad's own footprint. When `MountingHole.pretty` resolves from
    // this machine (project or global fp-lib-table, or a discovered install),
    // the hole placed is that library footprint — pads, courtyard, comments
    // layer circle and all — exactly as `place_component` would place it, so
    // the name and the geometry are KiCad's and `lib_footprint_mismatch` has
    // nothing to say. Without a resolvable library, Copperpour's own NPTH
    // geometry is written under the same shipped name and the response says
    // so.
    let library_source = super::pcb_components::resolve_footprint_file(&spec.lib_id, &board_path)
        .ok()
        .and_then(|path| {
            std::fs::read_to_string(&path)
                .ok()
                .map(|source| (path, source))
        });
    let geometry = if library_source.is_some() {
        "library"
    } else {
        "inline"
    };
    let text_offset = mounting_hole_text_offset(spec.drill_diameter_mm);
    let prepared = match &library_source {
        Some((library_path, source)) => {
            match super::pcb_components::PreparedFootprintPlacement::from_library(
                source,
                &spec.lib_id,
                &spec.reference,
                None,
                x,
                y,
                0.0,
                "F.Cu",
                board_path.parent(),
            ) {
                Ok(prepared) => prepared,
                Err(error) => {
                    let message = error.to_string();
                    return Ok(CallToolResult::error_kind(
                        ToolErrorKind::MalformedFile {
                            path: library_path.display().to_string(),
                            reason: message.clone(),
                        },
                        message,
                    ));
                }
            }
        }
        None => super::pcb_components::PreparedFootprintPlacement::from_inline(
            "MountingHole".to_string(),
            vec![mounting_hole_pad(spec.drill_diameter_mm)],
            Vec::new(),
            copperpour_ipc::IpcFieldPlacement {
                reference_at: Some((0.0, text_offset, 0.0)),
                value_at: Some((0.0, -text_offset, 0.0)),
            },
            format_npth_footprint(x, y, &spec),
        ),
    };
    let geometry_note = (geometry == "inline").then(|| {
        format!(
            "KiCad's MountingHole library was not resolvable from this machine, so Copperpour's \
             own unplated-hole geometry was placed under the shipped name {}; KiCad may \
             report lib_footprint_mismatch until the footprint is updated from the library",
            spec.lib_id
        )
    });

    // A mounting hole is a footprint, so the same rule as every other
    // board-mutating tool applies (see `attempt_ipc_write`): the request must
    // name the board KiCAD has open, and only an IPC transport that was never
    // reached may fall back to editing the file.
    let requested_board = board_path.clone();
    let lib_id_ipc = spec.lib_id.clone();
    let reference_ipc = spec.reference.clone();
    let prepared_ipc = prepared.clone();
    let attempt = attempt_ipc_write(ctx, &board_path, "mounting hole", move |c| {
        let (carried, older_kicad) = prepared_ipc.resolve_kicad_carried(c)?;
        let item = prepared_ipc.ipc_item(&lib_id_ipc, &reference_ipc, x, y, carried)?;
        let fp = c.place_footprint_item(&requested_board, &reference_ipc, item)?;
        Ok((fp, older_kicad))
    })
    .await?;

    match attempt {
        BoardWrite::Ipc((fp, older_kicad)) => {
            let mut response = json!({
                "reference": fp.reference, "x": fp.position.x, "y": fp.position.y,
                "drill_diameter": spec.drill_diameter_mm, "footprint": fp.footprint,
                "geometry": geometry,
                "geometry_note": geometry_note,
                "source": "ipc"
            });
            let not_carried = prepared.not_carried(older_kicad.as_ref());
            if !not_carried.is_empty() {
                response["not_carried"] = json!(not_carried);
            }
            Ok(CallToolResult::json(&response))
        }
        BoardWrite::Refused(err) => Ok(err),
        BoardWrite::File(reason) => {
            // No live KiCad now, and this board was not observed live during
            // the current server session: use the guarded file path.
            // Duplicate-reference rejection, atomic insertion, and identity-
            // bound readback are one operation for both library and inline
            // geometry.
            let footprint = match insert_mounting_hole_file(&board_path, &spec, &prepared) {
                Ok(footprint) => footprint,
                Err(result) => return Ok(result),
            };

            Ok(CallToolResult::json(&json!({
                "reference": spec.reference, "x": x, "y": y,
                "drill_diameter": spec.drill_diameter_mm,
                "footprint": footprint,
                "geometry": geometry,
                "geometry_note": geometry_note,
                "source": "file",
                "fallback_reason": reason.evidence(),
                "warning": reason.warning()
            })))
        }
    }
}

/// Read `layer` (required when there is no `default`), refusing a name KiCad
/// has no board layer for before the IPC or file path runs (#844). KiCad 10
/// does not validate an item's layer, and answered `BL_UNDEFINED` in footprint
/// graphics with a crash (#237); it also refuses to load a board whose items
/// name an undefined layer.
///
/// Returns the canonical name: KiCad refuses to load an item named by its
/// display name, such as `F.Silkscreen` (#99). A layer number KiCad never
/// writes (`In01.Cu`, `In+1.Cu`) is refused, not read as `In1.Cu`.
fn board_layer_arg(
    args: &serde_json::Value,
    default: Option<&str>,
) -> Result<String, CallToolResult> {
    let layer = layer_arg(args, default)?;
    match builders::layer_name(builders::layer_from_name(layer)) {
        // Only the fixed layers have display names; a numbered one must be
        // spelled exactly.
        Some(canonical)
            if canonical == layer
                || !(canonical.starts_with("In") || canonical.starts_with("User.")) =>
        {
            Ok(canonical.to_string())
        }
        _ => Err(invalid_arg(
            "layer",
            &format!(
                "'{layer}' is not a KiCad board layer; use one such as F.Cu, B.Cu, \
                 In1.Cu..In30.Cu, F.SilkS, B.SilkS, Edge.Cuts or User.1..User.45"
            ),
        )),
    }
}

/// `layer`, or `default` when it is absent; required when there is none.
fn layer_arg<'a>(
    args: &'a serde_json::Value,
    default: Option<&'a str>,
) -> Result<&'a str, CallToolResult> {
    match default {
        Some(default) if args["layer"].is_null() => Ok(default),
        _ => require_str(args, "layer"),
    }
}

/// As [`board_layer_arg`], for a track: only copper, spelled as KiCad writes
/// it (#205). Copper has no display names, so `In01.Cu` is refused, and the
/// refusal names the layer the caller sent.
pub(super) fn copper_layer_arg(
    args: &serde_json::Value,
    default: Option<&str>,
) -> Result<String, CallToolResult> {
    let layer = layer_arg(args, default)?;
    if copperpour_sexp::layers::is_copper_name(layer)
        && builders::layer_name(builders::layer_from_name(layer)) == Some(layer)
    {
        Ok(layer.to_string())
    } else {
        Err(invalid_arg(
            "layer",
            &format!("'{layer}' is not a KiCad copper layer; use F.Cu, B.Cu or In1.Cu..In30.Cu"),
        ))
    }
}

#[cfg(test)]
mod board_layer_arg_tests {
    use super::*;

    // A direct handler call skips the schema gate, so the helper itself must
    // refuse a non-string `layer` rather than substitute the default.
    #[test]
    fn a_layer_that_is_not_a_string_is_refused_not_defaulted() {
        for layer in [json!(37), json!(["F.Cu"])] {
            let error = board_layer_arg(&json!({ "layer": layer }), Some("F.SilkS")).unwrap_err();
            assert_eq!(
                crate::mcp::error::extract_error_kind(&error).as_deref(),
                Some("invalid_argument"),
                "{layer}"
            );
        }
        for absent in [json!({}), json!({ "layer": null })] {
            assert_eq!(
                board_layer_arg(&absent, Some("F.SilkS")).unwrap(),
                "F.SilkS"
            );
        }
    }
}

fn optional_positive_mm(
    args: &serde_json::Value,
    field: &str,
) -> Result<Option<f64>, CallToolResult> {
    match &args[field] {
        serde_json::Value::Null => Ok(None),
        value => {
            let Some(v) = value.as_f64().filter(|v| v.is_finite()) else {
                return Err(invalid_arg(field, "must be a finite number of millimetres"));
            };
            if v <= 0.0 {
                return Err(invalid_arg(field, "must be greater than zero"));
            }
            let nm = (v * 1_000_000.0).round();
            if !nm.is_finite() || nm > f64::from(i32::MAX) {
                return Err(invalid_arg(
                    field,
                    "is outside KiCad's board coordinate range (about ±2147 mm)",
                ));
            }
            let rounded = round6(v);
            if rounded <= 0.0 {
                return Err(invalid_arg(field, "rounds to zero millimetres"));
            }
            Ok(Some(v))
        }
    }
}

fn optional_bool_arg(args: &serde_json::Value, field: &str) -> Result<bool, CallToolResult> {
    match &args[field] {
        serde_json::Value::Null => Ok(false),
        serde_json::Value::Bool(v) => Ok(*v),
        _ => Err(invalid_arg(field, "must be true or false")),
    }
}

async fn handle_add_board_text(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let text = match require_str(args, "text") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let layer = match board_layer_arg(args, Some("F.SilkS")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let size = match optional_positive_mm(args, "size") {
        Ok(v) => v.unwrap_or(1.0),
        Err(e) => return Ok(e),
    };
    let rotation = match &args["rotation"] {
        serde_json::Value::Null => 0.0,
        value => match value.as_f64().filter(|v| v.is_finite()) {
            Some(v) => v,
            None => return Ok(invalid_arg("rotation", "must be a finite number")),
        },
    };
    let size_written = round6(size);
    let thickness = match optional_positive_mm(args, "thickness") {
        Ok(Some(v)) => v,
        Ok(None) => {
            let derived = round6(size_written * 0.15);
            if !derived.is_finite() || derived <= 0.0 {
                return Ok(invalid_arg(
                    "size",
                    "is too small to derive a positive stroke thickness",
                ));
            }
            derived
        }
        Err(e) => return Ok(e),
    };
    let thickness_written = round6(thickness);
    let mirror = match optional_bool_arg(args, "mirror") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let bold = match optional_bool_arg(args, "bold") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let italic = match optional_bool_arg(args, "italic") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    // Rounded to the six decimals KiCad writes: a caller passing back a
    // coordinate an older response reported (54.60999999999999, #747) would
    // otherwise write that noise into the board (#838).
    let at = [round6(x), round6(y), round6(rotation)];
    // Rounding scales by 1e6, so a value near f64::MAX becomes `inf`, which
    // KiCad cannot load.
    for (field, value) in ["x", "y", "rotation"].into_iter().zip(at) {
        if !value.is_finite() {
            return Ok(invalid_arg(field, "must be a finite number of millimetres"));
        }
    }

    let text_ipc = text.clone();
    let layer_ipc = layer.clone();
    let style = builders::BoardTextStyle {
        stroke_width_mm: thickness_written,
        mirror,
        bold,
        italic,
    };
    let fallback_reason = match attempt_ipc_write(ctx, &board_path, "board text", move |c| {
        let bt = builders::board_text_with_style(
            &layer_ipc,
            &text_ipc,
            x,
            y,
            size_written,
            rotation,
            style,
        );
        let any = builders::pack_any(&bt, "kiapi.board.types.BoardText");
        c.create_items(vec![any]).map(|_| ())
    })
    .await?
    {
        BoardWrite::Ipc(()) => {
            return Ok(CallToolResult::json(&json!({
                "text": text, "x": x, "y": y, "layer": layer, "size": size,
                "thickness": thickness, "mirror": mirror, "bold": bold, "italic": italic,
                "source": "ipc"
            })))
        }
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::File(reason) => reason,
    };

    let effects = GrTextEffects {
        size: size_written,
        thickness: thickness_written,
        mirror,
        bold,
        italic,
    };
    let uuid = new_uuid();
    let gr_text = format_gr_text(&text, at, &layer, effects, &uuid);
    let content = read_consistent(&board_path)?;
    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_board_text",
        content,
        vec![SexpEdit::insert(close_pos, gr_text)],
    )? {
        return Ok(conflict);
    }

    let landed = std::fs::read_to_string(&board_path)
        .map_err(|e| format!("the saved board could not be re-read: {e}"))
        .and_then(|content| gr_text_landed(&content, &uuid, at, effects));
    if let Err(reason) = landed {
        return Ok(crate::tools::mutation_outcome_uncertain(
            &board_path,
            "add_board_text",
            reason,
        ));
    }

    Ok(CallToolResult::json(&json!({
        "text": text, "x": x, "y": y, "layer": layer, "size": size,
        "thickness": thickness, "mirror": mirror, "bold": bold, "italic": italic,
        "source": "file",
        "fallback_reason": fallback_reason.evidence(),
        "warning": fallback_reason.warning()
    })))
}

/// Confirm `content` holds the board text `uuid` at its own `(at x y rotation)`
/// with the requested font size, stroke thickness and style flags, or say why not.
fn gr_text_landed(
    content: &str,
    uuid: &str,
    at: [f64; 3],
    expected: GrTextEffects,
) -> Result<(), String> {
    let tree = parse_sexp(content).map_err(|e| format!("the saved board cannot be parsed: {e}"))?;
    let written = tree
        .find_all("gr_text")
        .into_iter()
        .find(|text| text.find_str("uuid") == Some(uuid))
        .ok_or_else(|| format!("the saved board has no text {uuid}"))?;
    match parse_at(written) {
        Some((x, y, rotation)) if [x, y, rotation] == at => {}
        found => {
            return Err(format!(
                "text {uuid} is at {found:?} in the saved board, not at {at:?}"
            ));
        }
    }
    let effects = written
        .find("effects")
        .ok_or_else(|| format!("text {uuid} has no (effects ...) block in the saved board"))?;
    let font = effects
        .find("font")
        .ok_or_else(|| format!("text {uuid} has no (font ...) block in the saved board"))?;
    let size = font
        .find("size")
        .and_then(|s| Some((s.get_f64(1)?, s.get_f64(2)?)));
    if size != Some((expected.size, expected.size)) {
        return Err(format!(
            "text {uuid} has font size {size:?} in the saved board, not ({}, {})",
            expected.size, expected.size
        ));
    }
    let thickness = font.find_f64("thickness");
    if thickness != Some(expected.thickness) {
        return Err(format!(
            "text {uuid} has thickness {thickness:?} in the saved board, not {}",
            expected.thickness
        ));
    }
    let font_flag = |name: &str| {
        font.find(name)
            .and_then(|n| n.get(1).and_then(|v| v.as_str()))
            == Some("yes")
    };
    let bold = font_flag("bold");
    if bold != expected.bold {
        return Err(format!(
            "text {uuid} has bold={bold} in the saved board, not {}",
            expected.bold
        ));
    }
    let italic = font_flag("italic");
    if italic != expected.italic {
        return Err(format!(
            "text {uuid} has italic={italic} in the saved board, not {}",
            expected.italic
        ));
    }
    let mirrored = effects.find("justify").is_some_and(|j| {
        j.children()
            .unwrap_or(&[])
            .iter()
            .skip(1)
            .any(|c| c.as_str() == Some("mirror"))
    });
    if mirrored != expected.mirror {
        return Err(format!(
            "text {uuid} has mirror={mirrored} in the saved board, not {}",
            expected.mirror
        ));
    }
    Ok(())
}

/// Why KiCad cannot take a command now, and what the caller does about it,
/// when `error` is KiCad answering one of [`UNREADY_STATUSES`]. A KiCad still
/// starting refuses the board lookup before `add_zone` gets this far.
fn unready_status(error: &anyhow::Error) -> Option<(&'static str, &'static str)> {
    let status = copperpour_ipc::client::ApiStatusError::from_error(error)?;
    UNREADY_STATUSES
        .contains(&status.code_name.as_str())
        .then(|| unready(&status.code_name))
}

/// Shared implementation of `add_zone` and its `add_copper_pour` alias.
///
/// IPC first: with KiCAD live on the board, the zone is created through the
/// API and refilled, so it appears immediately and is part of the user's undo
/// stack. Only when no live KiCAD answers does this fall back to inserting the
/// `(zone …)` S-expression, which is reported with an explicit warning — a
/// file-only edit is invisible to an open pcbnew and is discarded by its next
/// save (#192), and that is exactly what `add_zone` used to do unconditionally.
pub(crate) async fn add_zone_impl(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match board_layer_arg(args, None) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let clearance = args["clearance"]
        .as_f64()
        .unwrap_or(DEFAULT_ZONE_CLEARANCE_MM);
    let min_width = args["min_width"]
        .as_f64()
        .unwrap_or(DEFAULT_ZONE_MIN_WIDTH_MM);
    let zone_name = args["name"].as_str().unwrap_or("").to_string();
    let priority = args["priority"].as_u64().unwrap_or(0) as u32;
    let connection = match PadConnection::parse(args["pad_connection"].as_str()) {
        Ok(v) => v,
        Err(message) => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "pad_connection".to_string(),
                    reason: message.clone(),
                },
                message,
            ))
        }
    };
    let fill = match ZoneFill::from_args(args, min_width) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let pts_arr = match args["points"].as_array() {
        Some(a) => a.clone(),
        None => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "points".to_string(),
                    reason: "must be an array".to_string(),
                },
                "Missing 'points' array".to_string(),
            ))
        }
    };

    // A polygon is not a batch: a zone without one of its vertices covers
    // other copper than asked, so a vertex missing `x` or `y` refuses the call.
    let mut points: Vec<(f64, f64)> = Vec::with_capacity(pts_arr.len());
    for (i, p) in pts_arr.iter().enumerate() {
        let coordinate = |key: &str| p[key].as_f64().ok_or(format!("points[{i}].{key}"));
        match (coordinate("x"), coordinate("y")) {
            (Ok(x), Ok(y)) => points.push((x, y)),
            (Err(field), _) | (_, Err(field)) => {
                return Ok(crate::tools::invalid_arg(&field, "missing or not a number"));
            }
        }
    }

    if points.len() < 3 {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "points".to_string(),
                reason: "must contain at least 3 points".to_string(),
            },
            "Zone requires at least 3 points".to_string(),
        ));
    }

    let describe = || {
        json!({
            "net": net_name,
            "layer": layer,
            "point_count": points.len(),
            "name": zone_name,
            "priority": priority,
            "pad_connection": connection.as_str(),
        })
    };

    let net_ipc = net_name.clone();
    let layer_ipc = layer.clone();
    let name_ipc = zone_name.clone();
    let points_ipc = points.clone();
    // KiCad rejects a zone with no layer on the board as a generic item
    // rejection; named here, before anything is sent, it is the caller's
    // `layer` to correct.
    let ipc_attempt = attempt_ipc_write_in(ctx, &board_path, "zone", move |c, document| {
        // KiCad answering busy or not ready before handling a command means
        // no zone exists. The refusal wraps KiCad's answer, so its status
        // stays the recovery evidence.
        let refuse_unready = |error: anyhow::Error| match unready_status(&error) {
            Some((cause, advice)) => {
                let mut refusal = copperpour_ipc::PreflightRefusal::check_incomplete(
                    format!("{cause}, so no zone was created"),
                    &error,
                );
                refusal.reason = format!("{}. {advice}", refusal.reason);
                error.context(refusal)
            }
            None => error,
        };
        let enabled = c
            .get_enabled_layers_in(document)
            .map_err(refuse_unready)?
            .layers;
        if !enabled.iter().any(|enabled| enabled.name == layer_ipc) {
            return Ok(Err(enabled
                .into_iter()
                .map(|layer| layer.name)
                .collect::<Vec<_>>()));
        }
        let spec = copperpour_ipc::builders::ZoneSpec {
            layer: &layer_ipc,
            net_name: &net_ipc,
            points: &points_ipc,
            clearance_mm: clearance,
            min_thickness_mm: min_width,
            name: &name_ipc,
            priority,
            connection: connection.as_ipc(),
            thermal_gap_mm: fill.thermal_gap,
            thermal_spoke_width_mm: fill.thermal_spoke_width,
            island_mode: fill.islands.as_ipc(),
            // KiCad keeps the area it is sent whatever the mode (`zone.cpp:408`),
            // and a closed board's zone without `(island_area_min …)` reloads
            // with the default, so that is what is sent outside `area`.
            min_island_area_mm2: fill
                .min_island_area_mm2
                .unwrap_or(DEFAULT_MIN_ISLAND_AREA_MM2),
        };
        let added = c.add_zone(&spec).map_err(refuse_unready)?;
        // Once the zone exists, KiCad refusing the refill because it is busy
        // leaves an unfilled zone, which a retry would duplicate.
        let unfilled = match added.refill {
            Ok(()) => None,
            Err(error) if unready_status(&error).is_some() => Some(format!("{error:#}")),
            Err(error) => return Err(error),
        };
        let zone_id = added.id;
        Ok(Ok((zone_id, unfilled)))
    })
    .await?;

    let fallback_reason = match ipc_attempt {
        BoardWrite::Refused(err) => return Ok(err),
        BoardWrite::Ipc(Err(enabled)) => {
            return Ok(crate::tools::invalid_arg(
                "layer",
                &format!(
                    "layer '{layer}' is not enabled on the board; enabled: {}",
                    enabled.join(", ")
                ),
            ))
        }
        BoardWrite::Ipc(Ok((zone_id, unfilled))) => {
            let mut body = describe();
            body["source"] = json!("ipc");
            body["zone_id"] = match zone_id {
                Some(id) => json!(id),
                None => serde_json::Value::Null,
            };
            if let Some(refused) = unfilled {
                body["zones_refilled"] = json!(false);
                body["warning"] = json!(format!(
                    "The zone was created but not filled: KiCad refused the refill ({refused}). \
                     Do not add it again; run refill_zones once KiCad is free."
                ));
            }
            return Ok(CallToolResult::json(&body));
        }
        BoardWrite::File(reason) => reason,
    };

    let content = read_consistent(&board_path)?;
    let tree = copperpour_sexp::parse_sexp(&content)?;
    let Some(net) = copperpour_sexp::net::net_ref_for_write(&tree, &net_name) else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "net_name".to_string(),
                reason: format!("net '{net_name}' is not declared in the board's net table"),
            },
            format!(
                "Net '{net_name}' is not declared in {}'s net table. On this legacy-format board \
                 a zone must reference a declared net id — writing it anyway would attach the \
                 copper to net 0, the unconnected pseudo-net (#192). Declare it first with \
                 add_net, or check the name with get_nets_list.",
                board_path.display()
            ),
        ));
    };
    let zone_sexp = format_zone_polygon(
        &net, &layer, clearance, min_width, &points, &zone_name, priority, connection, &fill,
    );

    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "add_zone",
        content,
        vec![SexpEdit::insert(close_pos, zone_sexp)],
    )? {
        return Ok(conflict);
    }

    let mut body = describe();
    body["source"] = json!("file");
    body["fallback_reason"] = fallback_reason.evidence();
    body["warning"] = json!(fallback_reason.warning());
    Ok(CallToolResult::json(&body))
}

async fn handle_add_zone(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    add_zone_impl(args, ctx).await
}

async fn handle_import_svg_logo(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let svg_path = get_path(args, "svg")?;
    let width_mm = match require_f64(args, "width_mm") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x = args["x"].as_f64().unwrap_or(0.0);
    let y = args["y"].as_f64().unwrap_or(0.0);
    let layer = match board_layer_arg(args, Some("F.SilkS")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let svg_content = std::fs::read_to_string(&svg_path)?;
    let logo = crate::tools::svg_import::extract_polygons(&svg_content)?;
    if logo.polygons.is_empty() {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "svg".to_string(),
                reason: "No fillable paths found in the SVG (only <path> elements are supported)."
                    .to_string(),
            },
            "No fillable paths found in the SVG (only <path> elements are supported).".to_string(),
        ));
    }

    let placed =
        crate::tools::svg_import::scale_and_place(&logo.polygons, logo.width, width_mm, x, y);

    let layer_ipc = layer.clone();
    let placed_ipc = placed.clone();
    let ipc_attempt = attempt_ipc_write(ctx, &board_path, "SVG logo", move |c| {
        let shape = builders::board_polygon(&layer_ipc, 0.0, true, &placed_ipc);
        let any = builders::pack_any(&shape, "kiapi.board.types.BoardGraphicShape");
        c.create_items(vec![any]).map(|_| ())
    })
    .await?;
    if let BoardWrite::Refused(err) = ipc_attempt {
        return Ok(err);
    }
    if matches!(ipc_attempt, BoardWrite::Ipc(())) {
        return Ok(CallToolResult::json(&json!({
            "polygon_count": placed.len(),
            "layer": layer,
            "width_mm": width_mm,
            "source": "ipc"
        })));
    }

    let mut sexp = String::new();
    for polygon in &placed {
        sexp.push_str(&format_gr_poly(polygon, &layer));
    }
    let content = read_consistent(&board_path)?;
    let close_pos = content.rfind(')').unwrap_or(content.len());
    if let Some(conflict) = write_board_edits(
        &board_path,
        "import_svg_logo",
        content,
        vec![SexpEdit::insert(close_pos, sexp)],
    )? {
        return Ok(conflict);
    }

    Ok(CallToolResult::json(&json!({
        "polygon_count": placed.len(),
        "layer": layer,
        "width_mm": width_mm,
        "source": "file",
        "warning": FILE_ONLY_EDIT_WARNING
    })))
}

#[cfg(test)]
mod layers_block_tests {
    use super::*;

    // Both indent styles, same content: KiCad 9 writes two spaces, 10 writes tabs.
    const SPACES: &str =
        "(kicad_pcb\n  (layers\n    (0 \"F.Cu\" signal)\n    (2 \"B.Cu\" signal)\n  )\n)";
    const TABS: &str =
        "(kicad_pcb\n\t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(2 \"B.Cu\" signal)\n\t)\n)";

    fn layers_close(content: &str) -> usize {
        close_of_block(content, content.find("(layers").unwrap()).unwrap()
    }

    #[test]
    fn close_of_block_finds_the_same_close_under_either_indent() {
        for content in [SPACES, TABS] {
            let close = layers_close(content);
            // Everything up to the close balances, and the block ends after the
            // last entry rather than inside the first one.
            assert_eq!(&content[close..close + 1], ")");
            assert!(content[..close].contains("B.Cu"));
        }
    }

    #[test]
    fn close_of_block_is_not_the_first_paren_in_the_block() {
        // The old probe fell back to the first ')' — the close of entry one —
        // and wrote the new layer inside it.
        let content = TABS;
        let start = content.find("(layers").unwrap();
        let first = start + content[start..].find(')').unwrap();
        assert_ne!(layers_close(content), first);
    }

    #[test]
    fn close_of_block_ignores_parens_inside_strings() {
        let content = "(kicad_pcb\n\t(layers\n\t\t(0 \"F.Cu)(\" signal)\n\t)\n)";
        let close = layers_close(content);
        assert!(content[..close].contains("F.Cu)("));
    }

    #[test]
    fn close_of_block_refuses_an_unbalanced_block() {
        assert_eq!(close_of_block("(layers\n\t(0 \"F.Cu\" signal)", 0), None);
    }

    #[test]
    fn entry_indent_matches_the_file() {
        assert_eq!(
            entry_indent(SPACES, SPACES.find("(layers").unwrap()).as_deref(),
            Some("    ")
        );
        assert_eq!(
            entry_indent(TABS, TABS.find("(layers").unwrap()).as_deref(),
            Some("\t\t")
        );
    }

    #[test]
    fn entry_indent_declines_an_empty_block_rather_than_guessing() {
        let empty = "(kicad_pcb\n\t(layers\n\t)\n)";
        assert_eq!(entry_indent(empty, empty.find("(layers").unwrap()), None);
    }

    #[test]
    fn layers_canonical_names_match_kicads_own_enum() {
        // Guards copperpour_sexp::layers::is_canonical_name against drift: the
        // authority is KiCAD's BoardLayer enum, shipped in the API protos.
        // Variant name -> file name is `BL_` off, remaining `_` to `.`.
        use copperpour_ipc::gen::kiapi::board::types::BoardLayer;
        let sentinels = ["BL_UNKNOWN", "BL_UNDEFINED", "BL_UNSELECTED"];
        let mut checked = 0;
        for i in 0..=200i32 {
            let Ok(layer) = BoardLayer::try_from(i) else {
                continue;
            };
            let variant = layer.as_str_name();
            if sentinels.contains(&variant) {
                continue;
            }
            let name = variant.trim_start_matches("BL_").replacen('_', ".", 1);
            assert!(
                copperpour_sexp::layers::is_canonical_name(&name),
                "{variant} maps to '{name}', which is_canonical_name rejects"
            );
            checked += 1;
        }
        // Cheap guard against the loop silently matching nothing.
        assert!(checked > 90, "only {checked} layers checked");
    }

    /// #907 through the served dispatch: five layers added to a KiCad 10 board
    /// get the ids and types KiCad 10.0.8 writes for them when it resaves the
    /// board (`add_layer_kicad10.README.md`).
    #[tokio::test]
    async fn add_layer_writes_the_ids_and_types_kicad_writes() {
        let kicad = include_str!("../../tests/fixtures/add_layer_kicad10.kicad_pcb");
        let table = |content: &str| {
            copperpour_sexp::layers::layers(&parse_sexp(content).unwrap())
                .into_iter()
                .map(|layer| (layer.name, (layer.id, layer.kind)))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            &board,
            include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb"),
        )
        .unwrap();
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        for (layer_name, layer_type) in [
            ("User.1", None),
            ("In1.Cu", None),
            ("In2.Cu", Some("power")),
            ("Eco1.User", None),
            ("User.2", Some("front")),
        ] {
            let mut arguments = json!({"board": board, "layer_name": layer_name});
            if let Some(layer_type) = layer_type {
                arguments["layer_type"] = json!(layer_type);
            }
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 907,
                    "method": "tools/call",
                    "params": {"name": "add_layer", "arguments": arguments}
                }))
                .await
                .unwrap();
            let result = response.result.unwrap();
            assert_ne!(result["isError"], json!(true), "{result}");
            let body: serde_json::Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            let (id, kind) = &table(kicad)[layer_name];
            assert_eq!(body["id"], json!(id), "{layer_name}");
            assert_eq!(body["type"], json!(kind), "{layer_name}");
        }
        assert_eq!(
            table(&std::fs::read_to_string(&board).unwrap()),
            table(kicad)
        );
    }
}

/// Shared scaffolding for this module's tests: a `ToolContext` pointed at a
/// given IPC address, and a mock KiCad that answers `GetOpenDocuments` with
/// one board and delegates every other command to the test.
#[cfg(test)]
pub(crate) mod board_mock {
    use crate::router::ToolRouter;
    use crate::test_support::MockIpcServer;
    use crate::tools::{ServerConfig, ToolContext};
    use copperpour_ipc::gen::kiapi;
    use std::sync::Arc;

    /// An empty `address` classifies as transport-unreachable, which is the
    /// file-editing path — no live KiCad needed.
    pub fn ctx_talking_to(address: String) -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: address,
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    /// A rep0 endpoint playing a KiCad that holds `board` open. `respond`
    /// answers the commands the test cares about and returns `None` for the
    /// rest; the socket, the envelope, and the `GetOpenDocuments` answer are
    /// handled here so each test only writes its own command arms.
    pub fn spawn_kicad_holding_board(
        board: &std::path::Path,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        spawn_kicad_holding_boards(&[board], respond)
    }

    /// What KiCad 10.0.5 answers `GetItems` with for a class it will not list
    /// on a board (tables and generators among them), measured 2026-10-03.
    pub const KICAD_CLASS_REFUSAL: &str =
        "none of the requested types are valid for a Board object";

    /// As [`spawn_kicad_holding_board`], refusing `GetItems` for each class in
    /// `refused` with `AS_BAD_REQUEST` and [`KICAD_CLASS_REFUSAL`], as KiCad
    /// 10.0.5 refuses tables and generators.
    pub fn spawn_kicad_holding_board_refusing(
        board: &std::path::Path,
        refused: Vec<kiapi::common::types::KiCadObjectType>,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        spawn_kicad_holding_board_with_reply_override(board, refused, |_| None, respond)
    }

    /// Also let a test replace the IPC envelope for selected commands.
    pub fn spawn_kicad_holding_board_with_reply_override(
        board: &std::path::Path,
        refused: Vec<kiapi::common::types::KiCadObjectType>,
        override_reply: impl Fn(&prost_types::Any) -> Option<kiapi::common::ApiResponse>
            + Send
            + 'static,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        use prost::Message;
        let documents = vec![board_document(&board.to_string_lossy())];
        MockIpcServer::spawn("board-refusing-classes", move |request| {
            let command = request.message.expect("a command");
            let reply = |status: kiapi::common::ApiStatusCode, error: &str, message| {
                kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: status as i32,
                        error_message: error.to_string(),
                    }),
                    header: None,
                    message,
                }
            };
            if let Some(response) = override_reply(&command) {
                return response;
            }
            if command.type_url.ends_with("GetOpenDocuments") {
                return reply(
                    kiapi::common::ApiStatusCode::AsOk,
                    "",
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::GetOpenDocumentsResponse {
                            documents: documents.clone(),
                        },
                        "kiapi.common.commands.GetOpenDocumentsResponse",
                    )),
                );
            }
            if command.type_url.ends_with("GetItems") {
                let asked = kiapi::common::commands::GetItems::decode(command.value.as_slice())
                    .expect("GetItems request");
                if refused
                    .iter()
                    .any(|kind| asked.types.contains(&(*kind as i32)))
                {
                    return reply(
                        kiapi::common::ApiStatusCode::AsBadRequest,
                        KICAD_CLASS_REFUSAL,
                        None,
                    );
                }
            }
            reply(
                kiapi::common::ApiStatusCode::AsOk,
                "",
                respond(&command).or_else(|| empty_saved_board(&command)),
            )
        })
    }

    /// The board text [`empty_saved_board`] answers with.
    pub const EMPTY_SAVED_BOARD: &str =
        "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n)\n";

    /// KiCad's answer to a `SaveDocumentToString` the test left unanswered: a
    /// board with nothing on it. A tool that reads the board text before it
    /// edits a footprint (the groups a footprint owns, #701) then finds
    /// nothing to refuse; a test about that read answers it itself.
    pub fn empty_saved_board(command: &prost_types::Any) -> Option<prost_types::Any> {
        use prost::Message;
        if !command.type_url.ends_with("SaveDocumentToString") {
            return None;
        }
        let request =
            kiapi::common::commands::SaveDocumentToString::decode(command.value.as_slice())
                .expect("SaveDocumentToString request");
        Some(copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::SavedDocumentResponse {
                document: request.document,
                contents: EMPTY_SAVED_BOARD.to_string(),
            },
            "kiapi.common.commands.SavedDocumentResponse",
        ))
    }

    /// As [`spawn_kicad_holding_board`], for the two answers that are not
    /// "the board you asked about": some other project, and nothing at all.
    pub fn spawn_kicad_holding_boards(
        boards: &[&std::path::Path],
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        spawn_kicad_reporting_documents(
            boards
                .iter()
                .map(|board| board_document(&board.to_string_lossy()))
                .collect(),
            respond,
        )
    }

    /// KiCad's answer to a `GetBoundingBox` request: one box for each KIID the
    /// request names, in its order, and nothing else. An empty request gets an
    /// empty answer, which is what KiCad 10.0.5 does on every board and why an
    /// empty request can never measure one (#688). `box_of` gives each KIID's
    /// box as `(x, y, width, height)` in millimetres.
    pub fn kicad_bounding_boxes(
        command: &prost_types::Any,
        box_of: impl Fn(&str) -> (f64, f64, f64, f64),
    ) -> prost_types::Any {
        use prost::Message;
        let request = kiapi::common::commands::GetBoundingBox::decode(command.value.as_slice())
            .expect("GetBoundingBox request");
        let boxes = request
            .items
            .iter()
            .map(|id| {
                let (x, y, w, h) = box_of(&id.value);
                kiapi::common::types::Box2 {
                    position: Some(copperpour_ipc::builders::vec2(x, y)),
                    size: Some(copperpour_ipc::builders::vec2(w, h)),
                }
            })
            .collect();
        copperpour_ipc::builders::pack_any(
            &kiapi::common::commands::GetBoundingBoxResponse {
                items: request.items,
                boxes,
            },
            "kiapi.common.commands.GetBoundingBoxResponse",
        )
    }

    /// One item as `GetItems` lists it: a message of the type KiCad answers `kind` with, carrying
    /// only its KIID.
    pub fn listed_item(
        kind: kiapi::common::types::KiCadObjectType,
        kiid: &str,
    ) -> prost_types::Any {
        let id = Some(kiapi::common::types::Kiid {
            value: kiid.to_string(),
        });
        use kiapi::board::types as board;
        match kind {
            kiapi::common::types::KiCadObjectType::KotPcbFootprint => {
                copperpour_ipc::builders::pack_any(
                    &board::FootprintInstance {
                        id,
                        ..Default::default()
                    },
                    "kiapi.board.types.FootprintInstance",
                )
            }
            kiapi::common::types::KiCadObjectType::KotPcbShape => {
                copperpour_ipc::builders::pack_any(
                    &board::BoardGraphicShape {
                        id,
                        ..Default::default()
                    },
                    "kiapi.board.types.BoardGraphicShape",
                )
            }
            kiapi::common::types::KiCadObjectType::KotPcbTrace => {
                copperpour_ipc::builders::pack_any(
                    &board::Track {
                        id,
                        ..Default::default()
                    },
                    "kiapi.board.types.Track",
                )
            }
            kiapi::common::types::KiCadObjectType::KotPcbTable => {
                copperpour_ipc::builders::pack_any(
                    &board::Table {
                        id,
                        column_count: 1,
                        column_widths: vec![20_000_000],
                        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
                        ..Default::default()
                    },
                    "kiapi.board.types.Table",
                )
            }
            other => panic!("the double lists no {other:?}"),
        }
    }

    /// One open PCB document in the form KiCad sends: a `board_filename` and,
    /// when the name is relative, the project directory that places it.
    pub fn board_document(filename: &str) -> kiapi::common::types::DocumentSpecifier {
        kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: None,
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    filename.to_string(),
                ),
            ),
        }
    }

    /// As [`spawn_kicad_holding_boards`], but the caller supplies the open
    /// documents verbatim — including the shapes Copperpour cannot place on
    /// disk, which is the whole subject of the ambiguity gate.
    pub fn spawn_kicad_reporting_documents(
        documents: Vec<kiapi::common::types::DocumentSpecifier>,
        respond: impl Fn(&prost_types::Any) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        MockIpcServer::spawn("board-documents", move |request| {
            let command = request.message.expect("a command");
            let body = if command.type_url.ends_with("GetOpenDocuments") {
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: documents.clone(),
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                ))
            } else {
                respond(&command).or_else(|| empty_saved_board(&command))
            };
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsOk as i32,
                    error_message: String::new(),
                }),
                header: None,
                message: body,
            }
        })
    }

    /// Every item a [`spawn_kicad_holding_items`] board holds, and how many of
    /// each mutating command it received.
    #[derive(Default)]
    pub struct ItemStore {
        pub items: Vec<prost_types::Any>,
        pub creates: usize,
        pub updates: usize,
        pub deletes: usize,
        /// The last KIID number `CreateItems` handed out.
        pub next_id: usize,
    }

    /// The KIID of a via, track, arc or footprint message.
    pub fn item_kiid(item: &prost_types::Any) -> Option<String> {
        use kiapi::board::types as board;
        use prost::Message;
        let id = if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Via") {
            board::Via::decode(item.value.as_slice()).ok()?.id
        } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Track") {
            board::Track::decode(item.value.as_slice()).ok()?.id
        } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.Arc") {
            board::Arc::decode(item.value.as_slice()).ok()?.id
        } else if copperpour_ipc::builders::any_is(item, "kiapi.board.types.FootprintInstance") {
            board::FootprintInstance::decode(item.value.as_slice())
                .ok()?
                .id
        } else {
            None
        };
        id.map(|id| id.value)
    }

    /// A KiCad holding `board` whose items live in `store`: `GetItems` lists
    /// them by class, `CreateItems` gives each new item a KIID and keeps it,
    /// `UpdateItems` replaces by KIID, `DeleteItems` removes, and commits
    /// succeed. `GetNets` names `nets`. `settle` runs on every created or
    /// updated item before it is stored, standing in for what KiCad does on
    /// commit — re-netting a via that landed on another net's copper, say.
    /// `extra` is asked first and answers any other command it knows, such as
    /// `FlipItems`, against the same store.
    pub fn spawn_kicad_holding_items(
        board: &std::path::Path,
        nets: Vec<&'static str>,
        store: std::sync::Arc<std::sync::Mutex<ItemStore>>,
        settle: impl Fn(&mut prost_types::Any) + Send + 'static,
        extra: impl Fn(&prost_types::Any, &mut ItemStore) -> Option<prost_types::Any> + Send + 'static,
    ) -> MockIpcServer {
        use copperpour_ipc::builders::{any_is, pack_any};
        use kiapi::common::commands;
        use kiapi::common::types::KiCadObjectType as Kot;
        use prost::Message;

        let with_id = move |item: &mut prost_types::Any, id: String| {
            use kiapi::board::types as board;
            let kiid = Some(kiapi::common::types::Kiid { value: id });
            if any_is(item, "kiapi.board.types.Via") {
                let mut via = board::Via::decode(item.value.as_slice()).unwrap();
                via.id = kiid;
                *item = pack_any(&via, "kiapi.board.types.Via");
            } else if any_is(item, "kiapi.board.types.Track") {
                let mut track = board::Track::decode(item.value.as_slice()).unwrap();
                track.id = kiid;
                *item = pack_any(&track, "kiapi.board.types.Track");
            } else if any_is(item, "kiapi.board.types.Arc") {
                let mut arc = board::Arc::decode(item.value.as_slice()).unwrap();
                arc.id = kiid;
                *item = pack_any(&arc, "kiapi.board.types.Arc");
            } else if any_is(item, "kiapi.board.types.FootprintInstance") {
                let mut fp = board::FootprintInstance::decode(item.value.as_slice()).unwrap();
                fp.id = kiid;
                *item = pack_any(&fp, "kiapi.board.types.FootprintInstance");
            }
        };
        let ok_status = || {
            Some(commands::ItemStatus {
                code: commands::ItemStatusCode::IscOk as i32,
                error_message: String::new(),
            })
        };
        spawn_kicad_holding_board(board, move |command| {
            let mut held = store.lock().unwrap();
            if let Some(answer) = extra(command, &mut held) {
                return Some(answer);
            }
            let url = command.type_url.as_str();
            if url.ends_with("GetNets") {
                return Some(pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: nets
                            .iter()
                            .enumerate()
                            .map(|(code, name)| copperpour_ipc::builders::net(name, code as i32))
                            .collect(),
                    },
                    "kiapi.board.commands.NetsResponse",
                ));
            }
            if url.ends_with("BeginCommit") {
                return Some(pack_any(
                    &commands::BeginCommitResponse {
                        id: Some(kiapi::common::types::Kiid {
                            value: "mock-commit".to_string(),
                        }),
                    },
                    "kiapi.common.commands.BeginCommitResponse",
                ));
            }
            if url.ends_with("EndCommit") {
                return Some(pack_any(
                    &commands::EndCommitResponse {},
                    "kiapi.common.commands.EndCommitResponse",
                ));
            }
            if url.ends_with("GetItems") {
                let request = commands::GetItems::decode(command.value.as_slice()).unwrap();
                let wants = |kind: Kot| request.types.contains(&(kind as i32));
                let items = held
                    .items
                    .iter()
                    .filter(|item| {
                        (wants(Kot::KotPcbVia) && any_is(item, "kiapi.board.types.Via"))
                            || (wants(Kot::KotPcbTrace) && any_is(item, "kiapi.board.types.Track"))
                            || (wants(Kot::KotPcbArc) && any_is(item, "kiapi.board.types.Arc"))
                            || (wants(Kot::KotPcbFootprint)
                                && any_is(item, "kiapi.board.types.FootprintInstance"))
                            || (wants(Kot::KotPcbGroup) && any_is(item, "kiapi.board.types.Group"))
                    })
                    .cloned()
                    .collect();
                return Some(pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if url.ends_with("GetItemsById") {
                let request = commands::GetItemsById::decode(command.value.as_slice()).unwrap();
                let ids: Vec<String> = request.items.into_iter().map(|id| id.value).collect();
                let items = held
                    .items
                    .iter()
                    .filter(|item| item_kiid(item).is_some_and(|id| ids.contains(&id)))
                    .cloned()
                    .collect();
                return Some(pack_any(
                    &commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ));
            }
            if url.ends_with("CreateItems") {
                let request = commands::CreateItems::decode(command.value.as_slice()).unwrap();
                held.creates += 1;
                let mut created = Vec::new();
                for mut item in request.items {
                    held.next_id += 1;
                    with_id(&mut item, format!("created-{}", held.next_id));
                    let reply = item.clone();
                    settle(&mut item);
                    held.items.push(item);
                    created.push(commands::ItemCreationResult {
                        status: ok_status(),
                        item: Some(reply),
                    });
                }
                return Some(pack_any(
                    &commands::CreateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        created_items: created,
                    },
                    "kiapi.common.commands.CreateItemsResponse",
                ));
            }
            if url.ends_with("UpdateItems") {
                let request = commands::UpdateItems::decode(command.value.as_slice()).unwrap();
                held.updates += 1;
                let mut updated = Vec::new();
                for mut item in request.items {
                    let id = item_kiid(&item);
                    settle(&mut item);
                    if let Some(slot) = held
                        .items
                        .iter_mut()
                        .find(|existing| item_kiid(existing) == id)
                    {
                        *slot = item.clone();
                    }
                    updated.push(commands::ItemUpdateResult {
                        status: ok_status(),
                        item: Some(item),
                    });
                }
                return Some(pack_any(
                    &commands::UpdateItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        updated_items: updated,
                    },
                    "kiapi.common.commands.UpdateItemsResponse",
                ));
            }
            if url.ends_with("DeleteItems") {
                let request = commands::DeleteItems::decode(command.value.as_slice()).unwrap();
                held.deletes += 1;
                let ids: Vec<String> = request.item_ids.into_iter().map(|id| id.value).collect();
                held.items
                    .retain(|item| !item_kiid(item).is_some_and(|id| ids.contains(&id)));
                return Some(pack_any(
                    &commands::DeleteItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        deleted_items: vec![],
                    },
                    "kiapi.common.commands.DeleteItemsResponse",
                ));
            }
            None
        })
    }
}

/// The gate between "KiCad answered" and "the saved file is authoritative".
///
/// `BoardNotOpen` is what unlocks a direct file write, so it may only be
/// reached from an open-document list that was read in full. Every shape that
/// cannot be placed on disk — no identifier, an empty or bare filename, a
/// duplicate — has to stop there instead, because a record Copperpour skipped is
/// not evidence that the board is closed (#426).
#[cfg(test)]
mod open_document_ambiguity_tests {
    use super::board_mock::{board_document, ctx_talking_to, spawn_kicad_reporting_documents};
    use super::*;
    use copperpour_ipc::gen::kiapi;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    fn kind_of(result: &CallToolResult) -> Option<String> {
        crate::mcp::error::extract_error_kind(result)
    }

    /// A document KiCad reports that Copperpour cannot place on disk: a bare
    /// filename with no project directory. KiCad's own contract pairs a bare
    /// `board_filename` with `ProjectSpecifier.path`; without one there is no
    /// directory, and the record names no file.
    fn unplaceable_document() -> kiapi::common::types::DocumentSpecifier {
        board_document("mystery.kicad_pcb")
    }

    fn document_without_identifier() -> kiapi::common::types::DocumentSpecifier {
        kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: None,
            identifier: None,
        }
    }

    /// Run a write against a KiCad reporting `documents`, and report both the
    /// outcome and whether the write closure was ever entered.
    async fn write_against(
        board: &std::path::Path,
        documents: Vec<kiapi::common::types::DocumentSpecifier>,
    ) -> (BoardWrite<()>, bool) {
        let server = spawn_kicad_reporting_documents(documents, |_| None);
        let ctx = ctx_talking_to(server.address().to_string());
        let entered = Arc::new(AtomicBool::new(false));
        let flag = entered.clone();
        let outcome = attempt_ipc_write(&ctx, board, "test write", move |_| {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
        .unwrap();
        (outcome, entered.load(Ordering::SeqCst))
    }

    /// The defect: the unresolvable record was skipped, the requested board
    /// was then "not open", and a file write proceeded on evidence nobody had
    /// read.
    #[tokio::test]
    async fn an_unplaceable_open_document_refuses_and_leaves_the_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();

        let (outcome, entered) = write_against(&board, vec![unplaceable_document()]).await;

        let BoardWrite::Refused(result) = outcome else {
            panic!("an unidentifiable open document must not authorize a file write")
        };
        assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
        assert!(!entered, "the IPC write closure must not run");
        assert_eq!(std::fs::read(&board).unwrap(), before, "board bytes");
    }

    #[tokio::test]
    async fn a_document_with_no_identifier_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());

        let (outcome, entered) = write_against(&board, vec![document_without_identifier()]).await;

        let BoardWrite::Refused(result) = outcome else {
            panic!("a document with no identifier must not authorize a file write")
        };
        assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
        assert!(!entered);
    }

    #[tokio::test]
    async fn an_empty_board_filename_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());

        let (outcome, _) = write_against(&board, vec![board_document("")]).await;

        let BoardWrite::Refused(result) = outcome else {
            panic!("an empty board filename must not authorize a file write")
        };
        assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
    }

    /// One unreadable record poisons the verdict even beside a readable one.
    /// "Board A is open" says nothing about board B, so a list containing a
    /// record that might be B cannot prove B closed.
    #[tokio::test]
    async fn one_unplaceable_document_beside_a_readable_one_still_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let elsewhere = dir.path().join("other.kicad_pcb");

        let (outcome, entered) = write_against(
            &board,
            vec![
                board_document(&elsewhere.to_string_lossy()),
                unplaceable_document(),
            ],
        )
        .await;

        assert!(matches!(outcome, BoardWrite::Refused(_)));
        assert!(!entered);
    }

    /// KiCad opening one board twice is not a list Copperpour models, so it is
    /// not one absence can be read from either.
    #[tokio::test]
    async fn a_duplicated_open_document_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let elsewhere = dir.path().join("other.kicad_pcb");
        let twice = board_document(&elsewhere.to_string_lossy());

        let (outcome, entered) = write_against(&board, vec![twice.clone(), twice]).await;

        let BoardWrite::Refused(result) = outcome else {
            panic!("a duplicated open document must not authorize a file write")
        };
        assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
        assert!(!entered);
    }

    /// And the requested board itself reported twice: there is no single
    /// document an edit would reach, so neither path may run.
    #[tokio::test]
    async fn the_requested_board_reported_twice_refuses() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let twice = board_document(&board.to_string_lossy());

        let (outcome, entered) = write_against(&board, vec![twice.clone(), twice]).await;

        let BoardWrite::Refused(result) = outcome else {
            panic!("the requested board open twice must not be resolved by order")
        };
        assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_target"));
        assert!(!entered, "no single document to address");
    }

    /// A positive identification is the safe direction — the operation goes to
    /// KiCad, not to the file — so it is not withheld because some *other*
    /// open document is unreadable.
    #[tokio::test]
    async fn a_positive_match_is_not_blocked_by_another_unreadable_document() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());

        let (outcome, entered) = write_against(
            &board,
            vec![
                unplaceable_document(),
                board_document(&board.to_string_lossy()),
            ],
        )
        .await;

        assert!(
            matches!(outcome, BoardWrite::Ipc(())),
            "KiCad holds this board; the edit belongs there"
        );
        assert!(entered);
    }

    /// The empty list is its own answer and always was: KiCad is running with
    /// nothing open, which is what a freshly launched editor looks like.
    #[tokio::test]
    async fn an_empty_open_document_list_edits_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());

        let (outcome, entered) = write_against(&board, vec![]).await;

        assert!(matches!(outcome, BoardWrite::File(NoLiveBoard::NotOpen(_))));
        assert!(!entered, "there was no board to address over IPC");
    }

    /// The file-only guard reaches the same verdict from the same evidence.
    #[tokio::test]
    async fn the_file_only_guard_refuses_an_unplaceable_open_document() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = spawn_kicad_reporting_documents(vec![unplaceable_document()], |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
            .await
            .unwrap()
            .expect("an unidentifiable open document must refuse the edit");

        assert_eq!(kind_of(&result).as_deref(), Some("ambiguous_open_board"));
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    /// Ambiguity is not a rejection either. KiCad declined nothing — it was
    /// never asked — and reporting a refusal it did not make is the same
    /// misreading in the other direction.
    #[tokio::test]
    async fn ambiguity_is_reported_as_itself_not_as_a_kicad_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());

        let (outcome, _) = write_against(&board, vec![unplaceable_document()]).await;

        let BoardWrite::Refused(result) = outcome else {
            panic!("expected a refusal")
        };
        let text = super::mounting_hole_tests::result_text(&result);
        assert!(!text.contains("rejected"), "{text}");
        assert!(text.contains("cannot be compared safely"), "{text}");
    }

    /// A board this session watched KiCad hold stays protected: an unreadable
    /// list cannot release it any more than a proven-closed one can.
    #[tokio::test]
    async fn a_previously_live_board_stays_refused_under_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let server = spawn_kicad_reporting_documents(vec![unplaceable_document()], |_| None);
        let ctx = ctx_talking_to(server.address().to_string());
        ctx.board_session.observe_live(&board);

        let outcome = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
            .await
            .unwrap();

        assert!(matches!(outcome, BoardWrite::Refused(_)));
    }
}

#[cfg(test)]
mod board_session_safety_tests {
    use super::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
    use super::*;
    use crate::test_support::MockIpcServer;
    use copperpour_ipc::gen::kiapi;

    fn spawn_one_document_response(board: &std::path::Path) -> MockIpcServer {
        let board = board.display().to_string();
        MockIpcServer::spawn("one-document", move |request| {
            assert!(request
                .message
                .as_ref()
                .is_some_and(|message| message.type_url.ends_with("GetOpenDocuments")));
            let document = kiapi::common::types::DocumentSpecifier {
                r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
                project: None,
                identifier: Some(
                    kiapi::common::types::document_specifier::Identifier::BoardFilename(
                        board.clone(),
                    ),
                ),
            };
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: kiapi::common::ApiStatusCode::AsOk as i32,
                    error_message: String::new(),
                }),
                header: None,
                message: Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: vec![document],
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                )),
            }
        })
    }

    #[tokio::test]
    async fn live_then_dead_blocks_a_file_fallback_and_preserves_the_board() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = spawn_one_document_response(&board);
        let ctx = ctx_talking_to(server.address().to_string());

        let observation = with_board_ipc_classified(&ctx, &board, |_, _| Ok(()))
            .await
            .unwrap();
        assert!(observation.is_ok());
        drop(server);

        let result = super::handle_add_mounting_hole(
            &json!({
                "board": board.to_string_lossy(),
                "x": 5.0,
                "y": 6.0,
                "reference": "H1"
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error);
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsafe_file_fallback")
        );
        let text = super::mounting_hole_tests::result_text(&result);
        assert!(
            text.contains("Copperpour previously reached KiCad"),
            "{text}"
        );
        assert!(text.contains("did not modify"), "{text}");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn an_offline_board_never_observed_live_still_allows_file_mode() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let ctx = ctx_talking_to(String::new());

        let outcome = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
            .await
            .unwrap();

        assert!(matches!(outcome, BoardWrite::File(_)));
    }

    #[tokio::test]
    async fn file_only_guard_refuses_the_exact_open_board() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = spawn_kicad_holding_board(&board, |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
            .await
            .unwrap()
            .expect("the exact open board must refuse file mutation");

        assert!(result.is_error);
        let text = super::mounting_hole_tests::result_text(&result);
        assert!(text.contains("test edit"), "{text}");
        assert!(text.contains("currently holds this board open"), "{text}");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn file_only_guard_allows_a_different_open_board() {
        let dir = tempfile::tempdir().unwrap();
        let requested = super::mounting_hole_tests::blank_board(dir.path());
        let other = dir.path().join("other.kicad_pcb");
        std::fs::write(&other, "").unwrap();
        let server = spawn_kicad_holding_board(&other, |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let result = refuse_if_board_open_in_kicad(&ctx, &requested, "test edit")
            .await
            .unwrap();

        assert!(
            result.is_none(),
            "an unrelated open board must not block the file"
        );
    }

    #[tokio::test]
    async fn file_only_guard_allows_an_unseen_board_when_ipc_is_unreachable() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let ctx = ctx_talking_to(String::new());

        let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
            .await
            .unwrap();

        assert!(result.is_none());
    }

    #[tokio::test]
    async fn file_only_guard_matches_an_equivalent_board_path() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let equivalent = board
            .parent()
            .unwrap()
            .join(".")
            .join(board.file_name().unwrap());
        let server = spawn_kicad_holding_board(&board, |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let result = refuse_if_board_open_in_kicad(&ctx, &equivalent, "test edit")
            .await
            .unwrap();

        assert!(
            result.is_some(),
            "equivalent path spelling must identify the open board"
        );
    }

    #[tokio::test]
    async fn an_observed_board_does_not_taint_a_different_offline_board() {
        let dir = tempfile::tempdir().unwrap();
        let board_a = dir.path().join("a.kicad_pcb");
        let board_b = dir.path().join("b.kicad_pcb");
        std::fs::write(&board_a, "").unwrap();
        std::fs::write(&board_b, "").unwrap();
        let ctx = ctx_talking_to(String::new());
        ctx.board_session.observe_live(&board_a);

        let outcome = attempt_ipc_write(&ctx, &board_b, "test write", |_| Ok(()))
            .await
            .unwrap();

        assert!(matches!(outcome, BoardWrite::File(_)));
    }

    fn error_reason(result: &CallToolResult) -> String {
        let text = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text,
            other => panic!("expected text result, got {other:?}"),
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        body["error"]["reason"]
            .as_str()
            .expect("structured refusal reason")
            .to_string()
    }

    #[tokio::test]
    async fn any_exact_board_lock_refuses_both_offline_fallback_gates_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).unwrap();
        let ctx = ctx_talking_to(String::new());

        for body in [
            r#"{"username":"test","hostname":"host"}"#,
            r#"{"username":"former","hostname":"retired"}"#,
            "not parseable lock data",
        ] {
            std::fs::write(&lock, body).unwrap();
            let outcome = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
                .await
                .unwrap();
            let BoardWrite::Refused(result) = outcome else {
                panic!("an exact sibling lock must refuse file mode")
            };
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("unsafe_file_fallback")
            );
            assert_eq!(error_reason(&result), "kicad_lock_present");
            assert_eq!(std::fs::read(&board).unwrap(), before);
        }

        let guarded = refuse_if_board_open_in_kicad(&ctx, &board, "file-only test write")
            .await
            .unwrap()
            .expect("the file-only gate must honor the same exact lock");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&guarded).as_deref(),
            Some("unsafe_file_fallback")
        );
        assert_eq!(error_reason(&guarded), "kicad_lock_present");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn a_lock_for_another_board_does_not_taint_the_requested_board() {
        let dir = tempfile::tempdir().unwrap();
        let requested = super::mounting_hole_tests::blank_board(dir.path());
        let other = dir.path().join("other.kicad_pcb");
        std::fs::write(&other, "(kicad_pcb)\n").unwrap();
        let other_lock = copperpour_sexp::writer::kicad_editor_lock_path(&other).unwrap();
        std::fs::write(other_lock, "locked").unwrap();
        let ctx = ctx_talking_to(String::new());

        let outcome = attempt_ipc_write(&ctx, &requested, "test write", |_| Ok(()))
            .await
            .unwrap();

        assert!(matches!(outcome, BoardWrite::File(_)));
        assert!(
            refuse_if_board_open_in_kicad(&ctx, &requested, "file-only test write")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_uninspectable_exact_board_lock_fails_closed_with_distinct_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let observed = live_board::editor_lock_with(&board, |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "mock access denied",
            ))
        });
        let result =
            board_lock_refusal_from(&board, observed).expect("inspection failure must refuse");

        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsafe_file_fallback")
        );
        assert_eq!(error_reason(&result), "kicad_lock_unreadable");
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    /// Windows resolves the lock path to `\\?\C:\…`. The refusal shows the
    /// form a user can paste back (#673).
    #[test]
    fn a_lock_refusal_names_the_lock_without_the_verbatim_prefix() {
        let board = std::path::Path::new(r"C:\proj\board.kicad_pcb");
        let lock = std::path::PathBuf::from(r"\\?\C:\proj\~board.kicad_pcb.lck");
        let denied = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");

        for observed in [
            live_board::EditorLock::Present(lock.clone()),
            live_board::EditorLock::Unreadable(lock.clone(), denied()),
        ] {
            let result = board_lock_refusal_from(board, observed).expect("a lock refuses");
            let body: serde_json::Value =
                serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
            let message = body["message"].as_str().expect("a message");
            assert!(
                message.contains(r"'C:\proj\~board.kicad_pcb.lck'"),
                "{message}"
            );
            assert!(!message.contains(r"\\?\"), "{message}");
        }
    }

    /// The project lock is resolved the same way, so its refusal shows the
    /// lock as a user can paste it back too (#673, #804).
    #[test]
    fn a_project_lock_refusal_names_the_lock_without_the_verbatim_prefix() {
        let project = std::path::Path::new(r"C:\proj\demo.kicad_pro");
        let lock = std::path::PathBuf::from(r"\\?\C:\proj\~demo.kicad_pro.lck");
        let denied = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");

        for observed in [
            live_board::EditorLock::Present(lock.clone()),
            live_board::EditorLock::Unreadable(lock.clone(), denied()),
        ] {
            let result = project_lock_refusal_from(project, "netclass change", observed)
                .expect("a lock refuses");
            let body: serde_json::Value =
                serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
            let message = body["message"].as_str().expect("a message");
            assert!(
                message.contains(r"'C:\proj\~demo.kicad_pro.lck'"),
                "{message}"
            );
            assert!(!message.contains(r"\\?\"), "{message}");
        }
    }

    /// A project lock that cannot be inspected refuses too, under its own
    /// reason: its absence was not established (#804).
    #[test]
    fn an_uninspectable_project_lock_fails_closed_with_distinct_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("demo.kicad_pro");
        std::fs::write(&project, "{}").unwrap();
        let observed = live_board::project_lock_with(&project, |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "mock access denied",
            ))
        });

        let result = project_lock_refusal_from(&project, "netclass change", observed)
            .expect("inspection failure must refuse");

        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsafe_file_fallback")
        );
        assert_eq!(error_reason(&result), "kicad_project_lock_unreadable");
        assert_eq!(std::fs::read(&project).unwrap(), b"{}");
    }

    /// Both refusals are correct, but `reason` is machine-readable and the
    /// lock is the more specific evidence, so folding the observed-live and
    /// transport-loss arms together must not change which one a client sees.
    #[tokio::test]
    async fn an_exact_board_lock_still_outranks_the_previously_live_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).expect("a lock path");
        std::fs::write(&lock, "someone@somewhere").unwrap();
        let ctx = ctx_talking_to(String::new());
        ctx.board_session.observe_live(&board);

        let write = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
            .await
            .unwrap();
        let BoardWrite::Refused(refusal) = write else {
            panic!("a locked, previously live board must refuse the file")
        };
        assert_eq!(error_reason(&refusal), "kicad_lock_present");

        let guard = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
            .await
            .unwrap()
            .expect("the file-only guard refuses too");
        assert_eq!(error_reason(&guard), "kicad_lock_present");
    }

    /// KiCad answering that it no longer holds the board is not a transport
    /// loss, so a stale lock beside it is not the evidence — the observation
    /// is.
    #[tokio::test]
    async fn a_board_kicad_reports_closed_names_the_observation_not_a_lock() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let elsewhere = dir.path().join("other.kicad_pcb");
        std::fs::write(&elsewhere, "").unwrap();
        let lock = copperpour_sexp::writer::kicad_editor_lock_path(&board).expect("a lock path");
        std::fs::write(&lock, "someone@somewhere").unwrap();
        let server = spawn_kicad_holding_board(&elsewhere, |_| None);
        let ctx = ctx_talking_to(server.address().to_string());
        ctx.board_session.observe_live(&board);

        let write = attempt_ipc_write(&ctx, &board, "test write", |_| Ok(()))
            .await
            .unwrap();
        let BoardWrite::Refused(refusal) = write else {
            panic!("a previously live board KiCad no longer holds must refuse")
        };
        assert_eq!(error_reason(&refusal), "board_previously_observed_live");
    }

    /// A KiCad that answers every command with `status` and so never names a
    /// board: the project manager alone (`AS_UNHANDLED`), or a build without
    /// the open-document command (`AS_UNIMPLEMENTED`).
    fn spawn_kicad_serving_no_board(status: kiapi::common::ApiStatusCode) -> MockIpcServer {
        MockIpcServer::spawn("serving-no-board", move |request| {
            assert!(request.message.is_some(), "a command");
            kiapi::common::ApiResponse {
                status: Some(kiapi::common::ApiResponseStatus {
                    status: status as i32,
                    error_message: format!("the double answers {}", status.as_str_name()),
                }),
                header: None,
                message: None,
            }
        })
    }

    /// The two answers `live_board::observe` reports as `Unserved`.
    const SERVING_NO_BOARD: [kiapi::common::ApiStatusCode; 2] = [
        kiapi::common::ApiStatusCode::AsUnhandled,
        kiapi::common::ApiStatusCode::AsUnimplemented,
    ];

    /// Pins today's mapping, not a decision. A mutating tool whose KiCad
    /// serves no board refuses and leaves the file alone, exactly as it did
    /// before #656 gave those answers a name. Whether an editor proven absent
    /// should permit the file edit is #577's question; this test exists so
    /// that answer shows up as a changed test rather than a silent one.
    #[tokio::test]
    async fn a_mutating_tool_refuses_when_kicad_serves_no_board() {
        for status in SERVING_NO_BOARD {
            let dir = tempfile::tempdir().unwrap();
            let board = super::mounting_hole_tests::blank_board(dir.path());
            let before = std::fs::read(&board).unwrap();
            let server = spawn_kicad_serving_no_board(status);
            let ctx = ctx_talking_to(server.address().to_string());

            let result = super::handle_add_mounting_hole(
                &json!({
                    "board": board.to_string_lossy(),
                    "x": 5.0,
                    "y": 6.0,
                    "reference": "H1"
                }),
                &ctx,
            )
            .await
            .unwrap();

            let text = super::mounting_hole_tests::result_text(&result);
            assert!(result.is_error, "{status:?} was written: {text}");
            assert!(
                text.contains("The board file was not modified"),
                "{status:?}: {text}"
            );
            assert_eq!(std::fs::read(&board).unwrap(), before, "{status:?}");
        }
    }

    /// The other gate's half of the same preserved mapping. The file-only
    /// guard, for tools with no IPC path, lets the edit through when KiCad
    /// serves no board, as it let any rejection through before #656. The two
    /// gates disagree about this state and that disagreement is #577's to
    /// settle; pinned here so it cannot move by accident.
    #[tokio::test]
    async fn the_file_only_guard_still_lets_an_unserved_endpoint_through() {
        for status in SERVING_NO_BOARD {
            let dir = tempfile::tempdir().unwrap();
            let board = super::mounting_hole_tests::blank_board(dir.path());
            let server = spawn_kicad_serving_no_board(status);
            let ctx = ctx_talking_to(server.address().to_string());

            let guarded = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
                .await
                .unwrap();

            assert!(
                guarded.is_none(),
                "{status:?} refused: {:?}",
                guarded.map(|result| super::mounting_hole_tests::result_text(&result))
            );
        }
    }

    #[tokio::test]
    async fn a_file_only_guard_blocks_a_previously_live_board_after_transport_loss() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let ctx = ctx_talking_to(String::new());
        ctx.board_session.observe_live(&board);

        let result = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
            .await
            .unwrap()
            .expect("the edit must be refused");

        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsafe_file_fallback")
        );
    }

    #[tokio::test]
    async fn an_operation_rejected_after_identification_still_protects_the_next_call() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let server = spawn_one_document_response(&board);
        let ctx = ctx_talking_to(server.address().to_string());

        let rejected = with_board_ipc_classified(&ctx, &board, |_, _| -> anyhow::Result<()> {
            anyhow::bail!("mock mutation rejected after board identification")
        })
        .await
        .unwrap();
        assert!(matches!(
            rejected,
            Err(copperpour_ipc::IpcFailure::Rejected { .. })
        ));
        drop(server);

        let next = attempt_ipc_write(&ctx, &board, "next write", |_| Ok(()))
            .await
            .unwrap();
        let BoardWrite::Refused(result) = next else {
            panic!("the next file fallback must be refused")
        };
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsafe_file_fallback")
        );
    }

    /// A refusal Copperpour makes inside a write is worded as its own even
    /// when the writer names no argument for it, and the board file is left
    /// alone (#240). Writers that name one are served in `pcb_copper_check`.
    #[tokio::test]
    async fn a_refusal_from_a_writer_naming_no_argument_is_still_copperpours_own() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = spawn_one_document_response(&board);
        let ctx = ctx_talking_to(server.address().to_string());
        let answer = attempt_ipc_write::<(), _>(&ctx, &board, "test write", |_| {
            Err(copperpour_ipc::PreflightRefusal::new(
                copperpour_ipc::PreflightCause::MissingReferences {
                    references: vec!["R9".to_string()],
                },
                "footprint R9 not found on board",
            )
            .into())
        })
        .await
        .unwrap();
        let BoardWrite::Refused(result) = answer else {
            panic!("a refusal must not permit the file write")
        };
        let text = super::mounting_hole_tests::result_text(&result);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["kind"], "invalid_argument");
        assert_eq!(value["error"]["field"], "reference");
        assert_eq!(
            value["message"],
            "The test write was not written: footprint R9 not found on board. The board file was \
             not modified."
        );
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn uncertain_write_reports_unknown_without_file_fallback_or_no_mutation_claim() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = spawn_one_document_response(&board);
        let ctx = ctx_talking_to(server.address().to_string());
        let answer = attempt_ipc_write::<(), _>(&ctx, &board, "sync apply", |_| {
            Err(anyhow::Error::new(
                copperpour_ipc::client::IpcOutcomeUnknown {
                    command: "CreateItems".into(),
                    reason: "receive timed out".into(),
                },
            ))
        })
        .await
        .unwrap();
        let BoardWrite::Refused(result) = answer else {
            panic!("unknown must not permit file write")
        };
        assert!(result.is_error);
        let text = super::mounting_hole_tests::result_text(&result);
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["error"]["kind"], "ipc_outcome_unknown");
        assert_eq!(value["error"]["board_state"], "unknown");
        assert_eq!(value["error"]["retry_safe"], false);
        assert!(!text.contains("was not modified"));
        assert!(!text.contains("rejected"));
        assert_eq!(std::fs::read(&board).unwrap(), before);
        assert!(ctx.board_session.was_observed_live(&board));
    }

    #[tokio::test]
    async fn rejection_before_board_identification_does_not_create_an_observation() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let server = super::mounting_hole_tests::spawn_rejecting_kicad();
        let ctx = ctx_talking_to(server.address().to_string());

        let result = with_board_ipc_classified(&ctx, &board, |_, _| Ok(()))
            .await
            .unwrap();

        assert!(matches!(
            result,
            Err(copperpour_ipc::IpcFailure::Rejected { .. })
        ));
        assert!(!ctx.board_session.was_observed_live(&board));
    }

    #[tokio::test]
    async fn recovered_write_preserves_abort_evidence_and_never_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = spawn_one_document_response(&board);
        let ctx = ctx_talking_to(server.address().to_string());
        let answer = attempt_ipc_write::<(), _>(&ctx, &board, "sync apply", |_| {
            Err(anyhow::Error::new(
                copperpour_ipc::client::IpcBatchRecovered {
                    commit_id: "observed-id".into(),
                },
            ))
        })
        .await
        .unwrap();
        let BoardWrite::Refused(result) = answer else {
            panic!("recovery must not become success or file permission")
        };
        assert!(result.is_error);
        let value: serde_json::Value =
            serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
        assert_eq!(value["error"]["kind"], "ipc_batch_recovered");
        assert_eq!(value["error"]["board_state"], "unchanged");
        assert_eq!(value["error"]["drop_confirmed"], true);
        assert_eq!(value["error"]["retry_safe"], false);
        assert_eq!(std::fs::read(&board).unwrap(), before);
        assert!(ctx.board_session.was_observed_live(&board));
    }

    /// KiCad up on another project is the ordinary state of a machine where
    /// one board is being edited by hand and another by Copperpour. It used to
    /// classify as a rejection, so every `attempt_ipc_write` caller refused
    /// and wrote nothing, quoting a KiCad that had said no such thing.
    #[tokio::test]
    async fn a_kicad_holding_another_project_edits_this_board_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let elsewhere = dir.path().join("other.kicad_pcb");
        let server =
            super::board_mock::spawn_kicad_holding_boards(&[elsewhere.as_path()], |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let result = handle_add_mounting_hole(
            &json!({
                "board": board.to_str().unwrap(),
                "x": 5.0, "y": 6.0, "drill_diameter": 3.2, "reference": "H1"
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(!result.is_error, "handler errored: {:?}", result.content);
        let body: serde_json::Value =
            serde_json::from_str(&super::mounting_hole_tests::result_text(&result)).unwrap();
        assert_eq!(body["source"], json!("file"));
        assert_eq!(body["fallback_reason"]["kind"], json!("board_not_open"));
        assert!(body["fallback_reason"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("other.kicad_pcb")));
        assert!(std::fs::read_to_string(&board).unwrap().contains("H1"));
        assert!(
            body["warning"]
                .as_str()
                .is_some_and(|warning| warning.contains("is not open in KiCad")),
            "the warning must cover the path taken, not only an unreachable transport: {}",
            body["warning"]
        );
        assert!(
            !ctx.board_session.was_observed_live(&board),
            "KiCad never had this board, so it must not count as observed live"
        );
    }

    /// The other half: KiCad running with nothing open, which is what a user
    /// who has just launched it has.
    #[tokio::test]
    async fn a_kicad_with_no_board_open_edits_the_board_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let server = super::board_mock::spawn_kicad_holding_boards(&[], |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let write = attempt_ipc_write(&ctx, &board, "test edit", |_| Ok(()))
            .await
            .unwrap();

        assert!(
            matches!(write, BoardWrite::File(_)),
            "an empty document list is not a refusal"
        );
    }

    /// The board this session watched KiCad hold, which KiCad no longer has:
    /// a crash and restart, or a close mid-operation. The transport being
    /// reachable again says nothing about the work that board carried, so
    /// this stays the #240 refusal rather than joining the file path.
    #[tokio::test]
    async fn a_board_closed_since_konnect_saw_it_live_still_refuses_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let elsewhere = dir.path().join("other.kicad_pcb");
        let server =
            super::board_mock::spawn_kicad_holding_boards(&[elsewhere.as_path()], |_| None);
        let ctx = ctx_talking_to(server.address().to_string());
        ctx.board_session.observe_live(&board);

        let write = attempt_ipc_write(&ctx, &board, "next write", |_| Ok(()))
            .await
            .unwrap();

        let BoardWrite::Refused(result) = write else {
            panic!("a board KiCad has since closed must not take the file path")
        };
        assert_eq!(
            crate::mcp::error::extract_error_kind(&result).as_deref(),
            Some("unsafe_file_fallback")
        );
        assert!(
            super::mounting_hole_tests::result_text(&result).contains("no longer has it open"),
            "the refusal must name what actually changed"
        );
    }

    /// The same distinction for the no-IPC-path gate beside it, whose doc
    /// comment has always claimed it — until now nothing held it to it (#241).
    #[tokio::test]
    async fn a_file_only_edit_proceeds_while_kicad_holds_another_project() {
        let dir = tempfile::tempdir().unwrap();
        let board = super::mounting_hole_tests::blank_board(dir.path());
        let elsewhere = dir.path().join("other.kicad_pcb");
        let server =
            super::board_mock::spawn_kicad_holding_boards(&[elsewhere.as_path()], |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let refusal = refuse_if_board_open_in_kicad(&ctx, &board, "test edit")
            .await
            .unwrap();

        assert!(
            refusal.is_none(),
            "a KiCad holding a different board does not interfere with this file"
        );
    }
}

#[cfg(test)]
mod svg_logo_tests {
    use super::board_mock::ctx_talking_to;
    use super::*;

    fn test_ctx() -> ToolContext {
        ctx_talking_to(String::new())
    }

    fn blank_board() -> &'static str {
        "(kicad_pcb\n  (version 20250610)\n  (generator \"konnect\")\n  (paper \"A4\")\n  (net 0 \"\")\n)\n"
    }

    fn rect_svg() -> &'static str {
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
            <path d="M0 0 L100 0 L100 100 L0 100 Z" fill="black"/>
        </svg>"##
    }

    #[test]
    fn format_gr_poly_contains_layer_fill_and_points() {
        let sexp = format_gr_poly(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)], "F.SilkS");
        assert!(sexp.contains("(gr_poly"));
        assert!(sexp.contains("(fill solid)"));
        assert!(sexp.contains("(layer \"F.SilkS\")"));
        assert!(sexp.contains("(xy 1 0)") || sexp.contains("(xy 1.0 0)"));
    }

    #[tokio::test]
    async fn import_svg_logo_file_fallback_places_polygon() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board_path = dir.path().join("board.kicad_pcb");
        let svg_path = dir.path().join("logo.svg");
        std::fs::write(&board_path, blank_board()).unwrap();
        std::fs::write(&svg_path, rect_svg()).unwrap();

        let ctx = test_ctx();
        let args = json!({
            "board": board_path.to_str().unwrap(),
            "svg": svg_path.to_str().unwrap(),
            "width_mm": 10.0
        });

        let result = handle_import_svg_logo(&args, &ctx)
            .await
            .expect("handler should succeed");
        assert!(!result.is_error);

        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["polygon_count"], json!(1));
        assert_eq!(parsed["source"], json!("file"));
        assert_eq!(parsed["layer"], json!("F.SilkS"));

        let updated = std::fs::read_to_string(&board_path).unwrap();
        assert!(updated.contains("(gr_poly"));
    }

    #[tokio::test]
    async fn import_svg_logo_rejects_svg_with_no_fillable_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board_path = dir.path().join("board.kicad_pcb");
        let svg_path = dir.path().join("empty.svg");
        std::fs::write(&board_path, blank_board()).unwrap();
        std::fs::write(
            &svg_path,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"></svg>"##,
        )
        .unwrap();

        let ctx = test_ctx();
        let args = json!({
            "board": board_path.to_str().unwrap(),
            "svg": svg_path.to_str().unwrap(),
            "width_mm": 10.0
        });

        let result = handle_import_svg_logo(&args, &ctx).await.unwrap();
        assert!(result.is_error);
    }

    #[tokio::test]
    async fn import_svg_logo_missing_width_mm_returns_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board_path = dir.path().join("board.kicad_pcb");
        let svg_path = dir.path().join("logo.svg");
        std::fs::write(&board_path, blank_board()).unwrap();
        std::fs::write(&svg_path, rect_svg()).unwrap();

        let ctx = test_ctx();
        let args = json!({
            "board": board_path.to_str().unwrap(),
            "svg": svg_path.to_str().unwrap()
        });

        let result = handle_import_svg_logo(&args, &ctx).await.unwrap();
        assert!(result.is_error);
    }
}

/// `add_board_outline` appends (and `set_board_size` did until
/// mixelpixx/Konnect#314), so an outline was write-once: a second call left two
/// overlapping rectangles and a DRC failure, and shrinking a board meant
/// deleting the old edges by hand in KiCad. `delete_graphics` is the missing
/// delete verb.
#[cfg(test)]
mod delete_graphics_tests {
    use super::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
    use super::*;
    use copperpour_ipc::gen::kiapi;
    use prost::Message;
    use std::sync::{Arc, Mutex};

    /// Tab-indented like KiCad 10's own writer, with a graphic *inside* a
    /// footprint that no filter may ever reach.
    const BOARD: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(paper \"A4\")\n\
        \t(gr_line\n\t\t(start 0 0)\n\t\t(end 100 0)\n\t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"edge-top\")\n\t)\n\
        \t(gr_line\n\t\t(start 100 0)\n\t\t(end 100 60)\n\t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"edge-right\")\n\t)\n\
        \t(gr_text \"REV A\"\n\t\t(at 10 10 0)\n\t\t(layer \"F.SilkS\")\n\t\t(uuid \"silk-text\")\n\t)\n\
        \t(gr_circle\n\t\t(center 5 5)\n\t\t(end 7 5)\n\t\t(layer \"F.SilkS\")\n\t\t(uuid \"silk-dot\")\n\t)\n\
        \t(footprint \"R_0402\"\n\t\t(at 20 20)\n\
        \t\t(gr_line\n\t\t\t(start 0 0)\n\t\t\t(end 1 0)\n\t\t\t(layer \"Edge.Cuts\")\n\t\t\t(uuid \"inside-footprint\")\n\t\t)\n\
        \t\t(uuid \"fp1\")\n\t)\n\
        \t(zone (net 1) (layer \"F.Cu\") (uuid \"zone1\"))\n\
        )\n";

    async fn delete_graphics(
        ctx: &ToolContext,
        args: serde_json::Value,
    ) -> (serde_json::Value, bool) {
        let result = handle_delete_graphics(&args, ctx)
            .await
            .expect("handler should succeed");
        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            other => panic!("expected text content, got {other:?}"),
        };
        (serde_json::from_str(&body).unwrap(), result.is_error)
    }

    fn offline() -> ToolContext {
        ctx_talking_to(String::new())
    }

    fn board_file() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, BOARD).unwrap();
        (dir, path)
    }

    #[tokio::test]
    async fn clearing_edge_cuts_leaves_the_rest_of_the_board() {
        let (_dir, board) = board_file();

        let (body, is_error) = delete_graphics(
            &offline(),
            json!({
                "board": board.to_str().unwrap(),
                "layer": "Edge.Cuts"
            }),
        )
        .await;

        assert!(!is_error, "{body}");
        assert_eq!(body["deleted"], json!(2));
        assert_eq!(body["source"], json!("file"));

        let updated = std::fs::read_to_string(&board).unwrap();
        assert!(!updated.contains("edge-top"));
        assert!(!updated.contains("edge-right"));
        // A footprint's own graphics are the footprint's, whatever layer they
        // claim — cutting one out would corrupt the part.
        assert!(updated.contains("inside-footprint"));
        assert!(updated.contains("silk-text"));
        assert!(updated.contains("zone1"));
        parse_sexp(&updated).expect("the board still parses");
    }

    /// The whole point of the tool: place an outline, clear it, place a
    /// smaller one, and end up with exactly one rectangle.
    #[tokio::test]
    async fn an_outline_can_be_replaced_by_clearing_it_first() {
        let (_dir, board) = board_file();
        let ctx = offline();
        let args = json!({ "board": board.to_str().unwrap() });

        delete_graphics(
            &ctx,
            json!({ "board": board.to_str().unwrap(), "layer": "Edge.Cuts" }),
        )
        .await;
        let mut outline = args.clone();
        outline["x1"] = json!(0.0);
        outline["y1"] = json!(0.0);
        outline["x2"] = json!(50.0);
        outline["y2"] = json!(30.0);
        handle_add_board_outline(&outline, &ctx).await.unwrap();

        let updated = std::fs::read_to_string(&board).unwrap();
        let edges = read_file_graphics(&updated)
            .into_iter()
            .filter(|g| g.layer == "Edge.Cuts")
            .count();
        assert_eq!(edges, 4, "one rectangle, not two overlapping ones");
    }

    #[tokio::test]
    async fn a_dry_run_reports_the_matches_and_changes_nothing() {
        let (_dir, board) = board_file();

        let (body, is_error) = delete_graphics(
            &offline(),
            json!({
                "board": board.to_str().unwrap(),
                "layer": "Edge.Cuts",
                "dry_run": true
            }),
        )
        .await;

        assert!(!is_error, "{body}");
        assert_eq!(body["count"], json!(2));
        assert_eq!(body["deleted"], json!(0));
        assert_eq!(body["graphics"][0]["uuid"], json!("edge-top"));
        assert_eq!(body["graphics"][0]["type"], json!("line"));
        assert_eq!(body["graphics"][0]["x"], json!(0.0));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    #[tokio::test]
    async fn a_uuid_filter_deletes_exactly_that_graphic() {
        let (_dir, board) = board_file();

        let (body, _) = delete_graphics(
            &offline(),
            json!({
                "board": board.to_str().unwrap(),
                "uuids": ["silk-text"]
            }),
        )
        .await;

        assert_eq!(body["deleted"], json!(1));
        let updated = std::fs::read_to_string(&board).unwrap();
        assert!(!updated.contains("silk-text"));
        assert!(updated.contains("silk-dot"));
    }

    #[tokio::test]
    async fn filters_combine() {
        let (_dir, board) = board_file();

        let (body, _) = delete_graphics(
            &offline(),
            json!({
                "board": board.to_str().unwrap(),
                "layer": "F.SilkS",
                "types": ["circle"]
            }),
        )
        .await;

        assert_eq!(body["deleted"], json!(1));
        assert_eq!(body["graphics"][0]["uuid"], json!("silk-dot"));
        assert!(std::fs::read_to_string(&board)
            .unwrap()
            .contains("silk-text"));
    }

    /// Omitting every filter would wipe the board's artwork, which no caller
    /// means by leaving the arguments out.
    #[tokio::test]
    async fn a_call_with_no_filter_is_refused() {
        let (_dir, board) = board_file();

        let (body, is_error) =
            delete_graphics(&offline(), json!({ "board": board.to_str().unwrap() })).await;

        assert!(is_error);
        assert_eq!(body["error"]["kind"], json!("invalid_argument"));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    #[tokio::test]
    async fn an_unknown_type_names_the_valid_ones() {
        let (_dir, board) = board_file();

        let (body, is_error) = delete_graphics(
            &offline(),
            json!({
                "board": board.to_str().unwrap(),
                "types": ["gr_line"]
            }),
        )
        .await;

        assert!(is_error);
        assert_eq!(body["error"]["kind"], json!("invalid_argument"));
        assert!(body["message"].as_str().unwrap().contains("line, rect"));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    /// A KiCad holding `board` with `shapes` (uuid, layer) on it, recording
    /// every UUID a DeleteItems request asks for.
    fn spawn_kicad_with_shapes(
        board: &std::path::Path,
        shapes: Vec<(&'static str, &'static str)>,
        deleted: Arc<Mutex<Vec<String>>>,
        delete_rejection: Option<kiapi::common::commands::ItemDeletionStatus>,
    ) -> crate::test_support::MockIpcServer {
        spawn_kicad_holding_board(board, move |command| {
            if command.type_url.ends_with("GetItems") {
                let items = shapes
                    .iter()
                    .map(|(uuid, layer)| {
                        let mut shape = copperpour_ipc::builders::board_segment(
                            layer, 0.05, 0.0, 0.0, 10.0, 0.0,
                        );
                        shape.id = Some(kiapi::common::types::Kiid {
                            value: uuid.to_string(),
                        });
                        copperpour_ipc::builders::pack_any(
                            &shape,
                            "kiapi.board.types.BoardGraphicShape",
                        )
                    })
                    .collect();
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        items,
                    },
                    "kiapi.common.commands.GetItemsResponse",
                ))
            } else if command.type_url.ends_with("DeleteItems") {
                let delete =
                    kiapi::common::commands::DeleteItems::decode(command.value.as_slice()).unwrap();
                deleted
                    .lock()
                    .unwrap()
                    .extend(delete.item_ids.iter().map(|id| id.value.clone()));
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::DeleteItemsResponse {
                        header: None,
                        status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                        deleted_items: delete_rejection
                            .into_iter()
                            .flat_map(|status| {
                                delete.item_ids.iter().cloned().map(move |id| {
                                    kiapi::common::commands::ItemDeletionResult {
                                        id: Some(id),
                                        status: status as i32,
                                    }
                                })
                            })
                            .collect(),
                    },
                    "kiapi.common.commands.DeleteItemsResponse",
                ))
            } else {
                None
            }
        })
    }

    /// The live board wins over the file, the same way the writers in this
    /// toolset act on the board KiCad holds.
    #[tokio::test]
    async fn a_live_board_is_edited_over_ipc_and_the_file_is_left_alone() {
        let (_dir, board) = board_file();
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let server = spawn_kicad_with_shapes(
            &board,
            vec![("live-edge", "Edge.Cuts"), ("live-silk", "F.SilkS")],
            deleted.clone(),
            None,
        );
        let ctx = ctx_talking_to(server.address().to_string());

        let (body, is_error) = delete_graphics(
            &ctx,
            json!({ "board": board.to_str().unwrap(), "layer": "Edge.Cuts" }),
        )
        .await;

        assert!(!is_error, "{body}");
        assert_eq!(body["source"], json!("ipc"));
        assert_eq!(body["deleted"], json!(1));
        assert_eq!(*deleted.lock().unwrap(), vec!["live-edge".to_string()]);
        // The file is the last save; KiCad owns the board, so it stays as-is.
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    #[tokio::test]
    async fn live_graphic_delete_rejection_does_not_fall_back_to_the_saved_board() {
        let (_dir, board) = board_file();
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let server = spawn_kicad_with_shapes(
            &board,
            vec![("edge-top", "Edge.Cuts")],
            deleted.clone(),
            Some(kiapi::common::commands::ItemDeletionStatus::IdsImmutable),
        );
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 589, "method": "tools/call",
                "params": {"name": "delete_graphics", "arguments": {
                    "board": board, "layer": "Edge.Cuts"
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(response["isError"], true);
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        let recovery = &body["recovery"];
        assert_eq!(recovery["cause"], "kicad_api_rejection");
        assert_eq!(recovery["mutation_outcome"], "unknown");
        assert_eq!(recovery["retry_safe"], false);
        assert_eq!(recovery["evidence"]["rollback"], "not_established");
        assert_eq!(
            recovery["evidence"]["rejected_items"],
            json!([
                {"kiid": "edge-top", "status": "IDS_IMMUTABLE"}
            ])
        );
        assert_eq!(*deleted.lock().unwrap(), ["edge-top"]);
        // The matching edge also exists in the file: a fallthrough would remove it.
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }

    #[tokio::test]
    async fn a_filter_matching_nothing_deletes_nothing() {
        let (_dir, board) = board_file();

        let (body, is_error) = delete_graphics(
            &offline(),
            json!({
                "board": board.to_str().unwrap(),
                "layer": "B.SilkS"
            }),
        )
        .await;

        assert!(!is_error, "{body}");
        assert_eq!(body["count"], json!(0));
        assert_eq!(std::fs::read_to_string(&board).unwrap(), BOARD);
    }
}

#[cfg(test)]
mod net_count_tests {
    use super::board_mock::ctx_talking_to;
    use super::*;

    fn test_ctx() -> ToolContext {
        ctx_talking_to(String::new())
    }

    async fn net_count_of(board: &str) -> i64 {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, board).unwrap();
        let result =
            handle_get_board_info(&json!({ "board": path.to_str().unwrap() }), &test_ctx())
                .await
                .expect("handler should succeed");
        let body = match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
            _ => panic!("expected text content"),
        };
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        parsed["net_count"].as_i64().expect("net_count")
    }

    /// KiCad 10 has no top-level net table, so the old
    /// `find_all("net").len().saturating_sub(1)` — direct children only —
    /// reported 0 for every board saved by KiCad 10, however many nets it had.
    #[tokio::test]
    async fn a_kicad_10_board_with_no_net_table_still_counts_its_nets() {
        let board = "(kicad_pcb\n\
            \t(version 20260206)\n\
            \t(footprint \"R\"\n\t\t(pad \"1\" smd rect (at 0 0) (net \"GND\"))\n\
            \t\t(pad \"2\" smd rect (at 1 0) (net \"VCC\"))\n\t)\n\
            \t(segment (start 0 0) (end 1 0) (net \"GND\"))\n\
            )\n";
        assert_eq!(net_count_of(board).await, 2);
    }

    /// A KiCad ≤ 9 net is declared once and referenced many times; the old
    /// code happened to be right here only because it looked at the table.
    #[tokio::test]
    async fn a_kicad_9_board_counts_each_net_once() {
        let board = "(kicad_pcb\n\
            \t(version 20241229)\n\
            \t(net 0 \"\")\n\t(net 1 \"GND\")\n\t(net 2 \"VCC\")\n\
            \t(segment (start 0 0) (end 1 0) (net 1))\n\
            \t(via (at 1 0) (net 1))\n\
            )\n";
        assert_eq!(net_count_of(board).await, 2);
    }

    #[tokio::test]
    async fn a_board_with_only_the_unconnected_pseudo_net_counts_zero() {
        assert_eq!(
            net_count_of("(kicad_pcb\n  (version 20250610)\n  (net 0 \"\")\n)\n").await,
            0
        );
    }
}

#[cfg(test)]
mod mounting_hole_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    pub(super) fn ctx_with_ipc(ipc_address: String) -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address,
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    pub(super) fn blank_board(dir: &std::path::Path) -> std::path::PathBuf {
        let board = dir.join("board.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb\n  (version 20250610)\n  (generator \"konnect\")\n  (paper \"A4\")\n  (net 0 \"\")\n)\n",
        )
        .unwrap();
        board
    }

    pub(super) fn result_text(res: &CallToolResult) -> String {
        match res.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text content, got {other:?}"),
        }
    }

    /// A rep0 endpoint that completes every round-trip with an error status —
    /// a live KiCAD saying no. Mirrors the helper of the same name in
    /// `pcb_components`, which guards `place_component`'s fallback.
    pub(super) fn spawn_rejecting_kicad() -> crate::test_support::MockIpcServer {
        crate::test_support::MockIpcServer::spawn("rejecting-board", |_| {
            copperpour_ipc::gen::kiapi::common::ApiResponse {
                status: Some(copperpour_ipc::gen::kiapi::common::ApiResponseStatus {
                    status: copperpour_ipc::gen::kiapi::common::ApiStatusCode::AsBadRequest as i32,
                    error_message: "mock rejects everything".to_string(),
                }),
                header: None,
                message: None,
            }
        })
    }

    #[test]
    fn mounting_hole_pad_is_an_unplated_hole_with_no_annulus() {
        let pad = mounting_hole_pad(3.2);
        assert_eq!(pad.pad_type, "np_thru_hole");
        assert_eq!(pad.shape, "circle");
        assert_eq!(pad.drill_x, Some(3.2));
        assert_eq!(pad.drill_y, Some(3.2));
        assert!(!pad.drill_oval);
        // Pad equals drill, as KiCad's own plain MountingHole_* footprints are
        // (#462); and it matches the (size …) the file path writes, so a hole
        // placed over IPC and one written to the file are the same hole.
        assert_eq!(pad.size_x, 3.2);
        assert_eq!(pad.size_y, 3.2);
        assert_eq!(pad.layers, ["*.Cu", "*.Mask"]);
        assert_eq!(pad.x, 0.0);
        assert_eq!(pad.y, 0.0);
    }

    /// The bug: `add_mounting_hole` only ever edited the board file. Against a
    /// KiCAD holding the board open, the hole never appeared in the session and
    /// the next save discarded it — three calls, a success JSON each time, zero
    /// footprints on the board. A reachable KiCAD must now fail closed.
    #[tokio::test]
    async fn a_reachable_kicad_that_rejects_never_touches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read_to_string(&board).unwrap();

        let server = spawn_rejecting_kicad();
        let ctx = ctx_with_ipc(server.address().to_string());
        let args = json!({
            "board": board.to_str().unwrap(),
            "x": 5.0, "y": 6.0, "drill_diameter": 3.2, "reference": "H1"
        });
        let res = handle_add_mounting_hole(&args, &ctx).await.unwrap();

        assert!(res.is_error, "a rejection must not be reported as success");
        let text = result_text(&res);
        assert!(
            text.contains("rejected the mounting hole") && text.contains("not modified"),
            "the error must say the file was left alone: {text}"
        );
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            before,
            "a reachable KiCAD that says no must never trigger the file fallback"
        );
    }

    #[tokio::test]
    async fn an_unreachable_kicad_still_falls_back_to_the_board_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());

        // Empty ipc_address is classified TransportUnreachable, so no live
        // KiCAD can be holding this board.
        let ctx = ctx_with_ipc(String::new());
        let args = json!({
            "board": board.to_str().unwrap(),
            "x": 5.0, "y": 6.0, "drill_diameter": 3.2, "reference": "H1"
        });
        let res = handle_add_mounting_hole(&args, &ctx).await.unwrap();
        assert!(!res.is_error, "handler errored: {:?}", res.content);

        let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
        assert_eq!(parsed["source"], json!("file"));
        assert_eq!(parsed["reference"], json!("H1"));

        let updated = std::fs::read_to_string(&board).unwrap();
        assert!(
            updated.contains("(pad \"\" np_thru_hole circle"),
            "{updated}"
        );
        assert!(updated.contains("(drill 3.2)"), "{updated}");
        assert!(updated.contains("\"H1\""), "{updated}");
    }
}

#[cfg(test)]
mod mounting_hole_name_tests {
    //! Issue #462: `add_mounting_hole` wrote `MountingHole:MountingHole_{drill:.1}mm`.
    //! KiCad 10 ships no plain `MountingHole_3.2mm` (3.2 mm exists only as the
    //! M3 family) and spells round sizes without a decimal (`MountingHole_3mm`,
    //! never `3.0mm`), so the default call and every integer size wrote a name
    //! no stock KiCad resolves.

    use super::mounting_hole_tests::{blank_board, ctx_with_ipc, result_text};
    use super::*;

    #[test]
    fn shipped_drills_get_the_library_spelling() {
        for (drill, expected) in [
            (3.2, "MountingHole:MountingHole_3.2mm_M3"),
            (3.0, "MountingHole:MountingHole_3mm"),
            (4.0, "MountingHole:MountingHole_4mm"),
            (2.7, "MountingHole:MountingHole_2.7mm"),
            (4.3, "MountingHole:MountingHole_4.3mm_M4"),
            (8.4, "MountingHole:MountingHole_8.4mm_M8"),
        ] {
            assert_eq!(
                mounting_hole_lib_id(drill).as_deref(),
                Some(expected),
                "{drill}"
            );
        }
    }

    #[test]
    fn an_unshipped_drill_has_no_name() {
        for drill in [3.3, 3.45, 0.0, -1.0, 10.0, f64::NAN] {
            assert_eq!(mounting_hole_lib_id(drill), None, "{drill}");
        }
    }

    /// The table is a copy of what KiCad ships; the installed library is the
    /// truth. Skips silently on a machine without KiCad, like the other
    /// installed-library conformance checks.
    #[test]
    fn every_shipped_name_exists_in_the_installed_library() {
        let Some(pretty) = crate::kicad_install::share_roots()
            .into_iter()
            .map(|root| root.join("footprints").join("MountingHole.pretty"))
            .find(|dir| dir.is_dir())
        else {
            eprintln!("no installed KiCad footprint library found; skipping");
            return;
        };
        let mut missing = Vec::new();
        for (_, name) in MOUNTING_HOLE_NAMES {
            if !pretty.join(format!("{name}.kicad_mod")).is_file() {
                missing.push(*name);
            }
        }
        assert!(
            missing.is_empty(),
            "names not shipped by the installed KiCad at {}: {missing:?}",
            pretty.display()
        );
        // And the names the old formatter produced must NOT exist — otherwise
        // this fixture no longer proves the defect.
        for absent in [
            "MountingHole_3.2mm",
            "MountingHole_3.0mm",
            "MountingHole_4.0mm",
        ] {
            assert!(
                !pretty.join(format!("{absent}.kicad_mod")).is_file(),
                "{absent} exists in the installed library; the premise of #462 changed"
            );
        }
    }

    #[tokio::test]
    async fn an_unshipped_drill_refuses_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read_to_string(&board).unwrap();

        let ctx = ctx_with_ipc(String::new());
        let res = handle_add_mounting_hole(
            &json!({
                "board": board.to_str().unwrap(),
                "x": 5.0, "y": 6.0, "drill_diameter": 3.3, "reference": "H1"
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(
            res.is_error,
            "3.3 mm is not a shipped hole: {:?}",
            res.content
        );
        let text = result_text(&res);
        assert!(text.contains("3.3") && text.contains("3.2"), "{text}");
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            before,
            "nothing written"
        );
    }

    #[test]
    fn inline_file_placement_refuses_a_duplicate_reference_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let spec = MountingHoleSpec::new(3.2, "H1".to_string()).unwrap();
        let text_offset = mounting_hole_text_offset(spec.drill_diameter_mm);
        let prepared = super::super::pcb_components::PreparedFootprintPlacement::from_inline(
            "MountingHole".to_string(),
            vec![mounting_hole_pad(spec.drill_diameter_mm)],
            Vec::new(),
            copperpour_ipc::IpcFieldPlacement {
                reference_at: Some((0.0, text_offset, 0.0)),
                value_at: Some((0.0, -text_offset, 0.0)),
            },
            format_npth_footprint(5.0, 6.0, &spec),
        );

        let observed = insert_mounting_hole_file(&board, &spec, &prepared).unwrap();
        assert_eq!(observed, spec.lib_id);
        let before = std::fs::read_to_string(&board).unwrap();

        let refusal = insert_mounting_hole_file(&board, &spec, &prepared).unwrap_err();
        assert!(refusal.is_error);
        let text = result_text(&refusal);
        assert!(text.contains("reference 'H1' already exists"), "{text}");
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            before,
            "duplicate-reference refusal must leave the board byte-identical"
        );
    }

    /// #418: a save between the write and its readback is not a failure to
    /// add the hole. The board was replaced, so the outcome is uncertain.
    #[test]
    fn inline_file_placement_reports_a_readback_mismatch_as_uncertain() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let spec = MountingHoleSpec::new(3.2, "H1".to_string()).unwrap();
        let text_offset = mounting_hole_text_offset(spec.drill_diameter_mm);
        let prepared = super::super::pcb_components::PreparedFootprintPlacement::from_inline(
            "MountingHole".to_string(),
            vec![mounting_hole_pad(spec.drill_diameter_mm)],
            Vec::new(),
            copperpour_ipc::IpcFieldPlacement {
                reference_at: Some((0.0, text_offset, 0.0)),
                value_at: Some((0.0, -text_offset, 0.0)),
            },
            format_npth_footprint(5.0, 6.0, &spec),
        );
        let before = std::fs::read_to_string(&board).unwrap();
        copperpour_sexp::writer::test_hooks::save_after_replace(&board, before.clone());

        let result = insert_mounting_hole_file(&board, &spec, &prepared).unwrap_err();

        assert!(!copperpour_sexp::writer::test_hooks::armed(&board));
        let body: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(
            body["error"]["kind"], "mutation_outcome_uncertain",
            "{body}"
        );
        assert_eq!(body["error"]["operation"], "add_mounting_hole", "{body}");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    }

    /// The default call — the one Chris's E2E made — writes the name KiCad
    /// ships, and the response reports the name read back from the file.
    #[tokio::test]
    async fn the_default_drill_writes_a_name_stock_kicad_resolves() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());

        let ctx = ctx_with_ipc(String::new());
        let res = handle_add_mounting_hole(
            &json!({ "board": board.to_str().unwrap(), "x": 5.0, "y": 6.0, "reference": "H1" }),
            &ctx,
        )
        .await
        .unwrap();
        assert!(!res.is_error, "handler errored: {:?}", res.content);
        let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();

        let updated = std::fs::read_to_string(&board).unwrap();
        assert!(
            updated.contains("(footprint \"MountingHole:MountingHole_3.2mm_M3\""),
            "{updated}"
        );
        assert!(
            !updated.contains("MountingHole_3.2mm\""),
            "the old name must be gone"
        );
        assert_eq!(
            parsed["footprint"],
            json!("MountingHole:MountingHole_3.2mm_M3")
        );
        assert_eq!(parsed["drill_diameter"], json!(3.2));

        // Which geometry landed depends on whether this machine resolves
        // KiCad's library; either way the response must say which, and the
        // file must agree with it.
        match parsed["geometry"].as_str() {
            Some("library") => {
                assert!(
                    updated.contains("fp_circle"),
                    "library footprint carries its circles: {updated}"
                );
                assert!(parsed["geometry_note"].is_null());
            }
            Some("inline") => {
                assert!(
                    updated.contains("(size 3.2 3.2)"),
                    "no annulus, like KiCad's: {updated}"
                );
                assert!(parsed["geometry_note"]
                    .as_str()
                    .unwrap()
                    .contains("not resolvable"));
            }
            other => panic!("geometry must be library or inline, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod rounded_outline_tests {
    use super::*;

    fn endpoints(primitive: &OutlinePrimitive) -> ((f64, f64), (f64, f64)) {
        match primitive {
            OutlinePrimitive::Line { start, end } | OutlinePrimitive::Arc { start, end, .. } => {
                (*start, *end)
            }
        }
    }

    #[test]
    fn rounded_rectangle_is_a_closed_four_line_four_arc_path() {
        let outline = rounded_rectangle_outline(10.0, 20.0, 50.0, 60.0, 5.0).unwrap();
        assert_eq!(
            outline
                .iter()
                .filter(|item| matches!(item, OutlinePrimitive::Line { .. }))
                .count(),
            4
        );
        assert_eq!(
            outline
                .iter()
                .filter(|item| matches!(item, OutlinePrimitive::Arc { .. }))
                .count(),
            4
        );
        for index in 0..outline.len() {
            let (_, end) = endpoints(&outline[index]);
            let (next_start, _) = endpoints(&outline[(index + 1) % outline.len()]);
            assert_eq!(end, next_start, "outline gap after primitive {index}");
        }

        let OutlinePrimitive::Arc { start, mid, end } = &outline[1] else {
            panic!("top-right primitive should be an arc");
        };
        assert_eq!(*start, (45.0, 20.0));
        assert_eq!(*end, (50.0, 25.0));
        let center = (45.0, 25.0);
        let mid_radius = ((mid.0 - center.0).powi(2) + (mid.1 - center.1).powi(2)).sqrt();
        assert!((mid_radius - 5.0).abs() < 1e-9);
    }

    #[test]
    fn capsule_outline_omits_zero_length_sides() {
        let outline = rounded_rectangle_outline(0.0, 0.0, 30.0, 10.0, 5.0).unwrap();
        assert_eq!(
            outline
                .iter()
                .filter(|item| matches!(item, OutlinePrimitive::Line { .. }))
                .count(),
            2
        );
        assert_eq!(outline.len(), 6);
    }

    #[test]
    fn corner_radius_cannot_overlap_itself() {
        let error = rounded_rectangle_outline(0.0, 0.0, 20.0, 10.0, 5.1).unwrap_err();
        assert_eq!(error.0, "corner_radius");
        assert!(error.1.contains("half the shorter side"));
    }
}

/// The board-graphics tools (`set_board_size`, `add_board_outline`,
/// `add_board_text`, `import_svg_logo`) went to IPC on `with_ipc(..).is_ok()`,
/// which conflated "no KiCAD there" with "KiCAD said no" and ignored the
/// `board` argument entirely. Both halves are covered here: a reachable KiCAD
/// that refuses must leave the file alone, and an unreachable one must still
/// produce the file edit.
#[cfg(test)]
mod board_write_gate_tests {
    use super::mounting_hole_tests::{
        blank_board, ctx_with_ipc, result_text, spawn_rejecting_kicad,
    };
    use super::*;

    fn board_args(board: &std::path::Path) -> serde_json::Value {
        json!({
            "board": board.to_str().unwrap(),
            "x1": 10.0, "y1": 10.0, "x2": 30.0, "y2": 25.0
        })
    }

    #[tokio::test]
    async fn outline_on_a_rejecting_kicad_never_touches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read_to_string(&board).unwrap();

        let server = spawn_rejecting_kicad();
        let ctx = ctx_with_ipc(server.address().to_string());
        let res = handle_add_board_outline(&board_args(&board), &ctx)
            .await
            .unwrap();

        assert!(res.is_error, "a rejection must not be reported as success");
        assert!(
            result_text(&res).contains("board file was not modified"),
            "{}",
            result_text(&res)
        );
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            before,
            "a reachable KiCAD refused, so the file must be untouched"
        );
    }

    #[tokio::test]
    async fn outline_on_an_unreachable_kicad_edits_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());

        // Empty ipc_address classifies as TransportUnreachable: no live KiCAD
        // can be holding this board, so the file edit is safe.
        let ctx = ctx_with_ipc(String::new());
        let res = handle_add_board_outline(&board_args(&board), &ctx)
            .await
            .unwrap();
        assert!(!res.is_error, "handler errored: {:?}", res.content);

        let parsed: serde_json::Value = serde_json::from_str(&result_text(&res)).unwrap();
        assert_eq!(parsed["source"], json!("file"));

        let updated = std::fs::read_to_string(&board).unwrap();
        assert_eq!(
            updated.matches("Edge.Cuts").count(),
            4,
            "expected four outline segments: {updated}"
        );
    }

    #[tokio::test]
    async fn rounded_outline_file_fallback_writes_real_kicad_arcs() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let ctx = ctx_with_ipc(String::new());
        let mut args = board_args(&board);
        args["corner_radius"] = json!(3.0);

        let result = handle_add_board_outline(&args, &ctx).await.unwrap();
        assert!(!result.is_error, "handler errored: {:?}", result.content);
        let response: serde_json::Value = serde_json::from_str(&result_text(&result)).unwrap();
        assert_eq!(response["corner_radius"], 3.0);
        assert_eq!(response["line_count"], 4);
        assert_eq!(response["arc_count"], 4);

        let updated = std::fs::read_to_string(&board).unwrap();
        assert_eq!(updated.matches("(gr_line").count(), 4, "{updated}");
        assert_eq!(updated.matches("(gr_arc").count(), 4, "{updated}");
        parse_sexp(&updated).expect("rounded outline remains valid KiCad S-expression");
    }

    #[tokio::test]
    async fn board_text_on_a_rejecting_kicad_never_touches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read_to_string(&board).unwrap();

        let server = spawn_rejecting_kicad();
        let ctx = ctx_with_ipc(server.address().to_string());
        let args = json!({
            "board": board.to_str().unwrap(),
            "text": "REV A", "x": 5.0, "y": 5.0
        });
        let res = handle_add_board_text(&args, &ctx).await.unwrap();

        assert!(res.is_error, "a rejection must not be reported as success");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    }

    #[tokio::test]
    async fn set_board_size_on_a_rejecting_kicad_never_touches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read_to_string(&board).unwrap();

        let server = spawn_rejecting_kicad();
        let ctx = ctx_with_ipc(server.address().to_string());
        let args = json!({
            "board": board.to_str().unwrap(),
            "width": 20.0, "height": 15.0
        });
        let res = handle_set_board_size(&args, &ctx).await.unwrap();

        assert!(res.is_error, "a rejection must not be reported as success");
        assert_eq!(std::fs::read_to_string(&board).unwrap(), before);
    }
}

/// `add_board_text` writes the coordinates KiCad writes (#838).
#[cfg(test)]
mod board_text_coordinate_tests {
    use super::mounting_hole_tests::{blank_board, ctx_with_ipc};
    use super::*;

    /// KiCad's own serialization, from `specctra_two_resistors.README.md`.
    const KICAD_BOARD: &str = include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");

    /// #838 through the served dispatch. The coordinates are the float noise
    /// older responses reported (#747); KiCad 10.0.6 resaves them, and a
    /// rotation of `90.00000000000001`, as `(at 54.61 27.94 90)` (see the
    /// README). Nothing else in KiCad's file changes.
    #[tokio::test]
    async fn the_served_dispatch_writes_the_coordinates_kicad_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, KICAD_BOARD).unwrap();
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds");

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 838,
                "method": "tools/call",
                "params": {
                    "name": "add_board_text",
                    "arguments": {
                        "board": path.display().to_string(),
                        "text": "hi",
                        "x": 54.60999999999999,
                        "y": 27.939999999999998,
                        "rotation": 90.00000000000001
                    }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_ne!(result["isError"], json!(true), "{result}");
        let body: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["source"], json!("file"), "{body}");
        // The response echoes the caller's values, as #839 does.
        assert_eq!(body["x"], json!(54.60999999999999), "{body}");

        let after = std::fs::read_to_string(&path).unwrap();
        let start = after.find("(gr_text \"hi\"").expect("text written");
        let (_, end) = copperpour_sexp::writer::find_balanced_block(&after, start).unwrap();
        assert!(
            after[start..end].contains("(at 54.61 27.94 90)"),
            "{}",
            &after[start..end]
        );
        // The splice adds a newline and indent before the block.
        let rest = format!("{}{}", &after[..start - "\n  ".len()], &after[end..]);
        assert_eq!(rest, KICAD_BOARD, "KiCad's own content is unchanged");
    }

    /// `1.8e303` is finite, but rounding scales it past `f64::MAX`, and the
    /// `inf` it becomes is not a number KiCad can load. Refused unwritten.
    #[tokio::test]
    async fn a_coordinate_rounding_cannot_represent_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read_to_string(&board).unwrap();
        for field in ["x", "y", "rotation"] {
            let mut args = json!({
                "board": board.to_str().unwrap(),
                "text": "hi", "x": 5.0, "y": 5.0
            });
            args[field] = json!(1.8e303);
            let result = handle_add_board_text(&args, &ctx_with_ipc(String::new()))
                .await
                .unwrap();
            assert!(result.is_error, "{field}");
            assert_eq!(
                crate::mcp::error::extract_error_kind(&result).as_deref(),
                Some("invalid_argument"),
                "{field}"
            );
            assert_eq!(std::fs::read_to_string(&board).unwrap(), before, "{field}");
        }
    }

    /// The readback against the file the bug wrote: the noisy `(at …)` is not
    /// the position requested, and KiCad's resave of it is.
    #[test]
    fn gr_text_landed_reads_the_written_position() {
        let block = |at: &str| {
            format!(
                "(kicad_pcb (gr_text \"hi\" (at {at}) (layer \"F.SilkS\") \
                 (effects (font (size 1 1) (thickness 0.15))) (uuid \"t1\")))"
            )
        };
        let at = [54.61, 27.94, 90.0];
        let effects = GrTextEffects {
            size: 1.0,
            thickness: 0.15,
            mirror: false,
            bold: false,
            italic: false,
        };
        let noisy = block("54.60999999999999 27.939999999999998 90.00000000000001");
        assert!(gr_text_landed(&noisy, "t1", at, effects).is_err());
        assert_eq!(
            gr_text_landed(&block("54.61 27.94 90"), "t1", at, effects),
            Ok(())
        );
        assert!(gr_text_landed(&block("54.61 27.94 90"), "t2", at, effects).is_err());
    }
}

/// `add_board_text` file/IPC thickness parity and `thickness`/`mirror`/`bold`/`italic` (#41).
#[cfg(test)]
mod board_text_effects_tests {
    use super::board_mock::spawn_kicad_holding_board;
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;
    use copperpour_ipc::gen::kiapi;
    use prost::Message;
    use std::sync::{Arc, Mutex};

    const KICAD_BOARD: &str = include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");

    async fn call_served(
        handler: &McpHandler,
        arguments: serde_json::Value,
    ) -> (bool, serde_json::Value) {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 41,
                "method": "tools/call",
                "params": {
                    "name": "add_board_text",
                    "arguments": arguments
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("JSON-RPC result");
        let is_error = result["isError"] == json!(true);
        let text = result["content"][0]["text"].as_str().unwrap();
        let body = serde_json::from_str(text).unwrap_or_else(|_| json!({ "raw": text }));
        (is_error, body)
    }

    async fn make_handler(ipc_address: String) -> McpHandler {
        McpHandler::new(ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address,
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: true,
        })
        .await
        .expect("handler builds")
    }

    fn spawn_recording_board_text_kicad(
        board: &std::path::Path,
        captured: Arc<Mutex<Vec<kiapi::board::types::BoardText>>>,
    ) -> crate::test_support::MockIpcServer {
        spawn_kicad_holding_board(board, move |command| {
            let name = command.type_url.rsplit('.').next().unwrap();
            if name != "CreateItems" {
                return None;
            }
            let req =
                kiapi::common::commands::CreateItems::decode(command.value.as_slice()).unwrap();
            for item in &req.items {
                if item.type_url.ends_with("BoardText") {
                    let bt = kiapi::board::types::BoardText::decode(item.value.as_slice()).unwrap();
                    captured.lock().unwrap().push(bt);
                }
            }
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::CreateItemsResponse {
                    header: None,
                    status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                    created_items: req
                        .items
                        .into_iter()
                        .map(|item| kiapi::common::commands::ItemCreationResult {
                            status: Some(kiapi::common::commands::ItemStatus {
                                code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                                error_message: String::new(),
                            }),
                            item: Some(item),
                        })
                        .collect(),
                },
                "kiapi.common.commands.CreateItemsResponse",
            ))
        })
    }

    /// Issue #41: at size 2.0 with no explicit thickness, file and IPC paths
    /// must agree on 0.30 mm (size * 0.15), not 0.15 mm on file vs 0.30 mm on IPC.
    #[tokio::test]
    async fn file_and_ipc_paths_agree_on_default_thickness_for_non_unit_size() {
        let dir = tempfile::tempdir().unwrap();
        let file_board = dir.path().join("file.kicad_pcb");
        let ipc_board = dir.path().join("ipc.kicad_pcb");
        std::fs::write(&file_board, KICAD_BOARD).unwrap();
        std::fs::write(&ipc_board, KICAD_BOARD).unwrap();

        let file_handler = make_handler(String::new()).await;
        let (is_error, file_body) = call_served(
            &file_handler,
            json!({
                "board": file_board.display().to_string(),
                "text": "BACK2",
                "x": 10.0,
                "y": 20.0,
                "size": 2.0
            }),
        )
        .await;
        assert!(!is_error, "{file_body}");
        assert_eq!(file_body["source"], "file");
        assert_eq!(file_body["thickness"], json!(0.3));

        let saved = std::fs::read_to_string(&file_board).unwrap();
        let tree = parse_sexp(&saved).unwrap();
        let written = tree
            .find_all("gr_text")
            .into_iter()
            .find(|n| n.get(1).and_then(|v| v.as_str()) == Some("BACK2"))
            .expect("BACK2 written");
        let file_thickness = written
            .find("effects")
            .and_then(|e| e.find("font"))
            .and_then(|f| f.find_f64("thickness"))
            .expect("thickness written");

        let captured = Arc::new(Mutex::new(Vec::new()));
        let kicad = spawn_recording_board_text_kicad(&ipc_board, Arc::clone(&captured));
        let ipc_handler = make_handler(kicad.address().to_string()).await;
        let (is_error, ipc_body) = call_served(
            &ipc_handler,
            json!({
                "board": ipc_board.display().to_string(),
                "text": "IPCBACK2",
                "x": 10.0,
                "y": 20.0,
                "size": 2.0
            }),
        )
        .await;
        assert!(!is_error, "{ipc_body}");
        assert_eq!(ipc_body["source"], "ipc");
        assert_eq!(ipc_body["thickness"], json!(0.3));

        let sent = captured.lock().unwrap();
        assert_eq!(sent.len(), 1);
        let attrs = sent[0].text.as_ref().unwrap().attributes.as_ref().unwrap();
        let ipc_thickness_mm = attrs.stroke_width.as_ref().unwrap().value_nm as f64 / 1_000_000.0;

        assert_eq!(file_thickness, 0.3);
        assert_eq!(ipc_thickness_mm, 0.3);
        assert_eq!(file_thickness, ipc_thickness_mm);
    }

    /// Issue #41: explicit thickness, mirror, bold and italic land identically
    /// on both the file path and the IPC path.
    #[tokio::test]
    async fn explicit_thickness_mirror_bold_and_italic_work_on_both_paths() {
        let dir = tempfile::tempdir().unwrap();
        let file_board = dir.path().join("file.kicad_pcb");
        let ipc_board = dir.path().join("ipc.kicad_pcb");
        std::fs::write(&file_board, KICAD_BOARD).unwrap();
        std::fs::write(&ipc_board, KICAD_BOARD).unwrap();

        let file_handler = make_handler(String::new()).await;
        let (is_error, file_body) = call_served(
            &file_handler,
            json!({
                "board": file_board.display().to_string(),
                "text": "REV B",
                "x": 15.0,
                "y": 25.0,
                "layer": "B.SilkS",
                "size": 1.5,
                "thickness": 0.25,
                "mirror": true,
                "bold": true,
                "italic": true
            }),
        )
        .await;
        assert!(!is_error, "{file_body}");
        assert_eq!(file_body["thickness"], json!(0.25));
        assert_eq!(file_body["mirror"], json!(true));
        assert_eq!(file_body["bold"], json!(true));
        assert_eq!(file_body["italic"], json!(true));

        let saved = std::fs::read_to_string(&file_board).unwrap();
        let start = saved.find("(gr_text \"REV B\"").expect("REV B written");
        let (_, end) = copperpour_sexp::writer::find_balanced_block(&saved, start).unwrap();
        let block = &saved[start..end];
        assert!(block.contains("(size 1.5 1.5)"), "{block}");
        assert!(block.contains("(thickness 0.25)"), "{block}");
        assert!(block.contains("(bold yes)"), "{block}");
        assert!(block.contains("(italic yes)"), "{block}");
        assert!(block.contains("(justify mirror)"), "{block}");

        let captured = Arc::new(Mutex::new(Vec::new()));
        let kicad = spawn_recording_board_text_kicad(&ipc_board, Arc::clone(&captured));
        let ipc_handler = make_handler(kicad.address().to_string()).await;
        let (is_error, ipc_body) = call_served(
            &ipc_handler,
            json!({
                "board": ipc_board.display().to_string(),
                "text": "REV B",
                "x": 15.0,
                "y": 25.0,
                "layer": "B.SilkS",
                "size": 1.5,
                "thickness": 0.25,
                "mirror": true,
                "bold": true,
                "italic": true
            }),
        )
        .await;
        assert!(!is_error, "{ipc_body}");
        assert_eq!(ipc_body["thickness"], json!(0.25));
        assert_eq!(ipc_body["mirror"], json!(true));
        assert_eq!(ipc_body["bold"], json!(true));
        assert_eq!(ipc_body["italic"], json!(true));

        let sent = captured.lock().unwrap();
        assert_eq!(sent.len(), 1);
        let attrs = sent[0].text.as_ref().unwrap().attributes.as_ref().unwrap();
        assert_eq!(attrs.size.as_ref().unwrap().x_nm, 1_500_000);
        assert_eq!(attrs.size.as_ref().unwrap().y_nm, 1_500_000);
        assert_eq!(attrs.stroke_width.as_ref().unwrap().value_nm, 250_000);
        assert!(attrs.mirrored);
        assert!(attrs.bold);
        assert!(attrs.italic);
    }

    /// Invalid size, thickness, rotation, or style flags are refused before
    /// touching either IPC or the saved board file.
    #[tokio::test]
    async fn invalid_style_and_dimension_arguments_are_refused_unwritten() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, KICAD_BOARD).unwrap();

        let captured = Arc::new(Mutex::new(Vec::new()));
        let kicad = spawn_recording_board_text_kicad(&board, Arc::clone(&captured));
        let ipc_handler = make_handler(kicad.address().to_string()).await;
        let file_handler = make_handler(String::new()).await;

        let bad_cases = [
            ("size", json!(0.0)),
            ("size", json!(-1.0)),
            ("size", json!(1e-7)),
            ("size", json!(1e-6)),
            ("size", json!(3000.0)),
            ("size", json!("big")),
            ("thickness", json!(0.0)),
            ("thickness", json!(-0.15)),
            ("thickness", json!(1e-7)),
            ("thickness", json!(3000.0)),
            ("thickness", json!("thick")),
            ("rotation", json!("90")),
            ("mirror", json!("yes")),
            ("bold", json!(1)),
            ("italic", json!("true")),
        ];
        for (field, value) in &bad_cases {
            let mut args = json!({
                "board": board.display().to_string(),
                "text": "BAD",
                "x": 10.0,
                "y": 10.0
            });
            args[*field] = value.clone();

            for (label, handler) in [("file", &file_handler), ("ipc", &ipc_handler)] {
                let (is_error, body) = call_served(handler, args.clone()).await;
                assert!(is_error, "{label} {field}={value}: {body}");
                assert_eq!(
                    body["error"]["kind"],
                    json!("invalid_argument"),
                    "{label} {field}={value}: {body}"
                );
            }
            // Direct handler check too, bypassing JSON Schema validation.
            let direct =
                handle_add_board_text(&args, &mounting_hole_tests::ctx_with_ipc(String::new()))
                    .await
                    .unwrap();
            assert!(direct.is_error, "direct {field}={value}");
            assert_eq!(
                crate::mcp::error::extract_error_kind(&direct).as_deref(),
                Some("invalid_argument"),
                "direct {field}={value}"
            );
        }
        assert!(
            captured.lock().unwrap().is_empty(),
            "refused calls must never send CreateItems"
        );
        assert_eq!(
            std::fs::read_to_string(&board).unwrap(),
            KICAD_BOARD,
            "refused calls must leave the board file untouched"
        );
    }

    /// Post-write readback rejects the old hardcoded `(thickness 0.15)` at
    /// `size: 2.0`, as well as any dropped `mirror`, `bold` or `italic` flag.
    #[test]
    fn gr_text_landed_rejects_mismatched_effects() {
        let at = [10.0, 20.0, 0.0];
        let expected = GrTextEffects {
            size: 2.0,
            thickness: 0.3,
            mirror: true,
            bold: true,
            italic: true,
        };
        let valid = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                     (effects (font (size 2 2) (thickness 0.3) (bold yes) (italic yes)) (justify mirror)) \
                     (uuid \"u1\")))";
        assert_eq!(gr_text_landed(valid, "u1", at, expected), Ok(()));

        // The file-path bug from #41: hardcoded thickness 0.15 at size 2.0.
        let old_bug = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                       (effects (font (size 2 2) (thickness 0.15) (bold yes) (italic yes)) (justify mirror)) \
                       (uuid \"u1\")))";
        assert!(gr_text_landed(old_bug, "u1", at, expected).is_err());

        let missing_mirror = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                              (effects (font (size 2 2) (thickness 0.3) (bold yes) (italic yes))) \
                              (uuid \"u1\")))";
        assert!(gr_text_landed(missing_mirror, "u1", at, expected).is_err());

        let missing_bold = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                            (effects (font (size 2 2) (thickness 0.3) (italic yes)) (justify mirror)) \
                            (uuid \"u1\")))";
        assert!(gr_text_landed(missing_bold, "u1", at, expected).is_err());

        let missing_italic = "(kicad_pcb (gr_text \"X\" (at 10 20 0) (layer \"B.SilkS\") \
                              (effects (font (size 2 2) (thickness 0.3) (bold yes)) (justify mirror)) \
                              (uuid \"u1\")))";
        assert!(gr_text_landed(missing_italic, "u1", at, expected).is_err());

        // Unexpected mirror when mirror=false.
        let unmirrored = GrTextEffects {
            mirror: false,
            ..expected
        };
        assert!(gr_text_landed(valid, "u1", at, unmirrored).is_err());
    }
}

/// `add_zone`'s twin of `pcb_routing::zone_net_format_tests` — same #192
/// defect, second copy of the broken lookup.
#[cfg(test)]
mod zone_net_format_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    fn text_of(r: &CallToolResult) -> String {
        match r.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    const KICAD_10: &str = "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n\t(segment\n\t\t(start 10 10)\n\t\t(end 20 10)\n\t\t(width 0.2)\n\t\t(layer \"F.Cu\")\n\t\t(net \"GND\")\n\t)\n)\n";
    const LEGACY: &str = "(kicad_pcb\n  (version 20240108)\n  (generator \"pcbnew\")\n  (net 0 \"\")\n  (net 7 \"GND\")\n)\n";

    async fn zone(board: &str, net: &str) -> (CallToolResult, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, board).unwrap();
        let result = handle_add_zone(
            &json!({
                "board": path.to_str().unwrap(), "net_name": net, "layer": "B.Cu",
                "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
            }),
            &test_ctx(),
        )
        .await
        .unwrap();
        (result, std::fs::read_to_string(&path).unwrap())
    }

    #[tokio::test]
    async fn a_kicad_10_zone_references_the_net_by_name() {
        let (result, after) = zone(KICAD_10, "GND").await;
        assert!(!result.is_error, "{}", text_of(&result));
        let zone_at = after.find("(zone").expect("zone written");
        let z = &after[zone_at..];
        assert!(z.contains("(net \"GND\")"), "{z}");
        assert!(!z.contains("(net 0)"), "{z}");
        assert!(!z.contains("net_name"), "{z}");
        assert!(z.contains("(layers \"B.Cu\")"), "{z}");
    }

    #[tokio::test]
    async fn a_legacy_zone_keeps_the_declared_id_and_net_name_pair() {
        let (result, after) = zone(LEGACY, "GND").await;
        assert!(!result.is_error, "{}", text_of(&result));
        let z = &after[after.find("(zone").unwrap()..];
        assert!(z.contains("(net 7) (net_name \"GND\")"), "{z}");
        assert!(z.contains("(layer \"B.Cu\")"), "{z}");
    }

    #[tokio::test]
    async fn an_undeclared_net_on_a_legacy_board_is_refused_not_zeroed() {
        let (result, after) = zone(LEGACY, "PWR").await;
        assert!(result.is_error, "{}", text_of(&result));
        assert_eq!(after, LEGACY);
    }

    fn body_of(r: &CallToolResult) -> serde_json::Value {
        serde_json::from_str(&text_of(r)).expect("tool results are JSON")
    }

    async fn zone_with(board: &str, extra: serde_json::Value) -> (CallToolResult, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, board).unwrap();
        let mut args = json!({
            "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
            "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
        });
        for (key, value) in extra.as_object().expect("object").clone() {
            args[key] = value;
        }
        let result = handle_add_zone(&args, &test_ctx()).await.unwrap();
        (result, std::fs::read_to_string(&path).unwrap())
    }

    /// The defect this replaced: with no IPC attempt at all, `add_zone` wrote
    /// the file and reported plain success, so a zone added while KiCad held
    /// the board open was invisible and was dropped by KiCad's next save
    /// (#192). The file path is still there — it is the right thing to do when
    /// nothing is holding the board — but it now says so.
    #[tokio::test]
    async fn the_file_fallback_names_itself_and_warns() {
        let (result, _) = zone_with(KICAD_10, json!({})).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let body = body_of(&result);
        assert_eq!(body["source"], json!("file"));
        assert_eq!(
            body["fallback_reason"],
            json!({
                "kind": "transport_unreachable",
                "message": "KiCad IPC is unreachable and no exact-board sibling lock was present."
            })
        );
        let warning = body["warning"].as_str().expect("a fallback must warn");
        assert!(warning.contains("IPC was unreachable"), "{warning}");
        assert!(warning.contains("no exact-board sibling lock"), "{warning}");
        assert!(
            warning.contains("current Copperpour server session"),
            "{warning}"
        );
        assert!(warning.contains("crashed or was force-quit"), "{warning}");
    }

    #[tokio::test]
    async fn the_new_fields_reach_the_s_expression() {
        let (result, after) = zone_with(
            KICAD_10,
            json!({ "name": "ground pour", "priority": 3, "pad_connection": "solid" }),
        )
        .await;
        assert!(!result.is_error, "{}", text_of(&result));
        let z = &after[after.find("(zone").expect("zone written")..];
        assert!(z.contains("(name \"ground pour\")"), "{z}");
        assert!(z.contains("(priority 3)"), "{z}");
        assert!(z.contains("(connect_pads yes (clearance"), "{z}");
        assert!(copperpour_sexp::parse_sexp(&after).is_ok(), "still parses");

        let body = body_of(&result);
        assert_eq!(body["name"], json!("ground pour"));
        assert_eq!(body["priority"], json!(3));
        assert_eq!(body["pad_connection"], json!("solid"));
    }

    /// KiCad spells "thermal" and "priority 0" by writing nothing at all, so
    /// the defaults must not start emitting nodes pcbnew never writes.
    #[tokio::test]
    async fn the_defaults_write_what_pcbnew_writes() {
        let (result, after) = zone_with(KICAD_10, json!({})).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let z = &after[after.find("(zone").expect("zone written")..];
        assert!(z.contains("(connect_pads (clearance 0.2))"), "{z}");
        assert!(z.contains("(min_thickness 0.2)"), "{z}");
        assert!(
            z.contains(
                "(fill yes (thermal_gap 0.5) (thermal_bridge_width 0.5) (island_removal_mode 0))"
            ),
            "{z}"
        );
        assert!(!z.contains("(priority"), "priority 0 is implicit: {z}");
        assert!(
            !z.contains("(name"),
            "an unnamed zone gets no name node: {z}"
        );
    }

    #[tokio::test]
    async fn the_thermal_and_island_settings_reach_the_s_expression() {
        let (result, after) = zone_with(
            KICAD_10,
            json!({
                "pad_connection": "thermal_pth", "thermal_gap": 0.3, "thermal_spoke_width": 0.4,
                "island_removal": "area", "min_island_area_mm2": 2.5
            }),
        )
        .await;
        assert!(!result.is_error, "{}", text_of(&result));
        let z = &after[after.find("(zone").expect("zone written")..];
        assert!(z.contains("(connect_pads thru_hole_only (clearance"), "{z}");
        assert!(
            z.contains(
                "(fill yes (thermal_gap 0.3) (thermal_bridge_width 0.4) (island_removal_mode 2) \
                 (island_area_min 2.5))"
            ),
            "{z}"
        );

        let (result, after) = zone_with(KICAD_10, json!({ "island_removal": "never" })).await;
        assert!(!result.is_error, "{}", text_of(&result));
        let z = &after[after.find("(zone").expect("zone written")..];
        assert!(z.contains("(island_removal_mode 1))"), "{z}");
        assert!(!z.contains("island_area_min"), "{z}");

        let (_, after) = zone_with(KICAD_10, json!({ "island_removal": "area" })).await;
        let z = &after[after.find("(zone").expect("zone written")..];
        assert!(
            z.contains("(island_removal_mode 2) (island_area_min 10))"),
            "KiCad's default area: {z}"
        );
    }

    /// Every argument this change adds is refused by name when it cannot be
    /// sent, and nothing is written.
    #[tokio::test]
    async fn each_bad_thermal_or_island_argument_is_refused_by_name() {
        for (extra, field) in [
            (json!({ "thermal_gap": 0 }), "thermal_gap"),
            (json!({ "thermal_gap": "0.3" }), "thermal_gap"),
            (
                json!({ "thermal_spoke_width": -0.4 }),
                "thermal_spoke_width",
            ),
            (json!({ "island_removal": "small" }), "island_removal"),
            (json!({ "island_removal": 2 }), "island_removal"),
            (
                json!({ "island_removal": "area", "min_island_area_mm2": -1 }),
                "min_island_area_mm2",
            ),
            (
                json!({ "island_removal": "area", "min_island_area_mm2": 2147.484 }),
                "min_island_area_mm2",
            ),
            (json!({ "min_island_area_mm2": 2.5 }), "min_island_area_mm2"),
            (
                json!({ "island_removal": "never", "min_island_area_mm2": 2.5 }),
                "min_island_area_mm2",
            ),
        ] {
            let (result, after) = zone_with(KICAD_10, extra.clone()).await;
            assert!(result.is_error, "{extra}: {}", text_of(&result));
            let body = body_of(&result);
            assert_eq!(
                body["error"]["kind"],
                json!("invalid_argument"),
                "{extra}: {body}"
            );
            assert_eq!(body["error"]["field"], json!(field), "{extra}: {body}");
            assert_eq!(after, KICAD_10, "{extra}: file must be untouched");
        }
    }

    /// KiCad's zone dialog refuses a spoke narrower than the minimum width,
    /// and so does `add_zone`.
    #[tokio::test]
    async fn a_spoke_narrower_than_the_minimum_width_is_refused() {
        let extra = json!({ "min_width": 0.3, "thermal_spoke_width": 0.25 });
        let (result, after) = zone_with(KICAD_10, extra.clone()).await;
        assert!(result.is_error, "{extra}: {}", text_of(&result));
        let body = body_of(&result);
        assert_eq!(
            body["error"]["field"],
            json!("thermal_spoke_width"),
            "{extra}: {body}"
        );
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("narrower than min_width"),
            "{extra}: {body}"
        );
        assert_eq!(after, KICAD_10, "{extra}: file must be untouched");
        let (result, _) = zone_with(
            KICAD_10,
            json!({ "min_width": 0.6, "thermal_spoke_width": 0.6 }),
        )
        .await;
        assert!(!result.is_error, "{}", text_of(&result));
    }

    /// A spoke width left out is KiCad's 0.5 mm, or `min_width` where that is
    /// wider, so the fill does not skip it as narrower than the zone allows.
    #[tokio::test]
    async fn a_spoke_left_out_is_at_least_the_minimum_width() {
        for (min_width, spoke) in [(0.3, "0.5"), (0.6, "0.6")] {
            let (result, after) = zone_with(KICAD_10, json!({ "min_width": min_width })).await;
            assert!(!result.is_error, "{min_width}: {}", text_of(&result));
            let z = &after[after.find("(zone").expect("zone written")..];
            assert!(
                z.contains(&format!("(thermal_bridge_width {spoke})")),
                "{min_width}: {z}"
            );
        }
    }

    /// Served, both zone tools refuse the new arguments by name, at the schema
    /// gate or in the handler, write nothing, and add no pending report.
    #[tokio::test]
    async fn the_thermal_and_island_refusals_are_served_by_both_zone_tools() {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        #[cfg(feature = "issue-reporting")]
        let reports = tempfile::tempdir().unwrap();
        #[cfg(feature = "issue-reporting")]
        let reporter = {
            use crate::issue_reporting::{IssueReporter, IssueReportingConfig};
            let reporter = std::sync::Arc::new(IssueReporter::with_overrides(
                IssueReportingConfig {
                    enabled: true,
                    capture: true,
                    automatic: false,
                },
                None,
                Some(reports.path().join("pending-reports")),
                None,
                None,
                "stdio".into(),
                None,
            ));
            handler.set_issue_reporter(reporter.clone());
            let config = reporter.effective_config();
            assert!(config.enabled && config.capture && !config.automatic);
            reporter
        };
        for tool in ["add_zone", "add_copper_pour"] {
            for (extra, field) in [
                (json!({ "thermal_gap": 0 }), "thermal_gap"),
                (json!({ "island_removal": "small" }), "island_removal"),
                (
                    json!({ "island_removal": "area", "min_island_area_mm2": 3000 }),
                    "min_island_area_mm2",
                ),
                (
                    json!({ "min_width": 0.3, "thermal_spoke_width": 0.25 }),
                    "thermal_spoke_width",
                ),
                (json!({ "min_island_area_mm2": 2.5 }), "min_island_area_mm2"),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("board.kicad_pcb");
                std::fs::write(&path, KICAD_10).unwrap();
                let mut args = json!({
                    "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
                    "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
                });
                for (key, value) in extra.as_object().unwrap() {
                    args[key] = value.clone();
                }
                let result =
                    crate::tools::project_file_writer_tests::served_call(&handler, tool, args)
                        .await;
                let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
                assert!(result.is_error, "{tool} {extra}: {body}");
                assert_eq!(
                    body["error"]["kind"],
                    json!("invalid_argument"),
                    "{tool} {extra}: {body}"
                );
                assert_eq!(
                    body["error"]["field"],
                    json!(field),
                    "{tool} {extra}: {body}"
                );
                assert!(
                    body["message"].as_str().unwrap().contains(field)
                        && !body["error"]["reason"].as_str().unwrap().is_empty(),
                    "{tool} {extra}: {body}"
                );
                assert_eq!(
                    std::fs::read_to_string(&path).unwrap(),
                    KICAD_10,
                    "{tool} {extra}"
                );
                #[cfg(feature = "issue-reporting")]
                assert!(reporter.list_pending().is_empty(), "{tool} {extra}");
            }
        }
    }

    #[tokio::test]
    async fn pad_connection_none_writes_the_no_token() {
        let (_, after) = zone_with(KICAD_10, json!({ "pad_connection": "none" })).await;
        let z = &after[after.find("(zone").unwrap()..];
        assert!(z.contains("(connect_pads no (clearance"), "{z}");
    }

    #[tokio::test]
    async fn an_unknown_pad_connection_is_refused_before_anything_is_written() {
        let (result, after) =
            zone_with(KICAD_10, json!({ "pad_connection": "thermal_relief" })).await;
        assert!(result.is_error, "{}", text_of(&result));
        assert!(text_of(&result).contains("'solid', 'thermal', 'thermal_pth' or 'none'"));
        assert_eq!(after, KICAD_10, "file must be untouched");
    }

    /// A KiCad that answers — even to say no — may be holding this board, so
    /// the file must not be edited behind it. This is `attempt_ipc_write`'s
    /// fail-closed rule; before this change `add_zone` reached the same
    /// outcome through `refuse_if_board_open_in_kicad`, which had no IPC path
    /// to offer instead.
    #[tokio::test]
    async fn a_rejecting_kicad_never_touches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, KICAD_10).unwrap();
        let server = super::mounting_hole_tests::spawn_rejecting_kicad();
        let ctx = super::mounting_hole_tests::ctx_with_ipc(server.address().to_string());
        let result = handle_add_zone(
            &json!({
                "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
                "points": [ {"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0} ]
            }),
            &ctx,
        )
        .await
        .unwrap();

        assert!(result.is_error, "{}", text_of(&result));
        assert!(
            text_of(&result).contains("board file was not modified"),
            "{}",
            text_of(&result)
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD_10);
    }

    /// A vertex missing `x` or `y` is refused by name at the schema gate, on
    /// both tools that share the zone schema, and nothing is written.
    #[tokio::test]
    async fn a_vertex_missing_a_coordinate_is_refused_at_the_gate() {
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");
        for tool in ["add_zone", "add_copper_pour"] {
            for (points, field, reason) in [
                (
                    json!([{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}, {"y": 10.0}]),
                    "points[3].x",
                    "\"x\" is a required property",
                ),
                (
                    json!([{"x": 0.0, "y": 0.0}, {"x": 10.0}, {"x": 10.0, "y": 10.0}]),
                    "points[1].y",
                    "\"y\" is a required property",
                ),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("board.kicad_pcb");
                std::fs::write(&path, KICAD_10).unwrap();
                let result = crate::tools::project_file_writer_tests::served_call(
                    &handler,
                    tool,
                    json!({
                        "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
                        "points": points
                    }),
                )
                .await;
                let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
                assert_eq!(
                    body["error"]["kind"],
                    json!("invalid_argument"),
                    "{tool}: {body}"
                );
                assert_eq!(body["error"]["field"], json!(field), "{tool}: {body}");
                assert_eq!(body["error"]["reason"], json!(reason), "{tool}: {body}");
                assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD_10, "{tool}");
            }
        }
    }

    /// The handler refuses the same vertices when the schema gate is not in
    /// front of it, and a coordinate that is not a number as well.
    #[tokio::test]
    async fn the_handler_checks_every_vertex_first() {
        for (points, field) in [
            (
                json!([{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}, {"y": 10.0}]),
                "points[3].x",
            ),
            (
                json!([{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": "0"}, {"x": 10.0, "y": 10.0}]),
                "points[1].y",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("board.kicad_pcb");
            std::fs::write(&path, KICAD_10).unwrap();
            let result = handle_add_zone(
                &json!({
                    "board": path.to_str().unwrap(), "net_name": "GND", "layer": "B.Cu",
                    "points": points
                }),
                &test_ctx(),
            )
            .await
            .unwrap();
            assert!(result.is_error, "{}", text_of(&result));
            let body: serde_json::Value = serde_json::from_str(&text_of(&result)).unwrap();
            assert_eq!(body["error"]["field"], json!(field), "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD_10, "{field}");
        }
    }
}

#[cfg(test)]
mod board_size_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    fn ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    /// A KiCad-10-shaped board (tab indentation) already carrying a 20x10
    /// outline at the origin, the way pcbnew saves one.
    const BOARD_WITH_OUTLINE: &str = "(kicad_pcb\n\
        \t(version 20260206)\n\
        \t(generator \"pcbnew\")\n\
        \t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(31 \"B.Cu\" signal)\n\t)\n\
        \t(gr_line\n\t\t(start 0 0)\n\t\t(end 20 0)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
        \t(gr_line\n\t\t(start 20 0)\n\t\t(end 20 10)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
        \t(gr_line\n\t\t(start 20 10)\n\t\t(end 0 10)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
        \t(gr_line\n\t\t(start 0 10)\n\t\t(end 0 0)\n\t\t(stroke (width 0.05) (type default))\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
        )";

    async fn resize(board_text: &str, w: f64, h: f64) -> (CallToolResult, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, board_text).unwrap();
        let result = handle_set_board_size(
            &serde_json::json!({
                "board": path.to_str().unwrap(),
                "width": w,
                "height": h
            }),
            &ctx(),
        )
        .await
        .unwrap();
        let after = std::fs::read_to_string(&path).unwrap();
        (result, after)
    }

    fn edge_cuts_lines(content: &str) -> usize {
        find_direct_child_blocks(content, "kicad_pcb")
            .into_iter()
            .filter(|&(s, e)| {
                let b = &content[s..e];
                b.starts_with("(gr_line") && b.contains("\"Edge.Cuts\"")
            })
            .count()
    }

    fn text_of_result(result: &CallToolResult) -> String {
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
            other => panic!("expected text, got {other:?}"),
        }
    }

    /// #314: since the first release this tool appended a second rectangle on
    /// every call — the board accumulated outlines and failed DRC with a
    /// self-intersecting Edge.Cuts while the tool reported success.
    #[tokio::test]
    async fn resizing_replaces_the_outline_instead_of_stacking_a_second_one() {
        let (result, after) = resize(BOARD_WITH_OUTLINE, 45.0, 30.0).await;
        assert!(!result.is_error);

        assert_eq!(
            edge_cuts_lines(&after),
            4,
            "exactly one rectangle must remain: {after}"
        );
        assert!(after.contains("(end 45"), "new width missing: {after}");
        assert!(
            !after.contains("(end 20 0)"),
            "old outline survived: {after}"
        );

        // And the response says what actually happened, not what was asked.
        let output: serde_json::Value = serde_json::from_str(&text_of_result(&result)).unwrap();
        assert_eq!(output["replaced_segments"], 4);
        assert_eq!(output["source"], "file");
    }

    /// Two resizes in a row must not accumulate either — the second replaces
    /// the first rectangle.
    #[tokio::test]
    async fn a_second_resize_still_leaves_one_rectangle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("board.kicad_pcb");
        std::fs::write(&path, BOARD_WITH_OUTLINE).unwrap();
        for (w, h) in [(45.0, 30.0), (60.0, 40.0)] {
            let result = handle_set_board_size(
                &serde_json::json!({
                    "board": path.to_str().unwrap(),
                    "width": w,
                    "height": h
                }),
                &ctx(),
            )
            .await
            .unwrap();
            assert!(!result.is_error);
        }
        let after = std::fs::read_to_string(&path).unwrap();
        assert_eq!(edge_cuts_lines(&after), 4, "{after}");
        assert!(after.contains("(end 60"), "{after}");
    }

    /// An empty board still gets its first outline (the old behavior that was
    /// actually correct).
    #[tokio::test]
    async fn a_board_without_an_outline_gains_one() {
        let bare = "(kicad_pcb\n\t(version 20260206)\n\t(generator \"pcbnew\")\n)";
        let (result, after) = resize(bare, 30.0, 20.0).await;
        assert!(!result.is_error);
        assert_eq!(edge_cuts_lines(&after), 4, "{after}");
    }

    /// An outline containing anything but plain segments refuses untouched:
    /// silently deleting an arc or polygon outline would be guessing at
    /// design intent.
    #[tokio::test]
    async fn a_curved_outline_refuses_and_the_file_is_untouched() {
        let curved = "(kicad_pcb\n\
            \t(version 20260206)\n\
            \t(gr_line\n\t\t(start 0 0)\n\t\t(end 20 0)\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
            \t(gr_arc\n\t\t(start 20 0)\n\t\t(mid 25 5)\n\t\t(end 20 10)\n\t\t(layer \"Edge.Cuts\")\n\t)\n\
            )";
        let (result, after) = resize(curved, 45.0, 30.0).await;
        assert!(result.is_error);
        assert_eq!(after, curved, "a refusal must not modify the file");
        let text = text_of_result(&result);
        assert!(text.contains("arc"), "the refusal names the shape: {text}");
    }

    /// The live-path classifier: a pad-typed `Any` must not be counted, a
    /// non-Edge.Cuts segment must not be deleted, and non-segment Edge.Cuts
    /// geometry is reported by kind (#244's type-URL rule applied here).
    #[test]
    fn partitioning_live_shapes_is_layer_and_type_exact() {
        use copperpour_ipc::gen::kiapi;

        let edge_segment = builders::pack_any(
            &builders::board_segment("Edge.Cuts", 0.05, 0.0, 0.0, 20.0, 0.0),
            "kiapi.board.types.BoardGraphicShape",
        );
        let silk_segment = builders::pack_any(
            &builders::board_segment("F.SilkS", 0.12, 0.0, 0.0, 5.0, 0.0),
            "kiapi.board.types.BoardGraphicShape",
        );
        let mut arc = builders::board_segment("Edge.Cuts", 0.05, 0.0, 0.0, 1.0, 1.0);
        arc.shape = Some(kiapi::common::types::GraphicShape {
            geometry: Some(kiapi::common::types::graphic_shape::Geometry::Arc(
                kiapi::common::types::GraphicArcAttributes::default(),
            )),
            ..arc.shape.unwrap_or_default()
        });
        let edge_arc = builders::pack_any(&arc, "kiapi.board.types.BoardGraphicShape");
        // A pad whose bytes would happily decode as a shape (#244).
        let pad = builders::pack_any(
            &kiapi::board::types::Pad::default(),
            "kiapi.board.types.Pad",
        );

        let (ids, other) = partition_edge_cuts_shapes(&[edge_segment, silk_segment, edge_arc, pad]);
        // The plain Edge.Cuts segment has no KIID here (builder does not set
        // one), so ids stays empty — but the arc is still detected by kind.
        assert!(ids.is_empty());
        assert_eq!(other, vec!["arc"]);
    }
}

/// `get_board_info` used to read only the file — the last save — while every
/// writer in this toolset acts on the board KiCad holds. On a board with
/// unsaved edits the two disagreed completely, most visibly as layer_count 0
/// and net_count 0 for a board KiCad was showing fully populated.
#[cfg(test)]
mod board_info_source_tests {
    use super::board_mock::{ctx_talking_to, spawn_kicad_holding_board};
    use super::*;
    use copperpour_ipc::gen::kiapi;

    /// A board saved before anything was placed on it: the empty stub the
    /// file-only reader kept reporting.
    const EMPTY_STUB: &str = "(kicad_pcb\n\t(version 20260206)\n\t(paper \"A3\")\n)\n";

    /// A KiCad holding `board` open with `layers` enabled, `copper` of them
    /// copper, and `nets` real nets — none of it saved to the file.
    ///
    /// The net list carries KiCad's unconnected pseudo-net (code 0, empty
    /// name) ahead of the real ones, because `GetNets` returns it and the
    /// count must not.
    fn spawn_kicad_holding(
        board: &std::path::Path,
        layers: usize,
        copper: u32,
        nets: usize,
    ) -> crate::test_support::MockIpcServer {
        spawn_kicad_holding_board(board, move |command| {
            board_info_payload(command, layers, copper, nets)
        })
    }

    fn board_info_payload(
        command: &prost_types::Any,
        layers: usize,
        copper: u32,
        nets: usize,
    ) -> Option<prost_types::Any> {
        if command.type_url.ends_with("GetTitleBlockInfo") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::common::types::TitleBlockInfo {
                    title: "Live title".to_string(),
                    revision: "B".to_string(),
                    ..Default::default()
                },
                "kiapi.common.types.TitleBlockInfo",
            ))
        } else if command.type_url.ends_with("GetBoardEnabledLayers") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::board::commands::BoardEnabledLayersResponse {
                    copper_layer_count: copper,
                    layers: (0..layers as i32).collect(),
                },
                "kiapi.board.commands.BoardEnabledLayersResponse",
            ))
        } else if command.type_url.ends_with("GetNets") {
            Some(copperpour_ipc::builders::pack_any(
                &kiapi::board::commands::NetsResponse {
                    nets: std::iter::once(kiapi::board::types::Net {
                        code: Some(kiapi::board::types::NetCode { value: 0 }),
                        name: String::new(),
                    })
                    .chain((1..=nets).map(|index| kiapi::board::types::Net {
                        code: Some(kiapi::board::types::NetCode {
                            value: index as i32,
                        }),
                        name: format!("N{index}"),
                    }))
                    .collect(),
                },
                "kiapi.board.commands.NetsResponse",
            ))
        } else {
            None
        }
    }

    const SAVED_BOARD: &[u8] =
        include_bytes!("../../tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb");

    async fn served_board_info(
        board: &Path,
        address: &str,
        source: Option<&str>,
    ) -> (bool, serde_json::Value) {
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: address.to_string(),
            eager_toolsets: true,
            ..ctx_talking_to(String::new()).config.clone()
        })
        .await
        .unwrap();
        let mut arguments = json!({"board": board});
        if let Some(source) = source {
            arguments["board_source"] = json!(source);
        }
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 468, "method": "tools/call",
                "params": {"name": "get_board_info", "arguments": arguments}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body = serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        (response["isError"] == true, body)
    }

    #[tokio::test]
    async fn served_board_info_surfaces_each_bound_query_failure() {
        for failed in ["GetTitleBlockInfo", "GetBoardEnabledLayers", "GetNets"] {
            let dir = tempfile::tempdir().unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::write(&board, SAVED_BOARD).unwrap();
            let reached = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let seen = reached.clone();
            let server = spawn_kicad_holding_board(&board, move |command| {
                if command.type_url.ends_with(failed) {
                    seen.store(true, std::sync::atomic::Ordering::Relaxed);
                    None // AS_OK with no required response payload.
                } else {
                    board_info_payload(command, 2, 2, 3)
                }
            });
            let (error, body) = served_board_info(&board, server.address(), None).await;
            assert!(
                reached.load(std::sync::atomic::Ordering::Relaxed),
                "{failed} was queried"
            );
            assert!(
                error,
                "{failed} was silently replaced by saved state: {body}"
            );
            assert_eq!(body["error"]["kind"], "editor_unavailable", "{body}");
            let diagnostic = match failed {
                "GetBoardEnabledLayers" => "enabled-layer set",
                other => other,
            };
            assert!(
                body.to_string().contains(diagnostic),
                "failed query is named: {body}"
            );
            assert_eq!(std::fs::read(&board).unwrap(), SAVED_BOARD);
        }
    }

    #[tokio::test]
    async fn served_board_info_distinguishes_live_and_saved_domains() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, SAVED_BOARD).unwrap();
        let server = spawn_kicad_holding(&board, 2, 2, 3);
        let (error, live) = served_board_info(&board, server.address(), None).await;
        assert!(!error, "{live}");
        assert_eq!(live["source"], "ipc");
        assert_eq!(live["title"], "Live title");
        assert_eq!(live["copper_layer_count"], 2);
        assert_eq!(live["net_count"], 3);
        assert_eq!(live["paper"], "A4");
        assert_eq!(live["sources"]["metadata"], "ipc");
        assert_eq!(live["sources"]["paper"], "saved_board");
        assert_eq!(
            live["source_evidence"]["excludes_unsaved_editor_state"],
            false
        );

        let (error, saved) = served_board_info(&board, server.address(), Some("saved")).await;
        assert!(!error, "{saved}");
        assert_eq!(saved["source"], "file");
        assert_eq!(saved["copper_layer_count"], 6); // KiCad-resaved fixture's declared stack.
        assert_eq!(saved["net_count"], 0);
        assert_eq!(saved["sources"]["metadata"], "saved_board");
        assert_eq!(saved["source_evidence"]["reason"], "explicitly_requested");
        assert_eq!(
            saved["source_evidence"]["excludes_unsaved_editor_state"],
            true
        );
        assert_eq!(std::fs::read(&board).unwrap(), SAVED_BOARD);
    }

    #[tokio::test]
    async fn served_board_info_rejects_invalid_selector_and_unavailable_live() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, SAVED_BOARD).unwrap();
        let (error, invalid) = served_board_info(&board, "", Some("stale")).await;
        assert!(error, "{invalid}");
        assert_eq!(invalid["error"]["kind"], "invalid_argument");
        let (error, live) = served_board_info(&board, "", Some("live")).await;
        assert!(error, "{live}");
        assert_eq!(live["error"]["kind"], "editor_unavailable");
    }

    #[tokio::test]
    async fn served_board_info_reads_saved_when_exact_board_is_not_open() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, SAVED_BOARD).unwrap();
        let server =
            super::board_mock::spawn_kicad_holding_boards(&[], |_| panic!("no board queries"));
        let (error, saved) = served_board_info(&board, server.address(), None).await;
        assert!(!error, "{saved}");
        assert_eq!(saved["source"], "file");
        assert_eq!(saved["copper_layer_count"], 6);
        assert_eq!(
            saved["source_evidence"]["reason"],
            "board_not_open_in_kicad"
        );
        let (error, refused) = served_board_info(&board, server.address(), Some("live")).await;
        assert!(error, "{refused}");
    }

    async fn board_info(board: &std::path::Path, ctx: &ToolContext) -> serde_json::Value {
        let result = handle_get_board_info(&json!({ "board": board.to_str().unwrap() }), ctx)
            .await
            .expect("handler should succeed");
        assert!(!result.is_error, "{:?}", result.content);
        match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
            other => panic!("expected text content, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_live_board_is_reported_instead_of_the_last_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, EMPTY_STUB).unwrap();
        // Six copper layers among 27 enabled. Ids 3..26 are all `*.Cu`, so a
        // tally of layer names would say 24 — the response field says 6.
        let server = spawn_kicad_holding(&board, 27, 6, 99);

        let info = board_info(&board, &ctx_talking_to(server.address().to_string())).await;

        assert_eq!(info["source"], json!("ipc"));
        assert_eq!(info["layer_count"], json!(27));
        assert_eq!(info["copper_layer_count"], json!(6));
        // 99 real nets, not 100: GetNets also returned the pseudo-net.
        assert_eq!(info["net_count"], json!(99));
        assert_eq!(info["title"], json!("Live title"));
        assert_eq!(info["revision"], json!("B"));
        // Page size has no IPC equivalent, so it stays a file reading.
        assert_eq!(info["paper"], json!("A3"));
    }

    #[tokio::test]
    async fn an_offline_session_still_reads_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, EMPTY_STUB).unwrap();

        let info = board_info(&board, &ctx_talking_to(String::new())).await;

        assert_eq!(info["source"], json!("file"));
        assert_eq!(info["source_evidence"]["reason"], "kicad_ipc_unreachable");
        assert_eq!(info["net_count"], json!(0));
        assert_eq!(info["paper"], json!("A3"));
    }

    /// The pseudo-net is the only net a freshly-created board has, and both
    /// paths have to call that zero. The file path is covered by
    /// `a_board_with_only_the_unconnected_pseudo_net_counts_zero`; this is the
    /// live half, which used to report 1.
    #[tokio::test]
    async fn a_live_board_with_only_the_pseudo_net_counts_zero() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, EMPTY_STUB).unwrap();
        let server = spawn_kicad_holding(&board, 2, 2, 0);

        let info = board_info(&board, &ctx_talking_to(server.address().to_string())).await;

        assert_eq!(info["source"], json!("ipc"));
        assert_eq!(info["net_count"], json!(0));
    }

    /// KiCad's API has no page settings, so paper comes from the file even on
    /// the live path — and when the file cannot be read there is no honest
    /// answer. Reporting A4 would invent a page size the board never stated.
    #[tokio::test]
    async fn an_unreadable_file_reports_no_paper_rather_than_a4() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, EMPTY_STUB).unwrap();
        let server = spawn_kicad_holding(&board, 2, 2, 3);
        std::fs::remove_file(&board).unwrap();

        let info = board_info(&board, &ctx_talking_to(server.address().to_string())).await;

        assert_eq!(info["source"], json!("ipc"));
        assert_eq!(info["paper"], serde_json::Value::Null);
        assert_eq!(info["sources"]["paper"], "unavailable");
        assert_eq!(info["sources"]["metadata"], "ipc");
        // The live half of the answer is unaffected by the missing file.
        assert_eq!(info["net_count"], json!(3));
    }
}
#[cfg(test)]
mod board_info_paper_tests {
    use super::*;
    use crate::router::ToolRouter;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    /// Deliberately empty ipc_address: with_ipc fails fast against it, so the
    /// handler takes the file path this PR changes.
    fn test_ctx() -> ToolContext {
        ToolContext::new(
            ServerConfig {
                kicad_cli: String::new(),
                kicad_binary: String::new(),
                ipc_address: String::new(),
                project_dir: None,
                jlcpcb_db_path: None,
                auto_load_toolsets: false,
                eager_toolsets: false,
            },
            Arc::new(ToolRouter::new()),
        )
    }

    /// A board saved before anything was placed on it: the empty stub the
    /// file-only reader kept reporting.
    const EMPTY_STUB: &str = "(kicad_pcb\n\t(version 20260206)\n\t(paper \"A3\")\n)\n";

    async fn board_info(board: &std::path::Path, ctx: &ToolContext) -> serde_json::Value {
        let result = handle_get_board_info(&json!({ "board": board.to_str().unwrap() }), ctx)
            .await
            .expect("handler should succeed");
        assert!(!result.is_error, "{:?}", result.content);
        match &result.content[0] {
            crate::mcp::protocol::ToolContent::Text { text } => serde_json::from_str(text).unwrap(),
            other => panic!("expected text content, got {other:?}"),
        }
    }

    /// A custom size is `(paper "User" W H)`: the name alone answers nothing,
    /// so the dimensions ride along. This is the defect in #219 — the response
    /// used to carry only the token "User".
    #[tokio::test]
    async fn a_user_paper_size_reports_its_dimensions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb\n\t(version 20260206)\n\t(paper \"User\" 431.8 279.4)\n)\n",
        )
        .unwrap();

        let info = board_info(&board, &test_ctx()).await;

        assert_eq!(info["paper"], json!("User"));
        assert_eq!(
            info["paper_size_mm"],
            json!({"width": 431.8, "height": 279.4})
        );
    }

    /// A named size implies its dimensions, so `paper_size_mm` is null rather
    /// than a redundant copy of what every caller already knows about A3.
    #[tokio::test]
    async fn a_named_paper_size_reports_no_dimensions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, EMPTY_STUB).unwrap();

        let info = board_info(&board, &test_ctx()).await;

        assert_eq!(info["paper"], json!("A3"));
        assert_eq!(info["paper_size_mm"], serde_json::Value::Null);
    }
}

/// One board read is one board lookup (#676).
///
/// `with_board_ipc_classified` resolves the requested board before it runs
/// its closure and hands the document over. A closure that calls
/// `find_open_board` itself instead would pay a second `GetOpenDocuments`,
/// each on its own socket, for a document it had already been given. The
/// count alone does not show which document the closure then addresses, so
/// the mock also records the document each board command names.
#[cfg(test)]
mod single_board_lookup_tests {
    use super::board_mock::ctx_talking_to;
    use super::*;
    use crate::test_support::MockIpcServer;
    use copperpour_ipc::gen::kiapi;
    use kiapi::common::types::DocumentSpecifier;
    use prost::Message;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    /// Each board command the mock served, with the document it named.
    type NamedDocuments = Arc<Mutex<Vec<(&'static str, Option<DocumentSpecifier>)>>>;

    /// A KiCad holding `board`, counting how many times it is asked which
    /// documents are open and recording the document every board command
    /// names.
    fn spawn_kicad_counting_lookups(
        board: &Path,
        lookups: Arc<AtomicUsize>,
        named: NamedDocuments,
    ) -> MockIpcServer {
        let document = super::board_mock::board_document(&board.to_string_lossy());
        MockIpcServer::spawn("counting-lookups", move |request| {
            let command = request.message.expect("a command");
            let bytes = command.value.as_slice();
            let name = |command: &'static str, document: Option<DocumentSpecifier>| {
                named.lock().unwrap().push((command, document));
            };
            let body = if command.type_url.ends_with("GetOpenDocuments") {
                lookups.fetch_add(1, Ordering::Relaxed);
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::commands::GetOpenDocumentsResponse {
                        documents: vec![document.clone()],
                    },
                    "kiapi.common.commands.GetOpenDocumentsResponse",
                ))
            } else if command.type_url.ends_with("GetTitleBlockInfo") {
                let request = kiapi::common::commands::GetTitleBlockInfo::decode(bytes).unwrap();
                name("GetTitleBlockInfo", request.document);
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::common::types::TitleBlockInfo {
                        title: "Counted".to_string(),
                        ..Default::default()
                    },
                    "kiapi.common.types.TitleBlockInfo",
                ))
            } else if command.type_url.ends_with("GetBoardEnabledLayers") {
                let request = kiapi::board::commands::GetBoardEnabledLayers::decode(bytes).unwrap();
                name("GetBoardEnabledLayers", request.board);
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::board::commands::BoardEnabledLayersResponse {
                        layers: vec![
                            kiapi::board::types::BoardLayer::BlFCu as i32,
                            kiapi::board::types::BoardLayer::BlBCu as i32,
                        ],
                        copper_layer_count: 2,
                    },
                    "kiapi.board.commands.BoardEnabledLayersResponse",
                ))
            } else if command.type_url.ends_with("GetNets") {
                let request = kiapi::board::commands::GetNets::decode(bytes).unwrap();
                name("GetNets", request.board);
                Some(copperpour_ipc::builders::pack_any(
                    &kiapi::board::commands::NetsResponse {
                        nets: vec![kiapi::board::types::Net {
                            code: Some(kiapi::board::types::NetCode { value: 1 }),
                            name: "GND".to_string(),
                        }],
                    },
                    "kiapi.board.commands.NetsResponse",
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
        })
    }

    #[tokio::test]
    async fn get_board_info_asks_which_board_once() {
        let directory = tempfile::tempdir().unwrap();
        let board = directory.path().join("counted.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb (version 20241229) (generator \"pcbnew\"))",
        )
        .unwrap();
        let lookups = Arc::new(AtomicUsize::new(0));
        let named = NamedDocuments::default();
        let server = spawn_kicad_counting_lookups(&board, lookups.clone(), named.clone());
        let ctx = ctx_talking_to(server.address().to_string());

        let result = handle_get_board_info(
            &serde_json::json!({ "board": board.to_string_lossy() }),
            &ctx,
        )
        .await
        .expect("a board KiCad holds is answered over IPC");

        let body: serde_json::Value = match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text content, got {other:?}"),
        };
        assert_eq!(body["source"], "ipc", "{body}");
        assert_eq!(body["title"], "Counted", "{body}");
        assert_eq!(
            lookups.load(Ordering::Relaxed),
            1,
            "the document the binding step resolved is handed to the closure, \
             so nothing asks KiCad for it a second time"
        );
        // One lookup is only right if the closure then addresses the document
        // that lookup returned, not a blank or different one.
        let resolved = super::board_mock::board_document(&board.to_string_lossy());
        assert_eq!(
            *named.lock().unwrap(),
            [
                ("GetTitleBlockInfo", Some(resolved.clone())),
                ("GetBoardEnabledLayers", Some(resolved.clone())),
                ("GetNets", Some(resolved)),
            ],
            "every board command names the document GetOpenDocuments returned"
        );
    }
}

#[cfg(test)]
mod board_revision_tests {
    use super::board_mock::ctx_talking_to;
    use super::mounting_hole_tests::result_text;
    use super::*;
    use crate::tools::ServerConfig;
    use std::sync::Arc;

    /// Saved by KiCad 10.0.5; see `specctra_two_resistors.README.md`.
    const BOARD: &str = include_str!("../../tests/fixtures/specctra_two_resistors.kicad_pcb");

    /// The save that lands between a fallback's read and its write: the
    /// page size KiCad's Page Settings dialog would change.
    fn newer() -> String {
        BOARD.replacen("(paper \"A4\")", "(paper \"A3\")", 1)
    }

    const LOGO: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100">
        <path d="M0 0 L100 0 L100 100 L0 100 Z" fill="black"/>
    </svg>"##;

    /// Every fallback this guard covers, with arguments that reach its write.
    fn cases(dir: &Path, board: &Path) -> Vec<(&'static str, serde_json::Value)> {
        let svg = dir.join("logo.svg");
        std::fs::write(&svg, LOGO).unwrap();
        let board = board.display().to_string();
        vec![
            (
                "set_board_size",
                json!({"board": board, "width": 50.0, "height": 40.0}),
            ),
            ("add_layer", json!({"board": board, "layer_name": "In1.Cu"})),
            (
                "add_board_outline",
                json!({"board": board, "x1": 0.0, "y1": 0.0, "x2": 10.0, "y2": 10.0}),
            ),
            (
                "delete_graphics",
                json!({"board": board, "layer": "Edge.Cuts"}),
            ),
            (
                "add_board_text",
                json!({"board": board, "text": "REV B", "x": 5.0, "y": 5.0}),
            ),
            (
                "add_zone",
                json!({
                    "board": board, "net_name": "GND", "layer": "F.Cu",
                    "points": [{"x": 0, "y": 0}, {"x": 10, "y": 0}, {"x": 10, "y": 10}]
                }),
            ),
            (
                "import_svg_logo",
                json!({"board": board, "svg": svg.display().to_string(), "width_mm": 5.0}),
            ),
        ]
    }

    async fn call(tool: &str, args: &serde_json::Value) -> CallToolResult {
        let def = tools()
            .into_iter()
            .find(|def| def.name == tool)
            .expect("registered tool");
        (def.handler)(args, Arc::new(ctx_talking_to(String::new())))
            .await
            .unwrap_or_else(|error| panic!("{tool}: {error:#}"))
    }

    fn body(result: &CallToolResult) -> serde_json::Value {
        serde_json::from_str(&result_text(result)).unwrap()
    }

    fn assert_conflict(tool: &str, error: &serde_json::Value, board: &Path) {
        assert_eq!(error["kind"], "conflict", "{tool}: {error}");
        assert_eq!(
            error["paths"],
            json!([board.display().to_string()]),
            "{tool}: {error}"
        );
    }

    #[tokio::test]
    async fn a_board_saved_between_read_and_write_is_refused_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        for (tool, args) in cases(dir.path(), &board) {
            std::fs::write(&board, BOARD).unwrap();
            crate::tools::write_hook::set(newer());
            let result = call(tool, &args).await;

            assert!(
                !crate::tools::write_hook::armed(),
                "{tool} bypassed the revision-checked write"
            );
            assert!(
                result.is_error,
                "{tool} reported success over a newer board"
            );
            assert_conflict(tool, &body(&result)["error"], &board);
            assert_eq!(
                std::fs::read_to_string(&board).unwrap(),
                newer(),
                "{tool} must leave the newer save byte for byte"
            );
        }
    }

    /// A readback that no longer holds the edit comes after the board was
    /// replaced. That is not a refusal.
    #[test]
    fn a_readback_mismatch_is_an_uncertain_outcome() {
        let board = Path::new("/boards/board.kicad_pcb");
        let written = Err(SexpError::ReadbackMismatch {
            path: board.to_path_buf(),
        });
        let result = crate::tools::replace_outcome(board, "board", "add_board_text", written)
            .unwrap()
            .expect("an error result");
        let error = &body(&result)["error"];
        assert_eq!(error["kind"], "mutation_outcome_uncertain", "{error}");
        assert_eq!(error["operation"], "add_board_text", "{error}");
        assert_eq!(error["path"], "/boards/board.kicad_pcb", "{error}");

        let refused = crate::tools::replace_outcome(board, "board", "add_board_text", Ok(false))
            .unwrap()
            .expect("an error result");
        assert_conflict("add_board_text", &body(&refused)["error"], board);
        assert!(
            crate::tools::replace_outcome(board, "board", "add_board_text", Ok(true))
                .unwrap()
                .is_none()
        );
    }

    /// The top-level blocks a tool edits: `set_board_size` replaces the
    /// Edge.Cuts lines, `delete_graphics` deletes them, and `add_layer`
    /// extends the layer table.
    fn edited_by(tool: &str, block: &str) -> bool {
        match tool {
            "set_board_size" | "delete_graphics" => {
                block.starts_with("(gr_line") && block.contains("\"Edge.Cuts\"")
            }
            "add_layer" => block.starts_with("(layers"),
            _ => false,
        }
    }

    #[tokio::test]
    async fn an_unchanged_board_is_written_with_its_kicad_content_kept() {
        let blocks: Vec<&str> = find_direct_child_blocks(BOARD, "kicad_pcb")
            .into_iter()
            .map(|(start, end)| &BOARD[start..end])
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        for (tool, args) in cases(dir.path(), &board) {
            std::fs::write(&board, BOARD).unwrap();
            let result = call(tool, &args).await;
            assert!(!result.is_error, "{tool}: {:?}", result.content);
            // add_layer has no IPC path, so it reports no source.
            if tool != "add_layer" {
                assert_eq!(body(&result)["source"], "file", "{tool}");
            }

            let after = std::fs::read_to_string(&board).unwrap();
            assert_ne!(after, BOARD, "{tool} wrote nothing");
            let mut from = 0;
            for block in blocks.iter().filter(|block| !edited_by(tool, block)) {
                let at = after[from..]
                    .find(block)
                    .unwrap_or_else(|| panic!("{tool} lost or reordered:\n{block}"));
                from += at + block.len();
            }
        }
    }

    #[tokio::test]
    async fn the_served_dispatch_reports_the_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, BOARD).unwrap();
        let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .expect("handler builds");

        crate::tools::write_hook::set(newer());
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 845,
                "method": "tools/call",
                "params": {
                    "name": "add_board_text",
                    "arguments": {
                        "board": board.display().to_string(),
                        "text": "REV B", "x": 5.0, "y": 5.0
                    }
                }
            }))
            .await
            .expect("tools/call receives a response");
        let result = response.result.expect("successful JSON-RPC response");
        assert_eq!(result["isError"], json!(true), "{result}");
        let text: serde_json::Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_conflict("add_board_text", &text["error"], &board);
        assert_eq!(std::fs::read_to_string(&board).unwrap(), newer());
    }

    /// Sibling route (#318): `add_mounting_hole` with a resolved library
    /// footprint carries its pad `zone_settings` (`ZcsFull` on
    /// `MountingHole_2.2mm_M2_DIN965_Pad`).
    #[tokio::test]
    async fn add_mounting_hole_carries_library_pad_zone_settings() {
        use board_mock::{spawn_kicad_holding_items, ItemStore};
        use copperpour_ipc::builders::any_is;
        use copperpour_ipc::gen::kiapi::board::types::{
            FootprintInstance, Pad, ZoneConnectionStyle,
        };
        use prost::Message;
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let pretty = dir.path().join("MountingHole.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        std::fs::write(
            pretty.join("MountingHole_2.2mm_M2.kicad_mod"),
            include_str!("../../tests/fixtures/issue_300_mountinghole_m2_pad_kicad10.kicad_mod"),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("fp-lib-table"),
            "(fp_lib_table\n  (version 7)\n  (lib (name \"MountingHole\")(type \"KiCad\")(uri \"${KIPRJMOD}/MountingHole.pretty\")(options \"\")(descr \"\")))\n",
        )
        .unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n",
        )
        .unwrap();

        let store = Arc::new(Mutex::new(ItemStore::default()));
        let server = spawn_kicad_holding_items(&board, vec![], store.clone(), |_| {}, |_, _| None);
        let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
            ipc_address: server.address().to_string(),
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "add_mounting_hole",
                    "arguments": {
                        "board": board.display().to_string(),
                        "x": 10.0,
                        "y": 10.0,
                        "drill_diameter": 2.2,
                        "reference": "H1"
                    }
                }
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert!(!result["isError"].as_bool().unwrap_or(false), "{result}");

        let fp =
            FootprintInstance::decode(store.lock().unwrap().items[0].value.as_slice()).unwrap();
        let pads: Vec<Pad> = fp
            .definition
            .unwrap()
            .items
            .iter()
            .filter(|item| any_is(item, "kiapi.board.types.Pad"))
            .map(|item| Pad::decode(item.value.as_slice()).unwrap())
            .collect();
        assert_eq!(pads.len(), 1);
        assert_eq!(
            pads[0]
                .pad_stack
                .as_ref()
                .and_then(|s| s.zone_settings.as_ref())
                .map(|z| z.zone_connection),
            Some(ZoneConnectionStyle::ZcsFull as i32)
        );
    }

    /// `add_mounting_hole` builds its library footprint as `place_component`
    /// does, solder margins included. The file under the hole's name is each
    /// of #667's four margin footprints in turn (`solder_margins_kicad10.README.md`):
    /// what is checked is the margins, not a hole's pads.
    #[tokio::test]
    async fn add_mounting_hole_carries_library_solder_margins() {
        use crate::tools::library_footprint::test_margins::{
            expected_margins, placed_margins, SOLDER_MARGIN_FOOTPRINTS,
        };
        use board_mock::{spawn_kicad_holding_items, ItemStore};
        use copperpour_ipc::builders::{any_is, pack_any};
        use copperpour_ipc::gen::kiapi;
        use kiapi::board::types::FootprintInstance;
        use prost::Message;
        use std::sync::{Arc, Mutex};

        for (name, source, own, pad_9) in SOLDER_MARGIN_FOOTPRINTS {
            let dir = tempfile::tempdir().unwrap();
            let pretty = dir.path().join("MountingHole.pretty");
            std::fs::create_dir_all(&pretty).unwrap();
            std::fs::write(pretty.join("MountingHole_2.2mm_M2.kicad_mod"), source).unwrap();
            std::fs::write(
                dir.path().join("fp-lib-table"),
                "(fp_lib_table\n  (version 7)\n  (lib (name \"MountingHole\")(type \"KiCad\")(uri \"${KIPRJMOD}/MountingHole.pretty\")(options \"\")(descr \"\")))\n",
            )
            .unwrap();
            let board = dir.path().join("board.kicad_pcb");
            std::fs::write(
                &board,
                "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n",
            )
            .unwrap();

            let store = Arc::new(Mutex::new(ItemStore::default()));
            // Pad 9's heatsink property makes placement ask KiCad's version.
            let server = spawn_kicad_holding_items(
                &board,
                vec![],
                store.clone(),
                |_| {},
                |command, _| {
                    any_is(command, "kiapi.common.commands.GetVersion").then(|| {
                        pack_any(
                            &kiapi::common::commands::GetVersionResponse {
                                version: Some(kiapi::common::types::KiCadVersion {
                                    major: 10,
                                    minor: 0,
                                    patch: 8,
                                    full_version: "10.0.8".to_string(),
                                }),
                            },
                            "kiapi.common.commands.GetVersionResponse",
                        )
                    })
                },
            );
            let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
                ipc_address: server.address().to_string(),
                eager_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "add_mounting_hole",
                        "arguments": {
                            "board": board.display().to_string(),
                            "x": 10.0,
                            "y": 10.0,
                            "drill_diameter": 2.2,
                            "reference": "H1"
                        }
                    }
                }))
                .await
                .unwrap();
            let result = response.result.unwrap();
            assert!(
                !result["isError"].as_bool().unwrap_or(false),
                "{name}: {result}"
            );

            let footprint =
                FootprintInstance::decode(store.lock().unwrap().items[0].value.as_slice()).unwrap();
            assert_eq!(
                placed_margins(&footprint),
                expected_margins(own, pad_9),
                "{name}"
            );
        }
    }
}

#[cfg(test)]
mod structured_error_kind_tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;

    async fn served_handler(ipc_address: String) -> McpHandler {
        McpHandler::new(ServerConfig {
            ipc_address,
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap()
    }

    async fn call_served(
        handler: &McpHandler,
        name: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": arguments
                }
            }))
            .await
            .unwrap();
        let result = response.result.unwrap();
        assert!(
            result["isError"].as_bool().unwrap_or(false),
            "{name} unexpectedly succeeded: {result}"
        );
        let text = result["content"][0]["text"].as_str().unwrap();
        serde_json::from_str(text)
            .unwrap_or_else(|e| panic!("{name} did not return structured JSON ({e}): {text}"))
    }

    #[tokio::test]
    async fn served_pcb_board_refusals_return_structured_error_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let handler = served_handler(String::new()).await;

        // 1. add_layer: non-canonical layer name -> invalid_argument
        let valid_board = dir.path().join("valid.kicad_pcb");
        std::fs::write(
            &valid_board,
            "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n  (layers\n    (0 \"F.Cu\" signal)\n    (31 \"B.Cu\" signal)\n  )\n)\n",
        )
        .unwrap();
        let err = call_served(
            &handler,
            "add_layer",
            json!({ "board": valid_board, "layer_name": "NotAKiCadLayer" }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "invalid_argument");
        assert_eq!(err["error"]["field"], "layer_name");

        // 2. add_layer: missing (layers) section -> malformed_file
        let no_layers = dir.path().join("no_layers.kicad_pcb");
        std::fs::write(
            &no_layers,
            "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n",
        )
        .unwrap();
        let err = call_served(
            &handler,
            "add_layer",
            json!({ "board": no_layers, "layer_name": "In1.Cu" }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "malformed_file");
        assert!(err["message"]
            .as_str()
            .unwrap()
            .contains("No (layers) section found"));

        // 3. add_layer: a layer the table has, or a type KiCad does not give
        // the layer -> invalid_argument, nothing written
        let before = std::fs::read_to_string(&valid_board).unwrap();
        for (layer_name, layer_type, field) in [
            ("F.Cu", None, "layer_name"),
            ("User.1", Some("signal"), "layer_type"),
            ("Edge.Cuts", Some("front"), "layer_type"),
            ("In1.Cu", Some("user"), "layer_type"),
        ] {
            let mut arguments = json!({ "board": valid_board, "layer_name": layer_name });
            if let Some(layer_type) = layer_type {
                arguments["layer_type"] = json!(layer_type);
            }
            let err = call_served(&handler, "add_layer", arguments.clone()).await;
            assert_eq!(err["error"]["kind"], "invalid_argument", "{arguments}");
            assert_eq!(err["error"]["field"], field, "{arguments}");
            assert_eq!(std::fs::read_to_string(&valid_board).unwrap(), before);
        }

        // 4. add_layer: unbalanced (layers) block -> malformed_file
        let unbalanced_layers = dir.path().join("unbalanced_layers.kicad_pcb");
        std::fs::write(
            &unbalanced_layers,
            "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n  (layers\n    (0 \"F.Cu\" signal)\n",
        )
        .unwrap();
        let err = call_served(
            &handler,
            "add_layer",
            json!({ "board": unbalanced_layers, "layer_name": "In1.Cu" }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "malformed_file");
        assert!(err["message"]
            .as_str()
            .unwrap()
            .contains("Unbalanced (layers) block"));

        // 5. set_board_size: non-segment Edge.Cuts -> plan_blocked
        let arc_outline = dir.path().join("arc_outline.kicad_pcb");
        std::fs::write(
            &arc_outline,
            "(kicad_pcb (version 20241229) (generator \"pcbnew\")\n  (gr_rect (start 0 0) (end 10 10) (layer \"Edge.Cuts\"))\n)\n",
        )
        .unwrap();
        let err = call_served(
            &handler,
            "set_board_size",
            json!({ "board": arc_outline, "width": 50.0, "height": 40.0 }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "plan_blocked");
        assert_eq!(err["error"]["operation"], "set_board_size");

        // 6. get_board_extents: missing file -> file_not_found; malformed file -> malformed_file
        let missing = dir.path().join("does_not_exist.kicad_pcb");
        let err = call_served(
            &handler,
            "get_board_extents",
            json!({ "board": missing, "board_source": "saved" }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "file_not_found");

        let malformed = dir.path().join("malformed.kicad_pcb");
        std::fs::write(&malformed, "(kicad_pcb (unclosed").unwrap();
        let err = call_served(
            &handler,
            "get_board_extents",
            json!({ "board": malformed, "board_source": "saved" }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "malformed_file");

        // 7. get_layer_list: missing file -> file_not_found; missing (layers) -> malformed_file
        let err = call_served(
            &handler,
            "get_layer_list",
            json!({ "board": missing, "board_source": "saved" }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "file_not_found");

        let err = call_served(
            &handler,
            "get_layer_list",
            json!({ "board": no_layers, "board_source": "saved" }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "malformed_file");

        // 8. add_zone: invalid pad_connection, < 3 points, undeclared legacy net -> invalid_argument
        let err = call_served(
            &handler,
            "add_zone",
            json!({
                "board": valid_board,
                "net_name": "GND",
                "layer": "F.Cu",
                "pad_connection": "bogus",
                "points": [{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}]
            }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "invalid_argument");
        assert_eq!(err["error"]["field"], "pad_connection");

        let err = call_served(
            &handler,
            "add_zone",
            json!({
                "board": valid_board,
                "net_name": "GND",
                "layer": "F.Cu",
                "points": [{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}]
            }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "invalid_argument");
        assert_eq!(err["error"]["field"], "points");

        let legacy_board = dir.path().join("legacy.kicad_pcb");
        std::fs::write(
            &legacy_board,
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n  (net 0 \"\")\n  (net 1 \"VCC\")\n)\n",
        )
        .unwrap();
        let err = call_served(
            &handler,
            "add_zone",
            json!({
                "board": legacy_board,
                "net_name": "GND",
                "layer": "F.Cu",
                "points": [{"x": 0.0, "y": 0.0}, {"x": 10.0, "y": 0.0}, {"x": 10.0, "y": 10.0}]
            }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "invalid_argument");
        assert_eq!(err["error"]["field"], "net_name");

        // 9. import_svg_logo: SVG with no fillable <path> elements -> invalid_argument
        let empty_svg = dir.path().join("empty.svg");
        std::fs::write(
            &empty_svg,
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"></svg>",
        )
        .unwrap();
        let err = call_served(
            &handler,
            "import_svg_logo",
            json!({ "board": valid_board, "svg": empty_svg, "width_mm": 10.0 }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "invalid_argument");
        assert_eq!(err["error"]["field"], "svg");

        // 10. add_mounting_hole: malformed library footprint -> malformed_file (resolved .kicad_mod path);
        //     missing board -> file_not_found; malformed board -> malformed_file; concurrent edit -> conflict
        let hole_dir = dir.path().join("hole_lib");
        let pretty = hole_dir.join("MountingHole.pretty");
        std::fs::create_dir_all(&pretty).unwrap();
        let bad_mod = pretty.join("MountingHole_2.2mm_M2.kicad_mod");
        std::fs::write(&bad_mod, "(footprint (broken").unwrap();
        std::fs::write(
            hole_dir.join("fp-lib-table"),
            "(fp_lib_table\n  (version 7)\n  (lib (name \"MountingHole\")(type \"KiCad\")(uri \"${KIPRJMOD}/MountingHole.pretty\")(options \"\")(descr \"\")))\n",
        )
        .unwrap();
        let hole_board = hole_dir.join("board.kicad_pcb");
        std::fs::write(&hole_board, "(kicad_pcb (version 20241229))\n").unwrap();
        let err = call_served(
            &handler,
            "add_mounting_hole",
            json!({
                "board": hole_board,
                "x": 10.0,
                "y": 10.0,
                "drill_diameter": 2.2,
                "reference": "H1"
            }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "malformed_file");
        assert!(
            err["error"]["path"]
                .as_str()
                .unwrap_or("")
                .ends_with("MountingHole_2.2mm_M2.kicad_mod"),
            "{err}"
        );

        let err = call_served(
            &handler,
            "add_mounting_hole",
            json!({
                "board": missing,
                "x": 10.0,
                "y": 10.0,
                "drill_diameter": 2.2,
                "reference": "H1"
            }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "file_not_found");

        let err = call_served(
            &handler,
            "add_mounting_hole",
            json!({
                "board": malformed,
                "x": 10.0,
                "y": 10.0,
                "drill_diameter": 2.2,
                "reference": "H1"
            }),
        )
        .await;
        assert_eq!(err["error"]["kind"], "malformed_file");

        let conflict_board = dir.path().join("conflict_hole.kicad_pcb");
        let original = "(kicad_pcb (version 20241229) (generator \"pcbnew\"))\n";
        let concurrent = "(kicad_pcb (version 20241229) (generator \"pcbnew\") (net 0 \"\"))\n";
        std::fs::write(&conflict_board, original).unwrap();
        crate::tools::write_hook::set(concurrent.to_string());
        let err = call_served(
            &handler,
            "add_mounting_hole",
            json!({
                "board": conflict_board,
                "x": 10.0,
                "y": 10.0,
                "drill_diameter": 2.2,
                "reference": "H1"
            }),
        )
        .await;
        assert!(!crate::tools::write_hook::armed());
        assert_eq!(err["error"]["kind"], "conflict");
        assert_eq!(
            err["error"]["paths"],
            json!([conflict_board.display().to_string()])
        );
        assert_eq!(
            std::fs::read_to_string(&conflict_board).unwrap(),
            concurrent
        );

        // 11. list_zones (pcb_board_zones): missing board -> file_not_found
        let err = call_served(&handler, "list_zones", json!({ "board": missing })).await;
        assert_eq!(err["error"]["kind"], "file_not_found");
    }

    #[tokio::test]
    async fn direct_write_gates_and_readback_return_structured_kinds() {
        use crate::test_support::MockIpcServer;
        use board_mock::{ctx_talking_to, spawn_kicad_holding_board};
        use copperpour_ipc::gen::kiapi::common::{ApiResponse, ApiResponseStatus, ApiStatusCode};

        let dir = tempfile::tempdir().unwrap();
        let board = mounting_hole_tests::blank_board(dir.path());

        // 1. add_zone_impl with missing 'points' array -> invalid_argument
        let ctx = ctx_talking_to(String::new());
        let missing_points = add_zone_impl(
            &json!({ "board": board, "net_name": "GND", "layer": "F.Cu" }),
            &ctx,
        )
        .await
        .unwrap();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&missing_points).as_deref(),
            Some("invalid_argument")
        );

        // 2. refuse_if_board_open_in_kicad when exact board is open -> conflict
        let open_server = spawn_kicad_holding_board(&board, |_| None);
        let open_ctx = ctx_talking_to(open_server.address().to_string());
        let refusal = refuse_if_board_open_in_kicad(&open_ctx, &board, "test edit")
            .await
            .unwrap()
            .expect("open board must refuse");
        assert_eq!(
            crate::mcp::error::extract_error_kind(&refusal).as_deref(),
            Some("conflict")
        );

        // 3. attempt_ipc_write_in: LiveBoard::Unserved (NoPcbEditor & OpenDocumentsUnimplemented) -> editor_unavailable + recovery
        for status_code in [ApiStatusCode::AsUnhandled, ApiStatusCode::AsUnimplemented] {
            let unserved_server =
                MockIpcServer::spawn("unserved-write-kind", move |_| ApiResponse {
                    status: Some(ApiResponseStatus {
                        status: status_code as i32,
                        error_message: format!("status {status_code:?}"),
                    }),
                    header: None,
                    message: None,
                });
            let unserved_ctx = ctx_talking_to(unserved_server.address().to_string());
            let BoardWrite::Refused(res) =
                attempt_ipc_write(&unserved_ctx, &board, "zone", |_| Ok(()))
                    .await
                    .unwrap()
            else {
                panic!("expected refused for {status_code:?}");
            };
            let parsed: serde_json::Value =
                serde_json::from_str(&mounting_hole_tests::result_text(&res)).unwrap();
            assert_eq!(parsed["error"]["kind"], "editor_unavailable");
            assert!(parsed["recovery"].is_object());
        }

        // 4. attempt_ipc_write_in: LiveBoard::Rejected -> handler_error + recovery
        let reject_server = spawn_kicad_holding_board(&board, |_| None);
        let reject_ctx = ctx_talking_to(reject_server.address().to_string());
        let BoardWrite::Refused(res) =
            attempt_ipc_write::<(), _>(&reject_ctx, &board, "zone", |_| {
                Err(anyhow::anyhow!("synthetic rejection"))
            })
            .await
            .unwrap()
        else {
            panic!("expected refused for rejected write");
        };
        let parsed: serde_json::Value =
            serde_json::from_str(&mounting_hole_tests::result_text(&res)).unwrap();
        assert_eq!(parsed["error"]["kind"], "handler_error");
        assert!(parsed["recovery"].is_object());

        // 5. preflight_refusal_result with None kind -> plan_blocked (with recovery when kicad_status present)
        let mut refusal = copperpour_ipc::PreflightRefusal::new(
            copperpour_ipc::PreflightCause::CheckIncomplete,
            "incomplete check",
        );
        refusal.kicad_status = Some("AS_BUSY".to_string());
        let res = preflight_refusal_result("zone", &refusal, None);
        let parsed: serde_json::Value =
            serde_json::from_str(&mounting_hole_tests::result_text(&res)).unwrap();
        assert_eq!(parsed["error"]["kind"], "plan_blocked");
        assert!(parsed["recovery"].is_object());

        // 6. verify_mounting_hole_readback: unreadable, absent, ambiguous -> mutation_outcome_uncertain
        let missing_path = dir.path().join("gone.kicad_pcb");
        let err = verify_mounting_hole_readback(&missing_path, "H1").unwrap_err();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&err).as_deref(),
            Some("mutation_outcome_uncertain")
        );

        let absent_err = verify_mounting_hole_readback(&board, "H99").unwrap_err();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&absent_err).as_deref(),
            Some("mutation_outcome_uncertain")
        );

        let dup_board = dir.path().join("dup.kicad_pcb");
        std::fs::write(
            &dup_board,
            "(kicad_pcb (version 20241229)\n  (footprint \"MountingHole:M2\" (property \"Reference\" \"H1\"))\n  (footprint \"MountingHole:M2\" (property \"Reference\" \"H1\"))\n)\n",
        )
        .unwrap();
        let dup_err = verify_mounting_hole_readback(&dup_board, "H1").unwrap_err();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&dup_err).as_deref(),
            Some("mutation_outcome_uncertain")
        );
    }
}

/// #1225: an `add_zone` KiCad cannot take now, or on a layer the open board
/// does not have, is refused by kind with no zone created; a zone KiCad made
/// but would not yet fill is reported as made; any other rejection stays
/// reported.
#[cfg(all(test, feature = "issue-reporting"))]
mod add_zone_live_refusal_tests {
    use super::board_mock::spawn_kicad_holding_board_with_reply_override;
    use super::mounting_hole_tests::blank_board;
    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;
    use copperpour_ipc::gen::kiapi;
    use copperpour_ipc::gen::kiapi::board::types::BoardLayer;
    use kiapi::common::ApiStatusCode;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// A KiCad holding `board` with F.Cu and B.Cu and net GND, answering
    /// `refused` (`CreateItems` or `RefillZones`) with `status` unless it is
    /// `AS_OK`, and counting the `CreateItems` it receives.
    fn kicad(
        board: &std::path::Path,
        refused: &'static str,
        status: ApiStatusCode,
        created: Arc<Mutex<usize>>,
    ) -> crate::test_support::MockIpcServer {
        spawn_kicad_holding_board_with_reply_override(
            board,
            Vec::new(),
            move |command| {
                if command.type_url.ends_with("CreateItems") {
                    *created.lock().unwrap() += 1;
                }
                (command.type_url.ends_with(refused) && status != ApiStatusCode::AsOk).then(|| {
                    kiapi::common::ApiResponse {
                        status: Some(kiapi::common::ApiResponseStatus {
                            status: status as i32,
                            error_message: format!("{status:?}"),
                        }),
                        header: None,
                        message: None,
                    }
                })
            },
            |command| {
                use prost::Message;
                if command.type_url.ends_with("GetBoardEnabledLayers") {
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::board::commands::BoardEnabledLayersResponse {
                            copper_layer_count: 2,
                            layers: vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32],
                        },
                        "kiapi.board.commands.BoardEnabledLayersResponse",
                    ))
                } else if command.type_url.ends_with("GetNets") {
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::board::commands::NetsResponse {
                            nets: vec![copperpour_ipc::builders::net("GND", 1)],
                        },
                        "kiapi.board.commands.NetsResponse",
                    ))
                } else if command.type_url.ends_with("CreateItems") {
                    let request =
                        kiapi::common::commands::CreateItems::decode(command.value.as_slice())
                            .unwrap();
                    Some(copperpour_ipc::builders::pack_any(
                        &kiapi::common::commands::CreateItemsResponse {
                            header: None,
                            status: kiapi::common::types::ItemRequestStatus::IrsOk as i32,
                            created_items: request
                                .items
                                .into_iter()
                                .map(|item| kiapi::common::commands::ItemCreationResult {
                                    status: Some(kiapi::common::commands::ItemStatus {
                                        code: kiapi::common::commands::ItemStatusCode::IscOk as i32,
                                        error_message: String::new(),
                                    }),
                                    // KiCad assigns the new zone its KIID.
                                    item: Some(copperpour_ipc::builders::pack_any(
                                        &kiapi::board::types::Zone {
                                            id: Some(kiapi::common::types::Kiid {
                                                value: "zone-1225".to_string(),
                                            }),
                                            ..kiapi::board::types::Zone::decode(
                                                item.value.as_slice(),
                                            )
                                            .unwrap()
                                        },
                                        "kiapi.board.types.Zone",
                                    )),
                                })
                                .collect(),
                        },
                        "kiapi.common.commands.CreateItemsResponse",
                    ))
                } else {
                    None
                }
            },
        )
    }

    #[tokio::test]
    async fn busy_kicad_and_absent_layer_are_refused_without_a_report() {
        for (case, layer, refused, status) in [
            ("busy", "F.Cu", "CreateItems", ApiStatusCode::AsBusy),
            // A KiCad that is still starting refuses the board lookup before
            // this, and stays a reported `handler_error` (#1282). This is one
            // that stops being ready between the lookup and the create.
            (
                "not ready mid-call",
                "F.Cu",
                "CreateItems",
                ApiStatusCode::AsNotReady,
            ),
            (
                "layers not ready",
                "F.Cu",
                "GetBoardEnabledLayers",
                ApiStatusCode::AsNotReady,
            ),
            ("absent layer", "In1.Cu", "CreateItems", ApiStatusCode::AsOk),
            (
                "rejected",
                "F.Cu",
                "CreateItems",
                ApiStatusCode::AsBadRequest,
            ),
            ("refill busy", "F.Cu", "RefillZones", ApiStatusCode::AsBusy),
            (
                "refill rejected",
                "F.Cu",
                "RefillZones",
                ApiStatusCode::AsBadRequest,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let board = blank_board(dir.path());
            let before = std::fs::read(&board).unwrap();
            let created = Arc::new(Mutex::new(0));
            let server = kicad(&board, refused, status, created.clone());
            let handler = McpHandler::new(ServerConfig {
                ipc_address: server.address().to_string(),
                auto_load_toolsets: true,
                ..Default::default()
            })
            .await
            .unwrap();
            let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 1225, "method": "tools/call",
                    "params": {"name": "add_zone", "arguments": {
                        "board": board, "net_name": "GND", "layer": layer,
                        "points": [{"x": 0, "y": 0}, {"x": 10, "y": 0}, {"x": 10, "y": 10}]
                    }}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            assert_eq!(
                response["isError"],
                case != "refill busy",
                "{case}: {response}"
            );
            let body: serde_json::Value =
                serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
            match case {
                // The zone exists, unfilled: reported as made, not refused.
                "refill busy" => {
                    assert_eq!(body["zones_refilled"], false, "{body}");
                    assert_eq!(body["zone_id"], "zone-1225", "{body}");
                    assert!(
                        body["warning"]
                            .as_str()
                            .unwrap()
                            .starts_with("The zone was created but not filled"),
                        "{body}"
                    );
                    assert_eq!(*created.lock().unwrap(), 1, "{case}");
                }
                "busy" | "not ready mid-call" => {
                    let (premise, status) = if case == "busy" {
                        ("KiCad is busy", "AS_BUSY")
                    } else {
                        ("KiCad is not ready", "AS_NOT_READY")
                    };
                    assert_eq!(body["error"]["kind"], "plan_blocked", "{case}: {body}");
                    assert_eq!(body["error"]["operation"], "zone", "{case}: {body}");
                    let reason = body["error"]["reasons"][0].as_str().unwrap();
                    assert!(reason.starts_with(premise), "{case}: {body}");
                    assert_eq!(body["recovery"]["evidence"]["status"], status, "{case}");
                    assert_eq!(*created.lock().unwrap(), 1, "{case}");
                }
                // Refused before the zone is sent, with the create step's answer.
                "layers not ready" => {
                    assert_eq!(body["error"]["kind"], "plan_blocked", "{case}: {body}");
                    let reason = body["error"]["reasons"][0].as_str().unwrap();
                    assert!(reason.starts_with("KiCad is not ready"), "{case}: {body}");
                    assert_eq!(
                        body["recovery"]["evidence"]["status"], "AS_NOT_READY",
                        "{case}"
                    );
                    assert_eq!(*created.lock().unwrap(), 0, "{case}");
                }
                "absent layer" => {
                    assert_eq!(body["error"]["kind"], "invalid_argument", "{case}: {body}");
                    assert_eq!(body["error"]["field"], "layer", "{case}: {body}");
                    assert_eq!(
                        body["error"]["reason"],
                        "layer 'In1.Cu' is not enabled on the board; enabled: F.Cu, B.Cu"
                    );
                    assert_eq!(*created.lock().unwrap(), 0, "{case}");
                }
                // A refill refused for any other reason is not a busy editor:
                // the failure stays a reported error, beside the zone made.
                "refill rejected" => {
                    assert_eq!(body["error"]["kind"], "handler_error", "{case}: {body}");
                    assert_eq!(reporter.list_pending().len(), 1, "{case}");
                    assert_eq!(*created.lock().unwrap(), 1, "{case}");
                }
                _ => {
                    assert_eq!(body["error"]["kind"], "handler_error", "{case}: {body}");
                    assert_eq!(reporter.list_pending().len(), 1, "{case}");
                }
            }
            if !case.ends_with("rejected") {
                assert!(reporter.list_pending().is_empty(), "{case}");
            }
            assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0, "{case}");
            assert_eq!(std::fs::read(&board).unwrap(), before, "{case}");
        }
    }

    /// A KiCad that is still starting answers every request `AS_NOT_READY`,
    /// the board lookup first, so `add_zone` never reaches `CreateItems`:
    /// unchanged, a reported `handler_error`, as the migration note says
    /// (typing it is #1282).
    #[tokio::test]
    async fn starting_kicad_stays_a_reported_handler_error() {
        let dir = tempfile::tempdir().unwrap();
        let board = blank_board(dir.path());
        let before = std::fs::read(&board).unwrap();
        let server = crate::test_support::MockIpcServer::not_ready("add-zone-starting");
        let handler = McpHandler::new(ServerConfig {
            ipc_address: server.address().to_string(),
            auto_load_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let (_store, reporter, sent) = crate::test_support::isolated_issue_reporter(&handler);

        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1225, "method": "tools/call",
                "params": {"name": "add_zone", "arguments": {
                    "board": board, "net_name": "GND", "layer": "F.Cu",
                    "points": [{"x": 0, "y": 0}, {"x": 10, "y": 0}, {"x": 10, "y": 10}]
                }}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(response["isError"], true, "{response}");
        let body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(reporter.list_pending().len(), 1);
        assert_eq!(sent.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&board).unwrap(), before);
    }
}
