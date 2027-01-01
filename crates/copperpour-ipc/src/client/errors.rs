//! Error, rejection and refusal types shared by the client's operations.

use super::*;

/// Marker error carried (via anyhow's error chain) by every failure where no
/// request completed a round-trip with a live KiCad: no socket path
/// configured, or the NNG dial/send failed.
///
/// Callers must classify with [`IpcFailure::from_error`], never by matching
/// error text. Why the request never arrived is read with
/// [`unreachable_reason`]; the marker itself stays a constructible unit
/// struct, so code that builds one keeps compiling and keeps classifying as
/// unreachable.
#[derive(Debug)]
pub struct TransportUnreachable;

/// The context layer that states an unreachable failure's message and records
/// its classified reason, placed directly above [`TransportUnreachable`].
///
/// Its `Display` is the message alone, so an error chain renders exactly as it
/// did when the context was a plain string.
#[derive(Debug)]
struct UnreachableDetail {
    reason: UnreachableReason,
    message: String,
    candidates: Vec<String>,
}

impl std::fmt::Display for UnreachableDetail {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

/// The refusal of a client built by [`KiCadIpcClient::ambiguous`].
pub fn ambiguous_endpoint_message(candidates: &[String]) -> String {
    format!(
        "KiCAD IPC socket path not configured: more than one KiCad socket qualifies and \
         not exactly one answered, so none was picked: {}. Set ipc_address to the one \
         KiCad lists under Preferences > Plugins ('Enable KiCad API'), or quit the extra \
         KiCad. See https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md",
        candidates
            .iter()
            .map(|candidate| crate::redact_endpoint(candidate))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The error for a request that never reached KiCad, carrying `reason`.
pub(super) fn unreachable_error(
    reason: UnreachableReason,
    message: impl Into<String>,
) -> anyhow::Error {
    unreachable_error_with_candidates(reason, message, Vec::new())
}

pub(super) fn unreachable_error_with_candidates(
    reason: UnreachableReason,
    message: impl Into<String>,
    candidates: Vec<String>,
) -> anyhow::Error {
    anyhow::Error::new(TransportUnreachable).context(UnreachableDetail {
        reason,
        message: message.into(),
        candidates,
    })
}

/// Why a request never reached KiCad.
///
/// Every variant needs a different fix, which is why they are kept apart:
/// before #532 each of them surfaced only as `ipc_responsive: false`, and a
/// user whose KiCad was listening could not tell that from one that was not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreachableReason {
    /// No endpoint address was configured or discovered.
    NotConfigured,
    /// Nothing is listening at the address: KiCad is closed, its API is
    /// disabled, or the address was left behind by a closed session.
    NoListener,
    /// The operating system refused this account access to the endpoint.
    /// That proves an authorization refusal, not who owns the endpoint. The
    /// likely causes are an endpoint created by a different account — KiCad as
    /// the desktop user while a sandboxed client runs Copperpour as another — or
    /// a restrictive ACL.
    AccessDenied,
    /// A listener accepted the connection but did not complete NNG's
    /// handshake: it closed the connection, sent something that is not NNG,
    /// or stayed silent past NNG's 10-second negotiation limit. Whatever holds
    /// the address is probably not KiCad's API server (#531).
    HandshakeFailed,
    /// Any other dial or send failure.
    TransportError,
}

impl UnreachableReason {
    /// Classify the error NNG returned from a synchronous dial.
    ///
    /// Measured on Windows against named pipes: no pipe gives
    /// `ConnectionRefused`, a pipe whose security descriptor grants this
    /// account only read access gives `PermissionDenied`, a listener that
    /// closes gives `Closed`, and one that never negotiates gives `TimedOut`
    /// after 10 s. NNG's POSIX dialer maps `ENOENT` to `ECONNREFUSED` and
    /// `EACCES` to `EPERM`, so Unix sockets land on the same variants.
    /// Its POSIX table has no `ENOTCONN`, which macOS can return when the
    /// listener closes first, so that raw errno is a closed peer too, as
    /// NNG's Windows table makes `WSAENOTCONN` (#711).
    pub fn from_dial_error(error: nng::Error) -> Self {
        match error {
            nng::Error::ConnectionRefused | nng::Error::EntryNotFound => Self::NoListener,
            nng::Error::PermissionDenied => Self::AccessDenied,
            nng::Error::TimedOut
            | nng::Error::Closed
            | nng::Error::ConnectionShutdown
            | nng::Error::ConnectionReset
            | nng::Error::ConnectionAborted
            | nng::Error::Protocol => Self::HandshakeFailed,
            #[cfg(unix)]
            nng::Error::SystemErr(errno) if errno == libc::ENOTCONN as u32 => Self::HandshakeFailed,
            _ => Self::TransportError,
        }
    }

    /// The stable machine-readable name reported in tool responses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::NoListener => "no_listener",
            Self::AccessDenied => "access_denied",
            Self::HandshakeFailed => "handshake_failed",
            Self::TransportError => "transport_error",
        }
    }

