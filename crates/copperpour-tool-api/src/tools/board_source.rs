//! Choosing between the board KiCad holds live and the last saved file.
//!
//! Read-only tools used to make that choice each in their own way — some asked
//! IPC, some parsed the file, and nothing in the answer said which (#542). This
//! is the one seam they ask instead, so exact-board targeting, IPC failure
//! classification, the staleness policy and the provenance vocabulary have a
//! single definition rather than a copy per handler (#574).
//!
//! The rule the seam exists to keep: once KiCad has positively identified the
//! requested board as live, a failed query is returned as a failure. It never
//! becomes a successful answer read off a file that may be older than the
//! editor's unsaved state.

use std::path::Path;

use copperpour_sexp::paths::display_path;
use serde_json::{Value, json};

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::live_board::{self, LiveBoard};
use crate::tools::{ContextFlavor, ToolContext, invalid_arg, ipc_target_error_result};

/// Which board state a read-only tool should answer about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BoardSource {
    /// Prefer the exact live board; answer from the saved file only when the
    /// response can say truthfully why no live observation was used.
    #[default]
    Auto,
    /// Require the exact board to be open in a reachable KiCad.
    Live,
    /// Deliberately inspect the last saved file, disclosing that unsaved
    /// editor state is excluded.
    Saved,
}

impl BoardSource {
    /// Read the selector from tool arguments.
    ///
    /// The advertised schema refuses an unknown value before dispatch; this
    /// keeps the same refusal for the direct handler calls the tests make.
    pub fn from_args(args: &Value) -> Result<Self, CallToolResult> {
        // The name is written out rather than held in a constant: the
        // schema-parameter guard reads handler bodies for the literal, and a
        // parameter it cannot see read is a parameter it reports as ignored.
        match args.get("board_source") {
            None | Some(Value::Null) => Ok(Self::Auto),
            Some(Value::String(value)) => match value.as_str() {
                "auto" => Ok(Self::Auto),
                "live" => Ok(Self::Live),
                "saved" => Ok(Self::Saved),
                other => Err(invalid_arg(
                    "board_source",
                    format!("must be 'auto', 'live' or 'saved'; got '{other}'"),
                )),
            },
            Some(_) => Err(invalid_arg(
                "board_source",
                "must be a string: 'auto', 'live' or 'saved'",
            )),
        }
    }
}

/// The `board_source` property an eligible reader advertises.
pub fn board_source_schema() -> Value {
    json!({
        "type": "string",
        "enum": ["auto", "live", "saved"],
        "default": "auto",
        "description": "Which board state to answer about. 'auto' (default) uses the \
                        exact board open in KiCad and falls back to the saved file only \
                        when it can say why; 'live' fails unless that board is open in a \
                        reachable KiCad; 'saved' inspects the last saved file and reports \
                        that unsaved editor changes are excluded."
    })
}

// ─── Provenance vocabulary ───────────────────────────────────────────────────

/// A domain answered from the live board over KiCad's IPC API.
pub const FROM_IPC: &str = "ipc";
/// A domain answered from the `.kicad_pcb` file as last saved.
pub const FROM_SAVED_BOARD: &str = "saved_board";
/// A domain answered from `.kicad_sch` schematic files as last saved.
pub const FROM_SAVED_SCHEMATIC: &str = "saved_schematic";
/// A domain answered from the `.kicad_pro` project file.
pub const FROM_PROJECT_FILE: &str = "project_file";
/// A domain answered from the sibling `.kicad_dru` custom rules file.
pub const FROM_CUSTOM_RULES_FILE: &str = "custom_rules_file";
/// A domain produced by running `kicad-cli` against the saved board file.
pub const FROM_KICAD_CLI: &str = "kicad_cli";
/// A domain computed from other reported domains rather than observed.
pub const FROM_DERIVED: &str = "derived";
/// A domain supplied directly by a tool argument rather than read from disk or IPC.
pub const FROM_ARGUMENT: &str = "argument";
/// A domain no reachable source could answer.
pub const FROM_UNAVAILABLE: &str = "unavailable";

/// Why a read answered from the saved board file rather than a live editor.
#[derive(Debug, Clone)]
pub struct SavedBoard {
    reason: &'static str,
    detail: String,
}

impl SavedBoard {
    /// The machine-readable reason in prose, for the tools that carry a note.
    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Observed provenance for an answer read off the saved file.
    pub fn evidence(&self) -> Value {
        json!({
            "board_state": FROM_SAVED_BOARD,
            "excludes_unsaved_editor_state": true,
            "reason": self.reason,
            "detail": self.detail,
        })
    }

