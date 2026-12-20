//! #887: a routed wire joins nothing beyond its two endpoints' nets.
//!
//! The fixture and the expected wires are in
//! `tests/fixtures/route_obstacles_kicad10.README.md`, with KiCad's netlist of
//! each result.

use super::ServerConfig;
use crate::mcp::handler::McpHandler;
use crate::tools::project_file_writer_tests::{body_of, handler_talking_to, served_call};
use copperpour_sexp::schematic::{extract_junctions, extract_wires, read_schematic};
use copperpour_sexp::writer::test_hooks;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// R1.2 -> R2.1: the horizontal-first route crosses R3.1.
const AROUND: (&str, &str, &str, &str) = ("R1", "2", "R2", "1");
/// R11.2 -> R12.1: horizontal-first crosses R13.1 (net OTHER), vertical-first R14.1.
const BLOCKED: (&str, &str, &str, &str) = ("R11", "2", "R12", "1");
/// R21.2 -> R22.1: nothing in the way.
const CLEAR: (&str, &str, &str, &str) = ("R21", "2", "R22", "1");
/// R41.2 -> R42.1: the horizontal-first corner lands on sheet pin `IN`.
const SHEET: (&str, &str, &str, &str) = ("R41", "2", "R42", "1");

/// The vertical-first route around R3.1, as KiCad netlists it: R1.2 and R2.1 only.
const AROUND_PATH: [(f64, f64); 3] = [(101.6, 105.41), (101.6, 107.95), (127.0, 107.95)];
/// The horizontal-first route `main` already drew.
const CLEAR_PATH: [(f64, f64); 3] = [(101.6, 156.21), (127.0, 156.21), (127.0, 158.75)];
/// The vertical-first route around the sheet pin: R41.2 and R42.1 only.
const SHEET_PATH: [(f64, f64); 3] = [(177.8, 105.41), (177.8, 107.95), (203.2, 107.95)];
/// Where R53's wire ends mid-span on R51's, with no junction: two nets to KiCad.
const DOTLESS_TEE: (f64, f64) = (190.5, 156.21);
/// R54.2's tap onto R51's wire, as a plain wire, and the T it forms there.
const TAP: [f64; 4] = [184.15, 143.51, 184.15, 156.21];
const TAP_TEE: (f64, f64) = (184.15, 156.21);

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "route_obstacles_kicad10.kicad_sch",
        "route_obstacles_sub_kicad10.kicad_sch",
    ] {
        std::fs::copy(src.join(name), dir.path().join(name)).unwrap();
    }
    let path = dir.path().join("route_obstacles_kicad10.kicad_sch");
    (dir, path)
}

async fn call(path: &Path, name: &str, mut arguments: Value) -> (bool, Value) {
    let handler = McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");
    arguments["schematic"] = json!(path.display().to_string());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 887, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    let body = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    (result["isError"] == json!(true), body)
}

fn wire_args([x1, y1, x2, y2]: [f64; 4]) -> Value {
    json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2 })
}

fn pair((ref1, pin1, ref2, pin2): (&str, &str, &str, &str)) -> Value {
    json!({ "ref1": ref1, "pin1": pin1, "ref2": ref2, "pin2": pin2 })
}

fn sheet_wires(path: &Path) -> Vec<[f64; 4]> {
    let (_, tree) = read_schematic(path).unwrap();
    extract_wires(&tree)
        .into_iter()
        .map(|w| [w.x1, w.y1, w.x2, w.y2])
        .collect()
}

/// The wires a call added, sorted, given the sheet's wires before it.
fn added_wires(path: &Path, before: &[[f64; 4]]) -> Vec<[f64; 4]> {
    let mut added: Vec<[f64; 4]> = sheet_wires(path)
        .into_iter()
        .filter(|w| !before.contains(w))
        .collect();
    added.sort_by(|a, b| a.partial_cmp(b).unwrap());
    added
}

/// The legs of each path, sorted, as `added_wires` reports them.
fn legs(paths: &[&[(f64, f64)]]) -> Vec<[f64; 4]> {
    let mut legs: Vec<[f64; 4]> = paths
        .iter()
        .flat_map(|p| p.windows(2).map(|l| [l[0].0, l[0].1, l[1].0, l[1].1]))
        .collect();
    legs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    legs
}

fn junctions(path: &Path) -> Vec<(f64, f64)> {
    extract_junctions(&read_schematic(path).unwrap().1)
}

