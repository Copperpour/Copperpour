use super::*;
use crate::tools::ServerConfig;
use crate::tools::sch_texts::fault;
use copperpour_sexp::writer::{find_balanced_block, find_block_starts};
use std::path::PathBuf;
use std::sync::Arc;

/// KiCad 10.0.8's sheet of tables: see its README.
const SHEET: &str = "schematic_tables_kicad10.kicad_sch";
const ROOT: &str = "a73252f6-017c-453c-8321-f1201f92efed";
const R1: &str = "8b9b7750-3421-4b18-92a3-4bddb63e9056";
const U1A: &str = "db4e5e3c-9adc-40eb-a748-d1a1a0578a45";
const U1B: &str = "37dfbfbc-5926-4718-b154-59425486a365";
const U1C: &str = "734a8165-fecd-4968-a9b8-6990edf43995";
const PROBES: &str = "7ab1e000-0000-4000-8000-000000000001";
const MERGED: &str = "7ab1e000-0000-4000-8000-000000000002";
const ROTATED: &str = "7ab1e000-0000-4000-8000-000000000003";
const WRITTEN: &str = "7ab1e000-0000-4000-8000-000000000004";

fn kiid(symbol: &str) -> String {
    format!("/{ROOT}/{symbol}")
}

/// The first table's cell at `row` and `column`, as the fixture names it.
fn probe_cell(row: usize, column: usize) -> String {
    format!("7ab1e000-0000-4000-8000-0000000011{row}{column}")
}

/// Each table `add_schematic_table`'s writer put into the fixture, by its
/// uuid, and the arguments it was written from.
fn written() -> Vec<(String, Value)> {
    let table = |n: u32| format!("7ab1e000-0000-4000-8000-00000000000{n}");
    vec![
        (table(4), written_args()),
        (
            table(5),
            json!({
                "x": 101.6, "y": 76.2, "column_widths": [20.32], "row_height": 7.62,
                "rows": [["Outer"]], "header_separator": false, "row_separators": false
            }),
        ),
        (
            table(6),
            json!({
                "x": 127, "y": 76.2, "column_widths": [20.32], "rows": [["Header"]],
                "external_border": false, "column_separators": false
            }),
        ),
        (
            table(7),
            json!({
                "x": 152.4, "y": 76.2, "column_widths": [20.32], "rows": [["None"]],
                "external_border": false, "header_separator": false,
                "row_separators": false, "column_separators": false
            }),
        ),
    ]
}

/// The arguments of the fixture's `…00004`: every line drawn, rows of the
/// default height, cross-references typed as references.
fn written_args() -> Value {
    json!({
        "x": 25.4, "y": 63.5, "column_widths": [20.32, 30.48, 15.24],
        "rows": [
            ["Part", "Value", "Note"],
            ["R1", "${R1:VALUE}", "say \"hi\"\nC:\\new"],
            ["U1B", "${U1B:VALUE}", "${PROJECTNAME}"]
        ]
    })
}

/// The uuids of a written table's cells in the fixture: its number, then the
/// cell's row and column.
fn cell_uuids(table: &str) -> impl Iterator<Item = String> + '_ {
    let n = &table[table.len() - 1..];
    (0..3).flat_map(move |row| {
        (0..3).map(move |column| format!("7ab1e000-0000-4000-8000-0000000{n}{row}{column}00"))
    })
}

use copperpour_tool_api::test_support::read_fixture as fixture;

