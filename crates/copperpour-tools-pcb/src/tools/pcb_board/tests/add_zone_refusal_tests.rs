//! #1225: `add_zone` and its alias `add_copper_pour` refuse invalid zone
//! arguments and missing or malformed saved boards with typed error kinds
//! instead of generic `handler_error` (or silent fallback/corruption).

use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn fixture_board() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../copperpour-core/tests/fixtures/six_layer_power_planes_kicad10.kicad_pcb")
}

fn fixture_schematic() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch")
}

#[cfg(feature = "issue-reporting")]
struct ReportGuard {
    _store: tempfile::TempDir,
    reporter: std::sync::Arc<crate::issue_reporting::IssueReporter>,
    sent: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(feature = "issue-reporting")]
impl ReportGuard {
    fn attach(handler: &McpHandler) -> Self {
        let (store, reporter, sent) = crate::test_support::isolated_issue_reporter(handler);
        Self {
            _store: store,
            reporter,
            sent,
        }
    }

    fn assert_no_reports(&self, context: &str) {
        assert!(
            self.reporter.list_pending().is_empty(),
            "{context}: expected refusal must not add a pending report"
        );
        assert_eq!(
            self.sent.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "{context}: automatic sending must stay off"
        );
    }
}

#[cfg(not(feature = "issue-reporting"))]
struct ReportGuard;

#[cfg(not(feature = "issue-reporting"))]
impl ReportGuard {
    fn attach(_handler: &McpHandler) -> Self {
        Self
    }

    fn assert_no_reports(&self, _context: &str) {}
}

async fn offline_handler(dir: &Path) -> (McpHandler, ReportGuard) {
    let handler = crate::test_handler(ServerConfig {
        kicad_cli: String::new(),
        kicad_binary: String::new(),
        ipc_address: format!("ipc://{}", dir.join("no-kicad-here.sock").display()),
        project_dir: None,
        jlcpcb_db_path: None,
        auto_load_toolsets: true,
        eager_toolsets: false,
    })
    .await
    .expect("handler builds");
    let guard = ReportGuard::attach(&handler);
    (handler, guard)
}

async fn call_served(handler: &McpHandler, tool: &str, arguments: Value) -> (bool, Value) {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1225,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response")
        .result
        .expect("tools/call returns result");
    let is_error = response["isError"].as_bool().unwrap_or(false);
    let text = response["content"][0]["text"]
        .as_str()
        .expect("tool content is text");
    let body: Value = serde_json::from_str(text).expect("tool content is JSON");
    (is_error, body)
}

fn valid_points() -> Value {
    json!([
        { "x": 0.0, "y": 0.0 },
        { "x": 10.0, "y": 0.0 },
        { "x": 10.0, "y": 10.0 }
    ])
}

