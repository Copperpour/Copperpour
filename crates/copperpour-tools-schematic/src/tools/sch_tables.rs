//! `add_schematic_table`, `list_schematic_tables` and `edit_schematic_table`,
//! the `sch_tables` toolset: a sheet's tables (eeschema's Place > Add Table),
//! added, listed with the sheet's revision, and given new rows by UUID under
//! that revision.
//!
//! A table is written in the order `SCH_IO_KICAD_SEXPR::saveTable` and
//! `saveTextBox` print it (KiCad 10.0.8) and laid out by `prettify`, so a save
//! in KiCad leaves its bytes as they are. A cell's cross-reference
//! `${TP4:FIELD}` is stored in KIID form, `${/<sheet path>/<symbol uuid>:FIELD}`,
//! as the table dialog stores it (`SCHEMATIC::ConvertRefsToKIIDs`), so it keeps
//! naming the same symbol when the design is renumbered; the list shows it as
//! a reference again (`ConvertKIIDsToRefs`). Both writes commit through the
//! guard `edit_schematic_text` uses.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::library::skip_sexp_token;
use crate::tools::sch_batch::escaped_text;
use crate::tools::sch_components::malformed_schematic_error;
use crate::tools::sch_hierarchy::{SavedHierarchyError, load_saved_hierarchy};
use crate::tools::sch_project_text::unit_notation_of_project;
use crate::tools::sch_shapes::{millimetres, new_item_anchor, num};
use crate::tools::sch_texts::{commit_checked, number_tokens, only_child};
use crate::tools::{
    ToolContext, ToolDef, get_path, invalid_arg, opt_bool_flag, opt_string, require_str,
};
use copperpour_sexp::schematic::{find_lib_symbol, symbol_instance};
use copperpour_sexp::text_bounds::UnitNotation;
use copperpour_sexp::writer::{
    apply_edits, as_written_into, direct_children_with_tag, find_direct_child_blocks, new_uuid,
};
use copperpour_sexp::{
    DocumentRevision, ItemChange, ItemId, SchematicCommand, SexpEdit, SexpNode, parse_sexp,
    prettify,
};
use serde_json::{Value, json};
use std::path::Path;

const ADD: &str = "add_schematic_table";
const LIST: &str = "list_schematic_tables";
const EDIT: &str = "edit_schematic_table";

/// Schematic internal units per millimetre: eeschema holds 100 nm.
const IU_PER_MM: f64 = 10_000.0;

/// A row's height when the caller gives none: one line of 1.27 mm text with
/// the cell's margins, on two steps of the 2.54 mm grid.
const ROW_HEIGHT_MM: f64 = 5.08;

/// A cell of a new table, as eeschema 10 creates one (`SCH_TABLECELL`): a
/// 1.27 mm font, KiCad's default text size, `GetLegacyTextMargin` margins
/// (0.75 of the text height), no fill, text at the top left. Its text, position, size and uuid
/// are replaced when it is written.
const NEW_CELL: &str = "(table_cell \"\" (exclude_from_sim no) (at 0 0 0) (size 0 0) \
    (margins 0.9525 0.9525 0.9525 0.9525) (span 1 1) (fill (type none)) \
    (effects (font (size 1.27 1.27)) (justify left top)) (uuid \"\"))";

fn rows_schema() -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "description": "The cell texts, row by row, one per column. A cross-reference such as \
                        ${TP4:SHORT_NET_NAME(1)} is stored in KiCad's KIID form, as KiCad's table \
                        dialog stores it, when the reference names a symbol of the design; \
                        line breaks are written as \\n and carriage returns dropped.",
        "items": { "type": "array", "minItems": 1, "items": { "type": "string" } }
    })
}

pub fn tools<F: crate::tools::ContextFlavor>() -> Vec<ToolDef<F>> {
    vec![add_tool(), list_tool(), edit_tool()]
}

