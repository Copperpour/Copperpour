//! Streamable HTTP transport (MCP spec 2025-03-26 / 2025-06-18 and 2026-07-28).
//!
//! A single MCP endpoint at `/mcp` supports:
//!   POST /mcp    — client sends one JSON-RPC message.
//!                  Requests get an `application/json` response body, except
//!                  a `tools/call` with `_meta.progressToken` from a client
//!                  that accepts `text/event-stream`: it gets an SSE stream of
//!                  its own, with the call's `notifications/progress` and then
//!                  the response.
//!                  Notifications/responses get `202 Accepted` with no body.
//!   GET  /mcp    — opens an SSE stream for server-initiated messages not tied
//!                  to a request (e.g. `notifications/tools/list_changed`).
//!   DELETE /mcp  — 405 (this server is stateless; no session termination).
//!
//! A `2026-07-28` request (one with that revision's `_meta` or version header)
//! must repeat its version, method and target in the `MCP-Protocol-Version`,
//! `Mcp-Method` and `Mcp-Name` headers, so that a proxy which routes on them
//! cannot disagree with what runs. That revision has no GET stream.
//!
//! `GET /mcp/sse` is kept as an alias for older configs. `GET /health`
//! returns "ok" for probes.
//!
//! Security (per the MCP spec's Streamable HTTP requirements): the server
//! binds to 127.0.0.1 by default, and every request's `Origin` header — when
//! present — must be a localhost origin, otherwise 403. This prevents DNS
//! rebinding attacks from remote websites against the local server.

use anyhow::Result;
use axum::{
    Json, Router,
    extract::State,
    http::{
        HeaderMap, StatusCode, Uri,
        header::{ACCEPT, ORIGIN},
    },
    middleware::{self, Next},
    response::{
        IntoResponse, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::get,
};
use copperpour_core::mcp::handler::McpHandler;
use copperpour_core::mcp::modern;
use copperpour_core::mcp::protocol::{
    JsonRpcError, JsonRpcResponse, METHOD_NOT_FOUND, tools_call_progress_token,
};
use serde_json::Value;
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::info;

#[derive(Clone)]
struct AppState {
    handler: Arc<McpHandler>,
}

/// Run the MCP server over Streamable HTTP.
pub async fn run_http(handler: McpHandler, addr: &str) -> Result<()> {
    let state = AppState {
        handler: Arc::new(handler),
    };

    let app = Router::new()
        .route(
            "/mcp",
            axum::routing::post(handle_post)
                .get(handle_sse)
                .delete(|| async { StatusCode::METHOD_NOT_ALLOWED }),
        )
        .route("/mcp/sse", get(handle_sse)) // legacy alias
        .route("/health", get(handle_health))
        .layer(middleware::from_fn(validate_origin))
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!("Streamable HTTP transport listening on http://{}/mcp", addr);

    axum::serve(listener, app).await?;
    Ok(())
}

/// Whether an `Origin` header value is an HTTP(S) loopback origin
/// (`scheme://host[:port]` with no userinfo, path, query, or fragment).
fn is_allowed_origin(origin: &str) -> bool {
    let Ok(uri) = origin.parse::<Uri>() else {
        return false;
    };
    if !uri
        .scheme_str()
        .is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
    {
        return false;
    }
    let Some(authority) = uri.authority() else {
        return false;
    };
    // `http::Uri` normalizes an absent path to `/`, so compare against the raw
    // substring after `://` to reject any path (including `/`), query, or fragment.
    let Some((_, rest)) = origin.split_once("://") else {
        return false;
    };
    if rest != authority.as_str() {
        return false;
    }
    let host = authority.host();
    if !(host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "[::1]") {
        return false;
    }
    // Match the full authority against `<host>` or `<host>:<u16-digits>`, rejecting
    // userinfo (`http://user@localhost`, `http://localhost:80@evil.com`), IPv6 host
    // suffixes (`http://[::1].evil.com:8080`, which `http::uri::Authority::host()`
    // parses as `[::1]`), empty ports, signed ports (`+8080`), and out-of-range ports.
    let Some(port) = authority.as_str().strip_prefix(host) else {
        return false;
    };
    if port.is_empty() {
        return true;
    }
    let Some(digits) = port.strip_prefix(':') else {
        return false;
    };
    !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits.parse::<u16>().is_ok()
}

/// Whether a request's `Origin` header(s) pass the localhost check.
/// Absent `Origin` passes; non-ASCII or repeated `Origin` headers fail closed.
fn has_allowed_origin(headers: &HeaderMap) -> bool {
    let mut origins = headers.get_all(ORIGIN).iter();
    match (origins.next(), origins.next()) {
        (None, _) => true,
        (Some(origin), None) => origin.to_str().ok().is_some_and(is_allowed_origin),
        (Some(_), Some(_)) => false,
    }
}

/// Reject any request whose `Origin` header is present and not a localhost
/// origin (MCP spec: servers MUST validate Origin to prevent DNS rebinding).
/// Requests without an Origin header (curl, native MCP clients) pass through.
async fn validate_origin(
    headers: HeaderMap,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    if !has_allowed_origin(&headers) {
        return (StatusCode::FORBIDDEN, "Origin not allowed").into_response();
    }
    next.run(request).await
}

const VERSION_HEADER: &str = "mcp-protocol-version";

/// The value of a header that must appear once: `None` when it is absent,
/// repeated or not visible ASCII.
fn single_header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (Some(value), None) => value.to_str().ok().map(str::trim),
        _ => None,
    }
}

