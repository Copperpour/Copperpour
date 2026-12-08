//! `copy_symbol` (#835) against `tests/fixtures/copy_symbol_kicad10.*`: a
//! source library of KiCad 10.0.8's stock `Transistor_FET:Q_NMOS_GSD` and the
//! `Diode` chain `1N4001` <- `1N4933` <- `1N4934`, `1N4935`, and a target
//! library holding stock `Device:R`; see the README.

use super::*;
use crate::router::ToolRouter;
use crate::tools::symbol_fields::symbol_block;
use crate::tools::ServerConfig;
use std::sync::Arc;

const SOURCE: &str = include_str!("../../tests/fixtures/copy_symbol_kicad10.source.kicad_sym");
const TARGET: &str = include_str!("../../tests/fixtures/copy_symbol_kicad10.target.kicad_sym");
/// KiCad's `sym upgrade --force` of the target after the copies of
/// `copies_are_written_as_kicad_saves_them`.
const COPIED: &str = include_str!("../../tests/fixtures/copy_symbol_kicad10.copied.kicad_sym");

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
        Arc::new(ToolRouter::new()),
    )
}

/// A project directory with `Src.kicad_sym` (the source, nickname `Src` in
/// its sym-lib-table) and `Parts.kicad_sym` (the target).
fn project(source: &str) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let source_path = dir.path().join("Src.kicad_sym");
    let target_path = dir.path().join("Parts.kicad_sym");
    std::fs::write(&source_path, source).unwrap();
    std::fs::write(&target_path, TARGET).unwrap();
    std::fs::write(
        dir.path().join("sym-lib-table"),
        "(sym_lib_table\n\t(version 7)\n\t(lib (name \"Src\")(type \"KiCad\")(uri \"${KIPRJMOD}/Src.kicad_sym\")(options \"\")(descr \"\"))\n)\n",
    )
    .unwrap();
    (dir, source_path, target_path)
}

async fn copy(
    dir: &std::path::Path,
    target: &std::path::Path,
    mut args: serde_json::Value,
) -> (bool, serde_json::Value) {
    args["target_library_path"] = json!(target);
    args["project_dir"] = json!(dir);
    let result = handle_copy_symbol(&args, &ctx()).await.unwrap();
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    (
        result.is_error,
        serde_json::from_str(&text).unwrap_or(json!({ "text": text })),
    )
}

/// A root symbol by lib_id under a new name (its unit blocks and Value
/// follow), a derived symbol into another library (its parent chain comes
/// along), and a derived symbol within the target (it keeps its parent): the
/// file is what KiCad 10.0.8 saves after loading it, byte for byte.
#[tokio::test]
async fn copies_are_written_as_kicad_saves_them() {
    let (dir, source, target) = project(SOURCE);
    let (refused, first) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:Q_NMOS_GSD", "name": "BSS123"}),
    )
    .await;
    assert!(!refused, "{first}");
    assert_eq!(first["properties"]["Value"], "BSS123", "{first}");
    assert_eq!(first["copied_parents"], json!([]), "{first}");

    let (refused, chain) = copy(
        dir.path(),
        &target,
        json!({"library_path": source, "symbol_name": "1N4934", "name": "1N4934"}),
    )
    .await;
    assert!(!refused, "{chain}");
    assert_eq!(
        chain["copied_parents"],
        json!(["1N4001", "1N4933"]),
        "{chain}"
    );
    assert_eq!(chain["parent"], "1N4933", "{chain}");

    let (refused, same) = copy(
        dir.path(),
        &target,
        json!({"library_path": target, "symbol_name": "1N4933", "name": "1N4933B"}),
    )
    .await;
    assert!(!refused, "{same}");
    assert_eq!(same["parent"], "1N4001", "{same}");
    assert_eq!(same["copied_parents"], json!([]), "{same}");

    assert_eq!(
        std::fs::read_to_string(&target)
            .unwrap()
            .replace("\r\n", "\n"),
        COPIED
    );
}

/// The answer is the copy as `get_symbol_info` reports it (#835): every key
/// `symbol_info` gives for the written symbol. A derived copy's pins and
/// drawing are its root's; a flattened copy holds the same ones itself.
#[tokio::test]
async fn the_answer_is_the_copy_as_get_symbol_info_reports_it() {
    let (dir, source, target) = project(SOURCE);
    for (args, root) in [
        (
            json!({"library_path": source, "symbol_name": "1N4934", "name": "1N4934"}),
            "1N4001",
        ),
        (
            json!({"library_path": source, "symbol_name": "1N4935", "name": "1N4935F", "flatten": true}),
            "1N4001",
        ),
    ] {
        let (refused, body) = copy(dir.path(), &target, args.clone()).await;
        assert!(!refused, "{body}");
        let written = std::fs::read_to_string(&target).unwrap();
        let library = copperpour_sexp::parse_sexp(&written).unwrap();
        let info = |name: &str| {
            let symbol = library
                .find_all("symbol")
                .into_iter()
                .find(|symbol| symbol.get(1).and_then(|value| value.as_str()) == Some(name))
                .unwrap();
            crate::tools::library::symbol_info(&written, &library, symbol, name)
        };
        let name = args["name"].as_str().unwrap();
        for (key, value) in info(name).as_object().unwrap() {
            assert_eq!(&body[key], value, "{name} {key}: {body}");
        }
        assert_eq!(body["name"], name, "{body}");
        let root = info(root);
        assert_eq!(body["pins"], root["pins"], "{name}: {body}");
        assert_eq!(body["pins"].as_array().unwrap().len(), 2, "{body}");
        assert_eq!(body["graphics"], root["graphics"], "{name}: {body}");
        assert!(body.get("fields").is_none(), "{body}");
        assert!(body.get("symbol").is_none(), "{body}");
    }
}

/// The Value follows the name only when it equals the source's name, and
/// then on every copied parent too (`valueFollowsName`); field arguments
/// apply to the copy.
#[tokio::test]
async fn value_follows_the_name_only_when_it_was_the_name() {
    let kept = SOURCE.replace(
        "(property \"Value\" \"Q_NMOS_GSD\"",
        "(property \"Value\" \"NMOS\"",
    );
    let (dir, _source, target) = project(&kept);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:Q_NMOS_GSD", "name": "BSS123",
               "footprint": "Package_TO_SOT_SMD:SOT-23", "fields": {"MPN": "BSS123"}}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Value"], "NMOS", "{body}");
    assert_eq!(
        body["properties"]["Footprint"], "Package_TO_SOT_SMD:SOT-23",
        "{body}"
    );
    assert_eq!(body["properties"]["MPN"], "BSS123", "{body}");

    let renamed_parent = SOURCE.replace(
        "(property \"Value\" \"1N4933\"",
        "(property \"Value\" \"Fast\"",
    );
    let (dir, source, target) = project(&renamed_parent);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"library_path": source, "symbol_name": "1N4935", "name": "D_FAST"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Value"], "D_FAST", "{body}");
    let written = std::fs::read_to_string(&target).unwrap();
    let (start, end) = symbol_block(&written, "1N4933").unwrap();
    assert!(
        written[start..end].contains("(property \"Value\" \"1N4933\""),
        "{}",
        &written[start..end]
    );
}

/// A private Value, `(property private "Value" "Catalog" …)`, is read by its
/// text, not by the item after `private`, which is the field's name: for a
/// symbol named `Value` it does not follow the name, and the copy keeps it.
#[tokio::test]
async fn a_private_value_is_read_by_its_text() {
    assert_eq!(SOURCE.matches("Q_NMOS_GSD").count(), 4);
    let named_value = SOURCE.replace("Q_NMOS_GSD", "Value").replace(
        "(property \"Value\" \"Value\"",
        "(property private \"Value\" \"Catalog\"",
    );
    let (dir, _source, target) = project(&named_value);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:Value", "name": "BSS123"}),
    )
    .await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&target).unwrap();
    let (start, end) = symbol_block(&written, "BSS123").unwrap();
    assert!(
        written[start..end].contains("(property private \"Value\" \"Catalog\""),
        "{}",
        &written[start..end]
    );
}

/// `reference_prefix`, `value` and `datasheet` are set on the copy after it is
/// made: they win over the source's Datasheet and over a Value that follows
/// the name, and `changes` lists them. A Reference without a prefix is
/// refused before anything is written.
#[tokio::test]
async fn reference_value_and_datasheet_are_set_on_the_copy() {
    let (dir, source, target) = project(SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"library_path": source, "symbol_name": "1N4001", "name": "S1M",
               "reference_prefix": "DS", "value": "S1M-13-F",
               "datasheet": "https://example.com/s1m.pdf"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Reference"], "DS", "{body}");
    assert_eq!(body["properties"]["Value"], "S1M-13-F", "{body}");
    assert_eq!(
        body["properties"]["Datasheet"], "https://example.com/s1m.pdf",
        "{body}"
    );
    for (field, previous) in [
        ("Reference", "D"),
        ("Value", "S1M"),
        ("Datasheet", "http://www.vishay.com/docs/88503/1n4001.pdf"),
    ] {
        assert_eq!(
            body["changes"][field]["previous"], previous,
            "{field}: {body}"
        );
    }

    let before = std::fs::read(&target).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"library_path": source, "symbol_name": "1N4001", "name": "S2M",
               "reference_prefix": "12"}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["field"], "reference_prefix", "{body}");
    assert_eq!(std::fs::read(&target).unwrap(), before);
}

