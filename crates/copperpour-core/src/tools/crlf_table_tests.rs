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
use copperpour_sexp::{SexpNode, parse_sexp};
use serde_json::{Value, json};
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
/// A KiCad 10.99 board, whose footprints hold their place in a multi-line
/// `(transform …)` (`kicad_10_99_transform_footprints.README.md`).
const TRANSFORM_BOARD: &str =
    "copperpour-sexp/tests/fixtures/kicad_10_99_transform_footprints.kicad_pcb";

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
    // The board tools that splice text into the board (#1513, part 4).
    Row {
        tool: "add_layer",
        fixture: BOARD,
        arguments: |path| json!({ "board": path, "layer_name": "User.5" }),
        edited: |after| assert!(after.contains("\"User.5\""), "{after}"),
    },
    Row {
        tool: "add_board_text",
        fixture: BOARD,
        arguments: |path| json!({ "board": path, "text": "CRLF", "x": 5.0, "y": 5.0 }),
        edited: |after| assert!(after.contains("(gr_text \"CRLF\""), "{after}"),
    },
    Row {
        tool: "add_board_outline",
        fixture: BOARD,
        arguments: |path| json!({ "board": path, "x1": 30.0, "y1": 0.0, "x2": 40.0, "y2": 10.0 }),
        edited: |after| assert_eq!(board_items(after, "gr_line"), 4, "{after}"),
    },
    // This board has no outline yet; the other's is a `gr_rect`, which
    // `set_board_size` refuses to replace.
    Row {
        tool: "set_board_size",
        fixture: TRANSFORM_BOARD,
        arguments: |path| json!({ "board": path, "width": 50.0, "height": 40.0 }),
        edited: |after| assert_eq!(board_items(after, "gr_line"), 4, "{after}"),
    },
    Row {
        tool: "add_zone",
        fixture: BOARD,
        arguments: |path| {
            json!({
                "board": path, "net_name": "", "layer": "F.Cu",
                "points": [{ "x": 0, "y": 0 }, { "x": 10, "y": 0 }, { "x": 10, "y": 10 }],
            })
        },
        edited: |after| assert_eq!(board_items(after, "zone"), 1, "{after}"),
    },
    Row {
        tool: "import_svg_logo",
        fixture: BOARD,
        arguments: |path| {
            let svg = Path::new(path).with_file_name("logo.svg");
            std::fs::write(
                &svg,
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"#,
            )
            .unwrap();
            json!({ "board": path, "svg": svg.to_string_lossy(), "width_mm": 4.0 })
        },
        edited: |after| assert!(board_items(after, "gr_poly") > 0, "{after}"),
    },
    Row {
        tool: "move_component",
        fixture: TRANSFORM_BOARD,
        arguments: |path| json!({ "board": path, "reference": "C1", "x": 10.0, "y": 20.0 }),
        edited: |after| assert!(after.contains("(translate 10 20)"), "{after}"),
    },
    // C1 sits on the back; flipping it to the front writes its
    // `(transform …)` again.
    Row {
        tool: "flip_component",
        fixture: TRANSFORM_BOARD,
        arguments: |path| json!({ "board": path, "reference": "C1", "layer": "F.Cu" }),
        edited: |after| {
            let start = after.find("(property \"Reference\" \"C1\"").unwrap();
            let footprint = after[..start].rfind("(footprint ").unwrap();
            assert!(
                after[footprint..start].contains("(layer \"F.Cu\")"),
                "{after}"
            );
        },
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

/// The number of top-level `(tag …)` items of a board.
fn board_items(source: &str, tag: &str) -> usize {
    let tree = parse_sexp(source).expect("the written board parses");
    tree.children()
        .unwrap()
        .iter()
        .filter(|item| item.head() == Some(tag))
        .count()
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

/// A rules file as pcbnew's Custom Rules page saves it, in LF and without a
/// final line break (`crlf_rules_kicad10.README.md`).
const RULES: &str = "copperpour-core/tests/fixtures/crlf_rules_kicad10.kicad_dru";

/// That file in CRLF, as git's `autocrlf` checks it out: still without a final
/// line break, so the writers append after the closing `)`.
fn crlf_rules() -> String {
    crlf_fixture(RULES)
}

/// The same file opened by a comment with an inch mark: the `"` opens no
/// string, since KiCad skips a comment line whole (`common/dsnlexer.cpp`).
fn crlf_rules_commented() -> String {
    format!("# 0.1\" grid rules\r\n{}", crlf_rules())
}

/// The CRLF board without its outline, its only item: `set_custom_rule` asks
/// kicad-cli about a rule only on a board with items, and these tests run
/// without it.
fn board_without_items() -> String {
    let mut board = crlf_fixture(BOARD);
    let start = board.find("\t(gr_rect").unwrap();
    let (_, end) = find_balanced_block(&board, start + 1).unwrap();
    board.replace_range(start..end + 2, "");
    assert_eq!(board_items(&board, "gr_rect"), 0);
    board
}

/// A rules tool, its arguments for a board and a `min` in mm, and the head
/// of the rule it writes.
type RuleCall = (&'static str, fn(&str, f64) -> Value, &'static str);

/// The `.kicad_dru` writers keep a CRLF rules file CRLF, both when they add a
/// rule and when they replace it (#1513, part 4).
#[tokio::test]
async fn rule_writers_keep_a_crlf_rules_file_crlf() {
    let handler = McpHandler::new(ServerConfig {
        ipc_address: String::new(),
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");
    let calls: [RuleCall; 2] = [
        (
            "set_custom_rule",
            |board, min| {
                json!({
                    "board": board, "name": "crlf_rule",
                    "constraints": [{ "type": "clearance", "min": min }],
                })
            },
            "(rule \"crlf_rule\"",
        ),
        (
            "set_layer_constraints",
            |board, min| json!({ "board": board, "layer": "F.Cu", "min_clearance": min, "min_trace_width": min }),
            "(rule \"copperpour:F.Cu:track_width\"",
        ),
    ];
    for ((tool, arguments, rule), file) in calls
        .into_iter()
        .flat_map(|call| [(call, crlf_rules()), (call, crlf_rules_commented())])
    {
        let directory = tempfile::tempdir().unwrap();
        let board = directory.path().join("board.kicad_pcb");
        let rules = directory.path().join("board.kicad_dru");
        std::fs::write(&board, board_without_items()).unwrap();
        std::fs::write(&rules, &file).unwrap();
        // The first call adds the rule, the second replaces it.
        for min in [0.2, 0.25] {
            let result = call(&handler, tool, arguments(&board.to_string_lossy(), min)).await;
            assert_ne!(result["isError"], json!(true), "{tool}: {result}");
            let after = std::fs::read_to_string(&rules).unwrap();
            assert_eq!(after.matches(rule).count(), 1, "{tool}: {after:?}");
            assert!(
                after.contains(&format!("(min {min}mm)")),
                "{tool}: {after:?}"
            );
            assert!(after.contains("(rule oval_clearance"), "{tool}: {after:?}");
            assert_eq!(breaks_other_than_crlf(&after), 0, "{tool}: {after:?}");
        }
    }
}

/// A rules file holding only a CRLF line break gets KiCad's `(version 1)`
/// header and the rule in CRLF from both writers; without a rules file both
/// tools write LF.
#[tokio::test]
async fn rule_writers_keep_a_blank_crlf_rules_file_crlf() {
    let handler = McpHandler::new(ServerConfig {
        ipc_address: String::new(),
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");
    let calls = [
        (
            "set_custom_rule",
            json!({ "name": "crlf_rule", "constraints": [{ "type": "clearance", "min": 0.2 }] }),
        ),
        (
            "set_layer_constraints",
            json!({ "layer": "F.Cu", "min_clearance": 0.2 }),
        ),
    ];
    for ((tool, mut arguments), file) in calls
        .into_iter()
        .flat_map(|call| [(call.clone(), Some("\r\n")), (call, None)])
    {
        let directory = tempfile::tempdir().unwrap();
        let board = directory.path().join("board.kicad_pcb");
        let rules = directory.path().join("board.kicad_dru");
        std::fs::write(&board, board_without_items()).unwrap();
        if let Some(file) = file {
            std::fs::write(&rules, file).unwrap();
        }
        arguments["board"] = json!(board.to_string_lossy());
        let result = call(&handler, tool, arguments).await;
        assert_ne!(result["isError"], json!(true), "{tool}: {result}");
        let after = std::fs::read_to_string(&rules).unwrap();
        assert!(after.starts_with("(version 1)"), "{tool}: {after:?}");
        assert!(after.contains("(rule \""), "{tool}: {after:?}");
        if file.is_some() {
            assert_eq!(breaks_other_than_crlf(&after), 0, "{tool}: {after:?}");
        } else {
            assert!(!after.contains('\r'), "{tool}: {after:?}");
        }
    }
}

/// A footprint written on one line of a CRLF board, as a hand edit leaves it,
/// gets its multi-line `(transform …)` in the board's line ending too: the
/// footprint alone has no line break to take it from (#1513, part 4).
#[tokio::test]
async fn a_footprint_on_one_line_moves_and_flips_in_the_boards_line_ending() {
    let handler = McpHandler::new(ServerConfig {
        ipc_address: String::new(),
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");
    let mut board = crlf_fixture(TRANSFORM_BOARD);
    let start = board
        .find("\t(footprint \"Capacitor_SMD:C_1206_3216Metric\"")
        .unwrap()
        + 1;
    let (_, end) = find_balanced_block(&board, start).unwrap();
    let one_line = board[start..end]
        .split("\r\n")
        .map(|line| line.trim_start_matches('\t'))
        .collect::<Vec<_>>()
        .join(" ");
    board.replace_range(start..end, &one_line);
    assert!(
        board.contains("(transform (translate 116.25 144)"),
        "{board}"
    );
    let calls = [
        (
            "move_component",
            json!({ "reference": "C1", "x": 10.0, "y": 20.0 }),
        ),
        (
            "flip_component",
            json!({ "reference": "C1", "layer": "F.Cu" }),
        ),
    ];
    for (tool, mut arguments) in calls {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("board.kicad_pcb");
        std::fs::write(&path, &board).unwrap();
        arguments["board"] = json!(path.to_string_lossy());
        let result = call(&handler, tool, arguments).await;
        assert_ne!(result["isError"], json!(true), "{tool}: {result}");
        let after = std::fs::read_to_string(&path).unwrap();
        // C1's own block now spans lines, rewritten by the tool.
        let c1 = after.find("(property \"Reference\" \"C1\"").unwrap();
        let c1 = after[..c1].rfind("(footprint ").unwrap();
        assert!(after[c1..].starts_with("(footprint \"Capacitor_SMD:C_1206_3216Metric\""));
        let (_, c1_end) = find_balanced_block(&after, c1).unwrap();
        assert!(
            after[c1..c1_end].contains("(transform\r\n"),
            "{tool}: {after}"
        );
        assert_eq!(breaks_other_than_crlf(&after), 0, "{tool}: {after:?}");
    }
}

/// A board that already mixes both line endings, as an older writer leaves
/// it, gets new text as the tool built it, and its other lines keep theirs
/// (#1515's rule for mixed files).
#[tokio::test]
async fn a_mixed_board_gets_new_text_as_given() {
    let handler = McpHandler::new(ServerConfig {
        ipc_address: String::new(),
        eager_toolsets: true,
        ..ServerConfig::default()
    })
    .await
    .expect("handler builds");
    let mixed = crlf_fixture(BOARD).replacen("\t(paper \"A4\")\r\n", "\t(paper \"A4\")\n", 1);
    assert_eq!(breaks_other_than_crlf(&mixed), 1);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("board.kicad_pcb");
    std::fs::write(&path, &mixed).unwrap();
    let arguments = json!({ "board": path.to_string_lossy(), "text": "MIXED", "x": 5.0, "y": 5.0 });
    let result = call(&handler, "add_board_text", arguments).await;
    assert_ne!(result["isError"], json!(true), "{result}");
    let after = std::fs::read_to_string(&path).unwrap();
    let start = after.find("(gr_text \"MIXED\"").unwrap();
    let (_, end) = find_balanced_block(&after, start).unwrap();
    assert!(!after[start..end].contains('\r'), "{after:?}");
    assert!(after[start..end].contains('\n'), "{after:?}");
    assert!(
        after.contains("\t(paper \"A4\")\n\t(title_block"),
        "{after:?}"
    );
}
