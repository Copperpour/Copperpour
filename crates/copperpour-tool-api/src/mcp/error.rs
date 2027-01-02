//! Structured tool-call error taxonomy.
//!
//! MCP's `CallToolResult` has no top-level `data` field, so structured errors
//! ride inside the text content as JSON, which `CallToolResult::into_response`
//! also serves as `structuredContent` when it is the only block:
//!
//! ```json
//! {
//!   "message": "Tool 'place_component' is in toolset 'pcb_components' …",
//!   "error": {
//!     "kind": "toolset_not_loaded",
//!     "toolset": "pcb_components",
//!     "tool": "place_component"
//!   }
//! }
//! ```
//!
//! Clients that want to branch on error type parse the body and match on
//! `kind`. Plain clients just render the `message` field as text. The observer
//! extracts `kind` from structured errors so the JSONL log uses a stable
//! vocabulary regardless of which handler produced the error.
//!
//! ## Adding a new kind
//!
//! 1. Add a variant to `ToolErrorKind`. Keep field names `snake_case` — they
//!    serialize directly.
//! 2. Add a match arm in `short_code()`.
//! 3. Use `CallToolResult::error_kind(ToolErrorKind::Foo {...}, "message")` in
//!    the handler that produces it.
//! 4. Prefer structured errors for anything the LLM might want to react to
//!    differently (retry, prompt for input). Leave free-text
//!    `CallToolResult::error()` for truly one-off messages.

use super::protocol::{CallToolResult, ToolContent};
use serde::Serialize;