fn add_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "add_schematic_table",
        "Add a table to a sheet, as KiCad's Place > Add Table draws one: cells of 1.27 mm text \
         (KiCad's default size) at their top left, rows of row_height, columns of \
         column_widths, with the border, header line and separators on unless turned off. A \
         cross-reference such as ${TP4:VALUE} is stored in KiCad's KIID form, so renumbering \
         keeps it on the same symbol. Pass revision \
         from list_schematic_tables to refuse the write if the sheet changed since. Refused while \
         KiCad holds the sheet or its project's root schematic open. Reports the table read back \
         from the file, with its uuid, and the sheet's new revision.",
        json!({
            "type": "object",
            "properties": {
                "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                "x": { "type": "number", "description": "X of the table's top-left corner in mm" },
                "y": { "type": "number", "description": "Y of the table's top-left corner in mm" },
                "column_widths": {
                    "type": "array",
                    "minItems": 1,
                    "items": { "type": "number", "exclusiveMinimum": 0 },
                    "description": "Each column's width in mm, left to right"
                },
                "row_height": {
                    "type": "number",
                    "exclusiveMinimum": 0,
                    "description": "Every row's height in mm (default 5.08)"
                },
                "rows": rows_schema(),
                "external_border": { "type": "boolean", "description": "Draw the outer border (default true)" },
                "header_separator": { "type": "boolean", "description": "Draw the line under the first row (default true)" },
                "row_separators": { "type": "boolean", "description": "Draw the lines between rows (default true)" },
                "column_separators": { "type": "boolean", "description": "Draw the lines between columns (default true)" },
                "revision": {
                    "type": "string",
                    "description": "Optional: the revision list_schematic_tables returned; the write is refused if the sheet no longer has it"
                }
            },
            "required": ["schematic", "x", "y", "column_widths", "rows"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_add_schematic_table(args, ctx).await }
    )
}

fn list_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "list_schematic_tables",
        "List a sheet's tables: each one's uuid, position, size, column widths, row heights and \
         cell texts row by row, as written (rows) and with KIID cross-references shown as \
         references (display_rows), as KiCad's table dialog shows them. Returns the sheet's \
         revision, which edit_schematic_table requires.",
        json!({
            "type": "object",
            "properties": {
                "schematic": { "type": "string", "description": "Path to .kicad_sch file" }
            },
            "required": ["schematic"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_list_schematic_tables(args, ctx).await }
    )
}

fn edit_tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "edit_schematic_table",
        "Replace a table's rows, by the uuid and revision list_schematic_tables returned. The \
         table keeps its uuid, position, column widths, border and separators; a row that stays \
         keeps its height and its cells' uuids and style, and a new row takes the last row's. \
         Cross-references are stored as add_schematic_table stores them. Refused for a table with \
         merged or rotated cells, when the sheet changed since that listing, or while KiCad holds \
         the sheet or its project's root schematic open. Reports the table read back from the \
         file and the sheet's new revision.",
        json!({
            "type": "object",
            "properties": {
                "schematic": { "type": "string", "description": "Path to .kicad_sch file" },
                "uuid": { "type": "string", "description": "The table's uuid, as list_schematic_tables reports it" },
                "revision": { "type": "string", "description": "The revision list_schematic_tables returned for this sheet" },
                "rows": rows_schema()
            },
            "required": ["schematic", "uuid", "revision", "rows"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_edit_schematic_table(args, ctx).await }
    )
}

fn iu(mm: f64) -> i64 {
    (mm * IU_PER_MM).round() as i64
}

/// A length in internal units as KiCad writes it in millimetres.
fn mm(iu: i64) -> String {
    num(iu as f64 / IU_PER_MM)
}

/// One `(table_cell …)` as it stands, with the spans, in its own bytes, of
/// the tokens a write replaces.
struct SavedCell {
    bytes: String,
    text: String,
    uuid: String,
    xy: (i64, i64),
    rotated: bool,
    merged: bool,
    /// Its quoted string, the `x y` of its `(at …)`, the `w h` of its
    /// `(size …)` and the quoted string of its `(uuid …)`.
    spans: [(usize, usize); 4],
}

