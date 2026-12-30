//! KiCad footprint and symbol library table resolution, listing, and registration.

use super::database::{embedded_symbol, is_database};
use super::footprint_ops::escape_library_string;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{ToolContext, get_path, invalid_arg, require_str};
use copperpour_schematic_editor::library::{SymbolRefusal, VersionedSymbol};
use copperpour_sexp::parser::{SexpNode, parse_sexp};
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, as_written_into, find_balanced_block, find_block_starts,
    find_direct_child_blocks, write_atomic_if_unchanged, write_new_atomic,
};
use copperpour_tool_api::tools::dblib::Databases;
use serde_json::json;
use std::path::{Component, Path, PathBuf};

/// Returns the path to the global fp-lib-table file, or `None` when the
/// user's home directory is unknown.
pub fn global_fp_lib_table() -> Option<PathBuf> {
    crate::tools::kicad_config_dir().map(|dir| dir.join("fp-lib-table"))
}

/// Returns the path to the global sym-lib-table file, or `None` as above.
pub fn global_sym_lib_table() -> Option<PathBuf> {
    crate::tools::kicad_config_dir().map(|dir| dir.join("sym-lib-table"))
}

/// What a global-table refusal names.
const GLOBAL_TABLE: &str = "KiCad's global library table";

/// The libraries in a global table, or none when there is no table path:
/// the same answer as a table that does not exist.
pub fn read_global_lib_table(table: Option<PathBuf>) -> Vec<serde_json::Value> {
    table
        .map(|path| read_flat_lib_table(&path))
        .unwrap_or_default()
}

/// The libraries `search_symbols` and `search_footprints` read, from the global
/// table and, given one, the project's table: one row per nickname, the
/// project's over the global one and a later row over an earlier one, as
/// `LIBRARY_MANAGER::Rows` keeps them (`common/libraries/library_manager.cpp`).
/// A disabled winner leaves its library out: KiCad does not place from it
/// (#918).
///
/// `Rows` lists the global rows first, a project row in the place of the global
/// row it replaces. A search reads the project's rows first instead, in the
/// project table's order, so that a `limit` reached in the stock libraries does
/// not cut off the project's own (#1311).
///
/// A table that does not exist holds no libraries. One of the two that exists
/// but cannot be read is refused, as `list_footprint_libraries` and
/// `list_symbol_libraries` refuse it: read as no libraries, it would turn into
/// an answer of no matches. A table nested in one of them that cannot be read
/// is left out, as KiCad leaves it out, with the row marked not ok
/// (`LIBRARY_MANAGER::loadNestedTables`, `common/libraries/library_manager.cpp`).
pub fn searched_libraries(
    global_table: Option<PathBuf>,
    project_table: Option<PathBuf>,
) -> Result<Vec<serde_json::Value>, CallToolResult> {
    // (from the project table, row), in KiCad's order.
    let mut rows: Vec<(bool, serde_json::Value)> = Vec::new();
    // The project table's nicknames, in its own order.
    let mut project_order: Vec<serde_json::Value> = Vec::new();
    let tables = global_table
        .map(|table| (false, table))
        .into_iter()
        .chain(project_table.map(|table| (true, table)));
    for (from_project, table) in tables {
        for lib in read_lib_table_or_error(&table)? {
            if from_project && !project_order.contains(&lib["nickname"]) {
                project_order.push(lib["nickname"].clone());
            }
            match rows
                .iter_mut()
                .find(|(_, row)| row["nickname"] == lib["nickname"])
            {
                Some(row) => *row = (from_project, lib),
                None => rows.push((from_project, lib)),
            }
        }
    }
    let (mut project, global): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .filter(|(_, lib)| lib["disabled"] != true)
        .partition(|(from_project, _)| *from_project);
    project.sort_by_key(|(_, lib)| {
        project_order
            .iter()
            .position(|nickname| *nickname == lib["nickname"])
    });
    Ok(project
        .into_iter()
        .chain(global)
        .map(|(_, lib)| lib)
        .collect())
}

/// Directory of the structurally proven project that owns `file`, falling back
/// to the file's own directory when it belongs to no project — a loose
/// schematic keeps resolving against the tables beside it.
///
/// The project file is found by scanning for the extension rather than by name:
/// a sheet's filename says nothing about what the project is called.
///
/// A library table sitting beside `file` is the most specific answer. An
/// ancestor project is accepted only when its parsed root schematic reaches
/// this file; several in one folder share its tables. Unproven owners, or
/// owners in different folders, produce the existing structured conflict,
/// naming the schematic directory and all candidate roots (#189).
pub fn project_root_for(
    file: &Path,
) -> Result<Option<PathBuf>, crate::tools::SchematicTargetError> {
    project_root_for_from(file, std::env::current_dir)
}

/// [`project_root_for`], with a relative `file`'s ancestors scanned from
/// `current_dir()`.
pub fn project_root_for_from(
    file: &Path,
    current_dir: impl FnOnce() -> std::io::Result<PathBuf>,
) -> Result<Option<PathBuf>, crate::tools::SchematicTargetError> {
    let Some(start) = file.parent() else {
        return Ok(None);
    };
    if holds_lib_table(start) {
        return Ok(Some(start.to_path_buf()));
    }
    Ok(
        crate::tools::resolve_schematic_owners_from(file, current_dir)?
            .first()
            .and_then(|ownership| ownership.project_file.parent().map(Path::to_path_buf))
            .or_else(|| Some(start.to_path_buf())),
    )
}

/// Whether `dir` carries a library table of its own.
fn holds_lib_table(dir: &Path) -> bool {
    dir.join("sym-lib-table").is_file() || dir.join("fp-lib-table").is_file()
}

/// Symbol libraries resolved as KiCad does: project `sym-lib-table` (shadowing
/// same-nickname global entries), then global. A nickname whose shadowing row
/// is `(disabled)` resolves to nothing, as KiCad's `LIBRARY_MANAGER::GetRow`
/// returns that row and its users skip a disabled one (ERC reports it as
/// `lib_symbol_issues`, `ERC_TESTER::TestLibSymbolIssues`). Only when there is
/// no global table at all does the conventional `<nickname>.kicad_symdir` /
/// `.kicad_sym` layout in the install stand in for it (#918).
///
/// Both the flattened tables and the install dirs are memoised: placing one
/// component asks for candidates at least twice, and the default global table
/// is a `(type "Table")` indirection to ~200 bundled entries, each of which
/// re-probes the install roots when `${KICAD*_DIR}` is unset.
pub struct KiCadSymbolSource {
    project_dir: Option<PathBuf>,
    global_table: Option<PathBuf>,
    /// What reads the databases of database libraries, for a tool that places
    /// their symbols.
    databases: Option<Databases>,
    tables: std::sync::OnceLock<Vec<serde_json::Value>>,
    install_dirs: std::sync::OnceLock<Vec<PathBuf>>,
}

impl KiCadSymbolSource {
    pub fn new(project_dir: Option<PathBuf>) -> Self {
        Self::with_global_table(project_dir, global_sym_lib_table())
    }

    /// As [`KiCadSymbolSource::new`], reading the global table from
    /// `global_table` instead of KiCad's configuration directory.
    pub fn with_global_table(project_dir: Option<PathBuf>, global_table: Option<PathBuf>) -> Self {
        Self {
            project_dir,
            global_table,
            databases: None,
            tables: std::sync::OnceLock::new(),
            install_dirs: std::sync::OnceLock::new(),
        }
    }

    /// For a `.kicad_sch` or `.kicad_pcb` — `sym-lib-table` sits at the project
    /// root, which is the nearest ancestor holding a `.kicad_pro`. A
    /// hierarchical sheet under `<proj>/sheets/` therefore still resolves
    /// against `<proj>/sym-lib-table`: KiCad anchors `KIPRJMOD` at the project,
    /// not at the sheet.
    pub fn for_file(file: &Path) -> Result<Self, crate::tools::SchematicTargetError> {
        Ok(Self::new(project_root_for(file)?))
    }

    /// As [`KiCadSymbolSource::for_file`], with the symbols of database
    /// libraries (#139).
    pub fn for_placement<F: crate::tools::ContextFlavor>(
        file: &Path,
        ctx: &ToolContext<F>,
    ) -> Result<Self, crate::tools::SchematicTargetError> {
        let mut source = Self::for_file(file)?;
        source.databases = Some(Databases::of(ctx));
        Ok(source)
    }

    /// The rows in the order KiCad reads them: the global table's, then the
    /// project's, each tagged with the table it came from.
    fn tables(&self) -> &[serde_json::Value] {
        self.tables.get_or_init(|| {
            let mut libs = Vec::new();
            let project = self
                .project_dir
                .as_ref()
                .map(|dir| dir.join("sym-lib-table"));
            for table in self.global_table.iter().chain(project.iter()) {
                libs.extend(read_flat_lib_table(table).into_iter().map(|mut lib| {
                    lib["table"] = json!(table.to_string_lossy());
                    lib
                }));
            }
            libs
        })
    }