/// Structured error for tool call failures.
///
/// Serializes with `kind` as a stable discriminant — the single field a client
/// or observer needs to match on.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolErrorKind {
    /// The tool exists in the registry but its toolset isn't loaded.
    /// Client recovers in one hop: `load_toolset(toolset)` then retry.
    ToolsetNotLoaded { toolset: String, tool: String },
    /// No tool with this name exists in any registered toolset.
    UnknownTool { tool: String },
    /// `call_tool` may not run this tool. `reason` is `writes_not_enabled` for
    /// a tool that is not on the reviewed read-only list while the server's
    /// `call_tool_allow_writes` is off, and `never_through_call_tool` for a
    /// tool no setting lets it run. The tool itself is still callable
    /// directly, under its own name.
    ToolNotPermitted { tool: String, reason: String },
    /// A required argument is missing or malformed.
    InvalidArgument { field: String, reason: String },
    /// A referenced file or discovery directory doesn't exist or can't be read.
    FileNotFound { path: String, absolute_path: String },
    /// A mutation conflicts with filesystem state, or schematic ownership
    /// cannot be proven uniquely. Paths identify the conflicting evidence.
    /// Also returned when Copperpour's own document lock directory cannot
    /// be prepared — by read-only tools as well as mutations: `paths`
    /// names the lock directory, and the remedy is to fix it or the
    /// `COPPERPOUR_STATE_DIR` it lives under, not to reload (#1395).
    Conflict { paths: Vec<String> },
    /// The write target was not a regular file at the initial check.
    InvalidWriteTarget { path: String, reason: String },
    /// More than one observed object identifies a requested target. Clients
    /// must choose from the returned stable candidates rather than guessing.
    AmbiguousTarget {
        target: String,
        candidates: Vec<String>,
    },
    /// The requested document is not the document set observed in the target
    /// editor, so proceeding would answer about or mutate another file.
    WrongDocument {
        requested: String,
        open_documents: Vec<String>,
    },
    /// No open document belongs to the explicitly requested project.
    WrongProject {
        requested: String,
        open_projects: Vec<String>,
    },
    /// The requested schematic hierarchy instance is not the instance set
    /// observed in the exact live schematic editor context.
    WrongSheetInstance {
        requested: String,
        open_sheet_instances: Vec<String>,
    },
    /// The caller named a target, but its observed editor or document state
    /// no longer agrees with the state required to mutate it safely.
    StaleTarget { target: String, reason: String },
    /// A valid request produced a plan, but applying that plan would be unsafe
    /// or would not improve the requested result. The same reasons are exposed
    /// by dry-run planning so callers can revise the request without guessing.
    PlanBlocked {
        operation: String,
        reasons: Vec<String>,
    },
    /// No live editor endpoint is configured or reachable for the requested
    /// semantic operation.
    EditorUnavailable { editor: String, reason: String },
    /// The running KiCad version or the bundled stable protocol does not
    /// provide a capability the caller requested.
    UnsupportedCapability {
        capability: String,
        kicad_version: Option<String>,
    },
    /// KiCad accepted a semantic mutation, but a fresh observation did not
    /// prove the exact requested post-operation state.
    ReadbackMismatch {
        operation: String,
        requested_kiids: Vec<String>,
        before_kiids: Vec<String>,
        after_kiids: Vec<String>,
    },
    /// A file mutation committed, or a remote write was or may have been
    /// sent, but its readback or answer did not prove the requested result.
    /// Callers must inspect the named document or remote target before
    /// retrying because the operation may not have been a no-op.
    MutationOutcomeUncertain {
        operation: String,
        path: String,
        reason: String,
    },
    /// Saved KiCad structure cannot prove one exact destination for a
    /// cross-probe source object.
    UnresolvedCrossProbeDestination {
        source_kiid: String,
        candidates: Vec<String>,
        reason: String,
    },
    /// A board was live earlier in this server process, but IPC is now gone;
    /// its saved file may be stale relative to lost editor state.
    UnsafeFileFallback { path: String, reason: String },
    /// KiCad answered, and its open-document list could not be read as a
    /// complete set of comparable board identities — so whether it holds this
    /// board is unknown, and neither a live edit nor a file edit is safe.
    AmbiguousOpenBoard { path: String },
    /// A configuration file exists but cannot be used: malformed JSON, a
    /// non-object root, a non-regular save target, or an I/O failure other than absence. Defaults are
    /// never substituted for it, because the next save would persist them
    /// over the user's own settings (#580). `reason` starts with
    /// `malformed_json:`, `unreadable:`, or `non_regular_file:`.
    InvalidConfiguration { path: String, reason: String },
    /// A referenced KiCad file exists and was read, but its structure is
    /// malformed so the operation refused to mutate it.
    MalformedFile { path: String, reason: String },
    /// Catch-all for handler `anyhow::Error` that hasn't been migrated yet.
    /// Eventually each variant above subsumes a subset of these.
    HandlerError { reason: String },
    /// A delivered IPC request has no confirmed outcome. Retrying may duplicate work.
    IpcBatchRecovered {
        board_state: String,
        drop_confirmed: bool,
        retry_safe: bool,
        reason: String,
    },
    IpcOutcomeUnknown {
        board_state: String,
        retry_safe: bool,
        reason: String,
    },
}