impl SavedCell {
    fn read(bytes: &str) -> Result<Self, &'static str> {
        let node = parse_sexp(bytes).map_err(|_| "parsable cell")?;
        let text = node
            .get(1)
            .and_then(SexpNode::as_str)
            .ok_or("quoted text")?;
        let whole = (0, bytes.len());
        let string = skip_sexp_token(bytes, 1)
            .and_then(|(_, head_end)| skip_sexp_token(bytes, head_end))
            .filter(|&(open, _)| bytes.as_bytes()[open] == b'"')
            .ok_or("quoted text")?;
        let at = only_child(bytes, whole, "table_cell", "at").ok_or("position")?;
        let xy = number_tokens(bytes, at.0, 2).ok_or("position")?;
        let size = only_child(bytes, whole, "table_cell", "size")
            .and_then(|(open, _)| number_tokens(bytes, open, 2))
            .ok_or("size")?;
        let uuid = only_child(bytes, whole, "table_cell", "uuid")
            .and_then(|(open, _)| skip_sexp_token(bytes, open + 1))
            .and_then(|(_, head_end)| skip_sexp_token(bytes, head_end))
            .ok_or("uuid")?;
        let at_node = node.find("at").ok_or("position")?;
        Ok(SavedCell {
            text: text.to_owned(),
            uuid: node.find_str("uuid").ok_or("uuid")?.to_owned(),
            xy: (
                iu(at_node.get_f64(1).ok_or("position")?),
                iu(at_node.get_f64(2).ok_or("position")?),
            ),
            rotated: at_node.get_f64(3).is_some_and(|angle| angle != 0.0),
            // KiCad's merge leaves every cell it covers a `(span 0 0)`.
            merged: node
                .find("span")
                .and_then(|span| span.get_f64(1))
                .is_some_and(|columns| columns != 1.0),
            spans: [string, xy, size, uuid],
            bytes: bytes.to_owned(),
        })
    }

    /// This cell with `text` at `xy`, `size` big, as `uuid`: every other
    /// byte, its style, as it stands.
    fn written(&self, text: &str, xy: (i64, i64), size: (i64, i64), uuid: &str) -> String {
        let [string, at, extent, id] = self.spans;
        let edits = vec![
            SexpEdit::replace(string.0, string.1, format!("\"{}\"", escaped_text(text))),
            SexpEdit::replace(at.0, at.1, format!("{} {}", mm(xy.0), mm(xy.1))),
            SexpEdit::replace(extent.0, extent.1, format!("{} {}", mm(size.0), mm(size.1))),
            SexpEdit::replace(id.0, id.1, format!("\"{uuid}\"")),
        ];
        apply_edits(self.bytes.clone(), edits)
    }
}

/// One `(table …)` as it stands.
struct SavedTable {
    uuid: Option<String>,
    /// Its `(border …)` and `(separators …)`, as written.
    frame: String,
    column_widths: Vec<i64>,
    row_heights: Vec<i64>,
    /// Row by row.
    cells: Vec<SavedCell>,
}

impl SavedTable {
    /// The table `node` parsed from `content`'s `block`.
    fn read(content: &str, block: (usize, usize), node: &SexpNode) -> Result<Self, String> {
        let bytes = &content[block.0..block.1];
        let numbers = |tag| -> Vec<i64> {
            node.find(tag)
                .and_then(SexpNode::children)
                .unwrap_or(&[])
                .iter()
                .skip(1)
                .filter_map(|value| value.as_str()?.parse::<f64>().ok().map(iu))
                .collect()
        };
        let columns = node.find_f64("column_count").unwrap_or(0.0) as usize;
        let column_widths = numbers("column_widths");
        let row_heights = numbers("row_heights");
        let cells = direct_children_with_tag(bytes, "table", "cells")
            .first()
            .map(|&(start, end)| {
                direct_children_with_tag(&bytes[start..end], "cells", "table_cell")
                    .into_iter()
                    .map(|(from, to)| SavedCell::read(&bytes[start + from..start + to]))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|what| format!("a cell without its {what}"))
            })
            .transpose()?
            .unwrap_or_default();
        if cells.is_empty() {
            return Err("no cells".to_owned());
        }
        // KiCad reads a table's rows as its cells taken column_count at a time.
        if column_widths.len() != columns || cells.len() != columns * row_heights.len() {
            return Err(format!(
                "{} column widths and {} row heights for {} cells in {columns} columns",
                column_widths.len(),
                row_heights.len(),
                cells.len()
            ));
        }
        let frame = ["border", "separators"]
            .into_iter()
            .filter_map(|tag| only_child(content, block, "table", tag))
            .map(|(start, end)| &content[start..end])
            .collect::<Vec<_>>()
            .join(" ");
        Ok(SavedTable {
            uuid: node.find_str("uuid").map(str::to_owned),
            frame,
            column_widths,
            row_heights,
            cells,
        })
    }

    fn rows(&self) -> impl Iterator<Item = &[SavedCell]> {
        self.cells.chunks(self.column_widths.len())
    }

    fn json(&self, references: &References) -> Value {
        let texts = |shown: &dyn Fn(&str) -> String| -> Vec<Vec<String>> {
            self.rows()
                .map(|row| row.iter().map(|cell| shown(&cell.text)).collect())
                .collect()
        };
        let mm = |iu: i64| iu as f64 / IU_PER_MM;
        let lengths = |values: &[i64]| values.iter().map(|&v| mm(v)).collect::<Vec<_>>();
        let (x, y) = self.cells[0].xy;
        json!({
            "uuid": self.uuid,
            "x": mm(x),
            "y": mm(y),
            "width": mm(self.column_widths.iter().sum()),
            "height": mm(self.row_heights.iter().sum()),
            "column_widths": lengths(&self.column_widths),
            "row_heights": lengths(&self.row_heights),
            "rows": texts(&|text| text.to_owned()),
            "display_rows": texts(&|text| as_references(text, references))
        })
    }
}