    /// What the failure means for the user.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::NotConfigured => "No KiCad IPC address is configured.",
            Self::NoListener => {
                "Nothing is listening there: KiCad may be closed, its API disabled \
                 (Preferences > Plugins > 'Enable KiCad API', or KiCad > Preferences on macOS; \
                 api.enable_server in kicad_common.json, which KiCad's first-run wizard can \
                 reset to false), or this address left behind by a closed session."
            }
            Self::AccessDenied => {
                "The operating system refused this account access to the endpoint. Likely \
                 causes: the endpoint was created by a different account, as when a sandboxed \
                 AI client (for example Codex on Windows) runs Copperpour as a separate user, or \
                 a restrictive ACL. Known workaround: run Copperpour as the same operating-system \
                 user as KiCad, outside the sandbox."
            }
            Self::HandshakeFailed => {
                "A listener accepted the connection but did not complete NNG's handshake, so \
                 it is probably not KiCad's API server; another program may hold this address."
            }
            Self::TransportError => "The connection failed before a request reached KiCad.",
        }
    }
}

impl std::fmt::Display for TransportUnreachable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "KiCad IPC transport unreachable")
    }
}

impl std::error::Error for TransportUnreachable {}

/// Whether `error` came from a request that never reached KiCad.
///
/// The borrowing form of [`IpcFailure::from_error`], for callers that only
/// need the classification (logging a fallback) and must leave the error
/// intact. Like `from_error`, it walks the chain — never the message text.
pub fn is_transport_unreachable(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.is::<TransportUnreachable>())
}

/// Marker error carried by an outside-commit IPC request whose caller deadline
/// expired while waiting for an active commit on the same endpoint to finish.
///
/// No request was dialed or sent over NNG, so callers must classify this as a
/// pre-send command failure rather than `mutation_outcome_uncertain` or
/// [`TransportUnreachable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitGateTimeout {
    pub command: String,
}

impl std::fmt::Display for CommitGateTimeout {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "timed out waiting for an active KiCad IPC commit to finish before sending {}",
            self.command
        )
    }
}

impl std::error::Error for CommitGateTimeout {}

/// Whether `error` failed at the per-endpoint commit gate before sending.
pub fn is_commit_gate_timeout(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| cause.is::<CommitGateTimeout>())
}

/// Why `error` never reached KiCad, or `None` when it did (or may have).
///
/// Classifies by type, never by message text: the [`TransportUnreachable`]
/// marker decides whether the request was unreachable, and the reason comes
/// from the detail layer above it. anyhow's `downcast_ref` searches every
/// context layer, so context a caller adds later does not hide it. A marker
/// built without that layer is an unclassified [`UnreachableReason::TransportError`].
pub fn unreachable_reason(error: &anyhow::Error) -> Option<UnreachableReason> {
    if !is_transport_unreachable(error) {
        return None;
    }
    Some(
        error
            .downcast_ref::<UnreachableDetail>()
            .map_or(UnreachableReason::TransportError, |detail| detail.reason),
    )
}

/// Redacted endpoint candidates attached to an ambiguous-endpoint unreachable error.
pub fn unreachable_candidates(error: &anyhow::Error) -> Vec<String> {
    error
        .downcast_ref::<UnreachableDetail>()
        .map(|detail| {
            detail
                .candidates
                .iter()
                .map(|candidate| crate::redact_endpoint(candidate))
                .collect()
        })
        .unwrap_or_default()
}

