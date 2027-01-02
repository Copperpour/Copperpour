//! Client construction, dialing, request transport and health probes.

use super::*;

/// A read-only health probe received an absent or incompatible typed payload.
#[derive(Debug, thiserror::Error)]
#[error("KiCad returned incompatible health probe evidence")]
pub struct HealthProbePayloadError;

pub(super) fn unpack_health_response<M: Message + Default>(
    reply: Option<prost_types::Any>,
    command: &str,
    expected: &str,
    deadline: Option<std::time::Instant>,
) -> Result<M> {
    if deadline.is_some() {
        unpack_typed(reply, command, expected).context(HealthProbePayloadError)
    } else {
        unpack_required(reply, command)
    }
}

/// What one bounded `Ping` established about the configured endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingOutcome {
    /// KiCad answered the Ping with `AS_OK`.
    Responsive,
    /// The request never reached KiCad; `reason` says why.
    Unreachable {
        reason: UnreachableReason,
        message: String,
    },
    /// The request did not complete and may have reached the endpoint. An
    /// explicit KiCad error status (for example `AS_NOT_READY` while an editor
    /// is still starting) proves receipt; a receive timeout, a malformed
    /// reply, or a reply without a status does not. `message` carries KiCad's
    /// status text when there was one, and `status` its code.
    RequestFailed {
        message: String,
        status: Option<kiapi::common::ApiStatusCode>,
    },
}

impl PingOutcome {
    pub fn is_responsive(&self) -> bool {
        matches!(self, Self::Responsive)
    }

    /// The machine-readable failure kind, or `None` when the Ping succeeded
    /// with `AS_OK`. An error status from KiCad is `request_failed`, not `None`.
    pub fn failure_kind(&self) -> Option<&'static str> {
        match self {
            Self::Responsive => None,
            Self::Unreachable { reason, .. } => Some(reason.as_str()),
            Self::RequestFailed { .. } => Some("request_failed"),
        }
    }

    /// The full diagnostic for a failure, or `None` when the Ping succeeded
    /// with `AS_OK`.
    pub fn failure_message(&self) -> Option<&str> {
        match self {
            Self::Responsive => None,
            Self::Unreachable { message, .. } | Self::RequestFailed { message, .. } => {
                Some(message)
            }
        }
    }

    /// KiCad received the Ping and answered `AS_NOT_READY`: still starting,
    /// or held by a modal dialog such as the first-run wizard (#225).
    pub fn kicad_not_ready(&self) -> bool {
        matches!(
            self,
            Self::RequestFailed {
                status: Some(kiapi::common::ApiStatusCode::AsNotReady),
                ..
            }
        )
    }
}

/// What `GetItems` said about one class of board items.
pub(super) enum Listed {
    Items(Vec<prost_types::Any>),
    /// KiCad declined to list the class at all.
    Refused(UnavailableReason),
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) struct TestTimeouts {
    pub(super) command_recv: std::time::Duration,
    pub(super) save_document_recv: std::time::Duration,
    /// Initial NNG `ResendTime` applied before `send_command_impl`'s
    /// `deadline.is_some()` guard clears it to `None`, so a fast test can
    /// exercise NNG's real resend timer without waiting 60 s.
    pub(super) initial_resend_time: Option<std::time::Duration>,
}

pub struct KiCadIpcClient {
    pub(super) socket_path: String,
    /// Set only by [`Self::ambiguous`]: the sockets detection could not tell
    /// apart, named by the not-configured refusal (#374).
    pub(super) ambiguous_candidates: Vec<String>,
    pub(super) kicad_token: String,
    pub(super) client_name: String,
    pub(super) bound_board: std::sync::Mutex<Option<BoundBoardTarget>>,
    pub(super) recovery: Option<std::sync::Mutex<RecoveryWindow>>,
    /// The first command KiCad accepted from this client whose change
    /// stands: one outside a commit, or `EndCommit` publishing one. For
    /// [`ApiStatusError::accepted_change`]. A recovering commit's scoped
    /// client shares it.
    pub(super) accepted_change: std::sync::Arc<std::sync::OnceLock<String>>,
    /// Between an accepted `BeginCommit` and the next `EndCommit`.
    pub(super) commit_open: std::sync::atomic::AtomicBool,
    /// A later drop can invalidate a payload built from these reads, even
    /// when another tool call performs the drop.
    pub(super) staged_read: std::sync::OnceLock<String>,
    /// Every item read so far, to compare an update with. A recovering
    /// commit's scoped client shares it.
    pub(super) read_items: std::sync::Arc<std::sync::Mutex<unread_fields::ReadItems>>,
    /// What the updates reset. A recovering commit's scoped client shares it.
    pub(super) settings_reset: std::sync::Arc<std::sync::Mutex<reset_settings::ResetSettings>>,
    #[cfg(test)]
    pub(super) test_timeouts: Option<TestTimeouts>,
}

/// `kiapi.common.commands.GetItems` → `GetItems`.
fn command_name(type_name: &str) -> &str {
    type_name.rsplit('.').next().unwrap_or(type_name)
}