    /// The row KiCad uses for `nickname`: the last one read. `LIBRARY_MANAGER::Rows`
    /// (`common/libraries/library_manager.cpp`) reads the global table, then the
    /// project's, and a later row of a nickname replaces an earlier one, also
    /// within one table and after a nested table's rows.
    pub(super) fn row(&self, nickname: &str) -> Option<&serde_json::Value> {
        self.tables()
            .iter()
            .rev()
            .find(|lib| lib["nickname"].as_str() == Some(nickname))
    }

    /// Where `nickname`'s library file may be, for a tool that only reads it
    /// (such as `get_symbol_info`): every row of that name, enabled or
    /// not, the one KiCad uses first, then the install's conventional layout,
    /// as before #918. Reading a
    /// disabled library leaves nothing in a design that ERC would report;
    /// placing from one is what KiCad refuses, and
    /// `SymbolLibrarySource::candidates` keeps that rule.
    pub fn readable_paths(&self, nickname: &str) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .tables()
            .iter()
            .rev()
            .filter(|lib| lib["nickname"].as_str() == Some(nickname))
            .filter_map(|lib| lib["path"].as_str().map(PathBuf::from))
            .collect();
        out.extend(self.install_paths(nickname));
        out
    }

    /// `<nickname>.kicad_symdir` and `.kicad_sym` directly inside the
    /// install's symbol directories. Validate the nickname before adding a
    /// suffix, and reject both platforms' path syntax regardless of the host.
    fn install_paths(&self, nickname: &str) -> Vec<PathBuf> {
        let mut components = Path::new(nickname).components();
        if nickname.contains(['/', '\\', ':', '\0'])
            || !matches!(
                (components.next(), components.next()),
                (Some(Component::Normal(_)), None)
            )
        {
            return Vec::new();
        }
        self.install_dirs
            .get_or_init(|| crate::tools::find_kicad_library_dirs("symbols"))
            .iter()
            .flat_map(|base| {
                [
                    base.join(format!("{nickname}.kicad_symdir")),
                    base.join(format!("{nickname}.kicad_sym")),
                ]
            })
            .collect()
    }

    /// Whether there is a global table to read: without one, the install's
    /// libraries stand in for it.
    fn has_global_table(&self) -> bool {
        self.global_table.as_deref().is_some_and(Path::is_file)
    }
}

impl copperpour_schematic_editor::library::SymbolLibrarySource for KiCadSymbolSource {
    fn unavailable(&self, nickname: &str) -> Option<String> {
        match self.row(nickname) {
            // `register_symbol_library` leaves an existing row as it is, and
            // with `replace_existing` changes only its uri: it cannot enable
            // the row, so only KiCad's dialog is offered.
            Some(row) if row["disabled"] == true => Some(format!(
                "disabled in {}, so KiCad does not use it. Enable it in KiCad's \
                 Preferences > Manage Symbol Libraries",
                row["disabled_by"]
                    .as_str()
                    .or(row["table"].as_str())
                    .unwrap_or("its library table")
            )),
            None if self.has_global_table() => Some(
                "not listed in the project's or KiCad's global symbol library table, so KiCad \
                 does not use it. Register it with register_symbol_library, or use a library \
                 the project's configuration lists"
                    .to_string(),
            ),
            _ => None,
        }
    }

    fn disabled(&self, nickname: &str) -> bool {
        self.row(nickname)
            .is_some_and(|row| row["disabled"] == true)
    }

    fn built_symbol(&self, lib_id: &str) -> Option<Result<VersionedSymbol, SymbolRefusal>> {
        let databases = self.databases.as_ref()?;
        let (nickname, _) = lib_id.split_once(':')?;
        let row = self.row(nickname)?;
        if !is_database(row) || row["disabled"] == true {
            return None;
        }
        // Files alone, so a row that names a symbol of its own library ends
        // here, where KiCad guards against the loop it would make.
        let files = |nickname: &str| self.candidates(nickname);
        let project_dir = self.project_dir.as_deref();
        Some(embedded_symbol(lib_id, row, project_dir, &files, databases))
    }

    fn candidates(&self, nickname: &str) -> Vec<PathBuf> {
        // Only the row KiCad uses ([`KiCadSymbolSource::row`]): a symbol the
        // winning row's library lacks is not looked up in a library another
        // row of that nickname names.
        let mut out = Vec::new();
        match self.row(nickname) {
            Some(row) if row["disabled"] == true => return out,
            Some(row) => out.extend(row["path"].as_str().map(PathBuf::from)),
            None => {}
        }

        if self.has_global_table() {
            return out;
        }
        out.extend(self.install_paths(nickname));
        out
    }
}

/// Parse a lib-table S-expression and return list of (nickname, uri, type) tuples.
///
/// Indentation-agnostic: KiCad's own writers emit tab-indented, CRLF-terminated
/// tables while this crate's writer uses two spaces, so a fixed literal such as
/// `"\n  (lib "` silently matches nothing in a real `fp-lib-table`.
///
/// Each entry is located textually and then *parsed*, so a field is read from
/// the tree rather than scraped out of the block: an escaped quote inside a
/// `descr` no longer truncates the value, and a field KiCad wrote across a line
/// break is still found. Locating entries textually keeps a malformed one from
/// discarding the rest of the table.
pub fn parse_lib_table(content: &str) -> Vec<serde_json::Value> {
    let mut libs = Vec::new();
    // Each entry: (lib (name "NICK") (type "...") (uri "...") (options "") (descr "..."))
    for start in find_block_starts(content, "lib") {
        let Some((block_start, block_end)) = find_balanced_block(content, start) else {
            continue;
        };
        let block = &content[block_start..block_end];
        let Ok(entry) = parse_sexp(block) else {
            tracing::warn!(target: "copperpour_core::tools::library::lib_tables", "lib-table entry at byte {block_start} does not parse — skipped");
            continue;
        };

        let field = |tag: &str| entry.find_str(tag).unwrap_or_default().to_string();

        libs.push(json!({
            "nickname": field("name"),
            "uri": field("uri"),
            "type": field("type"),
            "description": field("descr"),
            // `(disabled)`: Manage Libraries' "Active" column unticked.
            "disabled": entry.find("disabled").is_some(),
            // `(hidden)`: its "Show" column unticked.
            "hidden": entry.find("hidden").is_some()
        }));
    }
    libs
}