fn path_of(body: &Value) -> Vec<(f64, f64)> {
    body["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
        .collect()
}

/// One reason per bend, each naming what is in the way.
fn assert_names_both_obstacles(reasons: &[&str]) {
    assert_eq!(
        reasons,
        [
            "the horizontal-first route would join R13 pin 1 and label OTHER at (114.3, 54.61) on net OTHER",
            "the vertical-first route would join R14 pin 1 at (120.65, 57.15)",
        ]
    );
}

fn reasons(body: &Value) -> Vec<&str> {
    body["error"]["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect()
}

fn assert_connect_refused(body: &Value, path: &Path, source: &str) {
    assert_eq!(
        body["outcome"],
        json!({
            "status": "failed", "target": path.display().to_string(), "source": source,
            "requested": 1, "completed": 0, "failed": 1,
            "retry": {
                "safe": true, "scope": "whole_request",
                "instruction": "correct the refusal and retry the request; no item was applied"
            }
        }),
        "{body}"
    );
}

#[tokio::test]
async fn connect_pins_routes_around_a_pin_on_its_first_bend() {
    let (_dir, path) = fixture();
    let mut expected = sheet_wires(&path);
    let (is_error, body) = call(&path, "connect_pins", pair(AROUND)).await;
    assert!(!is_error, "{body}");
    assert_eq!(path_of(&body), AROUND_PATH);
    assert_eq!(
        body["connected"],
        json!({
            "from": {"ref": "R1", "pin": "2", "x": 101.6, "y": 105.41},
            "to": {"ref": "R2", "pin": "1", "x": 127.0, "y": 107.95}
        })
    );
    assert_eq!(
        body["outcome"],
        json!({
            "status": "complete", "target": path.display().to_string(),
            "source": "saved_file_readback",
            "requested": 1, "completed": 1, "failed": 0, "retry": null
        }),
        "{body}"
    );
    expected.extend(legs(&[&AROUND_PATH]));
    expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut saved = sheet_wires(&path);
    saved.sort_by(|a, b| a.partial_cmp(b).unwrap());
    assert_eq!(saved, expected);
    assert_eq!(junctions(&path), [], "R3.1 gets no junction");
}

#[tokio::test]
async fn connect_pins_routes_around_a_sheet_pin_at_its_first_corner() {
    let (_dir, path) = fixture();
    let before = sheet_wires(&path);
    let (is_error, body) = call(&path, "connect_pins", pair(SHEET)).await;
    assert!(!is_error, "{body}");
    assert_eq!(path_of(&body), SHEET_PATH);
    assert_eq!(added_wires(&path, &before), legs(&[&SHEET_PATH]));
}

#[tokio::test]
async fn connect_pins_leaves_a_dotless_tee_elsewhere_undotted() {
    let (_dir, path) = fixture();
    let (is_error, body) = call(&path, "connect_pins", pair(CLEAR)).await;
    assert!(!is_error, "{body}");
    assert_eq!(path_of(&body), CLEAR_PATH);
    assert!(
        !junctions(&path).contains(&DOTLESS_TEE),
        "R53.2 stays off R51's net"
    );
}

#[tokio::test]
async fn add_schematic_connection_taps_a_wire_mid_span() {
    let (_dir, path) = fixture();
    let (is_error, body) = call(&path, "add_schematic_connection", wire_args(TAP)).await;
    assert!(!is_error, "{body}");
    assert_eq!(junctions(&path), [TAP_TEE], "R54.2 joins R51's net");
}

#[tokio::test]
async fn connect_pins_refuses_when_both_bends_join_another_net() {
    let (_dir, path) = fixture();
    let before = std::fs::read(&path).unwrap();
    let (is_error, body) = call(&path, "connect_pins", pair(BLOCKED)).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], "connect_pins", "{body}");
    assert_names_both_obstacles(&reasons(&body));
    assert_connect_refused(&body, &path, "saved_file");
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "a refusal writes nothing"
    );
}