/// A taken name, a taken parent, a missing source and a mixed source are
/// refused, and the target is left as it was.
#[tokio::test]
async fn bad_requests_are_refused_before_writing() {
    let (dir, source, target) = project(SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"library_path": source, "symbol_name": "1N4934", "name": "1N4934"}),
    )
    .await;
    assert!(!refused, "{body}");
    let before = std::fs::read(&target).unwrap();
    for (args, field) in [
        (json!({"lib_id": "Src:1N4001", "name": "R"}), "name"),
        (
            json!({"library_path": source, "symbol_name": "1N4935", "name": "1N4935"}),
            "name",
        ),
        (json!({"lib_id": "Src:Missing", "name": "X1"}), "lib_id"),
        (json!({"lib_id": "Nope:R", "name": "X1"}), "lib_id"),
        (
            json!({"lib_id": "Src:1N4001", "library_path": source, "name": "X1"}),
            "lib_id",
        ),
        (json!({"lib_id": "Src:1N4001", "name": "X1 "}), "name"),
    ] {
        let (refused, body) = copy(dir.path(), &target, args.clone()).await;
        assert!(refused, "{args}: {body}");
        assert_eq!(body["error"]["field"], field, "{args}: {body}");
        assert_eq!(std::fs::read(&target).unwrap(), before, "{args}");
    }
}

/// A parent chain copied along that loops, or that names a symbol the source
/// library lacks, is refused before writing: KiCad's `LIB_SYMBOL::GetRootSymbol`
/// stops at a cycle, and its library cache refuses a parent it cannot find
/// (`SCH_IO_KICAD_SEXPR_LIB_CACHE::updateParentSymbolLinks`). So is an
/// `(extends …)` without exactly one parent name, in the copied symbol or a
/// parent, which KiCad's parser refuses; it is not taken for a root.
#[tokio::test]
async fn a_looping_or_broken_parent_chain_is_refused() {
    let root = "\t(symbol \"1N4001\"\n";
    let link = "\t\t(extends \"1N4001\")\n";
    assert_eq!(SOURCE.matches(root).count(), 1);
    assert_eq!(SOURCE.matches(link).count(), 1);
    let malformed = "not name exactly one parent symbol";
    for (source, symbol, reason) in [
        (
            SOURCE.replace(root, &format!("{root}\t\t(extends \"1N4934\")\n")),
            "1N4934",
            "inheritance cycle",
        ),
        (
            SOURCE.replace(link, "\t\t(extends \"Gone\")\n"),
            "1N4934",
            "which the library does not have",
        ),
        (SOURCE.replace(link, "\t\t(extends)\n"), "1N4934", malformed),
        (SOURCE.replace(link, "\t\t(extends)\n"), "1N4933", malformed),
        (
            SOURCE.replace(link, "\t\t(extends \"1N4001\" \"1N4935\")\n"),
            "1N4933",
            malformed,
        ),
        (
            SOURCE.replace(link, &format!("{link}\t\t(extends \"1N4935\")\n")),
            "1N4933",
            malformed,
        ),
    ] {
        let (dir, _source, target) = project(&source);
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": format!("Src:{symbol}"), "name": "X1"}),
        )
        .await;
        assert!(refused, "{body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert!(body.to_string().contains(reason), "{body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
    }
}

/// A source library in another format version is refused: its blocks would
/// be read under the target's version.
#[tokio::test]
async fn a_source_of_another_format_version_is_refused() {
    let (dir, _source, target) =
        project(&SOURCE.replace("(version 20251024)", "(version 20241209)"));
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:1N4001", "name": "X1"}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(body.to_string().contains("format version"), "{body}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
}

/// A copy into a library without symbols lands inside its root, on its own
/// lines, also when the library is written on one line.
#[tokio::test]
async fn a_copy_into_an_empty_library_lands_inside_it() {
    let start = TARGET.find("\t(symbol \"R\"").unwrap();
    for empty in [
        format!("{}{}", &TARGET[..start], ")\n"),
        "(kicad_symbol_lib (version 20251024) (generator \"kicad_symbol_editor\") \
         (generator_version \"10.0\"))\n"
            .to_string(),
    ] {
        let (dir, _source, target) = project(SOURCE);
        std::fs::write(&target, &empty).unwrap();
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:1N4001", "name": "1N4001"}),
        )
        .await;
        assert!(!refused, "{body}");
        let written = std::fs::read_to_string(&target).unwrap();
        assert!(written.ends_with("\t)\n)\n"), "{written}");
        assert!(
            written.contains("(generator_version \"10.0\")\n\t(symbol \"1N4001\"\n"),
            "{written}"
        );
    }
}

/// `tests/fixtures/copy_symbol_flatten_kicad10.source.kicad_sym`: stock
/// derived symbols with their parents and a chain drawn for the test
/// (`BASE` <- `MID` <- `LEAF`), resaved by KiCad; see the README.
const FLATTEN_SOURCE: &str =
    include_str!("../../tests/fixtures/copy_symbol_flatten_kicad10.source.kicad_sym");
/// KiCad 10.0.8's schematic after Update Symbols from Library: each
/// `Src:<name>` in its `lib_symbols` is `LIB_SYMBOL::Flatten()` of the
/// library symbol, written as Save As with Flatten writes it.
const FLATTENED: &str =
    include_str!("../../tests/fixtures/copy_symbol_flatten_kicad10.flattened.kicad_sch");
const EMPTY: &str = "(kicad_symbol_lib\n\t(version 20251024)\n\t(generator \"kicad_symbol_editor\")\n\t(generator_version \"10.0\")\n)\n";

/// KiCad's flattened `Src:<name>` as a library holds it: named `<name>`, at
/// the library's indent.
fn kicad_flattened(name: &str) -> String {
    let head = format!("\t\t(symbol \"Src:{name}\"\n");
    let start = FLATTENED
        .find(&head)
        .unwrap_or_else(|| panic!("no Src:{name}"));
    let end = start + FLATTENED[start..].find("\n\t\t)\n").unwrap() + "\n\t\t)".len();
    FLATTENED[start..end]
        .lines()
        .map(|line| line.strip_prefix('\t').unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
        .replacen(&format!("\"Src:{name}\""), &format!("\"{name}\""), 1)
}

/// The block of `name` in the library at `path`, at the library's indent.
fn written_block(path: &std::path::Path, name: &str) -> String {
    let written = std::fs::read_to_string(path).unwrap().replace("\r\n", "\n");
    let (start, end) = symbol_block(&written, name).unwrap();
    format!("\t{}", &written[start..end])
}

/// Flattened into another library, each symbol is the block KiCad's own
/// flattening writes, byte for byte: field overrides down a chain (empty
/// mandatory fields kept from above, custom fields replaced or added,
/// keywords and footprint filters inherited), custom fields in KiCad's order
/// where ordinals tie (text, x, y, name), attributes from the copied
/// symbol's parent (a derived parent's are defaults), and a root symbol as it
/// was.
#[tokio::test]
async fn flattened_copies_are_what_kicads_flatten_writes() {
    let (dir, _source, target) = project(FLATTEN_SOURCE);
    std::fs::write(&target, EMPTY).unwrap();
    for name in [
        "LEAF",
        "MID",
        "BASE",
        "1N4934",
        "KBPC15005T",
        "INA281A2",
        "40160",
        "THVD1450D",
    ] {
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": format!("Src:{name}"), "name": name, "flatten": true}),
        )
        .await;
        assert!(!refused, "{name}: {body}");
        assert_eq!(body["flattened"], name != "BASE", "{name}: {body}");
        assert_eq!(body["parent"], json!(null), "{name}: {body}");
        assert_eq!(body["copied_parents"], json!([]), "{name}: {body}");
        assert_eq!(
            written_block(&target, name),
            kicad_flattened(name),
            "{name}"
        );
    }
}

