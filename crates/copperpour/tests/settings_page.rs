use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

#[path = "../../test-support/refusing_proxy.rs"]
mod refusing_proxy;

struct Page {
    child: Child,
    endpoint: SocketAddr,
    token: String,
}

/// Parallel tests each spawn a settings process, and a loaded Windows CI
/// runner can stall one request for many seconds (WSAETIMEDOUT on
/// `read_to_end`), so the harness waits generously instead of failing.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

impl Page {
    fn launch(path: &Path) -> Self {
        Self::launch_with(path, &[])
    }

    fn launch_with(path: &Path, env: &[(&str, &Path)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_copperpour"))
            .args(["settings", "--no-browser", "--config"])
            .arg(path)
            .env("COPPERPOUR_STATE_DIR", path.parent().unwrap().join("state"))
            // Detection must not reach a KiCad that runs on this computer.
            .env("TMPDIR", path.parent().unwrap())
            .env("TMP", path.parent().unwrap())
            .env_remove("KICAD_API_SOCKET")
            .env_remove("KICAD_API_TOKEN")
            // Nor may it read this computer's KiCad preferences.
            .env("KICAD_CONFIG_HOME", path.parent().unwrap().join("kicad"))
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut url = String::new();
            BufReader::new(stdout).read_line(&mut url).unwrap();
            let _ = tx.send(url);
        });
        let url = match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(url) => url,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("settings did not print a URL: {error}");
            }
        };
        Self::from_url(child, &url)
    }

    fn from_url(child: Child, url: &str) -> Self {
        let (endpoint, token) = url
            .trim()
            .strip_prefix("http://127.0.0.1:")
            .and_then(|url| url.split_once("/#"))
            .expect("an ephemeral loopback URL with a session token");
        Self {
            child,
            endpoint: format!("127.0.0.1:{endpoint}").parse().unwrap(),
            token: token.to_owned(),
        }
    }

    fn request(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        self.request_with(method, path, body, &self.endpoint.to_string(), &self.token)
    }

    fn connect(&self) -> TcpStream {
        let socket = TcpStream::connect_timeout(&self.endpoint, REQUEST_TIMEOUT).unwrap();
        socket.set_read_timeout(Some(REQUEST_TIMEOUT)).unwrap();
        socket.set_write_timeout(Some(REQUEST_TIMEOUT)).unwrap();
        socket
    }

    fn request_raw(
        &self,
        method: &str,
        path: &str,
        body: &str,
        host: &str,
        token: &str,
    ) -> (u16, String, Vec<u8>) {
        let mut socket = self.connect();
        write!(
            socket,
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Settings-Token: {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        Self::read_response(socket)
    }

    fn read_response(mut socket: TcpStream) -> (u16, String, Vec<u8>) {
        let mut response = Vec::new();
        socket.read_to_end(&mut response).unwrap();
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .unwrap();
        let headers = String::from_utf8(response[..split].to_vec()).unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, headers, response[split + 4..].to_vec())
    }

    fn request_with(
        &self,
        method: &str,
        path: &str,
        body: &str,
        host: &str,
        token: &str,
    ) -> (u16, String) {
        let (status, _, body) = self.request_raw(method, path, body, host, token);
        (status, String::from_utf8(body).unwrap())
    }

    fn open_events(&self) -> TcpStream {
        let mut socket = self.connect();
        write!(
            socket,
            "GET /events HTTP/1.1\r\nHost: {}\r\nX-Settings-Token: {}\r\n\r\n",
            self.endpoint, self.token
        )
        .unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 256];
        while !String::from_utf8_lossy(&buf).contains("event: ready") {
            let read = socket.read(&mut chunk).unwrap();
            assert!(read > 0, "events stream closed before ready event");
            buf.extend_from_slice(&chunk[..read]);
        }
        let header = String::from_utf8_lossy(&buf).to_ascii_lowercase();
        assert!(header.starts_with("http/1.1 200"));
        assert!(header.contains("content-type: text/event-stream"));
        socket
    }

    fn load(&self) -> Value {
        let (status, body) = self.request("GET", "/settings", "");
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    fn save(&self, revision: &Value, fields: Value) -> (u16, String) {
        self.request(
            "PUT",
            "/settings",
            &json!({"revision": revision, "fields": fields}).to_string(),
        )
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Advisory guidance lock that explicitly unlocks on drop so a sibling test
/// thread's `fork()` cannot keep the lock held until `execve()`.
struct HeldGuidanceLock(fs::File);

impl HeldGuidanceLock {
    fn acquire(path: &Path, create: bool) -> Self {
        let file = fs::OpenOptions::new()
            .create(create)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)
            .unwrap();
        <fs::File as fs4::FileExt>::try_lock(&file).unwrap();
        Self(file)
    }

    fn try_clone(&self) -> fs::File {
        self.0.try_clone().unwrap()
    }
}

impl Drop for HeldGuidanceLock {
    fn drop(&mut self) {
        let _ = <fs::File as fs4::FileExt>::unlock(&self.0);
    }
}

#[cfg(target_os = "linux")]
fn launch_automatic_settings(dir: &Path) -> Child {
    Command::new(env!("CARGO_BIN_EXE_copperpour"))
        .args(["settings", "--config"])
        .arg(dir.join("settings.json"))
        .current_dir(dir)
        .env("COPPERPOUR_STATE_DIR", dir.join("state"))
        .env(
            "COPPERPOUR_TEST_OPENER_PATH",
            std::env::var_os("PATH").unwrap(),
        )
        .env("PATH", dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn wait_for_settings_exit(child: &mut Child) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("settings process did not stop");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
fn fake_opener(dir: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;

    let shell = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("sh"))
        .find(|path| path.is_file())
        .expect("test shell on PATH");
    let path = dir.join("xdg-open");
    fs::write(
        &path,
        format!(
            "#!{}\nPATH=\"$COPPERPOUR_TEST_OPENER_PATH\"\n{script}",
            shell.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn automatic_settings_launch_does_not_print_the_session_url() {
    for opener in [None, Some("exit 1\n")] {
        let temp = tempfile::tempdir().unwrap();
        if let Some(script) = opener {
            fake_opener(temp.path(), script);
        }
        let mut child = launch_automatic_settings(temp.path());
        wait_for_settings_exit(&mut child);

        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(
            output.stdout.is_empty(),
            "automatic launch must not print a URL"
        );
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("Rerun with --no-browser"));
        assert!(!stderr.contains("http://127.0.0.1:"));
    }
}

#[cfg(any(target_os = "linux", feature = "jlcpcb"))]
fn wait_for(timeout: Duration, ready: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while !ready() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[cfg(target_os = "linux")]
fn automatic_page(dir: &Path, script: &str) -> Page {
    fake_opener(
        dir,
        &format!(
            r#"printf '%s\n' "$$" > opener-pid
printf '%s\n' "$1" > opener-url.tmp
mv opener-url.tmp opener-url
{script}"#
        ),
    );
    let mut child = launch_automatic_settings(dir);
    let url = dir.join("opener-url");
    if !wait_for(Duration::from_secs(5), || url.exists()) {
        let _ = child.kill();
        child.wait().unwrap();
        panic!("the opener did not receive a session URL");
    }
    Page::from_url(child, &fs::read_to_string(url).unwrap())
}

#[cfg(target_os = "linux")]
#[test]
fn settings_serves_while_a_foreground_opener_is_running() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut page = automatic_page(
        dir,
        r#"sleep 6
: > opener-ready
for attempt in 1 2 3 4 5 6 7 8 9 10; do
    if [ -e release-opener ]; then
        : > opener-finished
        exit 0
    fi
    sleep 1
done
exit 1
"#,
    );
    assert_eq!(page.request("GET", "/settings", "").0, 200);
    assert!(
        wait_for(Duration::from_secs(8), || dir.join("opener-ready").exists()),
        "the foreground opener stopped before six seconds"
    );
    assert_eq!(page.request("GET", "/settings", "").0, 200);
    assert_eq!(page.request("DELETE", "/settings", "").0, 204);
    wait_for_settings_exit(&mut page.child);
    assert!(page.child.wait().unwrap().success());

    fs::write(dir.join("release-opener"), "").unwrap();
    assert!(
        wait_for(Duration::from_secs(3), || dir
            .join("opener-finished")
            .exists()),
        "closing settings stopped the foreground opener"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn settings_serves_after_successful_browser_handoff() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut page = automatic_page(dir, "exit 0\n");
    let pid = fs::read_to_string(dir.join("opener-pid")).unwrap();
    let opener = Path::new("/proc").join(pid.trim());
    assert!(wait_for(Duration::from_secs(5), || !opener.exists()));
    assert_eq!(page.request("GET", "/settings", "").0, 200);
    assert_eq!(page.request("DELETE", "/settings", "").0, 204);
    wait_for_settings_exit(&mut page.child);
    assert!(page.child.wait().unwrap().success());

    let mut stdout = Vec::new();
    page.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    assert!(stdout.is_empty(), "automatic launch must not print a URL");
}

#[cfg(target_os = "linux")]
#[test]
fn failed_browser_handoff_drains_an_in_flight_save() {
    use std::io::ErrorKind;

    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let mut page = automatic_page(
        dir,
        r#"for attempt in 1 2 3 4 5 6 7 8 9 10; do
    if [ -e release-opener ]; then
        exit 1
    fi
    sleep 1
done
exit 2
"#,
    );
    let revision = page.load()["revision"].clone();
    let body = json!({"revision": revision, "fields": {"log_level": "debug"}}).to_string();
    let mut events = page.open_events();

    // Let the server accept the save, then hold its body until shutdown starts.
    let mut save = page.connect();
    write!(
        save,
        "PUT /settings HTTP/1.1\r\nHost: {}\r\nX-Settings-Token: {}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\
         Expect: 100-continue\r\nConnection: close\r\n\r\n",
        page.endpoint,
        page.token,
        body.len()
    )
    .unwrap();
    const CONTINUE_RESPONSE: &[u8] = b"HTTP/1.1 100 Continue\r\n\r\n";
    let mut interim = [0; CONTINUE_RESPONSE.len()];
    save.read_exact(&mut interim).unwrap();
    assert_eq!(&interim, CONTINUE_RESPONSE);

    fs::write(dir.join("release-opener"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut event_bytes = [0; 256];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "the event stream stayed open");
        events.set_read_timeout(Some(remaining)).unwrap();
        if events
            .read(&mut event_bytes)
            .expect("the event stream closes on opener failure")
            == 0
        {
            break;
        }
    }

    // The closed events stream marks shutdown. The accepted save must still
    // be waiting for its body, so a read should time out instead of seeing EOF.
    save.set_read_timeout(Some(Duration::from_millis(250)))
        .unwrap();
    assert!(
        matches!(
            save.read(&mut [0]),
            Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
        ),
        "shutdown closed the accepted save before it received its body"
    );
    assert!(page.child.try_wait().unwrap().is_none());
    save.set_read_timeout(Some(REQUEST_TIMEOUT)).unwrap();
    save.write_all(body.as_bytes()).unwrap();
    let (status, _, response) = Page::read_response(save);
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&response).unwrap();
    assert_eq!(response["fields"]["log_level"], "debug");
    let written: Value =
        serde_json::from_slice(&fs::read(dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(written["log_level"], "debug");

    wait_for_settings_exit(&mut page.child);
    assert_eq!(page.child.wait().unwrap().code(), Some(1));
}

#[test]
fn settings_page_preserves_legacy_and_unedited_values() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    fs::write(
        &path,
        r#"{
            "transport": "stdio",
            "jlcpcb_db_path": "parts.sqlite",
            "kicad_cli": "/custom/kicad-cli",
            "ipc_socket_path": "legacy socket",
            "http_address": "127.0.0.1:1975",
            "future": {"large": 123456789012345678901234567890},
            "issue_reporting": {"enabled": false, "capture": false, "future": [1, 2]}
        }"#,
    )
    .unwrap();

    let mut page = Page::launch(&path);
    let host = page.endpoint.to_string();
    let (status, html_headers, html_bytes) = page.request_raw("GET", "/", "", &host, "");
    assert_eq!(status, 200);
    assert!(html_headers.to_ascii_lowercase().contains("img-src 'self'"));
    let html = String::from_utf8(html_bytes).unwrap();
    assert!(html.contains(r#"<link rel="icon" type="image/png" href="/icon.png">"#));
    assert!(html.contains(r#"<img src="/icon.png""#));
    assert!(html.contains("<h1>Copperpour Settings</h1>"));
    let (status, icon_headers, icon_bytes) = page.request_raw("GET", "/icon.png", "", &host, "");
    assert_eq!(status, 200);
    assert!(
        icon_headers
            .to_ascii_lowercase()
            .contains("content-type: image/png")
    );
    assert_eq!(
        icon_bytes,
        include_bytes!("../../../packaging/resources/icon.png")
    );
    let state = page.load();
    assert_eq!(state["fields"]["ipc_address"], "legacy socket");
    assert_eq!(state["fields"]["kicad_cli"], "/custom/kicad-cli");
    assert_eq!(state["fields"]["issue_reporting.enabled"], false);
    assert!(state["fields"].get("http_address").is_none());
    let (status, body) = page.save(
        &state["revision"],
        json!({"kicad_cli": "/other/kicad-cli", "ipc_address": ""}),
    );
    assert_eq!(status, 200, "{body}");
    let interim = page.load();
    let saved: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["kicad_cli"], "/other/kicad-cli");
    assert_eq!(saved["ipc_socket_path"], "");

    let (status, body) = page.save(
        &interim["revision"],
        json!({
            "ipc_address": "new socket",
            "kicad_cli": "",
            "native_specctra_bridge": true,
            "issue_reporting.automatic": true
        }),
    );
    assert_eq!(status, 200, "{body}");

    let written = fs::read_to_string(&path).unwrap();
    assert!(written.contains("123456789012345678901234567890"));
    let settings: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(settings["transport"], "stdio");
    assert_eq!(settings["jlcpcb_db_path"], "parts.sqlite");
    assert!(
        settings.get("kicad_cli").is_none(),
        "clear the override to restore detection"
    );
    assert_eq!(settings["http_address"], "127.0.0.1:1975");
    assert_eq!(settings["ipc_socket_path"], "new socket");
    assert!(settings.get("ipc_address").is_none());
    assert_eq!(settings["native_specctra_bridge"], true);
    assert_eq!(
        settings["issue_reporting"],
        json!({"enabled": false, "capture": false, "automatic": true, "future": [1, 2]})
    );

    assert_eq!(page.request("DELETE", "/settings", "").0, 204);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(status) = page.child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "settings process did not shut down"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn settings_page_refuses_wrong_host_and_missing_token() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let page = Page::launch(&path);
    let valid_body = r#"{"revision":"new","fields":{"native_specctra_bridge":true}}"#;
    for (host, token) in [
        ("example.invalid".to_owned(), page.token.as_str()),
        (page.endpoint.to_string(), ""),
    ] {
        assert_eq!(
            page.request_with("PUT", "/settings", valid_body, &host, token)
                .0,
            403
        );
        assert_eq!(page.request_with("GET", "/events", "", &host, token).0, 403);
        assert!(!path.exists());
    }
}

fn detected(page: &Page) -> Value {
    let (status, body) = page.request("GET", "/detected", "");
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

#[test]
fn settings_page_shows_how_to_start_an_http_server() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("it's settings.json");
    let page = Page::launch(&path);

    let http = detected(&page)["http"].clone();
    assert_eq!(http["url"], "http://127.0.0.1:3000/mcp", "{http}");
    let shown = path.to_str().unwrap();
    let ending = if cfg!(windows) {
        format!(" --config \"{shown}\" < NUL")
    } else {
        format!(" --config '{}' < /dev/null", shown.replace('\'', r"'\''"))
    };
    assert!(
        http["command"].as_str().unwrap().ends_with(&ending),
        "{http}"
    );
    let args: Value = serde_json::from_str(http["args"].as_str().unwrap()).unwrap();
    assert_eq!(args, json!(["--config", shown]));
    assert!(!path.exists());

    fs::write(&path, r#"{"http_address": "127.0.0.1:4000"}"#).unwrap();
    assert_eq!(detected(&page)["http"]["url"], "http://127.0.0.1:4000/mcp");
}

#[test]
fn settings_page_names_a_wrong_setting_but_never_its_value() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let page = Page::launch(&path);
    for (settings, reason) in [
        (
            r#"{"http_address": 3000}"#,
            "http_address must be text in quotes.",
        ),
        (
            r#"{"eager_toolsets": "s3cret", "issue_reporting": {"capture": true, "enabled": "s3cret"}, "log_level": "info"}"#,
            "eager_toolsets must be true or false; issue_reporting.enabled must be true or false.",
        ),
        (
            r#"{"kicad_cli_timeout_seconds": "s3cret"}"#,
            "kicad_cli_timeout_seconds must be a whole number.",
        ),
        (
            r#"{"transport": "s3cret"}"#,
            r#"transport must be "stdio", "http", or "both"."#,
        ),
        (
            r#"{"dblib_sources": {"Parts": ["PWD=s3cret"]}}"#,
            "dblib_sources.Parts must be text in quotes.",
        ),
        (
            r#"{"kicad_cli": {"path": "s3cret"}, "startup_tools": {"s3cret": 1}}"#,
            "kicad_cli must be text in quotes; startup_tools must be a list of tool or toolset names.",
        ),
        (
            r#"{"startup_tools": ["s3cret"]}"#,
            "startup_tools contains a name that is not a tool or toolset.",
        ),
        (
            r#"{"http_address": ["s3cret"], "http_address": "127.0.0.1:3000"}"#,
            "The file lists a setting more than once.",
        ),
        (
            r#"{"dblib_sources": {"transport": ["PWD=s3cret"]}}"#,
            "dblib_sources.transport must be text in quotes.",
        ),
        (
            "{\"eager_toolsets\": \"s3cret\",\n}",
            "The file is not valid JSON at line 2.",
        ),
        (
            r#""s3cret""#,
            "The file must be a group of settings in braces.",
        ),
    ] {
        fs::write(&path, settings).unwrap();
        // The form opens for a wrong value, so the page needs the reason.
        if serde_json::from_str::<serde_json::Map<String, Value>>(settings).is_ok() {
            page.load();
        }
        let requests = [
            ("GET", "/detected"),
            #[cfg(feature = "jlcpcb")]
            ("POST", "/catalog/download"),
        ];
        for (method, route) in requests {
            let (status, body) = page.request(method, route, "");
            assert_eq!(status, 422, "{body}");
            let action = format!("Edit {}, then reload this page.", path.display());
            assert_eq!(body, format!("{reason} {action}"));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), settings);
    }
}

/// On macOS, detection also looks in `/tmp`, whatever `TMPDIR` says.
fn kicad_may_answer() -> bool {
    cfg!(target_os = "macos") && Path::new("/tmp/kicad/api.sock").exists()
}

/// A program that answers `--version` as kicad-cli does.
/// Like the real one, it saves default preferences if there are none. It must not get
/// the token of the KiCad that started Settings.
#[cfg(unix)]
fn fake_kicad_cli(path: &Path, version: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let (series, _patch) = version.rsplit_once('.').unwrap();
    // The page may run with another PATH, and not every system has /bin/mkdir.
    let tools = std::env::var("PATH").unwrap();
    let script = format!(
        r#"#!/bin/sh
[ -z "$KICAD_API_TOKEN" ] || exit 1
echo {version}
dir="$KICAD_CONFIG_HOME/{series}"
[ -z "$KICAD_CONFIG_HOME" ] || [ -e "$dir" ] || {{
    PATH='{tools}'
    mkdir -p "$dir"
    echo '{{"api": {{"enable_server": false}}}}' > "$dir/kicad_common.json"
}}
"#
    );
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn settings_page_shows_what_it_detects_without_saving_it() {
    if kicad_may_answer() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let bin = temp.path().join("bin");
    let cli = bin.join("kicad-cli");
    fake_kicad_cli(&cli, "10.0.8");
    let page = Page::launch_with(&path, &[("PATH", &bin), ("COPPERPOUR_HOME", temp.path())]);

    let found = detected(&page);
    assert_eq!(found["kicad_cli"]["status"], "ready", "{found}");
    assert_eq!(found["kicad_cli"]["version"], "10.0.8");
    assert_eq!(found["kicad_cli"]["executable_path"], cli.to_str().unwrap());
    // No KiCad runs here.
    assert_eq!(found["ipc"]["reason"], "not_configured", "{found}");
    assert_eq!(found["ipc"]["source"], "unresolved");
    assert_eq!(found["ipc"]["addresses"], json!([]));

    assert!(!path.exists(), "detection must not write the settings file");
    let settings = page.load();
    assert_eq!(settings["fields"]["kicad_cli"], "");
    assert_eq!(settings["fields"]["ipc_address"], "");
}

#[cfg(unix)]
#[test]
fn settings_page_reports_overrides_and_returns_to_automatic() {
    if kicad_may_answer() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let bin = temp.path().join("bin");
    fake_kicad_cli(&bin.join("kicad-cli"), "10.0.8");
    let own = temp.path().join("own/kicad-cli");
    fake_kicad_cli(&own, "11.0.0");
    let address = format!("ipc://{}", temp.path().join("none.sock").display());
    fs::write(
        &path,
        json!({"kicad_cli": own, "ipc_address": address}).to_string(),
    )
    .unwrap();
    let page = Page::launch_with(&path, &[("PATH", &bin), ("COPPERPOUR_HOME", temp.path())]);

    let found = detected(&page);
    assert_eq!(found["kicad_cli"]["version"], "11.0.0", "{found}");
    assert_eq!(found["ipc"]["source"], "config");
    assert_eq!(found["ipc"]["addresses"], json!([address]));
    assert_eq!(found["ipc"]["status"], "unreachable", "{found}");

    // A broken path is reported, not replaced by the one that would be detected.
    fs::remove_file(&own).unwrap();
    let found = detected(&page);
    assert_eq!(found["kicad_cli"]["reason"], "not_found", "{found}");
    assert_eq!(found["kicad_cli"]["executable_path"], own.to_str().unwrap());

    let revision = page.load()["revision"].clone();
    let change = json!({"revision": revision, "fields": {"kicad_cli": "", "ipc_address": ""}});
    let (status, body) = page.request("PUT", "/settings", &change.to_string());
    assert_eq!(status, 200, "{body}");
    let found = detected(&page);
    assert_eq!(found["kicad_cli"]["version"], "10.0.8", "{found}");
    assert_eq!(found["ipc"]["source"], "unresolved");
}

#[cfg(feature = "jlcpcb")]
#[test]
fn settings_page_shows_whether_the_parts_catalog_is_downloaded() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let home = temp.path().join("home");
    let page = Page::launch_with(&path, &[("COPPERPOUR_HOME", &home), ("APPDATA", &home)]);

    let catalog = detected(&page)["catalog"].clone();
    assert_eq!(catalog["bytes"], Value::Null, "{catalog}");
    let default = PathBuf::from(catalog["path"].as_str().unwrap());
    assert!(default.starts_with(&home), "{catalog}");
    fs::create_dir_all(default.parent().unwrap()).unwrap();
    fs::write(&default, [0; 1234]).unwrap();
    let catalog = detected(&page)["catalog"].clone();
    assert_eq!(catalog["bytes"], 1234, "{catalog}");
    assert!(catalog["modified_unix"].is_u64(), "{catalog}");

    // A saved location counts even before the catalog is downloaded to it.
    let own = temp.path().join("own.db");
    fs::write(&path, json!({"jlcpcb_db_path": own}).to_string()).unwrap();
    let catalog = detected(&page)["catalog"].clone();
    assert_eq!(catalog["path"], own.to_str().unwrap());
    assert_eq!(catalog["bytes"], Value::Null);
}

#[test]
fn settings_page_checks_for_updates_only_when_asked() {
    let temp = tempfile::tempdir().unwrap();
    let proxy = refusing_proxy::RefusingProxy::start();
    let env = proxy.env();
    let mut env: Vec<_> = env
        .iter()
        .map(|(name, value)| (*name, Path::new(value)))
        .collect();
    // Keep the client status away from the developer's profiles.
    for name in [
        "COPPERPOUR_HOME",
        "XDG_CONFIG_HOME",
        "KICAD_CONFIG_HOME",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        env.push((name, temp.path()));
    }
    let page = Page::launch_with(&temp.path().join("settings.json"), &env);

    let host = page.endpoint.to_string();
    // Everything the page requests as it opens.
    for path in [
        "/",
        "/settings.js",
        "/icon.png",
        "/settings",
        "/client-setup",
        "/detected",
    ] {
        assert_eq!(
            page.request_raw("GET", path, "", &host, &page.token).0,
            200,
            "{path}"
        );
    }
    assert_eq!(
        page.request_with("POST", "/update-check", "", &host, "").0,
        403
    );
    assert_eq!(proxy.requests(), [""; 0]);

    let (status, body) = page.request("POST", "/update-check", "");
    if cfg!(feature = "update-check") {
        assert_eq!(status, 503, "{body}");
        assert!(body.contains("GitHub is unreachable"), "{body}");
        assert_eq!(proxy.requests(), ["CONNECT api.github.com:443 HTTP/1.1"]);
    } else {
        assert_eq!(status, 503, "{body}");
        assert!(body.contains("cannot check for updates"), "{body}");
        assert_eq!(proxy.requests(), [""; 0]);
    }
    page.load();
}

/// The preferences of one KiCad version, as KiCad saves them.
#[cfg(unix)]
fn kicad_preferences(config: &Path, version: &str, preferences: &str) {
    let dir = config.join(version);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("kicad_common.json"), preferences).unwrap();
}

#[cfg(unix)]
#[test]
fn settings_page_reads_the_api_preference_of_the_kicad_it_found() {
    const ON: &str = r#"{"api": {"enable_server": true}}"#;
    const OFF: &str = r#"{"api": {"enable_server": false}}"#;
    let temp = tempfile::tempdir().unwrap();
    let bin = temp.path().join("bin");
    let config = temp.path().join("kicad");
    fake_kicad_cli(&bin.join("kicad-cli"), "10.0.8");
    let path = temp.path().join("settings.json");
    let env = [
        ("PATH", bin.as_path()),
        ("COPPERPOUR_HOME", temp.path()),
        ("KICAD_API_TOKEN", Path::new("s3cret")),
    ];
    let page = Page::launch_with(&path, &env);
    let enabled = || detected(&page)["ipc"]["api_enabled"].clone();

    // Leftovers of older versions say nothing about this one, on, off or without the setting.
    kicad_preferences(&config, "9.0", OFF);
    kicad_preferences(&config, "7.0", r#"{"system": {}}"#);
    assert_eq!(enabled(), Value::Null, "KiCad 10 was never opened");
    kicad_preferences(&config, "10.0", ON);
    assert_eq!(enabled(), true);
    kicad_preferences(&config, "10.0", OFF);
    assert_eq!(enabled(), false);
    assert_eq!(detected(&page)["ipc"]["api_version"], "10.0");
    kicad_preferences(&config, "9.0", ON);
    assert_eq!(enabled(), false);
    for unknown in ["{", "{}", r#"{"api": {}}"#] {
        kicad_preferences(&config, "10.0", unknown);
        assert_eq!(enabled(), Value::Null, "{unknown}");
    }

    // A flatpak keeps its preferences elsewhere, and without kicad-cli no version is known.
    kicad_preferences(&config, "10.0", OFF);
    let flatpak = temp.path().join("flatpak/exports/bin/org.kicad.KiCad");
    fake_kicad_cli(&flatpak, "10.0.8");
    for cli in [flatpak, temp.path().join("missing")] {
        fs::write(&path, json!({"kicad_cli": cli}).to_string()).unwrap();
        assert_eq!(enabled(), Value::Null, "{}", cli.display());
    }
}

/// A server still looks for a fallback then, never on `PATH`. Only macOS has a place for
/// it in the home folder, where a test can put a program.
#[cfg(target_os = "macos")]
#[test]
fn settings_page_runs_no_program_for_a_blank_kicad_cli() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let cli = home.join("Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli");
    fake_kicad_cli(&cli, "10.0.8");
    let ran = home.join("ran");
    let script = fs::read_to_string(&cli).unwrap();
    fs::write(&cli, format!("{script}echo > '{}'\n", ran.display())).unwrap();
    let path = home.join("settings.json");
    let page = Page::launch_with(&path, &[("COPPERPOUR_HOME", home)]);
    for (setting, runs) in [(json!(""), false), (json!(cli), true)] {
        fs::write(&path, json!({"kicad_cli": setting}).to_string()).unwrap();
        detected(&page);
        assert_eq!(ran.exists(), runs, "{setting}");
    }
}

/// KiCad follows this variable, so a file left in `~/.config` is not the current one.
#[cfg(target_os = "linux")]
#[test]
fn settings_page_looks_for_kicad_preferences_where_kicad_does() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let bin = home.join("bin");
    fake_kicad_cli(&bin.join("kicad-cli"), "10.0.8");
    let off = r#"{"api": {"enable_server": false}}"#;
    kicad_preferences(&home.join(".config/kicad"), "10.0", off);
    let xdg = home.join("xdg");
    for (config_home, expected) in [(&xdg, Value::Null), (&PathBuf::new(), json!(false))] {
        let page = Page::launch_with(
            &home.join("settings.json"),
            &[
                ("PATH", &bin),
                ("COPPERPOUR_HOME", home),
                ("KICAD_CONFIG_HOME", Path::new("")),
                ("XDG_CONFIG_HOME", config_home),
            ],
        );
        assert_eq!(detected(&page)["ipc"]["api_enabled"], expected);
    }
}

#[cfg(feature = "jlcpcb")]
#[test]
fn settings_page_downloads_and_removes_the_catalog_only_when_asked() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let path = home.join("settings.json");
    let proxy = refusing_proxy::RefusingProxy::start();
    let env = proxy.env();
    let mut env: Vec<_> = env
        .iter()
        .map(|(name, value)| (*name, Path::new(value)))
        .collect();
    env.extend([("COPPERPOUR_HOME", home), ("APPDATA", home), ("PATH", home)]);
    let page = Page::launch_with(&path, &env);
    let state = || -> Value {
        let (status, body) = page.request("GET", "/catalog", "");
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    let default = PathBuf::from(detected(&page)["catalog"]["path"].as_str().unwrap());
    let host = page.endpoint.to_string();
    for (method, path) in [
        ("POST", "/catalog/download"),
        ("DELETE", "/catalog/download"),
        ("DELETE", "/catalog"),
    ] {
        assert_eq!(page.request_with(method, path, "", &host, "").0, 403);
    }
    assert_eq!(state(), json!({"state": "none"}));
    assert_eq!(proxy.requests(), [""; 0]);

    // A download that fails says why and leaves nothing behind.
    assert_eq!(page.request("POST", "/catalog/download", "").0, 204);
    assert!(wait_for(REQUEST_TIMEOUT, || state()["state"] != "downloading"));
    let failed = state();
    assert_eq!(failed["state"], "failed", "{failed}");
    assert!(!failed["reason"].as_str().unwrap().is_empty());
    let asked = proxy.requests();
    let feed = |line: &String| line.contains("bouni.github.io");
    assert!(!asked.is_empty() && asked.iter().all(feed), "{asked:?}");
    assert_eq!(fs::read_dir(default.parent().unwrap()).unwrap().count(), 0);

    // A catalog that is there is not replaced. The default one can be removed.
    fs::write(&default, "catalog").unwrap();
    assert_eq!(page.request("POST", "/catalog/download", "").0, 409);
    assert_eq!(detected(&page)["catalog"]["default"], true);
    let (status, body) = page.request("DELETE", "/catalog", "");
    assert_eq!(status, 204, "{body}");
    assert!(!default.exists());

    // A file that the user chose is never deleted, and neither is the default one meanwhile.
    let own = home.join("own.db");
    for file in [&default, &own] {
        fs::write(file, "catalog").unwrap();
    }
    fs::write(&path, json!({"jlcpcb_db_path": own}).to_string()).unwrap();
    assert_eq!(detected(&page)["catalog"]["default"], false);
    assert_eq!(page.request("DELETE", "/catalog", "").0, 409);
    assert!(own.exists() && default.exists());
    fs::write(&path, r#"{"jlcpcb_db_path": "relative.db"}"#).unwrap();
    assert_eq!(page.request("POST", "/catalog/download", "").0, 409);
    assert_eq!(proxy.requests(), [""; 0]);
}

/// Update steps go on after the session ends, so the page must not say to close it first.
#[test]
fn ended_session_has_its_own_message_while_update_steps_are_shown() {
    let temp = tempfile::tempdir().unwrap();
    let page = Page::launch(&temp.path().join("settings.json"));
    let (status, script) = page.request("GET", "/settings.js", "");
    assert_eq!(status, 200);
    for line in [
        "show(status, steps ? text.ended_steps : text.ended);",
        "ended_steps: \"Settings closed. Finish the steps below, then close this tab.\"",
        "ended: \"Settings closed. You can close this tab.\"",
    ] {
        assert!(script.contains(line), "{line}");
    }
}

#[test]
fn settings_page_stops_after_last_client_disconnects() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let mut page = Page::launch(&path);

    let first = page.open_events();
    drop(first);
    let second = page.open_events();
    std::thread::sleep(Duration::from_millis(2500));
    assert!(
        page.child.try_wait().unwrap().is_none(),
        "reconnecting within the grace period must keep the settings server alive"
    );
    assert_eq!(page.load()["fields"]["transport"], "stdio");

    drop(second);
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(status) = page.child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "settings server did not stop after the last client disconnected"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn settings_page_refuses_stale_edits_and_malformed_files() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let page = Page::launch(&path);
    let missing = page.load();
    assert_eq!(missing["fields"]["transport"], "stdio");
    assert!(!path.exists());

    let (status, body) = page.save(&missing["revision"], json!({"http_address": "0.0.0.0"}));
    assert_eq!(status, 400, "{body}");
    assert!(!path.exists());
    let (status, body) = page.save(&missing["revision"], json!({"transport": "stdio"}));
    assert_eq!(status, 200, "{body}");

    let loaded = page.load();
    let external = r#"{"transport":"http","ipc_address":"canonical"}"#;
    fs::write(&path, external).unwrap();
    assert_eq!(
        page.save(&loaded["revision"], json!({"transport": "both"}))
            .0,
        409
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), external);

    let current = page.load();
    assert_eq!(current["fields"]["ipc_address"], "canonical");
    assert_eq!(
        page.save(&current["revision"], json!({"ipc_address": "changed"}))
            .0,
        200
    );
    let changed: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(changed, json!({"transport":"http","ipc_address":"changed"}));

    let malformed = "{ broken";
    fs::write(&path, malformed).unwrap();
    assert_eq!(page.request("GET", "/settings", "").0, 500);
    assert_eq!(
        page.save(&page_revision(malformed), json!({"transport": "http"}))
            .0,
        500
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), malformed);
}

fn page_revision(source: &str) -> Value {
    use sha2::{Digest, Sha256};
    json!(format!("{:02x?}", Sha256::digest(source).as_slice()))
}

fn setup_client(page: &Page, name: &str) -> Value {
    let (status, body) = page.request("GET", "/client-setup", "");
    assert_eq!(status, 200, "{body}");
    let setup: Value = serde_json::from_str(&body).unwrap();
    setup["clients"]
        .as_array()
        .unwrap()
        .iter()
        .find(|client| client["id"] == name)
        .unwrap()
        .clone()
}

#[test]
fn client_setup_preserves_profiles_and_verifies_registration() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let codex = home.join("Codex profile");
    let claude = home.join("Claude profile");
    let empty_path = home.join("empty-path");
    fs::create_dir(&codex).unwrap();
    fs::create_dir(&claude).unwrap();
    let codex_config = codex.join("config.toml");
    let original = "# Keep this comment\n[mcp_servers.other]\ncommand = 'other-mcp'\n";
    fs::write(&codex_config, original).unwrap();
    let claude_config = claude.join(".claude.json");
    let page = Page::launch_with(
        &home.join("settings.json"),
        &[
            ("CODEX_HOME", &codex),
            ("CLAUDE_CONFIG_DIR", &claude),
            ("PATH", &empty_path),
        ],
    );
    assert_eq!(setup_client(&page, "codex")["mcp"], "unconfigured");
    assert_eq!(setup_client(&page, "claude")["mcp"], "undetected");
    assert_eq!(fs::read_to_string(&codex_config).unwrap(), original);
    assert_eq!(page.request("POST", "/client-setup/claude/mcp", "").0, 409);
    assert!(!claude_config.exists());

    let action = "/client-setup/codex/mcp";
    assert_eq!(
        page.request_with("POST", action, "", &page.endpoint.to_string(), "wrong")
            .0,
        403
    );
    assert_eq!(fs::read_to_string(&codex_config).unwrap(), original);
    assert_eq!(page.request("POST", action, "").0, 200);
    let installed = fs::read_to_string(&codex_config).unwrap();
    assert!(installed.contains(original));
    let parsed: toml::Value = toml::from_str(&installed).unwrap();
    let entry = &parsed["mcp_servers"]["copperpour"];
    assert_eq!(
        Path::new(entry["command"].as_str().unwrap()),
        Path::new(env!("CARGO_BIN_EXE_copperpour"))
    );
    assert_eq!(
        entry["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|arg| arg.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["--client", "codex", "--stdio"]
    );
    assert_eq!(setup_client(&page, "codex")["mcp"], "configured");
    assert_eq!(page.request("POST", action, "").0, 200);
    assert_eq!(fs::read_to_string(&codex_config).unwrap(), installed);

    let conflicting =
        r#"{"mcpServers":{"copperpour":{"type":"http","url":"https://example.test/mcp"}}}"#;
    fs::write(&claude_config, conflicting).unwrap();
    assert_eq!(setup_client(&page, "claude")["mcp"], "conflict");
    assert_eq!(page.request("POST", "/client-setup/claude/mcp", "").0, 409);
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), conflicting);

    let other = json!({"theme":"dark","mcpServers":{"other":{"command":"other-mcp"}}});
    fs::write(&claude_config, other.to_string()).unwrap();
    assert_eq!(setup_client(&page, "claude")["mcp"], "unconfigured");
    assert_eq!(page.request("POST", "/client-setup/claude/mcp", "").0, 200);
    let mut installed: Value = serde_json::from_slice(&fs::read(&claude_config).unwrap()).unwrap();
    let entry = installed["mcpServers"]
        .as_object_mut()
        .unwrap()
        .remove("copperpour")
        .unwrap();
    assert_eq!(entry["type"], "stdio");
    assert_eq!(entry["args"], json!(["--client", "claude", "--stdio"]));
    assert_eq!(
        Path::new(entry["command"].as_str().unwrap()),
        Path::new(env!("CARGO_BIN_EXE_copperpour"))
    );
    assert_eq!(installed, other);
    assert_eq!(setup_client(&page, "claude")["mcp"], "configured");

    let mut non_server = entry;
    non_server["args"] = json!(["--version"]);
    installed["mcpServers"]["copperpour"] = non_server;
    let non_server = installed.to_string();
    fs::write(&claude_config, &non_server).unwrap();
    assert_eq!(setup_client(&page, "claude")["mcp"], "conflict");
    assert_eq!(page.request("POST", "/client-setup/claude/mcp", "").0, 409);
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), non_server);
    let custom_config = home.join("custom.toml");
    let mut existing = installed;
    let entry = &mut existing["mcpServers"]["copperpour"];
    entry["args"] = json!(["--config", custom_config]);
    let manual = existing.to_string();
    fs::write(&claude_config, &manual).unwrap();
    fs::write(&custom_config, "transport = \"http\"\n").unwrap();
    assert_eq!(setup_client(&page, "claude")["mcp"], "conflict");
    let (status, body) = page.request("POST", "/client-setup/claude/mcp", "");
    assert_eq!(status, 409);
    assert!(body.contains("different Copperpour entry"), "{body}");
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), manual);

    fs::write(&custom_config, "transport = \"stdio\"\n").unwrap();
    assert_eq!(setup_client(&page, "claude")["mcp"], "configured");
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), manual);
    fs::write(&custom_config, "transport = \"both\"\n").unwrap();
    assert_eq!(setup_client(&page, "claude")["mcp"], "configured");
    assert_eq!(page.request("POST", "/client-setup/claude/mcp", "").0, 200);
    assert_eq!(fs::read_to_string(&claude_config).unwrap(), manual);

    existing["mcpServers"]["copperpour"]["args"] = json!(["--stdio", "--config", custom_config]);
    fs::write(&claude_config, existing.to_string()).unwrap();
    fs::write(&custom_config, "transport = \"http\"\n").unwrap();
    assert_eq!(setup_client(&page, "claude")["mcp"], "configured");
    #[cfg(unix)]
    {
        // Startup selects the parser using the link name, so the extension of
        // the underlying file deliberately disagrees with its TOML contents.
        let target = home.join("underlying.json");
        fs::rename(&custom_config, &target).unwrap();
        std::os::unix::fs::symlink(&target, &custom_config).unwrap();
        assert_eq!(setup_client(&page, "claude")["mcp"], "configured");
        assert_eq!(page.request("POST", "/client-setup/claude/mcp", "").0, 200);
        assert!(
            fs::symlink_metadata(&custom_config)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_to_string(&target).unwrap(),
            "transport = \"http\"\n"
        );
        fs::remove_file(&target).unwrap();
        assert_eq!(setup_client(&page, "claude")["mcp"], "conflict");
        fs::create_dir(&target).unwrap();
        assert_eq!(setup_client(&page, "claude")["mcp"], "conflict");
    }

    assert!(!home.join("settings.json").exists());
}

