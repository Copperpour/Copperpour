use super::*;

// A direct handler call skips the schema gate, so the helper itself must
// refuse a non-string `layer` rather than substitute the default.
#[test]
fn a_layer_that_is_not_a_string_is_refused_not_defaulted() {
    for layer in [json!(37), json!(["F.Cu"])] {
        let error = board_layer_arg(&json!({ "layer": layer }), Some("F.SilkS")).unwrap_err();
        assert_eq!(
            crate::mcp::error::extract_error_kind(&error).as_deref(),
            Some("invalid_argument"),
            "{layer}"
        );
    }
    for absent in [json!({}), json!({ "layer": null })] {
        assert_eq!(
            board_layer_arg(&absent, Some("F.SilkS")).unwrap(),
            "F.SilkS"
        );
    }
}