/// `content` under the fixture's name, in a directory of its own.
fn sheet_with(content: &str) -> (tempfile::TempDir, PathBuf) {
    copperpour_tool_api::test_support::temp_file(SHEET, content)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The top-level block whose own `(uuid …)` is `uuid` in `source`.
fn kicad_block(source: &str, uuid: &str) -> String {
    let blocks: Vec<_> = find_direct_child_blocks(source, "kicad_sch")
        .into_iter()
        .map(|(start, end)| &source[start..end])
        .filter(|block| parse_sexp(block).unwrap().find_str("uuid") == Some(uuid))
        .collect();
    assert_eq!(blocks.len(), 1, "{uuid}");
    blocks[0].to_owned()
}

/// The `(table_cell …)` block of `uuid` in `source`.
fn kicad_cell(source: &str, uuid: &str) -> String {
    let cells: Vec<_> = find_block_starts(source, "table_cell")
        .into_iter()
        .filter_map(|start| find_balanced_block(source, start))
        .map(|(start, end)| &source[start..end])
        .filter(|cell| cell.contains(&format!("(uuid \"{uuid}\")")))
        .collect();
    assert_eq!(cells.len(), 1, "{uuid}");
    cells[0].to_owned()
}

/// `source` with its one `old` replaced by `new`.
fn swapped(source: &str, old: &str, new: &str) -> String {
    assert_eq!(source.matches(old).count(), 1, "{old}");
    source.replacen(old, new, 1)
}

/// `tool` called through served `tools/call` on `sheet`: whether it refused,
/// its body, and how many failures it left for an issue report.
async fn served(tool: &str, sheet: &Path, mut args: Value) -> (bool, Value, usize) {
    args["schematic"] = json!(sheet);
    crate::test_support::served_tool(tool, args).await
}

async fn done(tool: &str, sheet: &Path, args: Value) -> Value {
    let (refused, body, _) = served(tool, sheet, args).await;
    assert!(!refused, "{body}");
    body
}

/// A refusal of `kind` that leaves nothing for an issue report; its message.
async fn refused(tool: &str, sheet: &Path, args: Value, kind: &str) -> String {
    let (refused, body, captured) = served(tool, sheet, args).await;
    assert!(refused, "{body}");
    assert_eq!(body["error"]["kind"], kind, "{body}");
    assert_eq!(captured, 0, "{body}");
    body["message"].as_str().unwrap().to_owned()
}

async fn listed(sheet: &Path) -> Value {
    done(LIST, sheet, json!({})).await
}

fn table_of<'v>(reply: &'v Value, uuid: &str) -> &'v Value {
    reply["tables"]
        .as_array()
        .unwrap()
        .iter()
        .find(|table| table["uuid"] == uuid)
        .unwrap()
}

/// `PROBES` given `rows` through served dispatch.
async fn edit(sheet: &Path, rows: Value) -> (bool, Value, usize) {
    let revision = listed(sheet).await["revision"].clone();
    let args = json!({ "uuid": PROBES, "revision": revision, "rows": rows });
    served(EDIT, sheet, args).await
}

/// Each table the writer writes is the bytes KiCad 10.0.8 saved for it, so a
/// save in KiCad leaves them as they are: every line drawn, each line alone,
/// and none.
#[test]
fn each_table_is_written_as_kicad_saves_it() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let references = symbol_references(&path).unwrap();
    for (uuid, args) in written() {
        let table = NewTable::requested(&args).unwrap();
        assert_eq!(
            table.block(&uuid, cell_uuids(&uuid), &references),
            kicad_block(&source, &uuid),
            "{uuid}"
        );
    }
}

#[test]
fn the_designs_symbols_are_named_as_eeschema_shows_them() {
    let (_dir, path) = sheet_with(&fixture(SHEET));
    // In file order; a unit of the LM358 carries its unit letter.
    assert_eq!(
        symbol_references(&path).unwrap(),
        [vec![
            (kiid(U1B), "U1B".to_owned()),
            (kiid(U1C), "U1C".to_owned()),
            (kiid(R1), "R1".to_owned()),
            (kiid(U1A), "U1A".to_owned()),
        ]]
    );
}

