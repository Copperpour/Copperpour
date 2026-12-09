use copperpour_ipc::gen::kiapi;
use prost::Message;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// `dir` as Copperpour spells a path it derived from a file under it: resolved,
/// so a symlink or an 8.3 short name such as `RUNNER~1` in `%TEMP%` is expanded,
/// and without Windows' `\\?\` prefix. Tests build an expected editor-lock path
/// on it rather than on `kicad_editor_lock_path`, the code under test (#598).
pub(crate) fn resolved_dir(dir: &Path) -> PathBuf {
    let resolved = dir.canonicalize().unwrap();
    let text = resolved.to_str().unwrap();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
}

/// An older journal whose second target receives an external save during replay.
pub(crate) fn arm_late_save_during_recovery(dir: &Path) -> PathBuf {
    let journal = write_recovery_journal(dir, "before");
    copperpour_sexp::writer::test_hooks::save_before_final_check(&dir.join("b.txt"), "external");
    journal
}

pub(crate) fn write_recovery_journal(dir: &Path, second_on_disk: &str) -> PathBuf {
    let journal = dir.join(".copperpour-transaction-interrupted.json");
    let contents = serde_json::json!({
        "version": 1, "id": "interrupted",
        "entries": [
            {"path": "a.txt", "expected": "before", "replacement": "after"},
            {"path": "b.txt", "expected": "before", "replacement": "after"}
        ]
    });
    std::fs::write(dir.join("a.txt"), "before").unwrap();
    std::fs::write(dir.join("b.txt"), second_on_disk).unwrap();
    std::fs::write(&journal, contents.to_string()).unwrap();
    journal
}

pub(crate) fn assert_recovery_targets(dir: &Path, first_applied: bool) {
    let first = if first_applied { "after" } else { "before" };
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), first);
    assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"external");
}