/// Resolve a lib-table URI to a concrete path, expanding a leading
/// `${KICAD*_DIR}` reference.
///
/// KiCad's shipped tables address bundled libraries as
/// `${KICAD10_FOOTPRINT_DIR}/Resistor_SMD.pretty`. An exported environment
/// variable wins; otherwise the variable's kind is inferred from its name and
/// the known install locations are searched.
/// User path variables from `kicad_common.json` (Preferences → Configure
/// Paths).
///
/// These are KiCad's own variables, not process environment variables — KiCad
/// stores them in its config and substitutes them itself when reading a
/// lib-table, so `std::env::var` never finds them. A table written against one
/// is perfectly normal and is the recommended way to keep a table portable
/// across machines.
fn kicad_user_path_vars() -> std::collections::HashMap<String, String> {
    let Some(Ok(text)) = crate::tools::kicad_config_dir()
        .map(|dir| std::fs::read_to_string(dir.join("kicad_common.json")))
    else {
        return std::collections::HashMap::new();
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return std::collections::HashMap::new();
    };
    json.get("environment")
        .and_then(|e| e.get("vars"))
        .and_then(|v| v.as_object())
        .map(|m| {
            m.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

pub fn expand_lib_uri(uri: &str, kiprjmod: Option<&Path>) -> Option<PathBuf> {
    let Some(rest) = uri.strip_prefix("${") else {
        return (!uri.is_empty()).then(|| PathBuf::from(uri));
    };
    let close = rest.find('}')?;
    let var = &rest[..close];
    let tail = rest[close + 1..].trim_start_matches(['/', '\\']);

    // ${KIPRJMOD} is the project directory — resolved from the table's own
    // location, not the environment: KiCad sets it per open project at
    // runtime, so an exported value (if any) may belong to a different
    // project than the table being read. Project-scoped registrations are
    // the default for register_footprint_library, so this is the common
    // case for user-registered libraries, not an edge.
    if var == "KIPRJMOD" {
        let p = kiprjmod?.join(tail);
        return p.exists().then_some(p);
    }

    // var_os, not var: `var` treats a non-Unicode value as absent, which would
    // send a perfectly good ${KICAD*_DIR} down the install-root guess path.
    if let Some(base) = std::env::var_os(var) {
        let p = PathBuf::from(base).join(tail);
        if p.exists() {
            return Some(p);
        }
    }

    // User path variables (Preferences → Configure Paths) are stored in
    // kicad_common.json and are NOT process environment variables, so the
    // var_os lookup above can never see them. They are the normal way to write
    // a portable lib-table — `${MY_PARTS}/house.kicad_sym` — and without this
    // every such entry resolved to None and the library was invisible.
    // Credit to @JYPochez (#172) for finding this.
    if let Some(base) = kicad_user_path_vars().get(var) {
        let p = PathBuf::from(base).join(tail);
        if p.exists() {
            return Some(p);
        }
    }

    // e.g. KICAD10_FOOTPRINT_DIR -> "footprints"
    let kind = if var.ends_with("_FOOTPRINT_DIR") {
        "footprints"
    } else if var.ends_with("_SYMBOL_DIR") {
        "symbols"
    } else if var.ends_with("_3DMODEL_DIR") {
        "3dmodels"
    } else if var.ends_with("_TEMPLATE_DIR") {
        "template"
    } else {
        return None;
    };

    crate::tools::find_kicad_library_dirs(kind)
        .into_iter()
        .map(|base| base.join(tail))
        .find(|p| p.exists())
}

/// Maximum depth when following nested `(type "Table")` lib-table references.
const MAX_LIB_TABLE_DEPTH: usize = 4;

/// Parse a lib-table and return concrete libraries, following nested tables.
///
/// KiCad 10 no longer copies its ~155 bundled libraries into the user's table.
/// The default global table instead holds a single indirection entry —
/// `(lib (name "KiCad") (type "Table") (uri ".../template/fp-lib-table"))` —
/// pointing at the shipped template table. Treating that entry as a library
/// makes every bundled library invisible, so it is followed here.
///
/// Each returned entry carries the original `uri` plus a resolved `path`
/// whenever [`expand_lib_uri`] yields one: a `${KICAD*_DIR}` URI resolves only
/// if the expansion exists on disk, while a plain URI is passed through as
/// written. The target may be a directory (`.pretty`) or a file
/// (`.kicad_sym`), so the presence of `path` is not a promise that the library
/// is readable — only that the URI was understood.
pub fn flatten_lib_table(
    content: &str,
    depth: usize,
    kiprjmod: Option<&Path>,
) -> Vec<serde_json::Value> {
    flatten_lib_rows(parse_lib_table(content), depth, kiprjmod)
}

fn flatten_lib_rows(
    rows: Vec<serde_json::Value>,
    depth: usize,
    kiprjmod: Option<&Path>,
) -> Vec<serde_json::Value> {
    let mut out = Vec::new();

    for mut entry in rows {
        let uri = entry["uri"].as_str().unwrap_or("").to_string();
        let is_nested = entry["type"].as_str() == Some("Table");

        // KiCad leaves out the libraries of a disabled nested table
        // (`LIBRARY_MANAGER::Rows`).
        if is_nested && entry["disabled"] == true {
            continue;
        }
        if is_nested {
            if depth >= MAX_LIB_TABLE_DEPTH {
                tracing::warn!(target: "copperpour_core::tools::library::lib_tables", "lib-table nesting deeper than {} levels at '{}' — not followed",
                    MAX_LIB_TABLE_DEPTH,
                    uri
                );
                continue;
            }
            let Some(path) = expand_lib_uri(&uri, kiprjmod) else {
                tracing::warn!(target: "copperpour_core::tools::library::lib_tables", "nested lib-table '{}' could not be read", uri);
                continue;
            };
            match std::fs::read_to_string(&path) {
                Ok(nested) => {
                    let mut rows = parse_lib_table(&nested);
                    apply_lib_overrides(&path, &mut rows);
                    // A hidden table hides its rows (`processTable`).
                    if entry["hidden"] == true {
                        for row in &mut rows {
                            row["hidden"] = json!(true);
                        }
                    }
                    out.extend(flatten_lib_rows(rows, depth + 1, kiprjmod));
                }
                Err(_) => {
                    tracing::warn!(target: "copperpour_core::tools::library::lib_tables", "nested lib-table '{}' could not be read", uri)
                }
            }
            continue;
        }

        if let Some(path) = expand_lib_uri(&uri, kiprjmod) {
            entry["path"] = json!(path.to_string_lossy());
        }
        out.push(entry);
    }

    out
}

/// The Enable state KiCad keeps outside a nested table it cannot write, such
/// as the stock table under the install: unticking a row there stores
/// `libraries.overrides.<table path>.<nickname>.disabled` in `kicad.json`
/// (`LIBRARY_MANAGER::SetLibOverride`, `common/settings/kicad_settings.cpp`), not
/// `(disabled)` in the table. KiCad applies an entry to a nested table's rows
/// when the table is read-only (`LIBRARY_MANAGER::loadNestedTables` ->
/// `ApplyLibOverrides`, `common/libraries/library_manager.cpp`), and an entry
/// sets the row's state either way (`row.SetDisabled( override.disabled )`), its
/// `(hidden)` one too.
/// A row an entry disables names `kicad.json` in `disabled_by`.
fn apply_lib_overrides(table: &Path, rows: &mut [serde_json::Value]) {
    if rows.is_empty() || !table_is_read_only(table) {
        return;
    }
    let Some(settings) = crate::tools::kicad_config_dir().map(|dir| dir.join("kicad.json")) else {
        return;
    };
    let Some(json) = std::fs::read_to_string(&settings)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    else {
        return;
    };
    let Some(overrides) = json
        .pointer("/libraries/overrides")
        .and_then(serde_json::Value::as_object)
        .and_then(|tables| {
            tables
                .iter()
                .find(|(path, _)| same_file(Path::new(path), table))
                .and_then(|(_, libs)| libs.as_object())
        })
    else {
        return;
    };
    for row in rows {
        let Some(entry) = row["nickname"]
            .as_str()
            .and_then(|nickname| overrides.get(nickname))
            .filter(|entry| entry.is_object())
        else {
            continue;
        };
        let disabled = entry["disabled"].as_bool().unwrap_or(false);
        row["disabled"] = json!(disabled);
        row["hidden"] = json!(entry["hidden"].as_bool().unwrap_or(false));
        if disabled {
            row["disabled_by"] = json!(settings.to_string_lossy());
        }
    }
}

/// `LIBRARY_TABLE::IsReadOnly` (`common/libraries/library_table.cpp`): the file
/// exists and cannot be written. KiCad asks through wxWidgets' `wxIsWritable`
/// (`src/common/filefn.cpp`; 3.3.3 in KiCad 10.0.8 on Windows): `access(W_OK)` on
/// Unix, and on Windows `CreateFile` with `GENERIC_WRITE` and `OPEN_EXISTING`, so
/// a file under Program Files that only its access rights protect is read-only
/// too. Opening it for writing, without truncating, makes the same call and
/// leaves the file as it is.
fn table_is_read_only(table: &Path) -> bool {
    table.is_file() && std::fs::OpenOptions::new().write(true).open(table).is_err()
}

/// Whether two paths name the same file: KiCad keys an override by the table's
/// absolute path, with symlinks resolved.
fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Read a lib-table file from disk and flatten it, reporting a table that is
/// present but unreadable.
///
/// An absent table is normal and yields an empty list: a project without its
/// own fp-lib-table simply has none, and every caller checks both the global
/// and project tables. Anything else — a permissions problem, a truncated
/// file — is not normal, and must not be folded into the same empty list. The
/// symptom that produces is a bare `{"count": 0}`, which is precisely what the
/// bug this module fixes looked like, so silence here would make a real
/// failure indistinguishable from a regression.
pub fn read_lib_table_checked(path: &Path) -> Result<Vec<serde_json::Value>, String> {
    match std::fs::read_to_string(path) {
        // ${KIPRJMOD} is the directory the project's lib-table lives in, so
        // the table's own parent IS the correct expansion base for a project
        // table. For the global table the parent is KiCad's config dir, where
        // a ${KIPRJMOD} entry would be authoring error to begin with — the
        // expansion then simply fails its exists() check.
        Ok(content) => Ok(flatten_lib_table(&content, 0, path.parent())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Cannot read lib-table {}: {}", path.display(), e)),
    }
}

fn read_lib_table_or_error(table: &Path) -> Result<Vec<serde_json::Value>, CallToolResult> {
    read_lib_table_checked(table)
        .map_err(|msg| CallToolResult::error_kind(ToolErrorKind::file_not_found(table), msg))
}

/// As [`read_lib_table_checked`], for callers with nowhere to put an error.
///
/// The failure is logged rather than dropped in silence. Handlers that can
/// surface it to the user should call `read_lib_table_checked` directly.
pub fn read_flat_lib_table(path: &Path) -> Vec<serde_json::Value> {
    match read_lib_table_checked(path) {
        Ok(libs) => libs,
        Err(msg) => {
            tracing::warn!(target: "copperpour_core::tools::library::lib_tables", "{msg}");
            Vec::new()
        }
    }
}

/// Whether a footprint reference is KiCad's `Library:Footprint` form rather
/// than a filesystem path.
///
/// "Contains a colon" is not enough, because Windows paths contain one too.
/// `C:\libs\R.kicad_mod` is caught by the separator test, but the
/// drive-*relative* form `C:R.kicad_mod` — meaning `R.kicad_mod` in the current
/// directory of drive C — carries no separator and is otherwise shaped exactly
/// like a lib id.
///
/// A one-letter prefix is therefore read as a drive letter rather than a
/// nickname. Nothing distinguishes the two, so this is a choice: a drive letter
/// is much the likelier reading, and guessing the other way means silently
/// hunting for a library named "C". The cost is that a single-letter nickname
/// cannot be written in this form — it is still reachable by path — and the
/// rule is applied on every platform so the behaviour does not change under
/// the caller's feet.
pub fn is_lib_id(reference: &str) -> bool {
    let Some((nick, _)) = reference.split_once(':') else {
        return false;
    };
    if reference.contains('/') || reference.contains('\\') {
        return false;
    }
    !(nick.len() == 1 && nick.as_bytes()[0].is_ascii_alphabetic())
}

/// The nickname the fp-lib-table gives to the library living in `dir`, if any.
///
/// This is the inverse of `resolve_footprint_path` and exists because a
/// nickname is *not* derivable from the directory name: KiCad lets a table map
/// any nickname to any path, so `MyParts` may well point at `vendor.pretty`,
/// and two nicknames may share one directory. Only the table can answer it.
///
/// Paths are compared canonicalised so a symlinked or non-normalised entry
/// still matches, falling back to a literal comparison when canonicalisation
/// fails (a directory that no longer exists, say).
pub fn footprint_lib_nickname_for_dir(dir: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(dir).ok();
    let same = |candidate: &Path| -> bool {
        match (&canonical, std::fs::canonicalize(candidate).ok()) {
            (Some(a), Some(b)) => a == &b,
            _ => candidate == dir,
        }
    };

    read_global_lib_table(global_fp_lib_table())
        .into_iter()
        .find(|lib| lib["path"].as_str().is_some_and(|p| same(Path::new(p))))
        .and_then(|lib| lib["nickname"].as_str().map(str::to_string))
}

/// Resolve a footprint reference to an on-disk `.kicad_mod` path.
///
/// Accepts either a direct filesystem path or KiCad's `Library:Footprint`
/// form. Returns a human-readable message on failure so callers can surface it
/// verbatim.
///
/// A lib id is looked up in `project_dir`'s fp-lib-table first, then the
/// global one, and finally the conventional `<nickname>.pretty` layout under
/// the bundled library directories. Project-first follows KiCad, where a
/// project entry shadows a global one of the same nickname, and it is the only
/// order that makes `register_footprint_library` useful — it writes to the
/// project table by default, so a global-only lookup cannot see anything it
/// registers. The `.pretty` fallback covers a stock install whose global
/// table is missing or unreadable.
///
/// Unlike symbol placement ([`KiCadSymbolSource`], #918), this takes the first
/// row of a nickname within a table, where KiCad takes the last, and does not
/// read a row's `disabled`.
pub fn resolve_footprint_path(
    reference: &str,
    project_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    if !is_lib_id(reference) {
        // Check here rather than leaving it to the caller's read: an unchecked
        // path reaches the reader as a bare io::Error, which surfaces as
        // "The system cannot find the file specified. (os error 2)" with no
        // mention of what was being looked for.
        let path = PathBuf::from(reference);
        if !path.is_file() {
            return Err(format!(
                "Footprint file not found: {}. Pass either a path to a .kicad_mod \
                 file or a Library:Footprint id (e.g. 'Resistor_SMD:R_0402').",
                path.display()
            ));
        }
        return Ok(path);
    }

    let (nick, fp_name) = reference.split_once(':').expect("checked above");
    let filename = format!("{fp_name}.kicad_mod");

    // Project table first: its entries shadow same-nickname global ones.
    let mut libs = Vec::new();
    if let Some(project) = project_dir.map(|d| d.join("fp-lib-table")) {
        libs.extend(read_flat_lib_table(&project));
    }
    libs.extend(read_global_lib_table(global_fp_lib_table()));

    if let Some(lib) = libs.iter().find(|l| l["nickname"].as_str() == Some(nick)) {
        let Some(dir) = lib["path"].as_str() else {
            return Err(format!(
                "Library '{}' has an unresolvable URI '{}'",
                nick,
                lib["uri"].as_str().unwrap_or("")
            ));
        };
        let path = PathBuf::from(dir).join(&filename);
        if !path.is_file() {
            return Err(format!(
                "Footprint '{}' not found in library '{}' (looked for {})",
                fp_name,
                nick,
                path.display()
            ));
        }
        return Ok(path);
    }

    // Not in any table — fall back to the conventional `<nickname>.pretty`
    // layout under the discovered KiCad library directories.
    let attempted: Vec<PathBuf> = crate::tools::find_kicad_library_dirs("footprints")
        .into_iter()
        .map(|base| base.join(format!("{nick}.pretty")).join(&filename))
        .collect();
    if let Some(path) = attempted.iter().find(|p| p.is_file()) {
        return Ok(path.clone());
    }

    let known: Vec<&str> = libs
        .iter()
        .filter_map(|l| l["nickname"].as_str())
        .take(12)
        .collect();
    let attempted_list = if attempted.is_empty() {
        "no KiCad library directories were found — set KICAD10_FOOTPRINT_DIR for a \
         non-standard install"
            .to_string()
    } else {
        format!(
            "also looked for {}",
            attempted
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Err(format!(
        "Library '{}' not found in the project or global fp-lib-table ({} libraries known{}); {}",
        nick,
        libs.len(),
        if known.is_empty() {
            String::new()
        } else {
            format!(", e.g. {}", known.join(", "))
        },
        attempted_list
    ))
}

pub async fn handle_register_footprint_library<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let lib_path = get_path(args, "library_path")?;
    let nickname = match require_str(args, "nickname") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let scope = args["scope"].as_str().unwrap_or("project");
    let replace_existing = match args.get("replace_existing") {
        None | Some(serde_json::Value::Null) => false,
        Some(value) => match value.as_bool() {
            Some(value) => value,
            None => {
                return Ok(invalid_arg(
                    "replace_existing",
                    "must be a boolean when supplied",
                ));
            }
        },
    };

    let (table_path, uri) = match lib_table_target(
        scope,
        args["project"].as_str(),
        &lib_path,
        global_fp_lib_table(),
        "fp-lib-table",
        "register_footprint_library",
    ) {
        Ok(target) => target,
        Err(e) => return Ok(e),
    };

    let registration = match register_in_lib_table_with_policy(
        &table_path,
        nickname,
        &uri,
        "KiCad",
        replace_existing,
    )
    .await?
    {
        Ok(registration) => registration,
        Err(error) => return Ok(error.refusal()),
    };

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "success": true,
            "nickname": nickname,
            "scope": scope,
            "table": table_path.to_str().unwrap_or(""),
            "uri": uri,
            "state": registration.state.as_str(),
            "repaired_table_root": registration.repaired_root
        }))
        .unwrap(),
    ))
}