#[test]
fn cross_references_are_converted_as_kicad_converts_them() {
    let references = vec![vec![
        (kiid(R1), "R1".to_owned()),
        (kiid(U1B), "U1B".to_owned()),
    ]];
    let stored = format!("${{{}:VALUE}} and ${{{}:REFERENCE}}", kiid(R1), kiid(U1B));
    for (typed, kiids) in [
        ("${R1:VALUE} and ${U1B:REFERENCE}", stored.as_str()),
        // An escaped expression, a reference that names no symbol and a text
        // variable stay as they are.
        ("\\${R1:VALUE}", "\\${R1:VALUE}"),
        (
            "\\@{${R1:VALUE} * 2} ${R1:VALUE}",
            &format!("\\@{{${{R1:VALUE}} * 2}} ${{{}:VALUE}}", kiid(R1)),
        ),
        ("${R9:VALUE}", "${R9:VALUE}"),
        ("${PROJECTNAME}", "${PROJECTNAME}"),
    ] {
        assert_eq!(as_kiids(typed, &references), kiids, "{typed}");
        assert_eq!(as_references(kiids, &references), typed, "{kiids}");
    }
}

#[tokio::test]
async fn tables_are_listed_as_written_and_as_shown() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let reply = listed(&path).await;
    assert_eq!(reply["count"], 7);
    assert_eq!(reply["source"], "file");
    assert_eq!(reply["revision"], DocumentRevision::of(&source).to_string());
    assert_eq!(
        table_of(&reply, PROBES),
        &json!({
            "uuid": PROBES, "x": 25.4, "y": 25.4, "width": 63.5, "height": 22.86,
            "column_widths": [25.4, 38.1], "row_heights": [5.08, 5.08, 5.08, 7.62],
            "rows": [
                ["Part", "Value"],
                ["R1", format!("${{{}:VALUE}}", kiid(R1))],
                ["U1B", format!("${{{}:VALUE}}", kiid(U1B))],
                ["Typed", "${R1:VALUE}"]
            ],
            "display_rows": [
                ["Part", "Value"],
                ["R1", "${R1:VALUE}"],
                ["U1B", "${U1B:VALUE}"],
                ["Typed", "${R1:VALUE}"]
            ]
        })
    );
    assert_eq!(
        table_of(&reply, MERGED)["rows"],
        json!([["Merged", ""], ["a", "b"]])
    );
}

/// U1B's reference with each `(unit_name …)` record in its library unit. A
/// symbol whose record cannot be read keeps its KIID.
#[tokio::test]
async fn a_unit_is_shown_by_its_last_display_name() {
    for (records, shown) in [
        ("(unit_name \"Left\") (unit_name \"Right\")", "U1Right"),
        ("(unit_name \"\")", "U1B"),
        ("(unit_name \"A\" \"B\")", &kiid(U1B)),
    ] {
        let unit = "(symbol \"LM358_2_1\"\n";
        let source = fixture(SHEET);
        let named = source.replacen(unit, &format!("{unit}{records}\n"), 1);
        assert_ne!(named, source, "fixture insertion point changed");
        let (_dir, path) = sheet_with(&named);
        let reply = listed(&path).await;
        assert_eq!(
            table_of(&reply, PROBES)["display_rows"][2][1],
            format!("${{{shown}:VALUE}}"),
            "{records}"
        );
    }
}

#[tokio::test]
async fn a_table_whose_sizes_and_cells_disagree_is_refused() {
    let source = fixture(SHEET);
    let block = kicad_block(&source, ROTATED);
    let cells_from = block.find("\t\t(cells").unwrap();
    let cells = &block[cells_from..block.rfind("\n\t)").unwrap()];
    let cell_uuid = "\t\t\t\t(uuid \"7ab1e000-0000-4000-8000-000000003100\")\n";
    for (broken, why) in [
        (
            swapped(&block, "(column_widths 20.32)", "(column_widths)"),
            "has 0 column widths and 1 row heights for 1 cells in 1 columns",
        ),
        (
            swapped(&block, "(row_heights 5.08)", "(row_heights 5.08 5.08)"),
            "has 1 column widths and 2 row heights for 1 cells in 1 columns",
        ),
        (
            swapped(
                &swapped(&block, "(row_heights 5.08)", "(row_heights)"),
                cells,
                "\t\t(cells)",
            ),
            "has no cells",
        ),
        (
            swapped(&block, cell_uuid, ""),
            "has a cell without its uuid",
        ),
    ] {
        let (_dir, path) = sheet_with(&swapped(&source, &block, &broken));
        let message = refused(LIST, &path, json!({}), "malformed_file").await;
        assert!(message.contains(why), "{message}");
    }
}