/// Give `handler` an issue reporter with capture on, automatic sending off,
/// an empty store of its own and a transport that counts what it would send.
#[cfg(feature = "issue-reporting")]
pub(crate) fn isolated_issue_reporter(
    handler: &crate::mcp::handler::McpHandler,
) -> (
    tempfile::TempDir,
    std::sync::Arc<crate::issue_reporting::IssueReporter>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    use crate::issue_reporting::{IssueReporter, IssueReportingConfig};
    use std::sync::atomic::AtomicUsize;
    use std::sync::Arc;

    struct RecordingTransport(Arc<AtomicUsize>);

    impl sentry::Transport for RecordingTransport {
        fn send_envelope(&self, _: sentry::Envelope) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl sentry::TransportFactory for RecordingTransport {
        fn create_transport(&self, _: &sentry::ClientOptions) -> Arc<dyn sentry::Transport> {
            Arc::new(Self(self.0.clone()))
        }
    }

    let store = tempfile::tempdir().unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let reporter = Arc::new(IssueReporter::with_overrides(
        IssueReportingConfig {
            enabled: true,
            capture: true,
            automatic: false,
        },
        None,
        Some(store.path().to_path_buf()),
        Some(crate::issue_reporting::DEFAULT_SENTRY_DSN.to_string()),
        Some(Arc::new(RecordingTransport(sent.clone()))),
        "stdio".to_string(),
        None,
    ));
    handler.set_issue_reporter(reporter.clone());
    let config = reporter.effective_config();
    assert!(config.enabled && config.capture && !config.automatic);
    assert!(reporter.list_pending().is_empty());
    (store, reporter, sent)
}

/// An already-listening in-process KiCad IPC double.
///
/// The guard owns the endpoint for its entire lifetime. Dropping it closes the
/// shared NNG socket, wakes the receive loop, joins the worker, and releases
/// the endpoint name. Tests therefore never probe and relinquish a TCP port or
/// leave a detached mock thread behind.
///
/// The worker has no receive timeout, so idling never ends it. A timeout would
/// end it while the guard keeps the socket open, so a request sent after a long
/// idle (a loaded runner, Copperpour/Copperpour#271) is accepted and never
/// answered.
pub(crate) struct MockIpcServer {
    address: String,
    control: nng::Socket,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl MockIpcServer {
    pub(crate) fn spawn(
        purpose: &str,
        respond: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
    ) -> Self {
        static NEXT_SERVER: AtomicU64 = AtomicU64::new(0);
        let sequence = NEXT_SERVER.fetch_add(1, Ordering::Relaxed);
        Self::spawn_at(
            format!(
                "inproc://copperpour-core-{}-{sequence}-{purpose}",
                std::process::id()
            ),
            respond,
        )
    }

    /// A KiCad double that answers every request with `AS_NOT_READY`, as
    /// KiCad does while an editor loads or a modal dialog holds it.
    pub(crate) fn not_ready(purpose: &str) -> Self {
        Self::spawn(purpose, |_| kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsNotReady as i32,
                error_message: "KiCad is not ready".to_string(),
            }),
            header: None,
            message: None,
        })
    }

    /// As [`Self::spawn`], on an endpoint the caller names.
    ///
    /// Lets one test replace the KiCad behind a *running* server without
    /// rebuilding it — the only way to exercise a session whose editor changes
    /// under it, since the endpoint is fixed when the server is configured.
    /// The previous guard must be dropped first; it releases the name.
    pub(crate) fn spawn_at(
        address: String,
        respond: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
    ) -> Self {
        Self::spawn_at_with_optional_reply(address, move |request| Some(respond(request)))
    }

    /// As [`Self::spawn_at`], with `None` closing the listening socket without a reply.
    pub(crate) fn spawn_at_with_optional_reply(
        address: String,
        respond: impl Fn(kiapi::common::ApiRequest) -> Option<kiapi::common::ApiResponse>
            + Send
            + 'static,
    ) -> Self {
        Self::spawn_at_raw(address, move |request| {
            respond(request).map(|response| response.encode_to_vec())
        })
    }

    /// As [`Self::spawn_at_with_optional_reply`], replying with the bytes
    /// `respond` returns, which need not be an `ApiResponse`.
    pub(crate) fn spawn_at_raw(
        address: String,
        respond: impl Fn(kiapi::common::ApiRequest) -> Option<Vec<u8>> + Send + 'static,
    ) -> Self {
        let socket = nng::Socket::new(nng::Protocol::Rep0).expect("mock rep socket");
        socket.listen(&address).expect("mock listen");

        let control = socket.clone();
        let worker = std::thread::spawn(move || {
            while let Ok(message) = socket.recv() {
                let Ok(request) = kiapi::common::ApiRequest::decode(message.as_slice()) else {
                    break;
                };
                let Some(response) = respond(request) else {
                    socket.close();
                    break;
                };
                let output = nng::Message::from(response.as_slice());
                if socket.send(output).is_err() {
                    break;
                }
            }
        });

        Self {
            address,
            control,
            worker: Some(worker),
        }
    }

    pub(crate) fn address(&self) -> &str {
        &self.address
    }
}