    /// Observed provenance for a `.kicad_pro` answer read off disk.
    ///
    /// Keeps any board-lock or session reason already recorded; when no board
    /// lock was found for an unreachable, unserved, or `board_not_open_in_kicad`
    /// fallback, checks the sibling `.kicad_pro` lock so an open Eeschema
    /// session is disclosed too.
    pub fn project_evidence(&self, board_path: &Path) -> Value {
        let base = match self.reason {
            "kicad_ipc_unreachable"
            | "no_pcb_editor_at_endpoint"
            | "open_documents_unimplemented_at_endpoint"
            | "board_not_open_in_kicad" => Some(self.reason),
            _ => None,
        };
        let (reason, detail) = match base {
            Some(base) => {
                let lock = live_board::project_lock(&board_path.with_extension("kicad_pro"));
                if matches!(lock, live_board::EditorLock::Absent) {
                    (self.reason, self.detail.clone())
                } else {
                    let observed = self
                        .detail
                        .strip_suffix(", and no exact-board sibling lock was present.")
                        .or_else(|| {
                            self.detail
                                .strip_suffix(", so it holds no unsaved state for it.")
                        })
                        .unwrap_or(&self.detail);
                    let upgraded = no_live_board(lock, base, observed);
                    (upgraded.reason, upgraded.detail)
                }
            }
            None => (self.reason, self.detail.clone()),
        };
        json!({
            "board_state": FROM_PROJECT_FILE,
            "excludes_unsaved_editor_state": true,
            "reason": reason,
            "detail": detail,
        })
    }
}

/// The two provenance keys every consumer reports, built in one place so the
/// contract is structural rather than a convention each handler re-spells.
/// `sources` names the origin of each domain of the answer; `evidence` is the
/// board observation behind it.
pub fn provenance(body: &mut Value, sources: Value, evidence: Value) {
    body["sources"] = sources;
    body["source_evidence"] = evidence;
}

/// Observed provenance for an answer KiCad gave for the exact requested board.
pub fn live_evidence() -> Value {
    json!({
        "board_state": FROM_IPC,
        "excludes_unsaved_editor_state": false,
        "reason": Value::Null,
        "detail": "KiCad answered for the exact requested board over its IPC API.",
    })
}

/// Observed provenance when KiCad holds the exact requested board but does not
/// implement the live IPC command, so `board_source='auto'` fell back to disk.
pub fn unsupported_live_evidence(board_state: &'static str, detail: impl Into<String>) -> Value {
    json!({
        "board_state": board_state,
        "excludes_unsaved_editor_state": true,
        "reason": "live_capability_unsupported",
        "detail": detail.into(),
    })
}

/// Observed provenance for a saved-snapshot tool that reads `.kicad_pcb`
/// (and/or runs `kicad-cli` against it) without consulting KiCad IPC.
pub fn saved_snapshot_evidence(ctx: &ToolContext<impl ContextFlavor>, board_path: &Path) -> Value {
    saved_file_evidence(
        ctx,
        board_path,
        FROM_SAVED_BOARD,
        live_board::editor_lock(board_path),
    )
}

/// Observed provenance for a saved-snapshot tool that reads only the sibling
/// `.kicad_pro` project file without consulting KiCad IPC.
pub fn saved_project_evidence(ctx: &ToolContext<impl ContextFlavor>, board_path: &Path) -> Value {
    let lock = board_or_project_lock(board_path);
    saved_file_evidence(ctx, board_path, FROM_PROJECT_FILE, lock)
}

/// [`saved_snapshot_evidence`] for an answer that also reads the sibling
/// `.kicad_pro`, so the project lock counts as well.
pub fn saved_board_and_project_evidence(
    ctx: &ToolContext<impl ContextFlavor>,
    board_path: &Path,
) -> Value {
    let lock = board_or_project_lock(board_path);
    saved_file_evidence(ctx, board_path, FROM_SAVED_BOARD, lock)
}

fn board_or_project_lock(board_path: &Path) -> live_board::EditorLock {
    match live_board::editor_lock(board_path) {
        live_board::EditorLock::Absent => {
            live_board::project_lock(&board_path.with_extension("kicad_pro"))
        }
        other => other,
    }
}

/// Observed provenance when a board path was supplied to a saved-snapshot
/// workflow, but neither the board file nor CLI DRC could be read.
pub fn saved_board_unavailable_evidence(
    ctx: &ToolContext<impl ContextFlavor>,
    board_path: &Path,
) -> Value {
    saved_file_evidence(
        ctx,
        board_path,
        FROM_UNAVAILABLE,
        live_board::editor_lock(board_path),
    )
}

/// Observed provenance for a saved-snapshot tool that reads only a saved
/// `.kicad_sch` schematic file without consulting KiCad IPC.
pub fn saved_schematic_evidence(schematic_path: &Path) -> Value {
    saved_lock_evidence(
        FROM_SAVED_SCHEMATIC,
        live_board::editor_lock(schematic_path),
    )
}

/// Per-domain provenance for the saved `.kicad_sch` input of a mixed-source
/// tool whose top-level `source_evidence` describes the board domain.
pub fn saved_schematic_domain_evidence(schematic_path: &Path) -> Value {
    let (reason, detail) = saved_lock_fields(live_board::editor_lock(schematic_path));
    json!({
        "schematic_state": FROM_SAVED_SCHEMATIC,
        "excludes_unsaved_editor_state": true,
        "reason": reason,
        "detail": detail,
    })
}

/// Attach per-domain `schematic` provenance to a board `source_evidence`
/// object when the tool also read a saved `.kicad_sch` file on disk.
pub fn with_saved_schematic_evidence(mut evidence: Value, schematic_path: Option<&Path>) -> Value {
    if let Some(path) = schematic_path {
        evidence["schematic"] = saved_schematic_domain_evidence(path);
    }
    evidence
}

