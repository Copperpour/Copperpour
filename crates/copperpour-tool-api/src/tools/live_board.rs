//! What KiCad's answer proves about one requested board.
//!
//! Three gates act on that answer with different policies — a write may edit
//! the file only when nothing live can hold it ([`super::pcb_board`]), a
//! file-only edit refuses outright, and a read chooses which state to report
//! ([`super::board_source`]). The *policies* differ on purpose. The reading of
//! the evidence does not, and it used to be transcribed once per gate.
//!
//! This module owns that reading, and in particular the rule with the worst
//! failure mode in the codebase: a board this process watched KiCad hold is
//! treated as safely absent afterwards only with exact-board clean-close lock
//! evidence (#240, #671). A gate that maps [`LiveBoard`] cannot forget that
//! evidence requirement by omission.

use std::path::Path;

use super::{
    with_bound_board_ipc_classified, BoardBinding, BoardEditorAbsence, ContextFlavor, ToolContext,
};

/// The stable `reason` code for a board this process observed live and can no
/// longer reach. Read and write gates report the same fact, so they must not
/// spell it two ways: the code is machine-readable public API.
pub const PREVIOUSLY_OBSERVED_LIVE: &str = "board_previously_observed_live";

/// What KiCad's answer proves, with the [#240] veto already applied.
///
/// [#240]: https://github.com/mixelpixx/Konnect/pull/240
pub enum LiveBoard<T> {
    /// KiCad holds the requested board and `f` ran against it.
    Answered(T),
    /// An API error status or an unclassified error does not establish that
    /// the requested board can be used from disk.
    Rejected {
        message: String,
        status: Option<String>,
    },
    ItemRejected(copperpour_ipc::IpcFailure),
    /// KiCad named the board, and Copperpour refused the request itself on
    /// what it read, before KiCad kept any of it (#240). KiCad rejected
    /// nothing, so this is not [`Self::Rejected`].
    Preflight(copperpour_ipc::PreflightRefusal),
    Uncertain(String),
    Recovered(String),
    /// One of several KiCad endpoints answered the board query with a reply
    /// that is not a KiCad IPC response, so no board was identified and
    /// nothing was sent. Carries the diagnostic; every gate reports it.
    Malformed(String),
    /// KiCad answered without ever naming a board document, so nothing was
    /// identified. `absence` says which answer that was: no handler for board
    /// documents — the project manager running with no PCB editor open, the
    /// state a user is in between launching KiCad and opening a board — or a
    /// build that does not implement the command at all, which establishes
    /// nothing about its editors either way.
    ///
    /// Carries whether this process saw the board live earlier, because the
    /// gates disagree about what to do with that and each says so itself.
    Unserved {
        absence: BoardEditorAbsence,
        message: String,
        observed_live: bool,
    },
    /// KiCad answered, and proved it holds neither this board nor any. Carries
    /// the typed refusal and that answer in prose, which names the boards it
    /// does hold.
    NotOpen {
        error: copperpour_ipc::BoardTargetError,
        message: String,
    },
    /// KiCad's answer does not resolve one board: the wrong one, an ambiguous
    /// or unreadable open-document list, or a document bound earlier that is
    /// no longer uniquely open.
    Unresolved(copperpour_ipc::BoardTargetError),
    /// The request did not reach KiCad, and no unreleased live observation
    /// remains for this board. Carries the transport failure.
    NeverReached {
        reason: copperpour_ipc::UnreachableReason,
        message: String,
        candidates: Vec<String>,
    },
    /// This process watched KiCad hold this board, and can no longer reach it
    /// — unreachable transport, or an editor that closed the board. The saved
    /// file may be older than state that was lost, so it is not current.
    ///
    /// The observation may be from an earlier call or from this one: KiCad can
    /// identify the board and then stop answering before the command after it.
    LostAfterObservation {
        /// The situation in prose, for the refusal each gate words itself.
        situation: &'static str,
        /// The transport went away, rather than KiCad answering that it no
        /// longer holds the board. Write gates use this to prefer the lock
        /// diagnostic when transport loss and a remaining lock coincide.
        ipc_unreachable: bool,
    },
}

