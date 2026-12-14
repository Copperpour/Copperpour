use super::*;
use crate::router::ToolRouter;
use crate::test_support::{served_tool, spelled};
use crate::tools::{ServerConfig, ToolContext};
use std::path::{Path, PathBuf};
use std::sync::Arc;

// KiCad 10.0.8 saved each of these; provenance in
// tests/fixtures/rename_symbol_kicad10.README.md.
const SOURCE: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rename_symbol_source_kicad10.kicad_sym");
const RENAMED_R: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rename_symbol_r_kicad10.kicad_sym");
const RENAMED_PARENT: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rename_symbol_parent_kicad10.kicad_sym");
const RENAMED_UNITS: &str =
    include_str!("../../../copperpour-core/tests/fixtures/rename_symbol_units_kicad10.kicad_sym");
// KiCad 10.0.8 saved these too; provenance in
// tests/fixtures/rename_symbol_private_value_kicad10.README.md.
const PRIVATE_VALUE: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rename_symbol_private_value_kicad10.kicad_sym"
);
const PRIVATE_VALUE_RENAMED: &str = include_str!(
    "../../../copperpour-core/tests/fixtures/rename_symbol_private_value_renamed_kicad10.kicad_sym"
);

fn test_ctx() -> ToolContext {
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

fn library(content: &str) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Parts.kicad_sym");
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

async fn rename(path: &Path, old: &str, new: &str) -> (bool, serde_json::Value) {
    let result = handle_rename_symbol(
        &json!({ "library_path": path, "symbol_name": old, "new_name": new }),
        &test_ctx(),
    )
    .await
    .unwrap();
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text content, got {other:?}"),
    };
    (result.is_error, serde_json::from_str(&text).unwrap())
}

/// Each rename writes the library exactly as KiCad saves it once renamed.
#[tokio::test]
async fn a_symbol_is_renamed_as_kicad_saves_it() {
    let cases = [
        ("R", "A_Resistor", RENAMED_R),
        ("C_Feedthrough", "Z_Feedthrough", RENAMED_PARENT),
        ("74LS00", "SN74LS00", RENAMED_UNITS),
    ];
    for (old, new, kicad) in cases {
        let (_dir, path) = library(SOURCE);
        let (is_error, body) = rename(&path, old, new).await;
        assert!(!is_error, "{old}: {body}");
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written == kicad,
            "{old}: the library is not as KiCad saves it"
        );
        assert_eq!(body["previous_name"], old);
        assert_eq!(body["name"], new);
        assert_eq!(body["value"], json!({ "previous": old, "current": new }));
    }
}

#[tokio::test]
async fn derived_symbols_follow_and_the_answer_says_what_moved() {
    let (_dir, path) = library(SOURCE);
    let (_, body) = rename(&path, "C_Feedthrough", "Z_Feedthrough").await;
    assert_eq!(body["derived_symbols"], json!(["Filter_EMI_C"]));
    assert!(body["moved"].is_string(), "{body}");
    assert!(
        body["kept_references"]
            .as_str()
            .unwrap()
            .contains("C_Feedthrough"),
        "{body}"
    );

    // Digits sort before letters, so 74LS00 moves after R as SN74LS00.
    let (_dir, path) = library(SOURCE);
    let (_, body) = rename(&path, "74LS00", "SN74LS00").await;
    assert_eq!(body["derived_symbols"], json!([]));
    assert!(body["moved"].is_string(), "{body}");

    let (_dir, path) = library(SOURCE);
    let (_, body) = rename(&path, "R", "R_Renamed").await;
    assert_eq!(body.get("moved"), None, "{body}");
}

#[tokio::test]
async fn a_value_that_is_not_the_old_name_is_kept() {
    let source = SOURCE.replacen(
        "(property \"Value\" \"R\"",
        "(property \"Value\" \"10k\"",
        1,
    );
    let (_dir, path) = library(&source);
    let (is_error, body) = rename(&path, "R", "A_Resistor").await;
    assert!(!is_error, "{body}");
    assert_eq!(body.get("value"), None, "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("(property \"Value\" \"10k\""));
    assert!(written.contains("(symbol \"A_Resistor_0_1\""));
}