#[tokio::test]
async fn connect_pins_preserves_editor_lock_diagnostics_and_writes_nothing() {
    let (_dir, path) = fixture();
    let before = std::fs::read(&path).unwrap();
    for extension in ["kicad_sch", "kicad_pcb"] {
        // The handler accepts schematic contents regardless of the filename suffix.
        let target = path.with_extension(extension);
        if target != path {
            std::fs::copy(&path, &target).unwrap();
        }
        test_hooks::lock_before_replace(&target, "{}");
        let mut arguments = pair(CLEAR);
        arguments["schematic"] = json!(target.display().to_string());
        let (is_error, body, captured) =
            crate::test_support::served_tool("connect_pins", arguments).await;
        assert!(is_error, "{body}");
        assert_eq!(captured, 0, "expected refusal adds no report: {body}");
        let shown = target.display().to_string();
        let (expected, message_start) = if extension == "kicad_sch" {
            let lock = crate::test_support::resolved_dir(target.parent().unwrap()).join(format!(
                "~{}.lck",
                target.file_name().unwrap().to_str().unwrap()
            ));
            (
                json!({"kind": "conflict", "paths": [shown]}),
                format!(
                    "KiCad's editor lock '{}' is present, so connect_pins wrote nothing to \
                     '{shown}'.",
                    lock.display()
                ),
            )
        } else {
            (
                json!({"kind": "unsafe_file_fallback", "path": shown, "reason": "kicad_lock_present"}),
                format!("Board '{shown}' cannot be replaced safely (kicad_lock_present):"),
            )
        };
        assert_eq!(body["error"], expected, "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .starts_with(&message_start),
            "{body}"
        );
        assert_connect_refused(&body, &target, "saved_file");
        assert_eq!(std::fs::read(&target).unwrap(), before);
    }
}

async fn assert_ordinary_editor_lock_refusal(tool: &str, mut arguments: Value) {
    let (dir, path) = fixture();
    let before = std::fs::read(&path).unwrap();
    let lock = crate::test_support::resolved_dir(dir.path())
        .join("~route_obstacles_kicad10.kicad_sch.lck");
    std::fs::write(&lock, r#"{"hostname":"x","username":"y"}"#).unwrap();
    let shown = path.display().to_string();
    arguments["schematic"] = json!(shown);

    let (is_error, body, captured) = crate::test_support::served_tool(tool, arguments).await;
    assert!(is_error, "{tool}: {body}");
    assert_eq!(
        captured, 0,
        "{tool}: expected refusal adds no report: {body}"
    );
    assert_eq!(
        body["error"],
        json!({"kind": "conflict", "paths": [shown]}),
        "{tool}: {body}"
    );
    assert_eq!(
        body["message"],
        format!(
            "KiCad's editor lock '{}' is present, so {tool} wrote nothing to '{shown}'. \
             Save and close the schematic in Eeschema, then retry. Remove a stale lock only \
             after confirming that no editor owns the file.",
            lock.display()
        ),
        "{tool}: {body}"
    );
    if tool == "connect_pins" {
        assert_connect_refused(&body, &path, "saved_file");
    }
    assert_eq!(std::fs::read(&path).unwrap(), before, "{tool}");
    assert!(lock.exists(), "{tool} must leave KiCad's lock alone");
}

#[tokio::test]
async fn connect_pins_refuses_ordinary_editor_lock_with_shared_refusal() {
    assert_ordinary_editor_lock_refusal("connect_pins", pair(CLEAR)).await;
}

#[tokio::test]
async fn dispatch_refuses_ordinary_editor_lock_with_shared_refusal() {
    assert_ordinary_editor_lock_refusal("add_schematic_connection", wire_args(TAP)).await;
}

#[tokio::test]
async fn connect_pins_reports_a_failed_read_without_creating_a_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.kicad_sch");
    let (is_error, body) = call(&path, "connect_pins", pair(CLEAR)).await;
    assert!(is_error, "{body}");
    // A typed refusal naming the sheet, as in the other connect tools (#1516).
    let shown = json!(path.display().to_string());
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(body["error"]["path"], shown, "{body}");
    assert_eq!(body["error"]["absolute_path"], shown, "{body}");
    assert!(
        body["message"].as_str().unwrap().contains("not found"),
        "{body}"
    );
    assert_connect_refused(&body, &path, "preflight");
    assert!(!path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn connect_pins_refuses_to_replace_a_symlink() {
    let (_dir, path) = fixture();
    let before = std::fs::read(&path).unwrap();
    let alias = path.with_file_name("alias.kicad_sch");
    std::os::unix::fs::symlink(&path, &alias).unwrap();

    let (is_error, body) = call(&alias, "connect_pins", pair(CLEAR)).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"],
        json!({
            "kind": "invalid_write_target", "path": alias.display().to_string(),
            "reason": "use the actual file path, not a symbolic link or another non-regular entry"
        }),
    );
    assert_connect_refused(&body, &alias, "saved_file");
    assert_eq!(std::fs::read_link(&alias).unwrap(), path);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn connect_pins_preserves_a_concurrent_save_and_allows_a_fresh_retry() {
    let (_dir, path) = fixture();
    let before = sheet_wires(&path);
    let concurrent = format!("{}\n", std::fs::read_to_string(&path).unwrap());
    test_hooks::save_before_final_check(&path, concurrent.clone());

    let (is_error, body) = call(&path, "connect_pins", pair(CLEAR)).await;
    assert!(is_error, "{body}");
    assert_eq!(
        body["error"],
        json!({"kind": "conflict", "paths": [path.display().to_string()]}),
    );
    assert_connect_refused(&body, &path, "saved_file");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), concurrent);

    let (is_error, body) = call(&path, "connect_pins", pair(CLEAR)).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["outcome"]["status"], "complete", "{body}");
    assert_eq!(added_wires(&path, &before), legs(&[&CLEAR_PATH]));
}