/// The table lands before the first symbol, where `add_schematic_text` puts
/// a text, as the fixture's `…00004` was written; nothing else changes.
#[tokio::test]
async fn a_table_is_added_before_the_first_symbol() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let mut args = written_args();
    args["revision"] = listed(&path).await["revision"].clone();
    let reply = done(ADD, &path, args).await;
    let uuid = reply["table"]["uuid"].as_str().unwrap();
    let after = read(&path);
    let block = kicad_block(&after, uuid);
    assert_eq!(after.replacen(&format!("\t{block}\n"), "", 1), source);
    let first_symbol = after.find("\t(symbol\n").unwrap();
    assert!(after[..first_symbol].ends_with(&format!("{block}\n")));
    // Its uuids aside, it is the block KiCad saved for the same table.
    let mut ids = vec![(uuid.to_owned(), WRITTEN.to_owned())];
    let new_cells = find_block_starts(&block, "table_cell")
        .into_iter()
        .map(|start| {
            let (start, end) = find_balanced_block(&block, start).unwrap();
            parse_sexp(&block[start..end])
                .unwrap()
                .find_str("uuid")
                .unwrap()
                .to_owned()
        });
    ids.extend(new_cells.zip(cell_uuids(WRITTEN)));
    let as_kicad = ids
        .iter()
        .fold(block.clone(), |block, (new, old)| swapped(&block, new, old));
    assert_eq!(as_kicad, kicad_block(&source, WRITTEN));
    // Reported as read back from the file.
    let listed = listed(&path).await;
    assert_eq!(&reply["table"], table_of(&listed, uuid));
    assert_eq!(reply["revision"], listed["revision"]);
    assert_eq!(
        reply["table"]["display_rows"][1],
        json!(["R1", "${R1:VALUE}", "say \"hi\"\nC:\\new"])
    );
}

/// The writers keep a sheet KiCad saved on Windows in CRLF.
#[tokio::test]
async fn a_crlf_sheet_keeps_its_line_ending() {
    let crlf = fixture(SHEET).replace('\n', "\r\n");
    let (_dir, path) = sheet_with(&crlf);
    let has_bare_line_break = |text: &str| text.replace("\r\n", "").contains(['\r', '\n']);
    done(ADD, &path, written_args()).await;
    assert!(!has_bare_line_break(&read(&path)));
    let (refused, body, _) = edit(
        &path,
        json!([["Part", "Value"], ["R1", "1k"], ["R2", "2k"]]),
    )
    .await;
    assert!(!refused, "{body}");
    assert!(!has_bare_line_break(&read(&path)));
    assert_eq!(body["table"]["rows"][2], json!(["R2", "2k"]));
}

