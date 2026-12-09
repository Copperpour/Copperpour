//! The board write gate: IPC-first writes, lock refusals, and the safe
//! closed-file fallback that other board tools share.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::live_board::{self, LiveBoard};
use crate::tools::ToolContext;
use copperpour_sexp::{
    paths::display_path,
    writer::{apply_edits, SexpEdit},
};
use serde_json::json;
use std::path::Path;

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
            crate::tools::ipc_recovery::for_board_editor_absence(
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
            let recovery = crate::tools::ipc_recovery::for_ipc_failure(
                &copperpour_ipc::IpcFailure::Rejected {
                    message: message.clone(),
                    status,
                },
            );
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
            crate::tools::ipc_recovery::for_board_editor_absence(absence, &message),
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
            crate::tools::ipc_recovery::for_preflight_refusal(refusal),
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
pub(in crate::tools) fn board_lock_refusal(board_path: &std::path::Path) -> Option<CallToolResult> {
    board_lock_refusal_from(board_path, live_board::editor_lock(board_path))
}

pub(super) fn board_lock_refusal_from(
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

pub(super) fn project_lock_refusal_from(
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

/// Warning for a board operation that has no live IPC implementation. Its
/// preflight established only that no live KiCad is holding this board.
pub(crate) const FILE_ONLY_EDIT_WARNING: &str =
    "No live KiCad is holding this board, and it has not been observed live during the current \
     Copperpour server session, and no KiCad sibling lock was present, so Copperpour edited the saved \
     board file directly. If KiCad crashed or was force-quit before this server started without \
     leaving a lock, reconcile any unsaved work before relying on this change. Reload the file in \
     KiCad before editing it there.";
