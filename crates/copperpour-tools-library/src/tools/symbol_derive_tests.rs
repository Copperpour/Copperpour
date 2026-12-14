//! `derive_symbol` (#834) against `tests/fixtures/derive_symbol_kicad10.kicad_sym`
//! (KiCad 10.0.8's stock `Device:D_Schottky` with a footprint, datasheet and two
//! custom fields, and stock `power:GND`); see its README.

use super::*;
use crate::router::ToolRouter;
use crate::test_support::{served_tool, spelled};
use crate::tools::ServerConfig;
use std::sync::Arc;

const LIBRARY: &str =
    include_str!("../../../copperpour-core/tests/fixtures/derive_symbol_kicad10.kicad_sym");
/// KiCad's `sym upgrade --force` of the library after the four derives of
/// `four_derives_are_written_as_kicad_saves_them`.
const DERIVED: &str =
    include_str!("../../../copperpour-core/tests/fixtures/derive_symbol_kicad10.derived.kicad_sym");

fn ctx() -> ToolContext {
    ToolContext::new(
        ServerConfig {
            kicad_cli: String::new(),
            kicad_binary: String::new(),
            ipc_address: String::new(),
            project_dir: None,
            jlcpcb_db_path: None,
            auto_load_toolsets: false,
            eager_toolsets: false,
        },
        Arc::new(ToolRouter::<crate::tools::Standalone>::empty()),
    )
}

fn library() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Parts.kicad_sym");
    std::fs::write(&path, LIBRARY).unwrap();
    (dir, path)
}

async fn derive(path: &std::path::Path, mut args: serde_json::Value) -> (bool, serde_json::Value) {
    args["library_path"] = json!(path);
    let result = handle_derive_symbol(&args, &ctx()).await.unwrap();
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    (
        result.is_error,
        serde_json::from_str(&text).unwrap_or(json!({ "text": text })),
    )
}

/// A plain derive, one keeping the footprint and the user fields with new
/// values, one from a power symbol and one from a derived symbol: the file
/// is what KiCad 10.0.8 saves after loading it, byte for byte, so each symbol
/// sits where KiCad's order puts it and carries what KiCad writes for it
/// (including the parent's keywords and footprint filters).
#[tokio::test]
async fn four_derives_are_written_as_kicad_saves_them() {
    let (_dir, path) = library();
    for args in [
        json!({"parent": "D_Schottky", "name": "BAT54J"}),
        json!({"parent": "D_Schottky", "name": "BAT54C", "keep_footprint": true,
               "transfer_user_fields": true, "keep_user_field_content": true,
               "value": "BAT54C", "fields": {"MPN": "BAT54C"}}),
        json!({"parent": "GND", "name": "GND_ISO"}),
        json!({"parent": "BAT54J", "name": "AAA"}),
    ] {
        let (refused, body) = derive(&path, args.clone()).await;
        assert!(!refused, "{args}: {body}");
    }
    assert_eq!(
        std::fs::read_to_string(&path)
            .unwrap()
            .replace("\r\n", "\n"),
        DERIVED
    );
}

/// The dialog's rules for the copied fields, as the answer's properties show them.
#[tokio::test]
async fn the_copied_fields_follow_kicads_dialog() {
    let (_dir, path) = library();
    let (refused, plain) = derive(&path, json!({"parent": "D_Schottky", "name": "P1"})).await;
    assert!(!refused, "{plain}");
    assert_eq!(plain["properties"]["Value"], "D_Schottky", "{plain}");
    assert_eq!(plain["properties"]["Footprint"], "", "{plain}");
    assert_eq!(plain["properties"]["Datasheet"], "", "{plain}");
    assert!(plain["properties"].get("MPN").is_none(), "{plain}");

    let (refused, kept) = derive(
        &path,
        json!({"parent": "D_Schottky", "name": "P2", "keep_footprint": true,
               "keep_datasheet": true, "transfer_user_fields": true}),
    )
    .await;
    assert!(!refused, "{kept}");
    assert_eq!(
        kept["properties"]["Footprint"], "Diode_SMD:D_SOD-323",
        "{kept}"
    );
    assert_eq!(
        kept["properties"]["Datasheet"], "https://example.com/bat54.pdf",
        "{kept}"
    );
    assert_eq!(kept["properties"]["MPN"], "", "{kept}");
    assert_eq!(kept["properties"]["Manufacturer"], "", "{kept}");

    let (refused, power) = derive(&path, json!({"parent": "GND", "name": "GND_ISO"})).await;
    assert!(!refused, "{power}");
    assert_eq!(power["properties"]["Value"], "GND_ISO", "{power}");
}