pub async fn handle_list_footprint_libraries<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let scope = args["scope"].as_str().unwrap_or("all");
    let mut all_libs = Vec::new();

    // A table that exists but cannot be read is reported rather than counted
    // as zero libraries — "0" is the symptom of the bug this PR fixes, so the
    // two must not look alike.
    if scope == "global" || scope == "all" {
        let table = match crate::tools::require_user_path(
            global_fp_lib_table(),
            GLOBAL_TABLE,
            "list_footprint_libraries",
        ) {
            Ok(table) => table,
            Err(refusal) => return Ok(refusal),
        };
        let mut libs = match read_lib_table_or_error(&table) {
            Ok(libs) => libs,
            Err(err) => return Ok(err),
        };
        for lib in &mut libs {
            lib["scope"] = json!("global");
        }
        all_libs.extend(libs);
    }

    if (scope == "project" || scope == "all") && args["project"].is_string() {
        let proj = PathBuf::from(args["project"].as_str().unwrap());
        let table = proj.parent().unwrap_or(Path::new(".")).join("fp-lib-table");
        let mut libs = match read_lib_table_or_error(&table) {
            Ok(libs) => libs,
            Err(err) => return Ok(err),
        };
        for lib in &mut libs {
            lib["scope"] = json!("project");
        }
        all_libs.extend(libs);
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "count": all_libs.len(),
            "libraries": all_libs
        }))
        .unwrap(),
    ))
}

/// A lib-table path written the way KiCad writes one: forward slashes on every
/// platform, and without the Windows verbatim prefix.
///
/// `canonicalize` on Windows returns `\\?\C:\…`. That prefix is an OS-level
/// escape for the 260-character limit, not part of the path — KiCad neither
/// writes nor expects it, and a table carrying one is not portable. Backslashes
/// are normalised for the same reason: a URI written on Windows has to still
/// resolve when the project is opened on Linux or macOS.
/// Credit to @anyn99 (#163), whose PR carried this and the lexical fallback
/// below.
pub fn portable_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.replace('\\', "/")
}

