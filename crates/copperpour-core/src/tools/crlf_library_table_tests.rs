//! The CRLF table of #1513 for the library tools: symbol libraries,
//! footprints and library tables, as `crlf_table_tests` checks sheets and
//! boards. Each row calls one tool through served `tools/call` on a KiCad file
//! whose every line ends in CRLF, and checks that the tool made its edit and
//! left every line ending in CRLF.

use super::crlf_table_tests::{breaks_other_than_crlf, call, crlf_fixture, Row};
use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_sexp::writer::find_balanced_block;
use copperpour_sexp::{parse_sexp, SexpNode};
use serde_json::json;
use std::path::Path;

/// KiCad 10's `Device:R` alone (`copy_symbol_kicad10.README.md`).
const SYMBOLS: &str = "copperpour-core/tests/fixtures/copy_symbol_kicad10.target.kicad_sym";
/// KiCad's stock `Fiber_Optic` library in the KiCad 7 format, whose symbols
/// omit `exclude_from_sim` and `in_pos_files` (`fiber_optic_kicad7.README.md`).
const SYMBOLS_KICAD7: &str = "copperpour-core/tests/fixtures/fiber_optic_kicad7.kicad_sym";
/// A project table KiCad 10.0.8 saved (`disabled_symbol_library_kicad10/README.md`).
const SYMBOL_TABLE: &str =
    "copperpour-core/tests/fixtures/disabled_symbol_library_kicad10/sym-lib-table";
/// The stock `R_0603_1608Metric`, saved by KiCad (`footprint_fields_kicad10.README.md`).
const FOOTPRINT: &str = "copperpour-core/tests/fixtures/footprint_fields_kicad10.source.kicad_mod";
/// A footprint without a description or tags (`create_footprint_kicad10.README.md`).
const FOOTPRINT_THT: &str = "copperpour-core/tests/fixtures/create_footprint_tht_kicad10.kicad_mod";
/// The stock VQFN-20, whose exposed pad 21 is a `rect` (`custom_pad_edit_kicad10.README.md`).
const FOOTPRINT_VQFN: &str =
    "copperpour-core/tests/fixtures/custom_pad_edit_before_kicad10.kicad_mod";
/// A stock footprint with one 3D model (`footprint_models_kicad10.README.md`).
const FOOTPRINT_MODEL: &str =
    "copperpour-core/tests/fixtures/footprint_models_source_kicad10.kicad_mod";

