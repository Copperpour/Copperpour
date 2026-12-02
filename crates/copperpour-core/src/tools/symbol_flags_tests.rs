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
    // One space where the source line breaks (#1088).
    assert!(
        body.to_string()
            .contains("attributes on the root symbol only and a derived symbol"),
        "{body}"
    );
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
/// symbol's own; a derived symbol takes its immediate parent's
/// (`LIB_SYMBOL::Flatten`), so one derived from a derived symbol without
/// these tokens gets the defaults, from that parent (#1088).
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
    assert_eq!(info["attributes_from"], "1N4933", "{info}");
}

/// A derived parent that carries the attributes passes them on, each one it
/// omits at its default, not the root's (#1088). KiCad writes these tokens
/// for root symbols only but reads them on any symbol. This is the chain
/// KiCad 10.0.8's Update Symbols from Library was run on: it embedded 1N4934
/// with `exclude_from_sim yes`, `in_bom no`, `on_board yes` and
/// `in_pos_files no`, and 1N4933 with the root's attributes.
#[tokio::test]
async fn a_derived_parent_passes_on_its_own_attributes() {
    let (_dir, path) = library(&hand_edited_chain());
    let info = |symbol: &'static str| {
        let path = path.clone();
        async move {
            let (refused, info) = served_call(
                "get_symbol_info",
                json!({ "library_path": path, "symbol_name": symbol }),
            )
            .await;
            assert!(!refused, "{info}");
            info
        }
    };
    let leaf = info("1N4934").await;
    assert_eq!(
        leaf["attributes"],
        json!({ "exclude_from_sim": true, "in_bom": false, "on_board": true, "in_pos_files": false }),
        "{leaf}"
    );
    assert_eq!(leaf["attributes_from"], "1N4933", "{leaf}");
    let derived = info("1N4933").await;
    assert_eq!(
        derived["attributes"],
        json!({ "exclude_from_sim": false, "in_bom": true, "on_board": false, "in_pos_files": true }),
        "{derived}"
    );
    assert_eq!(derived["attributes_from"], "1N4001", "{derived}");
}

/// The KiCad-saved fixture with the chain's root `1N4001` set `(on_board no)`.
fn root_off_board() -> String {
    let root_header = "\t(symbol \"1N4001\"\n\t\t(pin_numbers\n\t\t\t(hide yes)\n\t\t)\n\t\t(pin_names\n\t\t\t(hide yes)\n\t\t)\n\t\t(exclude_from_sim no)\n\t\t(in_bom yes)\n\t\t(on_board ";
    let content = LIBRARY.replacen(
        &format!("{root_header}yes)"),
        &format!("{root_header}no)"),
        1,
    );
    assert_ne!(content, LIBRARY, "1N4001's header not found");
    content
}

/// [`root_off_board`] with `1N4933` carrying its own `exclude_from_sim yes`,
/// `in_bom no` and `in_pos_files no`: KiCad writes none of these on a
/// derived symbol, but reads them.
fn hand_edited_chain() -> String {
    let base = root_off_board();
    let middle = "\t(symbol \"1N4933\"\n\t\t(extends \"1N4001\")\n";
    let content = base.replacen(
        middle,
        &format!("{middle}\t\t(exclude_from_sim yes)\n\t\t(in_bom no)\n\t\t(in_pos_files no)\n"),
        1,
    );
    assert_ne!(content, base, "1N4933's header not found");
    content
}