/// A sheet as saved: its top-level items and, of them, its tables.
struct Sheet {
    content: String,
    revision: String,
    /// Each top-level item's head, uuid and bytes, in file order.
    items: Vec<(String, Option<String>, (usize, usize))>,
    tables: Vec<SavedTable>,
}

impl Sheet {
    /// A sheet a schematic reader has read, or one prepared from it.
    fn parse(content: String) -> Result<Self, String> {
        let mut items = Vec::new();
        let mut tables = Vec::new();
        for (start, end) in find_direct_child_blocks(&content, "kicad_sch") {
            let node = parse_sexp(&content[start..end])
                .map_err(|error| format!("the item at byte {start} cannot be parsed: {error}"))?;
            let kind = node.head().unwrap_or_default().to_owned();
            if kind == "table" {
                tables.push(
                    SavedTable::read(&content, (start, end), &node)
                        .map_err(|why| format!("the table at byte {start} has {why}"))?,
                );
            }
            items.push((kind, node.find_str("uuid").map(str::to_owned), (start, end)));
        }
        Ok(Sheet {
            revision: DocumentRevision::of(&content).to_string(),
            content,
            items,
            tables,
        })
    }

    fn table(&self, uuid: &str) -> Option<&SavedTable> {
        self.tables
            .iter()
            .find(|table| table.uuid.as_deref() == Some(uuid))
    }
}

/// The sheet at `path` as saved, or the refusal saying why it cannot be read,
/// as the schematic readers classify it.
fn read_sheet(path: &Path) -> anyhow::Result<Result<Sheet, CallToolResult>> {
    let (content, _) = match crate::tools::load_schematic_tree_or_refusal(path)? {
        Ok(read) => read,
        Err(refusal) => return Ok(Err(refusal)),
    };
    Ok(Sheet::parse(content).map_err(|reason| {
        malformed_schematic_error(
            path,
            format!("Cannot read schematic '{}': {reason}", path.display()),
        )
    }))
}

/// The refusal of a write named for a sheet that changed, or a table it no
/// longer holds; `again` is what to pass back from a fresh listing.
fn stale(operation: &str, target: &str, reason: &str, again: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: target.to_owned(),
            reason: reason.to_owned(),
        },
        format!(
            "{operation} refused: {reason}. Nothing was written; run {LIST} again and pass its \
             {again}."
        ),
    )
}

/// For each project that places a sheet, its symbols' KIID paths and references
/// ([`symbol_references`]).
type References = Vec<Vec<(String, String)>>;

/// Every placed symbol of the design `schematic` belongs to, as its KIID path
/// (`/<sheet path>/<symbol uuid>`) and the reference eeschema shows for it at
/// that path, with the unit of a symbol of several units in the project's
/// notation (`SCH_SYMBOL::GetRef(sheet, true)`), top-level sheet by top-level
/// sheet in hierarchy order. One list for each project placing the sheet.
fn symbol_references(schematic: &Path) -> Result<References, CallToolResult> {
    let owners = crate::tools::resolve_schematic_owners(schematic)
        .map_err(|error| error.into_tool_result())?;
    if owners.is_empty() {
        let tops = vec![(schematic.to_path_buf(), None)];
        return Ok(vec![design_references(tops, UnitNotation::default())?]);
    }
    owners
        .into_iter()
        .map(|owner| {
            let notation = unit_notation_of_project(&owner).unwrap_or_default();
            // A project's paths start at the uuid it gives each top-level
            // sheet, which the sheet's own `(uuid …)` need not be.
            let tops = owner
                .top_level_sheets
                .into_iter()
                .map(|top| (top.schematic, Some(top.uuid)))
                .collect();
            design_references(tops, notation)
        })
        .collect()
}

