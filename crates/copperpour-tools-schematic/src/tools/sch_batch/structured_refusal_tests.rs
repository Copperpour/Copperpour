use super::*;
use crate::mcp::{handler::McpHandler, protocol::ToolContent};
use crate::tools::{ServerConfig, ToolContext};
use serde_json::Value;
use std::sync::Arc;

fn assert_invalid_argument(text: &str, field: &str, reason: &str) {
    let body: Value = serde_json::from_str(text)
        .unwrap_or_else(|error| panic!("{field} returned unstructured text ({error}): {text}"));
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], field, "{body}");
    assert!(
        body["error"]["reason"].as_str().unwrap().contains(reason),
        "{body}"
    );
}

#[tokio::test]
async fn required_batch_arrays_report_structured_errors_from_handlers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.kicad_sch");
    let ctx = Arc::new(ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(crate::router::ToolRouter::empty()),
    ));
    let definitions = tools::<crate::tools::Standalone>();
    for (tool, field) in [
        ("batch_connect_to_net", "pins"),
        ("batch_place_components", "components"),
        ("batch_connect_pins", "connections"),
        ("batch_edit_schematic_components", "edits"),
        ("batch_delete_schematic_components", "references"),
    ] {
        let definition = definitions.iter().find(|def| def.name == tool).unwrap();
        let mut args = json!({"schematic": path});
        if tool == "batch_connect_to_net" {
            args["net"] = json!("N");
        }
        for invalid in [None, Some(json!("not an array"))] {
            if let Some(value) = invalid {
                args[field] = value;
            }
            let result = (definition.handler)(&args, ctx.clone()).await.unwrap();
            assert!(result.is_error, "{tool}: {result:?}");
            let ToolContent::Text { text } = &result.content[0] else {
                panic!("{tool} returned non-text error content");
            };
            assert_invalid_argument(text, field, "missing or not an array");
        }
    }
    assert!(!path.exists());
}

#[test]
fn non_numeric_text_thickness_reports_a_structured_error() {
    let error = schematic_text_font(&json!({"thickness": "wide"}), 1.27).unwrap_err();
    assert!(error.is_error);
    assert_invalid_argument(&error_text(&error), "thickness", "must be a number");
}

