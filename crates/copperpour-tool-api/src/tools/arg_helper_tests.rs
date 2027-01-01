use super::*;
use crate::mcp::error::extract_error_kind;
use serde_json::json;

#[test]
fn require_str_missing_produces_structured_invalid_argument() {
    let args = json!({});
    let err = require_str(&args, "path").expect_err("should fail");
    assert!(err.is_error);
    assert_eq!(
        extract_error_kind(&err).as_deref(),
        Some("invalid_argument")
    );
    // The body carries the field name so clients can branch.
    let body = match &err.content[0] {
        crate::mcp::protocol::ToolContent::Text { text } => text.clone(),
        _ => panic!(),
    };
    let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["error"]["field"], "path");
}

#[test]
fn require_f64_non_number_produces_structured_invalid_argument() {
    let args = json!({ "x": "not a number" });
    let err = require_f64(&args, "x").expect_err("should fail");
    assert_eq!(
        extract_error_kind(&err).as_deref(),
        Some("invalid_argument")
    );
}

#[test]
fn require_str_present_returns_value() {
    let args = json!({ "name": "ok" });
    let v = require_str(&args, "name").expect("should parse");
    assert_eq!(v, "ok");
}