#[tokio::test]
async fn add_zone_refuses_invalid_numeric_priority_name_and_polygon_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(fixture_board(), &board).unwrap();
    let before = std::fs::read(&board).unwrap();
    let (handler, reports) = offline_handler(dir.path()).await;

    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "negative clearance",
            json!({ "clearance": -0.1 }),
            "clearance",
        ),
        (
            "string clearance",
            json!({ "clearance": "0.2" }),
            "clearance",
        ),
        (
            "out-of-range clearance",
            json!({ "clearance": 3000.0 }),
            "clearance",
        ),
        ("zero min_width", json!({ "min_width": 0.0 }), "min_width"),
        (
            "negative min_width",
            json!({ "min_width": -0.2 }),
            "min_width",
        ),
        (
            "string min_width",
            json!({ "min_width": "0.2" }),
            "min_width",
        ),
        (
            "out-of-range min_width",
            json!({ "min_width": 3000.0 }),
            "min_width",
        ),
        ("negative priority", json!({ "priority": -1 }), "priority"),
        ("float priority", json!({ "priority": 1.5 }), "priority"),
        ("string priority", json!({ "priority": "1" }), "priority"),
        (
            "overflow priority",
            json!({ "priority": u64::from(u32::MAX) + 1 }),
            "priority",
        ),
        (
            "overflow float priority",
            json!({ "priority": f64::from(u32::MAX) + 1.0 }),
            "priority",
        ),
        (
            "negative float priority",
            json!({ "priority": -1.0 }),
            "priority",
        ),
        (
            "non-string pad_connection",
            json!({ "pad_connection": 123 }),
            "pad_connection",
        ),
        ("non-string name", json!({ "name": 123 }), "name"),
        (
            "out-of-range point x",
            json!({
                "points": [
                    { "x": 3000.0, "y": 0.0 },
                    { "x": 10.0, "y": 0.0 },
                    { "x": 10.0, "y": 10.0 }
                ]
            }),
            "points[0].x",
        ),
        (
            "out-of-range point y",
            json!({
                "points": [
                    { "x": 0.0, "y": 0.0 },
                    { "x": 10.0, "y": -3000.0 },
                    { "x": 10.0, "y": 10.0 }
                ]
            }),
            "points[1].y",
        ),
        (
            "collinear polygon",
            json!({
                "points": [
                    { "x": 0.0, "y": 0.0 },
                    { "x": 5.0, "y": 0.0 },
                    { "x": 10.0, "y": 0.0 }
                ]
            }),
            "points",
        ),
        (
            "coincident polygon",
            json!({
                "points": [
                    { "x": 1.0, "y": 1.0 },
                    { "x": 1.0, "y": 1.0 },
                    { "x": 1.0, "y": 1.0 }
                ]
            }),
            "points",
        ),
        (
            "self-cancelling bowtie polygon",
            json!({
                "points": [
                    { "x": 0.0, "y": 0.0 },
                    { "x": 10.0, "y": 10.0 },
                    { "x": 10.0, "y": 0.0 },
                    { "x": 0.0, "y": 10.0 }
                ]
            }),
            "points",
        ),
    ];

    for tool in ["add_zone", "add_copper_pour"] {
        for (label, extra, expected_field) in &cases {
            let mut args = json!({
                "board": board,
                "net_name": "GND",
                "layer": "F.Cu",
                "points": valid_points(),
            });
            for (k, v) in extra.as_object().unwrap() {
                args[k] = v.clone();
            }
            let (is_error, body) = call_served(&handler, tool, args).await;
            assert!(is_error, "{tool} {label}: expected error, got {body}");
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{tool} {label}: {body}"
            );
            assert_eq!(
                body["error"]["field"], *expected_field,
                "{tool} {label}: {body}"
            );
            if *label == "self-cancelling bowtie polygon" {
                let reason = body["error"]["reason"].as_str().unwrap_or_default();
                assert!(
                    reason.contains("zero signed area") && reason.contains("self-cancelling"),
                    "{tool} {label}: expected accurate zero-signed-area reason, got {reason}"
                );
            }
            assert_eq!(
                std::fs::read(&board).unwrap(),
                before,
                "{tool} {label}: board changed"
            );
            reports.assert_no_reports(&format!("{tool} {label}"));
        }
    }
}

#[tokio::test]
async fn add_zone_accepts_zero_clearance_and_integral_float_priority() {
    let dir = tempfile::tempdir().unwrap();
    let board = dir.path().join("board.kicad_pcb");
    std::fs::copy(fixture_board(), &board).unwrap();
    let (handler, reports) = offline_handler(dir.path()).await;

    let (is_error, body) = call_served(
        &handler,
        "add_zone",
        json!({
            "board": board,
            "net_name": "GND",
            "layer": "F.Cu",
            "clearance": 0.0,
            "priority": 0.0,
            "points": valid_points(),
        }),
    )
    .await;
    assert!(
        !is_error,
        "clearance 0.0 and priority 0.0 should succeed: {body}"
    );
    let after = std::fs::read_to_string(&board).unwrap();
    assert!(after.contains("(clearance 0)"), "{after}");

    let (is_error, body) = call_served(
        &handler,
        "add_zone",
        json!({
            "board": board,
            "net_name": "GND",
            "layer": "F.Cu",
            "priority": 2.0,
            "points": valid_points(),
        }),
    )
    .await;
    assert!(!is_error, "priority 2.0 should succeed: {body}");
    let after = std::fs::read_to_string(&board).unwrap();
    assert!(after.contains("(priority 2)"), "{after}");
    reports.assert_no_reports("valid zero clearance and integral float priority");
}