/// Flattened within its own library under a new name, the copy stands alone:
/// no parent, unit blocks and a Value that was the name renamed with it; the
/// chain it came from stays.
#[tokio::test]
async fn a_flattened_copy_in_its_own_library_stands_alone() {
    let (dir, source, _target) = project(FLATTEN_SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &source,
        json!({"library_path": source, "symbol_name": "LEAF", "name": "LEAF2", "flatten": true}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["flattened"], true, "{body}");
    assert_eq!(body["parent"], json!(null), "{body}");
    assert_eq!(body["properties"]["Value"], "LEAF2", "{body}");
    assert_eq!(
        written_block(&source, "LEAF2"),
        kicad_flattened("LEAF")
            .replace("\"LEAF\"", "\"LEAF2\"")
            .replace("\"LEAF_1_1\"", "\"LEAF2_1_1\"")
    );
    let written = std::fs::read_to_string(&source).unwrap();
    for kept in ["BASE", "MID", "LEAF"] {
        assert!(symbol_block(&written, kept).is_ok(), "{kept}");
    }
}

/// In a library older than KiCad 10's format, a mandatory field of `~` is
/// empty, so the field above it is kept; in KiCad 10's format `~` is text.
#[tokio::test]
async fn a_tilde_field_is_empty_only_in_an_older_format() {
    let tilde = FLATTEN_SOURCE.replacen(
        "(property \"Datasheet\" \"\"\n\t\t\t(at 0 0 0)\n\t\t\t(show_name no)\n\t\t\t(do_not_autoplace no)\n\t\t\t(hide yes)\n\t\t\t(effects\n\t\t\t\t(font\n\t\t\t\t\t(size 1.27 1.27)\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t\t(property \"Description\" \"Leaf part\"",
        "(property \"Datasheet\" \"~\"\n\t\t\t(at 0 0 0)\n\t\t\t(show_name no)\n\t\t\t(do_not_autoplace no)\n\t\t\t(hide yes)\n\t\t\t(effects\n\t\t\t\t(font\n\t\t\t\t\t(size 1.27 1.27)\n\t\t\t\t)\n\t\t\t)\n\t\t)\n\t\t(property \"Description\" \"Leaf part\"",
        1,
    );
    assert_ne!(tilde, FLATTEN_SOURCE, "LEAF's Datasheet not found");
    for (version, datasheet) in [("20251024", "~"), ("20241209", "mid.pdf")] {
        let source = tilde.replace("(version 20251024)", &format!("(version {version})"));
        let (dir, _source, target) = project(&source);
        std::fs::write(&target, EMPTY.replace("20251024", version)).unwrap();
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:LEAF", "name": "LEAF", "flatten": true}),
        )
        .await;
        assert!(!refused, "{version}: {body}");
        assert_eq!(
            body["properties"]["Datasheet"], datasheet,
            "{version}: {body}"
        );
    }
}

/// What a flattened copy cannot carry as KiCad would is refused before
/// writing, with the symbol named: a derived symbol's own embedded files or
/// clauses KiCad does not write in one, and a root without a mandatory field.
#[tokio::test]
async fn what_flatten_cannot_carry_is_refused() {
    let mid = "\t(symbol \"MID\"\n\t\t(extends \"BASE\")\n";
    let base_description = "(property \"Description\" \"Base part\"";
    for (source, named) in [
        (
            FLATTEN_SOURCE.replacen(
                mid,
                &format!("{mid}\t\t(embedded_files\n\t\t\t(file\n\t\t\t\t(name \"a.pdf\")\n\t\t\t\t(type datasheet)\n\t\t\t\t(data |KLUv|)\n\t\t\t)\n\t\t)\n"),
                1,
            ),
            "'MID' has embedded files",
        ),
        (
            FLATTEN_SOURCE.replacen(mid, &format!("{mid}\t\t(pin_names\n\t\t\t(hide yes)\n\t\t)\n"), 1),
            "'MID' holds (pin_names",
        ),
        (
            FLATTEN_SOURCE.replacen(base_description, "(property \"Notes\" \"Base part\"", 1),
            "'BASE' has no Description field",
        ),
    ] {
        assert_ne!(source, FLATTEN_SOURCE, "{named}: edit not applied");
        let (dir, _source, target) = project(&source);
        std::fs::write(&target, EMPTY).unwrap();
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:LEAF", "name": "LEAF", "flatten": true}),
        )
        .await;
        assert!(refused, "{named}: {body}");
        assert_eq!(body["error"]["kind"], "plan_blocked", "{named}: {body}");
        assert!(body.to_string().contains(named), "{named}: {body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), EMPTY, "{named}");
    }
}

/// Empty keywords on the copied symbol leave the ones above it, as
/// `LIB_SYMBOL::Flatten` keeps `m_keyWords` unless the derived symbol has some.
#[tokio::test]
async fn empty_keywords_are_inherited() {
    let empty = FLATTEN_SOURCE.replacen(
        "(property \"ki_keywords\" \"leaf\"",
        "(property \"ki_keywords\" \"\"",
        1,
    );
    assert_ne!(empty, FLATTEN_SOURCE);
    let (dir, _source, target) = project(&empty);
    std::fs::write(&target, EMPTY).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:LEAF", "name": "LEAF", "flatten": true}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["ki_keywords"], "base", "{body}");
}

/// Footprint filters of only spaces on the copied symbol leave the ones above
/// it: KiCad splits `ki_fp_filters` at whitespace (`parseProperty`), finds
/// none, and `LIB_SYMBOL::Flatten` keeps the parent's. Keywords are one
/// string to KiCad, so blank ones are the copy's own.
#[tokio::test]
async fn blank_footprint_filters_are_inherited() {
    let filters = "(property \"ki_fp_filters\" \"SOIC*\"";
    let keywords = "(property \"ki_keywords\" \"leaf\"";
    let at = |symbol: &str, property: &str| {
        let start = FLATTEN_SOURCE
            .find(&format!("(symbol \"{symbol}\"\n"))
            .unwrap();
        start + FLATTEN_SOURCE[start..].find(property).unwrap()
    };
    let (mid, leaf, leaf_keywords) = (
        at("MID", filters),
        at("LEAF", filters),
        at("LEAF", keywords),
    );
    assert!(mid < leaf_keywords && leaf_keywords < leaf);
    let source = format!(
        "{}(property \"ki_fp_filters\" \"SOIC*16\"{}(property \"ki_keywords\" \"   \"{}\
         (property \"ki_fp_filters\" \"   \"{}",
        &FLATTEN_SOURCE[..mid],
        &FLATTEN_SOURCE[mid + filters.len()..leaf_keywords],
        &FLATTEN_SOURCE[leaf_keywords + keywords.len()..leaf],
        &FLATTEN_SOURCE[leaf + filters.len()..]
    );
    let (dir, _source, target) = project(&source);
    std::fs::write(&target, EMPTY).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:LEAF", "name": "LEAF", "flatten": true}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["ki_fp_filters"], "SOIC*16", "{body}");
    let written = std::fs::read_to_string(&target).unwrap();
    assert!(
        written.contains("(property \"ki_fp_filters\" \"SOIC*16\""),
        "{written}"
    );
    assert!(
        written.contains("(property \"ki_keywords\" \"   \""),
        "{written}"
    );
}

/// `create_symbol`'s header for a new library, in KiCad 10's format.
const NEW_LIBRARY: &str = "(kicad_symbol_lib\n\t(version 20251024)\n\t(generator \"copperpour\")\n\t(generator_version \"10.0\")\n)\n";