/// Typed KiCad response status for a request that completed a round trip.
///
/// Keeping the numeric status in the error chain lets capability discovery
/// distinguish an unsupported/unhandled command from an unreachable editor
/// without matching human-readable error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiStatusError {
    pub code: i32,
    pub code_name: String,
    pub message: String,
    /// The command KiCad answered with this status, such as `GetItems`.
    pub command: String,
    /// The first command that can change state which KiCad had accepted from
    /// the same client before this answer, if any (#1282).
    pub accepted_change: Option<String>,
}

impl ApiStatusError {
    pub fn from_error(error: &anyhow::Error) -> Option<&Self> {
        error.chain().find_map(|cause| cause.downcast_ref::<Self>())
    }

    /// `AS_BUSY` or `AS_NOT_READY`: KiCad did not handle the command at all.
    pub fn is_unready(&self) -> bool {
        self.code == kiapi::common::ApiStatusCode::AsBusy as i32
            || self.code == kiapi::common::ApiStatusCode::AsNotReady as i32
    }

    /// KiCad refused before a change stood, with no unresolved mutation
    /// or rollback failure in the error chain.
    pub fn refused_before_any_change(error: &anyhow::Error) -> Option<&Self> {
        if error.is::<IpcOutcomeUnknown>() {
            return None;
        }
        Self::from_error(error)
            .filter(|status| status.is_unready() && status.accepted_change.is_none())
    }

    pub fn is_unsupported(&self) -> bool {
        self.code == kiapi::common::ApiStatusCode::AsUnhandled as i32
            || self.code == kiapi::common::ApiStatusCode::AsUnimplemented as i32
    }
}

impl std::fmt::Display for ApiStatusError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "KiCad IPC error: {} ({})",
            self.message, self.code_name
        )
    }
}

impl std::error::Error for ApiStatusError {}

/// A live document reply did not carry the identity required by its requested
/// editor kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcDocumentObservationError {
    pub editor: IpcEditorKind,
    pub reason: String,
}

impl std::fmt::Display for IpcDocumentObservationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "KiCad returned a malformed {} document identity: {}",
            self.editor.as_str(),
            self.reason
        )
    }
}

impl std::error::Error for IpcDocumentObservationError {}

/// KiCad answered for an editor whose documents carry no identity Copperpour can
/// address, rather than a malformed one. KiCad 10.x reports an open schematic
/// by its file name alone: no project and no sheet path. KiCad 11 adds the
/// schematic editor to its IPC API and reports both (#771). Nothing is
/// synthesized in its place: not from the saved file, the PCB document or the
/// caller's arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpcEditorIdentityUnsupported {
    pub editor: IpcEditorKind,
    /// The running KiCad's version, when the endpoint reports one.
    pub kicad_version: Option<String>,
}

impl IpcEditorIdentityUnsupported {
    pub fn from_error(error: &anyhow::Error) -> Option<&Self> {
        error.chain().find_map(|cause| cause.downcast_ref::<Self>())
    }
}

impl std::fmt::Display for IpcEditorIdentityUnsupported {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kicad = self
            .kicad_version
            .as_deref()
            .map(|version| format!("KiCad {version}"))
            .unwrap_or_else(|| "This KiCad".to_string());
        write!(
            formatter,
            "{kicad} reports no project or sheet identity for its {} documents; live {} \
             editor navigation needs KiCad 11 or later",
            self.editor.as_str(),
            self.editor.as_str()
        )
    }
}

impl std::error::Error for IpcEditorIdentityUnsupported {}

/// A board-bearing operation could not resolve one exact live KiCad document.
///
/// `NoOpenDocuments` and `WrongDocument` positively prove that the requested
/// board is not open and may therefore permit the guarded file fallback.
/// `AmbiguousDocument` and `StaleDocument` do not prove absence and must fail
/// closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardTargetError {
    NoOpenDocuments {
        requested: String,
    },
    WrongDocument {
        requested: String,
        open_documents: Vec<String>,
    },
    AmbiguousDocument {
        requested: String,
        candidates: Vec<String>,
    },
    UnresolvedDocumentIdentities {
        requested: String,
        reasons: Vec<String>,
    },
    /// The selected endpoint's transport failed without ruling out a live editor.
    UnresolvedTransport {
        reason: UnreachableReason,
        message: String,
    },
    StaleDocument {
        requested: String,
        previously_bound: String,
        open_documents: Vec<String>,
    },
}

/// A reference designator did not identify one exact placed footprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FootprintTargetError {
    Missing { reference: String },
    Ambiguous { reference: String, matches: usize },
}