/// [`symbol_references`] of one design, from its top-level sheets and the
/// uuids their paths start at.
fn design_references(
    tops: Vec<(std::path::PathBuf, Option<String>)>,
    notation: UnitNotation,
) -> Result<Vec<(String, String)>, CallToolResult> {
    let mut references = Vec::new();
    for (top, uuid) in tops {
        let hierarchy = load_saved_hierarchy(&top).map_err(|error| match error {
            SavedHierarchyError::Invalid { path, reason } => malformed_schematic_error(
                &path,
                format!(
                    "Cannot read the hierarchy at '{}': {reason}",
                    path.display()
                ),
            ),
            missing @ SavedHierarchyError::Missing { .. } => missing.into_tool_result(),
        })?;
        let root = uuid.unwrap_or_else(|| hierarchy.root_uuid.clone());
        for instance in &hierarchy.instances {
            let path = format!("/{root}{}", &instance.path[1 + hierarchy.root_uuid.len()..]);
            let tree = &hierarchy.files[instance.file].tree;
            let library = tree
                .find("lib_symbols")
                .map(|symbols| symbols.find_all("symbol"))
                .unwrap_or_default();
            for symbol in tree.find_all("symbol") {
                let recorded = symbol
                    .find_all("instances")
                    .into_iter()
                    .flat_map(|instances| instances.find_all("project"))
                    .flat_map(|project| project.find_all("path"))
                    .find(|record| record.get(1).and_then(SexpNode::as_str) == Some(&path));
                let (Some(placed), Some(uuid), Some(record)) =
                    (symbol_instance(symbol), symbol.find_str("uuid"), recorded)
                else {
                    continue;
                };
                let (Some(lib), Some(reference)) = (
                    find_lib_symbol(&library, &placed),
                    record.find_str("reference"),
                ) else {
                    continue;
                };
                let unit = record
                    .find_f64("unit")
                    .map_or(placed.unit, |unit| unit as u32);
                // A symbol whose unit suffix cannot be read is not linked.
                if let Ok(reference) = notation.reference(lib, reference, unit) {
                    references.push((format!("{path}/{uuid}"), reference));
                }
            }
        }
    }
    Ok(references)
}

/// `text` with each cross-reference `${PART:FIELD}` whose PART `swap` maps
/// given that PART instead, as eeschema scans text for them: a token runs to
/// the first `}`, and an escaped expression, `\${…}` or `\@{…}`, is copied
/// to its closing brace as it is.
fn swap_cross_references<'r>(text: &str, swap: impl Fn(&str) -> Option<&'r str>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        let taken = if rest.starts_with("\\${") || rest.starts_with("\\@{") {
            let mut depth = 0;
            let end = rest
                .char_indices()
                .skip(2)
                .find(|&(_, c)| {
                    depth += i32::from(c == '{') - i32::from(c == '}');
                    depth == 0
                })
                .map_or(rest.len(), |(at, _)| at + 1);
            out.push_str(&rest[..end]);
            end
        } else if let Some(open) = rest.strip_prefix("${") {
            let token = &open[..open.find('}').unwrap_or(open.len())];
            out.push_str("${");
            match token
                .split_once(':')
                .and_then(|(part, field)| Some((swap(part)?, field)))
            {
                Some((new, field)) => out.push_str(&format!("{new}:{field}")),
                None => out.push_str(token),
            }
            2 + token.len()
        } else {
            out.push(next);
            next.len_utf8()
        };
        rest = &rest[taken..];
    }
    out
}

/// `text` as stored: each cross-reference to a reference of the design in
/// KIID form (`SCHEMATIC::ConvertRefsToKIIDs`), the first symbol in hierarchy
/// order that shows it. On a sheet several projects share, only when it is the
/// same symbol in each: a KIID of a symbol one of them lacks resolves to
/// nothing there, while a reference left as typed is resolved by each project.
fn as_kiids(text: &str, references: &References) -> String {
    swap_cross_references(text, |part| {
        let mut found = references.iter().map(|project| {
            project
                .iter()
                .find(|(_, reference)| reference == part)
                .map(|(path, _)| path.as_str())
        });
        let first = found.next()??;
        found
            .all(|other| other.is_some_and(|other| last_uuid(other) == last_uuid(first)))
            .then_some(first)
    })
}