/// Replaced rows keep the table's uuid, place, widths and lines; a kept row
/// keeps its height and cells, its bold header among them, and a new row is
/// the last row again.
#[tokio::test]
async fn rows_are_replaced_and_the_rest_kept() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let rows = json!([
        ["Part", "Value"],
        ["R1", "${R1:VALUE}"],
        ["U1B", "${U1B:VALUE}"],
        ["Typed", "${U1A:VALUE}"],
        ["TP4", "4k7"]
    ]);
    let (refused, body, _) = edit(&path, rows).await;
    assert!(!refused, "{body}");
    let after = read(&path);
    let old = kicad_block(&source, PROBES);
    let new = kicad_block(&after, PROBES);
    assert_eq!(swapped(&after, &new, &old), source);
    let lines = |block: &str| block[..block.find("\t\t(column_widths").unwrap()].to_owned();
    assert_eq!(lines(&new), lines(&old));
    let table = &body["table"];
    assert_eq!(
        (&table["x"], &table["y"], &table["column_widths"]),
        (&json!(25.4), &json!(25.4), &json!([25.4, 38.1]))
    );
    assert_eq!(table["row_heights"], json!([5.08, 5.08, 5.08, 7.62, 7.62]));
    assert_eq!(table["rows"][3][1], format!("${{{}:VALUE}}", kiid(U1A)));
    assert_eq!(table["display_rows"][3][1], "${U1A:VALUE}");
    // Each kept cell is the cell KiCad saved, the one changed text aside.
    for row in 0..4 {
        for column in 0..2 {
            let cell = kicad_cell(&source, &probe_cell(row, column));
            let expected = if (row, column) == (3, 1) {
                swapped(
                    &cell,
                    "\"${R1:VALUE}\"",
                    &format!("\"${{{}:VALUE}}\"", kiid(U1A)),
                )
            } else {
                cell
            };
            assert_eq!(kicad_cell(&after, &probe_cell(row, column)), expected);
        }
    }
    // The new row's cells are the last row's, below it, under new uuids.
    let new_cells = parse_sexp(&new).unwrap();
    let cells = new_cells.find("cells").unwrap().find_all("table_cell");
    for column in 0..2 {
        let made = cells[8 + column].find_str("uuid").unwrap();
        assert!(!source.contains(made));
        let last = kicad_cell(&source, &probe_cell(3, column));
        let (text, x) = [("\"Typed\"", "25.4"), ("\"${R1:VALUE}\"", "50.8")][column];
        let moved = swapped(
            &swapped(&last, text, ["\"TP4\"", "\"4k7\""][column]),
            &format!("(at {x} 40.64 0)"),
            &format!("(at {x} 48.26 0)"),
        );
        assert_eq!(
            kicad_cell(&after, made),
            swapped(&moved, &probe_cell(3, column), made)
        );
    }

    // Fewer rows drop the last ones.
    let (refused, body, _) = edit(&path, json!([["Part", "Value"]])).await;
    assert!(!refused, "{body}");
    assert_eq!(body["table"]["row_heights"], json!([5.08]));
    assert_eq!(
        kicad_cell(&read(&path), &probe_cell(0, 1)),
        kicad_cell(&source, &probe_cell(0, 1))
    );
    assert!(!read(&path).contains(&probe_cell(1, 0)));
}

#[tokio::test]
async fn a_table_of_merged_or_rotated_cells_is_not_edited() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let revision = listed(&path).await["revision"].clone();
    for (uuid, rows, what) in [
        (MERGED, json!([["x", "y"]]), "merged"),
        (ROTATED, json!([["x"]]), "rotated"),
    ] {
        let args = json!({ "uuid": uuid, "revision": revision, "rows": rows });
        let message = refused(EDIT, &path, args, "plan_blocked").await;
        assert!(message.contains(&format!("is {what}")), "{message}");
    }
    assert_eq!(read(&path), source);
}

#[tokio::test]
async fn a_stale_revision_or_uuid_writes_nothing() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let revision = listed(&path).await["revision"].clone();
    let stale = DocumentRevision::of("an older sheet").to_string();
    let rows = json!([["x", "y"]]);
    for (tool, args, reason) in [
        (
            EDIT,
            json!({ "uuid": PROBES, "revision": stale, "rows": rows }),
            "the sheet changed since list_schematic_tables returned this revision. Nothing was \
             written; run list_schematic_tables again and pass its uuid and revision.",
        ),
        (
            EDIT,
            json!({ "uuid": "7ab1e000-0000-4000-8000-0000000000ff", "revision": revision, "rows": rows }),
            "no table of the sheet has this uuid",
        ),
        (
            ADD,
            json!({ "x": 0, "y": 0, "column_widths": [10, 10], "rows": rows, "revision": stale }),
            "the sheet changed since this revision was listed. Nothing was written; run \
             list_schematic_tables again and pass its revision.",
        ),
    ] {
        let message = refused(tool, &path, args, "stale_target").await;
        assert!(message.contains(reason), "{message}");
    }
    // Another item's uuid is the wrong argument, not a stale one.
    let args = json!({ "uuid": R1, "revision": revision, "rows": rows });
    let message = refused(EDIT, &path, args, "invalid_argument").await;
    assert!(
        message.contains(&format!("'{R1}' is a symbol, not a table")),
        "{message}"
    );
    assert_eq!(read(&path), source);
}