#[tokio::test]
async fn served_text_style_refusals_name_the_invalid_field_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sheet.kicad_sch");
    let before = include_bytes!(
        "../../../../copperpour-core/tests/fixtures/batch_connect_kicad10.kicad_sch"
    );
    std::fs::write(&path, before).unwrap();
    let handler = crate::test_handler(ServerConfig {
        auto_load_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap();
    for (field, value, reason) in [
        ("justify", json!("left right"), "same axis"),
        ("justify", json!("diagonal"), "unknown justify token"),
        ("thickness", json!(0), "must be a positive number"),
        ("color", json!([1.5, 0, 0]), "whole numbers"),
        ("color", json!([255, 0, 0, 2]), "alpha runs from 0 to 1"),
    ] {
        let mut args = json!({"schematic": path, "text": "note", "x": 30, "y": 114.3});
        args[field] = value;
        let result = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 741, "method": "tools/call",
                "params": {"name": "add_schematic_text", "arguments": args}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        assert_eq!(result["isError"], true, "{result}");
        assert_invalid_argument(
            result["content"][0]["text"].as_str().unwrap(),
            field,
            reason,
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

/// Serve one tool call and return `(isError, parsed body)`.
pub(super) async fn serve_tool(
    handler: &McpHandler,
    tool: &str,
    schematic: &std::path::Path,
    arguments: Value,
) -> (bool, Value) {
    let mut arguments = arguments;
    arguments["schematic"] = json!(schematic.display().to_string());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1417, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    let is_error = result["isError"] == json!(true);
    let body: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    (is_error, body)
}

/// Serve one `batch_connect_to_net` call and return its parsed body.
async fn serve_batch_connect(
    handler: &McpHandler,
    schematic: &std::path::Path,
    arguments: Value,
) -> Value {
    let (is_error, body) = serve_tool(handler, "batch_connect_to_net", schematic, arguments).await;
    assert!(is_error, "{body}");
    body
}

pub(super) async fn served_handler() -> McpHandler {
    crate::test_handler(ServerConfig {
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .unwrap()
}

fn copy_fixture(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let src = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../copperpour-core"))
        .join("tests/fixtures")
        .join(name);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sheet.kicad_sch");
    std::fs::copy(src, &path).unwrap();
    (dir, path)
}

/// #1417: a call whose every pin fails (no such component, no such pin)
/// is a typed refusal naming the batch operation and each pin's reason,
/// not the dispatch fallback `handler_error` a kindless `isError` gets.
#[tokio::test]
async fn batch_connect_to_net_with_no_resolvable_pin_is_plan_blocked() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("batch_connect_kicad10.kicad_sch");
    let before = std::fs::read(&path).unwrap();
    let body = serve_batch_connect(
        &handler,
        &path,
        json!({
            "net": "N", "pins": [
                {"reference": "U9", "pin_number": "1"},
                {"reference": "U1", "pin_number": "99"}
            ]
        }),
    )
    .await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], "batch_connect_to_net", "{body}");
    assert_eq!(body["error"]["reasons"], body["errors"], "{body}");
    assert_eq!(
        body["message"],
        json!("batch_connect_to_net connected no pin"),
        "{body}"
    );
    assert_eq!(body["added"], json!([]), "{body}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was written");
}

/// #1417: every stub blocked is the same typed refusal, with one reason
/// per pin (`#117`'s fixture), and writes nothing.
#[tokio::test]
async fn batch_connect_to_net_with_every_stub_blocked_is_plan_blocked() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("stub_obstacles_kicad10.kicad_sch");
    let before = std::fs::read(&path).unwrap();
    let body = serve_batch_connect(
        &handler,
        &path,
        json!({
            "net_name": "N2", "stub_length": 2.54, "direction": "down",
            "pins": [
                {"reference": "R1", "pin_number": "2"},
                {"reference": "R5", "pin_number": "2"}
            ]
        }),
    )
    .await;
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], "batch_connect_to_net", "{body}");
    assert_eq!(body["error"]["reasons"], body["errors"], "{body}");
    assert_eq!(body["errors"].as_array().unwrap().len(), 2, "{body}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was written");
}

/// #1417: a schematic that is not there is `file_not_found`, not
/// `handler_error`.
#[tokio::test]
async fn batch_connect_to_net_missing_schematic_is_file_not_found() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("missing.kicad_sch");
    let body = serve_batch_connect(
        &handler,
        &path,
        json!({"net": "N", "pins": [{"reference": "U1", "pin_number": "1"}]}),
    )
    .await;
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    assert_eq!(
        body["error"]["path"],
        json!(path.display().to_string()),
        "{body}"
    );
    assert_eq!(
        body["error"]["absolute_path"],
        json!(path.display().to_string()),
        "{body}"
    );
}

/// #1417: a directory given as the schematic is `invalid_argument` naming
/// the field (the `sch_analysis` carve-out), not `handler_error`.
#[tokio::test]
async fn batch_connect_to_net_directory_schematic_is_invalid_argument() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let body = serve_batch_connect(
        &handler,
        dir.path(),
        json!({"net": "N", "pins": [{"reference": "U1", "pin_number": "1"}]}),
    )
    .await;
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "schematic", "{body}");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("got a directory"),
        "{body}"
    );
}

/// #1417: a board file passed as the schematic is `malformed_file`, not a
/// misleading `plan_blocked` blaming the pins. The board is a committed
/// KiCad file, copied to a schematic name.
#[tokio::test]
async fn batch_connect_to_net_non_schematic_file_is_malformed_file() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("inner_layer_flip_front.kicad_pcb");
    let before = std::fs::read(&path).unwrap();
    let body = serve_batch_connect(
        &handler,
        &path,
        json!({"net": "N", "pins": [{"reference": "U1", "pin_number": "1"}]}),
    )
    .await;
    assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("expected a (kicad_sch ...) document"),
        "{body}"
    );
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was written");
}

