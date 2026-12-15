//! The CRLF table of #1513. Each row calls one tool through served
//! `tools/call`, with KiCad closed, on a file whose every line ends in CRLF, as
//! KiCad saves it on Windows. It checks that the tool made its edit and left
//! every line of the file ending in CRLF: no bare LF and no lone CR. Each later
//! #1513 PR adds the rows of the tools it fixes. A file a tool creates, such as
//! a new sheet's own file, is new and written in LF; only the file it edits is
//! checked here.

use crate::mcp::handler::McpHandler;
use crate::tools::ServerConfig;
use copperpour_sexp::writer::find_balanced_block;
use copperpour_sexp::{parse_sexp, SexpNode};
use serde_json::{json, Value};
use std::path::Path;

/// A root sheet with KiCad's footer, as KiCad wrote it (`crlf_table/README.md`).
const SCHEMATIC: &str =
    "copperpour-core/tests/fixtures/crlf_table/RoyalBlue54L-NFC-Antenna.kicad_sch";
/// A sheet whose symbols record their project, which the power tools check
/// (`power_on_pin_kicad10.README.md`); the demo's record an empty one.
const POWER: &str = "copperpour-core/tests/fixtures/power_on_pin_kicad10.kicad_sch";
/// pcbnew's save; its CRLF form is KiCad's own Windows save
/// (`title_block/README.md`, "Line endings").
const BOARD: &str = "copperpour-sexp/tests/fixtures/title_block/board.kicad_pcb";

pub(super) struct Row {
    pub(super) tool: &'static str,
    pub(super) fixture: &'static str,
    /// The tool's arguments, given the path of the copy it edits.
    pub(super) arguments: fn(&str) -> Value,
    /// Asserts that the written file holds the tool's edit.
    pub(super) edited: fn(&str),
}

const ROWS: &[Row] = &[
    Row {
        tool: "set_schematic_title_block",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "company": "ACME", "comment_1": "CRLF" }),
        edited: title_block_edited,
    },
    Row {
        tool: "set_board_title_block",
        fixture: BOARD,
        arguments: |path| json!({ "board": path, "company": "ACME", "comment_1": "CRLF" }),
        edited: title_block_edited,
    },
    Row {
        tool: "add_hierarchical_sheet",
        fixture: SCHEMATIC,
        arguments: |path| {
            json!({
                "schematic": path,
                "sheet_file": "child.kicad_sch",
                "sheet_name": SHEET_NAME,
                "x": 150.0,
                "y": 50.0,
            })
        },
        edited: |after| {
            // Written escaped, the name with a line break reads back whole.
            let names = sheet_names(after);
            assert_eq!(names.iter().filter(|name| *name == SHEET_NAME).count(), 1);
        },
    },
    Row {
        tool: "edit_schematic_component",
        fixture: SCHEMATIC,
        arguments: |path| {
            json!({
                "schematic": path,
                "reference": "J1",
                "field_placements": { "Value": { "hide": true } },
            })
        },
        edited: j1_value_hidden,
    },
    Row {
        tool: "add_schematic_shapes",
        fixture: SCHEMATIC,
        arguments: |path| {
            json!({
                "schematic": path,
                "shapes": [{
                    "type": "line",
                    "start": { "x": 50.8, "y": 50.8 },
                    "end": { "x": 76.2, "y": 50.8 },
                }],
            })
        },
        edited: |after| assert!(after.contains("(xy 50.8 50.8) (xy 76.2 50.8)"), "{after}"),
    },
    // The schematic editor's save rewrites the whole sheet (#1513, part 2).
    Row {
        tool: "add_wire",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "x1": 50.8, "y1": 60.96, "x2": 76.2, "y2": 60.96 }),
        edited: |after| assert!(after.contains("(xy 50.8 60.96) (xy 76.2 60.96)"), "{after}"),
    },
    Row {
        tool: "add_junction",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "x": 63.5, "y": 60.96 }),
        edited: |after| {
            assert_eq!(
                top_level(after, "junction"),
                vec!["(at 63.5 60.96)".to_owned()]
            )
        },
    },
    Row {
        tool: "add_power_symbol",
        fixture: POWER,
        arguments: |path| json!({ "schematic": path, "power_net": "GND", "x": 50.8, "y": 80.01 }),
        edited: |after| {
            let placed = top_level(after, "symbol");
            assert!(
                placed.iter().any(|at| at.starts_with("(at 50.8 80.01 ")),
                "{placed:?}"
            );
        },
    },
    Row {
        tool: "add_schematic_net_label",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "net": "SIG", "x": 50.8, "y": 50.8 }),
        edited: |after| assert!(after.contains("(label \"SIG\""), "{after}"),
    },
    Row {
        tool: "move_schematic_component",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "reference": "J1", "x": 152.4, "y": 101.6 }),
        edited: |after| {
            assert_eq!(
                top_level(after, "symbol"),
                vec!["(at 152.4 101.6 180)".to_owned()]
            )
        },
    },
    // Pin 1 lands mid-span on the sheet's wire, so the move adds a dot to the
    // editor's candidate before it is written.
    Row {
        tool: "move_schematic_component",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "reference": "J1", "x": 156.21, "y": 110.49 }),
        edited: |after| {
            assert_eq!(
                top_level(after, "junction"),
                vec!["(at 161.29 110.49)".to_owned()]
            )
        },
    },
    // The schematic tools that splice text into the sheet (#1513, part 3).
    Row {
        tool: "add_bus",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "x1": 50.8, "y1": 71.12, "x2": 76.2, "y2": 71.12 }),
        edited: |after| {
            let tree = parse_sexp(after).expect("the written sheet parses");
            assert_eq!(tree.find_all("bus").len(), 1, "{after}");
        },
    },
    Row {
        tool: "add_schematic_text",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "text": "CRLF", "x": 50.8, "y": 81.28 }),
        edited: |after| assert!(after.contains("(text \"CRLF\""), "{after}"),
    },
    // The sheet's wire from J1's pin 2 to pin 1, split between them into two
    // segments; two ends meeting need no dot.
    Row {
        tool: "split_wire_at_point",
        fixture: SCHEMATIC,
        arguments: |path| json!({ "schematic": path, "x": 161.29, "y": 110.49 }),
        edited: |after| assert_eq!(after.matches("(xy 161.29 110.49)").count(), 2, "{after}"),
    },
    Row {
        tool: "batch_edit_schematic_components",
        fixture: SCHEMATIC,
        arguments: |path| {
            json!({
                "schematic": path,
                "edits": [{ "reference": "J1", "field_placements": { "Value": { "hide": true } } }],
            })
        },
        edited: j1_value_hidden,
    },
    // KiCad hid J1's Footprint inside its `(effects …)`; showing it takes the
    // token's whole line out.
    Row {
        tool: "batch_edit_schematic_components",
        fixture: SCHEMATIC,
        arguments: |path| {
            json!({
                "schematic": path,
                "edits": [{ "reference": "J1", "field_placements": { "Footprint": { "hide": false } } }],
            })
        },
        edited: |after| assert!(!j1_field(after, "Footprint").contains("(hide yes)")),
    },
];

