//! Board commits: begin/end, push/drop, and late-reply recovery.

use super::*;
use kiapi::common::commands::CommitAction::{CmaCommit, CmaDrop};

/// A malformed transaction reply, distinct from an expected busy refusal.
#[derive(Debug, thiserror::Error)]
#[error("unexpected KiCad commit reply")]
pub struct UnexpectedCommitReply;

/// KiCad acknowledged dropping the commit after a failure, so nothing of the
/// batch was kept. Not attached to an [`ItemRejection`], which has its own
/// [`ItemRejectionDropped`]. Holds what failed.
#[derive(Debug, thiserror::Error)]
#[error("{0}; changes dropped")]
pub struct CommitDropped(pub(super) &'static str);

/// KiCad published the commit, but reading the result back failed.
#[derive(Debug, thiserror::Error)]
#[error("the published commit could not be read back")]
pub struct UnconfirmedCommit;

/// An earlier transaction prevented this batch from sending its edits.
#[derive(Debug, thiserror::Error)]
#[error("the new edit was not sent")]
pub struct CommitBlocked;

#[derive(Clone)]
pub(super) struct PendingCommit {
    pub(super) id: String,
    header: Option<kiapi::common::types::ItemHeader>,
    pub(super) busy_drop: bool,
}

impl PendingCommit {
    fn recovery_error(&self, command: &str, error: anyhow::Error) -> anyhow::Error {
        // A refusal or failed dial blocks this edit. A lost or malformed reply is itself reportable.
        let error =
            if ApiStatusError::from_error(&error).is_some() || is_transport_unreachable(&error) {
                error.context(CommitBlocked)
            } else {
                error
            };
        error.context(self.blocked(command))
    }

    pub(super) fn blocked(&self, command: &str) -> IpcOutcomeUnknown {
        let board = self
            .header
            .as_ref()
            .and_then(|header| header.document.as_ref())
            .and_then(board_document_path)
            .map_or_else(
                || "the live board".to_string(),
                |path| path.display().to_string(),
            );
        IpcOutcomeUnknown {
            command: command.into(),
            reason: format!(
                "previous KiCad commit {} is unresolved. Inspect {board} for staged or \
                 published changes. If the commit remains open, reconcile unsaved work and restart KiCad",
                self.id
            ),
        }
    }
}

#[derive(Debug)]
pub struct IpcBatchRecovered {
    pub commit_id: String,
}

impl std::fmt::Display for IpcBatchRecovered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "KiCad batch {} aborted after a late reply; rollback confirmed and exact live snapshot restored",
            self.commit_id
        )
    }
}

impl std::error::Error for IpcBatchRecovered {}

#[derive(Debug)]
pub(super) struct LateReply;

impl std::fmt::Display for LateReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KiCad answered after the operation timeout")
    }
}

impl std::error::Error for LateReply {}

pub(super) struct RecoveryWindow {
    document: kiapi::common::types::DocumentSpecifier,
    contents: String,
    pub(super) receive_timeout: std::time::Duration,
    pub(super) budget: std::time::Duration,
    pub(super) deadline: Option<std::time::Instant>,
}

impl std::fmt::Display for IpcFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}", self.message())
    }
}