impl std::fmt::Display for FootprintTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing { reference } => write!(formatter, "Footprint '{reference}' not found"),
            Self::Ambiguous { reference, matches } => write!(
                formatter,
                "Footprint reference '{reference}' is ambiguous: KiCad returned {matches} matches"
            ),
        }
    }
}

impl std::error::Error for FootprintTargetError {}

impl FootprintTargetError {
    fn into_preflight(self) -> PreflightRefusal {
        let reason = self.to_string();
        let cause = match self {
            Self::Missing { reference } => PreflightCause::MissingReferences {
                references: vec![reference],
            },
            Self::Ambiguous { reference, .. } => PreflightCause::DuplicateReference { reference },
        };
        PreflightRefusal::new(cause, reason)
    }
}

pub(super) fn missing_footprint(reference: &str) -> PreflightRefusal {
    FootprintTargetError::Missing {
        reference: reference.to_owned(),
    }
    .into_preflight()
}

impl BoardTargetError {
    pub fn proves_not_open(&self) -> bool {
        matches!(
            self,
            Self::NoOpenDocuments { .. } | Self::WrongDocument { .. }
        )
    }
}

impl std::fmt::Display for BoardTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoOpenDocuments { requested } => write!(
                formatter,
                "requested board '{requested}' is not open because KiCad reports no PCB documents"
            ),
            Self::WrongDocument {
                requested,
                open_documents,
            } => write!(
                formatter,
                "requested board '{requested}' is not open in KiCad (open boards: {})",
                open_documents.join(", ")
            ),
            Self::AmbiguousDocument {
                requested,
                candidates,
            } => write!(
                formatter,
                "requested board '{requested}' cannot be resolved uniquely ({})",
                candidates.join("; ")
            ),
            Self::UnresolvedDocumentIdentities { requested, reasons } => write!(
                formatter,
                "KiCad's open documents cannot be compared safely with requested board '{requested}' ({})",
                reasons.join("; ")
            ),
            Self::UnresolvedTransport { message, .. } => formatter.write_str(message),
            Self::StaleDocument {
                requested,
                previously_bound,
                open_documents,
            } => write!(
                formatter,
                "requested board '{requested}' was bound to '{previously_bound}', but that document is no longer uniquely open (open boards: {})",
                open_documents.join(", ")
            ),
        }
    }
}

impl std::error::Error for BoardTargetError {}

/// Why an IPC operation failed, for callers deciding whether a file-based
/// fallback is safe.
///
/// `Unreachable` means the transport never delivered the request — IPC is
/// unconfigured (empty socket path) or the dial/send failed — so no live
/// KiCad can be holding the board, and editing the board file directly
/// cannot race an editor.
///
/// `Target` retains a typed board-identity decision. Only target errors whose
/// [`BoardTargetError::proves_not_open`] is true may permit a file fallback.
///
/// `Uncertain` means no authoritative reply established the delivered
/// request's outcome, or a transaction's rollback failed. `Preflight` is a
/// refusal Copperpour made itself ([`PreflightRefusal`]). `Rejected` covers
/// the remaining failures, including explicit API refusals.
/// KiCad is — or may be — alive on the other end, so a file edit could be
/// silently overwritten on its next save. Fail closed.
#[derive(Debug)]
pub enum IpcFailure {
    Unreachable {
        reason: UnreachableReason,
        message: String,
        candidates: Vec<String>,
    },
    Rejected {
        message: String,
        status: Option<String>,
    },
    /// A create/delete reply reported a per-item refusal. The rollback
    /// evidence determines whether other changes may still have applied.
    ItemRejected {
        message: String,
        rejection: Box<ItemRejection>,
        rollback: ItemRejectionRollback,
    },
    /// Copperpour refused the request itself, on what it read from KiCad,
    /// before KiCad kept any of it. Its message is the refusal's `reason`.
    Preflight(PreflightRefusal),
    /// A delivered request has no confirmed outcome. Never retry a mutation
    /// or fall back to a file write on this evidence.
    Uncertain(String),
    /// A timed-out batch was dropped and its exact live snapshot restored.
    Recovered(String),
    Target {
        error: BoardTargetError,
        message: String,
    },
}

