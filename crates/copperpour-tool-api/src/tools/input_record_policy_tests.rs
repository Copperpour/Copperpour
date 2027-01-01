use super::*;
use serde_json::json;

#[test]
fn schema_policy_preserves_defaults_examples_and_explicit_maps() {
    let data = json!({"type": "object", "properties": {"user": "data"}});
    let mut schema = json!({
        "type": "object", "default": data, "examples": [data],
        "properties": {
            "value": {},
            "map": {"type": "object", "additionalProperties": true},
            "typed_map": {"type": "object", "additionalProperties": {
                "type": "object", "properties": {"x": {"type": "number"}}
            }},
            "records": {"type": "array", "items": {"oneOf": [{
                "type": "object", "properties": {"x": {"type": "number"}}
            }]}}
        }
    });
    close_input_schema(&mut schema);
    assert_eq!(schema["default"], data);
    assert_eq!(schema["examples"], json!([data]));
    assert_eq!(schema["properties"]["value"], json!({}));
    assert_eq!(schema["properties"]["map"]["additionalProperties"], true);
    assert_eq!(
        schema["properties"]["typed_map"]["additionalProperties"]["additionalProperties"],
        false
    );
    assert_eq!(
        schema["properties"]["records"]["items"]["oneOf"][0]["additionalProperties"],
        false
    );
    let sealed = schema.clone();
    close_input_schema(&mut schema);
    assert_eq!(schema, sealed, "catalogue reconstruction is idempotent");
}
