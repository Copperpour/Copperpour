//! `get_symbol_info` reports each field under the name KiCad reads for it,
//! a private one included (#1295).

use super::*;
use crate::router::ToolRouter;
use crate::tools::{ServerConfig, ToolContext};
use std::sync::Arc;

// KiCad 10.0.8's stock `Device:Crystal_GND24`, resaved unchanged by
// kicad-cli; provenance in tests/fixtures/symbol_info_private_kicad10.README.md.
const LIBRARY: &str =
    include_str!("../../../copperpour-core/tests/fixtures/symbol_info_private_kicad10.kicad_sym");

async fn info(library: &str, symbol: &str) -> serde_json::Value {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Crystals.kicad_sym");
    std::fs::write(&path, library).unwrap();
    let ctx = ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(ToolRouter::<crate::tools::Standalone>::empty()),
    );
    let result = handle_get_symbol_info(
        &json!({ "library_path": path, "symbol_name": symbol }),
        &ctx,
    )
    .await
    .unwrap();
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    assert!(!result.is_error, "{text}");
    serde_json::from_str(&text).unwrap()
}

/// The stock symbol's private fields `KLC_S3.3` and `KLC_S4.1` are reported
/// under their own names with their own texts, as KiCad reads them after the
/// `private` keyword (`SCH_IO_KICAD_SEXPR_PARSER::parseProperty`), and no field
/// is named `private`. A field whose quoted name is `"private"` is a field of
/// that name: KiCad reads a quoted string as a name, never as the keyword.
#[tokio::test]
async fn a_private_field_is_reported_under_its_own_name() {
    assert_eq!(LIBRARY.matches("(property private ").count(), 2);
    let body = info(LIBRARY, "Crystal_GND24").await;
    let properties = body["properties"].as_object().expect("properties");
    let names: Vec<&str> = properties.keys().map(String::as_str).collect();
    let mut expected = vec![
        "Reference",
        "Value",
        "Footprint",
        "Datasheet",
        "Description",
        "KLC_S3.3",
        "KLC_S4.1",
        "ki_keywords",
        "ki_fp_filters",
    ];
    let mut sorted = names.clone();
    sorted.sort_unstable();
    expected.sort_unstable();
    assert_eq!(sorted, expected, "{body}");
    assert_eq!(
        properties["KLC_S3.3"],
        "The rectangle is not a symbol body but a graphical element"
    );
    assert_eq!(
        properties["KLC_S4.1"],
        "Some pins are on 50mil grid to make the symbol small"
    );

    let quoted = LIBRARY.replacen("(property \"ki_keywords\"", "(property \"private\"", 1);
    assert_ne!(quoted, LIBRARY);
    let body = info(&quoted, "Crystal_GND24").await;
    assert_eq!(
        body["properties"]["private"], "quartz ceramic resonator oscillator",
        "{body}"
    );
    assert_eq!(
        body["properties"]["KLC_S4.1"],
        "Some pins are on 50mil grid to make the symbol small"
    );
}