/// Undo the `=?base64?...?=` form clients use for values a header cannot hold.
fn decode_header_value(value: &str) -> Option<String> {
    use base64::Engine;
    let Some(encoded) = value
        .strip_prefix("=?base64?")
        .and_then(|rest| rest.strip_suffix("?="))
    else {
        return Some(value.to_string());
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// Compare the headers of a `2026-07-28` request with its body.
fn check_headers(headers: &HeaderMap, method: &str, params: Option<&Value>) -> Result<(), String> {
    let expect = |name: &str, header: Option<&str>, body: &str| {
        if header == Some(body) {
            return Ok(());
        }
        Err(format!(
            "Header mismatch: the {name} header must be present once and match '{body}' in the body"
        ))
    };
    let version = modern::claimed_version(params).unwrap_or_default();
    let version_header = single_header(headers, VERSION_HEADER);
    expect("MCP-Protocol-Version", version_header, version)?;
    expect("Mcp-Method", single_header(headers, "Mcp-Method"), method)?;
    let target = match method {
        "tools/call" => "name",
        "resources/read" => "uri",
        _ => return Ok(()),
    };
    // A request without its target is refused later as invalid parameters.
    match params.and_then(|params| params[target].as_str()) {
        Some(target) => {
            // The only one of the three that may be encoded.
            let name = single_header(headers, "Mcp-Name").and_then(decode_header_value);
            expect("Mcp-Name", name.as_deref(), target)
        }
        None => Ok(()),
    }
}

/// Whether a body is a `2026-07-28` request, and the refusal when it is one
/// that must not be dispatched. Every refusal here is HTTP 400.
fn check_modern(headers: &HeaderMap, body: &Value) -> (bool, Option<JsonRpcResponse>) {
    let (Some(id), Some(method)) = (body.get("id"), body["method"].as_str()) else {
        return (false, None);
    };
    let params = body.get("params");
    let version_header = single_header(headers, VERSION_HEADER);
    if !modern::is_modern(method, params) && version_header != Some(modern::PROTOCOL_VERSION) {
        return (false, None);
    }
    let checked = modern::check_envelope(id, params)
        .and_then(|()| {
            check_headers(headers, method, params).map_err(|message| JsonRpcError {
                code: modern::HEADER_MISMATCH,
                message,
                data: None,
            })
        })
        .and_then(|()| modern::check_version(params));
    let refusal = checked.err().map(|error| {
        // JSON-RPC answers an id that is neither string nor number with null.
        let valid_id = id.is_string() || id.is_number();
        JsonRpcResponse::error(if valid_id { id.clone() } else { Value::Null }, error)
    });
    (true, refusal)
}

async fn handle_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let (is_modern, refusal) = check_modern(&headers, &body);
    if let Some(refusal) = refusal {
        return (StatusCode::BAD_REQUEST, Json(refusal)).into_response();
    }
    if accepts_event_stream(&headers) && tools_call_progress_token(&body).is_some() {
        let handler = state.handler.clone();
        let events = call_events(move |progress| async move {
            let response = handler.handle_message_with_progress(body, progress).await?;
            serde_json::to_string(&response).ok()
        });
        return Sse::new(events)
            .keep_alive(KeepAlive::default())
            .into_response();
    }
    match state.handler.handle_message(body).await {
        // JSON-RPC request → single JSON response object.
        Some(resp) => {
            let status = match resp.error.as_ref().map(|error| error.code) {
                Some(METHOD_NOT_FOUND) if is_modern => StatusCode::NOT_FOUND,
                _ => StatusCode::OK,
            };
            (status, Json(resp)).into_response()
        }
        // JSON-RPC notification or response → 202 Accepted, no body.
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// Whether the `Accept` header lists `text/event-stream`.
fn accepts_event_stream(headers: &HeaderMap) -> bool {
    headers
        .get_all(ACCEPT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|range| {
            range
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("text/event-stream")
        })
}

/// The SSE stream answering one call: what `run` sends on its progress channel
/// while it runs, then the response it returns, then the end of the stream.
/// The response goes through the same channel after every report, so it is
/// always the last event. Dropping the stream (client gone) cancels the call,
/// as dropping a JSON response would.
fn call_events<F, Fut>(run: F) -> CallEvents
where
    F: FnOnce(mpsc::Sender<String>) -> Fut,
    Fut: Future<Output = Option<String>> + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<String>(32);
    let call = run(tx.clone());
    let task = tokio::spawn(async move {
        if let Some(response) = call.await {
            let _ = tx.send(response).await;
        }
    });
    CallEvents {
        events: ReceiverStream::new(rx),
        call: task,
    }
}

struct CallEvents {
    events: ReceiverStream<String>,
    call: tokio::task::JoinHandle<()>,
}

impl tokio_stream::Stream for CallEvents {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.events)
            .poll_next(cx)
            .map(|json| json.map(|json| Ok(Event::default().data(json))))
    }
}