#[tokio::test]
async fn every_row_fills_every_column() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let revision = listed(&path).await["revision"].clone();
    let short = json!([["Part", "Value"], ["R1"]]);
    let add = json!({ "x": 0, "y": 0, "column_widths": [10, 10], "rows": short });
    let edit = json!({ "uuid": PROBES, "revision": revision, "rows": short });
    for (tool, args) in [(ADD, add), (EDIT, edit)] {
        let message = refused(tool, &path, args, "invalid_argument").await;
        assert!(message.contains("rows[1]"), "{message}");
    }
    assert_eq!(read(&path), source);
}

/// A direct handler's refusal of `field`.
fn invalid(result: &CallToolResult, field: &str) {
    assert!(result.is_error);
    let body = crate::test_support::body_of(result);
    assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
    assert_eq!(body["error"]["field"], field, "{body}");
    assert!(body["message"].as_str().unwrap().contains(field), "{body}");
}

#[tokio::test]
async fn the_handlers_check_their_arguments_without_the_schema() {
    let source = fixture(SHEET);
    let (_dir, path) = sheet_with(&source);
    let revision = listed(&path).await["revision"].clone();
    let context = ToolContext::<crate::tools::Standalone>::new(
        ServerConfig::default(),
        Arc::new(crate::router::ToolRouter::empty()),
    );
    let table = |extra: Value| {
        let mut args = json!({
            "schematic": path, "x": 0, "y": 0, "column_widths": [10], "rows": [["a"]]
        });
        args.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        args
    };
    for (args, field) in [
        (table(json!({ "column_widths": [] })), "column_widths"),
        (
            table(json!({ "column_widths": [0.00001] })),
            "column_widths[0]",
        ),
        (table(json!({ "row_height": -1 })), "row_height"),
        (table(json!({ "rows": [] })), "rows"),
        (table(json!({ "rows": [[1]] })), "rows[0]"),
        (table(json!({ "row_separators": "no" })), "row_separators"),
    ] {
        let result = handle_add_schematic_table(&args, &context).await.unwrap();
        invalid(&result, field);
    }
    let args = json!({ "schematic": path, "uuid": PROBES, "revision": revision, "rows": [] });
    let result = handle_edit_schematic_table(&args, &context).await.unwrap();
    invalid(&result, "rows");
    assert_eq!(read(&path), source);
}

/// A text the command would write that changes another item, or holds the
/// table other than prepared, is refused before any byte reaches the file.
#[tokio::test]
async fn a_prospective_sheet_that_fails_its_check_is_not_written() {
    let source = fixture(SHEET);
    let rows = json!([["Part", "Value"]]);
    let edited = {
        let (_dir, path) = sheet_with(&source);
        let (refused, body, _) = edit(&path, rows.clone()).await;
        assert!(!refused, "{body}");
        read(&path)
    };
    let (_dir, path) = sheet_with(&source);
    let revision = listed(&path).await["revision"].clone();
    let args = json!({ "uuid": PROBES, "revision": revision, "rows": rows });
    for (prospective, reason) in [
        (
            swapped(&edited, "(table_cell \"Merged\"", "(table_cell \"Other\""),
            "a top-level item other than table",
        ),
        (source.clone(), "is not written as prepared"),
    ] {
        fault::set_prospective(prospective);
        let message = refused(EDIT, &path, args.clone(), "stale_target").await;
        assert!(message.contains(reason), "{message}");
    }
    assert_eq!(read(&path), source);
}