impl ToolErrorKind {
    /// Short, stable string identifier. Matches the serialized `kind` field.
    /// Used by the observer so JSONL logs carry a canonical vocabulary no
    /// matter where the error originated.
    pub fn short_code(&self) -> &'static str {
        match self {
            Self::ToolsetNotLoaded { .. } => "toolset_not_loaded",
            Self::UnknownTool { .. } => "unknown_tool",
            Self::ToolNotPermitted { .. } => "tool_not_permitted",
            Self::InvalidArgument { .. } => "invalid_argument",
            Self::FileNotFound { .. } => "file_not_found",
            Self::Conflict { .. } => "conflict",
            Self::InvalidWriteTarget { .. } => "invalid_write_target",
            Self::AmbiguousTarget { .. } => "ambiguous_target",
            Self::WrongDocument { .. } => "wrong_document",
            Self::WrongProject { .. } => "wrong_project",
            Self::WrongSheetInstance { .. } => "wrong_sheet_instance",
            Self::StaleTarget { .. } => "stale_target",
            Self::PlanBlocked { .. } => "plan_blocked",
            Self::EditorUnavailable { .. } => "editor_unavailable",
            Self::UnsupportedCapability { .. } => "unsupported_capability",
            Self::ReadbackMismatch { .. } => "readback_mismatch",
            Self::MutationOutcomeUncertain { .. } => "mutation_outcome_uncertain",
            Self::UnresolvedCrossProbeDestination { .. } => "unresolved_cross_probe_destination",
            Self::UnsafeFileFallback { .. } => "unsafe_file_fallback",
            Self::AmbiguousOpenBoard { .. } => "ambiguous_open_board",
            Self::InvalidConfiguration { .. } => "invalid_configuration",
            Self::MalformedFile { .. } => "malformed_file",
            Self::HandlerError { .. } => "handler_error",
            Self::IpcOutcomeUnknown { .. } => "ipc_outcome_unknown",
            Self::IpcBatchRecovered { .. } => "ipc_batch_recovered",
        }
    }

    /// Construct a `FileNotFound` error for a missing path.
    ///
    /// Reports the path as given, alongside the absolute path checked against
    /// the server's working directory when `path` is relative (#54).
    pub fn file_not_found(path: impl AsRef<std::path::Path>) -> Self {
        let p = path.as_ref();
        Self::file_not_found_with_checked(p, p)
    }

    /// Construct a `FileNotFound` error for a missing path where the checked path
    /// may differ from the given argument path.
    pub fn file_not_found_with_checked(
        given: impl AsRef<std::path::Path>,
        checked: impl AsRef<std::path::Path>,
    ) -> Self {
        let given_p = given.as_ref();
        let checked_p = checked.as_ref();
        let absolute = if checked_p.is_relative() {
            resolve_relative_checked_path(checked_p)
        } else {
            checked_p.to_path_buf()
        };
        Self::FileNotFound {
            path: copperpour_sexp::paths::display_path(given_p),
            absolute_path: copperpour_sexp::paths::display_path(&absolute),
        }
    }
}

fn resolve_relative_checked_path(checked_p: &std::path::Path) -> std::path::PathBuf {
    #[cfg(windows)]
    if matches!(
        checked_p.components().next(),
        Some(std::path::Component::Prefix(_))
    ) {
        return std::path::absolute(checked_p).unwrap_or_else(|_| checked_p.to_path_buf());
    }
    std::env::current_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join(checked_p)
}

/// Structured recovery guidance attached to runtime IPC failures and
/// diagnostics (#525).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RecoveryGuidance {
    pub cause: String,
    pub observed: String,
    #[serde(skip_serializing_if = "serde_json::Value::is_null")]
    pub evidence: serde_json::Value,
    pub mutation_outcome: String,
    pub retry_safe: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub retry_prerequisites: Vec<String>,
    pub next_steps: Vec<RecoveryStep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub troubleshooting_url: Option<String>,
}

/// One concrete next step in [`RecoveryGuidance`], distinguishing agent/tool
/// actions from steps requiring user intervention.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RecoveryStep {
    pub actor: String,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

impl CallToolResult {
    /// Build a structured error result: JSON body with `message` + `error: {...}`.
    /// Preferred over `CallToolResult::error(text)` whenever the error has a
    /// stable kind the client / LLM might want to branch on.
    pub fn error_kind(kind: ToolErrorKind, message: impl Into<String>) -> Self {
        let body = serde_json::json!({
            "message": message.into(),
            "error": kind,
        });
        CallToolResult {
            content: vec![ToolContent::Text {
                text: body.to_string(),
            }],
            is_error: true,
        }
    }