#[cfg(unix)]
#[test]
fn client_setup_checks_guidance_without_writing_and_preserves_local_edits() {
    use sha2::{Digest, Sha256};

    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let output = Command::new(env!("CARGO_BIN_EXE_copperpour"))
        .args(["init", "--client", "codex"])
        .env("HOME", home)
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    let state = home.join(".copperpour");
    let manifest = state.join(".installed-manifest-codex.json");
    let mut recorded: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let stale = home.join(".agents/skills/copperpour/SKILL.md");
    let current = fs::read(&stale).unwrap();
    let old = "older Copperpour bundle";
    fs::write(&stale, old).unwrap();
    let digest = Sha256::digest(old)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    recorded["files"]["skill:copperpour/SKILL.md"] = json!(digest);
    let recorded = recorded.to_string();
    fs::write(&manifest, &recorded).unwrap();
    let edited = home.join(".agents/skills/kicad-pcb/SKILL.md");
    fs::write(&edited, "my design guidance").unwrap();
    let codex = home.join(".codex");
    fs::create_dir(&codex).unwrap();
    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("HOME", home), ("CODEX_HOME", &codex), ("PATH", home)],
    );
    for _ in 0..2 {
        let status = setup_client(&page, "codex");
        assert_eq!(status["guidance"]["state"], "out_of_sync");
        assert_eq!(status["guidance"]["can_update"], true);
        assert_eq!(fs::read_to_string(&stale).unwrap(), old);
        assert_eq!(fs::read_to_string(&manifest).unwrap(), recorded);
        assert!(!state.join(".guidance-checked-codex").exists());
    }

    // Hold the same lock as another Copperpour process would. The action
    // must return promptly and leave both guidance and ownership records intact.
    let lock = HeldGuidanceLock::acquire(&home.join(".copperpour-guidance.lock"), false);
    let (status, body) = page.request("POST", "/client-setup/codex/guidance", "");
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("lock skill files"), "{body}");
    assert_eq!(fs::read_to_string(&stale).unwrap(), old);
    assert_eq!(fs::read_to_string(&manifest).unwrap(), recorded);
    // Keep a duplicate fd open across drop to verify unlock does not rely on
    // closing the last open file description.
    let _retained_fd = lock.try_clone();
    drop(lock);

    let invalid_state = Page::launch_with(
        &home.join("settings.json"),
        &[
            ("HOME", home),
            ("CODEX_HOME", &codex),
            ("PATH", home),
            ("COPPERPOUR_STATE_DIR", Path::new("relative")),
        ],
    );
    let (status, body) = invalid_state.request("POST", "/client-setup/codex/guidance", "");
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("could not be updated"), "{body}");
    assert_eq!(fs::read_to_string(&stale).unwrap(), old);
    assert_eq!(fs::read_to_string(&edited).unwrap(), "my design guidance");

    let (status, body) = page.request("POST", "/client-setup/codex/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("except files you edited"), "{body}");
    let active: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    let digest = Sha256::digest(&current)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(active["files"]["skill:copperpour/SKILL.md"], digest);
    assert_eq!(fs::read(&stale).unwrap(), current);
    assert_eq!(fs::read_to_string(&edited).unwrap(), "my design guidance");
    assert_eq!(
        setup_client(&page, "codex")["guidance"]["state"],
        "out_of_sync"
    );
    assert!(!codex.join("config.toml").exists());
    assert!(!home.join("settings.json").exists());
}