/// Observed provenance for a mixed review run when no board path was supplied.
pub fn schematic_only_evidence() -> Value {
    json!({
        "board_state": Value::Null,
        "excludes_unsaved_editor_state": true,
        "reason": "no_board_supplied",
        "detail": "No board path was supplied; only the saved schematic files on disk were \
                   inspected and any unsaved editor changes are excluded.",
    })
}

/// Build saved-snapshot provenance without touching KiCad IPC. Reports whether
/// this server session previously saw the board live or whether an exact-board
/// sibling lock file is present on disk.
fn saved_file_evidence(
    ctx: &ToolContext<impl ContextFlavor>,
    board_path: &Path,
    board_state: &'static str,
    lock: live_board::EditorLock,
) -> Value {
    if ctx.board_session.was_observed_live(board_path) {
        return json!({
            "board_state": board_state,
            "excludes_unsaved_editor_state": true,
            "reason": "saved_snapshot_only_after_live_observation",
            "detail": "This tool inspects the saved files on disk without consulting KiCad IPC. Copperpour \
                       observed this board live in KiCad during this server session, so unsaved editor \
                       changes are excluded.",
        });
    }
    saved_lock_evidence(board_state, lock)
}

fn saved_lock_fields(lock: live_board::EditorLock) -> (&'static str, String) {
    match lock {
        live_board::EditorLock::Absent => (
            "saved_snapshot_only",
            "This tool inspects the saved files on disk without consulting KiCad IPC; any \
             unsaved editor changes are excluded."
                .to_string(),
        ),
        live_board::EditorLock::Present(path) => (
            "saved_snapshot_only_with_editor_lock",
            format!(
                "This tool inspects the saved files on disk without consulting KiCad IPC, and \
                 the sibling lock '{}' is present; any unsaved editor changes are excluded.",
                display_path(&path)
            ),
        ),
        live_board::EditorLock::Unreadable(path, error) => (
            "saved_snapshot_only_with_uninspectable_lock",
            format!(
                "This tool inspects the saved files on disk without consulting KiCad IPC, and \
                 the sibling lock '{}' could not be inspected ({error}); any unsaved editor \
                 changes are excluded.",
                display_path(&path)
            ),
        ),
    }
}

fn saved_lock_evidence(board_state: &'static str, lock: live_board::EditorLock) -> Value {
    let (reason, detail) = saved_lock_fields(lock);
    json!({
        "board_state": board_state,
        "excludes_unsaved_editor_state": true,
        "reason": reason,
        "detail": detail,
    })
}

// ─── The seam ────────────────────────────────────────────────────────────────

/// What a board read may answer with.
pub enum BoardRead<T> {
    /// KiCad answered for the exact requested board.
    Live(T),
    /// The saved file is what the caller gets, and why.
    Saved(SavedBoard),
    /// Neither source may be reported; hand this structured refusal back.
    Refused(CallToolResult),
}