impl KiCadIpcClient {
    pub(super) fn recovery_remaining(&self) -> Result<Option<std::time::Duration>> {
        let Some(window) = &self.recovery else {
            return Ok(None);
        };
        let window = window
            .lock()
            .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?;
        let Some(deadline) = window.deadline else {
            return Ok(None);
        };
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(anyhow::Error::new(IpcOutcomeUnknown {
                command: "batch recovery".into(),
                reason: "shared recovery deadline exhausted".into(),
            }));
        }
        Ok(Some(remaining))
    }

    /// Opt one exact-board batch into bounded late-reply recovery. Ordinary
    /// calls and other clients keep their existing timeout behavior.
    pub fn run_commit_recovering_in<T>(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_recovering_with_limits(
            document,
            description,
            operation,
            COMMAND_RECV_TIMEOUT,
            std::time::Duration::from_secs(30),
            false,
        )
    }

    /// Recover a late write using an exact snapshot, which must be one
    /// `kicad_pcb` S-expression, and require typed acknowledgement of the
    /// commit boundaries.
    pub fn run_commit_recovering_checked_in<T>(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_recovering_with_limits(
            document,
            description,
            operation,
            COMMAND_RECV_TIMEOUT,
            std::time::Duration::from_secs(30),
            true,
        )
    }

    fn run_commit_recovering_with_limits<T>(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
        receive_timeout: std::time::Duration,
        budget: std::time::Duration,
        checked: bool,
    ) -> Result<T> {
        let _commit_guard = self.acquire_commit_gate()?;
        let snapshot = || {
            anyhow::ensure!(
                self.get_board_document()? == document,
                "recovery target changed before batch"
            );
            self.recovery_snapshot_in(document.clone(), checked)
        };
        // A checked rollback is proven by byte equality with this snapshot,
        // so it must be a board: the post-drop read then is one too.
        let contents = if checked {
            snapshot()
                .and_then(|contents| {
                    let root = copperpour_sexp::parse_sexp(&contents)
                        .context("the reply does not parse")?;
                    // `parse_sexp` wraps several top-level forms, or a list
                    // and a tail it cannot parse, in one list whose first
                    // child is no atom; text that opens with an atom is
                    // refused by the leading `(`.
                    anyhow::ensure!(
                        contents.trim_start().starts_with('(')
                            && matches!(root.get(0), Some(copperpour_sexp::SexpNode::Atom(head)) if head == "kicad_pcb"),
                        "the reply is not a kicad_pcb document"
                    );
                    Ok(contents)
                })
                .map_err(|error| {
                    PreflightRefusal::check_failed(format!(
                        "Cannot read the pre-commit recovery snapshot: {}",
                        IpcOutcomeUnknown::format_read_error(&error)
                    ))
                })?
        } else {
            snapshot()?
        };
        let scoped = Self {
            socket_path: self.socket_path.clone(),
            ambiguous_candidates: self.ambiguous_candidates.clone(),
            kicad_token: self.kicad_token.clone(),
            client_name: self.client_name.clone(),
            bound_board: std::sync::Mutex::new(
                self.bound_board
                    .lock()
                    .map_err(|_| anyhow::anyhow!("bound board lock poisoned"))?
                    .clone(),
            ),
            recovery: Some(std::sync::Mutex::new(RecoveryWindow {
                document,
                contents,
                receive_timeout,
                budget,
                deadline: None,
            })),
            accepted_change: self.accepted_change.clone(),
            commit_open: std::sync::atomic::AtomicBool::new(false),
            staged_read: Default::default(),
            read_items: self.read_items.clone(),
            settings_reset: self.settings_reset.clone(),
            #[cfg(test)]
            test_timeouts: self.test_timeouts,
        };
        scoped.run_commit_with_reply_policy(description, operation, checked)
    }

    fn recover_late_batch(
        &self,
        guard: &gate::CommitGuard,
        commit_id: &str,
        checked: bool,
    ) -> Result<()> {
        let window = self.recovery.as_ref().context("no batch recovery window")?;
        let (document, contents) = {
            let window = window
                .lock()
                .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?;
            (window.document.clone(), window.contents.clone())
        };
        self.recovery_remaining()?;
        anyhow::ensure!(
            self.get_board_document()? == document,
            "recovery target changed before drop"
        );
        self.end_commit_checked(guard, commit_id, CmaDrop, "")?;
        anyhow::ensure!(
            self.get_board_document()? == document,
            "recovery target changed after drop"
        );
        let observed = self.recovery_snapshot_in(document, checked)?;
        self.recovery_remaining()?;
        anyhow::ensure!(observed == contents, "live snapshot differs after rollback");
        Ok(())
    }

    /// Read the exact bound board's serialized contents without saving.
    pub fn save_verified_board_snapshot_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
    ) -> Result<String> {
        self.recovery_snapshot_in(document, true)
    }

    fn recovery_snapshot_in(
        &self,
        document: kiapi::common::types::DocumentSpecifier,
        checked: bool,
    ) -> Result<String> {
        let reply = self.send_command(
            &kiapi::common::commands::SaveDocumentToString {
                document: Some(document.clone()),
            },
            "kiapi.common.commands.SaveDocumentToString",
        )?;
        let response: kiapi::common::commands::SavedDocumentResponse = if checked {
            unpack_typed(
                reply,
                "SaveDocumentToString",
                "kiapi.common.commands.SavedDocumentResponse",
            )?
        } else {
            unpack_required(reply, "SaveDocumentToString")?
        };
        anyhow::ensure!(
            response.document.as_ref() == Some(&document),
            "snapshot response names a different or missing document"
        );
        anyhow::ensure!(
            !response.contents.is_empty(),
            "KiCad returned an empty recovery snapshot"
        );
        Ok(response.contents)
    }
    /// Wait for the bound board to accept reads after an asynchronous operation.
    /// Only KiCad's explicit AS_BUSY response is retried; mutations are never replayed.
    ///
    /// The probe is a `GetItems`: in KiCad 10.0.8 `GetOpenDocuments` never
    /// answers AS_BUSY, only commands that run `checkForBusy()` do (`GetItems`,
    /// `SaveDocument`, `RefillZones`). A probe through the document lookup
    /// alone ended the wait while a zone refill was still running, and the
    /// `SaveDocument` after it failed with AS_BUSY. Dimensions are asked for
    /// because a board has few of them, so the probe stays cheap.
    ///
    /// The error keeps the last probe's cause. When KiCad was still busy at
    /// the end, it names `timeout` and not the time measured, so that equal
    /// failures read the same.
    pub fn wait_for_board_ready(&self, timeout: std::time::Duration) -> Result<()> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let probe = self.get_board_document().and_then(|document| {
                self.get_items_of_types_in(
                    document,
                    &[kiapi::common::types::KiCadObjectType::KotPcbDimension],
                )
            });
            match probe {
                Ok(_) => return Ok(()),
                Err(error) => {
                    let busy = ApiStatusError::from_error(&error).is_some_and(|status| {
                        status.code == kiapi::common::ApiStatusCode::AsBusy as i32
                    });
                    if !busy {
                        return Err(error.context("board readiness could not be established"));
                    }
                    if std::time::Instant::now() >= deadline {
                        // A zero timeout asks once and waits for nothing.
                        let limit = if timeout.is_zero() {
                            String::new()
                        } else {
                            format!(": KiCad was still busy when the {timeout:?} limit ran out")
                        };
                        return Err(error
                            .context(format!("board readiness could not be established{limit}")));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }

    /// Save the open board document, waiting up to
    /// [`SAVE_DOCUMENT_RECV_TIMEOUT`] for KiCad to finish writing it.
    pub fn save_board(&self) -> Result<()> {
        let doc = self.get_board_document()?;
        let cmd = kiapi::common::commands::SaveDocument {
            document: Some(doc),
        };
        // As a deadline, so NNG's request timer, which resends after 60 s by
        // default, cannot send the save a second time while KiCad writes.
        let save_timeout = self.save_document_recv_timeout();
        self.send_command_with_deadline(
            &cmd,
            "kiapi.common.commands.SaveDocument",
            save_timeout,
            Some(std::time::Instant::now() + save_timeout),
        )?;
        Ok(())
    }

    /// The document header for `BeginCommit`/`EndCommit`: the board this
    /// client has bound. KiCad 10.0.7 added the field, and KiCad 10.0.8
    /// refuses a commit without it while more than one editor is open, for
    /// example the schematic and the board in one project
    /// (`rejectIfMultipleEditors` in `common/api/api_handler_editor.cpp`).
    /// The binding is reused rather than looked up again, so a commit costs
    /// no extra round trip. A client that has bound no board sends none,
    /// which KiCad still accepts while only one editor is open.
    fn commit_header(&self) -> Option<kiapi::common::types::ItemHeader> {
        self.bound_board
            .lock()
            .ok()?
            .as_ref()
            .map(|bound| header_for(bound.document.clone()))
    }

    /// Begin a commit (undo group).
    ///
    /// Prefer [`Self::run_commit`] and its checked/recovering variants, which
    /// hold the per-endpoint commit gate across the whole commit window so
    /// concurrent tool calls cannot mix commits or collide on KiCad's
    /// single-open-commit-per-client-name limit.
    pub fn begin_commit(&self) -> Result<String> {
        self.begin_commit_with_reply_policy(false)
    }

    fn begin_commit_with_reply_policy(&self, checked: bool) -> Result<String> {
        let cmd = kiapi::common::commands::BeginCommit {
            header: self.commit_header(),
        };
        let response_any = self.send_command(&cmd, "kiapi.common.commands.BeginCommit")?;
        let decode_id = || -> Result<String> {
            let response: kiapi::common::commands::BeginCommitResponse = if checked {
                unpack_typed(
                    response_any,
                    "BeginCommit",
                    "kiapi.common.commands.BeginCommitResponse",
                )?
            } else {
                unpack_required(response_any, "BeginCommit")?
            };
            let id = response
                .id
                .context("KiCad returned BeginCommit without a commit identifier")?
                .value;
            anyhow::ensure!(!id.is_empty(), "KiCad returned an empty commit identifier");
            Ok(id)
        };
        let id = decode_id().map_err(|error| {
            anyhow::Error::new(UnexpectedCommitReply).context(IpcOutcomeUnknown {
                command: "BeginCommit".to_string(),
                reason: format!("{error:#}"),
            })
        })?;
        self.commit_open
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(id)
    }

    /// End a commit (push or drop).
    pub fn end_commit(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<()> {
        let reply = self.end_commit_reply(commit_id, action, message)?;
        let _: kiapi::common::commands::EndCommitResponse = unpack_required(reply, "EndCommit")?;
        Ok(())
    }

    fn end_commit_reply(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<Option<prost_types::Any>> {
        let cmd = kiapi::common::commands::EndCommit {
            id: Some(kiapi::common::types::Kiid {
                value: commit_id.to_string(),
            }),
            action: action as i32,
            message: message.to_string(),
            header: self.commit_header(),
        };
        let reply = self.send_command(&cmd, "kiapi.common.commands.EndCommit");
        self.commit_open
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if reply.is_ok() && action == kiapi::common::commands::CommitAction::CmaCommit {
            let _ = self.accepted_change.set("EndCommit".to_string());
        }
        reply
    }

    fn end_commit_checked(
        &self,
        guard: &gate::CommitGuard,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<()> {
        let reply = self
            .end_commit_reply(commit_id, action, message)
            .inspect_err(|error| {
                // A reply from a different KiCad instance retired the old commit.
                if action == CmaDrop
                    && ApiStatusError::from_error(error)
                        .is_some_and(|s| s.code == kiapi::common::ApiStatusCode::AsBusy as i32)
                    && let Some(mut pending) = guard.pending()
                {
                    pending.busy_drop = true;
                    guard.set_pending(Some(pending));
                }
            })?;
        let _: kiapi::common::commands::EndCommitResponse = unpack_typed(
            reply,
            "EndCommit",
            "kiapi.common.commands.EndCommitResponse",
        )
        .map_err(|error| {
            anyhow::Error::new(UnexpectedCommitReply).context(IpcOutcomeUnknown {
                command: "EndCommit".to_string(),
                reason: format!(
                    "commit {commit_id}: {} reply did not carry an EndCommitResponse: {error:#}",
                    if action == CmaDrop { "drop" } else { "publish" }
                ),
            })
        })?;
        guard.set_pending(None);
        Ok(())
    }

    /// Reject edits and "already applied" results based on a read taken while
    /// a commit was unresolved, even if another client has since resolved it.
    pub fn check_staged_read(&self, command: &str) -> Result<()> {
        if let Some(id) = self.staged_read.get() {
            return Err(
                anyhow::Error::new(CommitBlocked).context(IpcOutcomeUnknown {
                    command: command.into(),
                    reason: format!(
                        "the read may include staged changes from commit {id} whose outcome is \
                         unresolved. Once that commit is resolved (or after reconciling unsaved \
                         work and restarting KiCad), inspect the live board again and prepare a \
                         fresh edit"
                    ),
                }),
            );
        }
        Ok(())
    }

    fn acquire_commit_gate(&self) -> Result<gate::CommitGuard> {
        let guard = gate::EndpointGate::for_endpoint(&self.dial_url()).acquire_commit();
        if let Some(previous) = guard.pending() {
            // KiCad 10 ignores the ID on CMA_DROP. Never target a different editor.
            if previous.header != self.commit_header() {
                return Err(
                    anyhow::Error::new(CommitBlocked).context(previous.blocked("BeginCommit"))
                );
            }
            if previous.busy_drop {
                self.end_commit_checked(&guard, &previous.id, CmaDrop, "")
                    .map_err(|error| previous.recovery_error("EndCommit", error))?;
            }
        }
        self.check_staged_read("BeginCommit")?;
        Ok(guard)
    }

    /// Push (commit) changes.
    pub fn push_commit(&self, commit_id: &str, description: &str) -> Result<()> {
        self.end_commit(
            commit_id,
            kiapi::common::commands::CommitAction::CmaCommit,
            description,
        )
    }

    /// Drop (rollback) changes.
    pub fn drop_commit(&self, commit_id: &str) -> Result<()> {
        self.end_commit(
            commit_id,
            kiapi::common::commands::CommitAction::CmaDrop,
            "",
        )
    }

    /// Hold the endpoint for a read, a standalone write and its readback, so no
    /// other call in this process changes the board between them. For commands
    /// KiCad runs outside a commit; `command` names the write in a refusal.
    ///
    /// Requests made here pass the gate as its owner, which skips the
    /// unresolved-commit check, so it is made first.
    pub fn run_exclusive<T>(
        &self,
        command: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        let guard = gate::EndpointGate::for_endpoint(&self.dial_url()).acquire_commit();
        if let Some(pending) = guard.pending() {
            return Err(anyhow::Error::new(CommitBlocked).context(pending.blocked(command)));
        }
        self.check_staged_read(command)?;
        operation(self)
    }

    /// Run a multi-step mutation as one KiCad undo transaction.
    ///
    /// Confirmed failures trigger a best-effort drop. An unknown delivered
    /// request does not: a blind drop can race an unfinished mutation or a
    /// commit that was already published. The caller must reconcile live state.
    pub fn run_commit<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_with_reply_policy(description, operation, false)
    }

    /// As `run_commit`, also requiring a typed `BeginCommit` reply.
    pub fn run_commit_checked<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_with_reply_policy(description, operation, true)
    }

    /// Nothing of a failed commit stands unless its outcome is unknown, so
    /// what it reset is forgotten.
    fn run_commit_with_reply_policy<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
        checked: bool,
    ) -> Result<T> {
        let before = self.settings_reset().clone();
        let result = self.run_commit_to_its_end(description, operation, checked);
        if result
            .as_ref()
            .is_err_and(|error| !error.is::<IpcOutcomeUnknown>())
        {
            *self.settings_reset() = before;
        }
        result
    }

    fn run_commit_to_its_end<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
        checked: bool,
    ) -> Result<T> {
        let guard = self.acquire_commit_gate()?;
        // A fresh, accepted BeginCommit proves the previous commit is no
        // longer open. It says nothing about whether that commit published.
        let commit_id = self
            .begin_commit_with_reply_policy(checked || guard.pending().is_some())
            .map_err(|error| {
                // The reply header may already have identified a new instance.
                if let Some(previous) = guard.pending() {
                    return previous.recovery_error("BeginCommit", error);
                }
                if error.is::<IpcOutcomeUnknown>() {
                    guard.set_pending(Some(PendingCommit {
                        id: "(unknown ID)".into(),
                        header: self.commit_header(),
                        busy_drop: false,
                    }));
                }
                error
            })?;
        guard.set_pending(Some(PendingCommit {
            id: commit_id.clone(),
            header: self.commit_header(),
            busy_drop: false,
        }));
        let finish =
            |action, message: &str| self.end_commit_checked(&guard, &commit_id, action, message);
        let failed_drop = |error: anyhow::Error, step: &str, rollback: anyhow::Error| {
            let unexpected = rollback.is::<UnexpectedCommitReply>()
                && ApiStatusError::refused_before_any_change(&error).is_none()
                && !error.is::<ItemRejection>();
            let reason =
                format!("commit {commit_id}: {step} failed; rollback also failed ({rollback:#})");
            let error = if unexpected {
                error.context(UnexpectedCommitReply)
            } else {
                error
            };
            error.context(IpcOutcomeUnknown {
                command: "EndCommit".into(),
                reason,
            })
        };
        let operation_result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(self)));
        // An unknown batch may skip EndCommit. A later standalone write on
        // this client after recovery is no longer staged in our operation.
        self.commit_open
            .store(false, std::sync::atomic::Ordering::SeqCst);
        match operation_result {
            Err(panic) => {
                if let Err(rollback_error) = finish(CmaDrop, "") {
                    return Err(anyhow::Error::new(IpcOutcomeUnknown {
                        command: "EndCommit".to_string(),
                        reason: format!(
                            "commit {commit_id}: batch panicked and rollback failed ({rollback_error:#})"
                        ),
                    }));
                }
                std::panic::resume_unwind(panic)
            }
            Ok(Ok(value)) => {
                if let Err(commit_error) = finish(CmaCommit, description) {
                    let unknown_publish_status = ApiStatusError::from_error(&commit_error)
                        .is_some_and(|status| {
                            !is_explicit_refusal(&status.code_name) && !status.is_unready()
                        });
                    if commit_error.downcast_ref::<IpcOutcomeUnknown>().is_some()
                        || unknown_publish_status
                    {
                        let commit_error =
                            if commit_error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
                                commit_error
                            } else {
                                commit_error.context(IpcOutcomeUnknown {
                                    command: "EndCommit".into(),
                                    reason: format!(
                                        "commit {commit_id}: publish failed with uncertain KiCad \
                                     status; no blind rollback attempted"
                                    ),
                                })
                            };
                        return Err(commit_error).context(format!(
                            "publish outcome unknown for commit {commit_id}; no blind rollback attempted"
                        ));
                    }
                    if let Err(rollback_error) = finish(CmaDrop, "") {
                        return Err(failed_drop(commit_error, "publish", rollback_error));
                    }
                    return Err(commit_error)
                        .context(CommitDropped("failed to publish KiCad commit"));
                }
                Ok(value)
            }
            Ok(Err(operation_error)) => {
                if operation_error.downcast_ref::<LateReply>().is_some() {
                    return match self.recover_late_batch(&guard, &commit_id, checked) {
                        Ok(()) => Err(anyhow::Error::new(IpcBatchRecovered { commit_id })),
                        Err(recovery_error) => Err(operation_error.context(IpcOutcomeUnknown {
                            command: "batch recovery".into(),
                            reason: format!("commit {commit_id}: recovery could not be confirmed ({recovery_error:#})"),
                        })),
                    };
                }
                if operation_error
                    .downcast_ref::<IpcOutcomeUnknown>()
                    .is_some()
                {
                    return Err(operation_error).context(format!(
                        "batch outcome unknown for commit {commit_id}; no blind rollback attempted"
                    ));
                }
                if let Err(rollback_error) = finish(CmaDrop, "") {
                    return Err(failed_drop(operation_error, "operation", rollback_error));
                }
                if operation_error.is::<ItemRejection>() {
                    return Err(operation_error).context(ItemRejectionDropped { commit_id });
                }
                Err(operation_error).context(CommitDropped("KiCad batch failed"))
            }
        }
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use nng::options::Options;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Clone, Copy, Debug)]
    enum Scenario {
        Success,
        Late,
        Exhausted,
        DropFailed,
        DropWrongReplyType,
        Changed,
        TargetChanged,
        Malformed,
        PublishLate,
        CleanupSlow,
        WrongSnapshot,
        ObserveFailed,
        BeginLate,
    }

    // Every scenario gets a second or more of margin on every side, so a
    // stalled runner can't make a prompt reply late, a late one prompt, or a
    // late one miss the budget (Copperpour/Copperpour#166,
    // Copperpour/Copperpour#175).
    const RECEIVE_TIMEOUT: Duration = Duration::from_secs(1);
    const BUDGET: Duration = Duration::from_secs(2);
    /// A reply that lands after the receive timeout.
    const LATE: Duration = Duration::from_secs(2);
    /// A reply that misses every window; cut short once the client returns.
    const HUNG: Duration = Duration::from_secs(30);

    fn exercise(scenario: Scenario) -> (Result<()>, Vec<String>, Duration) {
        exercise_with_policy(scenario, false)
    }

    fn exercise_with_policy(
        scenario: Scenario,
        checked: bool,
    ) -> (Result<()>, Vec<String>, Duration) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let address = format!(
            "inproc://bounded-recovery-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        server.listen(&address).unwrap();
        let control = server.clone();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let observed = calls.clone();
        let project_directory = tempfile::tempdir().unwrap();
        let document = kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: "test".into(),
                path: project_directory.path().to_string_lossy().into_owned(),
            }),
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    "test.kicad_pcb".into(),
                ),
            ),
        };
        let target = document.clone();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let pause = |delay| {
                let _ = released.recv_timeout(delay);
            };
            let mut mutated = false;
            let mut dropped = false;
            while let Ok(request) = server.recv() {
                let request = kiapi::common::ApiRequest::decode(request.as_slice()).unwrap();
                let message = request.message.unwrap();
                let name = message.type_url.rsplit('.').next().unwrap().to_string();
                observed.lock().unwrap().push(name.clone());
                let mut response = kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: kiapi::common::ApiStatusCode::AsOk as i32,
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                match name.as_str() {
                    "GetOpenDocuments" => {
                        let mut doc = target.clone();
                        if mutated && matches!(scenario, Scenario::TargetChanged) {
                            doc.identifier = Some(
                                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                                    "other.kicad_pcb".into(),
                                ),
                            );
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::GetOpenDocumentsResponse {
                                documents: vec![doc],
                            },
                            "kiapi.common.commands.GetOpenDocumentsResponse",
                        ));
                    }
                    "SaveDocumentToString" => {
                        let command = kiapi::common::commands::SaveDocumentToString::decode(
                            message.value.as_slice(),
                        )
                        .unwrap();
                        assert_eq!(command.document, Some(target.clone()));
                        let fixture = include_str!(
                            "../../../copperpour-sexp/tests/fixtures/gr_poly_outline.kicad_pcb"
                        );
                        let contents =
                            if mutated && (!dropped || matches!(scenario, Scenario::Changed)) {
                                format!("{fixture}\n; changed")
                            } else {
                                fixture.into()
                            };
                        if mutated && matches!(scenario, Scenario::ObserveFailed) {
                            response.status = None;
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::SavedDocumentResponse {
                                document: if mutated && matches!(scenario, Scenario::WrongSnapshot)
                                {
                                    None
                                } else {
                                    Some(target.clone())
                                },
                                contents,
                            },
                            "kiapi.common.commands.SavedDocumentResponse",
                        ));
                    }
                    "BeginCommit" => {
                        if matches!(scenario, Scenario::BeginLate) {
                            pause(LATE);
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::BeginCommitResponse {
                                id: Some(kiapi::common::types::Kiid {
                                    value: "known-commit".into(),
                                }),
                            },
                            "kiapi.common.commands.BeginCommitResponse",
                        ))
                    }
                    "Ping" => {
                        mutated = true;
                        pause(match scenario {
                            Scenario::Success | Scenario::PublishLate => Duration::ZERO,
                            // Past the whole window, but awake again while a
                            // client that wrongly sent EndCommit still waits.
                            Scenario::Exhausted => RECEIVE_TIMEOUT + BUDGET + LATE,
                            _ => LATE,
                        });
                        if matches!(scenario, Scenario::Malformed) {
                            response.status = None;
                        }
                    }
                    "EndCommit" => {
                        let command =
                            kiapi::common::commands::EndCommit::decode(message.value.as_slice())
                                .unwrap();
                        assert_eq!(command.id.unwrap().value, "known-commit");
                        observed
                            .lock()
                            .unwrap()
                            .push(format!("action:{}", command.action));
                        if matches!(scenario, Scenario::PublishLate) {
                            pause(LATE);
                        }
                        if matches!(scenario, Scenario::CleanupSlow) {
                            pause(HUNG);
                        }
                        if matches!(scenario, Scenario::DropFailed) {
                            response.status.as_mut().unwrap().status =
                                kiapi::common::ApiStatusCode::AsBadRequest as i32;
                        } else if command.action
                            == kiapi::common::commands::CommitAction::CmaDrop as i32
                        {
                            dropped = true;
                        }
                        response.message = Some(pack_any(
                            &kiapi::common::commands::EndCommitResponse {},
                            if matches!(scenario, Scenario::DropWrongReplyType) {
                                "kiapi.common.commands.BeginCommitResponse"
                            } else {
                                "kiapi.common.commands.EndCommitResponse"
                            },
                        ));
                    }
                    other => panic!("unexpected {other}"),
                }
                if server.send(response.encode_to_vec().as_slice()).is_err() {
                    break;
                }
            }
        });
        let started = Instant::now();
        let result = KiCadIpcClient::new(address).run_commit_recovering_with_limits(
            document,
            "test",
            |client| {
                client.send_command(
                    &kiapi::common::commands::Ping {},
                    "kiapi.common.commands.Ping",
                )?;
                Ok(())
            },
            RECEIVE_TIMEOUT,
            BUDGET,
            checked,
        );
        let elapsed = started.elapsed();
        drop(release);
        control.close();
        worker.join().unwrap();
        let calls = calls.lock().unwrap().clone();
        (result, calls, elapsed)
    }

    #[test]
    fn bounded_recovery_success_and_late_abort() {
        let (result, calls, _) = exercise(Scenario::Success);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(calls.iter().filter(|s| s.starts_with("action:")).count(), 1);
        assert!(calls.contains(&format!(
            "action:{}",
            kiapi::common::commands::CommitAction::CmaCommit as i32
        )));
        let (result, calls, _) = exercise(Scenario::Late);
        let failure = IpcFailure::from_error(result.unwrap_err());
        assert!(
            matches!(failure, IpcFailure::Recovered(_)),
            "{failure:?}; {calls:?}"
        );
        assert_eq!(calls.iter().filter(|s| *s == "Ping").count(), 1);
        assert!(calls.contains(&format!(
            "action:{}",
            kiapi::common::commands::CommitAction::CmaDrop as i32
        )));
        assert!(!calls.contains(&format!(
            "action:{}",
            kiapi::common::commands::CommitAction::CmaCommit as i32
        )));
        assert_eq!(
            calls
                .iter()
                .filter(|s| *s == "SaveDocumentToString")
                .count(),
            2
        );
    }

    #[test]
    fn checked_recovery_needs_a_typed_drop_reply_and_an_exact_restored_snapshot() {
        for (scenario, recovered, snapshots) in [
            (Scenario::Late, true, 2),
            (Scenario::DropWrongReplyType, false, 1),
        ] {
            let (result, calls, _) = exercise_with_policy(scenario, true);
            let failure = IpcFailure::from_error(result.unwrap_err());
            if recovered {
                assert!(matches!(failure, IpcFailure::Recovered(_)), "{failure:?}");
            } else {
                assert!(matches!(failure, IpcFailure::Uncertain(_)), "{failure:?}");
            }
            assert_eq!(calls.iter().filter(|s| *s == "Ping").count(), 1);
            let actions = calls
                .iter()
                .filter(|s| s.starts_with("action:"))
                .collect::<Vec<_>>();
            assert_eq!(
                actions,
                [&format!(
                    "action:{}",
                    kiapi::common::commands::CommitAction::CmaDrop as i32
                )]
            );
            assert_eq!(
                calls
                    .iter()
                    .filter(|s| *s == "SaveDocumentToString")
                    .count(),
                snapshots
            );
        }
    }

    #[test]
    fn bounded_recovery_never_claims_unproven_rollback() {
        let scenarios = [
            Scenario::Exhausted,
            Scenario::DropFailed,
            Scenario::Changed,
            Scenario::TargetChanged,
            Scenario::Malformed,
            Scenario::PublishLate,
            Scenario::CleanupSlow,
            Scenario::WrongSnapshot,
            Scenario::ObserveFailed,
            Scenario::BeginLate,
        ];
        // Each scenario takes seconds, so they run side by side.
        let outcomes = std::thread::scope(|scope| {
            scenarios
                .map(|scenario| {
                    std::thread::Builder::new()
                        .name(format!("{scenario:?}"))
                        .spawn_scoped(scope, move || (scenario, exercise(scenario)))
                        .unwrap()
                })
                .map(|handle| handle.join().unwrap())
        });
        for (scenario, (result, calls, elapsed)) in outcomes {
            let failure = IpcFailure::from_error(result.unwrap_err());
            assert!(
                matches!(failure, IpcFailure::Uncertain(_)),
                "{scenario:?}: {failure:?}"
            );
            // A second of slack for a stalled runner; a client that waits past
            // the shared deadline, or for a HUNG reply, takes longer.
            assert!(
                elapsed < RECEIVE_TIMEOUT + BUDGET + Duration::from_secs(1),
                "{scenario:?}: shared budget exceeded: {elapsed:?}"
            );
            if matches!(scenario, Scenario::Exhausted | Scenario::CleanupSlow) {
                assert!(
                    elapsed >= BUDGET,
                    "{scenario:?}: gave up before the budget: {elapsed:?}"
                );
            }
            if matches!(
                scenario,
                Scenario::Exhausted
                    | Scenario::TargetChanged
                    | Scenario::Malformed
                    | Scenario::BeginLate
            ) {
                assert!(!calls.iter().any(|s| s == "EndCommit"));
            }
            if matches!(scenario, Scenario::PublishLate) {
                assert!(!calls.contains(&format!(
                    "action:{}",
                    kiapi::common::commands::CommitAction::CmaDrop as i32
                )));
            }
        }
    }

    /// The proxy forwards an actual mutation to KiCad, then withholds ONLY
    /// that reply. The rollback must restore actual serialized live state.
    #[test]
    #[ignore = "requires COPPERPOUR_LIVE_RECOVERY_BOARD (disposable open PCB) and enabled KiCad API"]
    fn bounded_recovery_live_delayed_create_restores_snapshot() {
        let board = PathBuf::from(
            // An empty value counts as unset, as in `copperpour_core::app_dirs::env_var`.
            std::env::var_os("COPPERPOUR_LIVE_RECOVERY_BOARD")
                .filter(|v| !v.is_empty())
                .expect("disposable board path required"),
        );
        let real_address = std::env::var("KICAD_API_SOCKET")
            .ok()
            .or_else(crate::socket::detect_ipc_address)
            .expect("KiCad IPC address required");
        let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let address = format!("inproc://live-recovery-{}", std::process::id());
        server.listen(&address).unwrap();
        let control = server.clone();
        let worker = std::thread::spawn(move || {
            while let Ok(request) = server.recv() {
                let envelope = kiapi::common::ApiRequest::decode(request.as_slice()).unwrap();
                let mutation = envelope
                    .message
                    .as_ref()
                    .is_some_and(|m| m.type_url.ends_with("CreateItems"));
                let upstream = nng::Socket::new(nng::Protocol::Req0).unwrap();
                upstream
                    .set_opt::<nng::options::RecvTimeout>(Some(Duration::from_secs(5)))
                    .unwrap();
                upstream
                    .set_opt::<nng::options::SendTimeout>(Some(Duration::from_secs(5)))
                    .unwrap();
                upstream.dial(&real_address).unwrap();
                upstream.send(request.as_slice()).unwrap();
                let response = upstream.recv().unwrap();
                if mutation {
                    std::thread::sleep(Duration::from_millis(700));
                }
                if server.send(response.as_slice()).is_err() {
                    break;
                }
            }
        });
        let client = KiCadIpcClient::new(address);
        let outcome = (|| -> Result<()> {
            let document = client.find_open_board(&board)?;
            let before = client.save_verified_board_snapshot_in(document.clone())?;
            let track = crate::builders::build_track("", 0, "F.Cu", 0.25, 5.0, 5.0, 6.0, 5.0);
            let result = client.run_commit_recovering_with_limits(
                document.clone(),
                "recovery regression",
                |client| {
                    client.create_items_in(
                        document.clone(),
                        vec![pack_any(&track, "kiapi.board.types.Track")],
                    )?;
                    Ok(())
                },
                Duration::from_millis(500),
                Duration::from_secs(5),
                true,
            );
            let error = match result {
                Err(error) => error,
                Ok(()) => anyhow::bail!("the proxy's late response did not abort the batch"),
            };
            anyhow::ensure!(
                error.downcast_ref::<IpcBatchRecovered>().is_some(),
                "{error:#}"
            );
            anyhow::ensure!(
                client.save_verified_board_snapshot_in(document)? == before,
                "live board was not restored"
            );
            Ok(())
        })();
        control.close();
        worker.join().unwrap();
        outcome.unwrap();
    }
}