#[cfg(unix)]
#[test]
fn client_setup_repairs_a_stale_ownership_record_when_guidance_is_current() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let output = Command::new(env!("CARGO_BIN_EXE_copperpour"))
        .args(["init", "--client", "codex"])
        .env("HOME", home)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let manifest = home.join(".copperpour/.installed-manifest-codex.json");
    let untouched = fs::read(&manifest).unwrap();
    let mut stale: Value = serde_json::from_slice(&untouched).unwrap();
    stale["files"]["skill:copperpour/SKILL.md"] = json!("previous digest");
    let stale = stale.to_string();
    fs::write(&manifest, &stale).unwrap();

    let page = Page::launch_with(
        &home.join("settings.json"),
        &[
            ("HOME", home),
            ("CODEX_HOME", home),
            ("CLAUDE_CONFIG_DIR", home),
            ("PATH", home),
        ],
    );
    let before = setup_client(&page, "codex");
    assert_eq!(before["guidance"]["state"], "ownership_out_of_sync");
    assert_eq!(before["guidance"]["can_update"], true);
    assert_eq!(fs::read_to_string(&manifest).unwrap(), stale);
    let (status, body) = page.request("POST", "/client-setup/codex/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("record of skill files"), "{body}");
    assert_eq!(fs::read(&manifest).unwrap(), untouched);
    let after = setup_client(&page, "codex");
    assert_eq!(after["guidance"]["state"], "current");
    assert_eq!(after["guidance"]["can_update"], false);

    let marker = home.join(".copperpour/.installed-codex");
    let version = fs::read_to_string(&marker).unwrap();
    let previous = "0.15.0";
    let mut interrupted: Value = serde_json::from_slice(&untouched).unwrap();
    interrupted["previous_version"] = json!(previous);
    // A manifest staged by a different build cannot advance this install.
    interrupted["version"] = json!("99.0.0");
    fs::write(&manifest, interrupted.to_string()).unwrap();
    fs::write(&marker, previous).unwrap();
    assert_eq!(
        setup_client(&page, "codex")["guidance"]["can_update"],
        false
    );
    assert_eq!(
        page.request("POST", "/client-setup/codex/guidance", "").0,
        200
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), previous);

    interrupted["version"] = json!(version);
    fs::write(&manifest, interrupted.to_string()).unwrap();
    let skill = home.join(".agents/skills/copperpour/SKILL.md");
    let bundled = fs::read(&skill).unwrap();
    fs::write(&skill, "my local guidance").unwrap();
    let (status, body) = page.request("POST", "/client-setup/codex/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("kept your edited skill files"), "{body}");
    assert_eq!(fs::read_to_string(&skill).unwrap(), "my local guidance");
    assert_eq!(fs::read_to_string(&marker).unwrap(), previous);

    fs::write(&skill, bundled).unwrap();
    let before = setup_client(&page, "codex");
    assert_eq!(before["guidance"]["state"], "ownership_out_of_sync");
    assert_eq!(before["guidance"]["can_update"], true);
    assert_eq!(fs::read_to_string(&marker).unwrap(), previous);
    let (status, body) = page.request("POST", "/client-setup/codex/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("record of skill files"), "{body}");
    assert_eq!(fs::read_to_string(marker).unwrap(), version);
    assert_eq!(
        setup_client(&page, "codex")["guidance"]["can_update"],
        false
    );
}

#[test]
fn client_setup_uses_create_only_registration_and_rejects_bad_profiles() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let config_dir = dir.join("profile");
    let config = config_dir.join("config.toml");
    let program = dir.join(if cfg!(windows) { "codex.exe" } else { "codex" });
    fs::write(&program, "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let page = Page::launch_with(
        &dir.join("settings.json"),
        &[
            ("CODEX_HOME", &config_dir),
            ("CLAUDE_CONFIG_DIR", dir),
            ("PATH", dir),
        ],
    );
    assert_eq!(setup_client(&page, "codex")["mcp"], "unconfigured");
    assert!(!config_dir.exists());

    let action = "/client-setup/codex/mcp";
    let (status, body) = page.request("POST", action, "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Restart"));
    assert_eq!(setup_client(&page, "codex")["mcp"], "configured");
    let registration = fs::read_to_string(&config).unwrap();

    // A user-disabled entry is still owned by the user.
    let disabled = format!("{registration}enabled = false\n");
    fs::write(&config, &disabled).unwrap();
    assert_eq!(setup_client(&page, "codex")["mcp"], "conflict");
    assert_eq!(page.request("POST", action, "").0, 409);
    assert_eq!(fs::read_to_string(&config).unwrap(), disabled);

    // Registration under an alternate name already launches this installation.
    let renamed = registration.replace("[mcp_servers.copperpour]", "[mcp_servers.eda]");
    fs::write(&config, &renamed).unwrap();
    assert_eq!(setup_client(&page, "codex")["mcp"], "configured");
    assert_eq!(page.request("POST", action, "").0, 200);
    assert_eq!(fs::read_to_string(&config).unwrap(), renamed);

    #[cfg(unix)]
    {
        let alias = dir.join("eda-binary");
        std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_copperpour"), &alias).unwrap();
        let command = toml::Value::String(alias.to_str().unwrap().into());
        let aliased = format!("[mcp_servers.eda]\ncommand = {command}\n");
        fs::write(&config, &aliased).unwrap();
        assert_eq!(setup_client(&page, "codex")["mcp"], "configured");
        assert_eq!(page.request("POST", action, "").0, 200);
        assert_eq!(fs::read_to_string(&config).unwrap(), aliased);
    }

    let path_command = "[mcp_servers.eda]\ncommand = \"copperpour\"\n";
    fs::write(&config, path_command).unwrap();
    assert_eq!(setup_client(&page, "codex")["mcp"], "conflict");
    assert_eq!(page.request("POST", action, "").0, 409);
    assert_eq!(fs::read_to_string(&config).unwrap(), path_command);

    for bad in ["[mcp_servers\n", "mcp_servers = 12\n"] {
        fs::write(&config, bad).unwrap();
        assert_eq!(setup_client(&page, "codex")["mcp"], "unavailable");
        assert_eq!(page.request("POST", action, "").0, 409);
        assert_eq!(fs::read_to_string(&config).unwrap(), bad);
    }
}