#[tokio::test]
async fn connect_pins_reports_uncertainty_when_the_route_was_written_but_sync_failed() {
    let (_dir, path) = fixture();
    let before = sheet_wires(&path);
    test_hooks::fail_directory_sync_after_replace(&path);

    let handler = handler_talking_to("").await;
    let mut args = pair(CLEAR);
    args["schematic"] = json!(path);
    let result = served_call(&handler, "connect_pins", args).await;
    let body = body_of(&result);
    assert!(result.is_error, "{body}");
    assert_connect_uncertain(&body, &path);
    // Inspect the saved route as instructed. It is present, so do not replay.
    assert_eq!(added_wires(&path, &before), legs(&[&CLEAR_PATH]));

    let recent = served_call(&handler, "get_recent_calls", json!({"limit": 1})).await;
    let recent = body_of(&recent);
    assert_eq!(recent["calls"][0]["tool"], "connect_pins", "{recent}");
    assert_eq!(recent["calls"][0]["status"], "uncertain", "{recent}");
    let stats = served_call(&handler, "server_stats", json!({})).await;
    let stats = body_of(&stats);
    assert_eq!(stats["per_tool"]["connect_pins"]["errors"], 1, "{stats}");
    assert_eq!(stats["per_tool"]["connect_pins"]["uncertain"], 1, "{stats}");
}

#[tokio::test]
async fn connect_pins_can_retry_after_inspecting_an_uncertain_route_that_is_absent() {
    let (_dir, path) = fixture();
    let before = std::fs::read_to_string(&path).unwrap();
    let wires_before = sheet_wires(&path);
    test_hooks::save_after_replace(&path, before.clone());

    let (is_error, body) = call(&path, "connect_pins", pair(CLEAR)).await;
    assert!(is_error, "{body}");
    assert_connect_uncertain(&body, &path);
    // The later save replaced the route. Read the file before deciding to retry.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    let (is_error, body) = call(&path, "connect_pins", pair(CLEAR)).await;
    assert!(!is_error, "{body}");
    assert_eq!(body["outcome"]["status"], "complete", "{body}");
    assert_eq!(added_wires(&path, &wires_before), legs(&[&CLEAR_PATH]));
}

fn assert_connect_uncertain(body: &Value, path: &Path) {
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["error"]["operation"], "connect_pins", "{body}");
    assert_eq!(body["error"]["path"], path.display().to_string(), "{body}");
    assert_eq!(
        body["outcome"],
        json!({
            "status": "uncertain", "target": path.display().to_string(),
            "source": "saved_file",
            "requested": 1, "completed": 0, "failed": 1,
            "retry": {
                "safe": false, "scope": "inspect_target",
                "instruction": "reload and inspect the target before retrying; do not blindly repeat the mutation"
            }
        }),
        "{body}"
    );
}

#[tokio::test]
async fn add_schematic_connection_refuses_when_both_bends_join_another_net() {
    let (_dir, path) = fixture();
    let before = std::fs::read(&path).unwrap();
    let args = json!({ "x1": 101.6, "y1": 54.61, "x2": 127.0, "y2": 57.15 });
    let (is_error, body) = call(&path, "add_schematic_connection", args).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_names_both_obstacles(&reasons(&body));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "a refusal writes nothing"
    );
}

