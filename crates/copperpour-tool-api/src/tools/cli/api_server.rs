//! A board in a headless KiCad 11, `kicad-cli api-server`, for what KiCad's
//! API can do and no kicad-cli command does (#33).

use super::*;
use copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier;
use copperpour_ipc::{ApiStatusError, KiCadIpcClient, UnreachableReason, unreachable_reason};
use std::sync::Arc;
use std::time::Instant;

/// kicad-cli's `ERR_ARGS`, with which `api-server` ends when it cannot open
/// the file it was given (11.0.0-rc1, `kicad/cli/command_api_server.cpp`).
pub const EXIT_NOT_OPENED: i32 = 1;

const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// What `kicad-cli version` prints, unless it is KiCad 11 or later, the first
/// with an `api-server`.
pub async fn version_before_kicad_11(cli: &str) -> Result<Option<String>> {
    let printed = run_cli(cli, &["version"], long_timeout()).await?;
    let version = printed.trim();
    let kicad_11 = parse_kicad_version(version).is_some_and(|(major, _, _)| major >= 11);
    Ok((!kicad_11).then(|| version.to_owned()))
}

/// Open `board` in a headless KiCad, run `work` on it there, and end that
/// KiCad. It has a socket of its own, so a KiCad on the screen is not asked.
///
/// It is ended without closing the board, which leaves KiCad's project lock
/// behind: `board` is a private copy, never the user's file. It runs on when
/// Copperpour itself is killed, or when `cli` is a script that does not `exec`
/// KiCad, as kicad-cli has no option to end it.
pub async fn with_headless_board<T: Send + 'static>(
    cli: &str,
    board: &Path,
    work: impl FnOnce(&KiCadIpcClient, DocumentSpecifier) -> Result<T> + Send + 'static,
) -> Result<T> {
    let scratch = tempfile::Builder::new()
        .prefix("copperpour-kicad-")
        .tempdir()
        .context("create a directory for KiCad's socket")?;
    let socket = scratch.path().join("api.sock");
    let stderr = scratch.path().join("stderr");
    let mut command = Command::new(resolve_cli_executable(cli));
    command
        .args(["api-server", "--socket"])
        .arg(&socket)
        .arg(board)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&stderr).context("create a file for KiCad's messages")?)
        .kill_on_drop(true);
    info!(target: LOG_TARGET, "[BETA] {:?}", command.as_std());
    #[cfg(any(test, feature = "test-support"))]
    let spawned = test_support::spawn_cli(&mut command);
    #[cfg(not(any(test, feature = "test-support")))]
    let spawned = command.spawn();
    let mut server = spawned.map_err(|source| CliSpawnError {
        configured: cli.to_owned(),
        source,
    })?;

    // No token: one in this process's environment belongs to another KiCad.
    let client = Arc::new(KiCadIpcClient::new_with_token(
        format!("ipc://{}", socket.display()),
        "",
    ));
    let session = async {
        let document = wait_for_board(&client, board, long_timeout()).await?;
        // Not a blocking task, which a runtime that shuts down waits for: a
        // request to a KiCad that died is answered by its time limit alone.
        let (done, result) = tokio::sync::oneshot::channel();
        let client = Arc::clone(&client);
        std::thread::spawn(move || done.send(work(&client, document)));
        result
            .await
            .context("the work on the headless KiCad panicked")?
    };
    // A KiCad that crashes answers nothing, so watch the process as well.
    let outcome = tokio::select! {
        outcome = session => outcome,
        status = server.wait() => {
            Err(CliExitError::new(status?, &[], &tokio::fs::read(&stderr).await?).into())
        }
    };
    // This waits for its end: Windows does not remove the files of a process
    // that still runs.
    let _ = server.kill().await;
    outcome
}