/// A copy into a library that does not exist creates it, folders included,
/// and writes what the same copy writes into that header as an existing
/// library; the next copy finds the library there.
#[tokio::test]
async fn a_copy_into_a_missing_library_creates_it() {
    let (dir, source, _target) = project(SOURCE);
    let created = dir.path().join("new").join("sub").join("Diodes.kicad_sym");
    let args = json!({"library_path": source, "symbol_name": "1N4934", "name": "1N4934"});
    let (refused, body) = copy(dir.path(), &created, args.clone()).await;
    assert!(!refused, "{body}");
    assert_eq!(body["created_library"], true, "{body}");
    assert_eq!(
        body["copied_parents"],
        json!(["1N4001", "1N4933"]),
        "{body}"
    );

    let existing = dir.path().join("Existing.kicad_sym");
    std::fs::write(&existing, NEW_LIBRARY).unwrap();
    let (refused, body) = copy(dir.path(), &existing, args).await;
    assert!(!refused, "{body}");
    assert_eq!(body["created_library"], false, "{body}");
    assert_eq!(
        std::fs::read_to_string(&created).unwrap(),
        std::fs::read_to_string(&existing).unwrap()
    );

    let (refused, body) = copy(
        dir.path(),
        &created,
        json!({"lib_id": "Src:Q_NMOS_GSD", "name": "BSS123"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["created_library"], false, "{body}");
    let written = std::fs::read_to_string(&created).unwrap();
    assert!(
        written.starts_with(NEW_LIBRARY.trim_end_matches(")\n")),
        "{written}"
    );
    assert!(written.contains("\t(symbol \"BSS123\"\n"), "{written}");
}

/// A new library takes the source library's format version, so a copy from
/// an older library is written as it was read, not refused.
#[tokio::test]
async fn a_new_library_takes_the_source_format_version() {
    let (dir, _source, _target) =
        project(&SOURCE.replace("(version 20251024)", "(version 20241209)"));
    let created = dir.path().join("Old.kicad_sym");
    let (refused, body) = copy(
        dir.path(),
        &created,
        json!({"lib_id": "Src:1N4001", "name": "1N4001"}),
    )
    .await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&created).unwrap();
    assert!(
        written
            .starts_with("(kicad_symbol_lib\n\t(version 20241209)\n\t(generator \"copperpour\")\n"),
        "{written}"
    );
}

/// The new library is written only while there is still none: one that
/// appears meanwhile is kept and the copy is refused as a conflict. A
/// missing path that is not a .kicad_sym is still refused, and not created.
#[tokio::test]
async fn a_new_library_never_replaces_one_that_appeared() {
    let (dir, _source, _target) = project(SOURCE);
    let created = dir.path().join("Raced.kicad_sym");
    crate::tools::write_hook::set(NEW_LIBRARY.to_string());
    let (refused, body) = copy(
        dir.path(),
        &created,
        json!({"lib_id": "Src:1N4001", "name": "1N4001"}),
    )
    .await;
    assert!(
        !crate::tools::write_hook::armed(),
        "the copy reached the write"
    );
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "conflict", "{body}");
    assert_eq!(std::fs::read_to_string(&created).unwrap(), NEW_LIBRARY);

    let not_a_library = dir.path().join("Parts.lib");
    let (refused, body) = copy(
        dir.path(),
        &not_a_library,
        json!({"lib_id": "Src:1N4001", "name": "1N4001"}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "target_library_path", "{body}");
    assert!(!not_a_library.exists());
}

/// A library with anything after its root, as source or target, is refused
/// before writing: the parser would read the extra input as a second
/// top-level expression, and the copy's symbol lookups only the first root.
/// So is a library after a bare `kicad_symbol_lib` atom: the parser's list
/// of both starts with that atom, as a library's own list does.
#[tokio::test]
async fn a_library_with_anything_after_its_root_is_refused() {
    let trailing = |library: &str| format!("{library})\n");
    // The source, copied into another library.
    for source in [trailing(SOURCE), format!("kicad_symbol_lib\n{SOURCE}")] {
        let (dir, _source, target) = project(&source);
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:1N4001", "name": "X1"}),
        )
        .await;
        assert!(refused, "{source}: {body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{body}");
        assert!(body.to_string().contains("nothing after it"), "{body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
    }
    // The target, and a copy within it.
    for (args, source_is_target) in [
        (json!({"lib_id": "Src:1N4001", "name": "X1"}), false),
        (json!({"symbol_name": "R", "name": "R2"}), true),
    ] {
        let (dir, _source, target) = project(SOURCE);
        std::fs::write(&target, trailing(TARGET)).unwrap();
        let mut args = args;
        if source_is_target {
            args["library_path"] = json!(target);
        }
        let (refused, body) = copy(dir.path(), &target, args).await;
        assert!(refused, "{body}");
        assert!(body.to_string().contains("nothing after it"), "{body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), trailing(TARGET));
    }
}

/// Each header KiCad does not read, as written over the fixtures' first item
/// `\t(version 20251024)\n`: KiCad reads `(version N)` as the root's first
/// item, one number and then `)`, and no `version` after it (`parseHeader`).
const BAD_HEADERS: [(&str, &str); 10] = [
    ("an extra value", "\t(version 20251024 extra)\n"),
    ("a quoted number", "\t(version \"20251024\")\n"),
    ("no number", "\t(version)\n"),
    ("a list for a number", "\t(version (20251024))\n"),
    ("a word for a number", "\t(version v10)\n"),
    ("a quoted head", "\t(\"version\" 20251024)\n"),
    ("no header", ""),
    ("another item in its place", "\t(generator 20251024)\n"),
    (
        "the header second",
        "\t(generator \"x\")\n\t(version 20251024)\n",
    ),
    (
        "the header twice",
        "\t(version 20251024)\n\t(version 20251024)\n",
    ),
];

fn with_header(library: &str, header: &str) -> String {
    const FIRST: &str = "\t(version 20251024)\n";
    assert_eq!(library.matches(FIRST).count(), 1);
    library.replacen(FIRST, header, 1)
}

/// A source or target library whose header KiCad does not read is refused
/// before writing, and a readback with such a header is a mismatch: the copy
/// would otherwise be reported for a file KiCad cannot load.
#[tokio::test]
async fn a_library_whose_header_kicad_does_not_read_is_refused() {
    let (dir, _source, target) = project(SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:Q_NMOS_GSD", "name": "BSS123"}),
    )
    .await;
    assert!(!refused, "{body}");
    let planned = std::fs::read_to_string(&target).unwrap();
    let items = [Item {
        block: String::new(),
        source_name: "Q_NMOS_GSD".to_string(),
        name: "BSS123".to_string(),
        parent: None,
    }];
    assert_eq!(copy_mismatch(&planned, &planned, &items), None);

    for (case, header) in BAD_HEADERS {
        // The source, copied into another library.
        let (dir, _source, target) = project(&with_header(SOURCE, header));
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:1N4001", "name": "X1"}),
        )
        .await;
        assert!(refused, "{case}: {body}");
        assert_eq!(body["error"]["kind"], "malformed_file", "{case}: {body}");
        assert!(
            body.to_string().contains("format version"),
            "{case}: {body}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET, "{case}");

        // The target, and a copy within it.
        for (args, source_is_target) in [
            (json!({"lib_id": "Src:1N4001", "name": "X1"}), false),
            (json!({"symbol_name": "R", "name": "R2"}), true),
        ] {
            let (dir, _source, target) = project(SOURCE);
            let bad = with_header(TARGET, header);
            std::fs::write(&target, &bad).unwrap();
            let mut args = args;
            if source_is_target {
                args["library_path"] = json!(target);
            }
            let (refused, body) = copy(dir.path(), &target, args).await;
            assert!(refused, "{case}: {body}");
            assert_eq!(body["error"]["kind"], "malformed_file", "{case}: {body}");
            assert!(
                body.to_string().contains("format version"),
                "{case}: {body}"
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), bad, "{case}");
        }

        // The readback.
        let written = with_header(&planned, header);
        let reason = copy_mismatch(&written, &planned, &items)
            .unwrap_or_else(|| panic!("{case}: a readback KiCad cannot read is a mismatch"));
        assert!(reason.contains("format version"), "{case}: {reason}");
    }
}

/// A source symbol, or a parent up its chain, that the library defines twice
/// is refused before writing, as `symbol_block` refuses it for the other
/// symbol edits: which drawing is meant cannot be told.
#[tokio::test]
async fn a_name_the_source_defines_twice_is_refused() {
    for (twice, copied) in [("Q_NMOS_GSD", "Src:Q_NMOS_GSD"), ("1N4001", "Src:1N4934")] {
        let (start, end) = symbol_block(SOURCE, twice).unwrap();
        let source = format!("{}\n\t{}", &SOURCE[..end], &SOURCE[start..]);
        assert_eq!(
            source.matches(&format!("\t(symbol \"{twice}\"\n")).count(),
            2
        );
        let (dir, _source, target) = project(&source);
        let (refused, body) =
            copy(dir.path(), &target, json!({"lib_id": copied, "name": "X1"})).await;
        assert!(refused, "{twice}: {body}");
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{twice}: {body}");
        assert_eq!(body["error"]["target"], twice, "{twice}: {body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
    }
}

/// Within one library, the source's chain is checked too, although only the
/// copy is written: a symbol whose parent is missing, copied under that
/// parent's name, would otherwise extend itself.
#[tokio::test]
async fn a_copy_within_its_library_checks_the_source_chain() {
    let link = "\t\t(extends \"1N4001\")\n";
    let broken = SOURCE.replace(link, "\t\t(extends \"Gone\")\n");
    let (dir, source, _target) = project(&broken);
    let (refused, body) = copy(
        dir.path(),
        &source,
        json!({"library_path": source, "symbol_name": "1N4933", "name": "Gone"}),
    )
    .await;
    assert!(refused, "{body}");
    assert!(
        body.to_string().contains("which the library does not have"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&source).unwrap(), broken);
}

/// A flattened copy keeps the Value `LIB_SYMBOL::Flatten` chose when it does
/// not follow the copied symbol's name, also when it is the root's name:
/// Save As renames only the symbol (`LIB_SYMBOL::SetName`) and sets the Value
/// only for `valueFollowsName` (`SYMBOL_SAVE_AS_HANDLER::DoSave`).
#[tokio::test]
async fn a_flattened_copy_keeps_a_value_that_does_not_follow_its_name() {
    let own = "(property \"Value\" \"LEAF\"";
    assert_eq!(FLATTEN_SOURCE.matches(own).count(), 1);
    let source = FLATTEN_SOURCE.replace(own, "(property \"Value\" \"BASE\"");
    let (dir, _source, target) = project(&source);
    std::fs::write(&target, EMPTY).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:LEAF", "name": "NEW", "flatten": true}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Value"], "BASE", "{body}");
    let block = written_block(&target, "NEW");
    assert!(block.contains("(property \"Value\" \"BASE\""), "{block}");
    assert!(block.contains("(symbol \"NEW_1_1\""), "{block}");
}