impl IpcFailure {
    /// Classify an error from any [`KiCadIpcClient`] operation by walking its
    /// chain for the [`TransportUnreachable`] marker — never by matching
    /// message text.
    pub fn from_error(error: anyhow::Error) -> Self {
        let message = format!("{error:#}");
        let uncertain = error.downcast_ref::<IpcOutcomeUnknown>().is_some();
        if let Some(rejection) = error.downcast_ref::<ItemRejection>() {
            let rollback = if uncertain {
                ItemRejectionRollback::Unconfirmed
            } else if let Some(dropped) = error.downcast_ref::<ItemRejectionDropped>() {
                ItemRejectionRollback::Confirmed {
                    commit_id: dropped.commit_id.clone(),
                }
            } else {
                ItemRejectionRollback::NotEstablished
            };
            IpcFailure::ItemRejected {
                message,
                rejection: Box::new(rejection.clone()),
                rollback,
            }
        } else if uncertain {
            IpcFailure::Uncertain(message)
        } else if error.downcast_ref::<IpcBatchRecovered>().is_some() {
            IpcFailure::Recovered(message)
        } else if let Some(target) = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<BoardTargetError>().cloned())
        {
            IpcFailure::Target {
                error: target,
                message,
            }
        } else if let Some(reason) = unreachable_reason(&error) {
            IpcFailure::Unreachable {
                reason,
                message,
                candidates: unreachable_candidates(&error),
            }
        } else if let Some(status) = ApiStatusError::from_error(&error)
            && status.is_unready()
            && let Some(change) = &status.accepted_change
        {
            // KiCad turned a command away only after it had taken a change:
            // not a refusal, and as reportable as any other failure (#1282).
            let change = match change.as_str() {
                "EndCommit" => "a published commit",
                command => command,
            };
            IpcFailure::Rejected {
                message: format!(
                    "{message}; KiCad answered {} with {} after it had accepted {change} in this \
                     call, so part of the change may already be applied. Inspect the board \
                     before retrying",
                    status.command, status.code_name
                ),
                status: None,
            }
        } else {
            let status = ApiStatusError::from_error(&error)
                .map(|status| status.code_name.as_str())
                .or_else(|| {
                    error
                        .downcast_ref::<ItemStatusError>()
                        .and_then(|status| status.code_name)
                });
            if let Some(refusal) = PreflightRefusal::from_error(&error) {
                let mut refusal = refusal.clone();
                refusal.kicad_status = status.map(str::to_owned);
                IpcFailure::Preflight(refusal)
            } else if let Some(target) = error.downcast_ref::<FootprintTargetError>() {
                IpcFailure::Preflight(target.clone().into_preflight())
            } else {
                IpcFailure::Rejected {
                    message,
                    status: status.map(str::to_owned),
                }
            }
        }
    }

    pub fn message(&self) -> &str {
        match self {
            IpcFailure::Unreachable { message, .. }
            | IpcFailure::Rejected { message, .. }
            | IpcFailure::ItemRejected { message, .. }
            | IpcFailure::Uncertain(message)
            | IpcFailure::Recovered(message)
            | IpcFailure::Target { message, .. } => message,
            IpcFailure::Preflight(refusal) => &refusal.reason,
        }
    }
}

/// Whether an API `status` says that KiCad refused the request instead of
/// handling it. `AS_TIMEOUT` and `AS_UNKNOWN` do not say that, and a busy or
/// not-ready KiCad has its own handling.
pub fn is_explicit_refusal(status: &str) -> bool {
    matches!(
        status,
        "AS_BAD_REQUEST" | "AS_UNHANDLED" | "AS_UNIMPLEMENTED" | "AS_TOKEN_MISMATCH"
    )
}

/// The status with which KiCad refused a batch whose commit it then dropped
/// ([`CommitDropped`]), so nothing was applied. `None` for any other error,
/// a [`write_refusal`] outside such a commit included. An
/// [`IpcOutcomeUnknown`] is never marked as dropped.
pub fn dropped_commit_refusal(error: &anyhow::Error) -> Option<&str> {
    if !error.is::<CommitDropped>() {
        return None;
    }
    write_refusal(error)
}

