//! Session ownership and OS browser launch for the browser viewer.
use copperpour_viewer::browser::BrowserViewer;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

/// The root schematic, and the board shown with it when that is not the root's own.
type Viewed = (PathBuf, Option<PathBuf>);

#[derive(Default)]
pub(super) struct ViewerRegistry(tokio::sync::Mutex<HashMap<Viewed, BrowserViewer>>);

impl ViewerRegistry {
    /// `cli` and `kicad_binary` are the configured values; Open in KiCAD runs
    /// the GUI `launch_kicad_ui` would.
    pub async fn open(
        &self,
        root: &Path,
        board: Option<&Path>,
        cli: &str,
        kicad_binary: &str,
    ) -> Result<(String, bool), String> {
        // Serialize starts as well as lookups: concurrent calls must not create
        // two instances for one root and board. Cancelled startup is owned by BrowserViewer.
        let mut viewers = self.0.lock().await;
        let viewed = (root.to_owned(), board.map(Path::to_owned));
        if let Some(viewer) = viewers.get(&viewed).filter(|viewer| viewer.is_running()) {
            return Ok((viewer.url.clone(), true));
        }
        if let Some(viewer) = viewers.remove(&viewed) {
            viewer.shutdown().await;
        }
        // From the configured CLI, not the resolved one below, as `launch_kicad_ui` resolves it.
        let kicad = crate::kicad_install::gui_or_default(kicad_binary, cli);
        let cli = viewer_cli(cli);
        let viewer =
            BrowserViewer::start_with_kicad(root, board, &cli, kicad, Duration::from_secs(30))
                .await?;
        let url = viewer.url.clone();
        viewers.insert(viewed, viewer);
        Ok((url, false))
    }
}

/// The `kicad-cli` the viewer renders with: the one the kicad-cli tools spawn.
/// For an unset or bare-name value that is the one `get_installation_info`
/// reports (#521). Unlike the tools, an empty value is discovered rather than
/// meaning "no kicad-cli", with a bare `kicad-cli` as the last resort.
pub fn viewer_cli(configured: &str) -> String {
    if configured.trim().is_empty() {
        crate::kicad_install::find_cli("")
            .map_or_else(|| "kicad-cli".into(), |p| p.to_string_lossy().into_owned())
    } else {
        super::cli::resolve_cli_executable(configured)
            .to_string_lossy()
            .into_owned()
    }
}

pub(super) struct BrowserLaunch {
    pub succeeded: bool,
    pub error: Option<String>,
}
impl BrowserLaunch {
    pub fn not_requested() -> Self {
        Self {
            succeeded: false,
            error: None,
        }
    }
}

pub(super) async fn launch_browser(url: &str) -> BrowserLaunch {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut c = tokio::process::Command::new("rundll32.exe");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(target_os = "macos")]
    let mut command = tokio::process::Command::new("open");
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let mut command = tokio::process::Command::new("xdg-open");
    command.arg(url);
    let no_display = copperpour_viewer::launch::no_display_reason(|name| std::env::var_os(name));
    observe_browser_launch(command, Duration::from_secs(5), no_display).await
}