/// J1's own `field` property: the last one, after the library symbols.
fn j1_field<'a>(after: &'a str, field: &str) -> &'a str {
    let start = after.rfind(&format!("(property \"{field}\"")).unwrap();
    let (start, end) = find_balanced_block(after, start).unwrap();
    &after[start..end]
}

fn j1_value_hidden(after: &str) {
    let value = j1_field(after, "Value");
    assert!(value.contains("(hide yes)"), "{value}");
}

/// The `(at …)` of each top-level `(tag …)` item of a sheet.
fn top_level(source: &str, tag: &str) -> Vec<String> {
    let tree = parse_sexp(source).expect("the written sheet parses");
    tree.find_all(tag)
        .iter()
        .filter_map(|item| item.find("at"))
        .map(|at| {
            let values: Vec<&str> = at.children().unwrap()[1..]
                .iter()
                .filter_map(SexpNode::as_str)
                .collect();
            format!("(at {})", values.join(" "))
        })
        .collect()
}

/// A name with a line break, which must be written escaped.
const SHEET_NAME: &str = "Line\nBreak";

fn title_block_edited(after: &str) {
    let tree = parse_sexp(after).expect("the written file parses");
    let block = tree.find("title_block").expect("a title block");
    let value = |tag: &str| {
        block
            .children()
            .unwrap()
            .iter()
            .find(|node| node.head() == Some(tag))
            .map(|node| node.children().unwrap()[1..].to_vec())
    };
    assert_eq!(value("company"), Some(vec![SexpNode::Str("ACME".into())]));
    assert_eq!(
        value("comment"),
        Some(vec![
            SexpNode::Atom("1".into()),
            SexpNode::Str("CRLF".into())
        ])
    );
}

/// Line breaks that are not CRLF: a bare LF, or a CR without its LF.
pub(super) fn breaks_other_than_crlf(text: &str) -> usize {
    let bytes = text.as_bytes();
    let bare_lf =
        (0..bytes.len()).filter(|&at| bytes[at] == b'\n' && (at == 0 || bytes[at - 1] != b'\r'));
    let lone_cr =
        (0..bytes.len()).filter(|&at| bytes[at] == b'\r' && bytes.get(at + 1) != Some(&b'\n'));
    bare_lf.count() + lone_cr.count()
}

/// `fixture` with every line ending in CRLF.
pub(super) fn crlf_fixture(fixture: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(fixture);
    let text = std::fs::read_to_string(&path).expect("the fixture is committed");
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

pub(super) async fn call(handler: &McpHandler, name: &str, arguments: Value) -> Value {
    let response = handler
        .handle_message(json!({
            "jsonrpc": "2.0", "id": 1513, "method": "tools/call",
            "params": { "name": name, "arguments": arguments }
        }))
        .await
        .expect("tools/call receives a response");
    assert!(
        response.error.is_none(),
        "{name}: tool errors are MCP results"
    );
    response.result.expect("a result")
}

fn sheet_names(source: &str) -> Vec<String> {
    let tree = parse_sexp(source).expect("the written sheet parses");
    tree.find_all("sheet")
        .iter()
        .flat_map(|sheet| sheet.find_all("property"))
        .filter(|property| property.get(1).and_then(SexpNode::as_str) == Some("Sheetname"))
        .filter_map(|property| {
            property
                .get(2)
                .and_then(SexpNode::as_str)
                .map(str::to_owned)
        })
        .collect()
}

#[tokio::test]
async fn every_row_keeps_a_crlf_file_crlf() {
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