/// The status with which KiCad refused a write. `None` for any other error: a
/// refused read, a failure whose reply does not explain it, or Copperpour's
/// own refusal, which refuses no write. It speaks for the refused request
/// alone, and an [`IpcOutcomeUnknown`] can hold one: nothing was applied only
/// when that was the call's one write, of one item and outside a commit. For
/// a commit, ask [`dropped_commit_refusal`].
pub fn write_refusal(error: &anyhow::Error) -> Option<&str> {
    match ApiStatusError::from_error(error) {
        Some(status) => (!transport::is_read_command(&status.command)
            && is_explicit_refusal(&status.code_name))
        .then_some(status.code_name.as_str()),
        None => {
            error
                .downcast_ref::<ItemStatusError>()
                .filter(|status| !status.read)?
                .code_name
        }
    }
}

/// Explicit per-item statuses from a failed create or delete request. These
/// describe KiCad's reply, not what persisted on the board.
#[derive(Debug, Clone)]
pub enum ItemRejection {
    Create {
        requested_count: usize,
        reported_created_count: usize,
        rejected_items: Vec<CreateItemRejection>,
        diagnostic: String,
    },
    Delete {
        reported_deleted_kiids: Vec<String>,
        rejected_items: Vec<DeleteItemRejection>,
        unclassified_kiids: Vec<String>,
        unreported_kiids: Vec<String>,
        diagnostic: String,
    },
}

#[derive(Debug, Clone)]
pub struct CreateItemRejection {
    pub reply_index: usize,
    pub status: kiapi::common::commands::ItemStatusCode,
    pub error_message: String,
}

#[derive(Debug, Clone)]
pub struct DeleteItemRejection {
    pub kiid: String,
    pub status: kiapi::common::commands::ItemDeletionStatus,
}

#[derive(Debug, Clone)]
pub enum ItemRejectionRollback {
    /// No transaction result establishes that these changes were dropped.
    NotEstablished,
    /// KiCad acknowledged dropping the commit; no snapshot comparison.
    Confirmed { commit_id: String },
    /// Outcome-unknown evidence takes precedence over the rejection.
    Unconfirmed,
}

impl std::fmt::Display for ItemRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Create { diagnostic, .. } | Self::Delete { diagnostic, .. } => {
                f.write_str(diagnostic)
            }
        }
    }
}

impl std::error::Error for ItemRejection {}

#[derive(Debug)]
pub(super) struct ItemRejectionDropped {
    pub(super) commit_id: String,
}

impl std::fmt::Display for ItemRejectionDropped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "KiCad batch failed; changes dropped (commit {})",
            self.commit_id
        )
    }
}

/// A refusal Copperpour decided itself, on what it read from KiCad, rather
/// than one KiCad returned (#240): a rotation a footprint's children cannot
/// follow, an item the transform cannot carry, a reference that names no
/// footprint or two, or a placement check that could not complete.
///
/// It is raised before the command that would apply the refused change, and a
/// commit already open for the write is dropped, so KiCad keeps nothing of it.
/// [`IpcFailure::from_error`] finds it by walking the error chain, as it finds
/// [`IpcOutcomeUnknown`], never by matching text; callers word it as
/// Copperpour's own refusal and name the argument it is about from `cause`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightRefusal {
    /// What was refused, for the caller to name the argument it is about.
    pub cause: PreflightCause,
    /// The whole refusal in Copperpour's words, including any failure it
    /// rests on.
    pub reason: String,
    /// An explicit KiCad status that prevented this check from completing.
    pub kicad_status: Option<String>,
    /// What this layer of an error chain says: `reason`, or for a refusal
    /// raised as context over the failure it rests on, only its own sentence,
    /// so the chain does not say that failure twice.
    headline: String,
}

/// What a [`PreflightRefusal`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightCause {
    /// Footprint `reference` cannot take the rotation asked of it: one of its
    /// children has no faithful form at that angle.
    Rotation { reference: String },
    /// No footprint on the board carries these references, in the order
    /// they were asked for.
    MissingReferences { references: Vec<String> },
    /// More than one footprint on the board carries `reference`.
    DuplicateReference { reference: String },
    /// Footprint `reference` holds an item of `item_type`, which Copperpour
    /// cannot carry along when it moves or rotates the footprint.
    UnsupportedItem {
        reference: String,
        item_type: String,
    },
    /// One or more targeted footprints are locked on the board.
    LockedFootprints { references: Vec<String> },
    /// A prerequisite could not be established. This may include a lookup
    /// that failed without a more specific cause naming the argument.
    CheckIncomplete,
}