/// The readback check holds every symbol the copy writes to the block it
/// planned, its pins and drawing included, and lets other symbols change.
#[tokio::test]
async fn the_readback_check_compares_the_written_blocks() {
    let (dir, _source, target) = project(SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:Q_NMOS_GSD", "name": "BSS123"}),
    )
    .await;
    assert!(!refused, "{body}");
    let planned = std::fs::read_to_string(&target).unwrap();
    let items = [Item {
        block: String::new(),
        source_name: "Q_NMOS_GSD".to_string(),
        name: "BSS123".to_string(),
        parent: None,
    }];
    assert_eq!(copy_mismatch(&planned, &planned, &items), None);

    // Anything after the root, before the write or after it.
    let trailing = format!("{planned})\n");
    let reason = copy_mismatch(&trailing, &planned, &items).expect("a second root is a mismatch");
    assert!(reason.contains("one (kicad_symbol_lib"), "{reason}");
    let atom = format!("kicad_symbol_lib\n{planned}");
    let reason = copy_mismatch(&atom, &planned, &items).expect("an atom is no library");
    assert!(reason.contains("one (kicad_symbol_lib"), "{reason}");

    // The format version changed after the write: the blocks would be read
    // under another version.
    assert_eq!(planned.matches("(version 20251024)").count(), 1);
    let older = planned.replace("(version 20251024)", "(version 20241209)");
    let reason = copy_mismatch(&older, &planned, &items).expect("another version is a mismatch");
    assert!(reason.contains("format version is 20241209"), "{reason}");

    // A pin of the copy renumbered after the write.
    let (start, end) = symbol_block(&planned, "BSS123").unwrap();
    let pin = start + planned[start..end].find("(number \"1\"").unwrap();
    let lost = format!(
        "{}(number \"9\"{}",
        &planned[..pin],
        &planned[pin + "(number \"1\"".len()..]
    );
    let reason = copy_mismatch(&lost, &planned, &items).expect("a changed pin is a mismatch");
    assert!(reason.contains("pins, drawing or fields"), "{reason}");

    // A second symbol of the copy's name, with other pins, saved after the
    // planned block: the copy is no longer the one symbol of its name.
    let (start, end) = symbol_block(&planned, "BSS123").unwrap();
    let block = &planned[start..end];
    let pin = block.find("(number \"1\"").unwrap();
    let twin = format!(
        "{}(number \"9\"{}",
        &block[..pin],
        &block[pin + "(number \"1\"".len()..]
    );
    let twice = format!("{}\n\t{twin}{}", &planned[..end], &planned[end..]);
    assert_eq!(entries(&twice).len(), entries(&planned).len() + 1);
    let reason = copy_mismatch(&twice, &planned, &items).expect("a second copy is a mismatch");
    assert!(reason.contains("more than once"), "{reason}");

    // Another symbol changed: still the copy as planned.
    let (start, end) = symbol_block(&planned, "R").unwrap();
    let pin = start + planned[start..end].find("(number \"1\"").unwrap();
    let other = format!(
        "{}(number \"9\"{}",
        &planned[..pin],
        &planned[pin + "(number \"1\"".len()..]
    );
    assert_eq!(copy_mismatch(&other, &planned, &items), None);
}