/// #1417: a truncated KiCad sheet (derived from the committed fixture)
/// and a non-UTF-8 sheet are `malformed_file`, not `handler_error`, and
/// neither is modified.
#[tokio::test]
async fn batch_connect_to_net_malformed_schematic_is_malformed_file() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("batch_connect_kicad10.kicad_sch");
    let fixture = std::fs::read_to_string(&path).unwrap();

    for (label, bytes, needle) in [
        (
            "truncated",
            fixture
                .chars()
                .take(fixture.chars().count() / 2)
                .collect::<String>()
                .into_bytes(),
            "Cannot parse schematic",
        ),
        (
            "non-utf8",
            {
                let mut v = fixture.into_bytes();
                v.extend_from_slice(&[0xff, 0xfe]);
                v
            },
            "UTF-8",
        ),
    ] {
        std::fs::write(&path, &bytes).unwrap();
        let body = serve_batch_connect(
            &handler,
            &path,
            json!({"net": "N", "pins": [{"reference": "U1", "pin_number": "5"}]}),
        )
        .await;
        assert_eq!(body["error"]["kind"], "malformed_file", "{label}: {body}");
        assert_eq!(
            body["error"]["path"],
            json!(path.display().to_string()),
            "{label}: {body}"
        );
        assert!(
            body["error"]["reason"].as_str().unwrap().contains(needle),
            "{label}: {body}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "{label}: modified");
    }
}

/// #1459: a `batch_connect_pins` call whose every pair fails (no such
/// component, no such pin) is a typed `plan_blocked` refusal naming the
/// operation and each pair's reason, not the `handler_error` a kindless
/// `isError` gets through dispatch.
#[tokio::test]
async fn batch_connect_pins_with_no_resolvable_pair_is_plan_blocked() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("batch_connect_kicad10.kicad_sch");
    let before = std::fs::read(&path).unwrap();
    let (is_error, body) = serve_tool(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "U9", "pin1": "1", "ref2": "U1", "pin2": "1"},
            {"ref1": "U1", "pin1": "99", "ref2": "U1", "pin2": "1"}
        ]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(body["error"]["operation"], "batch_connect_pins", "{body}");
    assert_eq!(body["error"]["reasons"], body["errors"], "{body}");
    assert_eq!(body["errors"].as_array().unwrap().len(), 2, "{body}");
    assert_eq!(
        body["message"],
        json!("batch_connect_pins connected no pin"),
        "{body}"
    );
    assert_eq!(body["connected_count"], 0, "{body}");
    assert_eq!(body["already_connected"], json!([]), "{body}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was written");
}