/// `no_display` is added to an opener that failed, not one that timed out.
async fn observe_browser_launch(
    mut command: tokio::process::Command,
    timeout: Duration,
    no_display: Option<&str>,
) -> BrowserLaunch {
    let failed = |error: String| BrowserLaunch {
        succeeded: false,
        error: Some(match no_display {
            Some(reason) => format!(
                "{error}. {reason} Open the URL in a browser on the desktop, or pass \
                 open_browser=false."
            ),
            None => format!("{error}; use the returned URL manually"),
        }),
    };
    // Never inherit the MCP stdio stream, and never forward a token-bearing URL
    // from opener diagnostics. Exit success proves only that the opener accepted it.
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let outcome = tokio::time::timeout(timeout, command.status()).await;
    match outcome {
        Ok(Ok(status)) if status.success() => BrowserLaunch { succeeded: true, error: None },
        Ok(Ok(status)) => failed(format!("OS browser opener exited with {status}")),
        Ok(Err(error)) => failed(format!("Could not start OS browser opener: {error}")),
        Err(_) => BrowserLaunch { succeeded: false, error: Some("OS browser opener did not finish within five seconds; a browser may still have opened. Use the returned URL if needed".into()) },
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::write_executable_script::write_executable_script;
    use crate::{mcp::handler::McpHandler, tools::ServerConfig};
    use serde_json::{Value, json};
    use std::os::unix::fs::symlink;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn fixture() -> (tempfile::TempDir, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root.kicad_sch");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/derived_lib_name.kicad_sch"),
            &root,
        )
        .unwrap();
        let cli = dir.path().join("cli");
        write_executable_script(
            &cli,
            r##"#!/bin/sh
mkdir -p "$5"
printf '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 80"><text>saved</text></svg>' > "$5/$(basename "$6" .kicad_sch).svg"
"##,
        );
        (dir, root, cli.to_string_lossy().into_owned())
    }
    async fn handler(cli: String) -> McpHandler {
        handler_with_kicad(cli, String::new()).await
    }
    async fn handler_with_kicad(cli: String, kicad_binary: String) -> McpHandler {
        crate::test_handler(ServerConfig {
            kicad_cli: cli,
            kicad_binary,
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        })
        .await
        .unwrap()
    }
    async fn call(handler: &McpHandler, args: Value) -> Value {
        let response = handler.handle_message(json!({"jsonrpc":"2.0", "id":242, "method":"tools/call", "params":{"name":"open_schematic_viewer", "arguments":args}})).await.unwrap();
        serde_json::to_value(response).unwrap()
    }
    fn body(response: &Value) -> Value {
        assert_ne!(response["result"]["isError"], true, "{response}");
        serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }
    /// One request to the viewer at `url`, with its credential; returns the raw response.
    async fn request(url: &str, method: &str, route: &str, body: Option<Value>) -> String {
        let (base, token) = url.split_once("/#token=").unwrap();
        let address = base.strip_prefix("http://").unwrap();
        let body = body.map(|body| body.to_string()).unwrap_or_default();
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        stream.write_all(format!("{method} {route} HTTP/1.1\r\nHost: {address}\r\nOrigin: {base}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }
    async fn state(url: &str) -> String {
        request(url, "GET", "/state", None).await
    }
    /// #521: the viewer renders with the resolved CLI, not the raw configured
    /// name, which the OS cannot find when it is not on `PATH`.
    #[tokio::test]
    async fn browser_mcp_renders_with_the_resolved_kicad_cli() {
        if crate::kicad_install::find_cli("").is_none() {
            eprintln!("SKIP: no installed kicad-cli");
            return;
        }
        let (_dir, root, _cli) = fixture();
        let handler = handler("no-such-kicad-cli".into()).await;
        body(&call(&handler, json!({"schematic":root,"open_browser":false})).await);
    }
    /// #500: Open in KiCAD runs the configured `kicad_binary`, as `launch_kicad_ui` does.
    #[tokio::test]
    async fn browser_mcp_open_in_kicad_runs_the_configured_kicad_binary() {
        let (dir, root, cli) = fixture();
        let args = dir.path().join("kicad.args");
        let kicad = dir.path().join("configured-kicad");
        write_executable_script(
            &kicad,
            format!("#!/bin/sh\necho \"$@\" > '{}'\nsleep 3\n", args.display()),
        );
        let handler = handler_with_kicad(cli, kicad.to_string_lossy().into_owned()).await;
        let opened = body(&call(&handler, json!({"schematic":root,"open_browser":false})).await);
        let root = root.canonicalize().unwrap();
        let response = request(
            opened["url"].as_str().unwrap(),
            "POST",
            "/open-in-kicad",
            Some(json!({ "file": root })),
        )
        .await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let launched = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match std::fs::read_to_string(&args) {
                    Ok(text) if text.ends_with('\n') => break text,
                    _ => tokio::time::sleep(Duration::from_millis(20)).await,
                }
            }
        })
        .await
        .expect("the configured kicad_binary never ran");
        assert_eq!(launched.trim_end(), root.to_str().unwrap());
    }
    #[tokio::test]
    async fn browser_mcp_reuses_canonical_root_serves_data_and_stops_with_context() {
        let (dir, root, cli) = fixture();
        let handler = handler(cli).await;
        let alias = dir.path().join("alias.kicad_sch");
        symlink(&root, &alias).unwrap();
        let (a, b) = tokio::join!(
            call(&handler, json!({"schematic":root,"open_browser":false})),
            call(&handler, json!({"schematic":alias,"open_browser":false}))
        );
        let a = body(&a);
        let b = body(&b);
        assert_eq!(a["url"], b["url"]);
        assert_ne!(a["reused"], b["reused"]);
        assert_eq!(a["launched"], true);
        assert_eq!(a["viewer"], "browser");
        assert_eq!(a["schematic"], json!(root.canonicalize().unwrap()));
        assert_eq!(a["browser_launch_requested"], false);
        assert_eq!(a["browser_launch_succeeded"], false);
        assert_eq!(a["browser_launch_error"], Value::Null);
        let url = a["url"].as_str().unwrap();
        let response = state(url).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("root.kicad_sch"));
        drop(handler);
        let address = url
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while tokio::net::TcpStream::connect(address).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("context drop closes listener");
    }
    #[tokio::test]
    async fn browser_mcp_shows_the_board_passed_or_the_one_beside_the_root() {
        let (dir, root, cli) = fixture();
        let handler = handler(cli).await;
        let open = async |board: Option<&Path>| {
            let mut args = json!({"schematic":root,"open_browser":false});
            if let Some(board) = board {
                args["board"] = json!(board);
            }
            body(&call(&handler, args).await)
        };
        let save = |name: &str| {
            let fixture = "../copperpour-sexp/tests/fixtures/ecc83-pp.kicad_pcb";
            let board = dir.path().join(name);
            let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture);
            std::fs::copy(fixture, &board).unwrap();
            board.canonicalize().unwrap()
        };
        let first = open(None).await;
        assert_eq!(first["board"], Value::Null);
        let own = save("root.kicad_pcb");
        for board in [None, Some(own.as_path())] {
            let again = open(board).await;
            assert_eq!(
                (&again["board"], &again["reused"]),
                (&json!(own), &json!(true))
            );
            assert_eq!(again["url"], first["url"]);
        }
        let panel = save("panel.kicad_pcb");
        let other = open(Some(&panel)).await;
        assert_eq!(
            (&other["board"], &other["reused"]),
            (&json!(panel), &json!(false))
        );
        assert_ne!(other["url"], first["url"]);
        let shown = state(other["url"].as_str().unwrap()).await;
        assert!(shown.contains(panel.to_str().unwrap()), "{shown}");
    }
    #[tokio::test]
    async fn browser_mcp_refuses_a_board_it_cannot_show() {
        let (dir, root, cli) = fixture();
        let handler = handler(cli).await;
        let missing = dir.path().join("missing.kicad_pcb");
        let folder = dir.path().join("folder.kicad_pcb");
        std::fs::create_dir(&folder).unwrap();
        for (board, kind) in [
            (&missing, "file_not_found"),
            (&folder, "invalid_argument"),
            (&root, "invalid_argument"),
        ] {
            let args = json!({"schematic":root,"board":board,"open_browser":false});
            let response = call(&handler, args).await;
            assert_eq!(response["result"]["isError"], true, "{response}");
            let error = response["result"]["content"][0]["text"].as_str().unwrap();
            let error: Value = serde_json::from_str(error).unwrap();
            assert_eq!(error["error"]["kind"], kind, "{error}");
        }
    }
    #[tokio::test]
    async fn browser_mcp_refuses_bad_options_missing_files_and_render_failure() {
        let (_dir, root, _cli) = fixture();
        let handler = handler("/nonexistent/kicad-cli".into()).await;
        for option in [json!(null), json!("false"), json!(0)] {
            let response = call(&handler, json!({"schematic":root,"open_browser":option})).await;
            assert!(response.to_string().contains("open_browser"));
            assert!(
                response.get("error").is_some() || response["result"]["isError"] == true,
                "{response}"
            );
        }
        for path in [json!(root), json!("/nonexistent/root.kicad_sch")] {
            let response = call(&handler, json!({"schematic":path,"open_browser":false})).await;
            assert_eq!(response["result"]["isError"], true, "{response}");
        }
    }
    #[tokio::test]
    async fn browser_registry_failed_start_can_retry_and_separate_roots_have_separate_urls() {
        let (_dir, root, cli) = fixture();
        let (_other, other_root, _) = fixture();
        let registry = ViewerRegistry::default();
        assert!(
            registry
                .open(&root, None, "/nonexistent/kicad-cli", "kicad")
                .await
                .is_err()
        );
        let (url, reused) = registry.open(&root, None, &cli, "").await.unwrap();
        assert!(!reused);
        let (other_url, reused) = registry.open(&other_root, None, &cli, "").await.unwrap();
        assert!(!reused);
        assert_ne!(url, other_url);
    }
    #[tokio::test]
    async fn browser_registry_replaces_stopped_service_that_remains_in_map() {
        let (_dir, root, cli) = fixture();
        let registry = ViewerRegistry::default();
        let (url, reused) = registry.open(&root, None, &cli, "").await.unwrap();
        assert!(!reused);
        {
            let viewers = registry.0.lock().await;
            let viewer = viewers.get(&(root.clone(), None)).unwrap();
            viewer.request_shutdown();
            assert!(!viewer.is_running());
        }
        let address = url
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while tokio::net::TcpStream::connect(address).await.is_ok() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("stopped service releases its listener while still registered");
        assert!(registry.0.lock().await.contains_key(&(root.clone(), None)));
        let (new_url, reused) = registry.open(&root, None, &cli, "").await.unwrap();
        assert!(!reused);
        assert_ne!(url, new_url);
        assert!(state(&new_url).await.starts_with("HTTP/1.1 200"));
    }
    #[tokio::test]
    async fn browser_mcp_distinguishes_missing_schematic_from_resolution_failure() {
        let (dir, _root, cli) = fixture();
        let handler = handler(cli).await;
        let missing = dir.path().join("missing.kicad_sch");
        let response = call(&handler, json!({"schematic":missing,"open_browser":false})).await;
        assert_eq!(response["result"]["isError"], true);
        let error: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(error["error"]["kind"], "file_not_found");
        assert_eq!(error["error"]["path"], json!(missing));
        let recursive = dir.path().join("recursive.kicad_sch");
        symlink("recursive.kicad_sch", &recursive).unwrap();
        let response = call(
            &handler,
            json!({"schematic":recursive,"open_browser":false}),
        )
        .await;
        assert_eq!(response["result"]["isError"], true);
        let error: Value =
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(error["error"]["kind"], "plan_blocked");
        assert_eq!(error["error"]["operation"], "open_schematic_viewer");
        let reason = error["error"]["reasons"][0].as_str().unwrap();
        assert!(reason.contains(recursive.to_str().unwrap()), "{reason}");
        let cause = recursive.canonicalize().unwrap_err().to_string();
        assert!(reason.contains(&cause), "{reason}");
        assert_eq!(
            std::fs::read_link(&recursive).unwrap(),
            Path::new("recursive.kicad_sch")
        );
    }

    fn command(script: &str) -> tokio::process::Command {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(script);
        c
    }
    #[tokio::test]
    async fn browser_opener_reports_exit_failure_spawn_failure_and_timeout_truthfully() {
        const NO_DISPLAY: &str = "Neither DISPLAY nor WAYLAND_DISPLAY is set.";
        let success = observe_browser_launch(command("exit 0"), Duration::from_secs(1), None).await;
        assert!(success.succeeded);
        assert!(success.error.is_none());
        for no_display in [None, Some(NO_DISPLAY)] {
            for c in [
                command("exit 9"),
                tokio::process::Command::new("/nonexistent/browser"),
            ] {
                let result = observe_browser_launch(c, Duration::from_secs(1), no_display).await;
                assert!(!result.succeeded);
                let error = result.error.unwrap();
                assert_eq!(error.contains(NO_DISPLAY), no_display.is_some(), "{error}");
            }
        }
        // A timeout is not blamed on the display (#225).
        let result = observe_browser_launch(
            command("exec sleep 10"),
            Duration::from_millis(50),
            Some(NO_DISPLAY),
        )
        .await;
        assert!(!result.succeeded);
        let error = result.error.unwrap();
        assert!(
            error.contains("did not finish") && !error.contains(NO_DISPLAY),
            "{error}"
        );
    }
}