/// Run `f` against the exact live board, deciding what the caller may report.
///
/// `f` receives the document KiCad resolved for the requested board, so a
/// consumer cannot address the wrong one. `what` names the read in refusals,
/// e.g. `"layer list"`.
pub async fn read_board<T, F>(
    ctx: &ToolContext<impl ContextFlavor>,
    board_path: &Path,
    source: BoardSource,
    what: &str,
    f: F,
) -> anyhow::Result<BoardRead<T>>
where
    T: Send + 'static,
    F: FnOnce(
            &copperpour_ipc::client::KiCadIpcClient,
            copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
        ) -> anyhow::Result<T>
        + Send
        + 'static,
{
    if source == BoardSource::Saved {
        return Ok(BoardRead::Saved(explicitly_requested(ctx, board_path)));
    }
    let live_required = source == BoardSource::Live;

    Ok(match live_board::observe(ctx, board_path, f).await? {
        LiveBoard::Answered(value) => BoardRead::Live(value),
        LiveBoard::Uncertain(message) => BoardRead::Refused(super::ipc_uncertain_result(&message)),
        LiveBoard::Malformed(message) => {
            BoardRead::Refused(super::malformed_reply_result(&message))
        }
        LiveBoard::Recovered(message) => BoardRead::Refused(super::ipc_recovered_result(&message)),

        LiveBoard::ItemRejected(failure) => BoardRead::Refused(super::ipc_failure_result(failure)),

        result @ (LiveBoard::Rejected { .. } | LiveBoard::Preflight(_)) => {
            let failure = match result {
                LiveBoard::Rejected { message, status } => {
                    copperpour_ipc::IpcFailure::Rejected { message, status }
                }
                LiveBoard::Preflight(refusal) => copperpour_ipc::IpcFailure::Preflight(refusal),
                _ => unreachable!(),
            };
            let message = failure.message();
            let recovery = super::ipc_recovery::for_ipc_failure(&failure);
            BoardRead::Refused(CallToolResult::error_kind_with_recovery(
                ToolErrorKind::EditorUnavailable {
                    editor: "pcb".to_string(),
                    reason: message.to_owned(),
                },
                format!(
                    "Could not complete the live {what} for this board: {message}. Copperpour did not \
                     substitute the saved board file, which may be older than the editor's state. \
                     Retry, or ask for board_source='saved' to inspect the last saved snapshot."
                ),
                recovery,
            ))
        }

        // KiCad answered and proved it holds no unsaved state for this board.
        // Under `live` that is the established wrong-document refusal, which
        // names the boards KiCad does hold — strictly more than "unavailable".
        LiveBoard::NotOpen { error, .. } if live_required => {
            BoardRead::Refused(ipc_target_error_result(&error))
        }
        LiveBoard::NotOpen { message, .. } => BoardRead::Saved(SavedBoard {
            reason: "board_not_open_in_kicad",
            detail: format!(
                "KiCad is reachable and {message}, so it holds no unsaved state for it."
            ),
        }),

        // KiCad's answer does not name one board, and a saved file is not the
        // missing half of it.
        LiveBoard::Unresolved(error) => BoardRead::Refused(ipc_target_error_result(&error)),

        LiveBoard::NeverReached {
            reason,
            message,
            candidates,
        } if live_required => BoardRead::Refused(not_live_enough(
            what,
            &message,
            super::ipc_recovery::for_unreachable(reason, None, &candidates, &message),
        )),
        LiveBoard::NeverReached { .. } => BoardRead::Saved(no_live_board(
            live_board::editor_lock(board_path),
            "kicad_ipc_unreachable",
            "KiCad IPC is unreachable",
        )),

        // KiCad is up and served no board at this endpoint, so nothing was
        // identified and no editor was proven to hold state the file is behind.
        // #574's rule is scoped to "once the exact board has been positively
        // identified as live" — this is before that, and refusing here would
        // take the default answer away from every user sitting in the project
        // manager with no board open.
        //
        // A board this session *did* see live is the exception: whatever the
        // endpoint answers now, that editor is no longer reachable and the
        // saved file may be older than what it held.
        LiveBoard::Unserved {
            absence,
            observed_live,
            ..
        } if observed_live => BoardRead::Refused(lost_live_board(
            board_path,
            &format!(
                "Copperpour previously reached KiCad with this board open, and KiCad now {}.",
                absence.observed()
            ),
        )),
        LiveBoard::Unserved {
            absence, message, ..
        } if live_required => BoardRead::Refused(not_live_enough(
            what,
            &message,
            super::ipc_recovery::for_board_editor_absence(absence, &message),
        )),
        LiveBoard::Unserved { absence, .. } => BoardRead::Saved(no_live_board(
            live_board::editor_lock(board_path),
            absence.reason_code(),
            &format!("KiCad is running but {}", absence.observed()),
        )),

        LiveBoard::LostAfterObservation { situation, .. } => {
            BoardRead::Refused(lost_live_board(board_path, situation))
        }
    })
}

/// `board_source='live'` was asked for and this board is not it.
fn not_live_enough(
    what: &str,
    observed: impl std::fmt::Display,
    recovery: crate::mcp::error::RecoveryGuidance,
) -> CallToolResult {
    CallToolResult::error_kind_with_recovery(
        ToolErrorKind::EditorUnavailable {
            editor: "pcb".to_string(),
            reason: observed.to_string(),
        },
        format!(
            "board_source='live' requires the exact board open in a reachable KiCad, and the \
             {what} did not reach one: {observed}. Open the board with the KiCad IPC API \
             enabled, or ask for board_source='saved'."
        ),
        recovery,
    )
}

/// The caller asked for the saved file by name. KiCad is not consulted, so the
/// disclosure is all the freshness evidence there is — and it is stronger when
/// this server has watched KiCad hold the board.
fn explicitly_requested(ctx: &ToolContext<impl ContextFlavor>, board_path: &Path) -> SavedBoard {
    if ctx.board_session.was_observed_live(board_path) {
        SavedBoard {
            reason: "explicitly_requested_after_live_observation",
            detail: "board_source='saved' was requested. Copperpour observed this board live in \
                     KiCad during this server session, so the saved file may be older than that \
                     editor's state."
                .to_string(),
        }
    } else {
        SavedBoard {
            reason: "explicitly_requested",
            detail: "board_source='saved' was requested, so KiCad was not consulted and any \
                     unsaved editor changes are excluded."
                .to_string(),
        }
    }
}

