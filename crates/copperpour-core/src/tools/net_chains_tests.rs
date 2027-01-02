//! Served cross-area tests proving schematic writers preserve KiCad 11 net chains.

use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use serde_json::{Value, json};

const SCH_FIXTURE: &str = include_str!("../../tests/fixtures/net_chains_kicad11.kicad_sch");

async fn call_served(handler: &McpHandler, name: &str, arguments: Value) -> (bool, Value) {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .expect("tools/call response")
        .result
        .expect("tools/call result");
    let is_error = response["isError"].as_bool().unwrap_or(false);
    let body: Value = serde_json::from_str(response["content"][0]["text"].as_str().unwrap())
        .expect("JSON tool payload");
    (is_error, body)
}

#[tokio::test]
async fn schematic_writers_preserve_kicad11_net_chains_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    let sch = dir.path().join("net_chains_kicad11.kicad_sch");
    std::fs::write(&sch, SCH_FIXTURE).unwrap();

    let extract_chains = |text: &str| {
        let start = text
            .find("\t(net_chain \"CHAIN_1\"")
            .expect("CHAIN_1 start");
        let end = text
            .find("\t(sheet_instances")
            .expect("sheet_instances start");
        text[start..end].to_string()
    };
    let original_chains = extract_chains(SCH_FIXTURE);

    let handler = McpHandler::new(ServerConfig {
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();

    let (is_error, before) =
        call_served(&handler, "list_net_chains", json!({ "schematic": sch })).await;
    assert!(!is_error, "{before:#}");
    assert_eq!(before["count"], 2);

    // Covers the `copperpour-schematic-editor` write path.
    let (is_error, edited) = call_served(
        &handler,
        "edit_schematic_component",
        json!({ "schematic": sch, "reference": "R1", "value": "4.7k" }),
    )
    .await;
    assert!(!is_error, "{edited:#}");

    // Covers the `copperpour-sexp::SchematicCommand` write path.
    let (is_error, added) = call_served(
        &handler,
        "add_schematic_text",
        json!({ "schematic": sch, "text": "NOTE", "x": 20.0, "y": 20.0 }),
    )
    .await;
    assert!(!is_error, "{added:#}");

    let after_text = std::fs::read_to_string(&sch).unwrap();
    // `edit_schematic_component` uses `copperpour-schematic-editor`, whose
    // `late_tags` omits `embedded_fonts`, so verify the exact `(net_chain ...)`
    // span itself survives verbatim without duplicating or dropping entries.
    assert!(
        after_text.contains(&original_chains),
        "saved schematic did not preserve net_chain blocks verbatim"
    );
    assert_eq!(after_text.matches("\t(net_chain ").count(), 2);

    let (is_error, after) =
        call_served(&handler, "list_net_chains", json!({ "schematic": sch })).await;
    assert!(!is_error, "{after:#}");
    assert_eq!(after["net_chains"], before["net_chains"]);
}
