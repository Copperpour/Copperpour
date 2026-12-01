//! A library symbol's exclude-from attributes (#1081) against
//! `tests/fixtures/symbol_flags_kicad10.kicad_sym`: KiCad 10.0.8's stock
//! `Device:R` and the `Diode` chain `1N4001` <- `1N4933` <- `1N4934`; see the
//! README.

use serde_json::json;

const LIBRARY: &str = include_str!("../../tests/fixtures/symbol_flags_kicad10.kicad_sym");
/// The library after `set_symbol_properties` set `R`'s `exclude_from_sim`
/// true, `in_bom` false and `in_pos_files` false; KiCad's resave leaves it
/// unchanged.
const FLAGGED: &str = include_str!("../../tests/fixtures/symbol_flags_kicad10.flagged.kicad_sym");

async fn served_call(name: &str, arguments: serde_json::Value) -> (bool, serde_json::Value) {
    let handler = crate::mcp::handler::McpHandler::new(crate::tools::ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-test-1081.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 1081,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = reply.result.expect("tools/call returned a JSON-RPC result");
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let parsed = serde_json::from_str::<serde_json::Value>(text).unwrap_or(json!({ "text": text }));
    (is_error, parsed)
}

fn library(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Flags.kicad_sym");
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

async fn set(
    path: &std::path::Path,
    symbol: &str,
    extra: serde_json::Value,
) -> (bool, serde_json::Value) {
    let mut args = json!({ "library_path": path, "symbol_name": symbol });
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    served_call("set_symbol_properties", args).await
}

/// Each attribute is written over its token in place, as KiCad writes it,
/// and the reply gives each one's previous and current value; setting the
/// value a symbol has changes nothing.
#[tokio::test]
async fn attributes_are_written_as_kicad_writes_them() {
    let (_dir, path) = library(LIBRARY);
    let (refused, body) = set(
        &path,
        "R",
        json!({ "exclude_from_sim": true, "in_bom": false, "on_board": true, "in_pos_files": false }),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), FLAGGED);
    assert_eq!(
        body["attributes"],
        json!({
            "exclude_from_sim": { "previous": false, "current": true },
            "in_bom": { "previous": true, "current": false },
            "on_board": { "previous": true, "current": true },
            "in_pos_files": { "previous": true, "current": false }
        }),
        "{body}"
    );

    let (refused, body) = set(&path, "R", json!({ "in_bom": false })).await;
    assert!(!refused, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), FLAGGED);
}

/// A symbol whose file omits an attribute (an older library) gets the token
/// where KiCad writes it: after the ones before it, before the rest of the
/// header; the omitted one reads as KiCad's default.
#[tokio::test]
async fn an_omitted_attribute_is_inserted_where_kicad_writes_it() {
    let start = LIBRARY.find("\t(symbol \"R\"").unwrap();
    let omitted = format!(
        "{}{}",
        &LIBRARY[..start],
        LIBRARY[start..].replacen("\t\t(in_pos_files yes)\n", "", 1)
    );
    let (_dir, path) = library(&omitted);
    let (refused, body) = set(
        &path,
        "R",
        json!({ "exclude_from_sim": true, "in_bom": false, "in_pos_files": false }),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(
        body["attributes"]["in_pos_files"]["previous"], true,
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), FLAGGED);

    // A KiCad 6 header on one line takes the token inline.
    let inline = omitted.replacen(
        "\t(symbol \"R\"\n\t\t(pin_numbers\n\t\t\t(hide yes)\n\t\t)\n\t\t(pin_names\n\t\t\t(offset 0)\n\t\t)\n\t\t(exclude_from_sim no)\n\t\t(in_bom yes)\n\t\t(on_board yes)\n\t\t(duplicate_pin_numbers_are_jumpers no)\n",
        "\t(symbol \"R\" (pin_numbers (hide yes)) (pin_names (offset 0)) (exclude_from_sim no) (in_bom yes) (on_board yes) (duplicate_pin_numbers_are_jumpers no)\n",
        1,
    );
    assert_ne!(inline, omitted, "R's header not found");
    let (_dir, path) = library(&inline);
    let (refused, body) = set(&path, "R", json!({ "in_pos_files": false })).await;
    assert!(!refused, "{body}");
    assert!(
        std::fs::read_to_string(&path)
            .unwrap()
            .contains("(on_board yes) (in_pos_files no) (duplicate_pin_numbers_are_jumpers no)\n"),
        "{}",
        std::fs::read_to_string(&path).unwrap()
    );
}