impl PreflightRefusal {
    pub fn missing_footprint(reference: &str) -> Self {
        missing_footprint(reference)
    }

    pub fn check_failed(reason: impl Into<String>) -> Self {
        Self::new(PreflightCause::CheckIncomplete, reason)
    }

    pub(super) fn missing_footprint_kiid(reference: &str) -> Self {
        Self::check_failed(format!("footprint '{reference}' has no KIID"))
    }

    pub fn new(cause: PreflightCause, reason: impl Into<String>) -> Self {
        let reason = reason.into();
        Self {
            cause,
            headline: reason.clone(),
            reason,
            kicad_status: None,
        }
    }

    /// The refusal of a write whose check failed with `error`, to attach as
    /// context over it. The context keeps `error`'s chain, so a check that
    /// failed because KiCad went away or never answered still classifies as
    /// that; `reason` carries `error`'s text for the caller.
    pub fn check_incomplete(headline: impl Into<String>, error: &anyhow::Error) -> Self {
        let headline = headline.into();
        Self {
            cause: PreflightCause::CheckIncomplete,
            reason: format!("{headline}: {error:#}"),
            headline,
            kicad_status: None,
        }
    }

    /// The refusal anywhere in `error`'s chain, root or context.
    pub fn from_error(error: &anyhow::Error) -> Option<&Self> {
        error.downcast_ref::<Self>()
    }
}

impl std::fmt::Display for PreflightRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.headline)
    }
}

impl std::error::Error for PreflightRefusal {}

/// KiCad's reply did not decode as an IPC response envelope with a known
/// status. The client puts it under an [`IpcOutcomeUnknown`], so the caller
/// still treats the command's outcome as unknown, and lets it tell a
/// malformed reply from one that never arrived.
#[derive(Debug, thiserror::Error)]
#[error("the reply is not a well-formed KiCad IPC response")]
pub struct MalformedReply;

/// The request was sent, but no authoritative response was obtained.
#[derive(Debug)]
pub struct IpcOutcomeUnknown {
    pub command: String,
    pub reason: String,
}

impl IpcOutcomeUnknown {
    /// The advice appended to the diagnostic when the caller may have written.
    pub const MUTATION_RETRY_ADVICE: &str =
        ". Do not retry the mutation until the live board has been reconciled";

    /// Diagnostic for a caller that knows the failed exchange was read-only.
    pub fn read_failure(&self) -> String {
        format!(
            "KiCad could not complete IPC read {}: {}",
            self.command, self.reason
        )
    }

    /// Text for an `error` of a read. When the exchange itself failed, this is
    /// [`Self::read_failure`], which leaves out [`Self::MUTATION_RETRY_ADVICE`].
    pub fn format_read_error(error: &anyhow::Error) -> String {
        error
            .downcast_ref::<Self>()
            .map_or_else(|| format!("{error:#}"), Self::read_failure)
    }
}

impl std::fmt::Display for IpcOutcomeUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "KiCad IPC outcome unknown for {}: {}{}",
            self.command,
            self.reason,
            Self::MUTATION_RETRY_ADVICE
        )
    }
}

impl std::error::Error for IpcOutcomeUnknown {}

#[cfg(test)]
mod preflight_refusal_tests {
    use super::*;
    use crate::client::items::ensure_item_request_ok;

    fn refusal() -> PreflightRefusal {
        PreflightRefusal::new(
            PreflightCause::Rotation {
                reference: "Y1".to_string(),
            },
            "cannot rotate footprint 'Y1' by a non-90° angle",
        )
    }

    /// Raised inside a batch, the refusal travels under `run_commit`'s
    /// "KiCad batch failed" context. It is classified by type, and its
    /// message is its own reason: KiCad's batch did not fail, Copperpour
    /// refused it.
    #[test]
    fn a_refusal_under_a_batch_context_is_copperpours_and_keeps_only_its_reason() {
        let error = anyhow::Error::new(refusal()).context("KiCad batch failed; changes dropped");
        let IpcFailure::Preflight(found) = IpcFailure::from_error(error) else {
            panic!("a typed refusal must not be read as KiCad's rejection");
        };
        assert_eq!(found, refusal());
        assert_eq!(
            IpcFailure::Preflight(found).message(),
            "cannot rotate footprint 'Y1' by a non-90° angle"
        );
    }