/// A private Value is still the Value: it follows the name when it was the
/// name and stays private.
#[tokio::test]
async fn a_private_value_follows_the_name_as_kicad_saves_it() {
    let (_dir, path) = library(PRIVATE_VALUE);
    let (is_error, body) = rename(&path, "R", "A_Resistor").await;
    assert!(!is_error, "{body}");
    assert_eq!(
        body["value"],
        json!({ "previous": "R", "current": "A_Resistor" })
    );
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(
        written == PRIVATE_VALUE_RENAMED,
        "the library is not as KiCad saves it"
    );
}

/// A private Value named in another case follows the name too, and one with
/// other text is kept.
#[tokio::test]
async fn a_private_value_in_another_case_or_with_other_text() {
    let lower = |text: &str| {
        text.replacen(
            "(property private \"Value\"",
            "(property private \"value\"",
            1,
        )
    };
    let (_dir, path) = library(&lower(PRIVATE_VALUE));
    let (is_error, body) = rename(&path, "R", "A_Resistor").await;
    assert!(!is_error, "{body}");
    assert_eq!(
        body["value"],
        json!({ "previous": "R", "current": "A_Resistor" })
    );
    assert!(
        std::fs::read_to_string(&path).unwrap() == lower(PRIVATE_VALUE_RENAMED),
        "the Value must take the new name and stay private"
    );

    let other = PRIVATE_VALUE.replacen(
        "(property private \"Value\" \"R\"",
        "(property private \"Value\" \"10k\"",
        1,
    );
    let (_dir, path) = library(&other);
    let (is_error, body) = rename(&path, "R", "A_Resistor").await;
    assert!(!is_error, "{body}");
    assert_eq!(body.get("value"), None, "{body}");
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("(property private \"Value\" \"10k\""));
}

#[tokio::test]
async fn a_name_is_stored_escaped_as_kicad_stores_it() {
    let (_dir, path) = library(SOURCE);
    let (is_error, body) = rename(&path, "R", "R:1<2>").await;
    assert!(!is_error, "{body}");
    assert_eq!(body["name"], "R{colon}1{lt}2{gt}");
    assert!(body["escaped"].is_string(), "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("(symbol \"R{colon}1{lt}2{gt}\""));
    assert!(written.contains("(symbol \"R{colon}1{lt}2{gt}_0_1\""));
    assert!(written.contains("(property \"Value\" \"R{colon}1{lt}2{gt}\""));
}

