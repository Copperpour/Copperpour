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
    let ctx = Arc::new(ToolContext::new(
        ServerConfig::default(),
        Arc::new(crate::router::ToolRouter::new()),
    ));
    let definitions = tools();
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
    let before = include_bytes!("../../../tests/fixtures/batch_connect_kicad10.kicad_sch");
    std::fs::write(&path, before).unwrap();
    let handler = McpHandler::new(ServerConfig {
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