#[test]
fn client_setup_supports_antigravity_mcp_registration() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = isolated_page(home);
    let config = home.join(".gemini/config/mcp_config.json");
    check_json_client(&page, "antigravity", &config, None);
    fs::remove_dir(&config).unwrap();

    // Disabled and remote `serverUrl` entries are conflicts and stay untouched.
    for rest in [
        json!({"disabled": true}),
        json!({"serverUrl": "https://example.test/mcp"}),
    ] {
        let entry = copperpour_entry(env!("CARGO_BIN_EXE_copperpour"), rest).to_string();
        fs::write(&config, &entry).unwrap();
        assert_eq!(setup_client(&page, "antigravity")["mcp"], "conflict");
        assert_eq!(
            page.request("POST", "/client-setup/antigravity/mcp", "").0,
            409
        );
        assert_eq!(fs::read_to_string(&config).unwrap(), entry);
    }
}

#[test]
fn client_setup_detects_antigravity_cli_before_the_profile_directory_exists() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let bin = home.join("bin");
    fs::create_dir(&bin).unwrap();
    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("COPPERPOUR_HOME", home), ("PATH", &bin)],
    );
    assert_eq!(setup_client(&page, "antigravity")["mcp"], "undetected");
    #[cfg(windows)]
    let programs = ["agy.exe", "agy.cmd"];
    #[cfg(not(windows))]
    let programs = ["agy"];
    for program in programs {
        let agy = bin.join(program);
        fs::write(&agy, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&agy, fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert_eq!(setup_client(&page, "antigravity")["mcp"], "unconfigured");
        assert!(!home.join(".gemini/config").exists());
        fs::remove_file(agy).unwrap();
    }
    fs::create_dir(bin.join(programs[0])).unwrap();
    assert_eq!(setup_client(&page, "antigravity")["mcp"], "undetected");
}

