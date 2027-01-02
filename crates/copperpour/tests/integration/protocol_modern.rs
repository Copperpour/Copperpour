//! MCP `2026-07-28` served by the real binary beside `2025-06-18`.
//!
//! The server runs with `transport = "both"`, so its stdio client and its HTTP
//! clients share one handler: what one of them could leak to another shows up
//! here.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const MODERN: &str = "2026-07-28";
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_INFO_KEY: &str = "io.modelcontextprotocol/clientInfo";
const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Via {
    Stdio,
    Http,
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: Receiver<String>,
    addr: String,
    dir: tempfile::TempDir,
}

fn command(dir: &std::path::Path, config: &Value) -> Command {
    let path = dir.join("server.json");
    std::fs::write(&path, config.to_string()).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_copperpour"));
    command
        .arg("--config")
        .arg(path)
        .current_dir(dir)
        .env("HOME", dir)
        .env("COPPERPOUR_HOME", dir)
        .env("APPDATA", dir)
        .env("COPPERPOUR_STATE_DIR", dir.join("state"))
        .env("KICAD_CONFIG_HOME", dir.join("kicad"))
        // The tests wait for a log line that a stricter filter would hide.
        .env("RUST_LOG", "info")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    command
}

impl Server {
    /// Start with `config` on a free port. The port can be taken between the
    /// probe and the server's own bind, so try again on another one.
    fn spawn(config: Value) -> Self {
        for _ in 0..5 {
            if let Some(server) = Self::try_spawn(config.clone()) {
                return server;
            }
        }
        panic!("the server never became ready");
    }

    fn try_spawn(mut config: Value) -> Option<Self> {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
        let addr = port.unwrap().to_string();
        config["transport"] = json!("both");
        config["http_address"] = json!(addr);
        let dir = tempfile::tempdir().unwrap();
        let stderr = std::fs::File::create(dir.path().join("stderr")).unwrap();
        let mut child = command(dir.path(), &config).stderr(stderr).spawn().unwrap();
        let (lines, stdout) = channel();
        let reader = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in reader.lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    break;
                }
            }
        });
        let mut server = Server {
            stdin: child.stdin.take().unwrap(),
            stdout,
            child,
            addr,
            dir,
        };
        // Only this server's own log proves the port is its own: a parallel
        // test can hold it, and would answer a health check.
        let ready = format!("listening on http://{}/mcp", server.addr);
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && server.child.try_wait().unwrap().is_none() {
            if server.stderr().contains(&ready) {
                return Some(server);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }

    fn stderr(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("stderr")).unwrap()
    }

    /// Send one line and return the next line, whatever it is.
    fn stdio(&mut self, message: &Value) -> Value {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
        self.stdio_line()
    }

    fn stdio_line(&mut self) -> Value {
        let line = self.stdout.recv_timeout(ANSWER_TIMEOUT).unwrap();
        serde_json::from_str(&line).expect("one JSON message per line")
    }

    fn http_raw(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, String, String) {
        let mut stream = TcpStream::connect(&self.addr).unwrap();
        stream.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\n",
            self.addr,
            body.len()
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        write!(stream, "{request}\r\n{body}").unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head.to_lowercase(), body.to_string())
    }

    fn post(&self, headers: &[(&str, &str)], message: &Value) -> (u16, Value) {
        let (status, _, body) = self.http_raw("POST", "/mcp", headers, &message.to_string());
        (status, serde_json::from_str(&body).unwrap_or(Value::Null))
    }

    /// A well-formed modern request. On stdio its response must be the very
    /// next line, so a stray notification fails the test.
    fn modern(&mut self, via: Via, method: &str, params: Value) -> Value {
        let message = modern(method, params);
        let response = match via {
            Via::Stdio => self.stdio(&message),
            Via::Http => {
                let headers = modern_headers(&message);
                let headers = as_refs(&headers);
                self.post(&headers, &message).1
            }
        };
        assert_eq!(response["id"], message["id"], "{via:?} {response}");
        response
    }

    fn modern_call(&mut self, via: Via, tool: &str, arguments: Value) -> Value {
        self.modern(
            via,
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )
    }

    fn modern_tools(&mut self, via: Via) -> Vec<Value> {
        let response = self.modern(via, "tools/list", json!({}));
        response["result"]["tools"].as_array().unwrap().clone()
    }

    /// A `2025-06-18` request on stdio, skipping notifications.
    fn legacy(&mut self, method: &str, params: Value) -> Value {
        let mut line =
            self.stdio(&json!({"jsonrpc":"2.0","id":"legacy","method":method,"params":params}));
        while line["id"] != "legacy" {
            line = self.stdio_line();
        }
        assert!(line.get("error").is_none(), "{line}");
        line["result"].clone()
    }

    /// Call a tool as a legacy client and consume the notification it causes.
    fn legacy_call_changing_the_list(&mut self, tool: &str, arguments: Value) {
        let result = self.legacy("tools/call", json!({"name": tool, "arguments": arguments}));
        assert_ne!(result["isError"], true, "{result}");
        let notification = self.stdio_line();
        assert_eq!(notification["method"], "notifications/tools/list_changed");
    }

    fn legacy_names(&mut self) -> Vec<String> {
        let mut names = names(
            self.legacy("tools/list", json!({}))["tools"]
                .as_array()
                .unwrap(),
        );
        names.sort();
        names
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("server {}: {}", self.addr, self.stderr());
        }
    }
}