/// A copy within one library keeps its parent and writes only itself; the
/// readback still requires that parent to be one symbol. A second definition
/// saved after the write, or none, leaves the copy's parent unresolved, even
/// though the copy's own block is as planned.
#[tokio::test]
async fn the_readback_check_requires_a_kept_parent_once() {
    let (dir, source, _target) = project(SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &source,
        json!({"library_path": source, "symbol_name": "1N4934", "name": "X1"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["parent"], "1N4933", "{body}");
    assert_eq!(body["copied_parents"], json!([]), "{body}");
    let planned = std::fs::read_to_string(&source).unwrap();
    let items = [Item {
        block: String::new(),
        source_name: "1N4934".to_string(),
        name: "X1".to_string(),
        parent: Some("1N4933".to_string()),
    }];
    assert_eq!(copy_mismatch(&planned, &planned, &items), None);

    let (start, end) = symbol_block(&planned, "1N4933").unwrap();
    let twice = format!(
        "{}\n\t{}{}",
        &planned[..end],
        &planned[start..end],
        &planned[end..]
    );
    let reason = copy_mismatch(&twice, &planned, &items).expect("a second parent is a mismatch");
    assert!(reason.contains("defines 2 times"), "{reason}");
    let gone = format!("{}{}", &planned[..start], &planned[end..]);
    let reason = copy_mismatch(&gone, &planned, &items).expect("a lost parent is a mismatch");
    assert!(reason.contains("defines 0 times"), "{reason}");
}

/// The readback walks the whole chain a copy within one library keeps: an
/// ancestor saved after the write to extend the copy, or a symbol below it,
/// is a loop, and an ancestor defined twice or gone leaves the chain
/// unresolved, though the copy's own block and parent are as planned. An
/// ancestor whose block changed (a pin of the root, a field of the parent)
/// is not the copy as planned either. A symbol outside the chain may still
/// change.
#[tokio::test]
async fn the_readback_check_walks_the_kept_chain() {
    let (dir, source, _target) = project(FLATTEN_SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &source,
        json!({"library_path": source, "symbol_name": "LEAF", "name": "X1"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["parent"], "MID", "{body}");
    let planned = std::fs::read_to_string(&source).unwrap();
    let items = [Item {
        block: String::new(),
        source_name: "LEAF".to_string(),
        name: "X1".to_string(),
        parent: Some("MID".to_string()),
    }];
    assert_eq!(copy_mismatch(&planned, &planned, &items), None);

    let base = "\t(symbol \"BASE\"\n";
    assert_eq!(planned.matches(base).count(), 1);
    for (back_to, chain) in [
        ("X1", "X1 -> MID -> BASE -> X1"),
        ("MID", "X1 -> MID -> BASE -> MID"),
    ] {
        let looped = planned.replacen(base, &format!("{base}\t\t(extends \"{back_to}\")\n"), 1);
        let reason = copy_mismatch(&looped, &planned, &items).expect("a loop is a mismatch");
        assert!(
            reason.contains(&format!("inherits through a loop: {chain}")),
            "{reason}"
        );
    }

    let (start, end) = symbol_block(&planned, "BASE").unwrap();
    let twice = format!(
        "{}\n\t{}{}",
        &planned[..end],
        &planned[start..end],
        &planned[end..]
    );
    let reason = copy_mismatch(&twice, &planned, &items).expect("a second ancestor is a mismatch");
    assert!(
        reason.contains("inherits from 'BASE', which the library defines 2 times"),
        "{reason}"
    );
    let gone = format!("{}{}", &planned[..start], &planned[end..]);
    let reason = copy_mismatch(&gone, &planned, &items).expect("a lost ancestor is a mismatch");
    assert!(
        reason.contains("inherits from 'BASE', which the library defines 0 times"),
        "{reason}"
    );

    let (start, end) = symbol_block(&planned, "BASE").unwrap();
    let base_block = &planned[start..end];
    assert!(base_block.contains("(number \"1\""));
    let repinned = format!(
        "{}{}{}",
        &planned[..start],
        base_block.replacen("(number \"1\"", "(number \"9\"", 1),
        &planned[end..]
    );
    let reason = copy_mismatch(&repinned, &planned, &items).expect("a changed root is a mismatch");
    assert!(
        reason.contains("symbol 'BASE', which 'X1' inherits from, is not the planned block"),
        "{reason}"
    );
    let mid_field = "(property \"Datasheet\" \"mid.pdf\"";
    assert_eq!(planned.matches(mid_field).count(), 1);
    let refielded = planned.replacen(mid_field, "(property \"Datasheet\" \"other.pdf\"", 1);
    let reason =
        copy_mismatch(&refielded, &planned, &items).expect("a changed parent is a mismatch");
    assert!(
        reason.contains("symbol 'MID', which 'X1' extends, is not the planned block"),
        "{reason}"
    );

    // LEAF, the source, is not in the copy's chain.
    let (start, end) = symbol_block(&planned, "LEAF").unwrap();
    let other = format!("{}{}", &planned[..start], &planned[end..]);
    assert_eq!(copy_mismatch(&other, &planned, &items), None);
}

/// KiCad reads a mandatory field's name in any case (`parseProperty`) and
/// writes it under its canonical name (`saveField`). Flattened, a
/// `description` on the copied symbol and a `DataSheet` on its parent are the
/// fields KiCad's own flattening takes, written as `Description` and
/// `Datasheet`; a block with two of one field is refused for flattening.
/// A lowercase `value` that is the name follows a new name.
#[tokio::test]
async fn a_mandatory_field_is_read_in_any_case() {
    let lowered = FLATTEN_SOURCE
        .replacen(
            "(property \"Description\" \"Leaf part\"",
            "(property \"description\" \"Leaf part\"",
            1,
        )
        .replacen(
            "(property \"Datasheet\" \"mid.pdf\"",
            "(property \"DataSheet\" \"mid.pdf\"",
            1,
        );
    assert_eq!(lowered.matches("(property \"description\"").count(), 1);
    assert_eq!(lowered.matches("(property \"DataSheet\"").count(), 1);
    let (dir, _source, target) = project(&lowered);
    std::fs::write(&target, EMPTY).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:LEAF", "name": "LEAF", "flatten": true}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(written_block(&target, "LEAF"), kicad_flattened("LEAF"));

    let twice = FLATTEN_SOURCE.replacen(
        "(property \"Description\" \"Leaf part\"",
        "(property \"value\" \"Other\"\n\t\t\t(at 0 0 0)\n\t\t)\n\t\t(property \"Description\" \"Leaf part\"",
        1,
    );
    assert_ne!(twice, FLATTEN_SOURCE);
    let (dir, _source, target) = project(&twice);
    std::fs::write(&target, EMPTY).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:LEAF", "name": "LEAF", "flatten": true}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
    assert!(
        body.to_string()
            .contains("'LEAF' has two Value fields, 'Value' and 'value'"),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), EMPTY);

    let lower_value = FLATTEN_SOURCE.replacen(
        "(property \"Value\" \"LEAF\"",
        "(property \"value\" \"LEAF\"",
        1,
    );
    assert_ne!(lower_value, FLATTEN_SOURCE);
    let (dir, _source, target) = project(&lower_value);
    std::fs::write(&target, EMPTY).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:LEAF", "name": "LEAF2", "flatten": true}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(
        written_block(&target, "LEAF2"),
        kicad_flattened("LEAF")
            .replace("\"LEAF\"", "\"LEAF2\"")
            .replace("\"LEAF_1_1\"", "\"LEAF2_1_1\"")
    );
}

/// The Value follows a new name exactly when it was the copied symbol's name
/// (`valueFollowsName`), whatever the field's spelling and whether it is
/// private: KiCad reads a private field's name after the keyword and a
/// mandatory name in any case (`parseProperty`). Each spelling is copied with
/// and without flattening, its Value following the name or not, and the copy
/// keeps the field's private flag.
#[tokio::test]
async fn a_value_field_follows_the_name_in_any_spelling() {
    const VALUE: &str = "(property \"Value\" \"LEAF\"";
    assert_eq!(FLATTEN_SOURCE.matches(VALUE).count(), 1);
    let mut wrong = Vec::new();
    for spelling in ["Value", "value", "VALUE"] {
        for private in [false, true] {
            for follows in [true, false] {
                for flatten in [false, true] {
                    let text = if follows { "LEAF" } else { "Other" };
                    let keyword = if private { "private " } else { "" };
                    let field = format!("(property {keyword}\"{spelling}\" \"{text}\"");
                    let source = FLATTEN_SOURCE.replacen(VALUE, &field, 1);
                    let (dir, _source, target) = project(&source);
                    std::fs::write(&target, EMPTY).unwrap();
                    let (refused, body) = copy(
                        dir.path(),
                        &target,
                        json!({"lib_id": "Src:LEAF", "name": "LEAF2", "flatten": flatten}),
                    )
                    .await;
                    let case = format!("{field} flatten={flatten}");
                    if refused {
                        wrong.push(format!("{case}: refused {body}"));
                        continue;
                    }
                    let block = written_block(&target, "LEAF2");
                    let values: Vec<_> = symbol_properties(&block, 0, block.len())
                        .unwrap()
                        .into_iter()
                        .filter(|property| is_field(&property.name, "Value"))
                        .map(|property| (property.value, property.private))
                        .collect();
                    let wanted = vec![(
                        (if follows { "LEAF2" } else { "Other" }).to_string(),
                        private,
                    )];
                    if values != wanted {
                        wrong.push(format!("{case}: {values:?}, not {wanted:?}"));
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A `project_dir` that is not a string is refused by the handler too, not
/// taken for the server's project, from which the copy would succeed.
#[tokio::test]
async fn a_malformed_project_dir_is_refused() {
    let (dir, _source, target) = project(SOURCE);
    let mut ctx = ctx();
    ctx.config.project_dir = Some(dir.path().to_path_buf());
    let args = json!({
        "lib_id": "Src:1N4001",
        "name": "X1",
        "target_library_path": target,
        "project_dir": 7
    });
    let result = handle_copy_symbol(&args, &ctx).await.unwrap();
    assert!(result.is_error, "{result:?}");
    let text = match result.content.first() {
        Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
        other => panic!("expected text, got {other:?}"),
    };
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "project_dir", "{body}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);

    // Omitted, the server's project resolves the lib_id.
    let mut args = args;
    args.as_object_mut().unwrap().remove("project_dir");
    let result = handle_copy_symbol(&args, &ctx).await.unwrap();
    assert!(!result.is_error, "{result:?}");
}

/// A source selector that is not a string is refused by the handler too,
/// not taken for absent: beside a valid `lib_id`, `library_path: 7` would
/// otherwise leave the `lib_id` to be copied, and the other way round.
#[tokio::test]
async fn a_malformed_source_selector_is_refused() {
    let (dir, source, target) = project(SOURCE);
    for (selectors, field) in [
        (
            json!({"lib_id": "Src:1N4001", "library_path": 7}),
            "library_path",
        ),
        (
            json!({"lib_id": "Src:1N4001", "symbol_name": 7}),
            "symbol_name",
        ),
        (
            json!({"lib_id": 7, "library_path": source, "symbol_name": "1N4001"}),
            "lib_id",
        ),
    ] {
        let mut args = selectors.clone();
        args["name"] = json!("X1");
        let (refused, body) = copy(dir.path(), &target, args).await;
        assert!(refused, "{selectors}: {body}");
        assert_eq!(
            body["error"]["kind"], "invalid_argument",
            "{selectors}: {body}"
        );
        assert_eq!(body["error"]["field"], field, "{selectors}: {body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
    }
}

/// A custom field position KiCad cannot hold in its `int` coordinates is
/// refused when flattening, before writing, instead of overflowing; a
/// negative one is kept.
#[tokio::test]
async fn a_field_position_out_of_range_is_refused() {
    let field = "\t\t(property \"Sim.Device\" \"D\"\n\t\t\t(at 0 0 0)\n";
    assert_eq!(SOURCE.matches(field).count(), 1);
    for (y, refused_as) in [
        ("-1e30", Some("cannot hold")),
        ("1e30", Some("cannot hold")),
        ("inf", Some("cannot hold")),
        ("-25.4", None),
    ] {
        let at = format!("\t\t(property \"Sim.Device\" \"D\"\n\t\t\t(at 0 {y} 0)\n");
        let (dir, _source, target) = project(&SOURCE.replace(field, &at));
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:1N4934", "name": "X1", "flatten": true}),
        )
        .await;
        match refused_as {
            Some(reason) => {
                assert!(refused, "{y}: {body}");
                assert!(body.to_string().contains(reason), "{y}: {body}");
                assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET, "{y}");
            }
            None => assert!(!refused, "{y}: {body}"),
        }
    }
}

/// A `tools/call` of `copy_symbol` that must capture no issue report: none
/// of these answers is a fault of Copperpour's.
async fn served_call(arguments: serde_json::Value) -> (bool, serde_json::Value) {
    let (is_error, body, captured) = served(arguments).await;
    assert_eq!(captured, 0, "{body}");
    (is_error, body)
}

/// A `tools/call` of `copy_symbol`: whether it answered with `isError`, its
/// answer parsed, and how many issue reports it captured in the handler's
/// own store (none without issue reporting).
async fn served(arguments: serde_json::Value) -> (bool, serde_json::Value, usize) {
    let handler = crate::mcp::handler::McpHandler::new(ServerConfig {
        ipc_address: "ipc:///nonexistent-copperpour-test-835.sock".to_string(),
        eager_toolsets: true,
        ..Default::default()
    })
    .await
    .unwrap();
    #[cfg(feature = "issue-reporting")]
    let store = tempfile::tempdir().unwrap();
    #[cfg(feature = "issue-reporting")]
    let reporter = {
        use crate::issue_reporting::{IssueReporter, IssueReportingConfig};
        let reporter = Arc::new(IssueReporter::with_overrides(
            IssueReportingConfig {
                enabled: true,
                capture: true,
                automatic: false,
            },
            None,
            Some(store.path().join("pending-reports")),
            None,
            None,
            "stdio".into(),
            None,
        ));
        handler.set_issue_reporter(reporter.clone());
        reporter
    };
    let reply = handler
        .handle_message(json!({
            "jsonrpc": "2.0",
            "id": 835,
            "method": "tools/call",
            "params": { "name": "copy_symbol", "arguments": arguments }
        }))
        .await
        .unwrap();
    let result = reply.result.expect("tools/call returned a JSON-RPC result");
    #[cfg(feature = "issue-reporting")]
    let captured = reporter.list_pending().len();
    #[cfg(not(feature = "issue-reporting"))]
    let captured = 0;
    let is_error = result["isError"].as_bool().unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let parsed = serde_json::from_str::<serde_json::Value>(text).unwrap_or(json!({ "text": text }));
    (is_error, parsed, captured)
}

/// Refusals through `tools/call`, as a client sees them: an argument the
/// schema does not have, a taken name, a broken parent chain, a source in
/// another format version, a source that defines the symbol twice and a
/// target that is no `.kicad_sym` each answer
/// with `isError`, their kind and a diagnostic, capture no issue report, and
/// leave the target as it was. A copy without them is written.
#[tokio::test]
async fn served_refusals_leave_the_target_unchanged() {
    let link = "\t\t(extends \"1N4001\")\n";
    let (dir, source, target) = project(&SOURCE.replace(link, "\t\t(extends \"Gone\")\n"));
    let older = dir.path().join("Older.kicad_sym");
    std::fs::write(
        &older,
        SOURCE.replace("(version 20251024)", "(version 20241209)"),
    )
    .unwrap();
    let not_a_library = dir.path().join("Parts.lib");
    let twice = dir.path().join("Twice.kicad_sym");
    let (start, end) = symbol_block(SOURCE, "1N4001").unwrap();
    std::fs::write(
        &twice,
        format!("{}\n\t{}", &SOURCE[..end], &SOURCE[start..]),
    )
    .unwrap();
    let base = json!({
        "library_path": source,
        "symbol_name": "1N4001",
        "target_library_path": target,
        "name": "X1"
    });
    let with = |extra: serde_json::Value| {
        let mut args = base.clone();
        for (key, value) in extra.as_object().unwrap() {
            args[key] = value.clone();
        }
        args
    };
    for (args, kind, field, diagnostic) in [
        (
            with(json!({"field_order": ["Value"]})),
            "invalid_argument",
            Some("field_order"),
            "'field_order' was unexpected",
        ),
        (
            with(json!({"name": "R"})),
            "invalid_argument",
            Some("name"),
            "already has a symbol named 'R'",
        ),
        (
            with(json!({"symbol_name": "1N4933"})),
            "malformed_file",
            None,
            "which the library does not have",
        ),
        (
            with(json!({"library_path": older})),
            "plan_blocked",
            None,
            "format version (20251024) is not the source library's (20241209)",
        ),
        (
            with(json!({"library_path": twice})),
            "ambiguous_target",
            None,
            "defines 2 symbols named '1N4001'",
        ),
        (
            with(json!({"target_library_path": not_a_library})),
            "invalid_argument",
            Some("target_library_path"),
            "does not end in .kicad_sym",
        ),
    ] {
        let (refused, body) = served_call(args.clone()).await;
        assert!(refused, "{args}: {body}");
        assert_eq!(body["error"]["kind"], kind, "{args}: {body}");
        if let Some(field) = field {
            assert_eq!(body["error"]["field"], field, "{args}: {body}");
        }
        assert!(body.to_string().contains(diagnostic), "{args}: {body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET, "{args}");
        assert!(!not_a_library.exists(), "{args}");
    }
    let (refused, body) = served_call(base).await;
    assert!(!refused, "{body}");
    assert_eq!(body["success"], true, "{body}");
    assert_eq!(body["name"], "X1", "{body}");
    assert_eq!(body["properties"]["Value"], "X1", "{body}");
    let written = std::fs::read_to_string(&target).unwrap();
    assert!(symbol_block(&written, "X1").is_ok(), "{written}");
    assert!(symbol_block(&written, "R").is_ok(), "{written}");
    drop(dir);
}

/// `source` with the symbol `old` and its unit blocks named `new`; its fields
/// and the `(extends …)` of other symbols stay as they are.
fn spelled(source: &str, old: &str, new: &str) -> String {
    source
        .replace(
            &format!("(symbol \"{old}\"\n"),
            &format!("(symbol \"{new}\"\n"),
        )
        .replace(&format!("(symbol \"{old}_"), &format!("(symbol \"{new}_"))
}

/// KiCad reads `{slash}` as '/' in a symbol's name and in its `(extends …)`
/// (`parseLibSymbol`), so `D{slash}1` and `D/1` are one symbol: a parent
/// written in the other spelling is found, also by the readback check, and
/// the source symbol is found by either; a library with both spellings is
/// ambiguous; a copy or a parent that would take a name the target has in the
/// other spelling is refused; the Value follows the name as KiCad read it.
#[tokio::test]
async fn kicads_slash_escape_names_the_same_symbol() {
    let link = "(extends \"1N4001\")";
    // A parent in the other spelling, either way round.
    for (block, extends) in [("D{slash}1", "D/1"), ("D/1", "D{slash}1")] {
        let source =
            spelled(SOURCE, "1N4001", block).replace(link, &format!("(extends \"{extends}\")"));
        let (dir, _source, target) = project(&source);
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:1N4934", "name": "X1"}),
        )
        .await;
        assert!(!refused, "{block}: {body}");
        assert_eq!(
            body["copied_parents"],
            json!([block, "1N4933"]),
            "{block}: {body}"
        );
        let written = std::fs::read_to_string(&target).unwrap();
        assert!(symbol_block(&written, block).is_ok(), "{block}: {written}");
    }

    // The source symbol by the other spelling.
    let source = spelled(SOURCE, "1N4001", "D{slash}1");
    let (dir, _source, target) = project(&source);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:D/1", "name": "X2"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["name"], "X2", "{body}");

    // Both spellings in one library.
    let (start, end) = symbol_block(SOURCE, "1N4001").unwrap();
    let both = format!(
        "{}\n\t{}",
        &SOURCE[..end],
        spelled(&SOURCE[start..], "1N4001", "D/1")
    );
    let both = spelled(&both, "1N4001", "D{slash}1");
    let (dir, _source, target) = project(&both);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:D/1", "name": "X3"}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);

    // A copy, or a parent, whose name the target has in the other spelling.
    for (taken, copied, name, diagnostic) in [
        (
            "R{slash}1",
            "Src:Q_NMOS_GSD",
            "R/1",
            "already has a symbol named 'R/1'",
        ),
        (
            "R/1",
            "Src:Q_NMOS_GSD",
            "R{slash}1",
            "already has a symbol named 'R{slash}1'",
        ),
        ("D/1", "Src:1N4933", "X4", "needs its parent 'D{slash}1'"),
    ] {
        let source =
            spelled(SOURCE, "1N4001", "D{slash}1").replace(link, "(extends \"D{slash}1\")");
        let (dir, _source, target) = project(&source);
        let kept = spelled(TARGET, "R", taken);
        std::fs::write(&target, &kept).unwrap();
        let (refused, body) =
            copy(dir.path(), &target, json!({"lib_id": copied, "name": name})).await;
        assert!(refused, "{taken}: {body}");
        assert_eq!(body["error"]["kind"], "invalid_argument", "{taken}: {body}");
        assert_eq!(body["error"]["field"], "name", "{taken}: {body}");
        assert!(body.to_string().contains(diagnostic), "{taken}: {body}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), kept);
    }

    // The Value follows the name KiCad read, '/' and all; a Value written with
    // `{slash}` is text, not that name.
    for (value, follows) in [("D/1", true), ("D{slash}1", false)] {
        let source = spelled(SOURCE, "1N4001", "D{slash}1").replacen(
            "(property \"Value\" \"1N4001\"",
            &format!("(property \"Value\" \"{value}\""),
            1,
        );
        let (dir, _source, target) = project(&source);
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"lib_id": "Src:D/1", "name": "X5"}),
        )
        .await;
        assert!(!refused, "{value}: {body}");
        let expected = if follows { "X5" } else { value };
        assert_eq!(body["properties"]["Value"], expected, "{value}: {body}");
    }
    // A Value that follows a name with `{slash}` takes the name KiCad reads,
    // so it follows the name again on the next copy.
    let (dir, _source, target) = project(SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:1N4001", "name": "X{slash}7"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Value"], "X/7", "{body}");
    let written = std::fs::read_to_string(&target).unwrap();
    let (start, end) = symbol_block(&written, "X{slash}7").unwrap();
    assert!(
        written[start..end].contains("(property \"Value\" \"X/7\""),
        "{written}"
    );
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"library_path": target, "symbol_name": "X/7", "name": "X8"}),
    )
    .await;
    assert!(!refused, "{body}");
    assert_eq!(body["properties"]["Value"], "X8", "{body}");
    // The readback reads names as KiCad does: a second definition of the copy,
    // or of the parent a copy within one library keeps, saved after the write
    // in the other spelling, is a mismatch.
    let (dir, _source, target) = project(SOURCE);
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:Q_NMOS_GSD", "name": "Q/1"}),
    )
    .await;
    assert!(!refused, "{body}");
    let planned = std::fs::read_to_string(&target).unwrap();
    let items = [Item {
        block: String::new(),
        source_name: "Q_NMOS_GSD".to_string(),
        name: "Q/1".to_string(),
        parent: None,
    }];
    let (start, end) = symbol_block(&planned, "Q/1").unwrap();
    let twice = format!(
        "{}\n\t{}{}",
        &planned[..end],
        spelled(&planned[start..end], "Q/1", "Q{slash}1"),
        &planned[end..]
    );
    let reason = copy_mismatch(&twice, &planned, &items).expect("a second copy is a mismatch");
    assert!(reason.contains("more than once"), "{reason}");

    let source = spelled(SOURCE, "1N4001", "D{slash}1").replace(link, "(extends \"D{slash}1\")");
    let (dir, source, _target) = project(&source);
    let (refused, body) = copy(
        dir.path(),
        &source,
        json!({"library_path": source, "symbol_name": "1N4933", "name": "X6"}),
    )
    .await;
    assert!(!refused, "{body}");
    let planned = std::fs::read_to_string(&source).unwrap();
    let items = [Item {
        block: String::new(),
        source_name: "1N4933".to_string(),
        name: "X6".to_string(),
        parent: Some("D{slash}1".to_string()),
    }];
    assert_eq!(copy_mismatch(&planned, &planned, &items), None);
    let (start, end) = symbol_block(&planned, "D{slash}1").unwrap();
    let twice = format!(
        "{}\n\t{}{}",
        &planned[..end],
        spelled(&planned[start..end], "D{slash}1", "D/1"),
        &planned[end..]
    );
    let reason = copy_mismatch(&twice, &planned, &items).expect("a second parent is a mismatch");
    assert!(reason.contains("defines 2 times"), "{reason}");
}