#[test]
fn client_setup_updates_antigravity_guidance_and_preserves_local_edits() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let skills = home.join(".gemini/config/skills");
    let marker = skills.join(".copperpour-skills.json");

    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("COPPERPOUR_HOME", home), ("PATH", home)],
    );
    let initial = setup_client(&page, "antigravity");
    assert_eq!(initial["guidance"]["state"], "not_installed");
    assert_eq!(initial["guidance"]["can_update"], false);

    let output = Command::new(env!("CARGO_BIN_EXE_copperpour"))
        .args(["init", "--client", "antigravity"])
        .env("COPPERPOUR_HOME", home)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");

    let current_status = setup_client(&page, "antigravity");
    assert_eq!(current_status["guidance"]["state"], "current");
    assert_eq!(current_status["guidance"]["can_update"], false);

    let stale = skills.join("copperpour/SKILL.md");
    let current = fs::read_to_string(&stale).unwrap();
    let old = "older Antigravity skill";
    fs::write(&stale, old).unwrap();
    let edited = skills.join("kicad-pcb/SKILL.md");
    fs::write(&edited, "my antigravity guidance").unwrap();
    let retired = skills.join("retired-skill/SKILL.md");
    fs::create_dir_all(retired.parent().unwrap()).unwrap();
    fs::write(&retired, "retired content").unwrap();

    let mut ownership: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    ownership["files"]["copperpour/SKILL.md"] = json!(old);
    ownership["files"]["retired-skill/SKILL.md"] = json!("retired content");
    let ownership_text = serde_json::to_string_pretty(&ownership).unwrap();
    fs::write(&marker, &ownership_text).unwrap();

    // Viewing Settings must be strictly read-only.
    let before = setup_client(&page, "antigravity");
    assert_eq!(before["guidance"]["state"], "out_of_sync");
    assert_eq!(before["guidance"]["can_update"], true);
    assert_eq!(fs::read_to_string(&stale).unwrap(), old);
    assert_eq!(fs::read_to_string(&marker).unwrap(), ownership_text);
    assert!(retired.exists());

    let (status, body) = page.request("POST", "/client-setup/antigravity/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("kept your edits"), "{body}");
    assert_eq!(fs::read_to_string(&stale).unwrap(), current);
    assert_eq!(
        fs::read_to_string(&edited).unwrap(),
        "my antigravity guidance"
    );
    assert!(!retired.exists());
    let updated_marker: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    assert_eq!(updated_marker["files"]["copperpour/SKILL.md"], current);
    assert!(
        updated_marker["files"]
            .get("retired-skill/SKILL.md")
            .is_none()
    );

    // Restore the locally edited file, then verify stale ownership marker repair.
    let output = Command::new(env!("CARGO_BIN_EXE_copperpour"))
        .args(["init", "--client", "antigravity"])
        .env("COPPERPOUR_HOME", home)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let pcb_current = updated_marker["files"]["kicad-pcb/SKILL.md"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(&edited, &pcb_current).unwrap();
    let mut stale_marker = updated_marker;
    stale_marker["files"]["copperpour/SKILL.md"] = json!("stale record");
    fs::write(
        &marker,
        serde_json::to_string_pretty(&stale_marker).unwrap(),
    )
    .unwrap();

    let repair_before = setup_client(&page, "antigravity");
    assert_eq!(repair_before["guidance"]["state"], "ownership_out_of_sync");
    assert_eq!(repair_before["guidance"]["can_update"], true);
    let (status, body) = page.request("POST", "/client-setup/antigravity/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("record of skill files"), "{body}");
    let repair_after = setup_client(&page, "antigravity");
    assert_eq!(repair_after["guidance"]["state"], "current");
    assert_eq!(repair_after["guidance"]["can_update"], false);
}

#[test]
fn client_setup_preserves_edited_retired_antigravity_guidance() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let skills = home.join(".gemini/config/skills");
    let retired = skills.join("retired-skill/SKILL.md");
    let marker = skills.join(".copperpour-skills.json");
    fs::create_dir_all(retired.parent().unwrap()).unwrap();
    fs::write(&retired, "my retired skill").unwrap();
    fs::write(
        &marker,
        r#"{"files":{"retired-skill/SKILL.md":"retired bundle"}}"#,
    )
    .unwrap();

    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("COPPERPOUR_HOME", home), ("PATH", home)],
    );
    let (status, body) = page.request("POST", "/client-setup/antigravity/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("kept your edits"), "{body}");
    assert_eq!(fs::read_to_string(retired).unwrap(), "my retired skill");
    let ownership: Value = serde_json::from_slice(&fs::read(marker).unwrap()).unwrap();
    assert_eq!(
        ownership["files"]["retired-skill/SKILL.md"],
        "retired bundle"
    );
}

#[test]
fn client_setup_and_portable_cli_share_the_antigravity_guidance_lock() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let run = |action| {
        Command::new(env!("CARGO_BIN_EXE_copperpour"))
            .args([action, "--client", "antigravity"])
            .env("COPPERPOUR_HOME", home)
            .output()
            .unwrap()
    };
    let output = run("init");
    assert!(output.status.success(), "{output:?}");
    let lock = HeldGuidanceLock::acquire(&home.join(".copperpour-guidance.lock"), true);
    let root = home.join(".gemini/config/skills");
    let skill = root.join("copperpour/SKILL.md");
    let marker = root.join(".copperpour-skills.json");
    let bundled = fs::read(&skill).unwrap();
    let mut ownership: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    ownership["files"]["copperpour/SKILL.md"] = json!("old bundle");
    let original_marker = ownership.to_string();
    fs::write(&marker, &original_marker).unwrap();
    fs::write(&skill, "old bundle").unwrap();

    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("COPPERPOUR_HOME", home), ("PATH", home)],
    );
    let (status, body) = page.request("POST", "/client-setup/antigravity/guidance", "");
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("lock skill files"), "{body}");
    for action in ["init", "uninstall"] {
        let output = run(action);
        assert!(!output.status.success(), "{action}: {output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("lock skill files"));
        assert_eq!(fs::read_to_string(&marker).unwrap(), original_marker);
        assert_eq!(fs::read_to_string(&skill).unwrap(), "old bundle");
    }
    assert!(run("status").status.success());

    // Simulate a sibling test thread's fork() retaining the open file
    // description until execve().
    let _retained_fd = lock.try_clone();
    drop(lock);
    let (status, body) = page.request("POST", "/client-setup/antigravity/guidance", "");
    assert_eq!(status, 200, "{body}");
    assert_eq!(fs::read(skill).unwrap(), bundled);
    assert!(run("uninstall").status.success());
}

