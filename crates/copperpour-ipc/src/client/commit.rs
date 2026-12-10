//! Board commits: begin/end, push/drop, and late-reply recovery.

use super::*;

#[derive(Debug)]
pub struct IpcBatchRecovered {
    pub commit_id: String,
}

impl std::fmt::Display for IpcBatchRecovered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KiCad batch {} aborted after a late reply; rollback confirmed and exact live snapshot restored", self.commit_id)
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
        };
        scoped.run_commit_with_reply_policy(description, operation, checked)
    }

    fn recover_late_batch(&self, commit_id: &str, checked: bool) -> Result<()> {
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
        if checked {
            self.end_commit_checked(
                commit_id,
                kiapi::common::commands::CommitAction::CmaDrop,
                "",
            )?;
        } else {
            self.drop_commit(commit_id)?;
        }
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
                    if !busy || std::time::Instant::now() >= deadline {
                        return Err(error.context("board readiness could not be established"));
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
        self.send_command_with_deadline(
            &cmd,
            "kiapi.common.commands.SaveDocument",
            SAVE_DOCUMENT_RECV_TIMEOUT,
            Some(std::time::Instant::now() + SAVE_DOCUMENT_RECV_TIMEOUT),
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
        if checked {
            decode_id().map_err(|error| {
                IpcOutcomeUnknown {
                    command: "BeginCommit".to_string(),
                    reason: format!("{error:#}"),
                }
                .into()
            })
        } else {
            decode_id()
        }
    }

    /// End a commit (push or drop).
    pub fn end_commit(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<()> {
        self.end_commit_with_reply_evidence(commit_id, action, message)
            .map(|_| ())
    }

    fn end_commit_with_reply_evidence(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<bool> {
        let reply = self.end_commit_reply(commit_id, action, message)?;
        let exact_type = reply.as_ref().is_some_and(|reply| {
            crate::builders::any_is(reply, "kiapi.common.commands.EndCommitResponse")
        });
        let _: kiapi::common::commands::EndCommitResponse = unpack_required(reply, "EndCommit")?;
        Ok(exact_type)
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
        self.send_command(&cmd, "kiapi.common.commands.EndCommit")
    }

    fn end_commit_checked(
        &self,
        commit_id: &str,
        action: kiapi::common::commands::CommitAction,
        message: &str,
    ) -> Result<()> {
        let reply = self.end_commit_reply(commit_id, action, message)?;
        let _: kiapi::common::commands::EndCommitResponse = unpack_typed(
            reply,
            "EndCommit",
            "kiapi.common.commands.EndCommitResponse",
        )
        .map_err(|error| IpcOutcomeUnknown {
            command: "EndCommit".to_string(),
            reason: format!("commit {commit_id}: {error:#}"),
        })?;
        Ok(())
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

    /// As `run_commit`, requiring typed publish and drop evidence. An
    /// accepted publish whose reply cannot be decoded may have landed.
    pub fn run_commit_checked<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
    ) -> Result<T> {
        self.run_commit_with_reply_policy(description, operation, true)
    }

    fn run_commit_with_reply_policy<T>(
        &self,
        description: &str,
        operation: impl FnOnce(&Self) -> Result<T>,
        checked: bool,
    ) -> Result<T> {
        let commit_id = self.begin_commit_with_reply_policy(checked)?;
        use kiapi::common::commands::CommitAction::{CmaCommit, CmaDrop};
        let finish = |action, message| {
            if checked {
                self.end_commit_checked(&commit_id, action, message)
                    .map(|()| true)
            } else {
                self.end_commit_with_reply_evidence(&commit_id, action, message)
            }
        };
        let operation_result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| operation(self)));
        match operation_result {
            Err(panic) => {
                if let Err(rollback_error) = finish(CmaDrop, "") {
                    return Err(anyhow::Error::new(IpcOutcomeUnknown {
                        command: "EndCommit".to_string(),
                        reason: format!("commit {commit_id}: batch panicked and rollback failed ({rollback_error:#})"),
                    }));
                }
                std::panic::resume_unwind(panic)
            }
            Ok(Ok(value)) => {
                if let Err(commit_error) = finish(CmaCommit, description) {
                    if commit_error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
                        return Err(commit_error).context(format!(
                            "publish outcome unknown for commit {commit_id}; no blind rollback attempted"
                        ));
                    }
                    let rollback_error = finish(CmaDrop, "").err();
                    if let Some(rollback_error) = rollback_error {
                        return Err(commit_error.context(IpcOutcomeUnknown {
                            command: "EndCommit".to_string(),
                            reason: format!("commit {commit_id}: publish failed; rollback also failed ({rollback_error:#})"),
                        }));
                    }
                    return Err(commit_error)
                        .context("failed to publish KiCad commit; changes dropped");
                }
                Ok(value)
            }
            Ok(Err(operation_error)) => {
                if operation_error.downcast_ref::<LateReply>().is_some() {
                    return match self.recover_late_batch(&commit_id, checked) {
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
                let drop_reply = finish(CmaDrop, "");
                let exact_type = match drop_reply {
                    Ok(exact_type) => exact_type,
                    Err(rollback_error) => return Err(operation_error.context(IpcOutcomeUnknown {
                        command: "EndCommit".to_string(),
                        reason: format!("commit {commit_id}: operation failed; rollback also failed ({rollback_error:#})"),
                    })),
                };
                if operation_error.downcast_ref::<ItemRejection>().is_some() {
                    if !exact_type {
                        return Err(operation_error.context(IpcOutcomeUnknown {
                            command: "EndCommit".into(),
                            reason: format!(
                                "commit {commit_id}: drop reply did not carry an EndCommitResponse"
                            ),
                        }));
                    }
                    return Err(operation_error).context(ItemRejectionDropped { commit_id });
                }
                Err(operation_error).context("KiCad batch failed; changes dropped")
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