/// A field without a quoted name and value is refused for every copied
/// block: the copy under a new name, a copy under its own name in another
/// library, and a parent the chain brings along under its own name.
#[tokio::test]
async fn a_malformed_field_is_refused_under_any_name() {
    let value = "\t\t(property \"Value\" \"1N4001\"";
    assert_eq!(SOURCE.matches(value).count(), 1);
    let source = SOURCE.replace(value, &format!("\t\t(property \"Vendor\")\n{value}"));
    for (copied, name) in [
        ("Src:1N4001", "X1"),
        ("Src:1N4001", "1N4001"),
        ("Src:1N4933", "X1"),
    ] {
        let (dir, _source, target) = project(&source);
        let (refused, body) =
            copy(dir.path(), &target, json!({"lib_id": copied, "name": name})).await;
        assert!(refused, "{copied} as {name}: {body}");
        assert_eq!(
            body["error"]["kind"], "malformed_file",
            "{copied} as {name}: {body}"
        );
        assert!(
            body.to_string()
                .contains("'1N4001': it holds a field without a quoted name"),
            "{copied} as {name}: {body}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
    }
}

/// A source given by a link to the target is still held to a source's
/// extension: `Alias.txt` naming the target library is refused, while
/// `Alias.kicad_sym` naming it copies within that library.
#[cfg(unix)]
#[tokio::test]
async fn a_source_linked_to_the_target_needs_its_extension() {
    let (dir, _source, target) = project(SOURCE);
    for (alias, accepted) in [("Alias.txt", false), ("Alias.kicad_sym", true)] {
        let link = dir.path().join(alias);
        std::os::unix::fs::symlink(&target, &link).unwrap();
        std::fs::write(&target, TARGET).unwrap();
        let (refused, body) = copy(
            dir.path(),
            &target,
            json!({"library_path": link, "symbol_name": "R", "name": "R2"}),
        )
        .await;
        if accepted {
            assert!(!refused, "{alias}: {body}");
            assert_eq!(body["parent"], serde_json::Value::Null, "{alias}: {body}");
            let written = std::fs::read_to_string(&target).unwrap();
            assert!(symbol_block(&written, "R2").is_ok(), "{alias}: {written}");
        } else {
            assert!(refused, "{alias}: {body}");
            assert_eq!(body["error"]["kind"], "invalid_argument", "{alias}: {body}");
            assert_eq!(body["error"]["field"], "library_path", "{alias}: {body}");
            assert!(
                body.to_string().contains("does not end in .kicad_sym"),
                "{alias}: {body}"
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
        }
    }
}

/// A target given as a symbolic link is refused before writing: the
/// replacing rename would put the copy in place of the link and leave the
/// library it names unchanged.
#[cfg(unix)]
#[tokio::test]
async fn a_symbolic_link_as_target_is_refused() {
    let (dir, _source, target) = project(SOURCE);
    let link = dir.path().join("Alias.kicad_sym");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &link,
        json!({"lib_id": "Src:1N4001", "name": "X1"}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_write_target", "{body}");
    assert!(std::fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);
}

/// A source or target that is not a regular file, such as a directory or a
/// FIFO, is refused before anything reads it: a FIFO would wait for a writer.
/// A directory stands in for both, as a FIFO cannot be made on every system.
#[tokio::test]
async fn a_source_or_target_that_is_no_regular_file_is_refused() {
    let (dir, _source, target) = project(SOURCE);
    let folder = dir.path().join("Folder.kicad_sym");
    std::fs::create_dir(&folder).unwrap();

    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"library_path": folder, "symbol_name": "1N4001", "name": "X1"}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], "library_path", "{body}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), TARGET);

    let (refused, body) = copy(
        dir.path(),
        &folder,
        json!({"lib_id": "Src:1N4001", "name": "X1"}),
    )
    .await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], "invalid_write_target", "{body}");
    assert!(body.to_string().contains("not a regular file"), "{body}");
    assert!(folder.is_dir());
}