    /// #1882: a dropped commit is a refused batch only when KiCad refused a
    /// write in it, not a read.
    #[test]
    fn a_refused_item_read_in_a_dropped_commit_is_not_a_refused_batch() {
        let status = kiapi::common::types::ItemRequestStatus::IrsDocumentNotFound as i32;
        let dropped = |result: Result<()>| {
            result
                .unwrap_err()
                .context(CommitDropped("KiCad batch failed"))
        };
        let write = dropped(ensure_item_request_ok(status, "item update"));
        assert_eq!(
            dropped_commit_refusal(&write),
            Some("IRS_DOCUMENT_NOT_FOUND")
        );
        let read = dropped(ensure_item_read_ok(status, "item retrieval"));
        assert_eq!(dropped_commit_refusal(&read), None);
    }

    #[test]
    fn the_same_words_without_the_marker_stay_a_rejection() {
        let error = anyhow::anyhow!("cannot rotate footprint 'Y1' by a non-90° angle");
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Rejected { status: None, .. }
        ));
    }

    fn rejected_status() -> anyhow::Error {
        ApiStatusError {
            code: kiapi::common::ApiStatusCode::AsBusy as i32,
            code_name: "AS_BUSY".into(),
            message: "busy".into(),
            command: "GetItems".into(),
            accepted_change: None,
        }
        .into()
    }

    #[test]
    fn a_kicad_error_status_is_evidence_for_a_preflight_refusal() {
        let error = rejected_status();
        let context = PreflightRefusal::check_incomplete("the check could not complete", &error);
        let IpcFailure::Preflight(refusal) = IpcFailure::from_error(error.context(context)) else {
            panic!("the server's error status must survive Copperpour's check context");
        };
        assert_eq!(refusal.kicad_status.as_deref(), Some("AS_BUSY"));
    }

    #[test]
    fn an_unconfirmed_rollback_outranks_a_kicad_error_status() {
        let error = rejected_status().context(IpcOutcomeUnknown {
            command: "EndCommit".into(),
            reason: "the rollback was not confirmed".into(),
        });
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Uncertain(_)
        ));
    }

    #[test]
    fn a_readback_dial_failure_after_an_accepted_write_is_uncertain() {
        let error = verify_after_write::<()>(
            "DeleteItems",
            &Default::default(),
            "trace 'test-kiid'",
            Err(TransportUnreachable.into()),
        )
        .unwrap_err();
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Uncertain(_)
        ));
    }

    /// A check that failed because KiCad went away, or never answered, keeps
    /// that classification: it decides the file fallback and retry advice.
    #[test]
    fn an_incomplete_check_over_transport_loss_or_an_unknown_outcome_keeps_that_class() {
        let lost = anyhow::Error::new(TransportUnreachable);
        let refusal = PreflightRefusal::check_incomplete("the check could not complete", &lost);
        assert!(matches!(
            IpcFailure::from_error(lost.context(refusal)),
            IpcFailure::Unreachable { .. }
        ));

        let unknown = anyhow::Error::new(IpcOutcomeUnknown {
            command: "GetPadShapeAsPolygon".to_string(),
            reason: "receive timed out".to_string(),
        });
        let refusal = PreflightRefusal::check_incomplete("the check could not complete", &unknown);
        assert!(matches!(
            IpcFailure::from_error(unknown.context(refusal)),
            IpcFailure::Uncertain(_)
        ));
    }

    /// An incomplete check carries what it rests on in its reason, and the
    /// error chain says that cause once.
    #[test]
    fn an_incomplete_check_over_a_plain_failure_is_copperpours_and_says_its_cause_once() {
        let cause = anyhow::anyhow!("KiCad gave no copper outline for pad 1");
        let refusal = PreflightRefusal::check_incomplete("the check could not complete", &cause);
        let error = cause.context(refusal);
        assert_eq!(
            format!("{error:#}"),
            "the check could not complete: KiCad gave no copper outline for pad 1"
        );
        let IpcFailure::Preflight(found) = IpcFailure::from_error(error) else {
            panic!("an incomplete check is Copperpour's refusal");
        };
        assert_eq!(found.cause, PreflightCause::CheckIncomplete);
        assert_eq!(
            found.reason,
            "the check could not complete: KiCad gave no copper outline for pad 1"
        );
    }
}