/// A derived symbol has no attributes of its own in KiCad's file: setting
/// one is refused, naming its parent, and nothing is written.
#[tokio::test]
async fn a_derived_symbol_is_refused() {
    let (_dir, path) = library(LIBRARY);
    let (refused, body) = set(&path, "1N4933", json!({ "in_pos_files": false })).await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["field"], "in_pos_files", "{body}");
    assert!(body.to_string().contains("extends '1N4001'"), "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), LIBRARY);

    let (refused, body) = set(&path, "R", json!({ "in_bom": "no" })).await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["field"], "in_bom", "{body}");
}

/// create_symbol writes the attributes asked for, nothing excluded otherwise.
#[tokio::test]
async fn create_symbol_writes_the_attributes() {
    let (_dir, path) = library(LIBRARY);
    let (refused, body) = served_call(
        "create_symbol",
        json!({
            "library_path": path, "name": "LOGO", "reference_prefix": "G",
            "pins": [], "in_bom": false, "in_pos_files": false
        }),
    )
    .await;
    assert!(!refused, "{body}");
    let (refused, info) = served_call(
        "get_symbol_info",
        json!({ "library_path": path, "symbol_name": "LOGO" }),
    )
    .await;
    assert!(!refused, "{info}");
    assert_eq!(
        info["attributes"],
        json!({ "exclude_from_sim": false, "in_bom": false, "on_board": true, "in_pos_files": false }),
        "{info}"
    );
}

/// get_symbol_info reports the attributes a placement takes: a root
/// symbol's own; a symbol derived from a root takes the root's; one derived
/// from a derived symbol gets the defaults (`LIB_SYMBOL::Flatten`).
#[tokio::test]
async fn get_symbol_info_reports_the_attributes_a_placement_takes() {
    let (_dir, path) = library(FLAGGED);
    let flagged = json!({ "exclude_from_sim": true, "in_bom": false, "on_board": true, "in_pos_files": false });
    let (_, info) = served_call(
        "get_symbol_info",
        json!({ "library_path": path, "symbol_name": "R" }),
    )
    .await;
    assert_eq!(info["attributes"], flagged, "{info}");
    assert!(info.get("attributes_from").is_none(), "{info}");

    let base = FLAGGED.replacen(
        "\t(symbol \"1N4001\"\n\t\t(pin_numbers\n\t\t\t(hide yes)\n\t\t)\n\t\t(pin_names\n\t\t\t(hide yes)\n\t\t)\n\t\t(exclude_from_sim no)\n\t\t(in_bom yes)",
        "\t(symbol \"1N4001\"\n\t\t(pin_numbers\n\t\t\t(hide yes)\n\t\t)\n\t\t(pin_names\n\t\t\t(hide yes)\n\t\t)\n\t\t(exclude_from_sim no)\n\t\t(in_bom no)",
        1,
    );
    assert_ne!(base, FLAGGED, "1N4001's header not found");
    let (_dir, path) = library(&base);
    let (_, info) = served_call(
        "get_symbol_info",
        json!({ "library_path": path, "symbol_name": "1N4933" }),
    )
    .await;
    assert_eq!(info["attributes"]["in_bom"], false, "{info}");
    assert_eq!(info["attributes_from"], "1N4001", "{info}");
    let (_, info) = served_call(
        "get_symbol_info",
        json!({ "library_path": path, "symbol_name": "1N4934" }),
    )
    .await;
    assert_eq!(info["attributes"]["in_bom"], true, "{info}");
    assert_eq!(info["attributes_from"], json!(null), "{info}");
}

/// The readback names an attribute the written file does not hold.
#[test]
fn the_readback_names_an_attribute_the_file_does_not_hold() {
    let fields = super::SymbolFields {
        flags: vec![("in_bom", false)],
        ..Default::default()
    };
    let mismatch = super::readback_mismatch(LIBRARY, LIBRARY, "R", &fields);
    assert!(
        mismatch
            .as_deref()
            .is_some_and(|reason| reason.contains("in_bom")),
        "{mismatch:?}"
    );
    assert_eq!(
        super::readback_mismatch(FLAGGED, LIBRARY, "R", &fields),
        None
    );
}

/// An attribute that is not a boolean is refused by the handler's own
/// parsing too, not only by the schema.
#[test]
fn an_attribute_that_is_not_a_boolean_is_refused() {
    let error = super::parse_symbol_fields(&json!({ "in_pos_files": "no" }))
        .expect_err("a string attribute is refused");
    let text = serde_json::to_string(&error).unwrap();
    assert!(text.contains("in_pos_files"), "{text}");
}