/// Until the server holds `board`, it does not listen or answers that it is
/// not ready. One that ends then can close a connection it has not answered.
async fn wait_for_board(
    client: &Arc<KiCadIpcClient>,
    board: &Path,
    timeout: Duration,
) -> Result<DocumentSpecifier> {
    let deadline = Instant::now() + timeout;
    loop {
        let (asked, path) = (Arc::clone(client), board.to_path_buf());
        let error = match tokio::task::spawn_blocking(move || asked.find_open_board(&path)).await? {
            Ok(document) => return Ok(document),
            Err(error) => error,
        };
        // Another dial error stays, such as that of a path too long for a socket.
        let starting = matches!(
            unreachable_reason(&error),
            Some(UnreachableReason::NoListener | UnreachableReason::HandshakeFailed)
        ) || ApiStatusError::from_error(&error)
            .is_some_and(ApiStatusError::is_unready);
        if !starting {
            return Err(error.context("kicad-cli api-server did not open the board"));
        }
        // The error itself would point to the preferences of a KiCad on the screen.
        anyhow::ensure!(
            Instant::now() < deadline,
            "kicad-cli api-server had not opened the board after {timeout:?}"
        );
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::MockIpcServer;
    use copperpour_ipc::proto::kiapi;

    /// A kicad-cli whose `api-server` runs `body`, with the `--socket` path as
    /// `$3` and the board as `$4`.
    fn fake_cli(dir: &Path, body: &str) -> String {
        let script = format!("#!/bin/sh\n[ \"$1\" = api-server ] || exit 9\n{body}\n");
        let cli = test_support::write_script(dir, "kicad-cli", &script, "");
        cli.display().to_string()
    }

    fn answer(
        status: kiapi::common::ApiStatusCode,
        message: Option<prost_types::Any>,
    ) -> kiapi::common::ApiResponse {
        kiapi::common::ApiResponse {
            status: Some(kiapi::common::ApiResponseStatus {
                status: status as i32,
                error_message: String::new(),
            }),
            header: None,
            message,
        }
    }

    /// A KiCad at `socket` that is not ready at first and then holds `board`.
    fn starting_kicad(socket: &Path, board: &Path) -> MockIpcServer {
        let document = DocumentSpecifier {
            r#type: kiapi::common::types::DocumentType::DoctypePcb as i32,
            project: Some(kiapi::common::types::ProjectSpecifier {
                name: "board".into(),
                path: board.parent().unwrap().display().to_string(),
            }),
            identifier: Some(
                kiapi::common::types::document_specifier::Identifier::BoardFilename(
                    board.file_name().unwrap().to_str().unwrap().to_owned(),
                ),
            ),
        };
        let asked = AtomicU64::new(0);
        MockIpcServer::spawn_at(format!("ipc://{}", socket.display()), move |request| {
            assert_eq!(request.header.unwrap().kicad_token, "");
            if asked.fetch_add(1, Ordering::Relaxed) == 0 {
                return answer(kiapi::common::ApiStatusCode::AsNotReady, None);
            }
            let open = copperpour_ipc::builders::pack_any(
                &kiapi::common::commands::GetOpenDocumentsResponse {
                    documents: vec![document.clone()],
                },
                "kiapi.common.commands.GetOpenDocumentsResponse",
            );
            answer(kiapi::common::ApiStatusCode::AsOk, Some(open))
        })
    }

    #[tokio::test]
    async fn work_starts_once_the_server_holds_the_board_and_the_server_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let (socket, pid) = (dir.path().join("kicad.sock"), dir.path().join("pid"));
        let _kicad = starting_kicad(&socket, &board);
        let closing = dir.path().join("closing.sock");
        let listener = std::os::unix::net::UnixListener::bind(&closing).unwrap();
        std::thread::spawn(move || while listener.accept().is_ok() {});
        // Where the client dials, nothing listens at first, and then a
        // listener that closes each connection.
        let cli = fake_cli(
            dir.path(),
            &format!(
                "echo $$ > '{}'\nsleep 0.3\nln -s '{}' \"$3\"\n\
                 sleep 0.3\nln -sf '{}' \"$3\"\nexec sleep 60",
                pid.display(),
                closing.display(),
                socket.display()
            ),
        );
        let held = with_headless_board(&cli, &board, |_, document| Ok(document))
            .await
            .unwrap();
        assert_eq!(held.project.unwrap().name, "board");
        let pid = std::fs::read_to_string(pid).unwrap();
        assert_eq!(test_support::process_state(pid.trim()), None);
    }

    /// A Copperpour that a KiCad started has that KiCad's token. Run in a
    /// child process, since the variable is process-wide.
    #[test]
    fn another_kicads_token_is_not_sent() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tools::cli::api_server::tests::\
                 work_starts_once_the_server_holds_the_board_and_the_server_is_ended",
            ])
            .env("KICAD_API_TOKEN", "another")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{stdout}"
        );
    }

    /// The reply it owes can be a whole DRC away. Neither the call nor a
    /// Copperpour that ends waits for that.
    #[test]
    fn a_server_that_dies_at_work_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::write(&board, "").unwrap();
        let (socket, working) = (dir.path().join("kicad.sock"), dir.path().join("working"));
        let _kicad = starting_kicad(&socket, &board);
        let cli = fake_cli(
            dir.path(),
            &format!(
                "ln -s '{}' \"$3\"\nwhile [ ! -e '{}' ]; do sleep 0.05; done\n\
                 echo 'out of memory' >&2\nexit 134",
                socket.display(),
                working.display()
            ),
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (_reply, owed) = std::sync::mpsc::channel::<()>();
        let error = runtime
            .block_on(with_headless_board(&cli, &board, move |_, _| {
                std::fs::write(&working, "")?;
                let _ = owed.recv_timeout(Duration::from_secs(30));
                Ok(())
            }))
            .unwrap_err();
        assert!(error.to_string().contains("out of memory"), "{error:#}");
        let ended = Instant::now();
        drop(runtime);
        assert!(ended.elapsed() < Duration::from_secs(15));
    }

    /// As when the client cancels the request.
    #[tokio::test]
    async fn a_dropped_call_ends_the_server() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pid");
        let body = format!("echo $$ > '{}'\nexec sleep 60", file.display());
        let cli = fake_cli(dir.path(), &body);
        let started = async {
            loop {
                match std::fs::read_to_string(&file) {
                    Ok(pid) if pid.ends_with('\n') => return pid,
                    _ => tokio::time::sleep(Duration::from_millis(10)).await,
                }
            }
        };
        let pid = tokio::select! {
            _ = with_headless_board(&cli, Path::new("board.kicad_pcb"), |_, _| Ok(())) => {
                panic!("nothing answers")
            }
            pid = started => pid,
        };
        // The drop kills it, and it stays a zombie until tokio reaps it.
        let runs =
            || test_support::process_state(pid.trim()).is_some_and(|state| !state.starts_with('Z'));
        let deadline = Instant::now() + Duration::from_secs(5);
        while runs() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!runs(), "{pid}");
    }

    #[tokio::test]
    async fn a_server_that_exits_ends_the_call_with_what_it_said() {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_cli(dir.path(), "echo 'Failed to load board' >&2\nexit 1");
        let error = with_headless_board(&cli, Path::new("board.kicad_pcb"), |_, _| Ok(()))
            .await
            .unwrap_err();
        let exit = error.downcast_ref::<CliExitError>().unwrap();
        assert_eq!(exit.code, Some(EXIT_NOT_OPENED));
        assert!(exit.to_string().contains("Failed to load board"), "{exit}");
    }

    /// A KiCad that never listens, one that answers with an error, and one at
    /// an address that no socket can have.
    #[tokio::test]
    async fn a_server_that_does_not_open_the_board_is_given_up() {
        let dir = tempfile::tempdir().unwrap();
        let address = |name| format!("ipc://{}", dir.path().join(name).display());
        let _refusing = MockIpcServer::spawn_at(address("refusing"), |_| {
            answer(kiapi::common::ApiStatusCode::AsBadRequest, None)
        });
        let not_opened = "did not open the board";
        for (socket, timeout, expected) in [
            (
                "silent",
                Duration::ZERO,
                "had not opened the board after 0ns",
            ),
            ("refusing", long_timeout(), not_opened),
            (&"long".repeat(50), long_timeout(), not_opened),
        ] {
            let client = Arc::new(KiCadIpcClient::new_with_token(address(socket), ""));
            let opened = wait_for_board(&client, Path::new("board.kicad_pcb"), timeout);
            let error = tokio::time::timeout(Duration::from_secs(30), opened)
                .await
                .unwrap_or_else(|_| panic!("{socket}: still waited for"))
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{socket}: {error}");
        }
    }

    #[tokio::test]
    async fn only_kicad_11_and_later_have_an_api_server() {
        for (printed, expected) in [
            ("10.0.9", Some("10.0.9")),
            ("11.0.0", None),
            ("unknown", Some("unknown")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let script = format!("#!/bin/sh\n[ \"$1\" = version ] && echo '{printed}'\n");
            let cli = test_support::write_script(dir.path(), "kicad-cli", &script, "");
            let found = version_before_kicad_11(cli.to_str().unwrap())
                .await
                .unwrap();
            assert_eq!(found.as_deref(), expected);
        }
    }
}
