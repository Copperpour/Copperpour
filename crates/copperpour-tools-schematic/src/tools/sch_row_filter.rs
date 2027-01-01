//! The row filters `list_schematic_components` and `export_netlist_summary` share.

use super::{invalid_arg, is_power_symbol_reference, opt_bool_flag, opt_str_list};
use crate::mcp::protocol::CallToolResult;
use serde_json::{Value, json};

pub(crate) fn include_power_schema() -> Value {
    json!({
        "type": "boolean",
        "default": true,
        "description": "false leaves out power symbols and flags (references starting with #)"
    })
}

pub(crate) fn references_schema() -> Value {
    json!({
        "type": "array",
        "items": { "type": "string", "minLength": 1 },
        "minItems": 1,
        "uniqueItems": true,
        "description": "Only these symbols, by the reference saved on this sheet, e.g. [\"U1\", \"C3\"]. A reference several symbols or units share lists each of them."
    })
}

/// The rows `include_power` and `references` leave, in sheet order, or the
/// refusal naming the references no row has.
pub(crate) fn listed_rows<T>(
    args: &Value,
    mut rows: Vec<T>,
    reference_of: impl Fn(&T) -> &str,
) -> Result<Vec<T>, CallToolResult> {
    let include_power = opt_bool_flag(args, "include_power")?.unwrap_or(true);
    if let Some(references) = opt_str_list(args, "references")? {
        let missing: Vec<&str> = references
            .iter()
            .map(String::as_str)
            .filter(|reference| !rows.iter().any(|row| reference_of(row) == *reference))
            .collect();
        if !missing.is_empty() {
            return Err(invalid_arg(
                "references",
                format!("not on this sheet: {}", missing.join(", ")),
            ));
        }
        rows.retain(|row| references.iter().any(|held| held == reference_of(row)));
    }
    rows.retain(|row| include_power || !is_power_symbol_reference(reference_of(row)));
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use crate::tools::ServerConfig;
    use serde_json::{Value, json};

    const ECC83: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../copperpour-core/tests/fixtures/ecc83_multiunit.kicad_sch"
    );
    /// Each tool with the key of its count.
    const TOOLS: [(&str, &str); 2] = [
        ("list_schematic_components", "count"),
        ("export_netlist_summary", "component_count"),
    ];

    /// A served `tools/call` on the fixture: whether it failed, and its body.
    async fn call(tool: &str, mut arguments: Value) -> (bool, Value) {
        arguments["schematic"] = json!(ECC83);
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let body = serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        (response["isError"] == true, body)
    }

    async fn listed(tool: &str, arguments: Value) -> Value {
        let (is_error, body) = call(tool, arguments).await;
        assert!(!is_error, "{body}");
        body
    }

    fn references_of(body: &Value) -> Vec<&str> {
        body["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["reference"].as_str().unwrap())
            .collect()
    }

    /// The rows left are the unfiltered answer's own, pins and nets included.
    #[tokio::test]
    async fn include_power_false_drops_only_the_power_rows() {
        for (tool, count) in TOOLS {
            let mut expected = listed(tool, json!({})).await;
            assert_eq!(expected[count], 26, "{expected}");
            let rows = expected["components"].as_array_mut().unwrap();
            rows.retain(|row| !row["reference"].as_str().unwrap().starts_with('#'));
            expected[count] = json!(17);

            let body = listed(tool, json!({ "include_power": false })).await;
            assert_eq!(body, expected);
            assert_eq!(
                references_of(&body),
                [
                    "R1", "R2", "R4", "R3", "C2", "P1", "P2", "P3", "C1", "P4", "U1", "U1", "U1",
                    "P5", "P6", "P7", "P8"
                ]
            );
        }
    }

    /// U1 is placed as three units. With `include_power: false` a named power
    /// symbol is on the sheet, so it is not refused, but not listed either.
    #[tokio::test]
    async fn references_list_every_unit_and_both_filters_apply() {
        for (tool, count) in TOOLS {
            let mut arguments = json!({ "references": ["U1", "#PWR01", "C1"] });
            let body = listed(tool, arguments.clone()).await;
            assert_eq!(references_of(&body), ["C1", "#PWR01", "U1", "U1", "U1"]);
            assert_eq!(body[count], 5, "{body}");

            arguments["include_power"] = json!(false);
            let body = listed(tool, arguments).await;
            assert_eq!(references_of(&body), ["C1", "U1", "U1", "U1"]);
            assert_eq!(body[count], 4, "{body}");
        }
    }

    #[tokio::test]
    async fn references_not_on_the_sheet_are_refused() {
        for (tool, _) in TOOLS {
            let (is_error, body) = call(tool, json!({ "references": ["R1", "r1", "R99"] })).await;
            assert!(is_error, "{body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "references", "{body}");
            assert_eq!(body["error"]["reason"], "not on this sheet: r1, R99");
        }
    }
}