#[test]
fn client_setup_refuses_antigravity_marker_path_traversal() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let skills = home.join(".gemini/config/skills");
    let outside = home.join(".gemini/config/outside");
    let marker = skills.join(".copperpour-skills.json");
    fs::create_dir_all(&skills).unwrap();
    fs::write(&outside, "mine").unwrap();
    let marker_text = r#"{"files":{"../outside":"mine"}}"#;
    fs::write(&marker, marker_text).unwrap();

    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("COPPERPOUR_HOME", home), ("PATH", home)],
    );
    let (status, body) = page.request("POST", "/client-setup/antigravity/guidance", "");
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("not a skill file path"), "{body}");
    assert_eq!(fs::read_to_string(&outside).unwrap(), "mine");
    assert_eq!(fs::read_to_string(&marker).unwrap(), marker_text);
}

/// A config entry for `copperpour`, with `rest` merged into it.
fn copperpour_entry(command: &str, rest: Value) -> Value {
    let mut entry = json!({"command": command, "args": ["--stdio"]});
    entry
        .as_object_mut()
        .unwrap()
        .extend(rest.as_object().unwrap().clone());
    json!({"mcpServers": {"copperpour": entry}})
}

/// Settings with every client folder redirected into `home`.
fn isolated_page(home: &Path) -> Page {
    let empty_path = home.join("empty-path");
    // Not the `~/.config` fallback, so that ignoring the variable fails.
    let xdg = home.join("xdg");
    let roaming = home.join("Roaming");
    let local = home.join("Local");
    Page::launch_with(
        &home.join("settings.json"),
        &[
            ("COPPERPOUR_HOME", home),
            ("PATH", &empty_path),
            ("XDG_CONFIG_HOME", &xdg),
            ("APPDATA", &roaming),
            ("LOCALAPPDATA", &local),
        ],
    )
}

fn claude_desktop_dir(home: &Path) -> PathBuf {
    home.join(if cfg!(windows) {
        "Roaming/Claude"
    } else if cfg!(target_os = "macos") {
        "Library/Application Support/Claude"
    } else {
        "xdg/Claude"
    })
}

/// The registration contract of the JSON clients that their folder detects.
fn check_json_client(page: &Page, client: &str, config: &Path, written_type: Option<&str>) {
    let action = format!("/client-setup/{client}/mcp");
    let post = || page.request("POST", &action, "");
    let exe = env!("CARGO_BIN_EXE_copperpour");

    let undetected = setup_client(page, client);
    assert_eq!(undetected["mcp"], "undetected");
    assert_eq!(undetected["registered_command"], Value::Null);
    assert_eq!(post().0, 409);
    assert!(!config.parent().unwrap().exists());

    // The client's folder alone detects it, and a status check writes nothing.
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    assert_eq!(setup_client(page, client)["mcp"], "unconfigured");
    assert!(!config.exists());
    let (status, body) = post();
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("Restart"), "{body}");

    // Unrelated settings and servers survive, down to a number's spelling.
    let other = r#"{"preferences":{"zoom":1.50},"mcpServers":{"other":{"command":"other-mcp"}}}"#;
    fs::write(config, other).unwrap();
    assert_eq!(setup_client(page, client)["mcp"], "unconfigured");
    let (status, body) = post();
    assert_eq!(status, 200, "{body}");
    let written = fs::read_to_string(config).unwrap();
    assert!(written.contains(r#"{"zoom":1.50}"#), "{written}");
    let mut profile: Value = serde_json::from_str(&written).unwrap();
    let entry = profile["mcpServers"]
        .as_object_mut()
        .unwrap()
        .remove("copperpour")
        .unwrap();
    assert_eq!(profile, serde_json::from_str::<Value>(other).unwrap());
    assert_eq!(entry.get("type").and_then(Value::as_str), written_type);
    assert_eq!(
        Path::new(entry["command"].as_str().unwrap()),
        Path::new(exe)
    );
    assert_eq!(entry["args"], json!(["--stdio"]));
    let configured = setup_client(page, client);
    assert_eq!(configured["mcp"], "configured");
    assert_eq!(configured["registered_command"], Value::Null);
    assert_eq!(post().0, 200);
    assert_eq!(fs::read_to_string(config).unwrap(), written);

    // An entry for another executable is named; one that only differs in its
    // transport is not, since its executable is the right one.
    let old = "/old/plugins/bin/copperpour";
    for (entry, registered) in [
        (copperpour_entry(old, json!({})), json!(old)),
        (
            copperpour_entry("copperpour", json!({})),
            json!("copperpour"),
        ),
        (copperpour_entry(exe, json!({"type": "http"})), Value::Null),
    ] {
        let entry = entry.to_string();
        fs::write(config, &entry).unwrap();
        let conflict = setup_client(page, client);
        assert_eq!(conflict["mcp"], "conflict", "{entry}");
        assert_eq!(conflict["registered_command"], registered, "{entry}");
        assert_eq!(post().0, 409);
        assert_eq!(fs::read_to_string(config).unwrap(), entry);
    }

    for bad in ["{", r#"{"mcpServers":[]}"#] {
        fs::write(config, bad).unwrap();
        assert_eq!(setup_client(page, client)["mcp"], "unavailable");
        assert_eq!(post().0, 409);
        assert_eq!(fs::read_to_string(config).unwrap(), bad);
    }
    fs::remove_file(config).unwrap();
    fs::create_dir(config).unwrap();
    assert_eq!(setup_client(page, client)["mcp"], "unavailable");
}

#[test]
fn client_setup_registers_cursor() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = isolated_page(home);
    check_json_client(
        &page,
        "cursor",
        &home.join(".cursor/mcp.json"),
        Some("stdio"),
    );
}

/// Its proxy takes the connection and never answers.
#[cfg(feature = "jlcpcb")]
#[test]
fn settings_page_cancels_a_download_that_gets_no_answer() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("http://{}", silent.local_addr().unwrap());
    let env = ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
        .map(|name| (name, Path::new(&proxy)));
    // An exception that this computer makes must not lead to the real feed.
    let direct = ["NO_PROXY", "no_proxy"].map(|name| (name, Path::new("")));
    let home_env = [("COPPERPOUR_HOME", home), ("APPDATA", home)];
    let env = [&env[..], &direct, &home_env].concat();
    let settings = home.join("settings.json");
    let page = Page::launch_with(&settings, &env);
    let default = PathBuf::from(detected(&page)["catalog"]["path"].as_str().unwrap());
    let state = || page.request("GET", "/catalog", "").1;
    // Afterward it can start again.
    for _ in 0..2 {
        assert_eq!(page.request("POST", "/catalog/download", "").0, 204);
        assert!(state().contains("downloading"), "{}", state());
        // A second click does not start a second download, which the cancel would miss.
        assert_eq!(page.request("POST", "/catalog/download", "").0, 204);
        // Nor does it pass for the download of a path that was saved meanwhile.
        let other = json!({"jlcpcb_db_path": home.join("other.db")});
        fs::write(&settings, other.to_string()).unwrap();
        let (code, body) = page.request("POST", "/catalog/download", "");
        assert_eq!(code, 409, "{body}");
        fs::remove_file(&settings).unwrap();
        assert_eq!(page.request("DELETE", "/catalog/download", "").0, 204);
        assert!(wait_for(REQUEST_TIMEOUT, || !state().contains("downloading")));
        assert!(state().contains("canceled"), "{}", state());
        assert_eq!(fs::read_dir(default.parent().unwrap()).unwrap().count(), 0);
    }
}

/// KiCad gives its address to the programs it starts. An AI client's server will not have it.
#[test]
fn settings_page_ignores_the_address_from_the_kicad_that_started_it() {
    if kicad_may_answer() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let socket = ("KICAD_API_SOCKET", Path::new("ipc:///nowhere.sock"));
    for (env, source) in [
        (vec![socket], "KICAD_API_SOCKET"),
        (
            vec![socket, ("KICAD_API_TOKEN", Path::new("token"))],
            "unresolved",
        ),
    ] {
        let path = temp.path().join("settings.json");
        let page = Page::launch_with(&path, &env);
        assert_eq!(detected(&page)["ipc"]["source"], source);
        // An address that the user saved counts either way.
        fs::write(&path, r#"{"ipc_address": "ipc:///saved.sock"}"#).unwrap();
        assert_eq!(detected(&page)["ipc"]["source"], "config");
        fs::remove_file(&path).unwrap();
    }
}

/// The saved address may be another KiCad's than the one that started Settings.
#[test]
fn settings_page_does_not_send_the_token_of_the_kicad_that_started_it() {
    use nng::options::{Options, RecvTimeout};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("settings.json");
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("tcp://{}", free.local_addr().unwrap());
    drop(free);
    let kicad = nng::Socket::new(nng::Protocol::Rep0).unwrap();
    kicad.set_opt::<RecvTimeout>(Some(REQUEST_TIMEOUT)).unwrap();
    kicad.listen(&address).unwrap();
    fs::write(&path, json!({"ipc_address": address}).to_string()).unwrap();
    let page = Page::launch_with(&path, &[("KICAD_API_TOKEN", Path::new("s3cret"))]);
    let request = std::thread::spawn(move || {
        let request = kicad.recv().unwrap();
        kicad.send(nng::Message::new()).unwrap();
        request.as_slice().to_vec()
    });
    let found = detected(&page);
    assert_eq!(found["ipc"]["source"], "config");
    let request = String::from_utf8_lossy(&request.join().unwrap()).into_owned();
    assert!(request.contains("GetVersion"), "{request}");
    assert!(!request.contains("s3cret"), "{request}");
}

#[test]
fn client_setup_registers_claude_desktop() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = isolated_page(home);
    let config = claude_desktop_dir(home).join("claude_desktop_config.json");
    check_json_client(&page, "claude_desktop", &config, None);

    let client = setup_client(&page, "claude_desktop");
    assert_eq!(client["guidance"], Value::Null);
    let (status, body) = page.request("POST", "/client-setup/claude_desktop/guidance", "");
    assert_eq!(status, 409, "{body}");
}

#[test]
fn client_setup_does_not_register_claude_desktop_beside_its_extension() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = isolated_page(home);
    let dir = claude_desktop_dir(home);
    let config = dir.join("claude_desktop_config.json");
    // The folder and settings names Claude Desktop gives the released `.mcpb`.
    let extension = dir.join("Claude Extensions/local.mcpb.copperpour.copperpour");
    let settings = dir.join("Claude Extensions Settings/local.mcpb.copperpour.copperpour.json");
    fs::create_dir_all(&extension).unwrap();
    fs::create_dir_all(settings.parent().unwrap()).unwrap();
    let manual = copperpour_entry(env!("CARGO_BIN_EXE_copperpour"), json!({})).to_string();
    let action = "/client-setup/claude_desktop/mcp";

    // Without a settings file the extension counts as enabled.
    for (enabled, beside_manual) in [
        (None, "extension_conflict"),
        (Some(true), "extension_conflict"),
        (Some(false), "configured"),
    ] {
        if let Some(enabled) = enabled {
            fs::write(&settings, json!({"isEnabled": enabled}).to_string()).unwrap();
        }
        let alone = setup_client(&page, "claude_desktop");
        assert_eq!(alone["mcp"], "extension", "{enabled:?}");
        let (status, body) = page.request("POST", action, "");
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("extension"), "{body}");
        assert!(!config.exists());

        fs::write(&config, &manual).unwrap();
        assert_eq!(
            setup_client(&page, "claude_desktop")["mcp"],
            beside_manual,
            "{enabled:?}"
        );
        let (status, body) = page.request("POST", action, "");
        let refused = beside_manual == "extension_conflict";
        assert_eq!(status, if refused { 409 } else { 200 }, "{body}");
        assert_eq!(body.contains("start twice"), refused, "{body}");
        assert_eq!(fs::read_to_string(&config).unwrap(), manual);
        // Disconnect removes the entry and leaves the extension.
        let disconnect = || {
            page.request("POST", "/client-setup/claude_desktop/disconnect", "")
                .0
        };
        assert_eq!(disconnect(), 200);
        assert_eq!(setup_client(&page, "claude_desktop")["mcp"], "extension");
        assert_eq!(disconnect(), 409);
        let reconnect = "/client-setup/claude_desktop/reconnect";
        assert_eq!(page.request("POST", reconnect, "").0, 409);

        // An entry for another executable is named beside the extension too.
        let old = "/old/bin/copperpour";
        fs::write(&config, copperpour_entry(old, json!({})).to_string()).unwrap();
        let other = setup_client(&page, "claude_desktop");
        let state = if refused { beside_manual } else { "conflict" };
        assert_eq!(other["mcp"], state, "{enabled:?}");
        assert_eq!(other["registered_command"], old);
        fs::remove_file(&config).unwrap();
    }
}