/// #1459: a pair already connected, beside a pair that fails, stays a
/// non-error response listing `errors`, as before the typed refusal.
#[tokio::test]
async fn batch_connect_pins_keeps_already_connected_beside_a_failed_pair() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("pin_contact_kicad10/pin_contact.kicad_sch");
    let before = std::fs::read(&path).unwrap();
    let (is_error, body) = serve_tool(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "1"},
            {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "99"}
        ]}),
    )
    .await;
    assert!(!is_error, "{body}");
    assert!(body.get("error").is_none(), "{body}");
    assert_eq!(body["connected_count"], 0, "{body}");
    assert_eq!(
        body["already_connected"],
        json!([{"pair": "J1.1 -> R1.1", "x": 55.88, "y": 50.8}]),
        "{body}"
    );
    assert_eq!(body["errors"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was written");
}

/// #1459: no connections at all is the preserved no-op, not a refusal:
/// `errors` is empty, so the all-fail `plan_blocked` does not fire.
#[tokio::test]
async fn batch_connect_pins_with_no_connections_is_not_an_error() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("batch_connect_kicad10.kicad_sch");
    let before = std::fs::read(&path).unwrap();
    let (is_error, body) = serve_tool(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": []}),
    )
    .await;
    assert!(!is_error, "{body}");
    assert!(body.get("error").is_none(), "{body}");
    assert_eq!(body["connected_count"], 0, "{body}");
    assert_eq!(body["already_connected"], json!([]), "{body}");
    assert_eq!(body["errors"], json!([]), "{body}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "nothing was written");
}

/// #1459: a drawn pair beside a failed pair stays a non-error response
/// listing `errors`: the all-fail refusal needs `connected == 0` too.
#[tokio::test]
async fn batch_connect_pins_keeps_a_drawn_pair_beside_a_failed_pair() {
    let handler = served_handler().await;
    let (_dir, path) = copy_fixture("pin_contact_kicad10/pin_contact.kicad_sch");
    let (is_error, body) = serve_tool(
        &handler,
        "batch_connect_pins",
        &path,
        json!({"connections": [
            {"ref1": "R20", "pin1": "2", "ref2": "R21", "pin2": "2"},
            {"ref1": "J1", "pin1": "1", "ref2": "R1", "pin2": "99"}
        ]}),
    )
    .await;
    assert!(!is_error, "{body}");
    assert!(body.get("error").is_none(), "{body}");
    assert_eq!(body["connected_count"], 1, "{body}");
    assert_eq!(body["errors"].as_array().unwrap().len(), 1, "{body}");
}

/// #1459: an unreadable sheet is a typed refusal in `batch_connect_pins`,
/// `connect_to_net`, `connect_passthrough` and `add_schematic_connection`
/// — `file_not_found` for a missing sheet, `invalid_argument` naming
/// `schematic` for a directory, and `malformed_file` for a non-UTF-8,
/// truncated, or non-`(kicad_sch ...)` sheet — never `handler_error`,
/// and the sheet bytes are left alone.
#[tokio::test]
async fn connect_tools_unreadable_schematic_is_typed() {
    let handler = served_handler().await;
    // Valid arguments for each tool, so only the sheet read can refuse.
    let cases: [(&str, Value); 4] = [
        (
            "batch_connect_pins",
            json!({"connections": [{"ref1": "U1", "pin1": "1", "ref2": "U1", "pin2": "2"}]}),
        ),
        (
            "connect_to_net",
            json!({"net": "N", "reference": "U1", "pin_number": "1"}),
        ),
        (
            "connect_passthrough",
            json!({"net_name": "N", "x": 30.0, "y": 30.0}),
        ),
        (
            "add_schematic_connection",
            json!({"x1": 30.0, "y1": 30.0, "x2": 40.0, "y2": 30.0}),
        ),
    ];

    // Missing sheet: `file_not_found`, with the resolved path.
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.kicad_sch");
    for (tool, arguments) in &cases {
        let (is_error, body) = serve_tool(&handler, tool, &missing, arguments.clone()).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "file_not_found", "{tool}: {body}");
        assert_eq!(
            body["error"]["path"],
            json!(missing.display().to_string()),
            "{tool}: {body}"
        );
        assert_eq!(
            body["error"]["absolute_path"],
            json!(missing.display().to_string()),
            "{tool}: {body}"
        );
        assert!(!missing.exists(), "{tool}: created the missing sheet");
    }

    // Directory given as the schematic: `invalid_argument` on the field.
    for (tool, arguments) in &cases {
        let (is_error, body) = serve_tool(&handler, tool, dir.path(), arguments.clone()).await;
        assert!(is_error, "{tool}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{tool}: {body}");
        assert_eq!(body["error"]["field"], "schematic", "{tool}: {body}");
        assert!(
            body["error"]["reason"]
                .as_str()
                .unwrap()
                .contains("got a directory"),
            "{tool}: {body}"
        );
    }

    // A board file passed as the schematic, a truncated sheet derived
    // from the committed fixture, and a non-UTF-8 sheet derived from it:
    // `malformed_file`, and the bytes are unchanged afterwards.
    let (_dir, board) = copy_fixture("inner_layer_flip_front.kicad_pcb");
    let board_bytes = std::fs::read(&board).unwrap();
    let (_fixture_dir, sheet) = copy_fixture("batch_connect_kicad10.kicad_sch");
    let fixture = std::fs::read_to_string(&sheet).unwrap();
    let truncated = fixture
        .chars()
        .take(fixture.chars().count() / 2)
        .collect::<String>()
        .into_bytes();
    let mut non_utf8 = fixture.into_bytes();
    non_utf8.extend_from_slice(&[0xff, 0xfe]);
    for (label, bytes, needle) in [
        (
            "wrong-root",
            board_bytes,
            "expected a (kicad_sch ...) document",
        ),
        ("truncated", truncated, "Cannot parse schematic"),
        ("non-utf8", non_utf8, "UTF-8"),
    ] {
        for (tool, arguments) in &cases {
            std::fs::write(&sheet, &bytes).unwrap();
            let (is_error, body) = serve_tool(&handler, tool, &sheet, arguments.clone()).await;
            assert!(is_error, "{tool}/{label}: {body}");
            assert_eq!(
                body["error"]["kind"], "malformed_file",
                "{tool}/{label}: {body}"
            );
            assert_eq!(
                body["error"]["path"],
                json!(sheet.display().to_string()),
                "{tool}/{label}: {body}"
            );
            assert!(
                body["error"]["reason"].as_str().unwrap().contains(needle),
                "{tool}/{label}: {body}"
            );
            assert_eq!(
                std::fs::read(&sheet).unwrap(),
                bytes,
                "{tool}/{label}: modified"
            );
        }
    }
}