impl Drop for MockIpcServer {
    fn drop(&mut self) {
        self.control.close();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// A `tools/call` of `tool` through the MCP handler, every toolset loaded and
/// issue capture on in a store of its own: whether it answered with
/// `isError`, its answer parsed, and how many issue reports it captured.
pub(crate) async fn served_tool(
    tool: &str,
    arguments: serde_json::Value,
) -> (bool, serde_json::Value, usize) {
    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-served-tool.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    #[cfg(feature = "issue-reporting")]
    let (_store, reporter, _sent) = isolated_issue_reporter(&handler);
    let result = handler
        .handle_message(serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .unwrap()
        .result
        .expect("tools/call returned a JSON-RPC result");
    #[cfg(feature = "issue-reporting")]
    let captured = reporter.list_pending().len();
    #[cfg(not(feature = "issue-reporting"))]
    let captured = 0;
    let text = result["content"][0]["text"].as_str().unwrap();
    (
        result["isError"] == true,
        serde_json::from_str(text).unwrap(),
        captured,
    )
}

/// `source` with the symbol `old` named `new`, and every symbol whose name
/// starts with `old_` and a digit, as its unit blocks are (`old_<unit>_<body style>`);
/// fields and the `(extends …)` of other symbols stay as they are.
pub(crate) fn spelled(source: &str, old: &str, new: &str) -> String {
    (0..10).fold(
        source.replace(
            &format!("(symbol \"{old}\"\n"),
            &format!("(symbol \"{new}\"\n"),
        ),
        |text, unit| {
            text.replace(
                &format!("(symbol \"{old}_{unit}"),
                &format!("(symbol \"{new}_{unit}"),
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nng::options::Options;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// How long closing the socket and joining the worker may take.
    const PROMPT_RELEASE: Duration = Duration::from_secs(1);

    /// Drops the guard and asserts it finished promptly. The drop runs on its
    /// own thread: with no receive timeout, a guard that never woke the worker
    /// would otherwise hang the test instead of failing it.
    fn drop_promptly(server: MockIpcServer) {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            drop(server);
            let _ = done.send(());
        });
        assert!(
            finished.recv_timeout(PROMPT_RELEASE).is_ok(),
            "dropping the guard took over {PROMPT_RELEASE:?}; it must close the socket to wake the worker"
        );
    }

    /// Under `PROMPT_RELEASE`, so a joining guard sets the flag in time.
    const WORKER_EXIT_PAUSE: Duration = Duration::from_millis(200);

    /// How long `responder_failure_still_releases_the_endpoint` waits for a
    /// panicked worker to finish unwinding after the client's receive times out.
    const WORKER_EXIT_WAIT: Duration = Duration::from_secs(5);

    /// Polls `exited` until it turns `true` or `timeout` elapses.
    fn wait_for_exit(exited: &AtomicBool, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if exited.load(Ordering::SeqCst) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Moved into a responder, so the worker drops it only as it exits. The
    /// pause keeps the flag clear for a guard that detaches the worker instead
    /// of joining it.
    struct WorkerExit(Arc<AtomicBool>);

    impl Drop for WorkerExit {
        fn drop(&mut self) {
            std::thread::sleep(WORKER_EXIT_PAUSE);
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// As [`MockIpcServer::spawn`], with a flag the worker sets as it exits.
    fn spawn_witnessed(
        purpose: &str,
        respond: impl Fn(kiapi::common::ApiRequest) -> kiapi::common::ApiResponse + Send + 'static,
    ) -> (MockIpcServer, Arc<AtomicBool>) {
        let exited = Arc::new(AtomicBool::new(false));
        let witness = WorkerExit(Arc::clone(&exited));
        let server = MockIpcServer::spawn(purpose, move |request| {
            let _ = &witness;
            respond(request)
        });
        (server, exited)
    }

    fn ok_response() -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: kiapi::common::ApiStatusCode::AsOk as i32,
                error_message: String::new(),
            }),
            header: None,
            message: None,
        }
    }

    fn round_trip(server: &MockIpcServer) {
        let socket = nng::Socket::new(nng::Protocol::Req0).expect("mock client socket");
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(Duration::from_secs(1)))
            .expect("client timeout");
        socket.dial(server.address()).expect("server is ready");
        let request = kiapi::common::ApiRequest {
            header: None,
            message: None,
        };
        socket
            .send(nng::Message::from(request.encode_to_vec().as_slice()))
            .expect("request");
        let response = socket.recv().expect("response");
        let response = kiapi::common::ApiResponse::decode(response.as_slice()).expect("decode");
        assert_eq!(
            response.status.expect("status").status,
            kiapi::common::ApiStatusCode::AsOk as i32
        );
    }

    #[test]
    fn returned_server_is_already_bound_and_responsive() {
        let server = MockIpcServer::spawn("ready", |_| ok_response());
        round_trip(&server);
    }

    /// Checks the option, since no idle test can outwait every finite timeout.
    #[test]
    fn worker_has_no_idle_deadline() {
        let server = MockIpcServer::spawn("idle", |_| ok_response());
        assert_eq!(
            server
                .control
                .get_opt::<nng::options::RecvTimeout>()
                .expect("receive timeout"),
            None,
            "the worker must wait for requests until the guard closes its socket"
        );
    }

    /// `docs/TESTING_AND_RELEASE.md`: IPC doubles in this crate use this guard.
    /// A hand-rolled `Rep0` worker in a detached thread can only end on a
    /// receive timeout, which a loaded runner outwaits
    /// (Copperpour/Copperpour#272).
    #[test]
    fn no_other_kicad_double_listens_in_this_crate() {
        fn sources(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read source dir") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    sources(&path, found);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    found.push(path);
                }
            }
        }
        let crate_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        sources(&crate_dir.join("src"), &mut files);
        sources(&crate_dir.join("tests"), &mut files);
        let hand_rolled: Vec<_> = files
            .iter()
            .filter(|path| !path.ends_with("src/test_support.rs"))
            .filter(|path| {
                std::fs::read_to_string(path)
                    .expect("read source")
                    .contains("Protocol::Rep0")
            })
            .collect();
        assert!(
            hand_rolled.is_empty(),
            "use test_support::MockIpcServer instead of a Rep0 socket in {hand_rolled:?}"
        );
    }