/// Whether `command`, a short name, leaves the board as it is.
pub(super) fn is_read_command(command: &str) -> bool {
    command.starts_with("Get")
        || matches!(
            command,
            "Ping"
                | "SaveDocumentToString"
                | "CheckPadstackPresenceOnLayers"
                // Writes a file and leaves the board as it is.
                | "RunBoardJobExportSpecctraDsn"
        )
}

#[derive(Clone)]
pub(super) struct BoundBoardTarget {
    pub(super) requested: PathBuf,
    pub(super) document: kiapi::common::types::DocumentSpecifier,
}

/// Connect through NNG and bound its protocol negotiation. Closing the socket
/// cancels a dial still in progress.
fn dial_nng_within(
    socket: &nng::Socket,
    url: String,
    timeout: std::time::Duration,
) -> nng::Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let dial_socket = socket.clone();
    std::thread::spawn(move || {
        let _ = tx.send(dial_socket.dial(&url));
    });
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(_) => {
            socket.close();
            Err(nng::Error::TimedOut)
        }
    }
}

impl KiCadIpcClient {
    /// Create a client connecting to the given IPC socket path.
    /// If empty, tries KICAD_API_SOCKET environment variable.
    ///
    /// This is the last-resort fallback for embedders that construct a client
    /// directly. Copperpour's server resolves the address once at startup — config
    /// file, then the env var, then [`crate::socket::detect_ipc_address`] — and
    /// hands the result in, so an empty path here means that resolution already
    /// came up empty.
    pub fn new(socket_path: impl Into<String>) -> Self {
        let path = socket_path.into();
        let effective_path = if path.is_empty() {
            std::env::var("KICAD_API_SOCKET").unwrap_or_default()
        } else {
            path
        };
        KiCadIpcClient {
            socket_path: effective_path,
            ambiguous_candidates: Vec::new(),
            kicad_token: std::env::var("KICAD_API_TOKEN").unwrap_or_default(),
            client_name: format!("copperpour-{}", std::process::id()),
            bound_board: std::sync::Mutex::new(None),
            recovery: None,
            accepted_change: Default::default(),
            commit_open: std::sync::atomic::AtomicBool::new(false),
            staged_read: Default::default(),
            read_items: Default::default(),
            settings_reset: Default::default(),
            #[cfg(test)]
            test_timeouts: None,
        }
    }

    #[cfg(test)]
    pub(super) fn with_test_timeouts(mut self, timeouts: TestTimeouts) -> Self {
        self.test_timeouts = Some(timeouts);
        self
    }

    pub(super) fn command_recv_timeout(&self) -> std::time::Duration {
        #[cfg(test)]
        if let Some(timeouts) = self.test_timeouts {
            return timeouts.command_recv;
        }
        COMMAND_RECV_TIMEOUT
    }

    pub(super) fn save_document_recv_timeout(&self) -> std::time::Duration {
        #[cfg(test)]
        if let Some(timeouts) = self.test_timeouts {
            return timeouts.save_document_recv;
        }
        SAVE_DOCUMENT_RECV_TIMEOUT
    }

    /// A client for an endpoint detection could not settle: several sockets
    /// qualify and not exactly one answered (`IpcDetection::Ambiguous`).
    ///
    /// It has no address, and `KICAD_API_SOCKET` is not consulted either:
    /// every request fails as not configured, naming `candidates`, and none
    /// of them is dialled. The candidates are the ones detection already
    /// found, so building this refusal costs no second round of Pings.
    pub fn ambiguous(candidates: Vec<String>) -> Self {
        let mut client = Self::new("");
        client.socket_path.clear();
        client.ambiguous_candidates = candidates;
        client
    }

    /// Create a client with an explicit API token.
    ///
    /// KiCad supplies this token to executable plugins through
    /// `KICAD_API_TOKEN`. This constructor is useful for clients that obtain
    /// the connection details through another discovery mechanism.
    pub fn new_with_token(socket_path: impl Into<String>, token: impl Into<String>) -> Self {
        let mut client = Self::new(socket_path);
        client.kicad_token = token.into();
        client
    }

    pub(super) fn dial_url(&self) -> String {
        // inproc:// is same-process only and lets mock editors avoid TCP port races.
        if self.socket_path.starts_with("ipc://")
            || self.socket_path.starts_with("tcp://")
            || self.socket_path.starts_with("inproc://")
        {
            self.socket_path.clone()
        } else {
            format!("ipc://{}", self.socket_path)
        }
    }

    /// A fresh NNG dial can establish that the old peer is gone while a
    /// request on another connection is still waiting for its reply. Only
    /// an explicit refusal or missing listener is evidence of absence.
    pub fn no_listener_within(&self, timeout: std::time::Duration) -> bool {
        if self.socket_path.is_empty() {
            return false;
        }
        let Ok(socket) = nng::Socket::new(nng::Protocol::Req0) else {
            return false;
        };
        dial_nng_within(&socket, self.dial_url(), timeout).is_err_and(|error| {
            UnreachableReason::from_dial_error(error) == UnreachableReason::NoListener
        })
    }