#[cfg(windows)]
#[test]
fn client_setup_uses_the_packaged_claude_desktop_profile() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = isolated_page(home);
    fs::create_dir_all(claude_desktop_dir(home)).unwrap();
    let packaged = home.join("Local/Packages/Claude_pzs8sxrjxfjjc/LocalCache/Roaming/Claude");
    fs::create_dir_all(&packaged).unwrap();
    let (status, body) = page.request("POST", "/client-setup/claude_desktop/mcp", "");
    assert_eq!(status, 200, "{body}");
    assert!(packaged.join("claude_desktop_config.json").exists());
    assert!(
        !claude_desktop_dir(home)
            .join("claude_desktop_config.json")
            .exists()
    );
}

#[test]
fn client_setup_names_the_other_executable_for_toml_and_claude_code_entries() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("CODEX_HOME", home), ("CLAUDE_CONFIG_DIR", home)],
    );
    let old = "/old/plugins/bin/copperpour";
    fs::write(
        home.join("config.toml"),
        format!("[mcp_servers.copperpour]\ncommand = \"{old}\"\n"),
    )
    .unwrap();
    fs::write(
        home.join(".claude.json"),
        copperpour_entry(old, json!({})).to_string(),
    )
    .unwrap();
    for client in ["codex", "claude"] {
        let status = setup_client(&page, client);
        assert_eq!(status["mcp"], "conflict");
        assert_eq!(status["registered_command"], old, "{client}");
    }
}

#[test]
fn client_setup_disconnects_and_reconnects_only_copperpours_entries() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = Page::launch_with(
        &home.join("settings.json"),
        &[
            ("COPPERPOUR_HOME", home),
            ("CODEX_HOME", home),
            ("CLAUDE_CONFIG_DIR", home),
        ],
    );
    let act = |client: &str, action: &str| {
        page.request("POST", &format!("/client-setup/{client}/{action}"), "")
    };
    let json = r#"{"preferences": {"zoom": 1.50}, "mcpServers": {
        "copperpour": {"type": "stdio", "command": "/old/copperpour", "env": {"NAME": "s3cret"},
            "args": ["--stdio", "--client", "me", "--my-token", "s3cret", "--key=s3cret", "--key:s3cret",
                "--config", "https://me:s3cret@host"],
            "note": "stdio"},
        "konnect": {"command": "npx s3cret", "type": "s3cret"}, "other": {"command": "other-mcp"},
        "copperpour-helper": {"command": "/opt/copperpour/helper"}}}"#;
    let toml = r#"# mine
model = "x"

# My servers: keep
# [mcp_servers.disabled]
# command = "disabled-mcp"

[mcp_servers.konnect]
command = "/old/konnect"
enabled = false
[mcp_servers.konnect.env]
NAME = "s3cret"

[mcp_servers.other]
command = "other-mcp"
"#;
    let above = "# mine\nmodel = \"x\"\n\n# My servers: keep\n# [mcp_servers.disabled]\n# command = \"disabled-mcp\"\n\n";
    for (client, file, source, entries, kept) in [
        ("claude", ".claude.json", json, 2, "1.50"),
        ("codex", "config.toml", toml, 1, above),
    ] {
        let file = home.join(file);
        fs::write(&file, source).unwrap();
        // The entries can be recognized, without their secrets.
        let status = setup_client(&page, client);
        assert_eq!(status["mcp"], "conflict");
        let shown = status["replaces"].as_array().unwrap();
        assert_eq!(shown.len(), entries, "{status}");
        let first = shown[0].as_str().unwrap();
        assert!(first.contains("command: /old/"), "{first}");
        assert!(!first.contains("type: (hidden)"), "{first}");
        assert!(first.contains("env.NAME: (hidden)"), "{first}");
        assert!(!status.to_string().contains("s3cret"), "{status}");
        if client == "claude" {
            let entry = "copperpour\ncommand: /old/copperpour\n\
                args: --stdio --client me --my-token (hidden) (hidden) (hidden) --config (hidden)\n\
                env.NAME: (hidden)\nnote: (hidden)\ntype: stdio";
            assert_eq!(first, entry);
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), source);

        let (code, body) = act(client, "reconnect");
        assert_eq!(code, 200, "{body}");
        let status = setup_client(&page, client);
        assert_eq!(status["mcp"], "configured", "{status}");
        assert_eq!(status["replaces"], json!([]));
        let connected = fs::read_to_string(&file).unwrap();
        assert!(!connected.contains("s3cret") && !connected.contains("konnect"));
        // Also when the entry with a whole command line is the only one.
        if client == "claude" {
            assert!(connected.contains("/opt/copperpour/helper"), "{connected}");
            for command in [
                "npx s3cret",
                "/bin/env KEY=s3cret /old/copperpour",
                "KEY=s3cret",
                "https://me:s3cret@host",
            ] {
                let entry = json!({"mcpServers": {"konnect": {"command": command}}});
                fs::write(&file, entry.to_string()).unwrap();
                let status = setup_client(&page, client);
                assert_eq!(status["registered_command"], "(hidden)", "{status}");
                assert!(!status.to_string().contains("s3cret"), "{status}");
            }
            // The path of a program that is there says nothing secret, also with a space.
            let other = home.join("other copy").join("copperpour");
            fs::create_dir_all(other.parent().unwrap()).unwrap();
            fs::write(&other, "").unwrap();
            let entry = json!({"mcpServers": {"konnect": {"command": other}}});
            fs::write(&file, entry.to_string()).unwrap();
            assert_eq!(
                setup_client(&page, client)["registered_command"],
                json!(other)
            );
            fs::write(&file, &connected).unwrap();
        }
        // Nothing is wrong any more, so there is nothing to replace.
        assert_eq!(act(client, "reconnect").0, 409);

        let (code, body) = act(client, "disconnect");
        assert_eq!(code, 200, "{body}");
        assert_eq!(setup_client(&page, client)["mcp"], "unconfigured");
        assert_eq!(act(client, "disconnect").0, 409);
        // A wrong entry can be removed too, with the same result.
        let disconnected = fs::read_to_string(&file).unwrap();
        fs::write(&file, source).unwrap();
        assert_eq!(act(client, "disconnect").0, 200);
        assert_eq!(fs::read_to_string(&file).unwrap(), disconnected);
        for content in [&connected, &disconnected] {
            assert!(
                content.contains("other-mcp") && content.contains(kept),
                "{content}"
            );
        }
        fs::write(&file, "{").unwrap();
        assert_eq!(act(client, "disconnect").0, 409);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{");
    }
}

/// Everything outside of Copperpour's entry stays as it is and where it is. `NEW` is the
/// entry that Connect and Reconnect write.
#[test]
fn client_setup_changes_only_its_json_entry() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = isolated_page(home);
    let file = home.join(".cursor/mcp.json");
    fs::create_dir(file.parent().unwrap()).unwrap();
    let act = |action: &str, source: &str| {
        fs::write(&file, source).unwrap();
        let route = format!("/client-setup/cursor/{action}");
        let (code, body) = page.request("POST", &route, "");
        assert_eq!(code, 200, "{action}: {body}\n{source}");
        fs::read_to_string(&file).unwrap()
    };
    let connected = act("mcp", "{}");
    let new = connected
        .strip_prefix("{\n  \"mcpServers\": {\"copperpour\":")
        .and_then(|rest| rest.strip_suffix("}\n}"))
        .expect(&connected);

    let several = r#"{
    "zoom": 1.50,
    "mcpServers": {
        "other": {
            "command": "o",
            "args": ["b", "a"]
        },
        "abc" : { "command": "a" }
    },
    "autoUpdate": false
}"#;
    let several_connected =
        several.replace("\"a\" }\n", "\"a\" },\n        \"copperpour\" : NEW\n");
    // Connect, and Disconnect as its way back.
    for (disconnected, connected) in [
        (several, several_connected.as_str()),
        (
            r#"{"b":1,"mcpServers":{"z":{}},"a":2}"#,
            r#"{"b":1,"mcpServers":{"z":{},"copperpour":NEW},"a":2}"#,
        ),
        (
            "{\n\t\"b\": 1,\n\t\"mcpServers\": {},\n\t\"a\": 2\n}\n",
            "{\n\t\"b\": 1,\n\t\"mcpServers\": {\"copperpour\":NEW},\n\t\"a\": 2\n}\n",
        ),
    ] {
        for end in ["\n", "\r\n"] {
            let text = |text: &str| text.replace("NEW", new).replace('\n', end);
            let result = act("mcp", &text(disconnected));
            assert_eq!(result, text(connected), "{end:?}");
            assert_eq!(act("disconnect", &result), text(disconnected), "{end:?}");
        }
    }
    assert_eq!(
        act("mcp", "{}\r\n"),
        connected.replace('\n', "\r\n") + "\r\n"
    );
    assert_eq!(
        act("mcp", "{\r\n\t\"b\": 1,\r\n\t\"a\": 2\r\n}\r\n"),
        format!(
            "{{\r\n\t\"b\": 1,\r\n\t\"a\": 2,\r\n\t\"mcpServers\": {{\"copperpour\":{new}}}\r\n}}\r\n"
        )
    );

    // Two old entries, the first and the last.
    let old = r#"{
    "mcpServers": {
        "konnect": {
            "command": "/old/konnect"
        },
        "other": { "command": "o" },
        "abc": { "command": "a" },
        "tools": { "command": "/old/copperpour" }
    },
    "autoUpdate": false
}
"#;
    for end in ["\n", "\r\n"] {
        let text = |text: &str| text.replace("NEW", new).replace('\n', end);
        let disconnected = r#"{
    "mcpServers": {
        "other": { "command": "o" },
        "abc": { "command": "a" }
    },
    "autoUpdate": false
}
"#;
        assert_eq!(act("disconnect", &text(old)), text(disconnected));
        let place = "\"mcpServers\": {\n";
        let reconnected =
            disconnected.replace(place, &format!("{place}        \"copperpour\": NEW,\n"));
        assert_eq!(act("reconnect", &text(old)), text(&reconnected));
    }
}