/// `reference_prefix`, `value` and `datasheet` are set after the dialog's
/// rules, as an edit in the Symbol Properties dialog after creating it would
/// set them: they win over the copied Value and over `keep_datasheet`, and
/// `changes` lists them.
#[tokio::test]
async fn reference_value_and_datasheet_are_set_on_the_new_symbol() {
    let (_dir, path) = library();
    let (refused, body) = derive(
        &path,
        json!({"parent": "D_Schottky", "name": "BAT54W", "keep_datasheet": true,
               "reference_prefix": "DS", "value": "BAT54W",
               "datasheet": "https://example.com/bat54w.pdf"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Reference"], "DS", "{body}");
    assert_eq!(body["properties"]["Value"], "BAT54W", "{body}");
    assert_eq!(
        body["properties"]["Datasheet"], "https://example.com/bat54w.pdf",
        "{body}"
    );
    for (field, previous) in [
        ("Reference", "D"),
        ("Value", "D_Schottky"),
        ("Datasheet", "https://example.com/bat54.pdf"),
    ] {
        assert_eq!(
            body["changes"][field]["previous"], previous,
            "{field}: {body}"
        );
    }

    // '~' is KiCad's "no datasheet", written empty, as set_symbol_properties writes it.
    let (refused, body) = derive(
        &path,
        json!({"parent": "D_Schottky", "name": "BAT54X", "keep_datasheet": true,
               "datasheet": "~"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Datasheet"], "", "{body}");
}

/// A parent whose chain of `(extends …)` loops, through another symbol or to
/// itself, is refused by name before writing (#834): KiCad's
/// `LIB_SYMBOL::GetRootSymbol` stops at the cycle, so there is no root to
/// draw from.
#[tokio::test]
async fn a_parent_whose_chain_loops_is_refused() {
    let header = |name: &str| format!("\t(symbol \"{name}\"\n");
    let extends =
        |name: &str, parent: &str| format!("{}\t\t(extends \"{parent}\")\n", header(name));
    assert_eq!(LIBRARY.matches(&header("D_Schottky")).count(), 1);
    assert_eq!(LIBRARY.matches(&header("GND")).count(), 1);
    let through_gnd = LIBRARY
        .replace(&header("D_Schottky"), &extends("D_Schottky", "GND"))
        .replace(&header("GND"), &extends("GND", "D_Schottky"));
    let to_itself = LIBRARY.replace(&header("D_Schottky"), &extends("D_Schottky", "D_Schottky"));
    // `G{slash}1` and `G/1` are one symbol (#1304).
    let through_spelling = spelled(
        &LIBRARY
            .replace(&header("D_Schottky"), &extends("D_Schottky", "G/1"))
            .replace(&header("GND"), &extends("GND", "D_Schottky")),
        "GND",
        "G{slash}1",
    );
    for (source, cycle) in [
        (through_gnd, "D_Schottky -> GND -> D_Schottky"),
        (to_itself, "D_Schottky -> D_Schottky"),
        (through_spelling, "D_Schottky -> G/1 -> D_Schottky"),
    ] {
        let (_dir, path) = library();
        std::fs::write(&path, &source).unwrap();
        let args = json!({"library_path": path, "parent": "D_Schottky", "name": "X1"});
        let (refused, body, captured) = served_tool("derive_symbol", args).await;
        assert!(refused, "{body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "parent", "{body}");
        assert!(body.to_string().contains(cycle), "{body}");
        assert_eq!(captured, 0, "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }
}

/// A taken name, a missing parent and a non-boolean option are refused, and
/// the library is left as it was.
#[tokio::test]
async fn bad_requests_are_refused_before_writing() {
    let (_dir, path) = library();
    for (args, field) in [
        (json!({"parent": "D_Schottky", "name": "GND"}), "name"),
        (json!({"parent": "Missing", "name": "X1"}), "parent"),
        (
            json!({"parent": "D_Schottky", "name": "X1", "keep_footprint": "yes"}),
            "keep_footprint",
        ),
        (json!({"parent": "D_Schottky", "name": " X1"}), "name"),
        (
            json!({"parent": "D_Schottky", "name": "X1", "reference_prefix": "1?"}),
            "reference_prefix",
        ),
        (
            json!({"parent": "D_Schottky", "name": "X1", "value": 5}),
            "value",
        ),
    ] {
        let (refused, body) = derive(&path, args.clone()).await;
        assert!(refused, "{args}: {body}");
        assert_eq!(body["error"]["field"], field, "{args}: {body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), LIBRARY, "{args}");
    }
}

/// KiCad reads `{slash}` as '/' in a symbol's name and in its `(extends …)`
/// (`SCH_IO_KICAD_SEXPR_PARSER::parseLibSymbol`), so `D{slash}1` and `D/1`
/// name one symbol (#1304). Through `tools/call`, with no issue report, a
/// name the library has in the other spelling is refused, naming the stored
/// spelling, as are a missing
/// parent and a parent the library holds in both spellings. A parent written
/// the other way is found, either way round, and extended as the library
/// writes it.
#[tokio::test]
async fn kicads_slash_escape_names_the_same_symbol() {
    let (start, end) = symbol_block(LIBRARY, "D_Schottky").unwrap();
    let both = format!(
        "{}\n\t{}",
        &LIBRARY[..end],
        spelled(&LIBRARY[start..], "D_Schottky", "D/1")
    );
    let both = spelled(&both, "D_Schottky", "D{slash}1");
    for (source, args, kind, field, diagnostic) in [
        (
            spelled(LIBRARY, "D_Schottky", "D{slash}1"),
            json!({"parent": "GND", "name": "D/1"}),
            "invalid_argument",
            json!("name"),
            "the library already has a symbol named 'D/1' (stored as 'D{slash}1')",
        ),
        (
            spelled(LIBRARY, "D_Schottky", "D/1"),
            json!({"parent": "GND", "name": "D{slash}1"}),
            "invalid_argument",
            json!("name"),
            "the library already has a symbol named 'D{slash}1' (stored as 'D/1')",
        ),
        (
            LIBRARY.to_string(),
            json!({"parent": "D_Schottky", "name": "GND"}),
            "invalid_argument",
            json!("name"),
            "the library already has a symbol named 'GND'",
        ),
        (
            LIBRARY.to_string(),
            json!({"parent": "Missing", "name": "X1"}),
            "invalid_argument",
            json!("parent"),
            "no symbol named 'Missing' in the library",
        ),
        (
            both,
            json!({"parent": "D/1", "name": "X1"}),
            "ambiguous_target",
            json!(null),
            "defines 2 symbols named 'D/1'",
        ),
    ] {
        let (_dir, path) = library();
        std::fs::write(&path, &source).unwrap();
        let mut args = args;
        args["library_path"] = json!(path);
        let (refused, body, captured) = served_tool("derive_symbol", args).await;
        assert!(refused, "{body}");
        assert_eq!(body["error"]["kind"], kind, "{body}");
        assert_eq!(body["error"]["field"], field, "{body}");
        if kind == "invalid_argument" {
            assert_eq!(body["error"]["reason"], diagnostic, "{body}");
        } else {
            assert!(body.to_string().contains(diagnostic), "{body}");
        }
        assert_eq!(captured, 0, "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    }

    for (stored, other) in [("D{slash}1", "D/1"), ("D/1", "D{slash}1")] {
        let (_dir, path) = library();
        std::fs::write(&path, spelled(LIBRARY, "D_Schottky", stored)).unwrap();
        let (refused, body) = derive(&path, json!({"parent": other, "name": "X1"})).await;
        assert!(!refused, "{other}: {body}");
        assert_eq!(body["parent"], stored, "{body}");
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains(&format!("(extends \"{stored}\")")),
            "{written}"
        );
    }
}

/// KiCad saves by inheritance depth, then by the name as it reads it
/// (`SCH_IO_KICAD_SEXPR_LIB_CACHE::Save`, #1359): `BAT54C` stored as
/// `BAT54{slash}C` reads `BAT54/C`, which sorts before `BAT54A`, so the new
/// `BAT54A` goes after it, and a new `BAT54{slash}D`, read `BAT54/D`, goes
/// between it and `BAT54J`.
#[tokio::test]
async fn the_save_order_reads_names_as_kicad_does() {
    for name in ["BAT54A", "BAT54{slash}D"] {
        let (_dir, path) = library();
        std::fs::write(&path, spelled(DERIVED, "BAT54C", "BAT54{slash}C")).unwrap();
        let (refused, body) = derive(&path, json!({"parent": "D_Schottky", "name": name})).await;
        assert!(!refused, "{body}");
        let written = std::fs::read_to_string(&path).unwrap();
        let names: Vec<String> = entries(&written).into_iter().map(|e| e.name).collect();
        let expected = [
            "D_Schottky",
            "GND",
            "BAT54{slash}C",
            name,
            "BAT54J",
            "GND_ISO",
            "AAA",
        ];
        assert_eq!(names, expected, "{written}");
    }
}

/// A chain whose `(extends …)` names its parent in the other spelling is
/// followed as KiCad links it (#1304). `AAA` extends `B/1`, stored as
/// `B{slash}1`, which extends `D_Schottky`: a symbol derived from `AAA` shows
/// `D_Schottky`'s two pins and three lines, and, as `AAA` has none of its
/// own, `B{slash}1`'s keywords. `GND_ISO` extends `G/1`, stored as
/// `G{slash}1`, the power symbol `GND`, and takes its attributes: a symbol
/// derived from `GND_ISO` is a power symbol, and as `A0`, of depth 2, goes
/// before `AAA`, of depth 2 too, in KiCad's save order.
#[tokio::test]
async fn a_chain_through_the_other_spelling_is_followed() {
    let mut source = spelled(DERIVED, "BAT54J", "B{slash}1")
        .replace("(extends \"BAT54J\")", "(extends \"B/1\")");
    source = spelled(&source, "GND", "G{slash}1").replace("(extends \"GND\")", "(extends \"G/1\")");
    // GND's is the last of the two `in_bom`, AAA's the last keywords.
    let at = source.rfind("(in_bom yes)").unwrap();
    source.replace_range(at..at + "(in_bom yes)".len(), "(in_bom no)");
    let keywords = "(property \"ki_keywords\" \"diode Schottky\"";
    let at = source.rfind(keywords).unwrap();
    source.replace_range(at..at + keywords.len(), "(property \"ki_keywords\" \"\"");
    let (_dir, path) = library();
    std::fs::write(&path, &source).unwrap();

    let (refused, body) = derive(&path, json!({"parent": "AAA", "name": "Y1"})).await;
    assert!(!refused, "{body}");
    let pins: Vec<_> = body["pins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|pin| pin["number"].as_str().unwrap())
        .collect();
    assert_eq!(pins, ["1", "2"], "{body}");
    assert_eq!(body["graphics"].as_array().map(Vec::len), Some(3), "{body}");
    assert_eq!(
        body["properties"]["ki_keywords"], "diode Schottky",
        "{body}"
    );

    let (refused, body) = derive(&path, json!({"parent": "GND_ISO", "name": "A0"})).await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Value"], "A0", "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    let at = |name: &str| written.find(&format!("(symbol \"{name}\"")).unwrap();
    assert!(at("A0") < at("AAA"), "{written}");
    let root = copperpour_sexp::parse_sexp(&written).unwrap();
    let iso = root
        .find_all("symbol")
        .into_iter()
        .find(|symbol| symbol.get(1).and_then(|name| name.as_str()) == Some("GND_ISO"))
        .unwrap();
    let iso = crate::tools::library::symbol_info(&written, &root, iso, "GND_ISO");
    assert_eq!(iso["attributes"]["in_bom"], false, "{iso}");
}

/// A symbol that extends itself in the other spelling ends its chain there,
/// as KiCad's `GetSafeRootSymbol` stops at a cycle (#1304): `BAT54J` extends
/// `D/1`, stored as `D{slash}1`, which extends `D/1`, so its info lists
/// `D{slash}1`'s two pins instead of following the chain forever.
#[test]
fn a_chain_ends_at_a_symbol_extending_itself_in_the_other_spelling() {
    let source = spelled(DERIVED, "D_Schottky", "D{slash}1")
        .replace("(extends \"D_Schottky\")", "(extends \"D/1\")")
        .replacen(
            "(symbol \"D{slash}1\"\n",
            "(symbol \"D{slash}1\"\n\t\t(extends \"D/1\")\n",
            1,
        );
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let root = copperpour_sexp::parse_sexp(&source).unwrap();
        let symbol = root
            .find_all("symbol")
            .into_iter()
            .find(|symbol| symbol.get(1).and_then(|name| name.as_str()) == Some("BAT54J"))
            .unwrap();
        let info = crate::tools::library::symbol_info(&source, &root, symbol, "BAT54J");
        let _ = sender.send(info["pins"].as_array().map(Vec::len));
    });
    let pins = receiver.recv_timeout(std::time::Duration::from_secs(60));
    assert_eq!(pins, Ok(Some(2)));
}

/// The answer is the new symbol as get_symbol_info reports it (#834): its
/// own fields, and the root's pins and drawing, which a derived symbol has
/// none of in the file.
#[tokio::test]
async fn the_answer_is_the_new_symbol_as_get_symbol_info_reports_it() {
    let (_dir, path) = library();
    let (refused, body) = derive(&path, json!({"parent": "D_Schottky", "name": "BAT54J"})).await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    let root = copperpour_sexp::parse_sexp(&written).unwrap();
    let symbol = |name: &str| {
        root.find_all("symbol")
            .into_iter()
            .find(|symbol| symbol.get(1).and_then(|value| value.as_str()) == Some(name))
            .unwrap()
    };
    let info = crate::tools::library::symbol_info(&written, &root, symbol("BAT54J"), "BAT54J");
    for (key, value) in info.as_object().unwrap() {
        assert_eq!(&body[key], value, "{key}: {body}");
    }
    assert_eq!(body["name"], "BAT54J");
    assert_eq!(body["library_path"], path.display().to_string());
    assert_eq!(body["parent"], "D_Schottky");
    let parent =
        crate::tools::library::symbol_info(&written, &root, symbol("D_Schottky"), "D_Schottky");
    assert_eq!(body["pins"], parent["pins"], "the root's pins: {body}");
    assert_eq!(body["pins"].as_array().unwrap().len(), 2, "{body}");
    assert_eq!(
        body["graphics"], parent["graphics"],
        "the root's drawing: {body}"
    );
    assert_eq!(body["properties"]["Value"], "D_Schottky", "{body}");
}

/// A parent's private fields, transferred with their content, are reported
/// in the answer under their own names (#1295): the stock `Crystal_GND24`'s
/// `KLC_S3.3` and `KLC_S4.1`, and no field named `private`.
#[tokio::test]
async fn transferred_private_fields_are_reported_under_their_own_names() {
    const CRYSTAL: &str = include_str!(
        "../../../copperpour-core/tests/fixtures/symbol_info_private_kicad10.kicad_sym"
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Crystals.kicad_sym");
    std::fs::write(&path, CRYSTAL).unwrap();
    let (refused, body) = derive(
        &path,
        json!({
            "parent": "Crystal_GND24",
            "name": "XTAL_16M",
            "transfer_user_fields": true,
            "keep_user_field_content": true,
        }),
    )
    .await;
    assert!(!refused, "{body}");
    let properties = body["properties"].as_object().expect("properties");
    assert!(properties.get("private").is_none(), "{body}");
    assert_eq!(
        properties["KLC_S3.3"], "The rectangle is not a symbol body but a graphical element",
        "{body}"
    );
    assert_eq!(
        properties["KLC_S4.1"], "Some pins are on 50mil grid to make the symbol small",
        "{body}"
    );
}

/// The name is escaped as KiCad's New Symbol dialog escapes it, a space
/// inside becoming '_' (`DIALOG_LIB_NEW_SYMBOL::GetName`), and a power
/// symbol's Value is that name (`CreateSymbol`: `aProps.name`).
#[tokio::test]
async fn the_name_and_a_power_value_are_escaped_as_kicads_dialog_escapes_them() {
    let (_dir, path) = library();
    let (refused, spaced) = derive(&path, json!({"parent": "D_Schottky", "name": "BAT54 J"})).await;
    assert!(!refused, "{spaced}");
    assert_eq!(spaced["name"], "BAT54_J", "{spaced}");
    let (refused, power) = derive(&path, json!({"parent": "GND", "name": "GND:ISO"})).await;
    assert!(!refused, "{power}");
    assert_eq!(power["name"], "GND{colon}ISO", "{power}");
    assert_eq!(power["properties"]["Value"], "GND{colon}ISO", "{power}");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("(symbol \"BAT54_J\""), "{written}");
    assert!(written.contains("(symbol \"GND{colon}ISO\""), "{written}");
    assert!(
        written.contains("(property \"Value\" \"GND{colon}ISO\""),
        "{written}"
    );
}

/// A derived parent without keywords or footprint filters of its own passes
/// on the nearest ones up its chain, as KiCad reports them
/// (`LIB_SYMBOL::GetKeyWords`). KiCad's save always writes a derived
/// symbol's, so the library is KiCad's save with BAT54J's removed, as an
/// older or hand-edited library may hold it.
#[tokio::test]
async fn a_derived_parent_without_keywords_passes_on_its_chains() {
    // A hidden property as KiCad writes it (`saveDcmInfoAsFields`).
    let hidden = |name: &str, value: &str| {
        [
            format!("\t\t(property \"{name}\" \"{value}\""),
            "\t\t\t(at 0 0 0)".to_string(),
            "\t\t\t(show_name no)".to_string(),
            "\t\t\t(do_not_autoplace no)".to_string(),
            "\t\t\t(hide yes)".to_string(),
            "\t\t\t(effects".to_string(),
            "\t\t\t\t(font".to_string(),
            "\t\t\t\t\t(size 1.27 1.27)".to_string(),
            "\t\t\t\t)".to_string(),
            "\t\t\t)".to_string(),
            "\t\t)\n".to_string(),
        ]
        .join("\n")
    };
    let start = DERIVED.find("\t(symbol \"BAT54J\"").unwrap();
    let end = start + DERIVED[start..].find("\n\t)\n").unwrap();
    let mut bat54j = DERIVED[start..end].to_string();
    for (name, value) in [
        ("ki_keywords", "diode Schottky"),
        ("ki_fp_filters", "TO-???* *_Diode_* *SingleDiode* D_*"),
    ] {
        let property = hidden(name, value);
        assert_eq!(bat54j.matches(&property).count(), 1, "{name}");
        bat54j = bat54j.replace(&property, "");
    }
    let source = format!("{}{bat54j}{}", &DERIVED[..start], &DERIVED[end..]);
    let (_dir, path) = library();
    std::fs::write(&path, &source).unwrap();

    let (refused, body) = derive(&path, json!({"parent": "BAT54J", "name": "BAT54K"})).await;
    assert!(!refused, "{body}");
    assert_eq!(
        body["properties"]["ki_keywords"], "diode Schottky",
        "{body}"
    );
    assert_eq!(
        body["properties"]["ki_fp_filters"], "TO-???* *_Diode_* *SingleDiode* D_*",
        "{body}"
    );
}