    /// Send a protobuf command and return the response Any.
    pub(super) fn send_command(
        &self,
        command: &impl Message,
        type_name: &str,
    ) -> Result<Option<prost_types::Any>> {
        self.send_command_with_deadline(command, type_name, self.command_recv_timeout(), None)
    }

    /// As [`Self::send_command`], for a caller whose own deadline is shorter
    /// than [`COMMAND_RECV_TIMEOUT`]: `recv_timeout` is how long this one call
    /// may wait (both at the per-endpoint commit gate and for KiCad's reply).
    /// Timing out that way is an ordinary command failure, not a
    /// [`TransportUnreachable`] one — the caller ran out of patience, which is
    /// no evidence about the endpoint.
    ///
    /// The deadline bounds only the gate wait and remaining receive budget;
    /// dialing and sending keep the normal transport timeouts so a small
    /// remaining budget on a live endpoint cannot turn into a dial timeout
    /// (`HandshakeFailed` / `TransportUnreachable`).
    pub(super) fn send_command_within(
        &self,
        command: &impl Message,
        type_name: &str,
        recv_timeout: std::time::Duration,
    ) -> Result<Option<prost_types::Any>> {
        let gate_deadline = std::time::Instant::now() + recv_timeout;
        self.send_command_impl(command, type_name, recv_timeout, Some(gate_deadline), None)
    }