    /// Build a structured error result with additive `recovery` guidance (#525).
    pub fn error_kind_with_recovery(
        kind: ToolErrorKind,
        message: impl Into<String>,
        recovery: RecoveryGuidance,
    ) -> Self {
        let body = serde_json::json!({
            "message": message.into(),
            "error": kind,
            "recovery": recovery,
        });
        CallToolResult {
            content: vec![ToolContent::Text {
                text: body.to_string(),
            }],
            is_error: true,
        }
    }
}

/// Extract the `kind` discriminant from a structured error result, if any.
///
/// Returns `None` for success results. Returns `Some("handler_error")` as a
/// fallback for legacy plain-text errors so the observer's JSONL column is
/// always populated.
pub fn extract_error_kind(result: &CallToolResult) -> Option<String> {
    if !result.is_error {
        return None;
    }
    for c in &result.content {
        if let ToolContent::Text { text } = c
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(text)
            && let Some(k) = v
                .get("error")
                .and_then(|e| e.get("kind"))
                .and_then(|k| k.as_str())
        {
            return Some(k.to_string());
        }
    }
    // Legacy plain-text error — known-unknown category.
    Some("handler_error".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_kind_round_trips_through_extract() {
        let r = CallToolResult::error_kind(
            ToolErrorKind::ToolsetNotLoaded {
                toolset: "pcb_board".into(),
                tool: "add_zone".into(),
            },
            "Toolset not loaded.",
        );
        assert!(r.is_error);
        assert_eq!(
            extract_error_kind(&r).as_deref(),
            Some("toolset_not_loaded")
        );
    }

    #[test]
    fn plain_text_error_extracts_as_handler_error() {
        let r = CallToolResult::error("something blew up");
        assert_eq!(extract_error_kind(&r).as_deref(), Some("handler_error"));
    }

    #[test]
    fn success_result_extracts_as_none() {
        let r = CallToolResult::text("ok");
        assert_eq!(extract_error_kind(&r), None);
    }

    #[test]
    fn ambiguous_target_preserves_candidates_through_the_observer() {
        let result = CallToolResult::error_kind(
            ToolErrorKind::AmbiguousTarget {
                target: "component U1".into(),
                candidates: vec!["uuid-a".into(), "uuid-b".into()],
            },
            "Component U1 is ambiguous.",
        );
        assert_eq!(
            extract_error_kind(&result).as_deref(),
            Some("ambiguous_target")
        );
        let ToolContent::Text { text } = &result.content[0] else {
            panic!("structured error must be text JSON");
        };
        let body: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["error"]["target"], "component U1");
        assert_eq!(
            body["error"]["candidates"],
            serde_json::json!(["uuid-a", "uuid-b"])
        );
    }

    #[test]
    fn short_code_matches_serialized_kind_field() {
        // If these ever drift, clients that match on the `kind` string will
        // silently break. Pin them here.
        let kinds = [
            ToolErrorKind::ToolsetNotLoaded {
                toolset: "x".into(),
                tool: "y".into(),
            },
            ToolErrorKind::UnknownTool { tool: "x".into() },
            ToolErrorKind::ToolNotPermitted {
                tool: "x".into(),
                reason: "r".into(),
            },
            ToolErrorKind::InvalidArgument {
                field: "f".into(),
                reason: "r".into(),
            },
            ToolErrorKind::FileNotFound {
                path: "p".into(),
                absolute_path: "/p".into(),
            },
            ToolErrorKind::Conflict {
                paths: vec!["p".into()],
            },
            ToolErrorKind::AmbiguousTarget {
                target: "t".into(),
                candidates: vec!["a".into(), "b".into()],
            },
            ToolErrorKind::WrongDocument {
                requested: "p".into(),
                open_documents: vec!["a".into()],
            },
            ToolErrorKind::WrongProject {
                requested: "p".into(),
                open_projects: vec!["a".into()],
            },
            ToolErrorKind::WrongSheetInstance {
                requested: "/root/child".into(),
                open_sheet_instances: vec!["/root/other".into()],
            },
            ToolErrorKind::StaleTarget {
                target: "p".into(),
                reason: "r".into(),
            },
            ToolErrorKind::PlanBlocked {
                operation: "place".into(),
                reasons: vec!["outside board".into()],
            },
            ToolErrorKind::EditorUnavailable {
                editor: "pcb".into(),
                reason: "closed".into(),
            },
            ToolErrorKind::UnsupportedCapability {
                capability: "activate_sheet".into(),
                kicad_version: Some("10.0.5".into()),
            },
            ToolErrorKind::ReadbackMismatch {
                operation: "add".into(),
                requested_kiids: vec!["b".into()],
                before_kiids: vec!["a".into()],
                after_kiids: vec!["a".into()],
            },
            ToolErrorKind::MutationOutcomeUncertain {
                operation: "edit".into(),
                path: "p".into(),
                reason: "r".into(),
            },
            ToolErrorKind::UnresolvedCrossProbeDestination {
                source_kiid: "sym".into(),
                candidates: vec!["fp-a".into(), "fp-b".into()],
                reason: "ambiguous".into(),
            },
            ToolErrorKind::UnsafeFileFallback {
                path: "p".into(),
                reason: "r".into(),
            },
            ToolErrorKind::AmbiguousOpenBoard { path: "p".into() },
            ToolErrorKind::MalformedFile {
                path: "p".into(),
                reason: "r".into(),
            },
            ToolErrorKind::HandlerError { reason: "r".into() },
        ];
        for kind in kinds {
            let code = kind.short_code();
            let json = serde_json::to_value(&kind).unwrap();
            let serialized_kind = json.get("kind").and_then(|v| v.as_str()).unwrap();
            assert_eq!(code, serialized_kind, "drift for {:?}", kind);
        }
    }

    #[test]
    fn file_not_found_derives_absolute_path_for_relative_and_absolute() {
        let cwd = std::env::current_dir().unwrap();
        let rel_err = ToolErrorKind::file_not_found("sub/proj.kicad_pro");
        let rel_json = serde_json::to_value(&rel_err).unwrap();
        assert_eq!(rel_json["kind"], "file_not_found");
        assert_eq!(rel_json["path"], "sub/proj.kicad_pro");
        assert_eq!(
            rel_json["absolute_path"],
            cwd.join("sub/proj.kicad_pro").display().to_string()
        );

        let abs_path = if cfg!(windows) {
            "C:\\projects\\demo\\demo.kicad_pro"
        } else {
            "/tmp/projects/demo/demo.kicad_pro"
        };
        let abs_err = ToolErrorKind::file_not_found(abs_path);
        let abs_json = serde_json::to_value(&abs_err).unwrap();
        assert_eq!(abs_json["kind"], "file_not_found");
        assert_eq!(abs_json["path"], abs_path);
        assert_eq!(abs_json["absolute_path"], abs_path);

        let checked_rel = "other/sub.kicad_sch";
        let with_checked = ToolErrorKind::file_not_found_with_checked("sub.kicad_sch", checked_rel);
        let with_checked_json = serde_json::to_value(&with_checked).unwrap();
        assert_eq!(with_checked_json["path"], "sub.kicad_sch");
        assert_eq!(
            with_checked_json["absolute_path"],
            cwd.join(checked_rel).display().to_string()
        );
    }

    #[cfg(windows)]
    #[test]
    fn file_not_found_resolves_a_drive_relative_path() {
        let submitted = "C:missing.kicad_sch";
        let err = ToolErrorKind::file_not_found(submitted);
        let body = serde_json::to_value(&err).unwrap();
        assert_eq!(body["kind"], "file_not_found", "{body}");
        assert_eq!(body["path"], submitted, "{body}");
        let absolute = std::path::Path::new(body["absolute_path"].as_str().unwrap());
        assert!(absolute.is_absolute(), "{body}");
        assert!(absolute.ends_with("missing.kicad_sch"), "{body}");
    }
}