/// A fresh project for the copy of `Q_NMOS_GSD` as `BSS123`, its target, and
/// the library as that copy writes it with a pin of `BSS123` renumbered: the
/// save of another program after the copy's write.
async fn a_save_after_the_copy() -> (tempfile::TempDir, std::path::PathBuf, String) {
    // The library as the copy writes it, from a project of its own.
    let (dir, _source, target) = project(SOURCE);
    let args = json!({"lib_id": "Src:Q_NMOS_GSD", "name": "BSS123"});
    let (refused, body) = copy(dir.path(), &target, args).await;
    assert!(!refused, "{body}");
    let planned = std::fs::read_to_string(&target).unwrap();
    let (start, end) = symbol_block(&planned, "BSS123").unwrap();
    let pin = start + planned[start..end].find("(number \"1\"").unwrap();
    let saved = format!(
        "{}(number \"9\"{}",
        &planned[..pin],
        &planned[pin + "(number \"1\"".len()..]
    );

    let (dir, _source, target) = project(SOURCE);
    (dir, target, saved)
}

/// The copy as served through `tools/call` into `target` of `dir`.
fn served_copy_args(dir: &std::path::Path, target: &std::path::Path) -> serde_json::Value {
    json!({
        "lib_id": "Src:Q_NMOS_GSD",
        "project_dir": dir,
        "target_library_path": target,
        "name": "BSS123"
    })
}

/// The answer to a copy whose library another program saved after the
/// replace: uncertain, with the advice to reload, and that save kept.
fn assert_uncertain_and_kept(body: &serde_json::Value, target: &std::path::Path, saved: &str) {
    assert!(
        !copperpour_sexp::writer::test_hooks::armed(target)
            && !crate::tools::symbol_fields::reread_hook::armed(target),
        "the copy never reached its readback: {body}"
    );
    assert_eq!(
        body["error"]["kind"], "mutation_outcome_uncertain",
        "{body}"
    );
    assert_eq!(body["error"]["operation"], "copy_symbol", "{body}");
    // The writer's readback and the copy's own word it differently.
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.to_lowercase().contains("reload and inspect")),
        "{body}"
    );
    assert_eq!(std::fs::read_to_string(target).unwrap(), saved);
}

/// A library that another program saves right after the copy replaced it,
/// with a pin of the copy renumbered, fails the readback after publication:
/// the outcome is uncertain, the answer says to reload, and that program's
/// save is kept. Saved right after the rename, the writer's own readback
/// sees it first.
#[tokio::test]
async fn a_pin_changed_after_the_write_leaves_the_outcome_uncertain() {
    let (dir, target, saved) = a_save_after_the_copy().await;
    copperpour_sexp::writer::test_hooks::save_after_replace(&target, saved.clone());
    let args = json!({"lib_id": "Src:Q_NMOS_GSD", "name": "BSS123"});
    let (refused, body) = copy(dir.path(), &target, args).await;
    assert!(refused, "{body}");
    assert_uncertain_and_kept(&body, &target, &saved);
}

/// The same through `tools/call`, as a client sees it: `isError`, the
/// uncertain outcome and its advice survive the served dispatch. Unlike the
/// expected refusals, it is captured as an issue report.
#[tokio::test]
async fn a_served_copy_changed_after_the_write_is_uncertain() {
    let (dir, target, saved) = a_save_after_the_copy().await;
    copperpour_sexp::writer::test_hooks::save_after_replace(&target, saved.clone());
    let (refused, body, captured) = served(served_copy_args(dir.path(), &target)).await;
    assert!(refused, "{body}");
    assert_uncertain_and_kept(&body, &target, &saved);
    if cfg!(feature = "issue-reporting") {
        assert_eq!(captured, 1, "{body}");
    }
}

/// Saved after the writer verified its bytes, before the copy reads the
/// library back for its own check: only that check sees the renumbered pin.
/// Served, the answer is uncertain for the copy's own reason, with the advice
/// to reload, and the other program's save is kept.
#[tokio::test]
async fn a_served_copy_changed_before_its_own_check_is_uncertain() {
    let (dir, target, saved) = a_save_after_the_copy().await;
    crate::tools::symbol_fields::reread_hook::save_before_reread(&target, saved.clone());
    let (refused, body, captured) = served(served_copy_args(dir.path(), &target)).await;
    assert!(refused, "{body}");
    assert_uncertain_and_kept(&body, &target, &saved);
    assert!(
        body["error"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("pins, drawing or fields differ")),
        "{body}"
    );
    if cfg!(feature = "issue-reporting") {
        assert_eq!(captured, 1, "{body}");
    }
}

/// In a library written on one line, a copy that KiCad's save order puts
/// before an existing symbol goes right before that symbol, inside the root,
/// not at the start of the line, which is outside it. `derive_symbol` places
/// its symbol through the same `insert_in_save_order`.
#[tokio::test]
async fn a_copy_before_a_symbol_on_the_librarys_only_line_lands_inside_it() {
    let one_line = "(kicad_symbol_lib (version 20251024) (generator \"kicad_symbol_editor\") \
                    (generator_version \"10.0\") (symbol \"Z\" (exclude_from_sim no) \
                    (in_bom yes) (on_board yes)))\n";
    let (dir, _source, target) = project(SOURCE);
    std::fs::write(&target, one_line).unwrap();
    let (refused, body) = copy(
        dir.path(),
        &target,
        json!({"lib_id": "Src:1N4001", "name": "1N4001"}),
    )
    .await;
    assert!(!refused, "{body}");
    let written = std::fs::read_to_string(&target).unwrap();
    assert!(written.starts_with("(kicad_symbol_lib "), "{written}");
    let names: Vec<String> = entries(&written)
        .into_iter()
        .map(|entry| entry.name)
        .collect();
    assert_eq!(names, ["1N4001", "Z"], "{written}");
    assert!(
        written
            .ends_with("\n\t(symbol \"Z\" (exclude_from_sim no) (in_bom yes) (on_board yes)))\n"),
        "{written}"
    );
}