#[tokio::test]
async fn add_zone_classifies_missing_and_malformed_saved_boards() {
    let dir = tempfile::tempdir().unwrap();
    let (handler, reports) = offline_handler(dir.path()).await;

    let missing = dir.path().join("does-not-exist.kicad_pcb");

    // Non-UTF-8 file derived from the committed KiCad 10 fixture.
    let non_utf8 = dir.path().join("non_utf8.kicad_pcb");
    let mut non_utf8_bytes = std::fs::read(fixture_board()).unwrap();
    non_utf8_bytes.extend_from_slice(&[0xff, 0xfe, 0xfd]);
    std::fs::write(&non_utf8, &non_utf8_bytes).unwrap();

    // Truncated KiCad 10 board (first 200 bytes; oracle-confirmed rejected by
    // `kicad-cli pcb drc` with exit 3).
    let truncated = dir.path().join("truncated.kicad_pcb");
    let truncated_bytes = &std::fs::read(fixture_board()).unwrap()[..200];
    std::fs::write(&truncated, truncated_bytes).unwrap();

    // Corrupted KiCad 10 board with an unterminated quoted string early in the
    // file (and > 200 chars of unquoted board text after it) so `parse_sexp`
    // produces a raw error longer than 200 characters that `bounded_parse_error`
    // must truncate with `...`.
    let long_parse_error = dir.path().join("long_parse_error.kicad_pcb");
    let fixture_text = std::fs::read_to_string(fixture_board()).unwrap();
    let split_at = fixture_text
        .find("(general")
        .expect("fixture board has a (general ...) section");
    let long_parse_error_text = format!(
        "{}\"{}",
        &fixture_text[..split_at],
        fixture_text[split_at..].replace('"', "")
    );
    std::fs::write(&long_parse_error, &long_parse_error_text).unwrap();
    let long_parse_error_bytes = std::fs::read(&long_parse_error).unwrap();

    // Valid KiCad S-expression that is not a kicad_pcb document.
    let wrong_root = dir.path().join("schematic_as_board.kicad_pcb");
    std::fs::copy(fixture_schematic(), &wrong_root).unwrap();
    let wrong_root_bytes = std::fs::read(&wrong_root).unwrap();

    // Unparenthesized kicad_pcb body derived from the committed fixture
    // (`parse_sexp` wraps multiple top-level nodes into an implicit list whose
    // `head()` is still `"kicad_pcb"`).
    let unparenthesized = dir.path().join("unparenthesized.kicad_pcb");
    let stripped = fixture_text
        .trim()
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .expect("fixture board is parenthesized");
    std::fs::write(&unparenthesized, stripped).unwrap();
    let unparenthesized_bytes = std::fs::read(&unparenthesized).unwrap();

    // Valid kicad_pcb root followed by an extra top-level S-expression.
    let trailing_root = dir.path().join("trailing_root.kicad_pcb");
    std::fs::write(&trailing_root, format!("{fixture_text}\n(extra)\n")).unwrap();
    let trailing_root_bytes = std::fs::read(&trailing_root).unwrap();

    for tool in ["add_zone", "add_copper_pour"] {
        // 1. Missing board -> file_not_found
        let (is_error, body) = call_served(
            &handler,
            tool,
            json!({
                "board": missing,
                "net_name": "GND",
                "layer": "F.Cu",
                "points": valid_points(),
            }),
        )
        .await;
        assert!(is_error, "{tool} missing: {body}");
        assert_eq!(
            body["error"]["kind"], "file_not_found",
            "{tool} missing: {body}"
        );
        assert!(
            !missing.exists(),
            "{tool} missing: file should not be created"
        );
        reports.assert_no_reports(&format!("{tool} missing"));

        // 2. Non-UTF-8 board -> malformed_file
        let (is_error, body) = call_served(
            &handler,
            tool,
            json!({
                "board": non_utf8,
                "net_name": "GND",
                "layer": "F.Cu",
                "points": valid_points(),
            }),
        )
        .await;
        assert!(is_error, "{tool} non_utf8: {body}");
        assert_eq!(
            body["error"]["kind"], "malformed_file",
            "{tool} non_utf8: {body}"
        );
        assert_eq!(std::fs::read(&non_utf8).unwrap(), non_utf8_bytes);
        reports.assert_no_reports(&format!("{tool} non_utf8"));

        // 3. Truncated S-expression -> malformed_file with non-zero offset
        let (is_error, body) = call_served(
            &handler,
            tool,
            json!({
                "board": truncated,
                "net_name": "GND",
                "layer": "F.Cu",
                "points": valid_points(),
            }),
        )
        .await;
        assert!(is_error, "{tool} truncated: {body}");
        assert_eq!(
            body["error"]["kind"], "malformed_file",
            "{tool} truncated: {body}"
        );
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("offset ") && !reason.contains("offset 0:"),
            "{tool} truncated should report non-zero parse offset: {reason}"
        );
        assert!(
            reason.len() <= 203,
            "{tool} truncated reason should be bounded: {reason}"
        );
        assert_eq!(std::fs::read(&truncated).unwrap(), truncated_bytes);
        reports.assert_no_reports(&format!("{tool} truncated"));

        // 3b. Early unterminated string -> malformed_file with truncated (> 200-char) reason
        let (is_error, body) = call_served(
            &handler,
            tool,
            json!({
                "board": long_parse_error,
                "net_name": "GND",
                "layer": "F.Cu",
                "points": valid_points(),
            }),
        )
        .await;
        assert!(is_error, "{tool} long_parse_error: {body}");
        assert_eq!(
            body["error"]["kind"], "malformed_file",
            "{tool} long_parse_error: {body}"
        );
        let reason = body["error"]["reason"].as_str().unwrap();
        assert!(
            reason.contains("offset ") && !reason.contains("offset 0:"),
            "{tool} long_parse_error should report non-zero parse offset: {reason}"
        );
        assert!(
            reason.chars().count() == 203 && reason.ends_with("..."),
            "{tool} long_parse_error reason should be truncated to 200 chars + '...': \
             len={} reason={reason}",
            reason.chars().count()
        );
        assert_eq!(
            std::fs::read(&long_parse_error).unwrap(),
            long_parse_error_bytes
        );
        reports.assert_no_reports(&format!("{tool} long_parse_error"));

        // 4. Non-kicad_pcb root, unparenthesized body, and extra top-level node -> malformed_file
        for (label, path, expected_bytes) in [
            ("wrong_root", &wrong_root, &wrong_root_bytes),
            ("unparenthesized", &unparenthesized, &unparenthesized_bytes),
            ("trailing_root", &trailing_root, &trailing_root_bytes),
        ] {
            let (is_error, body) = call_served(
                &handler,
                tool,
                json!({
                    "board": path,
                    "net_name": "GND",
                    "layer": "F.Cu",
                    "points": valid_points(),
                }),
            )
            .await;
            assert!(is_error, "{tool} {label}: {body}");
            assert_eq!(
                body["error"]["kind"], "malformed_file",
                "{tool} {label}: {body}"
            );
            assert!(
                body["error"]["reason"]
                    .as_str()
                    .unwrap()
                    .contains("kicad_pcb"),
                "{tool} {label}: {body}"
            );
            assert_eq!(std::fs::read(path).unwrap(), *expected_bytes);
            reports.assert_no_reports(&format!("{tool} {label}"));
        }
    }
}