/// Run `f` against the exact requested board and classify what came back.
///
/// `f` receives the document KiCad resolved, so a caller cannot address the
/// wrong board by reaching for a document-less client method.
pub async fn observe<T, F>(
    ctx: &ToolContext<impl ContextFlavor>,
    board_path: &Path,
    f: F,
) -> anyhow::Result<LiveBoard<T>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
{
    let binding = match with_bound_board_ipc_classified(ctx, board_path, f).await {
        Err(error) if error.is::<copperpour_ipc::MalformedReply>() => {
            return Ok(LiveBoard::Malformed(error.to_string()))
        }
        binding => binding?,
    };
    let failure = match binding {
        Ok(BoardBinding::Bound(value)) => return Ok(LiveBoard::Answered(value)),
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(LiveBoard::Unserved {
                absence,
                message,
                observed_live: ctx.board_session.was_observed_live(board_path),
            })
        }
        Err(failure) => failure,
    };

    // Asked *after* the call, never before. `with_bound_board_ipc_classified`
    // records the observation the moment KiCad identifies the board, and every
    // command after that opens its own socket — so an editor that goes away
    // mid-call leaves a transport failure that only this read can recognise as
    // a loss. Sampling beforehand called it a cold start, and let the saved
    // file answer for a board KiCad had just proven it was holding.

    Ok(match failure {
        copperpour_ipc::IpcFailure::Rejected { message, status } => {
            LiveBoard::Rejected { message, status }
        }
        failure @ copperpour_ipc::IpcFailure::ItemRejected { .. } => {
            LiveBoard::ItemRejected(failure)
        }
        copperpour_ipc::IpcFailure::Preflight(refusal) => LiveBoard::Preflight(refusal),
        copperpour_ipc::IpcFailure::Uncertain(message) => LiveBoard::Uncertain(message),
        copperpour_ipc::IpcFailure::Recovered(message) => LiveBoard::Recovered(message),
        copperpour_ipc::IpcFailure::Target { error, message } if error.proves_not_open() => {
            if !ctx.board_session.authorize_file_fallback(board_path) {
                LiveBoard::LostAfterObservation {
                    situation:
                        "Copperpour previously reached KiCad with this board open, and KiCad \
                                no longer has it open.",
                    ipc_unreachable: false,
                }
            } else {
                LiveBoard::NotOpen { error, message }
            }
        }
        copperpour_ipc::IpcFailure::Target { error, .. } => LiveBoard::Unresolved(error),
        copperpour_ipc::IpcFailure::Unreachable {
            reason,
            message,
            candidates,
        } => {
            if !ctx.board_session.authorize_file_fallback(board_path) {
                LiveBoard::LostAfterObservation {
                    situation:
                        "Copperpour previously reached KiCad with this board open, but IPC is \
                                now unreachable.",
                    ipc_unreachable: true,
                }
            } else {
                LiveBoard::NeverReached {
                    reason,
                    message,
                    candidates,
                }
            }
        }
    })
}

/// Whether KiCad's own sibling lock file sits beside the board.
///
/// Its contents prove neither ownership nor freshness, so an inspection that
/// fails is not an absence: the three answers stay distinct and each gate
/// decides what to do with them. Collapsing `Unreadable` into `Absent` is the
/// mistake this type exists to make hard.
pub enum EditorLock {
    Absent,
    Present(std::path::PathBuf),
    Unreadable(std::path::PathBuf, std::io::Error),
}

pub fn editor_lock(board_path: &Path) -> EditorLock {
    editor_lock_with(board_path, |path| {
        std::fs::symlink_metadata(path).map(|_| ())
    })
}