fn meta() -> Value {
    json!({ VERSION_KEY: MODERN, CAPABILITIES_KEY: {} })
}

fn modern(method: &str, mut params: Value) -> Value {
    if params.get("_meta").is_none() {
        params["_meta"] = meta();
    }
    json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
}

fn modern_headers(message: &Value) -> Vec<(&'static str, String)> {
    let params = &message["params"];
    let mut headers = vec![
        ("Accept", "application/json, text/event-stream".to_string()),
        (
            "MCP-Protocol-Version",
            params["_meta"][VERSION_KEY]
                .as_str()
                .unwrap_or(MODERN)
                .to_string(),
        ),
        (
            "Mcp-Method",
            message["method"].as_str().unwrap().to_string(),
        ),
    ];
    if let Some(target) = params["name"].as_str().or(params["uri"].as_str()) {
        headers.push(("Mcp-Name", target.to_string()));
    }
    headers
}

fn as_refs<'a>(headers: &'a [(&'static str, String)]) -> Vec<(&'static str, &'a str)> {
    headers.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

fn names(tools: &[Value]) -> Vec<String> {
    tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap().to_string())
        .collect()
}

fn body(response: &Value) -> Value {
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// The `error.kind` of a tool result, `""` when the call succeeded.
fn kind(response: &Value) -> String {
    let body = body(response);
    body["error"]["kind"].as_str().unwrap_or("").to_string()
}

#[test]
fn modern_requests_need_no_handshake_and_get_complete_results() {
    let mut server = Server::spawn(json!({}));
    for via in [Via::Stdio, Via::Http] {
        // No server/discover first: the inline request stands alone. Its id may
        // be a string.
        let mut message = modern("tools/list", json!({}));
        message["id"] = json!("a");
        let response = match via {
            Via::Stdio => server.stdio(&message),
            Via::Http => server.post(&as_refs(&modern_headers(&message)), &message).1,
        };
        assert_eq!(response["id"], "a");
        assert!(response["result"]["tools"].is_array(), "{response}");
        let list = server.modern(via, "tools/list", json!({}));
        let discover = server.modern(via, "server/discover", json!({}));
        let guide = "copperpour://guidance/copperpour/SKILL.md";
        let read = server.modern(via, "resources/read", json!({ "uri": guide }));
        let resources = server.modern(via, "resources/list", json!({}));
        let templates = server.modern(via, "resources/templates/list", json!({}));
        let call = server.modern_call(via, "server_stats", json!({}));

        for response in [&list, &discover, &read, &resources, &templates, &call] {
            let result = &response["result"];
            assert_eq!(result["resultType"], "complete", "{via:?} {response}");
            assert_eq!(
                result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
                "copperpour"
            );
        }
        for response in [&list, &discover, &read, &resources, &templates] {
            assert!(response["result"]["ttlMs"].is_u64(), "{via:?} {response}");
            assert_eq!(response["result"]["cacheScope"], "private");
        }
        assert_eq!(call["result"]["isError"], false);
        assert_eq!(read["result"]["contents"][0]["uri"], guide);
        assert!(resources["result"]["resources"].as_array().unwrap().len() > 1);

        let result = &discover["result"];
        assert_eq!(result["supportedVersions"], json!([MODERN, "2025-06-18"]));
        assert_eq!(
            result["capabilities"],
            json!({
                "tools": { "listChanged": false },
                "resources": {},
                "extensions": { "io.modelcontextprotocol/skills": {} }
            })
        );
        let instructions = result["instructions"].as_str().unwrap();
        assert!(
            instructions.contains("Discover tools with find_tools"),
            "{instructions}"
        );

        let missing = server.modern(via, "resources/read", json!({ "uri": "copperpour://x" }));
        assert_eq!(missing["error"]["code"], -32602, "{missing}");
        for list in ["tools/list", "resources/list", "resources/templates/list"] {
            let page = server.modern(via, list, json!({ "cursor": "2" }));
            assert_eq!(page["error"]["code"], -32602, "{list} {page}");
        }
    }

    // A progress token gets the call its own SSE stream, ending in the response.
    let message = modern(
        "tools/call",
        json!({ "name": "server_stats", "_meta": {
            VERSION_KEY: MODERN, CAPABILITIES_KEY: {}, "progressToken": "p"
        }}),
    );
    let headers = modern_headers(&message);
    let headers = as_refs(&headers);
    let (status, head, stream) = server.http_raw("POST", "/mcp", &headers, &message.to_string());
    assert_eq!(status, 200);
    assert!(head.contains("text/event-stream"), "{head}");
    assert!(stream.contains(r#""resultType":"complete""#), "{stream}");
}

/// The skills extension (SEP-2640): clients refuse a skill whose frontmatter,
/// digest or size differs from the file they read.
#[test]
fn skills_describe_exactly_the_files_that_resources_read_serves() {
    use sha2::{Digest, Sha256};
    let mut server = Server::spawn(json!({}));
    for via in [Via::Stdio, Via::Http] {
        let listed = server.modern(via, "skills/list", json!({}));
        assert_eq!(listed["result"]["resultType"], "complete", "{listed}");
        assert!(listed["result"]["ttlMs"].is_u64(), "{listed}");
        assert_eq!(listed["result"]["cacheScope"], "private");
        let skills = listed["result"]["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 6);

        let mut described = Vec::new();
        for skill in skills {
            let uri = skill["uri"].as_str().unwrap();
            let got = server.modern(via, "skills/get", json!({ "uri": uri }));
            assert_eq!(&got["result"]["skill"], skill, "{got}");
            assert!(got["result"]["ttlMs"].is_u64(), "{got}");
            assert_eq!(got["result"]["cacheScope"], "private");
            let name = skill["frontmatter"]["name"].as_str().unwrap();
            assert_eq!(uri, format!("copperpour://guidance/{name}/SKILL.md"));
            assert_eq!(skill["resources"][0]["uri"], uri);
            for file in skill["resources"].as_array().unwrap() {
                let file_uri = file["uri"].as_str().unwrap();
                let read = server.modern(via, "resources/read", json!({ "uri": file_uri }));
                let text = read["result"]["contents"][0]["text"].as_str().unwrap();
                let digest: String = Sha256::digest(text)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                assert_eq!(file["digest"], format!("sha256:{digest}"), "{file_uri}");
                assert_eq!(file["size"], text.len(), "{file_uri}");
                if file_uri == uri {
                    let yaml = text.split("---").nth(1).unwrap();
                    let frontmatter: Value = serde_yaml_ng::from_str(yaml).unwrap();
                    assert_eq!(skill["frontmatter"], frontmatter);
                }
                described.push(file_uri.to_string());
            }
        }
        let resources = server.modern(via, "resources/list", json!({}));
        let served = resources["result"]["resources"].as_array().unwrap();
        let served: Vec<_> = served.iter().map(|r| r["uri"].as_str().unwrap()).collect();
        assert_eq!(described, served, "each file belongs to one skill");

        let reference = "copperpour://guidance/kicad-pcb/references/trace-width-table.md";
        let unknown = "copperpour://guidance/none/SKILL.md";
        for params in [
            json!({ "uri": reference }),
            json!({ "uri": unknown }),
            json!({}),
        ] {
            let refused = server.modern(via, "skills/get", params);
            assert_eq!(refused["error"]["code"], -32602, "{refused}");
        }
        let page = server.modern(via, "skills/list", json!({ "cursor": "2" }));
        assert_eq!(page["error"]["code"], -32602, "{page}");
    }
    // 2025-06-18 has no extensions.
    for method in ["skills/list", "skills/get"] {
        let legacy = server.stdio(&json!({"jsonrpc": "2.0", "id": 1, "method": method}));
        assert_eq!(legacy["error"]["code"], -32601, "{legacy}");
    }
}

/// Each refusal comes before the tool runs: `create_project` leaves nothing.
#[test]
fn malformed_modern_requests_are_refused_before_dispatch() {
    let mut server = Server::spawn(json!({}));
    let project = server.dir.path().join("made");
    let arguments = json!({ "path": project, "name": "made" });
    let create = |meta: Value| {
        modern(
            "tools/call",
            json!({ "name": "create_project", "arguments": arguments, "_meta": meta }),
        )
    };
    let client_info = |info: Value| {
        create(json!({ VERSION_KEY: MODERN, CAPABILITIES_KEY: {}, CLIENT_INFO_KEY: info }))
    };
    let headers_of = |message: &Value| modern_headers(message);

    let mut null_id = create(meta());
    null_id["id"] = Value::Null;
    let mut array_id = create(meta());
    array_id["id"] = json!([7]);
    let mut string_id = create(json!({ VERSION_KEY: MODERN }));
    string_id["id"] = json!("a");
    let mut array_arguments = create(meta());
    array_arguments["params"]["arguments"] = json!([]);
    let mut null_arguments = create(meta());
    null_arguments["params"]["arguments"] = Value::Null;
    let unknown_version = json!({ VERSION_KEY: "1900-01-01", CAPABILITIES_KEY: {} });
    for (message, code, status) in [
        (create(json!({ VERSION_KEY: MODERN })), -32602, 400),
        (create(json!({ CAPABILITIES_KEY: {} })), -32602, 400),
        (
            create(json!({ VERSION_KEY: 1, CAPABILITIES_KEY: {} })),
            -32602,
            400,
        ),
        (
            create(json!({ VERSION_KEY: MODERN, CAPABILITIES_KEY: {}, CLIENT_INFO_KEY: "x" })),
            -32602,
            400,
        ),
        (client_info(json!({ "name": "x" })), -32602, 400),
        (client_info(json!({ "version": "1" })), -32602, 400),
        (create(unknown_version), -32022, 400),
        (null_id, -32600, 400),
        (array_id, -32600, 400),
        (string_id, -32602, 400),
        (array_arguments, -32602, 200),
        (null_arguments, -32602, 200),
    ] {
        let response = server.stdio(&message);
        assert_eq!(response["error"]["code"], code, "{response}");
        let id = Some(&message["id"]).filter(|id| !id.is_array());
        assert_eq!(&response["id"], id.unwrap_or(&Value::Null));
        let headers = headers_of(&message);
        let headers = as_refs(&headers);
        let (http_status, over_http) = server.post(&headers, &message);
        assert_eq!(http_status, status, "{over_http}");
        assert_eq!(over_http["error"]["code"], code, "{over_http}");
        assert_eq!(over_http["id"], response["id"]);
        // Both transports refuse an array id, each in its own words.
        if !message["id"].is_array() {
            assert_eq!(over_http, response);
        }
        if code == -32022 {
            assert_eq!(
                response["error"]["data"],
                json!({ "supported": [MODERN, "2025-06-18"], "requested": "1900-01-01" })
            );
        }
    }

    // Only Mcp-Name may be encoded.
    for (name, encoded) in [
        ("MCP-Protocol-Version", "=?base64?MjAyNi0wNy0yOA==?="),
        ("Mcp-Method", "=?base64?dG9vbHMvY2FsbA==?="),
    ] {
        let message = create(meta());
        let mut headers = modern_headers(&message);
        headers.retain(|(header, _)| *header != name);
        headers.push((name, encoded.to_string()));
        let (status, response) = server.post(&as_refs(&headers), &message);
        assert_eq!((status, &response["error"]["code"]), (400, &json!(-32020)));
    }

    // Headers that are missing, repeated or disagree with the body.
    let message = create(meta());
    let good = headers_of(&message);
    let good = as_refs(&good);
    for name in ["MCP-Protocol-Version", "Mcp-Method", "Mcp-Name"] {
        let without: Vec<_> = good.iter().copied().filter(|(k, _)| *k != name).collect();
        let wrong: Vec<_> = without.iter().copied().chain([(name, "other")]).collect();
        let twice: Vec<_> = good.iter().copied().chain([(name, "other")]).collect();
        let bad_base64: Vec<_> = without
            .iter()
            .copied()
            .chain([(name, "=?base64?%%?=")])
            .collect();
        for headers in [without, wrong, twice, bad_base64] {
            let (status, response) = server.post(&headers, &message);
            assert_eq!(status, 400, "{headers:?} {response}");
            assert_eq!(response["error"]["code"], -32020, "{headers:?} {response}");
            assert_eq!(response["id"], message["id"]);
        }
    }
    // The header claims the modern version, the body carries no `_meta`.
    let mut bare = message.clone();
    bare["params"].as_object_mut().unwrap().remove("_meta");
    let (status, response) = server.post(&good, &bare);
    assert_eq!((status, &response["error"]["code"]), (400, &json!(-32602)));

    assert!(!project.exists(), "a refused request ran create_project");

    // Control: the same call, well formed, with the name in its base64 form.
    let encoded: Vec<_> = good
        .iter()
        .map(|&(k, v)| match k {
            "Mcp-Name" => (k, "=?base64?Y3JlYXRlX3Byb2plY3Q=?="),
            _ => (k, v),
        })
        .collect();
    let (status, response) = server.post(&encoded, &message);
    assert_eq!(status, 200, "{response}");
    assert_eq!(response["result"]["isError"], false, "{response}");
    assert!(project.exists());
}

#[test]
fn legacy_requests_keep_their_protocol_beside_modern_ones() {
    let mut server = Server::spawn(json!({}));
    server.modern(Via::Stdio, "server/discover", json!({}));

    let initialize = json!({"protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "test", "version": "0"}});
    let result = server.legacy("initialize", initialize.clone());
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(result["capabilities"]["tools"]["listChanged"], true);
    assert!(result["capabilities"].get("extensions").is_none());
    assert!(result.get("resultType").is_none(), "{result}");
    assert_eq!(server.legacy("ping", json!({})), json!({}));
    let list = server.legacy("tools/list", json!({}));
    assert!(list.get("ttlMs").is_none() && list.get("_meta").is_none());
    assert!(names(list["tools"].as_array().unwrap()).contains(&"load_toolset".to_string()));
    // Naming the old version in `_meta` is not a modern request.
    let list = server.legacy(
        "tools/list",
        json!({ "_meta": { VERSION_KEY: "2025-06-18" } }),
    );
    assert!(list["tools"].is_array(), "{list}");
    assert!(list.get("ttlMs").is_none(), "{list}");
    // server/discover exists only in the new version, so a bare one is
    // malformed, not unknown.
    let bare = server.stdio(&json!({"jsonrpc": "2.0", "id": 1, "method": "server/discover"}));
    assert_eq!(bare["error"]["code"], -32602, "{bare}");

    // A legacy HTTP client sends its negotiated version and none of the new
    // headers; its errors stay HTTP 200.
    let legacy = [("MCP-Protocol-Version", "2025-06-18")];
    let request = |method: &str, params: &Value| json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let (status, response) = server.post(&[], &request("initialize", &initialize));
    assert_eq!(status, 200);
    assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
    let (status, response) = server.post(&legacy, &request("no/such", &json!({})));
    assert_eq!((status, &response["error"]["code"]), (200, &json!(-32601)));

    // Methods 2026-07-28 does not have, or this server does not offer there.
    for method in [
        "initialize",
        "ping",
        "prompts/list",
        "subscriptions/listen",
        "no/such",
    ] {
        let message = modern(method, json!({}));
        let response = server.stdio(&message);
        assert_eq!(response["error"]["code"], -32601, "{method} {response}");
        let headers = modern_headers(&message);
        let headers = as_refs(&headers);
        assert_eq!(server.post(&headers, &message), (404, response));
    }
    let modern_get = [("MCP-Protocol-Version", MODERN)];
    assert_eq!(server.http_raw("GET", "/mcp", &modern_get, "").0, 405);
}

/// A result that is one JSON object, a refusal too, is also served as
/// `structuredContent`. Beside an image it is not: some clients would then
/// show their model the JSON alone.
#[test]
fn both_protocols_serve_a_lone_json_object_as_structured_content() {
    let mut server = Server::spawn(json!({}));
    let board = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-core/tests/fixtures/placement_overview_kicad10/placement_overview.kicad_pcb"
    );
    for (arguments, error_kind, blocks) in [
        (json!({ "board": board }), "", 1),
        (json!({ "board": board, "top": 0 }), "invalid_argument", 1),
        (json!({ "board": board, "image": true }), "", 2),
    ] {
        let call = json!({ "name": "get_placement_overview", "arguments": arguments });
        let legacy = json!({ "name": "call_tool", "arguments": call });
        let legacy = json!({ "result": server.legacy("tools/call", legacy) });
        for response in [legacy, server.modern_call(Via::Http, "call_tool", call)] {
            let result = &response["result"];
            assert_eq!(kind(&response), error_kind, "{response}");
            assert_eq!(result["isError"], !error_kind.is_empty(), "{response}");
            assert_eq!(result["content"].as_array().unwrap().len(), blocks);
            let expected = (blocks == 1).then(|| body(&response));
            assert_eq!(result.get("structuredContent"), expected.as_ref());
        }
    }
}

/// Whatever legacy clients load, unload or expand, every modern client gets
/// the same tools in the same order, and can call exactly those.
#[test]
fn the_modern_catalogue_ignores_legacy_toolsets() {
    let mut server = Server::spawn(json!({ "auto_load_toolsets": true, "startup_tools": [] }));
    let before = server.modern_tools(Via::Http);
    let before_names = names(&before);
    assert_eq!(server.modern_tools(Via::Stdio), before);
    assert!(before_names.contains(&"open_project".to_string()));
    for gone in ["load_toolset", "unload_toolset", "get_active_toolsets"] {
        assert!(!before_names.contains(&gone.to_string()));
    }

    // Modern calls change nothing for legacy clients: auto-loading is off for
    // them, and the client name does not expand anything.
    let legacy_before = server.legacy_names();
    let claude = json!({ VERSION_KEY: MODERN, CAPABILITIES_KEY: {},
        CLIENT_INFO_KEY: { "name": "claude-ai", "version": "1" } });
    let as_claude = server.modern(Via::Stdio, "tools/list", json!({ "_meta": claude }));
    assert_eq!(as_claude["result"]["tools"], json!(before));
    for via in [Via::Stdio, Via::Http] {
        let legacy_only = "toolsets of a 2025-06-18 session";
        for (tool, arguments, hint) in [
            ("load_toolset", json!({ "name": "templates" }), legacy_only),
            ("unload_toolset", json!({ "name": "project" }), legacy_only),
            ("get_active_toolsets", json!({}), legacy_only),
            (
                "get_template",
                json!({ "template_id": "usb_c_5v_sink" }),
                "Run it with call_tool",
            ),
            ("add_wire", json!({}), "add it to startup_tools"),
            ("no_such_tool", json!({}), "Unknown tool"),
        ] {
            let response = server.modern_call(via, tool, arguments);
            assert_eq!(response["error"]["code"], -32602, "{via:?} {response}");
            let message = response["error"]["message"].as_str().unwrap();
            assert!(message.contains(hint), "{message}");
        }
    }
    assert_eq!(server.legacy_names(), legacy_before);

    // A legacy HTTP client loads a toolset: the modern stdio client gets its
    // response and then nothing until its next one, also when it cancels. Its
    // first request ends the legacy use of this pipe.
    assert_eq!(server.modern_tools(Via::Stdio), before);
    let load = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "load_toolset", "arguments": {"name": "sch_bus"}}});
    let (_, loaded) = server.post(&[], &load);
    assert_eq!(loaded["result"]["isError"], false, "{loaded}");
    let cancel = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
        "params": {"requestId": 7}});
    writeln!(server.stdin, "{cancel}").unwrap();
    for _ in 0..2 {
        assert_eq!(server.modern_tools(Via::Stdio), before);
    }
    // The notification waited for the next legacy request.
    server.legacy_names();
    let notification = server.stdio_line();
    assert_eq!(notification["method"], "notifications/tools/list_changed");

    // Legacy: load, auto-load, unload, then expand by client name. Each one
    // really changes the legacy list.
    server.legacy_call_changing_the_list("load_toolset", json!({ "name": "sch_wiring" }));
    server.legacy_call_changing_the_list("list_template_categories", json!({}));
    server.legacy_call_changing_the_list("unload_toolset", json!({ "name": "project" }));
    let changed = server.legacy_names();
    for (tool, listed) in [
        ("add_wire", true),
        ("get_template", true),
        ("create_project", false),
    ] {
        assert_eq!(changed.contains(&tool.to_string()), listed, "{tool}");
    }
    for expand in [false, true] {
        if expand {
            server.legacy(
                "initialize",
                json!({"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "claude-ai", "version": "1"}}),
            );
            assert!(server.legacy_names().len() > changed.len() + 100);
        }
        for via in [Via::Stdio, Via::Http] {
            assert_eq!(server.modern_tools(via), before, "{via:?}");
            let loaded_elsewhere = server.modern_call(via, "add_wire", json!({}));
            assert_eq!(loaded_elsewhere["error"]["code"], -32602);
            let starter = server.modern_call(via, "create_project", json!({}));
            assert_eq!(kind(&starter), "invalid_argument", "{starter}");
        }
    }
}

/// Many list changes over HTTP while stdio sends nothing, or only modern
/// requests: the next legacy request on stdio gets one notification, and later
/// ones still arrive.
#[test]
fn http_list_changes_do_not_end_stdio_notifications() {
    for modern_between in [false, true] {
        let mut server = Server::spawn(json!({}));
        for i in 0..20 {
            let tool = ["load_toolset", "unload_toolset"][i % 2];
            let change = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": tool, "arguments": {"name": "sch_bus"}}});
            let (_, changed) = server.post(&[], &change);
            assert_eq!(changed["result"]["isError"], false, "{changed}");
            if modern_between {
                server.modern_tools(Via::Stdio);
            }
        }
        server.legacy("ping", json!({}));
        let notification = server.stdio_line();
        assert_eq!(notification["method"], "notifications/tools/list_changed");
        // Its response must be the next line, so there was only one.
        server.modern_tools(Via::Stdio);
        server.legacy_call_changing_the_list("load_toolset", json!({ "name": "sch_wiring" }));
    }
}

/// The toolsets a modern client has whole in its list, and those it has in
/// part.
fn listed_toolsets(server: &mut Server) -> (Vec<String>, Vec<String>) {
    let boxes = body(&server.modern_call(Via::Stdio, "list_toolboxes", json!({})));
    let (mut whole, mut part) = (Vec::new(), Vec::new());
    for toolset in boxes["toolsets"].as_array().unwrap() {
        let name = toolset["name"].as_str().unwrap().to_string();
        if toolset["listed_count"] == toolset["tool_count"] {
            whole.push(name);
        } else if toolset["listed_count"] != 0 {
            part.push(name);
        }
    }
    (whole, part)
}

#[test]
fn every_tool_is_listed_and_callable_by_default() {
    let mut server = Server::spawn(json!({}));
    let (whole, part) = listed_toolsets(&mut server);
    assert!(whole.len() > 20 && part.is_empty(), "{whole:?} {part:?}");
    let tools = names(&server.modern_tools(Via::Http));
    assert_eq!(names(&server.modern_tools(Via::Stdio)), tools);
    assert!(tools.contains(&"add_wire".to_string()));
    for via in [Via::Stdio, Via::Http] {
        // The tool itself answers: its required arguments are missing.
        let direct = server.modern_call(via, "add_wire", json!({}));
        assert_eq!(kind(&direct), "invalid_argument", "{direct}");
        // call_tool stays read-only and says to call the tool directly.
        let wrapped = json!({ "name": "add_wire", "arguments": {} });
        let wrapped = server.modern_call(via, "call_tool", wrapped);
        assert_eq!(kind(&wrapped), "tool_not_permitted", "{wrapped}");
        assert!(wrapped.to_string().contains("call it directly"));
        // So does it for a meta-tool it may not run.
        #[cfg(feature = "issue-reporting")]
        {
            let wrapped = json!({ "name": "report_issue", "arguments": {} });
            let wrapped = server.modern_call(via, "call_tool", wrapped);
            assert!(
                wrapped.to_string().contains("call it directly"),
                "{wrapped}"
            );
        }
    }
    // A legacy client still starts with the starter kit.
    let legacy = server.legacy_names();
    assert!(legacy.contains(&"create_project".to_string()));
    assert!(!legacy.contains(&"add_wire".to_string()));
}

#[test]
fn operators_choose_the_startup_tools() {
    // Named out of order: a tool, a whole toolset.
    let mut server = Server::spawn(json!({ "startup_tools": ["route_trace", "templates"] }));
    let tools = names(&server.modern_tools(Via::Http));
    let position = |name: &str| tools.iter().position(|tool| tool == name);
    assert!(position("open_project").is_some());
    assert!(position("route_trace") < position("get_template"));
    assert!(position("route_trace").is_some());
    assert!(position("add_wire").is_none() && position("query_traces").is_none());
    let direct = server.modern_call(
        Via::Http,
        "get_template",
        json!({"template_id": "usb_c_5v_sink"}),
    );
    assert_eq!(direct["result"]["isError"], false, "{direct}");
    // The setting is for modern clients only.
    assert!(!server.legacy_names().contains(&"route_trace".to_string()));

    let whole = ["project", "config", "templates"].map(String::from);
    let (mut listed, part) = listed_toolsets(&mut server);
    listed.sort_by_key(|name| whole.iter().position(|wanted| wanted == name));
    assert_eq!((listed, part.len()), (whole.to_vec(), 1));

    // An empty list is the starter kit alone. eager_toolsets fills the legacy
    // list and leaves the modern one as chosen.
    let mut short = Server::spawn(json!({ "startup_tools": [], "eager_toolsets": true }));
    let (mut listed, part) = listed_toolsets(&mut short);
    listed.sort();
    assert_eq!(
        (listed, part.len()),
        (whole[..2].iter().rev().cloned().collect(), 0)
    );
    assert!(short.legacy_names().contains(&"add_wire".to_string()));

    let dir = tempfile::tempdir().unwrap();
    let output = command(dir.path(), &json!({ "startup_tools": ["add_wires"] }))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("startup_tools: 'add_wires' is not a tool or toolset"),
        "{stderr}"
    );
}

/// For every tool of the build, what `find_tools` says is what a call gets.
/// The calls carry an unknown argument, so a tool that may run refuses it
/// before its handler starts.
#[test]
fn search_and_dispatch_agree_on_every_tool() {
    let every_tool = {
        let tools = Server::spawn(json!({})).modern_tools(Via::Stdio);
        let meta = tools
            .iter()
            .position(|tool| tool["name"] == "create_project");
        names(&tools[meta.unwrap()..])
    };
    assert!(every_tool.len() > 300);
    let bad = json!({ "no_such_argument": true });

    for writes in [false, true] {
        let mut server = Server::spawn(json!({
            "call_tool_allow_writes": writes, "startup_tools": ["add_wire"]
        }));
        let before = server.modern_tools(Via::Stdio);
        for tool in &every_tool {
            let query = json!({ "query": tool, "limit": 1 });
            let found = body(&server.modern_call(Via::Stdio, "find_tools", query));
            let found = &found["matches"][0];
            assert_eq!(found["tool"], json!(tool));
            let (listed, gateway) = (found["listed"] == true, found["call_tool"] == true);

            let direct = server.modern_call(Via::Stdio, tool, bad.clone());
            if listed {
                assert_eq!(kind(&direct), "invalid_argument", "{tool} {direct}");
            } else {
                assert_eq!(direct["error"]["code"], -32602, "{tool} {direct}");
            }
            let wrapped = json!({ "name": tool, "arguments": bad });
            let wrapped = server.modern_call(Via::Stdio, "call_tool", wrapped);
            let expected = if gateway {
                "invalid_argument"
            } else {
                "tool_not_permitted"
            };
            assert_eq!(kind(&wrapped), expected, "{tool} {wrapped}");
            if !gateway {
                assert_eq!(body(&wrapped)["error"]["reason"], "writes_not_enabled");
                let hint = if listed {
                    "call it directly"
                } else {
                    "add it to startup_tools"
                };
                assert!(wrapped.to_string().contains(hint), "{wrapped}");
            }
            assert_eq!(
                gateway || writes,
                gateway,
                "{tool}: writes allow every tool"
            );
            // The schema comes with a match that has no other source for it.
            let schema = found["input_schema"].is_object();
            assert_eq!(schema, gateway && !listed, "{found}");
        }

        let query = json!({ "query": "get_template", "limit": 1, "include_schema": false });
        let found = body(&server.modern_call(Via::Http, "find_tools", query));
        assert!(found["matches"][0].get("input_schema").is_none(), "{found}");

        for (tool, listed, gateway) in [
            ("add_wire", true, writes),
            ("get_template", false, true),
            ("route_trace", false, writes),
        ] {
            let query = json!({ "query": tool, "limit": 1, "include_schema": true });
            let found = body(&server.modern_call(Via::Http, "find_tools", query));
            let found = &found["matches"][0];
            assert_eq!(found["listed"], listed, "{found}");
            assert_eq!(found["call_tool"], gateway, "{found}");
            assert!(found["input_schema"].is_object(), "{found}");
        }

        for tool in ["load_toolset", "unload_toolset", "get_active_toolsets"] {
            let wrapped = json!({ "name": tool, "arguments": { "name": "templates" } });
            let wrapped = server.modern_call(Via::Stdio, "call_tool", wrapped);
            let error = &body(&wrapped)["error"];
            assert_eq!(error["kind"], "tool_not_permitted", "{wrapped}");
            assert_eq!(error["reason"], "legacy_protocol_only", "{wrapped}");
        }
        let run = json!({ "name": "get_template", "arguments": {"template_id": "usb_c_5v_sink"} });
        let run = server.modern_call(Via::Stdio, "call_tool", run);
        assert_eq!(run["result"]["isError"], false, "{run}");
        assert_eq!(server.modern_tools(Via::Stdio), before);
    }
}