#[tokio::test]
async fn names_in_use_or_unusable_are_refused() {
    let (dir, path) = library(SOURCE);
    for (old, new, field) in [
        ("R", "74LS00", "new_name"),
        ("R", "R", "new_name"),
        ("R", "", "new_name"),
        ("R", " R2", "new_name"),
        ("R", "R2 ", "new_name"),
        ("R", "R\t2", "new_name"),
        ("R", "\n", "new_name"),
        ("Missing", "R2", "symbol_name"),
    ] {
        let (is_error, body) = rename(&path, old, new).await;
        assert!(is_error, "{old:?} -> {new:?}");
        assert_eq!(body["error"]["field"], field, "{old:?} -> {new:?}: {body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), SOURCE);
    }

    // The symbol's own name is not a name in use by another symbol.
    let (_, body) = rename(&path, "R", "R").await;
    assert!(
        body["error"]["reason"]
            .as_str()
            .unwrap()
            .contains("already the symbol's name"),
        "{body}"
    );

    let (_, body) = rename(&dir.path().join("Missing.kicad_sym"), "R", "R2").await;
    assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    let (_, body) = rename(&dir.path().join("Parts.lib"), "R", "R2").await;
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
}

/// KiCad reads `{slash}` as '/' in a symbol's name and in its `(extends …)`
/// (`SCH_IO_KICAD_SEXPR_PARSER::parseLibSymbol`), so `R{slash}1` and `R/1`
/// name one symbol (#1304): a name the library has in the other spelling is
/// refused through `tools/call`, with no issue report and naming the stored
/// spelling, and so are a
/// respelling of the symbol's own name and a symbol the library holds in both
/// spellings; a symbol that extends the old name in the other spelling
/// follows the rename.
#[tokio::test]
async fn kicads_slash_escape_names_the_same_symbol() {
    let lf = SOURCE.replace("\r\n", "\n");
    for (stored, other) in [("R{slash}1", "R/1"), ("R/1", "R{slash}1")] {
        let source = spelled(&lf, "R", stored);
        let (_dir, path) = library(&source);
        // A name taken in the other spelling is named as the library stores
        // it, which `symbol_name` takes; one taken as written needs no more.
        let taken = "is already in the library; rename_symbol does not overwrite one";
        for (old, new, reason) in [
            (
                "74LS00",
                other,
                format!("a symbol '{other}' (stored as '{stored}') {taken}"),
            ),
            ("74LS00", stored, format!("a symbol '{stored}' {taken}")),
            (
                stored,
                other,
                "it is already the symbol's name, so there is nothing to rename".to_string(),
            ),
        ] {
            let args = json!({ "library_path": path, "symbol_name": old, "new_name": new });
            let (is_error, body, captured) = served_tool("rename_symbol", args).await;
            assert!(is_error, "{old} -> {new}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], "new_name", "{body}");
            assert_eq!(body["error"]["reason"], reason, "{old} -> {new}: {body}");
            assert_eq!(captured, 0, "{body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
        }
    }

    // A library that holds the name in both spellings.
    let (start, end) = symbol_block(&lf, "R").unwrap();
    let both = format!("{}\n\t{}", &lf[..end], spelled(&lf[start..], "R", "R/1"));
    let both = spelled(&both, "R", "R{slash}1");
    let (_dir, path) = library(&both);
    let args = json!({ "library_path": path, "symbol_name": "R{slash}1", "new_name": "X" });
    let (is_error, body, captured) = served_tool("rename_symbol", args).await;
    assert!(is_error, "{body}");
    assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
    assert!(
        body.to_string()
            .contains("defines 2 symbols named 'R{slash}1'"),
        "{body}"
    );
    assert_eq!(captured, 0, "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), both);

    let source = spelled(&lf, "C_Feedthrough", "C/F")
        .replace("(extends \"C_Feedthrough\")", "(extends \"C{slash}F\")");
    let (_dir, path) = library(&source);
    let (is_error, body) = rename(&path, "C/F", "Z_Feedthrough").await;
    assert!(!is_error, "{body}");
    assert_eq!(body["derived_symbols"], json!(["Filter_EMI_C"]), "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("(extends \"Z_Feedthrough\")"), "{written}");
}

/// KiCad's rename sets the Value to the new name when it equals the old name
/// as KiCad read it, `{slash}` as '/' (`SYMBOL_EDITOR_CONTROL::RenameSymbol`,
/// #1359): of `R{slash}1`, the Value `R/1` follows the rename and the Value
/// `R{slash}1` is kept.
#[tokio::test]
async fn the_value_follows_the_name_as_kicad_reads_it() {
    let lf = spelled(&SOURCE.replace("\r\n", "\n"), "R", "R{slash}1");
    for (value, follows) in [("R/1", true), ("R{slash}1", false)] {
        let source = lf.replace(
            "(property \"Value\" \"R\"",
            &format!("(property \"Value\" \"{value}\""),
        );
        let (_dir, path) = library(&source);
        let (is_error, body) = rename(&path, "R{slash}1", "X1").await;
        assert!(!is_error, "{body}");
        let written = std::fs::read_to_string(&path).unwrap();
        if follows {
            assert_eq!(body["value"], json!({ "previous": value, "current": "X1" }));
            assert!(written.contains("(property \"Value\" \"X1\""), "{written}");
        } else {
            assert_eq!(body.get("value"), None, "{body}");
            assert!(written.contains(&format!("(property \"Value\" \"{value}\"")));
        }
    }
}

/// KiCad saves by inheritance depth, then by the name as it reads it
/// (`SCH_IO_KICAD_SEXPR_LIB_CACHE::Save`, #1359): with `BAT54C` and `BAT54J`
/// stored as `BAT54{slash}C` and `BAT54{slash}J`, `GND_ISO` named `BAT54A`,
/// and `AAA` extending `BAT54/J`, at depth 2, the library is in KiCad's
/// order only as KiCad reads the names, so the renamed `BAT54S` moves after
/// `BAT54A`.
#[tokio::test]
async fn the_save_order_reads_names_as_kicad_does() {
    let derived = include_str!(
        "../../../copperpour-core/tests/fixtures/derive_symbol_kicad10.derived.kicad_sym"
    );
    let source = spelled(derived, "BAT54C", "BAT54{slash}C");
    let source = spelled(&source, "BAT54J", "BAT54{slash}J")
        .replace("(extends \"BAT54J\")", "(extends \"BAT54/J\")");
    let source = spelled(&source, "GND_ISO", "BAT54A");
    let (_dir, path) = library(&source);
    let (is_error, body) = rename(&path, "BAT54{slash}C", "BAT54S").await;
    assert!(!is_error, "{body}");
    assert!(body.get("moved").is_some(), "{body}");
    let written = std::fs::read_to_string(&path).unwrap();
    let names: Vec<String> = symbols(&written).into_iter().map(|s| s.name).collect();
    assert_eq!(
        names,
        [
            "D_Schottky",
            "GND",
            "BAT54{slash}J",
            "BAT54A",
            "BAT54S",
            "AAA"
        ],
        "{written}"
    );
}

/// A library KiCad did not save in its order keeps the order it has.
#[tokio::test]
async fn a_library_in_another_order_keeps_it() {
    let unordered = "(kicad_symbol_lib\n\t(version 20251024)\n\t(symbol \"Z\"\n\t\t(symbol \"Z_0_1\")\n\t)\n\t(symbol \"A\"\n\t\t(symbol \"A_0_1\")\n\t)\n)\n";
    let (_dir, path) = library(unordered);
    let (is_error, body) = rename(&path, "Z", "B").await;
    assert!(!is_error, "{body}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        unordered
            .replace("\"Z\"", "\"B\"")
            .replace("\"Z_0_1\"", "\"B_0_1\"")
    );
    assert_eq!(body.get("moved"), None, "{body}");

    let ordered = unordered
        .replace("\"Z\"", "\"Y\"")
        .replace("\"Z_0_1\"", "\"Y_0_1\"")
        .replace("\"A\"", "\"Z\"")
        .replace("\"A_0_1\"", "\"Z_0_1\"");
    let (_dir, path) = library(&ordered);
    let (_, body) = rename(&path, "Z", "A").await;
    assert!(body["moved"].is_string(), "{body}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "(kicad_symbol_lib\n\t(version 20251024)\n\t(symbol \"A\"\n\t\t(symbol \"A_0_1\")\n\t)\n\t(symbol \"Y\"\n\t\t(symbol \"Y_0_1\")\n\t)\n)\n"
    );
}

#[tokio::test]
async fn a_unit_block_not_named_after_its_symbol_is_refused() {
    let broken = "(kicad_symbol_lib\n\t(version 20251024)\n\t(symbol \"A\"\n\t\t(symbol \"B_0_1\")\n\t)\n)\n";
    let (_dir, path) = library(broken);
    let (is_error, body) = rename(&path, "A", "C").await;
    assert!(is_error);
    assert_eq!(body["error"]["kind"], "handler_error", "{body}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
}

#[test]
fn names_are_escaped_as_kicad_escapes_them() {
    assert_eq!(stored_name("a\\b").unwrap(), "a{backslash}b");
    assert_eq!(stored_name("a\"b").unwrap(), "a{dblquote}b");
    assert_eq!(stored_name("a/b").unwrap(), "a/b");
    assert_eq!(stored_name("a\r\nb").unwrap(), "ab");
    assert!(stored_name("\r\n").is_err());
}