/// The symbol a KIID path ends at, all of it in KiCad 8's `${<uuid>:FIELD}`.
fn last_uuid(path: &str) -> Option<&str> {
    path.rsplit('/').next()
}

/// `text` as shown: each KIID cross-reference to a symbol of the design as
/// its reference (`SCHEMATIC::ConvertKIIDsToRefs`). KiCad finds the symbol by
/// the path's last uuid, and takes the sheet instance the path names, or the
/// first.
fn as_references(text: &str, references: &References) -> String {
    let symbols = || references.iter().flatten();
    swap_cross_references(text, |part| {
        symbols()
            .find(|(path, _)| path == part)
            .or_else(|| symbols().find(|(path, _)| last_uuid(path) == last_uuid(part)))
            .map(|(_, reference)| reference.as_str())
    })
}

/// A table's rows from `args["rows"]`, `columns` cells each, with carriage
/// returns dropped as they are written, or the refusal.
fn requested_rows(args: &Value, columns: usize) -> Result<Vec<Vec<String>>, CallToolResult> {
    let Some(rows) = args["rows"].as_array().filter(|rows| !rows.is_empty()) else {
        return Err(invalid_arg("rows", "must be a non-empty array of rows"));
    };
    rows.iter()
        .enumerate()
        .map(|(index, row)| {
            row.as_array()
                .filter(|cells| cells.len() == columns)
                .and_then(|cells| {
                    cells
                        .iter()
                        .map(|cell| Some(cell.as_str()?.replace('\r', "")))
                        .collect()
                })
                .ok_or_else(|| {
                    invalid_arg(
                        &format!("rows[{index}]"),
                        format!("must be an array of {columns} strings, one per column"),
                    )
                })
        })
        .collect()
}

/// The `(table …)` block eeschema 10 saves for these cells, `columns` to a
/// row and each written from its template, laid out as KiCad lays out a
/// top-level item: from its opening parenthesis to the indented closing one.
fn table_block(
    uuid: &str,
    frame: &str,
    corner: (i64, i64),
    widths: &[i64],
    heights: &[i64],
    cells: &[(&SavedCell, String, String)],
) -> String {
    let lengths = |values: &[i64]| values.iter().map(|&v| mm(v)).collect::<Vec<_>>().join(" ");
    let mut written = Vec::with_capacity(cells.len());
    let mut y = corner.1;
    for (row, &height) in cells.chunks(widths.len()).zip(heights) {
        let mut x = corner.0;
        for ((template, text, cell_uuid), &width) in row.iter().zip(widths) {
            written.push(template.written(text, (x, y), (width, height), cell_uuid));
            x += width;
        }
        y += height;
    }
    // Printed inside the sheet's root, so prettify lays it out one level
    // deep, as it stands in a sheet.
    let printed = format!(
        "(kicad_sch (table (column_count {}) {frame} (column_widths {}) (row_heights {}) \
         (uuid \"{uuid}\") (cells {})))",
        widths.len(),
        lengths(widths),
        lengths(heights),
        written.join(" ")
    );
    let pretty = prettify(&printed);
    pretty["(kicad_sch\n\t".len()..pretty.len() - "\n)\n".len()].to_owned()
}

/// Whether `after` is `before` with table `uuid` written as `block`, added or
/// in place of the old one, and every other top-level item byte for byte in
/// its order. The block is compared as the command writes it into `before`,
/// in the sheet's line ending.
fn only_table_changed(
    before: &Sheet,
    after: &Sheet,
    uuid: &str,
    block: &str,
) -> Result<(), String> {
    let items = |sheet: &Sheet, table: bool| -> Vec<String> {
        sheet
            .items
            .iter()
            .filter(|(_, id, _)| (id.as_deref() == Some(uuid)) == table)
            .map(|(_, _, (start, end))| sheet.content[*start..*end].to_owned())
            .collect()
    };
    if items(before, false) != items(after, false) {
        return Err(format!("a top-level item other than table {uuid} changed"));
    }
    if items(after, true) != [as_written_into(block, &before.content)] {
        return Err(format!("table {uuid} is not written as prepared"));
    }
    Ok(())
}