    pub(super) fn send_command_with_deadline(
        &self,
        command: &impl Message,
        type_name: &str,
        recv_timeout: std::time::Duration,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<prost_types::Any>> {
        self.send_command_impl(command, type_name, recv_timeout, deadline, deadline)
    }

    fn send_command_impl(
        &self,
        command: &impl Message,
        type_name: &str,
        recv_timeout: std::time::Duration,
        gate_deadline: Option<std::time::Instant>,
        deadline: Option<std::time::Instant>,
    ) -> Result<Option<prost_types::Any>> {
        if self.socket_path.is_empty() {
            // Several sockets qualifying is the one unconfigured state the
            // user can settle in one step, so name them (#374).
            if !self.ambiguous_candidates.is_empty() {
                return Err(unreachable_error_with_candidates(
                    UnreachableReason::NotConfigured,
                    ambiguous_endpoint_message(&self.ambiguous_candidates),
                    self.ambiguous_candidates.clone(),
                ));
            }
            return Err(unreachable_error(
                UnreachableReason::NotConfigured,
                "KiCAD IPC socket path not configured. To fix: \
                 (1) in KiCAD, enable Preferences > Plugins > 'Enable KiCad API' \
                 (KiCad > Preferences on macOS) and copy the listed ipc:// address; \
                 (2) paste it into the 'IPC Socket' field of the Copperpour settings dialog \
                 (Tools > External Plugins > Copperpour) and save; \
                 (3) restart the AI client so the server rereads settings. \
                 Alternatively set ipc_socket_path in the plugin's settings.json or launch \
                 via KiCAD (which sets KICAD_API_SOCKET). \
                 Full guide: https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md",
            ));
        }

        let dial_url = self.dial_url();
        let gate = gate::EndpointGate::for_endpoint(&dial_url);
        let request_guard = gate.acquire_request(gate_deadline).map_err(|()| {
            anyhow::Error::new(CommitGateTimeout {
                command: type_name.to_string(),
            })
        })?;
        let command_kind = command_name(type_name);
        let read = is_read_command(command_kind);
        let mut staged_pending = None;
        if matches!(request_guard, gate::RequestGuard::Active(_)) {
            if let Some(pending) = gate.pending() {
                if !read {
                    return Err(
                        anyhow::Error::new(CommitBlocked).context(pending.blocked(type_name))
                    );
                }
                if !matches!(command_kind, "Ping" | "GetOpenDocuments" | "GetVersion") {
                    staged_pending = Some(pending.id);
                }
            } else if !read {
                self.check_staged_read(type_name)?;
            }
        }
        // Subtract any time spent waiting at the gate from the receive budget.
        let recv_timeout = gate_deadline.map_or(recv_timeout, |end| {
            recv_timeout.min(end.saturating_duration_since(std::time::Instant::now()))
        });

        let request = kiapi::common::ApiRequest {
            header: Some(kiapi::common::ApiRequestHeader {
                kicad_token: self.kicad_token.clone(),
                client_name: self.client_name.clone(),
            }),
            message: Some(pack_any(command, type_name)),
        };

        let request_bytes = request.encode_to_vec();
        debug!(
            "[BETA] IPC → {} ({} bytes) to {}",
            type_name,
            request_bytes.len(),
            crate::redact_endpoint(&self.socket_path)
        );

        // Connect via NNG req0 socket
        let socket =
            nng::Socket::new(nng::Protocol::Req0).context("Failed to create NNG socket")?;

        // Bound every step: a busy or wedged KiCAD must produce an error the
        // tools can surface, never an indefinite hang (the predecessor
        // project's sync/autoroute hangs blocked for >600 s on exactly this).
        // The receive bound is the caller's, so a caller on a deadline gets
        // its own answer back by then rather than this command's default.
        use nng::options::Options;
        let recovery_remaining = self.recovery_remaining()?;
        let before_deadline = |timeout| {
            deadline.map_or(timeout, |end| {
                std::cmp::min(
                    timeout,
                    end.saturating_duration_since(std::time::Instant::now()),
                )
            })
        };
        let recv_timeout = if let Some(window) = &self.recovery {
            let window = window
                .lock()
                .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?;
            recovery_remaining
                .unwrap_or(window.receive_timeout)
                .min(recv_timeout)
        } else {
            recv_timeout
        };
        #[cfg(feature = "test-hooks")]
        let recv_timeout = if test_hooks::reply_is_late(&self.socket_path, command_kind) {
            std::time::Duration::ZERO
        } else {
            recv_timeout
        };
        #[cfg(test)]
        if let Some(resend) = self.test_timeouts.and_then(|t| t.initial_resend_time) {
            socket.set_opt::<nng::options::protocol::reqrep::ResendTime>(Some(resend))?;
        }
        // Do not let the request timer retransmit a mutation while waiting
        // for its original reply. Peer-disconnect resends are an NNG protocol
        // limitation, so uncertainty still never authorizes automatic retry.
        if self.recovery.is_some() || deadline.is_some() {
            socket.set_opt::<nng::options::protocol::reqrep::ResendTime>(None)?;
        }
        let send_bound = || {
            before_deadline(
                recovery_remaining
                    .unwrap_or(COMMAND_SEND_TIMEOUT)
                    .min(COMMAND_SEND_TIMEOUT),
            )
        };
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(recv_timeout))
            .context("Failed to set NNG receive timeout")?;

        let diagnostic_dial_url = crate::redact_endpoint(&dial_url);
        let dial_error = |error: nng::Error| {
            let reason = UnreachableReason::from_dial_error(error);
            unreachable_error(
                reason,
                format!(
                    "Cannot connect to KiCad IPC at {diagnostic_dial_url}: {error}. {} Guide: \
                     https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md",
                    reason.explanation()
                ),
            )
        };
        if recovery_remaining.is_some() || deadline.is_some() {
            // A synchronous NNG dial can wait ten seconds for negotiation on a
            // silent listener (#531). Bound the dial and handshake by the
            // caller's deadline while still returning a refused dial at once.
            dial_nng_within(&socket, dial_url, send_bound()).map_err(dial_error)?;
        } else {
            socket.dial(&dial_url).map_err(dial_error)?;
        }

        // Send request
        socket
            .set_opt::<nng::options::SendTimeout>(Some(send_bound()))
            .context("Failed to set NNG send timeout")?;
        let msg = nng::Message::from(request_bytes.as_slice());
        socket.send(msg).map_err(|(_, error)| {
            unreachable_error(
                UnreachableReason::TransportError,
                format!("NNG send failed: {error}"),
            )
        })?;
        // A failed dial leaves the busy drop pending. A lost reply cannot authorize another.
        if command_kind == "EndCommit" {
            gate.consume_drop_permission();
        }
        // Compare the old token only with the Begin reply. If it is lost,
        // the next token may identify the instance that accepted Begin.
        let before_begin = (command_kind == "BeginCommit").then(|| gate.take_instance());

        // NNG cancels a req0 request when recv times out; a second recv would
        // be IncorrectState. Keep ONE receive alive through both windows and
        // judge lateness by arrival time, without sending the request again.
        let receive_started = std::time::Instant::now();
        let receive_config = (|| -> Result<()> {
            let timeout = if let Some(remaining) = self.recovery_remaining()? {
                remaining
            } else if let Some(window) = &self.recovery {
                recv_timeout
                    + window
                        .lock()
                        .map_err(|_| anyhow::anyhow!("recovery lock poisoned"))?
                        .budget
            } else {
                recv_timeout
            };
            socket.set_opt::<nng::options::RecvTimeout>(Some(before_deadline(timeout)))?;
            Ok(())
        })();
        receive_config.map_err(|error| {
            error.context(IpcOutcomeUnknown {
                command: type_name.into(),
                reason: "receive configuration failed after send".into(),
            })
        })?;
        let reply = socket.recv().map_err(|e| {
            anyhow::Error::new(IpcOutcomeUnknown {
                command: type_name.to_string(),
                reason: format!("NNG recv failed after send: {e}"),
            })
        })?;
        let late = self.recovery.is_some()
            && recovery_remaining.is_none()
            && receive_started.elapsed() >= recv_timeout;
        if late {
            let mut window = self
                .recovery
                .as_ref()
                .expect("checked recovery")
                .lock()
                .map_err(|_| IpcOutcomeUnknown {
                    command: type_name.into(),
                    reason: "recovery lock poisoned after late reply".into(),
                })?;
            window.deadline = Some(receive_started + recv_timeout + window.budget);
        }

        let malformed = |reason: String| {
            anyhow::Error::new(MalformedReply).context(IpcOutcomeUnknown {
                command: type_name.to_string(),
                reason,
            })
        };
        let response = kiapi::common::ApiResponse::decode(reply.as_slice())
            .map_err(|error| malformed(format!("Failed to decode ApiResponse: {error}")))?;

        // A response without an envelope status is malformed, not success.
        let status = response
            .status
            .as_ref()
            .ok_or_else(|| malformed("KiCad IPC response is missing its status".to_string()))?;
        let code = kiapi::common::ApiStatusCode::try_from(status.status).map_err(|_| {
            malformed(format!(
                "unknown response status code {}: {:?}",
                status.status, status.error_message
            ))
        })?;
        if let Some(header) = response.header.filter(|h| !h.kicad_token.is_empty()) {
            gate.observe_instance(&header.kicad_token, before_begin.as_deref());
        }
        // A late AS_BUSY still proves KiCad refused EndCommit before acting.
        if late && !(command_kind == "EndCommit" && code == kiapi::common::ApiStatusCode::AsBusy) {
            // BeginCommit has no known id yet; EndCommit may have published.
            // Neither may be followed by a blind drop.
            if type_name.ends_with("BeginCommit") || type_name.ends_with("EndCommit") {
                return Err(anyhow::Error::new(IpcOutcomeUnknown {
                    command: type_name.to_string(),
                    reason: "late transaction-boundary reply; no automatic rollback attempted"
                        .into(),
                }));
            }
            return Err(anyhow::Error::new(LateReply));
        }
        if code != kiapi::common::ApiStatusCode::AsOk {
            let msg = if status.error_message.is_empty() {
                format!("{:?}", code)
            } else {
                status.error_message.clone()
            };
            debug!("[BETA] IPC {} ← {}: {}", type_name, code.as_str_name(), msg);
            return Err(anyhow::Error::new(ApiStatusError {
                code: code as i32,
                code_name: code.as_str_name().to_string(),
                message: msg,
                command: command_name(type_name).to_string(),
                accepted_change: self.accepted_change.get().cloned(),
            }));
        }

        debug!("[BETA] IPC {} ← {}", type_name, code.as_str_name());
        if let Some(id) = staged_pending {
            let _ = self.staged_read.set(id);
        }
        // A change staged in an open commit lands only when the commit is
        // published, which `end_commit_reply` records.
        if !self.commit_open.load(std::sync::atomic::Ordering::SeqCst)
            && !read
            && !matches!(command_kind, "BeginCommit" | "EndCommit")
        {
            let _ = self.accepted_change.set(command_kind.to_string());
        }
        self.remember_read_items(response.message.as_ref());
        let mut message = response.message;
        if let Some(reply) = message.as_mut() {
            unread_fields::strip_kicad10_post_machining_in_reply(reply);
        }
        Ok(message)
    }
    /// Check if KiCAD is reachable.
    pub fn ping(&self) -> Result<bool> {
        Ok(self.ping_outcome().is_responsive())
    }