/// #1653: every entry refused by the placement itself — here an
/// unresolvable symbol — carries `plan_blocked` with the per-entry
/// reasons, as `batch_connect_to_net` does since #1417, not the
/// dispatch fallback `handler_error` a kindless `isError` gets. The
/// sheet keeps its project name: placement validates the instance
/// metadata's project against the file stem.
#[tokio::test]
async fn batch_place_components_with_no_placable_symbol_is_plan_blocked() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("pin_contact.kicad_sch");
    std::fs::write(
        &sheet,
        include_bytes!(
            "../../../../copperpour-core/tests/fixtures/pin_contact_kicad10/pin_contact.kicad_sch"
        ),
    )
    .unwrap();
    let before = std::fs::read(&sheet).unwrap();
    let (is_error, body) = serve_tool(
        &handler,
        "batch_place_components",
        &sheet,
        json!({"components": [
            {"lib_id": "NoSuchLibrary:Foo", "x": 100.0, "y": 100.0},
            {"lib_id": "NoSuchLibrary:Bar", "x": 110.0, "y": 100.0}
        ]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        body["error"]["operation"], "batch_place_components",
        "{body}"
    );
    assert_eq!(body["error"]["reasons"], body["errors"], "{body}");
    let failures = body["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 2, "{body}");
    assert_eq!(failures[0]["kind"], "plan_blocked", "{body}");
    assert_eq!(failures[1]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        std::fs::read(&sheet).unwrap(),
        before,
        "nothing was written"
    );
}

/// #1653: a mixed all-fail batch — one unresolvable symbol and one entry
/// holding a reserved field — is the same typed refusal, not
/// `handler_error`.
#[tokio::test]
async fn batch_place_components_with_mixed_all_fail_kinds_is_plan_blocked() {
    let handler = served_handler().await;
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("pin_contact.kicad_sch");
    std::fs::write(
        &sheet,
        include_bytes!(
            "../../../../copperpour-core/tests/fixtures/pin_contact_kicad10/pin_contact.kicad_sch"
        ),
    )
    .unwrap();
    let before = std::fs::read(&sheet).unwrap();
    let (is_error, body) = serve_tool(
        &handler,
        "batch_place_components",
        &sheet,
        json!({"components": [
            {"lib_id": "NoSuchLibrary:Foo", "x": 100.0, "y": 100.0},
            {"lib_id": "Device:R", "x": 120.0, "y": 100.0,
             "fields": {"DNP": "yes"}}
        ]}),
    )
    .await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert_eq!(
        body["error"]["operation"], "batch_place_components",
        "{body}"
    );
    assert_eq!(body["error"]["reasons"], body["errors"], "{body}");
    let failures = body["failures"].as_array().unwrap();
    assert_eq!(failures.len(), 2, "{body}");
    assert_eq!(failures[0]["kind"], "plan_blocked", "{body}");
    assert_eq!(failures[1]["kind"], "invalid_argument", "{body}");
    assert_eq!(
        std::fs::read(&sheet).unwrap(),
        before,
        "nothing was written"
    );
}
