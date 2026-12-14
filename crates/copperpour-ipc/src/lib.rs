#[allow(clippy::all, warnings)]
pub mod proto;

pub mod builders;
pub mod client;
mod endpoint;
pub mod socket;
pub mod transform;
pub mod types;

pub use client::{
    is_commit_gate_timeout, is_transport_unreachable, unreachable_reason, ApiStatusError,
    BoardTargetError, CommitGateTimeout, IpcDocumentObservationError, IpcEditorIdentityUnsupported,
    IpcFailure, KiCadIpcClient, MalformedReply, PingOutcome, PreflightCause, PreflightRefusal,
    TransportUnreachable, UnreachableReason,
};
pub use endpoint::redact_endpoint;
pub use socket::{
    candidate_endpoints, candidate_socket_paths, detect_ipc_address, detect_ipc_endpoint,
    IpcDetection,
};
pub use types::*;