/// Commit `command`, which writes table `uuid` as `block`, on the sheet as
/// read, and report the table read back.
fn commit_table(
    schematic: &Path,
    before: &Sheet,
    operation: &str,
    command: SchematicCommand,
    uuid: &str,
    block: &str,
    references: &References,
) -> anyhow::Result<CallToolResult> {
    let after = match commit_checked(
        schematic,
        &before.content,
        operation,
        &command,
        |prepared| {
            let after = Sheet::parse(prepared.to_owned())?;
            only_table_changed(before, &after, uuid, block).map(|()| after)
        },
    )? {
        Ok(after) => after,
        Err(refusal) => return Ok(refusal),
    };
    // `only_table_changed` proved the file holds the table, and `Sheet::parse`
    // read it.
    let table = after.table(uuid).map(|table| table.json(references));
    Ok(CallToolResult::json(&json!({
        "table": table,
        "revision": after.revision,
        "source": "file"
    })))
}

/// A table `add_schematic_table` is asked for, checked and in internal units.
struct NewTable {
    corner: (i64, i64),
    widths: Vec<i64>,
    row_height: i64,
    rows: Vec<Vec<String>>,
    /// The external border, header line, row and column separators.
    lines: [bool; 4],
}

impl NewTable {
    fn requested(args: &Value) -> Result<Self, CallToolResult> {
        let length = |value: &Value, field: &str| -> Result<i64, CallToolResult> {
            match millimetres(value, field)? {
                mm if mm > 0.0 => Ok(iu(mm)),
                _ => Err(invalid_arg(field, "must be greater than zero")),
            }
        };
        let corner = (
            iu(millimetres(&args["x"], "x")?),
            iu(millimetres(&args["y"], "y")?),
        );
        let widths = args["column_widths"]
            .as_array()
            .filter(|widths| !widths.is_empty())
            .ok_or_else(|| invalid_arg("column_widths", "must be a non-empty array of numbers"))?
            .iter()
            .enumerate()
            .map(|(index, width)| length(width, &format!("column_widths[{index}]")))
            .collect::<Result<Vec<_>, _>>()?;
        let row_height = match &args["row_height"] {
            Value::Null => iu(ROW_HEIGHT_MM),
            value => length(value, "row_height")?,
        };
        let rows = requested_rows(args, widths.len())?;
        let mut lines = [true; 4];
        for (line, key) in lines.iter_mut().zip([
            "external_border",
            "header_separator",
            "row_separators",
            "column_separators",
        ]) {
            *line = opt_bool_flag(args, key)?.unwrap_or(true);
        }
        Ok(NewTable {
            corner,
            widths,
            row_height,
            rows,
            lines,
        })
    }

    /// The table's block, as `uuid`, its cells as `cell_uuids` row by row and
    /// their cross-references to `references` in KIID form.
    fn block(
        &self,
        uuid: &str,
        cell_uuids: impl Iterator<Item = String>,
        references: &References,
    ) -> String {
        let template = SavedCell::read(NEW_CELL).expect("the new cell is a cell");
        let cells: Vec<_> = self
            .rows
            .iter()
            .flatten()
            .zip(cell_uuids)
            .map(|(text, cell_uuid)| (&template, as_kiids(text, references), cell_uuid))
            .collect();
        // KiCad writes a border's or the separators' stroke only when one of
        // their lines is drawn; a new table's is the default line.
        let [external, header, row_lines, column_lines] = self.lines;
        let yes = |on: bool| if on { "yes" } else { "no" };
        let stroke = |drawn: bool| {
            if drawn {
                " (stroke (width 0) (type default))"
            } else {
                ""
            }
        };
        let frame = format!(
            "(border (external {}) (header {}){}) (separators (rows {}) (cols {}){})",
            yes(external),
            yes(header),
            stroke(external || header),
            yes(row_lines),
            yes(column_lines),
            stroke(row_lines || column_lines)
        );
        let heights = vec![self.row_height; self.rows.len()];
        table_block(uuid, &frame, self.corner, &self.widths, &heights, &cells)
    }
}