/// IPC never reached a KiCad. A sibling editor lock does not prove an editor
/// still owns newer state, but it is the only evidence there is that one might,
/// so it is disclosed rather than folded into the plain unreachable answer.
/// No live board was observed, and that is not itself suspicious — `base`
/// names why, in a machine-readable code and the prose that opens the detail.
///
/// A KiCad this process cannot see is invisible whether its transport is down
/// or its endpoint serves no board editor; a standalone pcbnew on its own
/// socket looks the same from here. The sibling lock is the only evidence
/// either way, so both go through this and report it in `reason`.
fn no_live_board(lock: live_board::EditorLock, base: &'static str, observed: &str) -> SavedBoard {
    match lock {
        live_board::EditorLock::Absent => SavedBoard {
            reason: base,
            detail: format!("{observed}, and no exact-board sibling lock was present."),
        },
        live_board::EditorLock::Present(path) => SavedBoard {
            reason: with_lock_suffix(base, "_with_editor_lock"),
            detail: format!(
                "{observed}, and the sibling lock '{}' is present; its contents cannot prove \
                 whether an editor still holds newer unsaved state.",
                display_path(&path)
            ),
        },
        // An inspection that failed is not an absence, and saying "no lock was
        // present" would be the one reading the write gate refuses to make.
        live_board::EditorLock::Unreadable(path, error) => SavedBoard {
            reason: with_lock_suffix(base, "_with_uninspectable_lock"),
            detail: format!(
                "{observed}, and the sibling lock '{}' could not be inspected ({error}), so its \
                 absence cannot be established.",
                display_path(&path)
            ),
        },
    }
}

/// The lock-qualified reason codes, resolved to `&'static str` so the whole
/// vocabulary stays a closed set a client can match on rather than a string
/// this function happens to build.
fn with_lock_suffix(base: &'static str, suffix: &'static str) -> &'static str {
    match (base, suffix) {
        ("kicad_ipc_unreachable", "_with_editor_lock") => "kicad_ipc_unreachable_with_editor_lock",
        ("kicad_ipc_unreachable", _) => "kicad_ipc_unreachable_with_uninspectable_lock",
        ("no_pcb_editor_at_endpoint", "_with_editor_lock") => {
            "no_pcb_editor_at_endpoint_with_editor_lock"
        }
        ("no_pcb_editor_at_endpoint", _) => "no_pcb_editor_at_endpoint_with_uninspectable_lock",
        ("open_documents_unimplemented_at_endpoint", "_with_editor_lock") => {
            "open_documents_unimplemented_at_endpoint_with_editor_lock"
        }
        ("open_documents_unimplemented_at_endpoint", _) => {
            "open_documents_unimplemented_at_endpoint_with_uninspectable_lock"
        }
        ("board_not_open_in_kicad", "_with_editor_lock") => {
            "board_not_open_in_kicad_with_editor_lock"
        }
        ("board_not_open_in_kicad", _) => "board_not_open_in_kicad_with_uninspectable_lock",
        (other, _) => other,
    }
}

/// A board this server watched KiCad hold is not safely answered from its file.
fn lost_live_board(board_path: &Path, situation: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::UnsafeFileFallback {
            path: board_path.display().to_string(),
            reason: live_board::PREVIOUSLY_OBSERVED_LIVE.to_string(),
        },
        format!(
            "{situation} The saved board file may be older than the editor state that was lost, \
             so Copperpour did not report it as current and did not read it as this board's live \
             state. Reopen the board in KiCad, or ask for board_source='saved' to inspect the \
             last saved snapshot with its freshness limitation stated."
        ),
    )
}