/// A lib-table URI for `lib_path`: `${KIPRJMOD}/…` when it lives inside the
/// project, so the project survives being moved or cloned. Anything outside
/// keeps its absolute path.
pub fn project_relative_uri(lib_path: &Path, table_dir: &Path) -> String {
    // An empty table dir must never reach `strip_prefix`: it succeeds and
    // returns the whole path, which would emit a `${KIPRJMOD}//abs/path` that
    // resolves nowhere on read.
    if table_dir.as_os_str().is_empty() {
        return portable_uri(lib_path);
    }

    let relative = |rel: &Path| format!("${{KIPRJMOD}}/{}", portable_uri(rel));

    // Canonicalising both sides is the accurate comparison — it resolves
    // symlinks, `..` and case differences — but it only works for paths that
    // already exist. Registering a library before creating it is normal, so a
    // failure here falls through to a lexical compare rather than giving up on
    // portability.
    if let (Ok(lib), Ok(dir)) = (
        std::fs::canonicalize(lib_path),
        std::fs::canonicalize(table_dir),
    ) {
        if let Ok(rel) = lib.strip_prefix(&dir) {
            return relative(rel);
        }
        // Canonicalised and genuinely outside the project.
        return portable_uri(&lib);
    }

    match lib_path.strip_prefix(table_dir) {
        Ok(rel) => relative(rel),
        Err(_) => portable_uri(lib_path),
    }
}

fn repository_relative_uri(
    lib_path: &Path,
    table_dir: &Path,
    project_path: &Path,
) -> Option<String> {
    if !project_path.is_file()
        || project_path
            .extension()
            .and_then(|extension| extension.to_str())
            != Some("kicad_pro")
    {
        return None;
    }
    let repository = table_dir
        .ancestors()
        .find(|ancestor| ancestor.join(".git").exists())?;
    let repository = std::fs::canonicalize(repository).ok()?;
    let table_dir = std::fs::canonicalize(table_dir).ok()?;
    let library = std::fs::canonicalize(lib_path).ok()?;
    if !table_dir.starts_with(&repository) || !library.starts_with(&repository) {
        return None;
    }
    let relative = lexical_relative_path(&table_dir, &library)?;
    Some(format!("${{KIPRJMOD}}/{}", portable_uri(&relative)))
}

fn lexical_relative_path(from: &Path, to: &Path) -> Option<PathBuf> {
    use std::path::Component;

    let from_components: Vec<_> = from.components().collect();
    let to_components: Vec<_> = to.components().collect();
    if from_components.first() != to_components.first() {
        return None;
    }
    let common = from_components
        .iter()
        .zip(&to_components)
        .take_while(|(left, right)| left == right)
        .count();
    if common == 0 {
        return None;
    }

    let mut relative = PathBuf::new();
    for component in &from_components[common..] {
        if matches!(component, Component::Normal(_)) {
            relative.push("..");
        }
    }
    for component in &to_components[common..] {
        relative.push(component.as_os_str());
    }
    Some(relative)
}

/// Which lib-table a `register_*` call writes to, and the URI it records.
///
/// Shared by the symbol and footprint registrars so the two cannot drift: both
/// need the same `${KIPRJMOD}` portability and the same empty-parent guard.
/// Resolve the caller's `project` argument to the directory whose library table
/// KiCad actually reads.
///
/// The schema documents a `.kicad_pro` path, but every other tool on this
/// surface takes a project directory and callers pass one. Taking `parent()`
/// unconditionally then lands one level *above* the project — a directory that
/// holds no `.kicad_pro` and that KiCad never consults. The write succeeds
/// there and reports `inserted`, so two projects sharing a parent end up
/// sharing one stray table that neither of them reads.
///
/// A path that is neither an existing directory nor recognisable as a file is
/// refused rather than guessed at, because guessing is what produced the stray
/// table.
fn project_table_dir(project: &str) -> Result<PathBuf, CallToolResult> {
    let path = PathBuf::from(project);
    if path.is_dir() {
        return Ok(path);
    }
    let looks_like_a_file =
        path.is_file() || path.extension().is_some_and(|ext| ext == "kicad_pro");
    if looks_like_a_file {
        // `Path::new("board.kicad_pro").parent()` is Some("") — an empty path,
        // not None — so the `.` default needs an explicit emptiness check.
        return Ok(path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_path_buf());
    }
    let message = format!(
        "'project' must be a .kicad_pro file or an existing project directory, got '{project}'"
    );
    Err(CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: "project".to_string(),
            reason: message.clone(),
        },
        message,
    ))
}

pub fn lib_table_target(
    scope: &str,
    project: Option<&str>,
    lib_path: &Path,
    global_table: Option<PathBuf>,
    table_filename: &str,
    operation: &str,
) -> Result<(PathBuf, String), CallToolResult> {
    let (table_path, table_dir) =
        lib_table_target_path(scope, project, global_table, table_filename, operation)?;
    // Global scope keeps its portable URI even when the caller passed
    // `project` (which only feeds the unregister preflight): KiCad does not
    // expand `${KIPRJMOD}` in a global table.
    let uri = match (table_dir, project) {
        (Some(dir), Some(proj)) if scope != "global" => {
            let uri = project_relative_uri(lib_path, &dir);
            if uri.starts_with("${KIPRJMOD}") {
                uri
            } else {
                repository_relative_uri(lib_path, &dir, Path::new(proj)).unwrap_or(uri)
            }
        }
        _ => portable_uri(lib_path),
    };
    Ok((table_path, uri))
}

/// Which lib-table a `register_*` / `unregister_*` call targets, and the
/// project directory the reference preflight checks. The registration
/// handlers ignore the directory and use the table path to write a portable
/// URI; the unregister handlers scan the directory for references to the
/// nickname.
///
/// Project scope requires `project` and checks that project. Global scope
/// takes an optional `project` — resolved here too, so an unregister call
/// that passes one gets the same reference preflight.
pub fn lib_table_target_path(
    scope: &str,
    project: Option<&str>,
    global_table: Option<PathBuf>,
    table_filename: &str,
    operation: &str,
) -> Result<(PathBuf, Option<PathBuf>), CallToolResult> {
    if scope == "global" {
        let table = crate::tools::require_user_path(global_table, GLOBAL_TABLE, operation)?;
        let check_dir = match project {
            Some(project) => Some(project_table_dir(project)?),
            None => None,
        };
        return Ok((table, check_dir));
    }
    let Some(proj) = project else {
        let message = "For project scope, provide 'project' path to .kicad_pro file";
        return Err(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "project".to_string(),
                reason: message.to_string(),
            },
            message,
        ));
    };
    let table_dir = project_table_dir(proj)?;
    Ok((table_dir.join(table_filename), Some(table_dir)))
}

pub async fn handle_register_symbol_library<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let lib_path = get_path(args, "library_path")?;
    let nickname = match require_str(args, "nickname") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let scope = args["scope"].as_str().unwrap_or("project");
    let replace_existing = match args.get("replace_existing") {
        None | Some(serde_json::Value::Null) => false,
        Some(value) => match value.as_bool() {
            Some(value) => value,
            None => {
                return Ok(invalid_arg(
                    "replace_existing",
                    "must be a boolean when supplied",
                ));
            }
        },
    };

    let (table_path, uri) = match lib_table_target(
        scope,
        args["project"].as_str(),
        &lib_path,
        global_sym_lib_table(),
        "sym-lib-table",
        "register_symbol_library",
    ) {
        Ok(target) => target,
        Err(e) => return Ok(e),
    };

    // Same contract as register_footprint_library: report which of
    // inserted/unchanged/updated happened, rather than a bare "success" that
    // cannot be told apart from a silent no-op on an existing nickname (#211).
    let registration = match register_in_lib_table_with_policy(
        &table_path,
        nickname,
        &uri,
        "KiCad",
        replace_existing,
    )
    .await?
    {
        Ok(registration) => registration,
        Err(error) => return Ok(error.refusal()),
    };

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "success": true,
            "nickname": nickname,
            "scope": scope,
            "table": table_path.to_str().unwrap_or(""),
            "uri": uri,
            "state": registration.state.as_str(),
            "repaired_table_root": registration.repaired_root
        }))
        .unwrap(),
    ))
}

pub async fn handle_list_symbol_libraries<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let scope = args["scope"].as_str().unwrap_or("all");
    let mut all_libs = Vec::new();

    // Same as the footprint listing: an unreadable table is an error, not a
    // zero count.
    if scope == "global" || scope == "all" {
        let table = match crate::tools::require_user_path(
            global_sym_lib_table(),
            GLOBAL_TABLE,
            "list_symbol_libraries",
        ) {
            Ok(table) => table,
            Err(refusal) => return Ok(refusal),
        };
        let mut libs = match read_lib_table_or_error(&table) {
            Ok(libs) => libs,
            Err(err) => return Ok(err),
        };
        for lib in &mut libs {
            lib["scope"] = json!("global");
        }
        all_libs.extend(libs);
    }

    if (scope == "project" || scope == "all") && args["project"].is_string() {
        let proj = PathBuf::from(args["project"].as_str().unwrap());
        let table = proj
            .parent()
            .unwrap_or(Path::new("."))
            .join("sym-lib-table");
        let mut libs = match read_lib_table_or_error(&table) {
            Ok(libs) => libs,
            Err(err) => return Ok(err),
        };
        for lib in &mut libs {
            lib["scope"] = json!("project");
        }
        all_libs.extend(libs);
    }

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "count": all_libs.len(),
            "libraries": all_libs
        }))
        .unwrap(),
    ))
}