#[cfg(test)]
mod concurrency_tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    #[derive(Clone, Copy)]
    enum Fault {
        Busy,
        LateBusy,
        Refused,
        InternalError,
        WrongType,
        MissingStatus,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct PublishedCommit {
        description: String,
        item_uuids: Vec<String>,
    }

    struct CommitMockState {
        faults: std::collections::VecDeque<(&'static str, Fault)>,
        instance: &'static str,
        next_commit: usize,
        /// Open commit per `client_name`: `(commit_id, staged_item_uuids)`.
        open_by_client: HashMap<String, (String, Vec<String>)>,
        published: Vec<PublishedCommit>,
        /// Event trace: `"begin:<id>"`, `"update:<uuid>"`, `"commit:<id>"`,
        /// `"drop:<id>"`, `"ping"`, `"get_version"`, `"snapshot"`.
        events: Vec<String>,
        /// Optional pause hook invoked when `Ping` arrives (releases via channel).
        ping_entered: Option<std::sync::mpsc::Sender<()>>,
        ping_release: Option<std::sync::mpsc::Receiver<()>>,
        /// Optional delay applied to `UpdateItems` so `run_commit_recovering_with_limits`
        /// triggers late-reply recovery.
        update_delay: Duration,
        /// Optional hook fired once `BeginCommit` completes.
        begin_entered: Option<std::sync::mpsc::Sender<()>>,
        /// Optional pause hook invoked when `SaveDocumentToString` arrives.
        snapshot_entered: Option<std::sync::mpsc::Sender<()>>,
        snapshot_release: Option<std::sync::mpsc::Receiver<()>>,
        /// Optional pause hook invoked when `GetBoardEnabledLayers` arrives.
        enabled_layers_entered: Option<std::sync::mpsc::Sender<()>>,
        enabled_layers_release: Option<std::sync::mpsc::Receiver<()>>,
    }

    struct CommitMock {
        address: String,
        state: Arc<Mutex<CommitMockState>>,
        control: nng::Socket,
        worker: Option<std::thread::JoinHandle<()>>,
    }

    impl CommitMock {
        fn start() -> Self {
            Self::start_with(|_| {})
        }

        fn start_tcp() -> Self {
            Self::start_on(None, |_| {})
        }

        fn start_with(configure: impl FnOnce(&mut CommitMockState)) -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let address = format!(
                "inproc://commit-concurrency-{}",
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            Self::start_on(Some(address), configure)
        }

        fn start_on(
            inproc_address: Option<String>,
            configure: impl FnOnce(&mut CommitMockState),
        ) -> Self {
            let server = nng::Socket::new(nng::Protocol::Rep0).unwrap();
            let address = match inproc_address {
                Some(addr) => {
                    server.listen(&addr).unwrap();
                    addr
                }
                None => {
                    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                    let port = probe.local_addr().unwrap().port();
                    drop(probe);
                    let addr = format!("tcp://127.0.0.1:{port}");
                    server.listen(&addr).unwrap();
                    addr
                }
            };
            let control = server.clone();
            let mut initial = CommitMockState {
                faults: Default::default(),
                instance: "",
                next_commit: 0,
                open_by_client: HashMap::new(),
                published: Vec::new(),
                events: Vec::new(),
                ping_entered: None,
                ping_release: None,
                update_delay: Duration::ZERO,
                begin_entered: None,
                snapshot_entered: None,
                snapshot_release: None,
                enabled_layers_entered: None,
                enabled_layers_release: None,
            };
            configure(&mut initial);
            let state = Arc::new(Mutex::new(initial));
            let shared = Arc::clone(&state);
            let doc = dummy_doc();
            let worker = std::thread::spawn(move || {
                while let Ok(raw) = server.recv() {
                    let req = kiapi::common::ApiRequest::decode(raw.as_slice()).unwrap();
                    let client_name = req
                        .header
                        .as_ref()
                        .map(|h| h.client_name.clone())
                        .unwrap_or_default();
                    let msg = req.message.unwrap();
                    let name = msg.type_url.rsplit('.').next().unwrap();
                    let mut resp = kiapi::common::ApiResponse {
                        status: Some(kiapi::common::ApiResponseStatus {
                            status: kiapi::common::ApiStatusCode::AsOk as i32,
                            ..Default::default()
                        }),
                        ..Default::default()
                    };
                    let mut post_delay = Duration::ZERO;
                    let mut ping_wait = None;
                    let mut begin_signal = None;
                    let mut snapshot_wait = None;
                    let mut enabled_layers_wait = None;
                    {
                        let mut guard = shared.lock().unwrap();
                        resp.header = Some(kiapi::common::ApiResponseHeader {
                            kicad_token: guard.instance.into(),
                        });
                        let fault = guard
                            .faults
                            .pop_front_if(|(cmd, _)| *cmd == name)
                            .map(|(_, f)| f);
                        if let Some(
                            Fault::Busy | Fault::LateBusy | Fault::Refused | Fault::InternalError,
                        ) = fault
                        {
                            let (event, code) = match fault {
                                Some(Fault::Busy | Fault::LateBusy) => {
                                    ("busy", kiapi::common::ApiStatusCode::AsBusy)
                                }
                                Some(Fault::InternalError) => {
                                    ("internal", kiapi::common::ApiStatusCode::AsInternalError)
                                }
                                _ => ("refused", kiapi::common::ApiStatusCode::AsBadRequest),
                            };
                            guard.events.push(format!("{event}:{name}"));
                            resp.status.as_mut().unwrap().status = code as i32;
                            drop(guard);
                            if matches!(fault, Some(Fault::LateBusy)) {
                                std::thread::sleep(Duration::from_secs(2));
                            }
                            server.send(resp.encode_to_vec().as_slice()).unwrap();
                            continue;
                        }
                        match name {
                            "GetOpenDocuments" => {
                                resp.message = Some(pack_any(
                                    &kiapi::common::commands::GetOpenDocumentsResponse {
                                        documents: vec![doc.clone()],
                                    },
                                    "kiapi.common.commands.GetOpenDocumentsResponse",
                                ));
                            }
                            "SaveDocumentToString" => {
                                guard.events.push("snapshot".into());
                                if let Some(tx) = guard.snapshot_entered.take() {
                                    let _ = tx.send(());
                                }
                                snapshot_wait = guard.snapshot_release.take();
                                let fixture = include_str!(
                                    "../../../copperpour-sexp/tests/fixtures/gr_poly_outline.kicad_pcb"
                                );
                                resp.message = Some(pack_any(
                                    &kiapi::common::commands::SavedDocumentResponse {
                                        document: Some(doc.clone()),
                                        contents: fixture.into(),
                                    },
                                    "kiapi.common.commands.SavedDocumentResponse",
                                ));
                            }
                            "BeginCommit" => {
                                if guard.open_by_client.contains_key(&client_name) {
                                    guard.events.push("begin refused".into());
                                    let st = resp.status.as_mut().unwrap();
                                    st.status = kiapi::common::ApiStatusCode::AsBadRequest as i32;
                                    st.error_message = "commit already in progress".into();
                                } else {
                                    guard.next_commit += 1;
                                    let id = format!("c{}", guard.next_commit);
                                    guard.events.push(format!("begin:{id}"));
                                    guard
                                        .open_by_client
                                        .insert(client_name, (id.clone(), Vec::new()));
                                    begin_signal = guard.begin_entered.take();
                                    resp.message = Some(pack_any(
                                        &kiapi::common::commands::BeginCommitResponse {
                                            id: Some(kiapi::common::types::Kiid { value: id }),
                                        },
                                        "kiapi.common.commands.BeginCommitResponse",
                                    ));
                                }
                            }
                            "UpdateItems" => {
                                let cmd = kiapi::common::commands::UpdateItems::decode(
                                    msg.value.as_slice(),
                                )
                                .unwrap();
                                let mut uuids = Vec::new();
                                let mut results = Vec::new();
                                for item in &cmd.items {
                                    let track =
                                        kiapi::board::types::Track::decode(item.value.as_slice())
                                            .unwrap();
                                    let uuid = track.id.unwrap().value;
                                    uuids.push(uuid.clone());
                                    guard.events.push(format!("update:{uuid}"));
                                    results.push(kiapi::common::commands::ItemUpdateResult {
                                        status: Some(kiapi::common::commands::ItemStatus {
                                            code: kiapi::common::commands::ItemStatusCode::IscOk
                                                as i32,
                                            error_message: String::new(),
                                        }),
                                        item: Some(item.clone()),
                                    });
                                }
                                if let Some((_, staged)) =
                                    guard.open_by_client.get_mut(&client_name)
                                {
                                    staged.extend(uuids);
                                }
                                post_delay = guard.update_delay;
                                guard.update_delay = Duration::ZERO;
                                resp.message = Some(pack_any(
                                    &kiapi::common::commands::UpdateItemsResponse {
                                        header: cmd.header,
                                        status: kiapi::common::types::ItemRequestStatus::IrsOk
                                            as i32,
                                        updated_items: results,
                                    },
                                    "kiapi.common.commands.UpdateItemsResponse",
                                ));
                            }
                            "EndCommit" => {
                                let cmd = kiapi::common::commands::EndCommit::decode(
                                    msg.value.as_slice(),
                                )
                                .unwrap();
                                let id = cmd.id.unwrap().value;
                                match guard.open_by_client.remove(&client_name) {
                                    Some((open_id, staged)) if open_id == id => {
                                        if cmd.action
                                            == kiapi::common::commands::CommitAction::CmaCommit
                                                as i32
                                        {
                                            guard.events.push(format!("commit:{id}"));
                                            guard.published.push(PublishedCommit {
                                                description: cmd.message,
                                                item_uuids: staged,
                                            });
                                        } else {
                                            guard.events.push(format!("drop:{id}"));
                                        }
                                        resp.message = Some(pack_any(
                                            &kiapi::common::commands::EndCommitResponse {},
                                            "kiapi.common.commands.EndCommitResponse",
                                        ));
                                    }
                                    _ => {
                                        let st = resp.status.as_mut().unwrap();
                                        st.status =
                                            kiapi::common::ApiStatusCode::AsBadRequest as i32;
                                        st.error_message = "no matching open commit".into();
                                    }
                                }
                            }
                            "Ping" => {
                                guard.events.push("ping".into());
                                if let Some(tx) = guard.ping_entered.take() {
                                    let _ = tx.send(());
                                }
                                ping_wait = guard.ping_release.take();
                            }
                            "GetVersion" => {
                                guard.events.push("get_version".into());
                                resp.message = Some(pack_any(
                                    &kiapi::common::commands::GetVersionResponse {
                                        version: Some(kiapi::common::types::KiCadVersion {
                                            major: 10,
                                            minor: 0,
                                            patch: 8,
                                            full_version: "10.0.8".into(),
                                        }),
                                    },
                                    "kiapi.common.commands.GetVersionResponse",
                                ));
                            }
                            "GetBoardEnabledLayers" => {
                                guard.events.push("get_enabled_layers".into());
                                if let Some(tx) = guard.enabled_layers_entered.take() {
                                    let _ = tx.send(());
                                }
                                enabled_layers_wait = guard.enabled_layers_release.take();
                                resp.message = Some(pack_any(
                                    &kiapi::board::commands::BoardEnabledLayersResponse {
                                        copper_layer_count: 2,
                                        layers: vec![
                                            kiapi::board::types::BoardLayer::BlFCu as i32,
                                            kiapi::board::types::BoardLayer::BlBCu as i32,
                                        ],
                                    },
                                    "kiapi.board.commands.BoardEnabledLayersResponse",
                                ));
                            }
                            "GetBoardLayerName" => {
                                guard.events.push("get_board_layer_name".into());
                                resp.message = Some(pack_any(
                                    &kiapi::board::commands::BoardLayerNameResponse {
                                        name: "Custom.Cu".into(),
                                    },
                                    "kiapi.board.commands.BoardLayerNameResponse",
                                ));
                            }
                            other => panic!("unexpected command {other}"),
                        }
                        match fault {
                            Some(Fault::WrongType) => {
                                resp.message.as_mut().unwrap().type_url =
                                    "type.googleapis.com/kiapi.common.commands.PingResponse".into()
                            }
                            Some(Fault::MissingStatus) => resp.status = None,
                            _ => {}
                        }
                    }
                    if let Some(tx) = begin_signal {
                        let _ = tx.send(());
                    }
                    if !post_delay.is_zero() {
                        std::thread::sleep(post_delay);
                    }
                    if let Some(rx) = ping_wait {
                        let _ = rx.recv_timeout(Duration::from_secs(5));
                    }
                    if let Some(rx) = snapshot_wait {
                        let _ = rx.recv_timeout(Duration::from_secs(5));
                    }
                    if let Some(rx) = enabled_layers_wait {
                        let _ = rx.recv_timeout(Duration::from_secs(5));
                    }
                    if server.send(resp.encode_to_vec().as_slice()).is_err() {
                        break;
                    }
                }
            });
            Self {
                address,
                state,
                control,
                worker: Some(worker),
            }
        }
    }

    impl Drop for CommitMock {
        fn drop(&mut self) {
            self.control.close();
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    fn dummy_doc() -> kiapi::common::types::DocumentSpecifier {
        kiapi::common::types::DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: "test".into(),
                path: std::env::temp_dir().to_string_lossy().into_owned(),
            }),
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    "test.kicad_pcb".into(),
                ),
            ),
        }
    }

    fn track_any(uuid: &str) -> prost_types::Any {
        let mut track = crate::builders::build_track("", 0, "F.Cu", 0.25, 0.0, 0.0, 1.0, 0.0);
        track.id = Some(kiapi::common::types::Kiid {
            value: uuid.to_string(),
        });
        pack_any(&track, "kiapi.board.types.Track")
    }

    fn busy_drop() -> CommitMock {
        let mock = CommitMock::start_with(|state| {
            state.faults = [("UpdateItems", Fault::Busy), ("EndCommit", Fault::Busy)].into();
        });
        let client = KiCadIpcClient::new(&mock.address);
        client.get_board_document().unwrap();
        let error = client
            .run_commit("first", |c| c.update_items(vec![track_any("a")]))
            .unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        assert!(ApiStatusError::refused_before_any_change(&error).is_none());
        mock
    }

    #[test]
    fn busy_drop_survives_the_client_and_precedes_the_next_snapshot() {
        let mock = busy_drop();
        let reader = KiCadIpcClient::new(&mock.address);
        reader.save_verified_board_snapshot_in(dummy_doc()).unwrap();
        let other = CommitMock::start();
        KiCadIpcClient::new(&other.address)
            .run_commit("independent", |_| Ok(()))
            .unwrap();

        let client = KiCadIpcClient::new(&mock.address);
        // A client without the old binding cannot authorize a drop.
        assert!(
            client
                .run_commit("unbound", |_| Ok(()))
                .unwrap_err()
                .is::<IpcOutcomeUnknown>()
        );
        let doc = client.get_board_document().unwrap();
        assert!(
            client
                .update_items(vec![track_any("blocked")])
                .unwrap_err()
                .is::<IpcOutcomeUnknown>()
        );
        client
            .run_commit_recovering_checked_in(doc, "second", |c| {
                c.update_items(vec![track_any("b")])
            })
            .unwrap();
        client.update_items(vec![track_any("after")]).unwrap();
        for error in [
            reader
                .update_items_in(dummy_doc(), vec![track_any("stale")])
                .unwrap_err(),
            reader.run_commit("stale", |_| Ok(())).unwrap_err(),
        ] {
            assert!(
                error.is::<IpcOutcomeUnknown>()
                    && error.to_string().contains("staged changes from commit c1"),
                "{error:#}"
            );
        }
        let state = mock.state.lock().unwrap();
        assert_eq!(
            state.events,
            [
                "begin:c1",
                "busy:UpdateItems",
                "busy:EndCommit",
                "snapshot",
                "drop:c1",
                "snapshot",
                "begin:c2",
                "update:b",
                "commit:c2",
                "update:after"
            ]
        );
        assert_eq!(state.published[0].item_uuids, ["b"]);
    }

    #[test]
    fn a_late_busy_drop_is_still_an_explicit_refusal() {
        let mock = CommitMock::start_with(|state| {
            state.faults = [
                ("EndCommit", Fault::LateBusy),
                ("UpdateItems", Fault::LateBusy),
            ]
            .into();
        });
        let client = KiCadIpcClient::new(&mock.address);
        let error = client
            .run_commit_recovering_with_limits::<()>(
                dummy_doc(),
                "first",
                |_| anyhow::bail!("operation refused"),
                Duration::from_secs(1),
                Duration::from_secs(3),
                true,
            )
            .unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        // A late batch command, unlike the drop, still needs snapshot recovery.
        let error = client
            .run_commit_recovering_with_limits(
                dummy_doc(),
                "second",
                |c| c.update_items_in(dummy_doc(), vec![track_any("b")]),
                Duration::from_secs(1),
                Duration::from_secs(3),
                true,
            )
            .unwrap_err();
        assert!(error.is::<IpcBatchRecovered>(), "{error:#}");
        assert_eq!(
            mock.state.lock().unwrap().events,
            [
                "snapshot",
                "begin:c1",
                "busy:EndCommit",
                "drop:c1",
                "snapshot",
                "begin:c2",
                "busy:UpdateItems",
                "drop:c2",
                "snapshot"
            ]
        );
    }

    #[test]
    fn a_failed_dial_does_not_consume_a_busy_drop() {
        let mock = busy_drop();
        let address = mock.address.clone();
        let client = KiCadIpcClient::new(&address);
        client.get_board_document().unwrap();
        let open = std::mem::take(&mut mock.state.lock().unwrap().open_by_client);
        drop(mock);
        let error = client.run_commit("offline", |_| Ok(())).unwrap_err();
        assert!(
            is_transport_unreachable(&error)
                && error.is::<CommitBlocked>()
                && error.is::<IpcOutcomeUnknown>(),
            "{error:#}"
        );

        // The listener returns with the same commit still open.
        let mock = CommitMock::start_on(Some(address), |state| {
            state.open_by_client = open;
            state.next_commit = 1;
        });
        assert!(
            client
                .update_items_in(dummy_doc(), vec![track_any("blocked")])
                .unwrap_err()
                .is::<IpcOutcomeUnknown>()
        );
        client.run_commit("online", |_| Ok(())).unwrap();
        assert_eq!(
            mock.state.lock().unwrap().events,
            ["drop:c1", "begin:c2", "commit:c2"]
        );
    }

    #[test]
    fn an_untyped_retry_ends_permission_to_drop() {
        let mock = busy_drop();
        mock.state
            .lock()
            .unwrap()
            .faults
            .push_back(("EndCommit", Fault::WrongType));
        let client = KiCadIpcClient::new(&mock.address);
        client.get_board_document().unwrap();
        let error = client
            .run_commit_checked("blocked", |_| Ok(()))
            .unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        client.run_commit("fresh", |_| Ok(())).unwrap();
        assert_eq!(
            mock.state.lock().unwrap().events,
            [
                "begin:c1",
                "busy:UpdateItems",
                "busy:EndCommit",
                "drop:c1",
                "begin:c2",
                "commit:c2"
            ]
        );
    }

    #[test]
    fn a_nonbusy_drop_refusal_never_authorizes_another_drop() {
        let mock = CommitMock::start_with(|state| {
            state.faults = [("EndCommit", Fault::Busy), ("EndCommit", Fault::Refused)].into();
        });
        let client = KiCadIpcClient::new(&mock.address);
        for _ in 0..2 {
            let error = client.run_commit_checked("test", |_| Ok(())).unwrap_err();
            assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        }
        assert_eq!(
            mock.state.lock().unwrap().events,
            [
                "begin:c1",
                "busy:EndCommit",
                "refused:EndCommit",
                "begin refused"
            ]
        );
    }

    #[test]
    fn internal_error_publish_is_unknown_and_attempts_no_rollback() {
        let mock = CommitMock::start_with(|state| {
            state.faults = [("EndCommit", Fault::InternalError)].into();
        });
        let client = KiCadIpcClient::new(&mock.address);
        let error = client
            .run_commit("publish-internal", |c| {
                c.update_items_in(dummy_doc(), vec![track_any("a")])
            })
            .unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        assert!(
            ApiStatusError::from_error(&error).is_some_and(|s| s.code_name == "AS_INTERNAL_ERROR"),
            "{error:#}"
        );
        assert_eq!(
            mock.state.lock().unwrap().events,
            ["begin:c1", "update:a", "internal:EndCommit"]
        );
        let blocked = client
            .update_items_in(dummy_doc(), vec![track_any("blocked")])
            .unwrap_err();
        assert!(blocked.is::<IpcOutcomeUnknown>(), "{blocked:#}");
    }

    #[test]
    fn unresolved_begin_blocks_writes_but_busy_begin_does_not() {
        let mock = CommitMock::start_with(|state| {
            state.faults = [
                ("BeginCommit", Fault::Busy),
                ("BeginCommit", Fault::MissingStatus),
            ]
            .into();
        });
        let client = KiCadIpcClient::new(&mock.address);
        let begin = || client.run_commit("test", |_| Ok(())).unwrap_err();
        assert!(ApiStatusError::refused_before_any_change(&begin()).is_some());
        client
            .update_items_in(dummy_doc(), vec![track_any("before")])
            .unwrap();
        assert!(begin().is::<IpcOutcomeUnknown>());
        let error = client
            .update_items_in(dummy_doc(), vec![track_any("blocked")])
            .unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        let error = client
            .run_exclusive("UpdateItems", |c| {
                c.update_items_in(dummy_doc(), vec![track_any("blocked")])
            })
            .unwrap_err();
        assert!(error.is::<CommitBlocked>(), "{error:#}");
        assert_eq!(
            mock.state.lock().unwrap().events,
            ["busy:BeginCommit", "update:before", "begin:c1"]
        );
    }

    #[test]
    fn unknown_publish_allows_inspection_and_only_a_typed_fresh_begin_unlocks_writes() {
        let mock = CommitMock::start_with(|state| {
            state.faults = [
                ("EndCommit", Fault::WrongType),
                ("BeginCommit", Fault::WrongType),
            ]
            .into();
        });
        let error = KiCadIpcClient::new(&mock.address)
            .run_commit("first", |c| {
                c.update_items_in(dummy_doc(), vec![track_any("a")])
            })
            .unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        let client = KiCadIpcClient::new(&mock.address);
        // Seeing a token for the first time is not evidence of a restart.
        mock.state.lock().unwrap().instance = "first";
        client.save_verified_board_snapshot_in(dummy_doc()).unwrap();
        let write = || client.update_items_in(dummy_doc(), vec![track_any("blocked")]);
        assert!(write().unwrap_err().is::<IpcOutcomeUnknown>());
        let staged = client.run_commit("from-staged", |_| Ok(())).unwrap_err();
        assert!(
            staged.is::<CommitBlocked>() && staged.to_string().contains("staged changes"),
            "{staged:#}"
        );
        let fresh = KiCadIpcClient::new(&mock.address);
        let mistyped = fresh.run_commit("mistyped", |_| Ok(())).unwrap_err();
        assert!(
            mistyped.is::<IpcOutcomeUnknown>()
                && !mistyped.is::<CommitBlocked>()
                && mistyped.is::<UnexpectedCommitReply>(),
            "{mistyped:#}"
        );
        let blocked = write().unwrap_err();
        assert!(
            blocked.is::<IpcOutcomeUnknown>() && blocked.to_string().contains("c1"),
            "{blocked:#}"
        );
        assert_eq!(
            mock.state.lock().unwrap().events,
            ["begin:c1", "update:a", "commit:c1", "snapshot", "begin:c2"]
        );
    }

    #[test]
    fn a_malformed_begin_on_a_restarted_instance_blocks_its_own_writes() {
        let mock = CommitMock::start_with(|state| {
            state.instance = "first";
            state.faults = [
                ("EndCommit", Fault::WrongType),
                ("BeginCommit", Fault::WrongType),
            ]
            .into();
        });
        let client = KiCadIpcClient::new(&mock.address);
        assert!(
            client
                .run_commit("first", |_| Ok(()))
                .unwrap_err()
                .is::<IpcOutcomeUnknown>()
        );
        mock.state.lock().unwrap().instance = "restarted";
        let error = client.run_commit("second", |_| Ok(())).unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        let blocked = KiCadIpcClient::new(&mock.address)
            .update_items_in(dummy_doc(), vec![track_any("blocked")])
            .unwrap_err();
        assert!(
            blocked.is::<IpcOutcomeUnknown>() && blocked.to_string().contains("(unknown ID)"),
            "{blocked:#}"
        );
        assert_eq!(
            mock.state.lock().unwrap().events,
            ["begin:c1", "commit:c1", "begin:c2"]
        );
    }

    #[test]
    fn inspection_after_an_unanswered_begin_cannot_prove_a_restart() {
        let mock = CommitMock::start_with(|state| {
            state.faults = [
                ("EndCommit", Fault::WrongType),
                ("BeginCommit", Fault::MissingStatus),
            ]
            .into();
        });
        for instance in ["first", "second"] {
            mock.state.lock().unwrap().instance = instance;
            let error = KiCadIpcClient::new(&mock.address)
                .run_commit(instance, |_| Ok(()))
                .unwrap_err();
            assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        }
        let client = KiCadIpcClient::new(&mock.address);
        client.save_verified_board_snapshot_in(dummy_doc()).unwrap();
        let blocked = client
            .update_items_in(dummy_doc(), vec![track_any("blocked")])
            .unwrap_err();
        assert!(blocked.is::<IpcOutcomeUnknown>(), "{blocked:#}");
        {
            let mut state = mock.state.lock().unwrap();
            assert_eq!(state.open_by_client.len(), 1);
            state.open_by_client.clear();
            state.instance = "third";
        }
        assert!(client.ping().unwrap());
        let stale = client
            .update_items_in(dummy_doc(), vec![track_any("stale")])
            .unwrap_err();
        assert!(
            stale.is::<CommitBlocked>() && stale.to_string().contains("staged changes"),
            "{stale:#}"
        );
        KiCadIpcClient::new(&mock.address)
            .update_items_in(dummy_doc(), vec![track_any("after")])
            .unwrap();
        assert_eq!(
            mock.state.lock().unwrap().events,
            [
                "begin:c1",
                "commit:c1",
                "begin:c2",
                "snapshot",
                "ping",
                "update:after"
            ]
        );
    }

    #[test]
    fn a_refused_drop_on_a_restarted_instance_cannot_revive_the_old_commit() {
        let mock = busy_drop();
        mock.state.lock().unwrap().instance = "first";
        let client = KiCadIpcClient::new(&mock.address);
        client.get_board_document().unwrap();
        {
            let mut state = mock.state.lock().unwrap();
            state.open_by_client.clear();
            state.instance = "restarted";
            state.faults.push_back(("EndCommit", Fault::Busy));
        }
        let error = client.run_commit("second", |_| Ok(())).unwrap_err();
        assert!(error.is::<IpcOutcomeUnknown>(), "{error:#}");
        client
            .update_items_in(dummy_doc(), vec![track_any("after")])
            .unwrap();
        assert_eq!(
            mock.state.lock().unwrap().events,
            [
                "begin:c1",
                "busy:UpdateItems",
                "busy:EndCommit",
                "busy:EndCommit",
                "update:after"
            ]
        );
    }

    #[test]
    fn refused_begin_does_not_clear_an_unknown_batch_but_a_new_instance_does() {
        let mock = CommitMock::start_with(|state| {
            state.instance = "first";
            state
                .faults
                .push_back(("UpdateItems", Fault::MissingStatus));
        });
        let client = KiCadIpcClient::new(&mock.address);
        let write = || client.update_items_in(dummy_doc(), vec![track_any("a")]);
        assert!(
            client
                .run_commit_checked("first", |_| write())
                .unwrap_err()
                .is::<IpcOutcomeUnknown>()
        );
        let error = client.run_commit("second", |_| Ok(())).unwrap_err();
        assert!(
            error.is::<IpcOutcomeUnknown>()
                && error.is::<CommitBlocked>()
                && error.to_string().contains("c1"),
            "{error:#}"
        );
        mock.state.lock().unwrap().instance = "";
        assert!(client.ping().unwrap());
        assert!(write().unwrap_err().is::<IpcOutcomeUnknown>());
        {
            let mut state = mock.state.lock().unwrap();
            state.open_by_client.clear();
            state.instance = "restarted";
        }
        assert!(client.ping().unwrap());
        write().unwrap();
        mock.state
            .lock()
            .unwrap()
            .faults
            .push_back(("Ping", Fault::Busy));
        let error = client
            .send_command(
                &kiapi::common::commands::Ping {},
                "kiapi.common.commands.Ping",
            )
            .unwrap_err();
        assert!(ApiStatusError::refused_before_any_change(&error).is_none());
        assert_eq!(
            mock.state.lock().unwrap().events,
            [
                "begin:c1",
                "update:a",
                "begin refused",
                "ping",
                "ping",
                "update:a",
                "busy:Ping"
            ]
        );
    }

    #[test]
    fn a_failed_board_read_does_not_mark_the_client_as_staged() {
        let mock = busy_drop();
        mock.state
            .lock()
            .unwrap()
            .faults
            .push_back(("SaveDocumentToString", Fault::Busy));
        let reader = KiCadIpcClient::new(&mock.address);
        let busy = reader
            .save_verified_board_snapshot_in(dummy_doc())
            .unwrap_err();
        assert!(ApiStatusError::refused_before_any_change(&busy).is_some());
        // Another client bound to the same board drops the pending commit; the
        // failed read returned no board data, so `reader` can read cleanly and
        // write afterwards.
        let cleanup = KiCadIpcClient::new(&mock.address);
        cleanup.get_board_document().unwrap();
        cleanup.run_commit("cleanup", |_| Ok(())).unwrap();
        reader.save_verified_board_snapshot_in(dummy_doc()).unwrap();
        reader
            .update_items_in(dummy_doc(), vec![track_any("after")])
            .unwrap();
    }

    #[test]
    fn overlapping_commits_on_same_endpoint_do_not_mix_or_collide() {
        let mock = CommitMock::start();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        let addr1 = mock.address.clone();
        let t1 = std::thread::spawn(move || {
            let client = KiCadIpcClient::new(addr1);
            client.run_commit("first commit", |scoped| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                scoped.update_items_in(dummy_doc(), vec![track_any("item-a")])?;
                Ok(())
            })
        });

        // Wait until commit 1 has opened its commit on the KiCad double.
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let addr2 = mock.address.clone();
        let t2 = std::thread::spawn(move || {
            let client = KiCadIpcClient::new(addr2);
            client.run_commit("second commit", |scoped| {
                scoped.update_items_in(dummy_doc(), vec![track_any("item-b")])?;
                Ok(())
            })
        });

        // Give commit 2 a moment to contend while commit 1 is still open.
        std::thread::sleep(Duration::from_millis(80));
        release_tx.send(()).unwrap();

        t1.join().unwrap().expect("commit 1 should succeed");
        t2.join().unwrap().expect("commit 2 should succeed");

        let state = mock.state.lock().unwrap();
        assert_eq!(
            state.published,
            vec![
                PublishedCommit {
                    description: "first commit".into(),
                    item_uuids: vec!["item-a".into()],
                },
                PublishedCommit {
                    description: "second commit".into(),
                    item_uuids: vec!["item-b".into()],
                },
            ],
            "events: {:?}",
            state.events
        );
        assert_eq!(
            state.events,
            vec![
                "begin:c1",
                "update:item-a",
                "commit:c1",
                "begin:c2",
                "update:item-b",
                "commit:c2",
            ]
        );
    }

    #[test]
    fn outside_commit_request_waits_for_open_commit_and_cannot_stage_into_it() {
        let mock = CommitMock::start();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        let addr1 = mock.address.clone();
        let t1 = std::thread::spawn(move || {
            KiCadIpcClient::new(addr1).run_commit("guarded commit", |scoped| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                scoped.update_items_in(dummy_doc(), vec![track_any("commit-item")])?;
                Ok(())
            })
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let addr2 = mock.address.clone();
        let t2 = std::thread::spawn(move || {
            KiCadIpcClient::new(addr2).update_items_in(dummy_doc(), vec![track_any("outside-item")])
        });
        let addr3 = mock.address.clone();
        let t3 = std::thread::spawn(move || KiCadIpcClient::new(addr3).ping());

        std::thread::sleep(Duration::from_millis(80));
        release_tx.send(()).unwrap();

        t1.join().unwrap().unwrap();
        t2.join().unwrap().unwrap();
        assert!(t3.join().unwrap().unwrap());

        let state = mock.state.lock().unwrap();
        assert_eq!(
            state.published,
            vec![PublishedCommit {
                description: "guarded commit".into(),
                item_uuids: vec!["commit-item".into()],
            }],
            "outside-commit write must not stage into open commit; events: {:?}",
            state.events
        );
        let commit_pos = state
            .events
            .iter()
            .position(|e| e == "commit:c1")
            .expect("commit:c1 recorded");
        let outside_pos = state
            .events
            .iter()
            .position(|e| e == "update:outside-item")
            .expect("outside update recorded");
        let ping_pos = state
            .events
            .iter()
            .position(|e| e == "ping")
            .expect("ping recorded");
        assert!(
            outside_pos > commit_pos && ping_pos > commit_pos,
            "outside requests must run after commit closes; events: {:?}",
            state.events
        );
    }

    #[test]
    fn commit_waits_for_in_flight_outside_commit_request() {
        let (ping_entered_tx, ping_entered_rx) = std::sync::mpsc::channel::<()>();
        let (ping_release_tx, ping_release_rx) = std::sync::mpsc::channel::<()>();
        let mock = CommitMock::start_with(|state| {
            state.ping_entered = Some(ping_entered_tx);
            state.ping_release = Some(ping_release_rx);
        });

        let addr1 = mock.address.clone();
        let ping_thread = std::thread::spawn(move || KiCadIpcClient::new(addr1).ping());
        ping_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        let (commit_done_tx, commit_done_rx) = std::sync::mpsc::channel::<()>();
        let addr2 = mock.address.clone();
        let commit_thread = std::thread::spawn(move || {
            let result = KiCadIpcClient::new(addr2).run_commit("after ping", |scoped| {
                scoped.update_items_in(dummy_doc(), vec![track_any("item-after-ping")])?;
                Ok(())
            });
            let _ = commit_done_tx.send(());
            result
        });

        // Commit must still be waiting while the in-flight ping has not finished.
        assert!(
            commit_done_rx
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "commit must wait for in-flight outside-commit request"
        );
        ping_release_tx.send(()).unwrap();

        assert!(ping_thread.join().unwrap().unwrap());
        commit_thread.join().unwrap().unwrap();

        let state = mock.state.lock().unwrap();
        assert_eq!(
            state.events,
            vec!["ping", "begin:c1", "update:item-after-ping", "commit:c1"]
        );
    }

    #[test]
    fn outside_commit_request_with_deadline_times_out_before_sending_while_commit_is_open() {
        let mock = CommitMock::start();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        let addr1 = mock.address.clone();
        let t1 = std::thread::spawn(move || {
            KiCadIpcClient::new(addr1).run_commit("long commit", |_scoped| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let deadline = std::time::Instant::now() + Duration::from_millis(60);
        let error = KiCadIpcClient::new(mock.address.clone())
            .get_kicad_version_before(Some(deadline))
            .expect_err("deadline must expire while commit holds the endpoint gate");
        assert!(
            is_commit_gate_timeout(&error),
            "pre-send wait timeout must carry CommitGateTimeout: {error:#}"
        );
        assert!(
            error.downcast_ref::<IpcOutcomeUnknown>().is_none(),
            "pre-send wait timeout must not be classified as uncertain: {error:#}"
        );
        assert!(
            !is_transport_unreachable(&error),
            "active commit must not be classified as unreachable: {error:#}"
        );

        release_tx.send(()).unwrap();
        t1.join().unwrap().unwrap();

        let state = mock.state.lock().unwrap();
        assert!(
            !state.events.iter().any(|e| e == "get_version"),
            "timed-out request must never be sent over NNG; events: {:?}",
            state.events
        );
    }

    #[test]
    fn late_reply_recovery_keeps_endpoint_gate_held_until_rollback_and_snapshot_complete() {
        let (begin_tx, begin_rx) = std::sync::mpsc::channel::<()>();
        let mock = CommitMock::start_with(|state| {
            state.update_delay = Duration::from_millis(160);
            state.begin_entered = Some(begin_tx);
        });

        let addr1 = mock.address.clone();
        let t1 = std::thread::spawn(move || {
            KiCadIpcClient::new(addr1).run_commit_recovering_with_limits(
                dummy_doc(),
                "late commit",
                |scoped| {
                    scoped.update_items_in(dummy_doc(), vec![track_any("late-item")])?;
                    Ok(())
                },
                Duration::from_millis(60),
                Duration::from_secs(3),
                true,
            )
        });

        // Wait until commit 1 has opened its commit and is about to hit the late reply.
        begin_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let addr2 = mock.address.clone();
        let t2 = std::thread::spawn(move || {
            KiCadIpcClient::new(addr2).run_commit("follow-up commit", |scoped| {
                scoped.update_items_in(dummy_doc(), vec![track_any("followup-item")])?;
                Ok(())
            })
        });

        let err = t1.join().unwrap().unwrap_err();
        assert!(
            err.downcast_ref::<IpcBatchRecovered>().is_some(),
            "expected recovered late batch, got: {err:#}"
        );
        t2.join().unwrap().unwrap();

        let state = mock.state.lock().unwrap();
        assert_eq!(
            state.events,
            vec![
                "snapshot",
                "begin:c1",
                "update:late-item",
                "drop:c1",
                "snapshot",
                "begin:c2",
                "update:followup-item",
                "commit:c2",
            ]
        );
        assert_eq!(
            state.published,
            vec![PublishedCommit {
                description: "follow-up commit".into(),
                item_uuids: vec!["followup-item".into()],
            }]
        );
    }

    #[test]
    fn distinct_endpoints_do_not_serialize_against_each_other() {
        let mock_a = CommitMock::start();
        let mock_b = CommitMock::start();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        let addr_a = mock_a.address.clone();
        let t_a = std::thread::spawn(move || {
            KiCadIpcClient::new(addr_a).run_commit("endpoint a", |scoped| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                scoped.update_items_in(dummy_doc(), vec![track_any("item-a")])?;
                Ok(())
            })
        });

        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        // Endpoint B completes while Endpoint A's commit is still paused open.
        KiCadIpcClient::new(mock_b.address.clone())
            .run_commit("endpoint b", |scoped| {
                scoped.update_items_in(dummy_doc(), vec![track_any("item-b")])?;
                Ok(())
            })
            .expect("distinct endpoint must not block on endpoint A");

        release_tx.send(()).unwrap();
        t_a.join().unwrap().unwrap();

        assert_eq!(
            mock_a.state.lock().unwrap().published[0].item_uuids,
            vec!["item-a"]
        );
        assert_eq!(
            mock_b.state.lock().unwrap().published[0].item_uuids,
            vec!["item-b"]
        );
    }

    #[test]
    fn equivalent_endpoint_forms_share_one_gate() {
        let bare = KiCadIpcClient::new("/tmp/copperpour-gate-norm/api.sock").dial_url();
        let prefixed = KiCadIpcClient::new("ipc:///tmp/copperpour-gate-norm/api.sock").dial_url();
        assert_eq!(bare, prefixed);
        let gate_a = gate::EndpointGate::for_endpoint(&bare);
        let gate_b = gate::EndpointGate::for_endpoint(&prefixed);
        assert!(Arc::ptr_eq(&gate_a, &gate_b));
    }

    #[test]
    fn panicking_commit_drops_and_releases_endpoint_gate_for_next_caller() {
        let mock = CommitMock::start();
        let addr1 = mock.address.clone();
        let panicked = std::thread::spawn(move || {
            let _: Result<()> =
                KiCadIpcClient::new(addr1).run_commit("panicking commit", |scoped| {
                    scoped.update_items_in(dummy_doc(), vec![track_any("panicked-item")])?;
                    panic!("simulated panic inside commit");
                });
        })
        .join();
        assert!(panicked.is_err(), "first thread must have panicked");

        // The endpoint gate must be released after unwind so a follow-up commit succeeds.
        KiCadIpcClient::new(mock.address.clone())
            .run_commit("after panic", |scoped| {
                scoped.update_items_in(dummy_doc(), vec![track_any("recovered-item")])?;
                Ok(())
            })
            .expect("follow-up commit must proceed after panicking commit unwinds");

        let state = mock.state.lock().unwrap();
        assert_eq!(
            state.events,
            vec![
                "begin:c1",
                "update:panicked-item",
                "drop:c1",
                "begin:c2",
                "update:recovered-item",
                "commit:c2",
            ]
        );
        assert_eq!(
            state.published,
            vec![PublishedCommit {
                description: "after panic".into(),
                item_uuids: vec!["recovered-item".into()],
            }]
        );
    }

    #[test]
    fn recovering_commit_holds_endpoint_gate_across_pre_commit_snapshot() {
        let (snap_entered_tx, snap_entered_rx) = std::sync::mpsc::channel::<()>();
        let (snap_release_tx, snap_release_rx) = std::sync::mpsc::channel::<()>();
        let mock = CommitMock::start_with(|state| {
            state.snapshot_entered = Some(snap_entered_tx);
            state.snapshot_release = Some(snap_release_rx);
        });

        let addr1 = mock.address.clone();
        let t1 = std::thread::spawn(move || {
            KiCadIpcClient::new(addr1).run_commit_recovering_checked_in(
                dummy_doc(),
                "recovering commit",
                |scoped| {
                    scoped.update_items_in(dummy_doc(), vec![track_any("item-1")])?;
                    Ok(())
                },
            )
        });

        // Wait until commit 1 is inside its pre-commit snapshot (before BeginCommit).
        snap_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        // Looking up another endpoint must not evict this active gate.
        let other = CommitMock::start();
        assert!(KiCadIpcClient::new(&other.address).ping().unwrap());

        // Another caller targeting the same endpoint must block at the outer
        // commit gate and fail with CommitGateTimeout before dialing NNG.
        let deadline = std::time::Instant::now() + Duration::from_millis(60);
        let error = KiCadIpcClient::new(mock.address.clone())
            .get_kicad_version_before(Some(deadline))
            .expect_err("outer commit guard must block requests during pre-commit snapshot");
        assert!(
            is_commit_gate_timeout(&error),
            "expected pre-send CommitGateTimeout during snapshot window, got: {error:#}"
        );

        snap_release_tx.send(()).unwrap();
        t1.join().unwrap().unwrap();

        let state = mock.state.lock().unwrap();
        assert_eq!(
            state.events,
            vec!["snapshot", "begin:c1", "update:item-1", "commit:c1"],
            "nothing may reach KiCad between pre-commit snapshot and begin:c1"
        );
    }

    #[test]
    fn bounded_layer_name_lookup_respects_budget_and_falls_back_while_commit_is_open() {
        let (layers_entered_tx, layers_entered_rx) = std::sync::mpsc::channel::<()>();
        let (layers_release_tx, layers_release_rx) = std::sync::mpsc::channel::<()>();
        let mock = CommitMock::start_with(|state| {
            state.enabled_layers_entered = Some(layers_entered_tx);
            state.enabled_layers_release = Some(layers_release_rx);
        });

        let addr_reader = mock.address.clone();
        let reader_thread = std::thread::spawn(move || {
            KiCadIpcClient::new(addr_reader)
                .get_enabled_layers_named_within(dummy_doc(), Duration::from_millis(60))
        });

        // Wait until GetBoardEnabledLayers is in flight (holding a RequestGuard).
        layers_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        // Queue a commit while GetBoardEnabledLayers is active. Because of
        // writer preference, the commit acquires the gate immediately once
        // GetBoardEnabledLayers finishes, before GetBoardLayerName can run.
        let (commit_entered_tx, commit_entered_rx) = std::sync::mpsc::channel::<()>();
        let (commit_release_tx, commit_release_rx) = std::sync::mpsc::channel::<()>();
        let addr_commit = mock.address.clone();
        let commit_thread = std::thread::spawn(move || {
            KiCadIpcClient::new(addr_commit).run_commit("holding commit", |_scoped| {
                let _ = commit_entered_tx.send(());
                let _ = commit_release_rx.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
        });

        // Give the commit thread a moment to queue on the gate, then release
        // GetBoardEnabledLayers so the commit opens while the layer-name loop runs.
        std::thread::sleep(Duration::from_millis(30));
        layers_release_tx.send(()).unwrap();
        commit_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        // The reader must finish within its 60 ms naming budget and fall back
        // to canonical names without waiting for the open commit to release,
        // which takes 5 s here. The limit leaves room for a stalled runner (#2171).
        let started = std::time::Instant::now();
        let enabled = reader_thread
            .join()
            .unwrap()
            .expect("layer-name gate timeout should fall back to canonical names");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "bounded layer-name lookup overran budget: {:?}",
            started.elapsed()
        );
        assert_eq!(enabled.layers.len(), 2);
        assert!(
            enabled.layers.iter().all(|l| l.display_name.is_none()),
            "layers should fall back to canonical names: {:?}",
            enabled.layers
        );

        commit_release_tx.send(()).unwrap();
        commit_thread.join().unwrap().unwrap();

        let state = mock.state.lock().unwrap();
        assert!(
            !state.events.iter().any(|e| e == "get_board_layer_name"),
            "timed-out layer-name lookups must not be sent while commit is open; events: {:?}",
            state.events
        );
    }

    #[test]
    fn small_remaining_budget_on_live_endpoint_falls_back_instead_of_unreachable() {
        let mock = CommitMock::start_tcp();
        let client = KiCadIpcClient::new(mock.address.clone());

        // A small remaining budget admitted through the gate against a live TCP
        // listener must never classify a dial timeout as TransportUnreachable:
        // send_command_within keeps normal dial/send timeouts and bounds only
        // the gate wait and receive timeout.
        for attempt in 0..5 {
            if let Err(error) = client.send_command_within(
                &kiapi::common::commands::Ping {},
                "kiapi.common.commands.Ping",
                Duration::from_micros(100),
            ) {
                assert!(
                    !is_transport_unreachable(&error),
                    "attempt {attempt}: small budget on live endpoint must not be unreachable: {error:#}"
                );
            }
            let enabled = client
                .get_enabled_layers_named_within(dummy_doc(), Duration::from_micros(100))
                .unwrap_or_else(|error| {
                    panic!(
                        "attempt {attempt}: small-budget layer lookup must fall back instead of failing: {error:#}"
                    )
                });
            assert_eq!(enabled.layers.len(), 2);
        }
    }

    #[test]
    fn send_command_within_subtracts_gate_wait_from_receive_budget() {
        let (ping_entered_tx, ping_entered_rx) = std::sync::mpsc::channel::<()>();
        let (ping_release_tx, ping_release_rx) = std::sync::mpsc::channel::<()>();
        let mock = CommitMock::start_with(|state| {
            state.ping_entered = Some(ping_entered_tx);
            state.ping_release = Some(ping_release_rx);
        });

        let (commit_entered_tx, commit_entered_rx) = std::sync::mpsc::channel::<()>();
        let (commit_release_tx, commit_release_rx) = std::sync::mpsc::channel::<()>();
        let addr_commit = mock.address.clone();
        let commit_thread = std::thread::spawn(move || {
            KiCadIpcClient::new(addr_commit).run_commit("holding commit", |_scoped| {
                let _ = commit_entered_tx.send(());
                let _ = commit_release_rx.recv_timeout(Duration::from_secs(5));
                Ok(())
            })
        });
        commit_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();

        // A second or more of margin for a stalled runner (#2171): `budget - hold`
        // before the request would time out at the gate, `limit - budget` before
        // a correct call would look like an overrun.
        let budget = Duration::from_secs(4);
        let hold = Duration::from_secs(2);
        // Without subtracting the gate wait from the receive timeout, the call
        // takes at least `hold + budget` (6 s).
        let limit = Duration::from_millis(5500);
        let (req_started_tx, req_started_rx) = std::sync::mpsc::channel::<()>();
        let addr_req = mock.address.clone();
        let req_thread = std::thread::spawn(move || {
            // Start the clock first, so `elapsed` always covers the whole hold.
            let started = std::time::Instant::now();
            let _ = req_started_tx.send(());
            let result = KiCadIpcClient::new(addr_req).send_command_within(
                &kiapi::common::commands::Ping {},
                "kiapi.common.commands.Ping",
                budget,
            );
            (result, started.elapsed())
        });

        req_started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        std::thread::sleep(hold);
        commit_release_tx.send(()).unwrap();
        commit_thread.join().unwrap().unwrap();

        // Confirm the request was admitted through the gate and reached the
        // mock (it must time out waiting for the reply, not at the gate).
        ping_entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("send_command_within should be admitted once commit releases");

        let (result, elapsed) = req_thread.join().unwrap();
        let _ = ping_release_tx.send(());

        let err = result.expect_err("silent mock reply must time out");
        assert!(
            !is_commit_gate_timeout(&err),
            "admitted request should time out on receive, not at the gate: {err:#}"
        );
        assert!(
            !is_transport_unreachable(&err),
            "receive timeout on live endpoint must not be unreachable: {err:#}"
        );
        assert!(
            elapsed < limit,
            "send_command_within overran total budget ({budget:?}) after {hold:?} gate wait: {elapsed:?}"
        );
    }

    #[test]
    fn save_and_command_timeout_budgets_match_documented_limits() {
        // Externally promised budgets (#1198): 30 s for regular commands and
        // 120 s for SaveDocument on slow disks.
        assert_eq!(COMMAND_RECV_TIMEOUT, Duration::from_secs(30));
        assert_eq!(SAVE_DOCUMENT_RECV_TIMEOUT, Duration::from_secs(120));
    }

    /// The tool crates' late-reply tests skip the wait, so the windows the
    /// tools really get are held here.
    #[test]
    fn recovering_commits_get_the_documented_windows() {
        let windows = |client: &KiCadIpcClient| {
            let window = client.recovery.as_ref().unwrap().lock().unwrap();
            Ok((window.receive_timeout, window.budget))
        };
        let documented = (Duration::from_secs(30), Duration::from_secs(30));
        let mock = CommitMock::start();
        let client = KiCadIpcClient::new(&mock.address);
        let plain = client.run_commit_recovering_in(dummy_doc(), "plain", windows);
        assert_eq!(plain.unwrap(), documented);
        let checked = client.run_commit_recovering_checked_in(dummy_doc(), "checked", windows);
        assert_eq!(checked.unwrap(), documented);
    }

    /// Fast counterpart to `mock_server_test::a_save_waits_longer_for_its_reply_than_other_commands`:
    /// verifies that `save_board` uses `save_document_recv_timeout` (not
    /// `command_recv_timeout`) and clears NNG's `ResendTime` so a slow save is
    /// sent only once, without waiting 62 s on NNG's default 60 s timer.
    #[test]
    fn a_save_waits_longer_than_other_commands_and_disables_resend() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let timeouts = transport::TestTimeouts {
            command_recv: Duration::from_millis(250),
            save_document_recv: Duration::from_secs(5),
            initial_resend_time: Some(Duration::from_millis(100)),
        };
        // Past both initial_resend_time (100 ms) and command_recv (250 ms),
        // well inside save_document_recv (5 s).
        const LATE_SAVE: Duration = Duration::from_millis(500);
        const LATE_LOOKUP: Duration = Duration::from_secs(5);

        let open_board = || kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: Some(pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![dummy_doc()],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            )),
        };
        let ok = || kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: None,
        };

        let saves = Arc::new(std::sync::Mutex::new(0usize));
        let save_url = format!("inproc://fast-save-timeout-{id}");
        let save_socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        save_socket.listen(&save_url).unwrap();
        let save_control = save_socket.clone();
        let saves_in_server = Arc::clone(&saves);
        let save_worker = std::thread::spawn(move || {
            while let Ok(raw) = save_socket.recv() {
                let request = kiapi::common::ApiRequest::decode(raw.as_slice()).unwrap();
                let command = request.message.unwrap();
                let response = if command.type_url.ends_with("GetOpenDocuments") {
                    open_board()
                } else {
                    assert!(
                        command.type_url.ends_with("common.commands.SaveDocument"),
                        "unexpected command {}",
                        command.type_url
                    );
                    *saves_in_server.lock().unwrap() += 1;
                    std::thread::sleep(LATE_SAVE);
                    ok()
                };
                let bytes = response.encode_to_vec();
                if save_socket
                    .send(nng::Message::from(bytes.as_slice()))
                    .is_err()
                {
                    break;
                }
            }
        });

        let lookup_url = format!("inproc://fast-lookup-timeout-{id}");
        let lookup_socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        lookup_socket.listen(&lookup_url).unwrap();
        let lookup_control = lookup_socket.clone();
        let (release_lookup, lookup_released) = std::sync::mpsc::channel::<()>();
        let lookup_worker = std::thread::spawn(move || {
            while let Ok(raw) = lookup_socket.recv() {
                let request = kiapi::common::ApiRequest::decode(raw.as_slice()).unwrap();
                assert!(
                    request
                        .message
                        .unwrap()
                        .type_url
                        .ends_with("GetOpenDocuments")
                );
                let _ = lookup_released.recv_timeout(LATE_LOOKUP);
                let bytes = open_board().encode_to_vec();
                if lookup_socket
                    .send(nng::Message::from(bytes.as_slice()))
                    .is_err()
                {
                    break;
                }
            }
        });

        let save = std::thread::spawn({
            let url = save_url.clone();
            move || {
                KiCadIpcClient::new(&url)
                    .with_test_timeouts(timeouts)
                    .save_board()
            }
        });
        let started = std::time::Instant::now();
        let lookup = KiCadIpcClient::new(&lookup_url)
            .with_test_timeouts(timeouts)
            .get_open_documents();
        let lookup_waited = started.elapsed();

        let error = lookup.expect_err("a lookup answered after its wait has no reply");
        assert!(
            error.downcast_ref::<IpcOutcomeUnknown>().is_some(),
            "{error:#}"
        );
        assert!(
            lookup_waited < LATE_LOOKUP,
            "the lookup waited {lookup_waited:?}"
        );
        drop(release_lookup);
        lookup_control.close();
        let _ = lookup_worker.join();

        save.join()
            .unwrap()
            .expect("the save's late reply arrives within its wait");
        // Follow-up round trip drains any resent SaveDocument already queued on
        // the rep0 socket before we inspect the count.
        KiCadIpcClient::new(&save_url)
            .get_open_documents()
            .expect("drain follow-up");
        save_control.close();
        let _ = save_worker.join();

        assert_eq!(*saves.lock().unwrap(), 1, "the save is sent once");
    }
}
