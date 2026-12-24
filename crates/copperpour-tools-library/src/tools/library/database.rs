//! KiCad database libraries (#139): a `.kicad_dbl` file maps rows of a
//! database to symbols. Each row names a symbol of an ordinary library, and
//! its columns give that symbol's footprint and fields, as KiCad's
//! `SCH_IO_DATABASE::loadSymbolFromRow` builds it
//! (`eeschema/sch_io/database/sch_io_database.cpp`, 10.0.8).

use super::lib_tables::expand_lib_uri;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::positioned_property;
use copperpour_schematic_editor::Property;
use copperpour_schematic_editor::library::{
    FieldJustify, SymbolLibrarySource, resolve_lib_symbol_flattened_node, resolve_lib_symbol_node,
};
use copperpour_schematic_editor::sexp::{SexpNode, atom, qstr, tagged};
use copperpour_tool_api::tools::dblib::{DatabaseRow, DbLibConnection, DbLibProvider};
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
struct Settings {
    #[serde(default)]
    meta: Meta,
    #[serde(default)]
    source: Source,
    #[serde(default)]
    libraries: Vec<Table>,
    #[serde(default)]
    globally_unique_keys: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Meta {
    version: u32,
}

/// Where the database is. A connection string can hold a password, so no
/// refusal quotes any part of the source.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Source {
    /// `odbc`, or KiCad 11's `sqlite`, which reads the file at `path`.
    r#type: String,
    path: String,
    connection_string: String,
}

/// One of the file's `libraries`: a table, and the columns KiCad reads.
#[derive(Debug, Deserialize)]
struct Table {
    name: String,
    table: String,
    key: String,
    symbols: String,
    footprints: String,
    #[serde(default)]
    properties: Properties,
    #[serde(default)]
    fields: Vec<Field>,
}

impl Table {
    /// The first file format listed two of the properties among the fields.
    fn move_properties_from_fields(&mut self) {
        let properties = &mut self.properties;
        self.fields.retain_mut(|field| {
            let property = match field.name.as_str() {
                "ki_description" => &mut properties.description,
                "ki_fp_filters" => &mut properties.footprint_filters,
                _ => return true,
            };
            *property = std::mem::take(&mut field.column);
            false
        });
    }