/// Root S-expression element for a lib-table file, decided by its filename:
/// `sym-lib-table` uses `sym_lib_table`, `design-block-lib-table` uses
/// `design_block_lib_table`, everything else (`fp-lib-table`) uses
/// `fp_lib_table`. Credit: first diagnosed in PR #54 (presire) — the
/// hardcoded `fp_lib_table` scaffold produced symbol tables KiCad rejects.
pub fn table_root_element(table_path: &Path) -> &'static str {
    match table_path.file_name().and_then(|n| n.to_str()) {
        Some(DESIGN_BLOCK_TABLE) => "design_block_lib_table",
        Some(name) if name.contains("sym") => "sym_lib_table",
        _ => "fp_lib_table",
    }
}

/// Correct a lib-table whose root element is the wrong kind, returning the
/// content and whether anything changed.
///
/// A `sym-lib-table` whose root says `(fp_lib_table` — or the reverse — is
/// rejected outright: *"Library table … has type FOOTPRINT but expected SYMBOL;
/// skipping"*. #54 stopped this tool from **creating** such a file, but a table
/// an older build already wrote stays broken forever, because every later
/// registration appends into whatever root it finds. Repairing on write is what
/// makes the earlier fix reach existing projects.
///
/// Only a root element is rewritten: the wrong token has to be the first thing
/// in the file, so the same words appearing inside a `(descr …)` are left alone.
pub fn repair_table_root(content: String, expected_root: &str) -> (String, bool) {
    let wrong_root = if expected_root == "sym_lib_table" {
        "fp_lib_table"
    } else {
        "sym_lib_table"
    };
    let opening = format!("({wrong_root}");
    match content.find(&opening) {
        Some(pos) if content[..pos].trim().is_empty() => {
            let repaired = format!(
                "{}({expected_root}{}",
                &content[..pos],
                &content[pos + opening.len()..]
            );
            (repaired, true)
        }
        _ => (content, false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibTableRegistrationState {
    Inserted,
    Unchanged,
    Updated,
}

impl LibTableRegistrationState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Inserted => "inserted",
            Self::Unchanged => "unchanged",
            Self::Updated => "updated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LibTableRegistration {
    state: LibTableRegistrationState,
    repaired_root: bool,
}

/// Why a lib-table edit refused before any write. The table-content
/// refusals are the caller's wrong argument (`invalid_argument` naming
/// `field`); a table that cannot even be read as UTF-8 keeps the typed
/// `malformed_file` refusal the shared optional read produced (#1452),
/// path included, instead of flattening into that argument error.
#[derive(Debug, Clone)]
pub enum LibTableEditError {
    InvalidArgument { field: String, reason: String },
    Refusal(CallToolResult),
}

impl LibTableEditError {
    fn invalid(field: &str, reason: String) -> Self {
        Self::InvalidArgument {
            field: field.to_string(),
            reason,
        }
    }

    /// The refusal the caller returns, unchanged for the read failure and
    /// as an `invalid_argument` for the content refusals.
    fn refusal(&self) -> CallToolResult {
        match self {
            Self::InvalidArgument { field, reason } => invalid_arg(field, reason.clone()),
            Self::Refusal(refusal) => refusal.clone(),
        }
    }

    /// The reason text, for the anyhow-shaped test helper.
    #[cfg(test)]
    fn reason(&self) -> String {
        match self {
            Self::InvalidArgument { reason, .. } => reason.clone(),
            Self::Refusal(refusal) => match refusal.content.first() {
                Some(crate::mcp::protocol::ToolContent::Text { text }) => text.clone(),
                _ => "library table could not be read".to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PreparedLibTableRegistration {
    content: String,
    registration: LibTableRegistration,
}

/// Register without the replace policy, reporting only whether the table's
/// root element needed repairing.
///
/// Both handlers call `register_in_lib_table_with_policy` directly now that
/// each reports its own registration state (#211), so this is only the
/// narrower shape the root-repair tests are written against.
#[cfg(test)]
pub(super) async fn register_in_lib_table(
    table_path: &Path,
    nickname: &str,
    uri: &str,
    lib_type: &str,
) -> anyhow::Result<bool> {
    let registration =
        register_in_lib_table_with_policy(table_path, nickname, uri, lib_type, false)
            .await?
            .map_err(|error| anyhow::anyhow!(error.reason()))?;
    Ok(registration.repaired_root)
}

/// The file name of KiCad's design-block library tables.
const DESIGN_BLOCK_TABLE: &str = "design-block-lib-table";

/// The folder of the design-block library `nickname`, from the table beside
/// the board in `project_dir` or KiCad's global one. `None` when neither names
/// it; the refusal says which table or row cannot be used, for the argument
/// `field`.
pub fn design_block_library(
    project_dir: &Path,
    nickname: &str,
    field: &str,
) -> Result<Option<PathBuf>, CallToolResult> {
    let rows = searched_libraries(
        crate::tools::kicad_config_dir().map(|dir| dir.join(DESIGN_BLOCK_TABLE)),
        Some(project_dir.join(DESIGN_BLOCK_TABLE)),
    )?;
    let Some(row) = rows.iter().find(|row| row["nickname"] == nickname) else {
        return Ok(None);
    };
    match row["path"].as_str() {
        Some(path) => Ok(Some(PathBuf::from(path))),
        None => Err(invalid_arg(
            field,
            format!(
                "the folder of '{nickname}', {}, cannot be found",
                row["uri"]
            ),
        )),
    }
}

/// The folder [`create_design_block_library`] gives the library `nickname`.
pub fn new_design_block_library(project_dir: &Path, nickname: &str) -> PathBuf {
    project_dir.join(format!("{nickname}.kicad_blocks"))
}

/// Name the library `nickname` in the design-block table in `project_dir`,
/// then create its folder. A refusal comes before either.
pub async fn create_design_block_library(
    project_dir: &Path,
    nickname: &str,
) -> anyhow::Result<Result<(), CallToolResult>> {
    let registered = register_in_lib_table_with_policy(
        &project_dir.join(DESIGN_BLOCK_TABLE),
        nickname,
        &format!("${{KIPRJMOD}}/{nickname}.kicad_blocks"),
        "KiCad",
        false,
    )
    .await?;
    match registered {
        Err(error) => return Ok(Err(error.refusal())),
        // The table has the name, and the lookup that found none skips only
        // rows that are switched off.
        Ok(row) if row.state == LibTableRegistrationState::Unchanged => {
            return Ok(Err(invalid_arg(
                "library",
                format!(
                    "'{nickname}' is switched off in the project's {DESIGN_BLOCK_TABLE}; enable \
                     it in KiCad or choose another name"
                ),
            )));
        }
        Ok(_) => {}
    }
    std::fs::create_dir_all(new_design_block_library(project_dir, nickname))?;
    Ok(Ok(()))
}

async fn register_in_lib_table_with_policy(
    table_path: &Path,
    nickname: &str,
    uri: &str,
    lib_type: &str,
    replace_existing: bool,
) -> anyhow::Result<Result<LibTableRegistration, LibTableEditError>> {
    let root = table_root_element(table_path);
    // An absent table is created below; a present one holding non-UTF-8
    // bytes refuses as `malformed_file` (#1452) instead of escaping as a
    // generic handler failure.
    let read =
        match crate::tools::read_optional_file_or_refusal(table_path, "Cannot read library table")?
        {
            Ok(read) => read,
            Err(refusal) => return Ok(Err(LibTableEditError::Refusal(refusal))),
        };
    let existing = read.is_some();
    let source = read.unwrap_or_else(|| format!("({root}\n  (version 7)\n)\n"));
    let prepared = match prepare_lib_table_registration(
        &source,
        root,
        nickname,
        uri,
        lib_type,
        replace_existing,
    ) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(Err(error)),
    };
    if prepared.registration.repaired_root {
        tracing::warn!(target: "copperpour_core::tools::library::lib_tables", "Repaired the root element of {} — it declared the wrong table kind, so KiCad was skipping the whole table",
            table_path.display()
        );
    }

    if prepared.content != source {
        if let Some(parent) = table_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if existing {
            persist_lib_table_registration(table_path, &source, &prepared.content)?;
        } else {
            write_new_atomic(table_path, &prepared.content)?;
        }
    }
    Ok(Ok(prepared.registration))
}

/// A lib table parsed after its root repair, with the byte spans of the
/// `(lib …)` entries named `nickname`.
struct LocatedLibTableEntries {
    content: String,
    repaired_root: bool,
    matches: Vec<(usize, usize)>,
}

/// Parse the table after repairing its root, then locate the `(lib …)`
/// entries named `nickname`.
///
/// Shared by registration and removal so the refusals both make — a
/// malformed table, a wrong root, a malformed direct child, a duplicate
/// nickname — cannot drift between the two operations.
fn locate_lib_table_entries(
    source: &str,
    expected_root: &str,
    nickname: &str,
) -> Result<LocatedLibTableEntries, LibTableEditError> {
    let (content, repaired_root) = repair_table_root(source.to_string(), expected_root);
    let parsed = parse_sexp(&content).map_err(|error| {
        LibTableEditError::invalid(
            "table",
            format!("invalid library table S-expression: {error}"),
        )
    })?;
    if parsed.head() != Some(expected_root) {
        return Err(LibTableEditError::invalid(
            "table",
            format!("root must be {expected_root}"),
        ));
    }

    let mut matches = Vec::new();
    for (start, end) in find_direct_child_blocks(&content, expected_root) {
        let block = &content[start..end];
        let node = parse_sexp(block).map_err(|_| {
            LibTableEditError::invalid("table", "contains a malformed direct child".to_string())
        })?;
        if node.head() == Some("lib") && node.find_str("name") == Some(nickname) {
            matches.push((start, end));
        }
    }
    if matches.len() > 1 {
        return Err(LibTableEditError::invalid(
            "nickname",
            format!("library table contains duplicate nickname '{nickname}'"),
        ));
    }
    Ok(LocatedLibTableEntries {
        content,
        repaired_root,
        matches,
    })
}

fn prepare_lib_table_registration(
    source: &str,
    expected_root: &str,
    nickname: &str,
    uri: &str,
    lib_type: &str,
    replace_existing: bool,
) -> Result<PreparedLibTableRegistration, LibTableEditError> {
    let located = locate_lib_table_entries(source, expected_root, nickname)?;
    let LocatedLibTableEntries {
        content,
        repaired_root,
        matches,
    } = located;

    let (content, state) = if let Some((start, end)) = matches.first().copied() {
        if !replace_existing {
            (content, LibTableRegistrationState::Unchanged)
        } else {
            let block = &content[start..end];
            let current_uri = parse_sexp(block)
                .ok()
                .and_then(|node| node.find_str("uri").map(str::to_string))
                .ok_or_else(|| {
                    LibTableEditError::invalid(
                        "table",
                        format!("entry '{nickname}' has no valid uri"),
                    )
                })?;
            if current_uri == uri {
                (content, LibTableRegistrationState::Unchanged)
            } else {
                let uri_range = find_direct_child_blocks(block, "lib")
                    .into_iter()
                    .find(|(child_start, child_end)| {
                        parse_sexp(&block[*child_start..*child_end])
                            .is_ok_and(|node| node.head() == Some("uri"))
                    })
                    .ok_or_else(|| {
                        LibTableEditError::invalid(
                            "table",
                            format!("entry '{nickname}' has no uri block"),
                        )
                    })?;
                let replacement = format!("(uri {})", quote_lib_table_string(uri));
                let updated = apply_edits(
                    content,
                    vec![SexpEdit::replace(
                        start + uri_range.0,
                        start + uri_range.1,
                        replacement,
                    )],
                );
                (updated, LibTableRegistrationState::Updated)
            }
        }
    } else {
        let root_end = find_balanced_block(&content, 0)
            .map(|range| range.1 - 1)
            .ok_or_else(|| {
                LibTableEditError::invalid("table", "unbalanced library table root".to_string())
            })?;
        let entry = format!(
            "\n  (lib (name {}) (type {}) (uri {}) (options \"\") (descr \"\"))",
            quote_lib_table_string(nickname),
            quote_lib_table_string(lib_type),
            quote_lib_table_string(uri)
        );
        // In the table's line ending (#1513).
        let entry = as_written_into(&entry, &content);
        (
            apply_edits(content, vec![SexpEdit::insert(root_end, entry)]),
            LibTableRegistrationState::Inserted,
        )
    };

    parse_sexp(&content).map_err(|error| {
        LibTableEditError::invalid(
            "table",
            format!("updated library table does not parse: {error}"),
        )
    })?;
    Ok(PreparedLibTableRegistration {
        content,
        registration: LibTableRegistration {
            state,
            repaired_root,
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LibTableRemovalState {
    Removed,
    Unchanged,
}

impl LibTableRemovalState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::Unchanged => "unchanged",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LibTableRemoval {
    pub(super) state: LibTableRemovalState,
    pub(super) repaired_root: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PreparedLibTableRemoval {
    pub(super) content: String,
    pub(super) removal: LibTableRemoval,
}

/// Prepare removing the one `(lib …)` entry named `nickname`.
///
/// The mirror of [`prepare_lib_table_registration`]: same root repair, same
/// parse and duplicate-nickname refusals, and an absent nickname reports
/// [`LibTableRemovalState::Unchanged`] instead of editing anything. The entry's
/// leading indentation and trailing newline are removed with it, so the
/// surrounding entries keep KiCad's one-entry-per-line layout.
fn prepare_lib_table_removal(
    source: &str,
    expected_root: &str,
    nickname: &str,
) -> Result<PreparedLibTableRemoval, LibTableEditError> {
    let located = locate_lib_table_entries(source, expected_root, nickname)?;
    let LocatedLibTableEntries {
        content,
        repaired_root,
        matches,
    } = located;

    let Some((start, end)) = matches.first().copied() else {
        return Ok(PreparedLibTableRemoval {
            content,
            removal: LibTableRemoval {
                state: LibTableRemovalState::Unchanged,
                repaired_root,
            },
        });
    };

    // Delete the whole line the entry sits on, not just the entry: the block
    // range excludes the indentation before it and the newline after it.
    // Only a pure whitespace run counts as that indentation — the run must
    // reach back to a line start, or the entry shares its line with other
    // text and the block alone is deleted.
    let indent_len = content[..start]
        .chars()
        .rev()
        .take_while(|c| matches!(c, ' ' | '\t'))
        .map(char::len_utf8)
        .sum::<usize>();
    let at_line_start = start - indent_len == 0 || content[..start - indent_len].ends_with('\n');
    let line_start = if at_line_start {
        start - indent_len
    } else {
        start
    };
    let mut span_end = end;
    if content[end..].starts_with("\r\n") {
        span_end += 2;
    } else if content[end..].starts_with('\n') {
        span_end += 1;
    }
    let updated = apply_edits(content, vec![SexpEdit::delete(line_start, span_end)]);

    parse_sexp(&updated).map_err(|error| {
        LibTableEditError::invalid(
            "table",
            format!("updated library table does not parse: {error}"),
        )
    })?;
    Ok(PreparedLibTableRemoval {
        content: updated,
        removal: LibTableRemoval {
            state: LibTableRemovalState::Removed,
            repaired_root,
        },
    })
}

/// A removal's read-and-prepare, separated from the write so the reference
/// preflight can run between them: nothing is written until the caller has
/// confirmed the nickname is unreferenced.
pub(super) struct LibTableRemovalPlan {
    pub(super) source: String,
    pub(super) prepared: PreparedLibTableRemoval,
}

/// Read `table_path` and prepare `nickname`'s removal, without writing.
///
/// An absent table is an absent nickname — `None`, and nothing is ever
/// created. Table errors refuse before any write; the write itself is the
/// revision-checked [`persist_lib_table_registration`], so a table changed
/// between read and write surfaces as `SexpError::Conflict`.
pub(super) async fn plan_lib_table_removal(
    table_path: &Path,
    nickname: &str,
) -> anyhow::Result<Result<Option<LibTableRemovalPlan>, LibTableEditError>> {
    // Optional read: an absent table is an absent nickname (`Ok(None)`),
    // and non-UTF-8 bytes refuse as `malformed_file` (#1452) before any write.
    let source =
        match crate::tools::read_optional_file_or_refusal(table_path, "Cannot read library table")?
        {
            Ok(Some(source)) => source,
            Ok(None) => return Ok(Ok(None)),
            Err(refusal) => return Ok(Err(LibTableEditError::Refusal(refusal))),
        };
    let prepared =
        match prepare_lib_table_removal(&source, table_root_element(table_path), nickname) {
            Ok(prepared) => prepared,
            Err(error) => return Ok(Err(error)),
        };
    Ok(Ok(Some(LibTableRemovalPlan { source, prepared })))
}

/// Persist `plan` when it changes anything, logging a root repair the way
/// registration does.
pub(super) fn persist_lib_table_removal(
    plan: LibTableRemovalPlan,
    table_path: &Path,
) -> Result<LibTableRemoval, copperpour_sexp::SexpError> {
    if plan.prepared.content == plan.source {
        return Ok(plan.prepared.removal);
    }
    if plan.prepared.removal.repaired_root {
        tracing::warn!(target: "copperpour_core::tools::library::lib_tables", "Repaired the root element of {} — it declared the wrong table kind, so KiCad was skipping the whole table",
            table_path.display()
        );
    }
    persist_lib_table_registration(table_path, &plan.source, &plan.prepared.content)?;
    Ok(plan.prepared.removal)
}

/// Why `nickname` cannot be removed yet: one reason per project file that
/// still references it, plus one per file or directory that could not be
/// checked.
fn nickname_reference_reasons(dir: &Path, nickname: &str, reasons: &mut Vec<String>) {
    // An explicit stack, not recursion: a hierarchical schematic can nest
    // deeper than any fixed cap, and a capped walk would silently skip
    // exactly the sheets that might still reference the nickname.
    let mut directories = vec![dir.to_path_buf()];
    let mut documents = Vec::new();
    let mut visited = std::collections::HashSet::new();
    while let Some(dir) = directories.pop() {
        // Canonicalise for the visited key so a symlink cycle cannot loop
        // forever and a symlinked directory is not scanned twice.
        let visited_key = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !visited.insert(visited_key) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            reasons.push(format!(
                "could not read directory {} to check whether '{nickname}' is still referenced",
                dir.display()
            ));
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if path.is_dir() {
                directories.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext == "kicad_sch" || ext == "kicad_pcb")
            {
                documents.push(path);
            }
        }
    }
    documents.sort();
    for path in documents {
        let content = match std::fs::read_to_string(&path) {
            Ok(content) => content,
            Err(error) => {
                reasons.push(format!(
                    "could not read {} to check whether '{nickname}' is still referenced: {error}",
                    path.display()
                ));
                continue;
            }
        };
        let Ok(parsed) = parse_sexp(&content) else {
            reasons.push(format!(
                "{} does not parse, so its '{nickname}' references could not be checked",
                path.display()
            ));
            continue;
        };
        let mut references = Vec::new();
        collect_lib_id_strings(&parsed, nickname, &mut references);
        if !references.is_empty() {
            reasons.push(format!(
                "{} places {} from library '{nickname}'",
                path.display(),
                references.join(", ")
            ));
        }
    }
}

/// Every distinct `Nickname:…` string in the tree whose nickname matches.
///
/// The whole tree, not just `(lib_id …)` blocks: a symbol's Footprint
/// property also names a library table entry ("Nick:Footprint"). Deliberately
/// without `is_lib_id`'s drive-letter rule: that heuristic reads a
/// one-letter nickname ("C:04", "R:1") as a drive-relative path, and the
/// preflight must not be blind to exactly the nicknames it exists to
/// protect. A false positive here only refuses a removal that is safe to
/// retry after checking the named file; a false negative would write.
fn collect_lib_id_strings(node: &SexpNode, nickname: &str, out: &mut Vec<String>) {
    match node {
        SexpNode::Atom(text) | SexpNode::Str(text) => {
            if let Some((nick, _)) = text.split_once(':')
                && nick == nickname
                && !nick.is_empty()
                && !text.contains('/')
                && !text.contains('\\')
                && !out.contains(text)
            {
                out.push(text.clone());
            }
        }
        SexpNode::List(children) => {
            for child in children {
                collect_lib_id_strings(child, nickname, out);
            }
        }
    }
}

/// Refuse while the project's saved schematic or board still uses `nickname`.
///
/// Both file kinds are scanned for either tool: a symbol nickname is placed
/// by the schematic hierarchy and a footprint nickname by the board, but a
/// schematic's Footprint property also names a footprint entry, and one
/// uniform scan cannot drift between the two tools. A false positive — a
/// quoted text that merely looks like a lib id — only refuses a removal
/// that is safe to retry after checking the named file.
fn referenced_nickname_refusal(
    project_dir: &Path,
    nickname: &str,
    operation: &str,
) -> Option<CallToolResult> {
    let mut reasons = Vec::new();
    nickname_reference_reasons(project_dir, nickname, &mut reasons);
    if reasons.is_empty() {
        return None;
    }
    let message = format!(
        "Cannot {operation}: library '{nickname}' is still referenced by the project's \
         saved schematic or board"
    );
    Some(CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons,
        },
        message,
    ))
}

/// Shared body of the two unregister handlers: the same scope/project
/// resolution as the registrars, the reference preflight before any write,
/// and a response shaped like the registrars' with `removed`/`unchanged`.
async fn unregister_library_table_entry(
    args: &serde_json::Value,
    global_table: Option<PathBuf>,
    table_filename: &str,
    operation: &str,
) -> anyhow::Result<CallToolResult> {
    let nickname = match require_str(args, "nickname") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let scope = args["scope"].as_str().unwrap_or("project");

    let (table_path, project_dir) = match lib_table_target_path(
        scope,
        args["project"].as_str(),
        global_table,
        table_filename,
        operation,
    ) {
        Ok(target) => target,
        Err(e) => return Ok(e),
    };
    // The preflight runs only when an entry would actually be removed: an
    // absent nickname reports `unchanged` however much the project still
    // names it, so a caller can retire a nickname whose placements are
    // already gone. The check is still before any write — the plan is
    // read-only. `check_dir` is Some for project scope, and for global scope
    // when the caller passed `project`.
    let removal = match plan_lib_table_removal(&table_path, nickname).await? {
        Ok(Some(plan)) => {
            if plan.prepared.removal.state == LibTableRemovalState::Removed
                && let Some(project_dir) = &project_dir
                && let Some(refusal) = referenced_nickname_refusal(project_dir, nickname, operation)
            {
                return Ok(refusal);
            }
            persist_lib_table_removal(plan, &table_path)?
        }
        Ok(None) => LibTableRemoval {
            state: LibTableRemovalState::Unchanged,
            repaired_root: false,
        },
        Err(error) => return Ok(error.refusal()),
    };

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "success": true,
            "nickname": nickname,
            "scope": scope,
            "table": table_path.to_str().unwrap_or(""),
            "state": removal.state.as_str(),
            "repaired_table_root": removal.repaired_root
        }))
        .unwrap(),
    ))
}

/// Counterpart to `register_footprint_library`: remove a library table entry.
pub async fn handle_unregister_footprint_library<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    unregister_library_table_entry(
        args,
        global_fp_lib_table(),
        "fp-lib-table",
        "unregister_footprint_library",
    )
    .await
}

/// Counterpart to `register_symbol_library`: remove a library table entry.
pub async fn handle_unregister_symbol_library<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    unregister_library_table_entry(
        args,
        global_sym_lib_table(),
        "sym-lib-table",
        "unregister_symbol_library",
    )
    .await
}

