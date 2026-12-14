use super::*;
use crate::tools::{ServerConfig, ToolContext};
use std::io::Write;
use std::sync::Arc;

/// A `power:GND` symbol dropped straight onto R1's pin 2 — no wire between
/// them, which is how KiCad itself draws a decoupling ground. Pin 1 is
/// genuinely unconnected.
const SCH: &str =
    include_str!("../../../../copperpour-core/tests/fixtures/power_symbol_on_pin.kicad_sch");

/// The regression: the graph knew only labels, so a pin whose entire
/// connection is a power symbol was reported unconnected.
#[tokio::test]
async fn a_pin_under_a_power_symbol_is_connected() {
    let mut f = tempfile::NamedTempFile::with_suffix(".kicad_sch").unwrap();
    f.write_all(SCH.as_bytes()).unwrap();
    f.flush().unwrap();

    let ctx = ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(crate::router::ToolRouter::empty()),
    );
    let result = handle_validate_component_connections(
        &json!({ "schematic": f.path().to_str().unwrap() }),
        &ctx,
    )
    .await
    .unwrap();
    let crate::mcp::protocol::ToolContent::Text { text } = &result.content[0] else {
        panic!("expected text content");
    };
    let s: serde_json::Value = serde_json::from_str(text).unwrap();

    let unconnected: Vec<(&str, &str)> = s["unconnected_pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["reference"].as_str().unwrap(), p["pin"].as_str().unwrap()))
        .collect();
    assert_eq!(unconnected, vec![("R1", "1")], "only pin 1 floats: {s}");
}
