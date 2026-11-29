use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Page {
    child: Child,
    endpoint: SocketAddr,
    token: String,
}

impl Page {
    fn launch(path: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_copperpour"))
            .args(["settings", "--no-browser", "--config"])
            .arg(path)
            .env("COPPERPOUR_STATE_DIR", path.parent().unwrap().join("state"))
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

    fn request_raw(
        &self,
        method: &str,
        path: &str,
        body: &str,
        host: &str,
        token: &str,
    ) -> (u16, String, Vec<u8>) {
        let mut socket =
            TcpStream::connect_timeout(&self.endpoint, Duration::from_secs(5)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write!(
            socket,
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Settings-Token: {token}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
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
        let mut socket =
            TcpStream::connect_timeout(&self.endpoint, Duration::from_secs(5)).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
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
    assert!(icon_headers
        .to_ascii_lowercase()
        .contains("content-type: image/png"));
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