    #[test]
    fn concurrent_servers_own_distinct_endpoints() {
        let servers: Vec<_> = (0..64)
            .map(|_| MockIpcServer::spawn("parallel", |_| ok_response()))
            .collect();
        let addresses: HashSet<_> = servers.iter().map(MockIpcServer::address).collect();
        assert_eq!(addresses.len(), servers.len());
        for server in &servers {
            round_trip(server);
        }
    }

    #[test]
    fn dropping_the_guard_closes_and_releases_its_endpoint() {
        let (server, exited) = spawn_witnessed("release", |_| ok_response());
        let address = server.address().to_string();
        drop_promptly(server);
        assert!(exited.load(Ordering::SeqCst), "the worker must have exited");

        let replacement = nng::Socket::new(nng::Protocol::Rep0).expect("replacement socket");
        replacement
            .listen(&address)
            .expect("the dropped guard releases the in-process endpoint");
    }

    #[test]
    fn responder_failure_still_releases_the_endpoint() {
        let (server, exited) =
            spawn_witnessed("failed-response", |_| panic!("mock responder failed"));
        let address = server.address().to_string();
        let socket = nng::Socket::new(nng::Protocol::Req0).expect("mock client socket");
        socket
            .set_opt::<nng::options::RecvTimeout>(Some(Duration::from_millis(100)))
            .expect("client timeout");
        socket.dial(server.address()).expect("server is ready");
        let request = kiapi::common::ApiRequest {
            header: None,
            message: None,
        };
        socket
            .send(nng::Message::from(request.encode_to_vec().as_slice()))
            .expect("request");
        assert!(socket.recv().is_err(), "failed responder must not reply");
        // The panic ends the worker on its own, before the guard is dropped;
        // only the endpoint check below depends on `Drop` here. Wait with a
        // deadline because `socket.recv()` returns on the client's
        // `RecvTimeout`, which can fire before the worker finishes unwinding
        // and dropping `WorkerExit` (#727).
        assert!(
            wait_for_exit(&exited, WORKER_EXIT_WAIT),
            "the failed worker must have exited within {WORKER_EXIT_WAIT:?}"
        );
        drop(socket);
        drop_promptly(server);

        let replacement = nng::Socket::new(nng::Protocol::Rep0).expect("replacement socket");
        replacement
            .listen(&address)
            .expect("a failed worker must not leak its endpoint");
    }

    #[test]
    fn repeated_fixture_lifecycles_remain_ready_and_releasable() {
        for _ in 0..32 {
            let server = MockIpcServer::spawn("repeated", |_| ok_response());
            round_trip(&server);
            let address = server.address().to_string();
            drop_promptly(server);

            let replacement = nng::Socket::new(nng::Protocol::Rep0).expect("replacement socket");
            replacement
                .listen(&address)
                .expect("each fixture lifecycle releases its endpoint");
        }
    }

    #[test]
    fn wait_for_exit_observes_delayed_flag() {
        let exited = Arc::new(AtomicBool::new(false));
        let setter = Arc::clone(&exited);
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            setter.store(true, Ordering::SeqCst);
        });
        assert!(
            wait_for_exit(&exited, Duration::from_secs(2)),
            "wait_for_exit must wait for a flag set before the deadline"
        );
        handle.join().expect("setter thread");
    }

    #[test]
    fn wait_for_exit_times_out_when_flag_never_sets() {
        let exited = AtomicBool::new(false);
        assert!(
            !wait_for_exit(&exited, Duration::from_millis(30)),
            "wait_for_exit must return false once the deadline expires"
        );
    }
}