async fn handle_add_schematic_table(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let schematic = get_path(args, "schematic")?;
    let table = match NewTable::requested(args) {
        Ok(table) => table,
        Err(refusal) => return Ok(refusal),
    };
    let revision = match opt_string(args, "revision") {
        Ok(revision) => revision,
        Err(refusal) => return Ok(refusal),
    };
    let before = match read_sheet(&schematic)? {
        Ok(sheet) => sheet,
        Err(refusal) => return Ok(refusal),
    };
    if revision.is_some_and(|revision| revision != before.revision) {
        return Ok(stale(
            ADD,
            &schematic.display().to_string(),
            "the sheet changed since this revision was listed",
            "revision",
        ));
    }
    let references = match symbol_references(&schematic) {
        Ok(references) => references,
        Err(refusal) => return Ok(refusal),
    };
    let uuid = new_uuid();
    let block = table.block(&uuid, std::iter::repeat_with(new_uuid), &references);
    let change = ItemChange {
        id: ItemId::new(uuid.clone())?,
        before: None,
        after: Some(block.clone()),
        anchor: new_item_anchor(&before.content, &before.items)?,
        line_break: None,
    };
    let command = SchematicCommand::from_changes(&before.content, ADD, vec![change])?;
    commit_table(
        &schematic,
        &before,
        ADD,
        command,
        &uuid,
        &block,
        &references,
    )
}

async fn handle_list_schematic_tables(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let schematic = get_path(args, "schematic")?;
    let sheet = match read_sheet(&schematic)? {
        Ok(sheet) => sheet,
        Err(refusal) => return Ok(refusal),
    };
    let references = match symbol_references(&schematic) {
        Ok(references) => references,
        Err(refusal) => return Ok(refusal),
    };
    Ok(CallToolResult::json(&json!({
        "count": sheet.tables.len(),
        "tables": sheet.tables.iter().map(|table| table.json(&references)).collect::<Vec<_>>(),
        "revision": sheet.revision,
        "source": "file"
    })))
}

async fn handle_edit_schematic_table(
    args: &Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let schematic = get_path(args, "schematic")?;
    let (uuid, revision) = match (require_str(args, "uuid"), require_str(args, "revision")) {
        (Ok(uuid), Ok(revision)) => (uuid, revision),
        (Err(refusal), _) | (_, Err(refusal)) => return Ok(refusal),
    };
    let before = match read_sheet(&schematic)? {
        Ok(sheet) => sheet,
        Err(refusal) => return Ok(refusal),
    };
    if before.revision != revision {
        return Ok(stale(
            EDIT,
            uuid,
            "the sheet changed since list_schematic_tables returned this revision",
            "uuid and revision",
        ));
    }
    let Some(table) = before.table(uuid) else {
        if let Some((kind, _, _)) = before
            .items
            .iter()
            .find(|(_, id, _)| id.as_deref() == Some(uuid))
        {
            return Ok(invalid_arg(
                "uuid",
                format!("'{uuid}' is a {kind}, not a table"),
            ));
        }
        return Ok(stale(
            EDIT,
            uuid,
            "no table of the sheet has this uuid",
            "uuid and revision",
        ));
    };
    // Its cells are laid out from the table's corner along the columns and
    // rows; a merged or rotated cell is not, so KiCad must edit that table.
    if let Some(cell) = table.cells.iter().find(|cell| cell.merged || cell.rotated) {
        let reason = format!(
            "cell {} is {}; rows are replaced only in a table of unmerged, unrotated cells",
            cell.uuid,
            if cell.merged { "merged" } else { "rotated" }
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: EDIT.to_owned(),
                reasons: vec![reason.clone()],
            },
            format!("Table '{uuid}' was not changed: {reason}. Edit it in KiCad."),
        ));
    }
    let rows = match requested_rows(args, table.column_widths.len()) {
        Ok(rows) => rows,
        Err(refusal) => return Ok(refusal),
    };
    let references = match symbol_references(&schematic) {
        Ok(references) => references,
        Err(refusal) => return Ok(refusal),
    };
    // A row that stays keeps its height and its cells; a new row is made
    // from the last.
    let old: Vec<&[SavedCell]> = table.rows().collect();
    let mut heights = Vec::with_capacity(rows.len());
    let mut cells = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let kept = index.min(old.len() - 1);
        heights.push(table.row_heights[kept]);
        for (template, text) in old[kept].iter().zip(row) {
            let cell_uuid = if index == kept {
                template.uuid.clone()
            } else {
                new_uuid()
            };
            cells.push((template, as_kiids(text, &references), cell_uuid));
        }
    }
    let block = table_block(
        uuid,
        &table.frame,
        table.cells[0].xy,
        &table.column_widths,
        &heights,
        &cells,
    );
    let command =
        SchematicCommand::replace_item(&before.content, ItemId::new(uuid)?, block.clone(), EDIT)?;
    commit_table(
        &schematic,
        &before,
        EDIT,
        command,
        uuid,
        &block,
        &references,
    )
}

#[cfg(test)]
#[path = "sch_tables_tests.rs"]
mod tests;