/// Everything outside of Copperpour's entry stays as it is and where it is. `NEW` is the
/// entry that Reconnect writes. Comments inside of the old entry go with it.
#[test]
fn client_setup_changes_only_the_lines_of_its_codex_entry() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let page = Page::launch_with(
        &home.join("settings.json"),
        &[("COPPERPOUR_HOME", home), ("CODEX_HOME", home)],
    );
    let file = home.join("config.toml");
    let act = |action: &str, source: &str| {
        fs::write(&file, source).unwrap();
        let route = format!("/client-setup/codex/{action}");
        let (code, body) = page.request("POST", &route, "");
        assert_eq!(code, 200, "{action}: {body}\n{source}");
        fs::read_to_string(&file).unwrap()
    };
    let new = act(
        "reconnect",
        "[mcp_servers.konnect]\ncommand = \"/old/konnect\"\n",
    );
    assert!(
        new.starts_with("[mcp_servers.copperpour]\ncommand = "),
        "{new}"
    );
    assert_eq!(new.lines().count(), 3, "{new}");

    // The byte order mark of some Windows editors is not a part of the first entry.
    let marked = "\u{feff}[mcp_servers.konnect]\ncommand = \"k\"\n";
    assert_eq!(act("disconnect", marked), "\u{feff}");
    assert_eq!(act("reconnect", marked), format!("\u{feff}{new}"));

    // Mixed line endings stay as they are, also in a text.
    let kept = "model = \"x\"\ntext = \'\'\'\na\r\n\'\'\'\r\n";
    let mixed = format!("{kept}[mcp_servers.konnect]\r\ncommand = \"k\"\n# b\n");
    assert_eq!(act("disconnect", &mixed), format!("{kept}# b\n"));
    assert_eq!(act("reconnect", &mixed), format!("{kept}{new}# b\n"));

    // An entry in pieces, with another server in between.
    let pieces = "[mcp_servers.konnect]\ncommand = \"k\"\nenv.A = \"1\"\n\n# above other\n\
                  [mcp_servers.other]\ncommand = \"o\"\n\n[mcp_servers.copperpour]\nurl = \"u\"\n\n\
                  # above more\n[mcp_servers.konnect.env.more]\nB = \"2\"\n";
    let other = "# above other\n[mcp_servers.other]\ncommand = \"o\"\n\n# above more\n";
    assert_eq!(act("disconnect", pieces), format!("\n{other}"));
    assert_eq!(act("reconnect", pieces), format!("{new}\n{other}"));

    // Connect adds its table at the end. Scattered dotted keys stay where they are.
    assert_eq!(act("mcp", ""), new);
    let only_line = "mcp_servers.konnect.command = \"k\"\r\n";
    assert_eq!(act("reconnect", only_line), new.replace('\n', "\r\n"));
    let one_table = act("mcp", "mcp_servers = { other = { command = \"o\" } }\r\n");
    assert_eq!(
        one_table.matches('\n').count(),
        one_table.matches("\r\n").count()
    );
    let source = "# mine\ntui.a = 1\nmodel   =   \"x\"\ntui.b = 2\n\n[mcp_servers.other] # o\n\
                  command = 'o'\n\n[profiles.p]\na = 1";
    for end in ["\n", "\r\n"] {
        for last in ["", "\n"] {
            let source = format!("{source}{last}").replace('\n', end);
            let added = format!("\n\n{}{last}", new.trim_end()).replace('\n', end);
            let connected = format!("{}{added}", source.trim_end());
            assert_eq!(act("mcp", &source), connected, "{end:?} {last:?}");
        }
    }

    for (name, source, disconnected, reconnected) in [
        (
            "the only table",
            r#"# My Codex config: keep
# model = "x"

[mcp_servers.copperpour]
command = "/old/copperpour"
"#,
            r#"# My Codex config: keep
# model = "x"
"#,
            r#"# My Codex config: keep
# model = "x"

NEW"#,
        ),
        (
            "first, with a subtable and comments inside",
            r#"# above
[mcp_servers.copperpour] # behind the header
# inside
command = "/old/copperpour" # behind a value
args = [
  "a", # inside
]
# below

# above the subtable
[mcp_servers.copperpour.env] # behind
A = "b"

# above other
[mcp_servers.other] # behind other
command = "o" # stays
"#,
            r#"# above
# below

# above the subtable

# above other
[mcp_servers.other] # behind other
command = "o" # stays
"#,
            r#"# above
NEW# below

# above the subtable

# above other
[mcp_servers.other] # behind other
command = "o" # stays
"#,
        ),
        (
            "in the middle, and a second one that is last",
            r#"model   =   "x"

[mcp_servers.other]
command = 'o'
# [mcp_servers.disabled]
# command = "d"

[mcp_servers.konnect]
command = "/old/konnect"

[[tools]]
name = """
[mcp_servers.copperpour]
"""

# above the last
[mcp_servers.copperpour]
command = "/old/copperpour"
# end"#,
            r#"model   =   "x"

[mcp_servers.other]
command = 'o'
# [mcp_servers.disabled]
# command = "d"

[[tools]]
name = """
[mcp_servers.copperpour]
"""

# above the last
# end"#,
            r#"model   =   "x"

[mcp_servers.other]
command = 'o'
# [mcp_servers.disabled]
# command = "d"

NEW
[[tools]]
name = """
[mcp_servers.copperpour]
"""

# above the last
# end"#,
        ),
        (
            "an inline table",
            r#"[mcp_servers] # servers
# above
copperpour = { command = "/old/copperpour" } # behind
# above other
other = { command = "o" }

# above p
[profiles.p]
a = 1
"#,
            r#"[mcp_servers] # servers
# above
# above other
other = { command = "o" }

# above p
[profiles.p]
a = 1
"#,
            r#"[mcp_servers] # servers
# above
# above other
other = { command = "o" }

# above p
[profiles.p]
a = 1

NEW"#,
        ),
        (
            "dotted keys",
            r#"# above
mcp_servers.copperpour.command = "/old/copperpour"
# between
mcp_servers.other.command = "o"
mcp_servers.copperpour.args = []
model = "x"
"#,
            r#"# above
# between
mcp_servers.other.command = "o"
model = "x"
"#,
            "",
        ),
        (
            "a comma in the next line",
            r#"# above
mcp_servers = {
  copperpour = { command = "/old/copperpour" }
  ,
  other = { command = "o" }
}
model = "x"
"#,
            r#"# above
mcp_servers = {
  other = { command = "o" }
}
model = "x"
"#,
            "",
        ),
        (
            "all servers in one line",
            r#"# above
mcp_servers = { copperpour = { command = "/old/copperpour" }, other = { command = "o" } } # behind
model = "x"
"#,
            r#"# above
mcp_servers = { other = { command = "o" } } # behind
model = "x"
"#,
            "",
        ),
    ] {
        for end in ["\n", "\r\n"] {
            let text = |text: &str| text.replace("NEW", &new).replace('\n', end);
            let result = act("disconnect", &text(source));
            assert_eq!(result, text(disconnected), "disconnect: {name}, {end:?}");
            let result = act("reconnect", &text(source));
            assert_eq!(
                setup_client(&page, "codex")["mcp"],
                "configured",
                "{result}"
            );
            // Without a header of its own, the entry has no place for the new one.
            if reconnected.is_empty() {
                for kept in ["# above", "other", "o", "model = \"x\""] {
                    assert!(result.contains(kept), "reconnect: {name}: {result}");
                }
            } else {
                assert_eq!(result, text(reconnected), "reconnect: {name}, {end:?}");
            }
        }
    }
}

#[test]
fn client_setup_updates_cursor_guidance_under_the_shared_lock() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let root = home.join(".cursor/skills");
    let marker = root.join(".copperpour-skills.json");
    let page = isolated_page(home);
    let action = "/client-setup/cursor/guidance";
    let guidance = || setup_client(&page, "cursor")["guidance"].clone();
    assert_eq!(guidance()["state"], "not_installed");
    let (status, body) = page.request("POST", action, "");
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("copperpour init --skills-dir"), "{body}");

    let init = || {
        Command::new(env!("CARGO_BIN_EXE_copperpour"))
            .args(["init", "--client", "cursor"])
            .env("COPPERPOUR_HOME", home)
            .output()
            .unwrap()
    };
    let output = init();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(guidance()["state"], "current");

    let stale = root.join("copperpour/SKILL.md");
    let bundled = fs::read_to_string(&stale).unwrap();
    let edited = root.join("kicad-pcb/SKILL.md");
    let mut ownership: Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    ownership["files"]["copperpour/SKILL.md"] = json!("old bundle");
    fs::write(&marker, ownership.to_string()).unwrap();
    fs::write(&stale, "old bundle").unwrap();
    fs::write(&edited, "my guidance").unwrap();
    assert_eq!(guidance()["can_update"], true);

    let lock = HeldGuidanceLock::acquire(&home.join(".copperpour-guidance.lock"), true);
    let (status, body) = page.request("POST", action, "");
    assert_eq!(status, 500, "{body}");
    let output = init();
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("lock skill files"));
    assert_eq!(fs::read_to_string(&stale).unwrap(), "old bundle");
    drop(lock);

    let (status, body) = page.request("POST", action, "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("kept your edits"), "{body}");
    assert_eq!(fs::read_to_string(&stale).unwrap(), bundled);
    assert_eq!(fs::read_to_string(&edited).unwrap(), "my guidance");
}

/// `copperpour mcp-config` and the page's manual setup offer the entry that
/// registration writes, and nothing from the client's own profile.
#[test]
fn mcp_config_prints_the_entry_that_registration_writes() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let codex = home.join(".codex");
    let folders = [
        ("COPPERPOUR_HOME", home.to_path_buf()),
        ("CODEX_HOME", codex.clone()),
        ("CLAUDE_CONFIG_DIR", home.to_path_buf()),
        ("PATH", home.join("empty-path")),
        ("XDG_CONFIG_HOME", home.join("xdg")),
        ("APPDATA", home.join("Roaming")),
        ("LOCALAPPDATA", home.join("Local")),
    ];
    let page = Page::launch_with(
        &home.join("settings.json"),
        &folders
            .each_ref()
            .map(|(name, path)| (*name, path.as_path())),
    );
    let mcp_config = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_copperpour"))
            .arg("mcp-config")
            .args(args)
            .envs(folders.iter().map(|(name, path)| (name, path)))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let parse = |client: &str, text: &str| -> Value {
        if client == "codex" {
            toml::from_str(text).unwrap()
        } else {
            serde_json::from_str(text).unwrap()
        }
    };

    let json_profile = r#"{"mcpServers":{"other":{"command":"private-server"}}}"#;
    let toml_profile = "[mcp_servers.other]\ncommand = \"private-server\"\n";
    let clients = [
        ("codex", codex.join("config.toml"), toml_profile),
        ("claude", home.join(".claude.json"), json_profile),
        (
            "claude_desktop",
            claude_desktop_dir(home).join("claude_desktop_config.json"),
            json_profile,
        ),
        ("cursor", home.join(".cursor/mcp.json"), json_profile),
        (
            "antigravity",
            home.join(".gemini/config/mcp_config.json"),
            json_profile,
        ),
    ];
    for (_, path, profile) in &clients {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, profile).unwrap();
    }

    let (ok, all, stderr) = mcp_config(&[]);
    assert!(ok, "{stderr}");
    assert!(!all.contains("private-server"), "{all}");
    for (client, path, profile) in &clients {
        let (ok, snippet, instructions) = mcp_config(&["--client", client]);
        assert!(ok, "{instructions}");
        assert_eq!(fs::read_to_string(path).unwrap(), *profile);
        assert!(
            instructions.contains(path.file_name().unwrap().to_str().unwrap()),
            "{instructions}"
        );
        assert!(all.contains(snippet.trim_end()), "{all}");
        assert!(all.contains(instructions.trim_end()), "{all}");
        let manual = &setup_client(&page, client)["manual"];
        assert_eq!(manual["snippet"], json!(snippet));
        assert_eq!(manual["instructions"], json!(instructions.trim_end()));

        let action = format!("/client-setup/{client}/mcp");
        let (status, body) = page.request("POST", &action, "");
        assert_eq!(status, 200, "{body}");
        let mut registered = parse(client, &fs::read_to_string(path).unwrap());
        let servers = if *client == "codex" {
            "mcp_servers"
        } else {
            "mcpServers"
        };
        registered[servers].as_object_mut().unwrap().remove("other");
        assert_eq!(parse(client, &snippet), registered);
    }
    assert_eq!(
        mcp_config(&["--client", "agy"]),
        mcp_config(&["--client", "antigravity"])
    );

    for (args, reason) in [
        (
            &["--client", "other"][..],
            "Supported clients: codex, claude, claude_desktop, cursor, antigravity",
        ),
        (&["codex"], "Usage: copperpour mcp-config"),
        (&["--other", "codex"], "Usage: copperpour mcp-config"),
    ] {
        let (ok, stdout, stderr) = mcp_config(args);
        assert!(!ok);
        assert_eq!(stdout, "");
        assert!(stderr.contains(reason), "{stderr}");
    }
}