pub fn quote_lib_table_string(value: &str) -> String {
    format!("\"{}\"", escape_library_string(value))
}

/// Give the library tables of `copy`, which `kicad-cli project downgrade` made
/// of `project`, the paths that the project's own have, also in its subfolders.
///
/// KiCad 11.0.0-rc1 puts the directory it writes to in front of every path, also
/// of `${KIPRJMOD}/own.pretty` and of one outside the project
/// (`legacyLibraryTables`, `kicad/project_downgrade.cpp`), so that an older KiCad
/// finds none of the libraries.
pub fn restore_downgraded_library_paths(project: &Path, copy: &Path) -> anyhow::Result<()> {
    let mut tables = Vec::new();
    let mut folders = vec![copy.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else if entry.file_name() == "fp-lib-table" {
                tables.push((entry.path(), "fp_lib_table"));
            } else if entry.file_name() == "sym-lib-table" {
                tables.push((entry.path(), "sym_lib_table"));
            }
        }
    }
    for (table, root) in tables {
        let name = table.strip_prefix(copy)?;
        let rows = parse_lib_table(&std::fs::read_to_string(project.join(name))?);
        let written = std::fs::read_to_string(&table)?;
        // Where each row, in the order of the project's own, has its `(uri …)`.
        let uris: Vec<(usize, usize)> = find_direct_child_blocks(&written, root)
            .into_iter()
            .filter_map(|(row, row_end)| {
                find_direct_child_blocks(&written[row..row_end], "lib")
                    .into_iter()
                    .map(|(start, end)| (row + start, row + end))
                    .find(|&(start, end)| {
                        parse_sexp(&written[start..end]).is_ok_and(|n| n.head() == Some("uri"))
                    })
            })
            .collect();
        anyhow::ensure!(
            uris.len() == rows.len(),
            "kicad-cli wrote {} of the {} rows of {}",
            uris.len(),
            rows.len(),
            name.display()
        );
        let edits = uris.into_iter().zip(&rows).map(|((start, end), row)| {
            let uri = row["uri"].as_str().unwrap_or_default();
            let uri = if Path::new(uri).is_absolute() {
                project_relative_uri(Path::new(uri), project)
            } else {
                uri.to_owned()
            };
            SexpEdit::replace(
                start,
                end,
                format!("(uri {})", quote_lib_table_string(&uri)),
            )
        });
        let edits = edits.collect();
        std::fs::write(&table, apply_edits(written, edits))?;
    }
    Ok(())
}

pub(super) fn persist_lib_table_registration(
    table_path: &Path,
    expected: &str,
    replacement: &str,
) -> Result<(), copperpour_sexp::SexpError> {
    write_atomic_if_unchanged(table_path, expected, replacement)
}