/// The attributes `add_schematic_component` gives `symbol` placed from
/// `content` as library `Flags`, read from the saved sheet with the generic
/// parser; one the placed symbol omits reads as KiCad's default.
async fn placed_attributes(content: &str, symbol: &str) -> serde_json::Value {
    let dir = tempfile::tempdir().unwrap();
    let sheet = dir.path().join("dnp_kicad10.kicad_sch");
    std::fs::write(
        &sheet,
        include_str!("../../tests/fixtures/dnp_kicad10.kicad_sch"),
    )
    .unwrap();
    std::fs::write(dir.path().join("Flags.kicad_sym"), content).unwrap();
    std::fs::write(
        dir.path().join("sym-lib-table"),
        "(sym_lib_table\n  (version 7)\n  (lib (name \"Flags\") (type \"KiCad\") (uri \"${KIPRJMOD}/Flags.kicad_sym\") (options \"\") (descr \"\"))\n)\n",
    )
    .unwrap();
    let (refused, reply) = served_call(
        "add_schematic_component",
        json!({
            "schematic": sheet,
            "lib_id": format!("Flags:{symbol}"),
            "reference": "D90",
            "x": 152.4,
            "y": 152.4,
        }),
    )
    .await;
    assert!(!refused, "{reply}");
    let tree = copperpour_sexp::parse_sexp(&std::fs::read_to_string(&sheet).unwrap()).unwrap();
    let placed = tree
        .children()
        .unwrap()
        .iter()
        .find(|node| {
            node.head() == Some("symbol")
                && node.find_str("lib_id") == Some(format!("Flags:{symbol}").as_str())
        })
        .expect("the placed symbol")
        .clone();
    let mut attributes = serde_json::Map::new();
    for (flag, default) in super::SYMBOL_FLAGS {
        let value = placed
            .find(flag)
            .and_then(|node| node.get(1))
            .and_then(copperpour_sexp::SexpNode::as_str)
            .map_or(default, |value| value == "yes");
        attributes.insert(flag.to_string(), json!(value));
    }
    json!(attributes)
}

/// `add_schematic_component` places a derived symbol with the attributes
/// `get_symbol_info` reports (#1088's review): `LIB_SYMBOL::Flatten` takes
/// them from the immediate parent, each one it omits at its default, not from
/// the symbol itself or a farther ancestor. On the KiCad-saved chain with the
/// root off the board, `1N4934` takes `1N4933`'s, which KiCad writes none of,
/// so it is on the board; on the hand-edited chain `1N4933`'s own tokens give
/// way to the root's.
#[tokio::test]
async fn a_placed_derived_symbol_takes_the_attributes_get_symbol_info_reports() {
    let off_board = json!({ "exclude_from_sim": false, "in_bom": true, "on_board": false, "in_pos_files": true });
    let defaults = json!({ "exclude_from_sim": false, "in_bom": true, "on_board": true, "in_pos_files": true });
    let middle = json!({ "exclude_from_sim": true, "in_bom": false, "on_board": true, "in_pos_files": false });
    for (content, symbol, expected) in [
        (root_off_board(), "1N4933", &off_board),
        (root_off_board(), "1N4934", &defaults),
        (hand_edited_chain(), "1N4933", &off_board),
        (hand_edited_chain(), "1N4934", &middle),
    ] {
        let (_dir, path) = library(&content);
        let (refused, info) = served_call(
            "get_symbol_info",
            json!({ "library_path": path, "symbol_name": symbol }),
        )
        .await;
        assert!(!refused, "{info}");
        assert_eq!(&info["attributes"], expected, "{symbol}: {info}");
        assert_eq!(
            &placed_attributes(&content, symbol).await,
            expected,
            "{symbol} placed"
        );
    }
}

/// A parent the library lacks gives the defaults and `attributes_from: null`,
/// whatever the symbol's own tokens say (#1088's review).
#[tokio::test]
async fn a_missing_parent_gives_the_defaults_and_no_source() {
    let leaf = "\t(symbol \"1N4934\"\n\t\t(extends \"1N4933\")\n";
    let dangling = LIBRARY.replacen(
        leaf,
        "\t(symbol \"1N4934\"\n\t\t(extends \"1N4999\")\n\t\t(in_bom no)\n\t\t(on_board no)\n",
        1,
    );
    assert_ne!(dangling, LIBRARY, "1N4934's header not found");
    let (_dir, path) = library(&dangling);
    let (refused, info) = served_call(
        "get_symbol_info",
        json!({ "library_path": path, "symbol_name": "1N4934" }),
    )
    .await;
    assert!(!refused, "{info}");
    assert_eq!(
        info["attributes"],
        json!({ "exclude_from_sim": false, "in_bom": true, "on_board": true, "in_pos_files": true }),
        "{info}"
    );
    assert_eq!(
        info.get("attributes_from"),
        Some(&serde_json::Value::Null),
        "{info}"
    );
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