    /// A column the file names for the symbol, footprints or a field that
    /// `row` lacks. One spelled in another case is not missing: KiCad reads the
    /// table but leaves that column's value out.
    fn missing_column(&self, row: &DatabaseRow) -> Option<&str> {
        [&self.symbols, &self.footprints]
            .into_iter()
            .chain(self.fields.iter().map(|field| &field.column))
            .map(String::as_str)
            .find(|column| {
                !column.is_empty() && !row.keys().any(|name| name.eq_ignore_ascii_case(column))
            })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Properties {
    description: String,
    footprint_filters: String,
    keywords: String,
    exclude_from_bom: String,
    exclude_from_board: String,
    exclude_from_sim: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Field {
    column: String,
    name: String,
}

/// Why a database library cannot be used.
#[derive(Debug)]
pub(super) struct DatabaseRefusal {
    cause: Cause,
    message: String,
}

#[derive(Debug)]
enum Cause {
    /// The `.kicad_dbl` file is missing or cannot be read, or the database
    /// file it names is missing, whose own path can hold a password.
    NoFile(PathBuf),
    /// The `.kicad_dbl` file is not one KiCad would read.
    Malformed { path: PathBuf, reason: String },
    /// The database cannot be reached or read, or lacks something it names.
    Blocked,
}

impl DatabaseRefusal {
    fn blocked(message: String) -> Self {
        Self {
            cause: Cause::Blocked,
            message,
        }
    }

    pub(super) fn message(&self) -> &str {
        &self.message
    }

    pub(super) fn into_result(self, operation: &str) -> CallToolResult {
        let kind = match self.cause {
            Cause::NoFile(path) => ToolErrorKind::file_not_found(path),
            Cause::Malformed { path, reason } => ToolErrorKind::MalformedFile {
                path: path.display().to_string(),
                reason,
            },
            Cause::Blocked => ToolErrorKind::PlanBlocked {
                operation: operation.to_owned(),
                reasons: vec![self.message.clone()],
            },
        };
        CallToolResult::error_kind(kind, self.message)
    }
}

/// Whether a library table's row names a database library.
pub(super) fn is_database(row: &serde_json::Value) -> bool {
    row["type"] == "Database"
}

/// A database library, open for reading.
pub(super) struct DatabaseLibrary {
    nickname: String,
    settings: Settings,
    connection: Box<dyn DbLibConnection>,
}

impl DatabaseLibrary {
    /// Open the library that `row` of a symbol library table names.
    pub(super) fn open(
        row: &serde_json::Value,
        project_dir: Option<&Path>,
        provider: &dyn DbLibProvider,
    ) -> Result<Self, DatabaseRefusal> {
        let nickname = row["nickname"].as_str().unwrap_or_default().to_owned();
        let uri = row["uri"].as_str().unwrap_or_default();
        let file = PathBuf::from(row["path"].as_str().unwrap_or(uri));
        let text = std::fs::read(&file).map_err(|error| DatabaseRefusal {
            message: format!(
                "Database library '{nickname}' cannot be used: its file '{uri}' cannot be read: \
                 {error}."
            ),
            cause: Cause::NoFile(file.clone()),
        })?;
        let mut settings: Settings = serde_json::from_slice(&text).map_err(|error| {
            // The error itself can quote a value, such as a password.
            let reason = format!(
                "{} at line {} column {}",
                match error.classify() {
                    serde_json::error::Category::Data => "a value is missing or of the wrong type",
                    _ => "the JSON is not valid",
                },
                error.line(),
                error.column()
            );
            DatabaseRefusal {
                message: format!(
                    "Database library '{nickname}' cannot be used: '{}' is not a valid .kicad_dbl \
                     file: {reason}.",
                    file.display()
                ),
                cause: Cause::Malformed {
                    path: file.clone(),
                    reason,
                },
            }
        })?;
        // `/` separates a table's name from the key, so KiCad drops it from the
        // name (`DATABASE_LIB_SETTINGS`).
        let named_as_fields = settings.meta.version < 1;
        for table in &mut settings.libraries {
            table.name.retain(|c| c != '/');
            if named_as_fields {
                table.move_properties_from_fields();
            }
        }
        let unusable = |cause, reason: String| DatabaseRefusal {
            cause,
            message: format!(
                "Database library '{nickname}' ({}) cannot be used: {reason}.",
                file.display()
            ),
        };
        let database = sqlite_file(&settings.source, &file, project_dir)
            .map_err(|reason| unusable(Cause::Blocked, reason))?;
        let connection = provider
            .open(&database)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => unusable(
                    Cause::NoFile(file.clone()),
                    "its database file is missing".to_owned(),
                ),
                _ => unusable(
                    Cause::Blocked,
                    format!("its database cannot be opened: {error}"),
                ),
            })?;
        Ok(Self {
            nickname,
            settings,
            connection,
        })
    }

    /// What KiCad writes before the key in the names of `table`'s symbols.
    fn prefix(&self, table: &Table) -> String {
        if self.settings.globally_unique_keys || table.name.is_empty() {
            String::new()
        } else {
            format!("{}/", table.name)
        }
    }

    fn query_error(&self, table: &Table, error: &str) -> DatabaseRefusal {
        DatabaseRefusal::blocked(format!(
            "Database library '{}' cannot be used: reading its table '{}' failed: {error}.",
            self.nickname, table.table
        ))
    }

    /// The symbol `name` (`<library>/<key>`), flattened, or `None` when no
    /// table has that key. `symbols` resolves the library symbol its row names.
    pub(super) fn symbol(
        &self,
        name: &str,
        symbols: &dyn SymbolLibrarySource,
    ) -> Result<Option<SexpNode>, DatabaseRefusal> {
        // Of two tables with the key, KiCad uses the later one.
        for table in self.settings.libraries.iter().rev() {
            let Some(key) = name.strip_prefix(&self.prefix(table)) else {
                continue;
            };
            let Some(row) = self
                .row(table, key)
                .map_err(|error| self.query_error(table, &error))?
            else {
                continue;
            };
            if let Some(column) = table.missing_column(&row) {
                return Err(self.query_error(table, &format!("it has no column '{column}'")));
            }
            let base_id = row.get(&table.symbols).map_or("", String::as_str);
            let Some(base) = resolve_lib_symbol_flattened_node(base_id, symbols) else {
                return Err(DatabaseRefusal::blocked(format!(
                    "Database symbol '{}:{name}' cannot be built: its row names the library \
                     symbol '{base_id}' (column '{}'), which the symbol library tables do not \
                     resolve.",
                    self.nickname, table.symbols
                )));
            };
            let base_name = base_id.split_once(':').map_or(base_id, |(_, name)| name);
            let parent = resolve_lib_symbol_node(base_id, symbols)
                .and_then(|base| base.get_value("extends").map(str::to_owned))
                .and_then(|parent| resolve_lib_symbol_flattened_node(&parent, symbols));
            return Ok(Some(symbol_from_row(
                base,
                base_name,
                parent.as_ref(),
                name,
                table,
                &row,
            )));
        }
        Ok(None)
    }

    /// The row for `key`, which is spelled as in a symbol's name: KiCad
    /// replaces characters a name may not hold.
    fn row(&self, table: &Table, key: &str) -> Result<Option<DatabaseRow>, String> {
        let row = self.connection.row(&table.table, &table.key, key)?;
        if row.is_some() {
            return Ok(row);
        }
        let mut raw = None;
        self.connection
            .visit_rows(&table.table, &table.key, &[], &mut |candidate, _| {
                if legal_name(candidate) == key {
                    raw = Some(candidate.to_owned());
                }
                raw.is_none()
            })?;
        match raw {
            Some(raw) => self.connection.row(&table.table, &table.key, &raw),
            None => Ok(None),
        }
    }

    /// The names, at most `limit`, of the symbols whose name, key or mapped
    /// columns contain `text`, which is lowercase.
    pub(super) fn search(&self, text: &str, limit: usize) -> Result<Vec<String>, DatabaseRefusal> {
        let mut names = Vec::new();
        for table in &self.settings.libraries {
            let mut columns = vec![
                table.symbols.as_str(),
                table.properties.description.as_str(),
                table.properties.keywords.as_str(),
            ];
            columns.extend(table.fields.iter().map(|field| field.column.as_str()));
            let prefix = self.prefix(table);
            self.connection
                .visit_rows(&table.table, &table.key, &columns, &mut |key, values| {
                    if names.len() == limit {
                        return false;
                    }
                    let name = format!("{prefix}{}", legal_name(key));
                    if [name.as_str(), key]
                        .into_iter()
                        .chain(values.iter().map(String::as_str))
                        .any(|value| value.to_lowercase().contains(text))
                    {
                        names.push(name);
                    }
                    true
                })
                .map_err(|error| self.query_error(table, &error))?;
        }
        Ok(names)
    }
}

/// A key as it stands in a symbol's name (`LIB_ID::FixIllegalChars`).
fn legal_name(key: &str) -> String {
    key.replace([':', '\t', '\n', '\r', '\\', '<', '>', '"'], "_")
}

/// The SQLite file `source` names, for the `.kicad_dbl` at `file`.
fn sqlite_file(
    source: &Source,
    file: &Path,
    project_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let folder = file.parent().unwrap_or(Path::new("")).to_string_lossy();
    if source.r#type == "sqlite" {
        return database_path(&source.path.replace("${CWD}", &folder), project_dir);
    }
    if source.connection_string.is_empty() {
        return Err(
            "its connection_string is empty, as when it names an ODBC data source, and Copperpour \
             reads only a library whose connection_string names a SQLite driver and its Database \
             file"
                .to_owned(),
        );
    }
    let options = connection_options(&source.connection_string.replace("${CWD}", &folder));
    let option = |name: &str| {
        options
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    match option("Driver") {
        Some(driver) if driver.to_ascii_lowercase().contains("sqlite") => {}
        Some(_) => {
            return Err(
                "its connection_string names an ODBC driver that is not a SQLite one, and \
                 Copperpour reads only SQLite databases"
                    .to_owned(),
            );
        }
        None => return Err("its connection_string names no SQLite Driver".to_owned()),
    }
    let Some(database) = option("Database") else {
        return Err("its connection_string names no Database file".to_owned());
    };
    database_path(database, project_dir)
}

/// The absolute path of the database file `database`.
fn database_path(database: &str, project_dir: Option<&Path>) -> Result<PathBuf, String> {
    let Some(path) = expand_lib_uri(database, project_dir) else {
        return Err("its database file cannot be found".to_owned());
    };
    if path.is_relative() {
        return Err(
            "its database path is relative; start it with ${CWD}, the folder of the .kicad_dbl \
             file"
                .to_owned(),
        );
    }
    Ok(path)
}

/// The `key=value` pairs of an ODBC connection string; a value in braces may
/// hold a semicolon.
fn connection_options(text: &str) -> Vec<(String, String)> {
    let mut options = Vec::new();
    let mut rest = text;
    while let Some((key, after)) = rest.split_once('=') {
        let braced = after
            .strip_prefix('{')
            .and_then(|value| value.split_once('}'));
        let (value, next) = match braced {
            Some((value, next)) => (value, next.trim_start_matches(';')),
            None => after.split_once(';').unwrap_or((after, "")),
        };
        options.push((key.trim().to_owned(), value.trim().to_owned()));
        rest = next;
    }
    options
}

/// `base`, the library symbol `base_name`, renamed `name` and with `row`'s
/// values, as `loadSymbolFromRow` sets them. When `base` extends `parent`,
/// KiCad sets them on the derived symbol and `LIB_SYMBOL::Flatten` then takes
/// from the parent what the row left empty, and the exclude-from attributes.
fn symbol_from_row(
    base: SexpNode,
    base_name: &str,
    parent: Option<&SexpNode>,
    name: &str,
    table: &Table,
    row: &DatabaseRow,
) -> SexpNode {
    let SexpNode::List(mut symbol) = base else {
        return base;
    };
    symbol[1] = qstr(name);
    for unit in &mut symbol {
        if unit.tag() == Some("symbol")
            && let Some(suffix) = unit.value().and_then(|unit| unit.strip_prefix(base_name))
        {
            let renamed = qstr(format!("{name}{suffix}"));
            if let SexpNode::List(children) = unit {
                children[1] = renamed;
            }
        }
    }
    let mapped = |column: &str| row.get(column).filter(|_| !column.is_empty());

    let footprints: Vec<&str> = mapped(&table.footprints)
        .map_or("", String::as_str)
        .split([';', '\t', '\r', '\n'])
        .filter(|footprint| !footprint.is_empty())
        .collect();
    if let Some(first) = footprints.first() {
        set_field(&mut symbol, "Footprint", first);
    }
    // The filters replace the library symbol's; a space separates two of them.
    let filters: Vec<String> = footprints
        .into_iter()
        .chain(mapped(&table.properties.footprint_filters).map(String::as_str))
        .filter(|filter| !filter.is_empty())
        .map(|filter| filter.replace(' ', "{space}"))
        .collect();
    set_or_remove(&mut symbol, "ki_fp_filters", &filters.join(" "));
    if let Some(description) = mapped(&table.properties.description) {
        set_field(&mut symbol, "Description", description);
    }
    if let Some(keywords) = mapped(&table.properties.keywords) {
        set_or_remove(&mut symbol, "ki_keywords", keywords);
    }

    // The file says what a symbol is left out of for simulation, and what it
    // is in for the BOM and the board.
    for (column, flag, value_when_excluded) in [
        (&table.properties.exclude_from_sim, "exclude_from_sim", true),
        (&table.properties.exclude_from_bom, "in_bom", false),
        (&table.properties.exclude_from_board, "on_board", false),
    ] {
        let Some(excluded) = mapped(column)
            .filter(|_| parent.is_none())
            .and_then(|value| boolean(value))
        else {
            continue;
        };
        let value = if excluded == value_when_excluded {
            "yes"
        } else {
            "no"
        };
        let node = tagged(flag, vec![atom(value)]);
        match symbol.iter_mut().find(|child| child.tag() == Some(flag)) {
            Some(child) => *child = node,
            None => symbol.insert(2, node),
        }
    }

    for field in &table.fields {
        let Some(value) = mapped(&field.column) else {
            continue;
        };
        // The footprints column may list several; the first is set above.
        if field.name == "Footprint" && field.column == table.footprints {
            continue;
        }
        set_field(&mut symbol, &field.name, value);
    }
    for name in INHERITED {
        // A filters column that is there, even with an empty cell, replaces the
        // parent's filters.
        if name == "ki_fp_filters" && mapped(&table.properties.footprint_filters).is_some() {
            continue;
        }
        let inherited = parent.and_then(|parent| {
            let children = parent.children();
            field_index(children, name).map(|at| children[at].clone())
        });
        let Some(inherited) = inherited else {
            continue;
        };
        match field_index(&symbol, name) {
            Some(at)
                if Property::from_sexp(&symbol[at]).is_some_and(|own| own.value.is_empty()) =>
            {
                symbol[at] = inherited;
            }
            Some(_) => {}
            None => insert_before_units(&mut symbol, inherited),
        }
    }
    SexpNode::List(symbol)
}

/// What a derived symbol that leaves it empty takes from its parent: the
/// mandatory fields, the keywords and the footprint filters.
const INHERITED: [&str; 7] = [
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
    "ki_keywords",
    "ki_fp_filters",
];

/// A cell KiCad reads as a boolean (`SCH_IO_DATABASE::boolFromAny`).
fn boolean(value: &str) -> Option<bool> {
    match value.to_lowercase().as_str() {
        "true" | "yes" | "y" | "1" => Some(true),
        "false" | "no" | "n" | "0" => Some(false),
        _ => None,
    }
}

fn field_index(symbol: &[SexpNode], name: &str) -> Option<usize> {
    symbol.iter().position(|child| {
        child.tag() == Some("property")
            && Property::from_sexp(child).is_some_and(|property| property.name == name)
    })
}

/// Set the field `name`, adding it, hidden, before the units when the symbol
/// lacks it.
fn set_field(symbol: &mut Vec<SexpNode>, name: &str, value: &str) {
    let at = field_index(symbol, name);
    let mut property = at
        .and_then(|at| Property::from_sexp(&symbol[at]))
        .unwrap_or_else(|| {
            positioned_property(name, value, 0.0, 0.0, 0.0, true, FieldJustify::default())
        });
    value.clone_into(&mut property.value);
    match at {
        Some(at) => symbol[at] = property.to_sexp(),
        None => insert_before_units(symbol, property.to_sexp()),
    }
}

fn insert_before_units(symbol: &mut Vec<SexpNode>, property: SexpNode) {
    let units = symbol
        .iter()
        .position(|child| child.tag() == Some("symbol"))
        .unwrap_or(symbol.len());
    symbol.insert(units, property);
}

/// [`set_field`] for a `ki_` property, which KiCad leaves out when empty.
fn set_or_remove(symbol: &mut Vec<SexpNode>, name: &str, value: &str) {
    if !value.is_empty() {
        set_field(symbol, name, value);
    } else if let Some(at) = field_index(symbol, name) {
        symbol.remove(at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use copperpour_schematic_editor::sexp::parser::parse;

    /// `R`, built from a row with the columns `columns`, by field name.
    fn build(settings: &str, columns: &[(&str, &str)]) -> Vec<(String, String)> {
        let parent = parse(
            r#"(symbol "P" (property "Datasheet" "parent.pdf") (property "ki_fp_filters" "P_*"))"#,
        );
        let base = parse(
            r#"(symbol "R" (property "Reference" "R") (property "Datasheet" "") (symbol "R_1_1"))"#,
        );
        let row = columns
            .iter()
            .map(|(column, value)| ((*column).to_owned(), (*value).to_owned()))
            .collect();
        let symbol = symbol_from_row(
            base.unwrap(),
            "R",
            Some(&parent.unwrap()),
            "Lib/1",
            &serde_json::from_str(settings).unwrap(),
            &row,
        );
        let children = symbol.children();
        let unit = children.iter().find(|child| child.tag() == Some("symbol"));
        assert_eq!(unit.unwrap().value(), Some("Lib/1_1_1"));
        let fields = children.iter().filter_map(Property::from_sexp);
        fields.map(|field| (field.name, field.value)).collect()
    }

    /// The rules of `loadSymbolFromRow` and `LIB_SYMBOL::Flatten` that the
    /// fixture's rows do not reach.
    #[test]
    fn a_row_sets_fields_as_kicad_does() {
        let field = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        let row = [("Fp", "A:1;A:2"), ("Alt", "B:1"), ("Filters", "")];
        let table = |fields: &str, properties: &str| {
            format!(
                r#"{{"name": "Lib", "table": "T", "key": "Id", "symbols": "Symbol",
                    "footprints": "Fp", "fields": [{fields}], "properties": {{{properties}}}}}"#
            )
        };
        // The derived symbol's empty field is its parent's. The footprints
        // column gives the footprint field its first footprint, and any other
        // field its whole text.
        let fields = r#"{"column": "Fp", "name": "Footprint"}, {"column": "Fp", "name": "All"}"#;
        assert_eq!(
            build(&table(fields, ""), &row),
            [
                field("Reference", "R"),
                field("Datasheet", "parent.pdf"),
                field("Footprint", "A:1"),
                field("ki_fp_filters", "A:1 A:2"),
                field("All", "A:1;A:2"),
            ]
        );
        // Another column may give the footprint field.
        let built = build(
            &table(r#"{"column": "Alt", "name": "Footprint"}"#, ""),
            &row,
        );
        assert!(built.contains(&field("Footprint", "B:1")), "{built:?}");
        // The parent's filters stand in for no filters column, but not for an
        // empty cell of one.
        let row = [("Fp", ""), ("Filters", "")];
        let built = build(&table("", ""), &row);
        assert!(built.contains(&field("ki_fp_filters", "P_*")), "{built:?}");
        let built = build(&table("", r#""footprint_filters": "Filters""#), &row);
        assert!(
            !built.iter().any(|(name, _)| name == "ki_fp_filters"),
            "{built:?}"
        );
    }
}