#[tokio::test]
async fn a_route_refuses_when_pins_cannot_be_resolved() {
    let (_dir, path) = fixture();
    // Without the embedded Device:R, no pin on the sheet can be located.
    let text = std::fs::read_to_string(&path).unwrap();
    let start = text.find("(lib_symbols").unwrap();
    let end = copperpour_sexp::writer::find_balanced_block(&text, start)
        .unwrap()
        .1;
    std::fs::write(
        &path,
        format!("{}(lib_symbols){}", &text[..start], &text[end..]),
    )
    .unwrap();
    let before = std::fs::read(&path).unwrap();

    let args = json!({ "x1": 101.6, "y1": 105.41, "x2": 127.0, "y2": 107.95 });
    let (is_error, body) = call(&path, "add_schematic_connection", args).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    // The promised wording, restated rather than read from the code under test.
    assert_eq!(
        reasons(&body),
        [
            "cannot check what the route would join: one or more placed symbols have unresolved library pin geometry"
        ]
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn batch_connect_pins_skips_only_the_blocked_route() {
    let (_dir, path) = fixture();
    let before = sheet_wires(&path);
    let connections = json!([pair(AROUND), pair(BLOCKED), pair(CLEAR), pair(SHEET)]);
    let (is_error, body) = call(
        &path,
        "batch_connect_pins",
        json!({ "connections": connections }),
    )
    .await;
    assert!(!is_error, "{body}");
    assert_eq!(body["connected_count"], 3, "{body}");
    let errors = body["errors"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{body}");
    let error = errors[0].as_str().unwrap();
    let reasons = error
        .strip_prefix("R11.2 -> R12.1: ")
        .unwrap_or_else(|| panic!("{error}"));
    assert_names_both_obstacles(&reasons.split("; ").collect::<Vec<_>>());

    assert_eq!(
        added_wires(&path, &before),
        legs(&[&AROUND_PATH, &CLEAR_PATH, &SHEET_PATH])
    );
    assert_eq!(junctions(&path), []);
}

#[tokio::test]
async fn batch_connect_pins_with_every_route_blocked_is_an_error_and_writes_nothing() {
    let (_dir, path) = fixture();
    let before = std::fs::read(&path).unwrap();
    let (is_error, body) = call(
        &path,
        "batch_connect_pins",
        json!({ "connections": [pair(BLOCKED)] }),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["connected_count"], 0, "{body}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

/// Copperpour#118: a wire tool dots only the T's its own wire forms. Each case draws a
/// wire far from the `tee` group, then R54's tap onto R51's wire. A stub that joins
/// another net is refused (#117), so the stub cases first label R51's wire `TAP`,
/// the net their tap asks for.
#[tokio::test]
async fn wire_tools_dot_only_the_tees_their_wire_forms() {
    let far = [20.32, 20.32, 30.48, 20.32];
    let cases: [(&str, Value, Value); 4] = [
        ("add_wire", wire_args(far), wire_args(TAP)),
        (
            "batch_add_wire",
            json!({ "wires": [wire_args(far)] }),
            json!({ "wires": [wire_args(TAP)] }),
        ),
        (
            "connect_to_net",
            json!({ "reference": "R21", "pin_number": "1", "net": "FAR" }),
            json!({ "pin_x": TAP[0], "pin_y": TAP[1], "net": "TAP",
                    "direction": "down", "stub_length": 12.7 }),
        ),
        (
            "batch_connect_to_net",
            json!({ "net": "FAR", "stub_length": 2.54,
                    "pins": [{ "reference": "R22", "pin_number": "2" }] }),
            json!({ "net": "TAP", "stub_length": 12.7, "direction": "down",
                    "pins": [{ "reference": "R54", "pin_number": "2" }] }),
        ),
    ];
    for (tool, far_args, tap_args) in cases {
        let (_dir, path) = fixture();
        if tool.ends_with("connect_to_net") {
            let label = json!({ "net": "TAP", "x": 195.58, "y": 156.21 });
            let (is_error, body) = call(&path, "add_schematic_net_label", label).await;
            assert!(!is_error, "{tool}: {body}");
        }
        let (is_error, body) = call(&path, tool, far_args).await;
        assert!(!is_error, "{tool}: {body}");
        assert_eq!(
            junctions(&path),
            [],
            "{tool}: a far wire dots nothing; R53.2 stays off R51's net"
        );
        let (is_error, body) = call(&path, tool, tap_args).await;
        assert!(!is_error, "{tool}: {body}");
        assert_eq!(
            junctions(&path),
            [TAP_TEE],
            "{tool}: the tap's own T is dotted, the dotless one is not"
        );
    }
}
