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

/// Serve one `batch_connect_to_net` call and return its parsed body.
async fn serve_batch_connect(
    handler: &McpHandler,
    schematic: &std::path::Path,
    arguments: Value,
) -> Value {
    let mut arguments = arguments;
    arguments["schematic"] = json!(schematic.display().to_string());
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1417, "method": "tools/call",
            "params": { "name": "batch_connect_to_net", "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    let result = response.result.expect("successful JSON-RPC response");
    assert_eq!(result["isError"], true, "{result}");
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

async fn served_handler() -> McpHandler {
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