pub fn editor_lock_with(
    board_path: &Path,
    inspect: impl FnOnce(&Path) -> std::io::Result<()>,
) -> EditorLock {
    lock_with(
        copperpour_sexp::writer::kicad_editor_lock_path(board_path),
        inspect,
    )
}

/// Whether KiCad's project lock sits beside a project file (#804), with the
/// same three answers as [`editor_lock`].
pub fn project_lock(project_path: &Path) -> EditorLock {
    project_lock_with(project_path, |path| {
        std::fs::symlink_metadata(path).map(|_| ())
    })
}

pub fn project_lock_with(
    project_path: &Path,
    inspect: impl FnOnce(&Path) -> std::io::Result<()>,
) -> EditorLock {
    lock_with(
        copperpour_sexp::writer::kicad_project_lock_path(project_path),
        inspect,
    )
}

fn lock_with(
    lock_path: Option<std::path::PathBuf>,
    inspect: impl FnOnce(&Path) -> std::io::Result<()>,
) -> EditorLock {
    let Some(lock_path) = lock_path else {
        return EditorLock::Absent;
    };
    match inspect(&lock_path) {
        Ok(()) => EditorLock::Present(lock_path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => EditorLock::Absent,
        Err(error) => EditorLock::Unreadable(lock_path, error),
    }
}

/// The refusal both write gates share. `reason` is stable machine-readable
/// evidence; `situation` explains that evidence and the recovery boundary to
/// a person.
pub fn unsafe_file_fallback(
    board_path: &std::path::Path,
    reason: &str,
    situation: &str,
) -> crate::mcp::protocol::CallToolResult {
    crate::mcp::protocol::CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::UnsafeFileFallback {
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

/// A KiCad sibling lock is persistent evidence that the saved board may not be
/// authoritative even when this server has never reached the editor. Lock
/// contents do not prove process ownership or freshness, so both an observed
/// lock and an inspection failure veto the unreachable-IPC file fallback.
pub fn board_lock_refusal(
    board_path: &std::path::Path,
) -> Option<crate::mcp::protocol::CallToolResult> {
    board_lock_refusal_from(board_path, editor_lock(board_path))
}

pub fn board_lock_refusal_from(
    board_path: &std::path::Path,
    observed: EditorLock,
) -> Option<crate::mcp::protocol::CallToolResult> {
    match observed {
        EditorLock::Absent => None,
        EditorLock::Present(lock_path) => Some(unsafe_file_fallback(
            board_path,
            "kicad_lock_present",
            &format!(
                "KiCad sibling lock '{}' is present; its contents cannot prove whether an editor \
                 still owns newer in-memory state.",
                copperpour_sexp::paths::display_path(&lock_path)
            ),
        )),
        EditorLock::Unreadable(lock_path, error) => Some(unsafe_file_fallback(
            board_path,
            "kicad_lock_unreadable",
            &format!(
                "KiCad sibling lock '{}' could not be inspected ({error}); its absence cannot be \
                 established.",
                copperpour_sexp::paths::display_path(&lock_path)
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
/// `refuse_if_board_open_in_kicad` cannot see Eeschema, which holds no
/// board. The lock does not say which program holds it, so every lock
/// refuses: telling the project manager's lock from an editor's would take
/// process inspection. A lock that cannot be inspected refuses too.
pub fn refuse_if_project_locked_by_kicad(
    project_path: &std::path::Path,
    what: &str,
) -> Option<crate::mcp::protocol::CallToolResult> {
    project_lock_refusal_from(project_path, what, project_lock(project_path))
}

pub fn project_lock_refusal_from(
    project_path: &std::path::Path,
    what: &str,
    observed: EditorLock,
) -> Option<crate::mcp::protocol::CallToolResult> {
    let (reason, situation) = match observed {
        EditorLock::Absent => return None,
        EditorLock::Present(lock_path) => (
            "kicad_project_lock_present",
            format!(
                "KiCad's project lock '{}' is present, so a KiCad program holds this project.",
                copperpour_sexp::paths::display_path(&lock_path)
            ),
        ),
        EditorLock::Unreadable(lock_path, error) => (
            "kicad_project_lock_unreadable",
            format!(
                "KiCad's project lock '{}' could not be inspected ({error}), so a KiCad program \
                 holding this project cannot be ruled out.",
                copperpour_sexp::paths::display_path(&lock_path)
            ),
        ),
    };
    Some(crate::mcp::protocol::CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::UnsafeFileFallback {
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

/// Replace a board's project file with `project` only while it still holds
/// `read`, the text it was parsed from (#153), so a project file that KiCad,
/// another call or another server rewrote in between is not put back.
///
/// KiCad's project lock is asked again here, at the write: a KiCad that
/// opened the project after the caller's check leaves the bytes unchanged,
/// and would revert the write on its next save (#804).
pub fn write_project_if_unchanged(
    project_path: &std::path::Path,
    operation: &str,
    read: &str,
    project: &serde_json::Value,
) -> anyhow::Result<Option<crate::mcp::protocol::CallToolResult>> {
    if let Some(refusal) = refuse_if_project_locked_by_kicad(project_path, "change") {
        return Ok(Some(refusal));
    }
    // KiCad's own writer emits 2-space-indented JSON with alphabetical keys;
    // serde_json's pretty printer matches both, so the diff stays minimal.
    let next = format!("{}\n", serde_json::to_string_pretty(project)?);
    crate::tools::replace_if_unchanged(project_path, "project file", operation, read, next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::board_mock::{ctx_talking_to, spawn_kicad_holding_board};

    /// KiCad proves it holds the board, and the editor is gone by the time the
    /// next command dials. Every `send_command` opens its own socket, and
    /// `get_layer_list` issues one per enabled layer, so this window is wide.
    #[tokio::test]
    async fn a_transport_that_dies_after_identification_is_a_loss_not_a_cold_start() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path());
        let server = spawn_kicad_holding_board(&board, |_| None);
        let ctx = ctx_talking_to(server.address().to_string());

        let observed: LiveBoard<()> = observe(&ctx, &board, |_, _| {
            Err(anyhow::Error::new(copperpour_ipc::TransportUnreachable)
                .context("KiCad went away mid-call"))
        })
        .await
        .unwrap();

        assert!(
            matches!(observed, LiveBoard::LostAfterObservation { .. }),
            "KiCad identified this board on this very call; losing the transport \
             afterwards is exactly the #240 situation, not a board never seen live"
        );
    }

    /// The other side of it: a transport that never reached KiCad at all says
    /// so, and is what lets an offline caller read the saved file.
    #[tokio::test]
    async fn a_transport_that_never_reached_kicad_reports_a_cold_start() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path());
        let ctx = ctx_talking_to(String::new());

        let observed = observe(&ctx, &board, |_, _| Ok(())).await.unwrap();

        assert!(matches!(observed, LiveBoard::NeverReached { .. }));
    }

    fn board(dir: &Path) -> std::path::PathBuf {
        let board = dir.join("board.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        board
    }

    #[test]
    fn an_unreadable_lock_is_not_an_absent_one() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path());

        let observed = editor_lock_with(&board, |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "denied",
            ))
        });

        assert!(
            matches!(observed, EditorLock::Unreadable(..)),
            "a failed inspection must not read as proof the lock is gone"
        );
    }

    #[test]
    fn a_missing_lock_is_absent_and_a_present_one_carries_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let board = board(dir.path());

        assert!(matches!(
            editor_lock_with(&board, |_| Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "gone"
            ))),
            EditorLock::Absent
        ));
        let EditorLock::Present(path) = editor_lock_with(&board, |_| Ok(())) else {
            panic!("an inspectable lock is present")
        };
        assert_eq!(
            Some(path),
            copperpour_sexp::writer::kicad_editor_lock_path(&board)
        );
    }
}