impl Drop for CallEvents {
    fn drop(&mut self) {
        self.call.abort();
    }
}

/// GET on the MCP endpoint: open an SSE stream for server-initiated messages.
async fn handle_sse(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if single_header(&headers, VERSION_HEADER) == Some(modern::PROTOCOL_VERSION) {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let (tx, rx) = tokio::sync::mpsc::channel::<Event>(32);

    // Register SSE sender with handler so it can push notifications
    // (e.g. tools/list_changed after load_toolset / unload_toolset).
    state.handler.register_sse_sender(tx).await;

    use tokio_stream::StreamExt;
    let stream = ReceiverStream::new(rx).map(Ok::<_, Infallible>);
    Sse::new(stream).into_response()
}

async fn handle_health() -> &'static str {
    "ok"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accept(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, value.parse().unwrap());
        headers
    }

    #[test]
    fn allows_loopback_origins_with_and_without_ports() {
        for origin in [
            "http://localhost",
            "https://localhost",
            "http://localhost:3000",
            "https://localhost:8443",
            "HTTP://LOCALHOST:3000",
            "http://127.0.0.1",
            "https://127.0.0.1",
            "http://127.0.0.1:8080",
            "https://127.0.0.1:8443",
            "http://[::1]",
            "https://[::1]",
            "http://[::1]:8080",
            "https://[::1]:8443",
            "HTTP://[::1]:8080",
        ] {
            assert!(
                is_allowed_origin(origin),
                "expected origin to be allowed: {origin}"
            );
        }
    }

    #[test]
    fn rejects_non_loopback_and_malformed_origins() {
        for origin in [
            // Non-loopback hosts
            "https://evil.example.com",
            "http://127.0.0.1.evil.com",
            "http://localhost.evil.com",
            "http://[::2]:8080",
            "http://[fe80::1]:8080",
            // Spoofed authority / userinfo / IPv6 suffix
            "http://[::1].evil.com:8080",
            "http://[::1]evil.com:8080",
            "http://[::1]+bar:8080",
            "http://localhost:80@evil.com",
            "http://localhost:80@localhost:3000",
            "http://user@localhost",
            "http://user@[::1]:8080",
            "http://[::1]:80@evil.com",
            // Path / query / fragment
            "http://localhost/",
            "http://localhost:3000/mcp",
            "http://[::1]:8080/path",
            "http://localhost?x=1",
            "http://localhost#frag",
            // Bad or missing scheme
            "ftp://localhost:8080",
            "ws://localhost:8080",
            "//localhost:8080",
            "null",
            "",
            // Bad port / syntax
            "http://localhost:",
            "http://localhost:+8080",
            "http://[::1]:",
            "http://[::1]:+8080",
            "http://[::1]:99999",
            "http://[::1]:abc",
            "http://[::1",
            "http://::1",
        ] {
            assert!(
                !is_allowed_origin(origin),
                "expected origin to be rejected: {origin}"
            );
        }
    }

    #[test]
    fn origin_header_check_handles_absent_non_ascii_and_repeated_headers() {
        assert!(has_allowed_origin(&HeaderMap::new()));

        let mut valid = HeaderMap::new();
        valid.insert(ORIGIN, "http://[::1]:8080".parse().unwrap());
        assert!(has_allowed_origin(&valid));

        let mut invalid = HeaderMap::new();
        invalid.insert(ORIGIN, "https://evil.example.com".parse().unwrap());
        assert!(!has_allowed_origin(&invalid));

        let mut non_ascii = HeaderMap::new();
        non_ascii.insert(
            ORIGIN,
            axum::http::HeaderValue::from_bytes(b"http://localhost/\xff").unwrap(),
        );
        assert!(!has_allowed_origin(&non_ascii));

        let mut valid_then_invalid = HeaderMap::new();
        valid_then_invalid.append(ORIGIN, "http://localhost:3000".parse().unwrap());
        valid_then_invalid.append(ORIGIN, "https://evil.example.com".parse().unwrap());
        assert!(!has_allowed_origin(&valid_then_invalid));

        let mut repeated_valid = HeaderMap::new();
        repeated_valid.append(ORIGIN, "http://localhost:3000".parse().unwrap());
        repeated_valid.append(ORIGIN, "http://127.0.0.1:8080".parse().unwrap());
        assert!(!has_allowed_origin(&repeated_valid));
    }

    #[test]
    fn the_accept_header_must_list_the_event_stream() {
        assert!(accepts_event_stream(&accept(
            "application/json, text/event-stream"
        )));
        assert!(accepts_event_stream(&accept("Text/Event-Stream;q=0.5")));
        assert!(!accepts_event_stream(&accept("application/json")));
        assert!(!accepts_event_stream(&accept("text/event-streamx")));
        assert!(!accepts_event_stream(&HeaderMap::new()));
    }

    /// The `data:` lines of the stream as a client reads them.
    async fn data_of(events: CallEvents) -> Vec<String> {
        let body = Sse::new(events).into_response().into_body();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec())
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("data: ").map(str::to_string))
            .collect()
    }

    #[tokio::test]
    async fn progress_comes_first_then_the_response_then_the_end() {
        let events = call_events(|progress| async move {
            progress.try_send("p1".to_string()).unwrap();
            tokio::task::yield_now().await;
            progress.try_send("p2".to_string()).unwrap();
            Some("response".to_string())
        });
        assert_eq!(data_of(events).await, ["p1", "p2", "response"]);
    }

    #[tokio::test]
    async fn a_call_without_a_response_ends_the_stream_empty() {
        let events = call_events(|_progress| async { None });
        assert!(data_of(events).await.is_empty());
    }

    #[tokio::test]
    async fn dropping_the_stream_cancels_the_call() {
        struct Dropped(Option<tokio::sync::oneshot::Sender<()>>);
        impl Drop for Dropped {
            fn drop(&mut self) {
                if let Some(tx) = self.0.take() {
                    let _ = tx.send(());
                }
            }
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let events = call_events(move |_progress| async move {
            let _guard = Dropped(Some(tx));
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
            None
        });
        started.await.unwrap();
        drop(events);
        tokio::time::timeout(std::time::Duration::from_secs(5), rx)
            .await
            .expect("the call was cancelled")
            .unwrap();
    }
}