/// Validate the executable board-access inventory for a slice of registered
/// tools. Returns one diagnostic message per violation; an empty vector means
/// every tool satisfies the Stage 1 board-source inventory contract (#58):
///
/// 1. Tool names are unique across the inventory.
/// 2. Every tool accepting `board` declares a non-[`BoardAccess::None`] class.
/// 3. No tool without a `board` parameter declares a non-[`BoardAccess::None`]
///    class.
/// 4. Any tool advertising `board_source` is read-only
///    ([`call_tool_policy::READ_ONLY_TOOLS`]), has a selector-eligible
///    [`BoardAccess`] (`LivePreferredWithFallback` or `MixedSource`), and
///    exposes the canonical [`board_source_schema`].
/// 5. Any tool advertising `sync_live_board` is classified as
///    [`BoardAccess::CliSaved`].
/// 6. `SavedSnapshot` contains only read-only tools, while `ClosedBoardOnly`
///    and `ApplyModeDependent` contain only non-read-only tools, preventing a
///    mutating tool from being misclassified into a read-only snapshot class.
/// 7. Every read-only tool with a selector-eligible [`BoardAccess`]
///    (`LivePreferredWithFallback` or `MixedSource`) advertises the canonical
///    `board_source` selector.
#[cfg(any(test, feature = "test-support"))]
pub fn validate_board_access_inventory(
    tools: &[crate::tools::ToolDef<impl ContextFlavor>],
) -> Vec<String> {
    use crate::router::call_tool_policy;
    use crate::tools::BoardAccess;
    use std::collections::BTreeSet;

    let canonical_selector = board_source_schema();
    let mut seen_names = BTreeSet::new();
    let mut violations = Vec::new();

    for tool in tools {
        if !seen_names.insert(tool.name) {
            violations.push(format!(
                "{}: duplicate tool name in board-access inventory",
                tool.name
            ));
        }

        let accepts_board = tool.accepts_board_arg();
        let has_class = tool.board_access != BoardAccess::None;
        let is_read_only = call_tool_policy::READ_ONLY_TOOLS.contains(&tool.name);

        if accepts_board && !has_class {
            violations.push(format!(
                "{}: accepts 'board' but has BoardAccess::None (unclassified)",
                tool.name
            ));
        }
        if !accepts_board && has_class {
            violations.push(format!(
                "{}: declares BoardAccess::{:?} without a 'board' parameter",
                tool.name, tool.board_access
            ));
        }
        if tool.advertises_board_source() {
            if !tool.board_access.supports_board_source_selector() {
                violations.push(format!(
                    "{}: advertises 'board_source' with ineligible BoardAccess::{:?}",
                    tool.name, tool.board_access
                ));
            }
            if !is_read_only {
                violations.push(format!(
                    "{}: advertises 'board_source' but is not in call_tool_policy::READ_ONLY_TOOLS",
                    tool.name
                ));
            }
            if tool.input_schema.pointer("/properties/board_source") != Some(&canonical_selector) {
                violations.push(format!(
                    "{}: advertises non-canonical 'board_source' schema",
                    tool.name
                ));
            }
        }
        if tool.advertises_sync_live_board() && tool.board_access != BoardAccess::CliSaved {
            violations.push(format!(
                "{}: advertises 'sync_live_board' with BoardAccess::{:?} instead of CliSaved",
                tool.name, tool.board_access
            ));
        }
        if tool.board_access == BoardAccess::SavedSnapshot && !is_read_only {
            violations.push(format!(
                "{}: declares BoardAccess::SavedSnapshot but is not in call_tool_policy::READ_ONLY_TOOLS",
                tool.name
            ));
        }
        if tool.board_access.supports_board_source_selector()
            && is_read_only
            && !tool.advertises_board_source()
        {
            violations.push(format!(
                "{}: read-only BoardAccess::{:?} tool does not advertise 'board_source'",
                tool.name, tool.board_access
            ));
        }
        if matches!(
            tool.board_access,
            BoardAccess::ClosedBoardOnly | BoardAccess::ApplyModeDependent
        ) && is_read_only
        {
            violations.push(format!(
                "{}: declares mutating BoardAccess::{:?} but is listed in call_tool_policy::READ_ONLY_TOOLS",
                tool.name, tool.board_access
            ));
        }
    }

    violations
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{BoardAccess, ToolDef};
    use serde_json::json;

    fn dummy_tool(name: &'static str, schema: Value, board_access: BoardAccess) -> ToolDef {
        ToolDef::new(
            name,
            "synthetic inventory check tool",
            schema,
            std::sync::Arc::new(|_, _| Box::pin(async { Ok(CallToolResult::text("{}")) })),
        )
        .with_board_access(board_access)
    }

    #[test]
    fn inventory_validator_catches_each_contract_violation() {
        let unclassified = dummy_tool(
            "synthetic_unclassified",
            json!({
                "type": "object",
                "properties": { "board": { "type": "string" } }
            }),
            BoardAccess::None,
        );
        let violations = validate_board_access_inventory(&[unclassified]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].contains("BoardAccess::None"),
            "{violations:?}"
        );

        let non_board_classified = dummy_tool(
            "audit_manufacturing",
            json!({
                "type": "object",
                "properties": { "schematic": { "type": "string" } }
            }),
            BoardAccess::SavedSnapshot,
        );
        let violations = validate_board_access_inventory(&[non_board_classified]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].contains("without a 'board' parameter"),
            "{violations:?}"
        );

        // Read-only tool with canonical selector but ineligible class (LiveOnly).
        let ineligible_selector = dummy_tool(
            "get_component_list",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "board_source": board_source_schema()
                }
            }),
            BoardAccess::LiveOnly,
        );
        let violations = validate_board_access_inventory(&[ineligible_selector]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].contains("ineligible BoardAccess::LiveOnly"),
            "{violations:?}"
        );

        // Mutating tool (not in READ_ONLY_TOOLS) advertising board_source.
        let mutating_selector = dummy_tool(
            "place_component",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "board_source": board_source_schema()
                }
            }),
            BoardAccess::LivePreferredWithFallback,
        );
        let violations = validate_board_access_inventory(&[mutating_selector]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains("READ_ONLY_TOOLS"), "{violations:?}");

        // Read-only eligible tool with non-canonical board_source schema.
        let drifted_selector = dummy_tool(
            "get_board_extents",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "board_source": { "type": "string", "enum": ["auto", "live"] }
                }
            }),
            BoardAccess::LivePreferredWithFallback,
        );
        let violations = validate_board_access_inventory(&[drifted_selector]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(
            violations[0].contains("non-canonical 'board_source'"),
            "{violations:?}"
        );

        // sync_live_board tool not classified as CliSaved.
        let bad_sync = dummy_tool(
            "run_drc",
            json!({
                "type": "object",
                "properties": {
                    "board": { "type": "string" },
                    "sync_live_board": { "type": "boolean" }
                }
            }),
            BoardAccess::LiveOnly,
        );
        let violations = validate_board_access_inventory(&[bad_sync]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains("sync_live_board"), "{violations:?}");

        // Duplicate tool name across the inventory.
        let dup_a = dummy_tool(
            "audit_manufacturing",
            json!({
                "type": "object",
                "properties": { "board": { "type": "string" } }
            }),
            BoardAccess::SavedSnapshot,
        );
        let dup_b = dummy_tool(
            "audit_manufacturing",
            json!({
                "type": "object",
                "properties": { "board": { "type": "string" } }
            }),
            BoardAccess::SavedSnapshot,
        );
        let violations = validate_board_access_inventory(&[dup_a, dup_b]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains("duplicate"), "{violations:?}");

        // Mutating tool classified as SavedSnapshot.
        let mutator_as_saved = dummy_tool(
            "place_component",
            json!({
                "type": "object",
                "properties": { "board": { "type": "string" } }
            }),
            BoardAccess::SavedSnapshot,
        );
        let violations = validate_board_access_inventory(&[mutator_as_saved]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].contains("SavedSnapshot"), "{violations:?}");

        // Read-only selector-eligible tools (LivePreferredWithFallback and MixedSource)
        // missing board_source.
        for (name, access) in [
            ("get_board_extents", BoardAccess::LivePreferredWithFallback),
            ("get_placement_overview", BoardAccess::MixedSource),
        ] {
            let missing_selector = dummy_tool(
                name,
                json!({
                    "type": "object",
                    "properties": { "board": { "type": "string" } }
                }),
                access,
            );
            let violations = validate_board_access_inventory(&[missing_selector]);
            assert_eq!(violations.len(), 1, "{name}: {violations:?}");
            assert!(
                violations[0].contains("does not advertise 'board_source'"),
                "{name}: {violations:?}"
            );
        }

        // Read-only tool classified as ClosedBoardOnly or ApplyModeDependent.
        for access in [
            BoardAccess::ClosedBoardOnly,
            BoardAccess::ApplyModeDependent,
        ] {
            let reader_as_mutator = dummy_tool(
                "audit_manufacturing",
                json!({
                    "type": "object",
                    "properties": { "board": { "type": "string" } }
                }),
                access,
            );
            let violations = validate_board_access_inventory(&[reader_as_mutator]);
            assert_eq!(violations.len(), 1, "{violations:?}");
            assert!(
                violations[0].contains("mutating BoardAccess::"),
                "{violations:?}"
            );
        }
    }

    #[test]
    fn every_board_access_variant_has_a_distinct_snake_case_name() {
        let variants = [
            (BoardAccess::None, "none"),
            (BoardAccess::LiveOnly, "live_only"),
            (
                BoardAccess::LivePreferredWithFallback,
                "live_preferred_with_fallback",
            ),
            (BoardAccess::SavedSnapshot, "saved_snapshot"),
            (BoardAccess::CliSaved, "cli_saved"),
            (BoardAccess::MixedSource, "mixed_source"),
            (BoardAccess::ClosedBoardOnly, "closed_board_only"),
            (BoardAccess::ApplyModeDependent, "apply_mode_dependent"),
            (BoardAccess::EditorLifecycle, "editor_lifecycle"),
            (BoardAccess::Unsupported, "unsupported"),
        ];
        for (variant, expected) in variants {
            assert_eq!(variant.as_str(), expected);
        }
    }

    /// Windows resolves a network share's lock path to `\\?\UNC\…`. The
    /// detail names it as `\\server\share\…`, the form a user can paste
    /// back (#673).
    #[test]
    fn a_lock_detail_names_the_lock_without_the_verbatim_prefix() {
        let lock = std::path::PathBuf::from(r"\\?\UNC\server\share\proj\~board.kicad_pcb.lck");
        let denied = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied");

        for observed in [
            live_board::EditorLock::Present(lock.clone()),
            live_board::EditorLock::Unreadable(lock.clone(), denied()),
        ] {
            let saved = no_live_board(
                observed,
                "kicad_ipc_unreachable",
                "KiCad IPC is unreachable",
            );
            assert!(
                saved
                    .detail
                    .contains(r"'\\server\share\proj\~board.kicad_pcb.lck'"),
                "{}",
                saved.detail
            );
            assert!(!saved.detail.contains(r"\\?\"), "{}", saved.detail);
        }
    }

    #[test]
    fn an_absent_selector_is_auto() {
        assert_eq!(
            BoardSource::from_args(&json!({})).unwrap(),
            BoardSource::Auto
        );
        assert_eq!(
            BoardSource::from_args(&json!({ "board_source": null })).unwrap(),
            BoardSource::Auto
        );
    }

    #[test]
    fn each_named_mode_parses() {
        for (value, expected) in [
            ("auto", BoardSource::Auto),
            ("live", BoardSource::Live),
            ("saved", BoardSource::Saved),
        ] {
            assert_eq!(
                BoardSource::from_args(&json!({ "board_source": value })).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn an_unknown_or_mistyped_mode_is_an_argument_error() {
        for value in [json!("ipc"), json!("file"), json!(true), json!(3)] {
            let refusal = BoardSource::from_args(&json!({ "board_source": value }))
                .expect_err("an unknown mode must be refused");
            assert!(refusal.is_error);
            assert_eq!(
                crate::mcp::error::extract_error_kind(&refusal).as_deref(),
                Some("invalid_argument")
            );
        }
    }

    /// The schema is what refuses a bad value before dispatch, so it must
    /// accept exactly the three the reader does.
    #[test]
    fn the_advertised_schema_lists_the_modes_the_reader_accepts() {
        let schema = board_source_schema();
        let advertised: Vec<&str> = schema["enum"]
            .as_array()
            .expect("an enum")
            .iter()
            .map(|value| value.as_str().expect("a string"))
            .collect();
        assert_eq!(advertised, ["auto", "live", "saved"]);
        assert_eq!(schema["default"], json!("auto"));
        for mode in advertised {
            assert!(BoardSource::from_args(&json!({ "board_source": mode })).is_ok());
        }
    }

    #[test]
    fn live_and_saved_evidence_disagree_about_unsaved_state() {
        let live = live_evidence();
        assert_eq!(live["board_state"], json!(FROM_IPC));
        assert_eq!(live["excludes_unsaved_editor_state"], json!(false));

        let saved = SavedBoard {
            reason: "kicad_ipc_unreachable",
            detail: "unreachable".to_string(),
        }
        .evidence();
        assert_eq!(saved["board_state"], json!(FROM_SAVED_BOARD));
        assert_eq!(saved["excludes_unsaved_editor_state"], json!(true));
        assert_eq!(saved["reason"], json!("kicad_ipc_unreachable"));
    }

    #[test]
    fn saved_file_evidence_discloses_uninspectable_lock() {
        let ctx = ToolContext::<crate::tools::Standalone>::new(
            crate::tools::ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::empty()),
        );
        let board = Path::new("/tmp/board.kicad_pcb");
        let lock_path = std::path::PathBuf::from("/tmp/~board.kicad_pcb.lck");
        let evidence = saved_file_evidence(
            &ctx,
            board,
            FROM_SAVED_BOARD,
            live_board::EditorLock::Unreadable(
                lock_path,
                std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied"),
            ),
        );
        assert_eq!(evidence["board_state"], json!(FROM_SAVED_BOARD));
        assert_eq!(evidence["excludes_unsaved_editor_state"], json!(true));
        assert_eq!(
            evidence["reason"],
            json!("saved_snapshot_only_with_uninspectable_lock")
        );
        assert!(
            evidence["detail"]
                .as_str()
                .unwrap()
                .contains("permission denied"),
            "{evidence}"
        );
    }

    #[test]
    fn project_evidence_upgrades_bare_fallback_reasons_with_project_lock() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, "").unwrap();

        for (base, detail) in [
            (
                "kicad_ipc_unreachable",
                "KiCad status, and no exact-board sibling lock was present.",
            ),
            (
                "no_pcb_editor_at_endpoint",
                "KiCad status, and no exact-board sibling lock was present.",
            ),
            (
                "open_documents_unimplemented_at_endpoint",
                "KiCad status, and no exact-board sibling lock was present.",
            ),
            (
                "board_not_open_in_kicad",
                "KiCad is reachable and board is not open, so it holds no unsaved state for it.",
            ),
        ] {
            let saved = SavedBoard {
                reason: base,
                detail: detail.into(),
            };
            let absent = saved.project_evidence(&board);
            assert_eq!(absent["board_state"], json!(FROM_PROJECT_FILE));
            assert_eq!(absent["reason"], json!(base));
            assert_eq!(absent["excludes_unsaved_editor_state"], json!(true));
            assert_eq!(absent["detail"], json!(detail));
        }

        let pro_lock =
            copperpour_sexp::writer::kicad_project_lock_path(&board.with_extension("kicad_pro"))
                .unwrap();
        std::fs::write(&pro_lock, "locked").unwrap();
        for (base, detail) in [
            (
                "kicad_ipc_unreachable",
                "KiCad status, and no exact-board sibling lock was present.",
            ),
            (
                "no_pcb_editor_at_endpoint",
                "KiCad status, and no exact-board sibling lock was present.",
            ),
            (
                "open_documents_unimplemented_at_endpoint",
                "KiCad status, and no exact-board sibling lock was present.",
            ),
            (
                "board_not_open_in_kicad",
                "KiCad is reachable and board is not open, so it holds no unsaved state for it.",
            ),
        ] {
            let saved = SavedBoard {
                reason: base,
                detail: detail.into(),
            };
            let locked = saved.project_evidence(&board);
            assert_eq!(locked["board_state"], json!(FROM_PROJECT_FILE));
            assert_eq!(locked["reason"], json!(format!("{base}_with_editor_lock")));
            let locked_detail = locked["detail"].as_str().unwrap();
            assert!(locked_detail.contains("sibling lock"), "{locked}");
            assert!(
                !locked_detail.contains("holds no unsaved state"),
                "{locked}"
            );
            assert!(!locked_detail.contains(".,"), "{locked}");
        }

        let unsupported = unsupported_live_evidence(FROM_PROJECT_FILE, "needs KiCad 11");
        assert_eq!(unsupported["board_state"], json!(FROM_PROJECT_FILE));
        assert_eq!(unsupported["excludes_unsaved_editor_state"], json!(true));
        assert_eq!(unsupported["reason"], json!("live_capability_unsupported"));
        assert_eq!(unsupported["detail"], json!("needs KiCad 11"));
    }
}