const ROWS: &[Row] = &[
    Row {
        tool: "create_symbol",
        fixture: SYMBOLS,
        arguments: |path| {
            json!({
                "library_path": path,
                "name": "CRLF_TEST",
                "reference_prefix": "U",
                "pins": [{ "number": "1", "name": "A", "type": "passive" }],
            })
        },
        edited: |after| assert_eq!(symbol_names(after), ["R", "CRLF_TEST"]),
    },
    // A library without `(generator_version …)`, which create_symbol adds.
    Row {
        tool: "create_symbol",
        fixture: SYMBOLS,
        arguments: |path| {
            let library = std::fs::read_to_string(path).unwrap();
            let without = library.replace("\r\n\t(generator_version \"10.0\")", "");
            assert_ne!(without, library);
            std::fs::write(path, without).unwrap();
            json!({
                "library_path": path,
                "name": "CRLF_TEST",
                "reference_prefix": "U",
                "pins": [{ "number": "1", "name": "A", "type": "passive" }],
            })
        },
        edited: |after| {
            let library = parse_sexp(after).expect("the written library parses");
            assert_eq!(library.find_str("generator_version"), Some("10.0"));
            assert_eq!(symbol_names(after), ["R", "CRLF_TEST"]);
        },
    },
    // A new field, and an attribute the KiCad 7 header omits, on lines of
    // their own.
    Row {
        tool: "set_symbol_properties",
        fixture: SYMBOLS_KICAD7,
        arguments: |path| {
            json!({
                "library_path": path,
                "symbol_name": "AFBR-1624Z",
                "fields": { "MPN": "X123" },
                "in_pos_files": false,
            })
        },
        edited: |after| {
            let symbol = top_level_symbol(after, "AFBR-1624Z");
            assert!(symbol.contains("(property \"MPN\" \"X123\""), "{symbol}");
            assert!(symbol.contains("(in_pos_files no)"), "{symbol}");
        },
    },
    // copy_symbol and derive_symbol set fields through set_symbol_properties'
    // edit, after writing the new symbol in the library's line ending.
    Row {
        tool: "copy_symbol",
        fixture: SYMBOLS,
        arguments: |path| {
            json!({
                "library_path": path,
                "symbol_name": "R",
                "target_library_path": path,
                "name": "R_COPY",
                "fields": { "MPN": "X123" },
            })
        },
        edited: |after| {
            let symbol = top_level_symbol(after, "R_COPY");
            assert!(symbol.contains("(property \"MPN\" \"X123\""), "{symbol}");
        },
    },
    Row {
        tool: "derive_symbol",
        fixture: SYMBOLS,
        arguments: |path| {
            json!({
                "library_path": path,
                "parent": "R",
                "name": "R_DERIVED",
                "fields": { "MPN": "X123" },
            })
        },
        edited: |after| {
            let symbol = top_level_symbol(after, "R_DERIVED");
            assert!(symbol.contains("(property \"MPN\" \"X123\""), "{symbol}");
        },
    },
    Row {
        tool: "register_symbol_library",
        fixture: SYMBOL_TABLE,
        arguments: |path| {
            let directory = Path::new(path).parent().unwrap();
            json!({
                "library_path": directory.join("My.kicad_sym"),
                "nickname": "My",
                "scope": "project",
                "project": directory.join("crlf.kicad_pro"),
            })
        },
        edited: |after| {
            let table = parse_sexp(after).expect("the written table parses");
            let names: Vec<_> = table
                .find_all("lib")
                .iter()
                .filter_map(|lib| lib.find_str("name"))
                .map(str::to_owned)
                .collect();
            assert_eq!(names, ["Device", "Connector", "My"]);
        },
    },
    Row {
        tool: "edit_footprint_pad",
        fixture: FOOTPRINT_VQFN,
        arguments: |path| json!({ "footprint_path": path, "pad_number": "21", "shape": "roundrect" }),
        edited: |after| {
            let pad = pad(after, "21");
            assert!(pad.starts_with("(pad \"21\" smd roundrect"), "{pad}");
            assert!(pad.contains("(roundrect_rratio 0.25)"), "{pad}");
        },
    },
    // A new description, and the Value hidden, each on a new line.
    Row {
        tool: "set_footprint_metadata",
        fixture: FOOTPRINT_THT,
        arguments: |path| {
            json!({
                "footprint_path": path,
                "description": "CRLF",
                "field_placements": { "Value": { "hide": true } },
            })
        },
        edited: |after| {
            let footprint = parse_sexp(after).expect("the written footprint parses");
            assert_eq!(footprint.find_str("descr"), Some("CRLF"));
            let value = footprint
                .find_all("property")
                .into_iter()
                .find(|property| property.get(1).and_then(SexpNode::as_str) == Some("Value"))
                .expect("a Value field");
            assert!(value.find("hide").is_some(), "{after}");
        },
    },
    Row {
        tool: "set_footprint_graphics",
        fixture: FOOTPRINT,
        arguments: |path| {
            json!({
                "footprint_path": path,
                "selector": { "layer": "F.SilkS" },
                "mode": "append",
                "graphics": [{
                    "type": "line",
                    "start": { "x": 0, "y": 0 },
                    "end": { "x": 1, "y": 0 },
                    "stroke_width_mm": 0.12,
                }],
            })
        },
        edited: |after| assert!(after.contains("(end 1 0)"), "{after}"),
    },
    Row {
        tool: "set_footprint_models",
        fixture: FOOTPRINT_MODEL,
        arguments: |path| {
            json!({
                "footprint_path": path,
                "mode": "append",
                "models": [{ "path": "${KICAD10_3DMODEL_DIR}/CRLF.step" }],
            })
        },
        edited: |after| {
            let footprint = parse_sexp(after).expect("the written footprint parses");
            assert_eq!(footprint.find_all("model").len(), 2, "{after}");
        },
    },
];

/// The names of a symbol library's symbols, in file order.
fn symbol_names(source: &str) -> Vec<String> {
    let library = parse_sexp(source).expect("the written library parses");
    library
        .children()
        .unwrap()
        .iter()
        .filter(|child| child.head() == Some("symbol"))
        .filter_map(|symbol| symbol.get(1).and_then(SexpNode::as_str).map(str::to_owned))
        .collect()
}

/// The text of the library's symbol `name`.
fn top_level_symbol<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source.find(&format!("(symbol \"{name}\"")).unwrap();
    let (start, end) = find_balanced_block(source, start).unwrap();
    &source[start..end]
}

/// The text of the footprint's pad `number`.
fn pad<'a>(source: &'a str, number: &str) -> &'a str {
    let start = source.find(&format!("(pad \"{number}\"")).unwrap();
    let (start, end) = find_balanced_block(source, start).unwrap();
    &source[start..end]
}

#[tokio::test]
async fn every_library_row_keeps_a_crlf_file_crlf() {
    let handler = McpHandler::new(ServerConfig {
        ipc_address: String::new(),
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");
    for row in ROWS {
        let directory = tempfile::tempdir().unwrap();
        let file_name = Path::new(row.fixture).file_name().unwrap();
        let path = directory.path().join(file_name);
        let before = crlf_fixture(row.fixture);
        assert_eq!(
            breaks_other_than_crlf(&before),
            0,
            "{}: the fixture",
            row.tool
        );
        std::fs::write(&path, &before).unwrap();

        let result = call(&handler, row.tool, (row.arguments)(&path.to_string_lossy())).await;
        assert_ne!(result["isError"], json!(true), "{}: {result}", row.tool);

        let after = std::fs::read_to_string(&path).unwrap();
        (row.edited)(&after);
        assert_eq!(
            breaks_other_than_crlf(&after),
            0,
            "{}: a line break other than CRLF",
            row.tool
        );
    }
}