    /// Ping KiCad and report why it did not answer, when it did not.
    ///
    /// A request that never arrived ([`PingOutcome::Unreachable`]) is kept
    /// apart from one that did not complete and may have arrived
    /// ([`PingOutcome::RequestFailed`]),
    /// and only the former carries an [`UnreachableReason`].
    pub fn ping_outcome(&self) -> PingOutcome {
        let ping = kiapi::common::commands::Ping {};
        match self.send_command(&ping, "kiapi.common.commands.Ping") {
            Ok(_) => PingOutcome::Responsive,
            Err(e) => {
                // The address, because a failed ping never reaches a caller as
                // an error: callers that keep only `ping()`'s `false` leave the
                // server log as the one record of which endpoint went unheard.
                warn!(
                    "[BETA] Ping to {} failed: {}",
                    if self.socket_path.is_empty() {
                        "<unconfigured socket>".to_string()
                    } else {
                        crate::redact_endpoint(&self.socket_path)
                    },
                    e
                );
                // An unreachable failure's outermost context is already the
                // whole sentence; the chain below it is only the marker.
                match unreachable_reason(&e) {
                    Some(reason) => PingOutcome::Unreachable {
                        reason,
                        message: e.to_string(),
                    },
                    None => PingOutcome::RequestFailed {
                        message: format!("{e:#}"),
                        status: ApiStatusError::from_error(&e).and_then(|status| {
                            kiapi::common::ApiStatusCode::try_from(status.code).ok()
                        }),
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod diagnostic_tests {
    use super::*;

    #[test]
    fn receive_timeout_is_typed_unknown_not_unreachable() {
        use nng::options::Options;
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        let address = format!("inproc://timeout-marker-{}", std::process::id());
        socket.listen(&address).unwrap();
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        // The timeout only bounds the join; a request that arrives after it
        // (a loaded runner) is unanswered either way, which is what's tested.
        let worker = std::thread::spawn(move || {
            let _request = socket.recv();
            std::thread::sleep(std::time::Duration::from_millis(100));
        });
        let error = KiCadIpcClient::new(address)
            .send_command_within(
                &kiapi::common::commands::Ping {},
                "kiapi.common.commands.Ping",
                std::time::Duration::from_millis(20),
            )
            .unwrap_err();
        assert!(error.downcast_ref::<IpcOutcomeUnknown>().is_some());
        assert!(!is_transport_unreachable(&error));
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Uncertain(_)
        ));
        worker.join().unwrap();
    }

    #[test]
    fn dial_failure_does_not_expose_endpoint_secrets() {
        let endpoint = "tcp://user:secret@127.0.0.1:1?token=hidden#detail";
        let client = KiCadIpcClient::new(endpoint);
        let error = client
            .send_command(
                &kiapi::common::commands::Ping {},
                "kiapi.common.commands.Ping",
            )
            .expect_err("the deliberately unusable endpoint must not answer");
        let diagnostic = format!("{error:#}");

        assert!(diagnostic.contains("[redacted]"), "{diagnostic}");
        assert!(!diagnostic.contains("secret"), "{diagnostic}");
        assert!(!diagnostic.contains("hidden"), "{diagnostic}");
    }

    #[cfg(unix)]
    #[test]
    fn no_listener_probe_keeps_a_silent_listener_distinct_from_a_stale_socket() {
        use std::os::unix::net::UnixListener;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("api.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let client = KiCadIpcClient::new(path.to_str().unwrap());
        // A process that accepts connections but never negotiates NNG is
        // ambiguous. The same socket pathname after it closes is stale.
        assert!(!client.no_listener_within(Duration::from_millis(100)));
        drop(listener);
        assert!(path.exists());
        assert!(client.no_listener_within(Duration::from_secs(2)));
    }

    #[test]
    fn each_dial_error_maps_to_the_reason_whose_fix_applies() {
        use UnreachableReason::*;
        let cases = [
            (nng::Error::ConnectionRefused, NoListener),
            (nng::Error::EntryNotFound, NoListener),
            (nng::Error::PermissionDenied, AccessDenied),
            (nng::Error::TimedOut, HandshakeFailed),
            (nng::Error::Closed, HandshakeFailed),
            (nng::Error::ConnectionShutdown, HandshakeFailed),
            (nng::Error::ConnectionReset, HandshakeFailed),
            (nng::Error::ConnectionAborted, HandshakeFailed),
            (nng::Error::Protocol, HandshakeFailed),
            (nng::Error::AddressInvalid, TransportError),
            (nng::Error::OutOfMemory, TransportError),
        ];
        for (error, expected) in cases {
            assert_eq!(
                UnreachableReason::from_dial_error(error),
                expected,
                "{error:?}"
            );
        }
    }

    /// NNG's POSIX errno table has no `ENOTCONN`, so a peer that closes before
    /// negotiation can surface as a raw errno on macOS (#711). Only that errno
    /// joins `HandshakeFailed`; any other raw errno stays a transport error.
    #[cfg(unix)]
    #[test]
    fn a_raw_enotconn_dial_error_is_a_failed_handshake() {
        use UnreachableReason::*;
        let cases = [
            (
                nng::Error::SystemErr(libc::ENOTCONN as u32),
                HandshakeFailed,
            ),
            (nng::Error::SystemErr(libc::EIO as u32), TransportError),
        ];
        for (error, expected) in cases {
            assert_eq!(
                UnreachableReason::from_dial_error(error),
                expected,
                "{error:?}"
            );
        }
    }

    #[test]
    fn every_reason_has_a_distinct_name_and_its_own_explanation() {
        use UnreachableReason::*;
        let all = [
            NotConfigured,
            NoListener,
            AccessDenied,
            HandshakeFailed,
            TransportError,
        ];
        let names: std::collections::HashSet<_> = all.iter().map(|r| r.as_str()).collect();
        let explanations: std::collections::HashSet<_> =
            all.iter().map(|r| r.explanation()).collect();
        assert_eq!(names.len(), all.len());
        assert_eq!(explanations.len(), all.len());
        assert!(
            AccessDenied
                .explanation()
                .contains("same operating-system user")
        );
    }

    /// An ambiguous client refuses as not configured, names every
    /// candidate, and dials none of them: the addresses below do not exist,
    /// so a dial would report `no_listener` instead.
    #[test]
    fn an_ambiguous_client_names_the_candidates_and_dials_none() {
        let client = KiCadIpcClient::ambiguous(vec![
            "ipc:///nonexistent/kicad/api.sock".into(),
            "ipc:///nonexistent/kicad/api-42.sock".into(),
        ]);
        let outcome = client.ping_outcome();
        assert_eq!(
            outcome.failure_kind(),
            Some("not_configured"),
            "{outcome:?}"
        );
        let error = client.get_open_documents().unwrap_err();
        assert!(is_transport_unreachable(&error));
        let message = format!("{error:#}");
        assert!(message.contains("api.sock"), "{message}");
        assert!(message.contains("api-42.sock"), "{message}");
        assert!(message.contains("none was picked"), "{message}");
    }

    #[test]
    fn an_unconfigured_client_reports_not_configured() {
        let mut client = KiCadIpcClient::new("");
        client.socket_path.clear();
        let outcome = client.ping_outcome();
        assert!(!outcome.is_responsive());
        assert_eq!(
            outcome.failure_kind(),
            Some("not_configured"),
            "{outcome:?}"
        );
        assert!(!client.ping().unwrap());
    }

    #[test]
    fn the_reason_is_read_from_the_marker_never_from_the_text() {
        let lookalike =
            anyhow::anyhow!("Cannot connect to KiCad IPC at ipc://x: Permission denied");
        assert_eq!(unreachable_reason(&lookalike), None);

        let marked = unreachable_error(UnreachableReason::AccessDenied, "refused")
            .context("outer context")
            .context("outermost context");
        assert_eq!(
            unreachable_reason(&marked),
            Some(UnreachableReason::AccessDenied)
        );
        assert!(is_transport_unreachable(&marked));
    }

    #[test]
    fn a_marker_built_the_old_way_still_classifies_as_unreachable() {
        // `TransportUnreachable` stays a constructible unit struct (#535
        // review): code that builds one without a reason must still compile
        // and still be treated as unreachable, just unclassified.
        let bare = anyhow::Error::new(TransportUnreachable).context("caller context");
        assert!(is_transport_unreachable(&bare));
        assert!(matches!(
            IpcFailure::from_error(anyhow::Error::new(TransportUnreachable)),
            IpcFailure::Unreachable { .. }
        ));
        assert_eq!(
            unreachable_reason(&bare),
            Some(UnreachableReason::TransportError)
        );
    }

    #[test]
    fn a_classified_failure_renders_its_chain_as_a_string_context_did() {
        let error = unreachable_error(UnreachableReason::NoListener, "Cannot connect to KiCad");
        assert_eq!(error.to_string(), "Cannot connect to KiCad");
        assert_eq!(
            format!("{error:#}"),
            "Cannot connect to KiCad: KiCad IPC transport unreachable"
        );
    }
}

#[cfg(test)]
mod accepted_change_tests {
    use super::*;
    use kiapi::common::ApiStatusCode::{self, AsBadRequest, AsBusy, AsNotReady, AsOk};
    use kiapi::common::commands::{CommitAction, Ping};

    const END_COMMIT_RESPONSE: &str = "kiapi.common.commands.EndCommitResponse";

    /// A KiCad answering each command in `refused` with its status
    /// (`EndCommit` only when it publishes) and everything else with `AS_OK`.
    /// Close the socket to stop it.
    fn kicad(
        name: &str,
        refused: &'static [(&'static str, ApiStatusCode)],
        drop_reply_type: &'static str,
    ) -> (String, nng::Socket) {
        let address = format!("inproc://accepted-change-{}-{name}", std::process::id());
        let socket = nng::Socket::new(nng::Protocol::Rep0).unwrap();
        socket.listen(&address).unwrap();
        // Bounds the worker, should a test stop before it closes the socket.
        use nng::options::Options;
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(std::time::Duration::from_secs(30)))
            .unwrap();
        let worker = socket.clone();
        std::thread::spawn(move || {
            while let Ok(message) = worker.recv() {
                let request = kiapi::common::ApiRequest::decode(message.as_slice()).unwrap();
                let command = request.message.unwrap();
                let name = command_name(&command.type_url).to_owned();
                let publishing = name != "EndCommit"
                    || kiapi::common::commands::EndCommit::decode(command.value.as_slice())
                        .unwrap()
                        .action()
                        == CommitAction::CmaCommit;
                let refusal = refused
                    .iter()
                    .find(|(command, _)| *command == name && publishing)
                    .map(|(_, status)| *status);
                let body = match name.as_str() {
                    "BeginCommit" => Some(pack_any(
                        &kiapi::common::commands::BeginCommitResponse {
                            id: Some(kiapi::common::types::Kiid { value: "c".into() }),
                        },
                        "kiapi.common.commands.BeginCommitResponse",
                    )),
                    "EndCommit" => Some(pack_any(
                        &kiapi::common::commands::EndCommitResponse {},
                        if publishing {
                            END_COMMIT_RESPONSE
                        } else {
                            drop_reply_type
                        },
                    )),
                    _ => None,
                };
                let reply = kiapi::common::ApiResponse {
                    status: Some(kiapi::common::ApiResponseStatus {
                        status: refusal.unwrap_or(AsOk) as i32,
                        error_message: String::new(),
                    }),
                    header: None,
                    message: body.filter(|_| refusal.is_none()),
                };
                let reply = nng::Message::from(reply.encode_to_vec().as_slice());
                if worker.send(reply).is_err() {
                    break;
                }
            }
        });
        (address, socket)
    }

    fn send(client: &KiCadIpcClient, command: &str) -> Result<()> {
        client
            .send_command(&Ping {}, &format!("kiapi.common.commands.{command}"))
            .map(|_| ())
    }

    /// KiCad's busy answer to `command`, as a refusal of a call that
    /// changed nothing.
    fn refused(client: &KiCadIpcClient, command: &str) {
        let error = send(client, command).unwrap_err();
        assert!(ApiStatusError::refused_before_any_change(&error).is_some());
        assert!(matches!(
            IpcFailure::from_error(error),
            IpcFailure::Rejected { status: Some(status), .. } if status == "AS_BUSY"
        ));
    }

    /// KiCad's busy answer to `command` after a change stood: no status a
    /// caller could type as a refusal, and a message naming the change.
    fn after_change(client: &KiCadIpcClient, command: &str) -> String {
        let error = send(client, command).unwrap_err();
        assert!(ApiStatusError::refused_before_any_change(&error).is_none());
        let IpcFailure::Rejected {
            message,
            status: None,
        } = IpcFailure::from_error(error)
        else {
            panic!("a busy answer after a standing change must not read as a refusal");
        };
        message
    }

    /// KiCad answering busy is a refusal until a change of the same client
    /// stands, and a failure naming that change after it (#1282). A change
    /// staged in a commit KiCad would not publish, and that was dropped, does
    /// not stand; one made after that commit does.
    #[test]
    fn a_busy_answer_is_a_refusal_only_until_a_change_stands() {
        let (address, kicad_socket) = kicad(
            "outside",
            &[
                ("GetItems", AsBusy),
                ("GetNets", AsNotReady),
                ("GetVersion", AsBadRequest),
            ],
            END_COMMIT_RESPONSE,
        );
        let client = KiCadIpcClient::new(&address);
        for read in [
            "Ping",
            "GetOpenDocuments",
            "SaveDocumentToString",
            "CheckPadstackPresenceOnLayers",
            "RunBoardJobExportSpecctraDsn",
        ] {
            send(&client, read).unwrap();
        }
        refused(&client, "GetItems");
        send(&client, "UpdateItems").unwrap();
        let message = after_change(&client, "GetItems");
        assert!(
            message
                .contains("KiCad answered GetItems with AS_BUSY after it had accepted UpdateItems"),
            "{message}"
        );
        assert!(after_change(&client, "GetNets").contains("with AS_NOT_READY"));
        // Any other answer keeps its status, as before.
        assert!(matches!(
            IpcFailure::from_error(send(&client, "GetVersion").unwrap_err()),
            IpcFailure::Rejected { status: Some(status), .. } if status == "AS_BAD_REQUEST"
        ));
        kicad_socket.close();

        let (address, kicad_socket) = kicad(
            "dropped",
            &[("EndCommit", AsBusy), ("GetItems", AsBusy)],
            END_COMMIT_RESPONSE,
        );
        let client = KiCadIpcClient::new(&address);
        let dropped = client
            .run_commit("staged", |client| send(client, "UpdateItems"))
            .unwrap_err();
        assert!(matches!(
            IpcFailure::from_error(dropped),
            IpcFailure::Rejected { status: Some(status), .. } if status == "AS_BUSY"
        ));
        refused(&client, "GetItems");
        send(&client, "UpdateItems").unwrap();
        assert!(after_change(&client, "GetItems").contains("accepted UpdateItems"));
        kicad_socket.close();

        let (address, kicad_socket) =
            kicad("published", &[("GetItems", AsBusy)], END_COMMIT_RESPONSE);
        let client = KiCadIpcClient::new(&address);
        client
            .run_commit("published", |client| send(client, "UpdateItems"))
            .unwrap();
        assert!(after_change(&client, "GetItems").contains("accepted a published commit"));
        kicad_socket.close();
    }

    #[test]
    fn an_unverified_drop_keeps_the_commit_uncertain_after_any_refusal() {
        for (case, refused) in [
            ("before-publish", &[("GetItems", AsBusy)][..]),
            ("publish", &[("EndCommit", AsBusy)][..]),
            ("other-operation-error", &[("GetItems", AsBadRequest)][..]),
            ("other-publish-error", &[("EndCommit", AsBadRequest)][..]),
        ] {
            let (address, socket) = kicad(case, refused, "kiapi.common.commands.PingResponse");
            let client = KiCadIpcClient::new(address);
            let error = client
                .run_commit("staged", |client| {
                    send(client, "UpdateItems")?;
                    send(client, "GetItems")
                })
                .unwrap_err();
            assert!(ApiStatusError::refused_before_any_change(&error).is_none());
            let IpcFailure::Uncertain(reason) = IpcFailure::from_error(error) else {
                panic!("{case}: unconfirmed rollback");
            };
            assert!(reason.contains("drop reply did not carry an EndCommitResponse"));
            assert!(
                send(&client, "UpdateItems")
                    .unwrap_err()
                    .is::<IpcOutcomeUnknown>()
            );
            socket.close();
        }
    }
}