/// A project starts its paths at the uuid it gives its top-level sheet, which
/// is not this KiCad-saved sheet's own.
#[test]
fn symbols_are_found_under_the_projects_root_uuid() {
    let dir = tempfile::tempdir().unwrap();
    let fixtures = "layout_project_variables_kicad10";
    for (from, name) in [
        ("baseline", "sparse.kicad_sch"),
        ("override-a", "sparse.kicad_pro"),
    ] {
        let source = fixture(format!("{fixtures}/{from}/{name}"));
        std::fs::write(dir.path().join(name), source).unwrap();
    }
    let sheet = dir.path().join("sparse.kicad_sch");
    let own = parse_sexp(&read(&sheet))
        .unwrap()
        .find_str("uuid")
        .unwrap()
        .to_owned();
    let root = "b7704a08-6d46-4716-b137-fec3fc7158cf";
    assert_ne!(own, root);
    let references = symbol_references(&sheet).unwrap().concat();
    let named: Vec<&str> = references
        .iter()
        .map(|(_, reference)| reference.as_str())
        .collect();
    assert_eq!(named, ["R1", "R2"]);
    assert!(
        references
            .iter()
            .all(|(path, _)| path.starts_with(&format!("/{root}/")))
    );
}

/// A sheet of the hierarchy that cannot be read, or is missing, is the
/// file's fault, a refusal, not a failure to report.
#[tokio::test]
async fn an_unreadable_sheet_of_the_hierarchy_is_malformed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("complex_hierarchy.kicad_sch");
    std::fs::write(
        &root,
        fixture("title_block_hierarchy/complex_hierarchy.kicad_sch"),
    )
    .unwrap();
    let child = dir.path().join("ampli_ht.kicad_sch");
    std::fs::write(&child, "(kicad_sch").unwrap();
    let message = refused(LIST, &root, json!({}), "malformed_file").await;
    assert!(message.contains("ampli_ht.kicad_sch"), "{message}");
    std::fs::remove_file(&child).unwrap();
    let message = refused(LIST, &root, json!({}), "file_not_found").await;
    assert!(message.contains("ampli_ht.kicad_sch"), "{message}");
}

/// On a sheet placed twice, each instance's KIID path shows its own
/// reference; a KiCad 8 bare symbol uuid, or a path whose sheets are out of
/// date, shows the first instance's, as KiCad shows them.
#[test]
fn a_sheet_placed_twice_shows_each_instances_reference() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "complex_hierarchy.kicad_pro",
        "complex_hierarchy.kicad_sch",
        "ampli_ht.kicad_sch",
    ] {
        let source = fixture(format!("title_block_hierarchy/{name}"));
        std::fs::write(dir.path().join(name), source).unwrap();
    }
    let references = symbol_references(&dir.path().join("ampli_ht.kicad_sch")).unwrap();
    let root = "5b9623a5-6d01-41fc-9865-e1bc779418c8";
    let pot = "00000000-0000-0000-0000-00004b3a1357";
    let first = format!("/{root}/00000000-0000-0000-0000-00004b3a1333/{pot}");
    let second = format!("/{root}/00000000-0000-0000-0000-00004b3a13a4/{pot}");
    for (stored, shown) in [
        (format!("${{{first}:VALUE}}"), "${RV201:VALUE}"),
        (format!("${{{second}:VALUE}}"), "${RV301:VALUE}"),
        (format!("${{{pot}:VALUE}}"), "${RV201:VALUE}"),
        (format!("${{/{root}/{ROOT}/{pot}:VALUE}}"), "${RV201:VALUE}"),
    ] {
        assert_eq!(as_references(&stored, &references), shown, "{stored}");
    }
    assert_eq!(
        as_kiids("${RV301:VALUE}", &references),
        format!("${{{second}:VALUE}}")
    );
}
