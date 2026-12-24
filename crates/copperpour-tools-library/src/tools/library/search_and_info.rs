//! Library symbol, footprint, and 3D model listing, search, and inspection tools.

use super::database::{DatabaseLibrary, is_database};
use super::lib_tables::{
    KiCadSymbolSource, expand_lib_uri, global_fp_lib_table, global_sym_lib_table, is_lib_id,
    resolve_footprint_path, searched_libraries,
};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::symbol_fields::{kicad_name, same_symbol};
use crate::tools::{ToolContext, get_path, require_str};
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::parser::{SexpNode, direct_child_names, parse_sexp};
use copperpour_tool_api::outcome;
use copperpour_tool_api::tools::dblib::DbLibProvider;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// Extract the names of every top-level symbol defined in a `.kicad_sym`
/// library body, sorted and de-duplicated.
///
/// KiCad writes these files with CRLF line endings (on Windows) and TAB
/// indentation, so a fixed string search such as `\n  (symbol "` does not work
/// — it returned 0 symbols for every real library (KiCad 10, format version
/// 20251024). Instead we parse the S-expression structurally and read the
/// **direct** children of the `(kicad_symbol_lib …)` root whose head is
/// `symbol`. Nested unit sub-symbols (`NAME_0_1`, `NAME_1_1`, …) live one
/// level deeper, so they are excluded automatically — no name-pattern
/// heuristics required, and names containing underscores are preserved
/// verbatim.
///
/// `search_symbols` reads the names of every library it searches, so they
/// are read without building the tree ([`direct_child_names`], #1481). A file
/// the scan does not decide goes through [`parse_sexp`], which also gives the
/// error for a malformed one.
pub(super) fn top_level_symbol_names(content: &str) -> anyhow::Result<Vec<String>> {
    let mut names = match direct_child_names(content, "symbol") {
        Some(names) => names,
        None => parse_sexp(content)
            .map_err(|e| anyhow::anyhow!("failed to parse .kicad_sym library: {e}"))?
            .find_all("symbol")
            .into_iter()
            .filter_map(|sym| sym.get(1).and_then(|n| n.as_str()).map(str::to_owned))
            .collect(),
    };
    names.sort();
    names.dedup();
    Ok(names)
}

/// The `.kicad_sym` file defining `nick:sym_name`, for tools that only read it:
/// the library tables' rows of that name, a disabled one included, then the
/// install's libraries ([`KiCadSymbolSource::readable_paths`]). Placement is
/// stricter and refuses a disabled library (#918).
pub(crate) fn resolve_symbol_lib_path(
    nick: &str,
    sym_name: &str,
    project_dir: Option<&Path>,
) -> Option<PathBuf> {
    KiCadSymbolSource::new(project_dir.map(Path::to_path_buf))
        .readable_paths(nick)
        .iter()
        .find_map(|candidate| {
            copperpour_schematic_editor::library::symbol_file_in(candidate, sym_name)
        })
}

/// Recursively collect every descendant `SexpNode::List` whose head matches
/// `head` (depth-first, document order). Pins live inside nested unit
/// sub-symbols `(symbol "NAME_N_M" …)`, not as direct children of the top-level
/// symbol, so a direct-children lookup is not enough.
fn descendants_with_head<'a>(node: &'a SexpNode, head: &str) -> Vec<&'a SexpNode> {
    fn walk<'a>(node: &'a SexpNode, head: &str, out: &mut Vec<&'a SexpNode>) {
        for child in node.children().unwrap_or(&[]) {
            if child.head() == Some(head) {
                out.push(child);
            }
            walk(child, head, out);
        }
    }
    let mut out = Vec::new();
    walk(node, head, &mut out);
    out
}

/// A library symbol's pin, with the unit and body style its unit sub-symbol
/// (`NAME_<unit>_<body style>`) gives it; `None` for a unit whose name KiCad
/// would not read.
#[derive(Debug)]
pub(super) struct SymbolPin<'a> {
    pub(super) node: &'a SexpNode,
    pub(super) unit: Option<u32>,
    pub(super) body_style: Option<u32>,
}

impl SymbolPin<'_> {
    pub(super) fn number(&self) -> &str {
        self.node
            .find("number")
            .and_then(|n| n.get(1))
            .and_then(|n| n.as_str())
            .unwrap_or("")
    }

    pub(super) fn name(&self) -> &str {
        self.node
            .find("name")
            .and_then(|n| n.get(1))
            .and_then(|n| n.as_str())
            .unwrap_or("")
    }

    pub(super) fn position(&self) -> (f64, f64) {
        self.node
            .find("at")
            .and_then(|a| Some((a.get_f64(1)?, a.get_f64(2)?)))
            .unwrap_or((0.0, 0.0))
    }
}

/// The symbol whose pins `sym_node` shows. KiCad takes a derived symbol's
/// pins from the root of its `extends` chain (`LIB_SYMBOL::GetGraphicalPins`,
/// `eeschema/lib_symbol.cpp`, 10.0.8), found as `GetSafeRootSymbol` finds it:
/// the last symbol reached before a missing base or a cycle (#712).
fn pin_owner<'a>(root: &'a SexpNode, sym_node: &'a SexpNode) -> &'a SexpNode {
    let mut visited = std::collections::HashSet::new();
    let mut current = sym_node;
    while let Some(name) = current.get(1).and_then(|n| n.as_str()) {
        visited.insert(kicad_name(name));
        let Some(base_name) = current.find_str("extends") else {
            break;
        };
        let Some(base) = root.find_all("symbol").into_iter().find(|s| {
            s.get(1)
                .and_then(|n| n.as_str())
                .is_some_and(|name| same_symbol(name, base_name))
        }) else {
            break;
        };
        if visited.contains(&kicad_name(base_name)) {
            break;
        }
        current = base;
    }
    current
}

/// Every pin `sym_node` shows, in file order (#712): those of its pin owner's
/// `NAME_<unit>_<body style>` units, and any written directly under it, which
/// KiCad reads as unit 1, body style 1 (as `edit_symbol_pin` reads them). No
/// pin is dropped: pins that share a number are each listed.
pub(super) fn resolve_symbol_pins<'a>(
    root: &'a SexpNode,
    sym_node: &'a SexpNode,
) -> Vec<SymbolPin<'a>> {
    let owner = pin_owner(root, sym_node);
    let mut pins = Vec::new();
    for child in owner.children().unwrap_or(&[]) {
        match child.head() {
            Some("pin") => pins.push(SymbolPin {
                node: child,
                unit: Some(1),
                body_style: Some(1),
            }),
            Some("symbol") => {
                let place = child.get(1).and_then(|n| n.as_str()).and_then(|name| {
                    let mut parts = name.rsplitn(3, '_');
                    let body_style = parts.next()?.parse().ok()?;
                    let unit = parts.next()?.parse().ok()?;
                    parts.next()?;
                    Some((unit, body_style))
                });
                for pin in descendants_with_head(child, "pin") {
                    pins.push(SymbolPin {
                        node: pin,
                        unit: place.map(|p| p.0),
                        body_style: place.map(|p| p.1),
                    });
                }
            }
            _ => {}
        }
    }
    pins
}

/// How many pins a pin number stands for, counted as KiCad counts it without
/// expanding (`CountStackedPinNotation`, `common/string_utils.cpp`, 10.0.8):
/// one per number of a stacked `[1,3,5-7]`, a run's length for a run, and 1
/// for anything else, invalid notation included. A run is never expanded, so
/// `[1-1000000000]` costs no more than `[1-3]`; KiCad sums into an `int`, this
/// into a `u64` (#712).
pub(super) fn stacked_pin_count(number: &str) -> u64 {
    crate::tools::symbol_pins::stacked(number)
        .iter()
        .map(|part| match part {
            crate::tools::symbol_pins::Stacked::One(_) => 1,
            // `stacked` keeps only runs with first <= last.
            crate::tools::symbol_pins::Stacked::Run(_, first, last) => {
                (i128::from(*last) - i128::from(*first) + 1) as u64
            }
        })
        .fold(0, u64::saturating_add)
}

/// The pin count KiCad gives a symbol (`LIB_SYMBOL::GetPinCount`): its pins in
/// every unit and in body style 1, a pin of body style 0 included, a stacked
/// number counting once per pin it stands for (#712).
fn kicad_pin_count(pins: &[SymbolPin]) -> u64 {
    pins.iter()
        .filter(|pin| matches!(pin.body_style, None | Some(0) | Some(1)))
        .map(|pin| stacked_pin_count(pin.number()))
        .fold(0, u64::saturating_add)
}

/// One element of a pin's number for the duplicate check, with what KiCad's
/// checker sorts it by after the number: body style, unit, and the pin.
type CheckedPin = (u32, u32, usize);

/// What KiCad's symbol checker reports as duplicate pins (`CheckDuplicatePins`,
/// `eeschema/symbol_checker.cpp`, 10.0.8): every pin's numbers, stacked ones
/// expanded, sorted by number, body style and unit; each neighbouring pair of
/// two pins with one number is reported unless both body styles are set and
/// differ. Units, positions and jumper settings make no difference (#712).
///
/// Runs are compared as intervals, never expanded: each prefix's numbers are
/// split where a run starts or ends, so the same pins hold every number of a
/// segment and KiCad's neighbouring pairs are the same throughout it; a pair
/// is reported once per segment, with the segment as a range. A number that
/// is not prefix-and-digits as KiCad writes it (no digits, a leading zero) can
/// only equal itself and is compared as text.
pub(super) fn duplicate_pin_warnings(pins: &[SymbolPin]) -> Vec<String> {
    use crate::tools::symbol_pins::{Stacked, alphanumeric, stacked};

    let mut runs: std::collections::BTreeMap<String, Vec<(i64, i64, CheckedPin)>> =
        std::collections::BTreeMap::new();
    let mut texts: std::collections::BTreeMap<String, Vec<CheckedPin>> =
        std::collections::BTreeMap::new();
    for (index, pin) in pins.iter().enumerate() {
        let (Some(unit), Some(body_style)) = (pin.unit, pin.body_style) else {
            continue;
        };
        let checked = (body_style, unit, index);
        for part in stacked(pin.number()) {
            match part {
                Stacked::Run(prefix, first, last) => {
                    runs.entry(prefix).or_default().push((first, last, checked));
                }
                Stacked::One(number) => match alphanumeric(&number) {
                    (prefix, Some(value)) if format!("{prefix}{value}") == number => {
                        runs.entry(prefix.to_string())
                            .or_default()
                            .push((value, value, checked));
                    }
                    _ => texts.entry(number).or_default().push(checked),
                },
            }
        }
    }

    let describe = |shown: &str, index: usize| {
        let pin = &pins[index];
        let shown = if pin.number() == shown {
            shown.to_string()
        } else {
            format!("{shown} ({})", pin.number())
        };
        let (x, y) = pin.position();
        format!(
            "pin {shown} '{}' at ({}, {}) in unit {}, body style {}",
            pin.name(),
            fmt_f64(x),
            fmt_f64(y),
            pin.unit.unwrap_or_default(),
            pin.body_style.unwrap_or_default()
        )
    };
    // (sort key, warning): sorted by the first number's text at the end, as
    // the expanded check sorted its numbers.
    let mut warnings: Vec<(String, String)> = Vec::new();
    let mut report = |key: String, shown: String, mut holders: Vec<CheckedPin>| {
        holders.sort_unstable();
        let what = if shown.contains('-') {
            "numbers"
        } else {
            "number"
        };
        for pair in holders.windows(2) {
            let ((style_a, _, a), (style_b, _, b)) = (pair[0], pair[1]);
            if a != b && !(style_a != 0 && style_b != 0 && style_a != style_b) {
                warnings.push((
                    key.clone(),
                    format!(
                        "duplicate pin {what} {shown}: {} and {}; KiCad's symbol checker reports them",
                        describe(&shown, a),
                        describe(&shown, b)
                    ),
                ));
            }
        }
    };
    for (number, holders) in texts {
        if holders.len() > 1 {
            report(number.clone(), number, holders);
        }
    }
    for (prefix, entries) in &runs {
        let mut edges: Vec<i128> = entries
            .iter()
            .flat_map(|(first, last, _)| [i128::from(*first), i128::from(*last) + 1])
            .collect();
        edges.sort_unstable();
        edges.dedup();
        for edge in edges.windows(2) {
            let (low, high) = (edge[0], edge[1] - 1);
            let holders: Vec<CheckedPin> = entries
                .iter()
                .filter(|(first, last, _)| i128::from(*first) <= low && high <= i128::from(*last))
                .map(|(_, _, checked)| *checked)
                .collect();
            if holders.len() < 2 {
                continue;
            }
            let shown = if low == high {
                format!("{prefix}{low}")
            } else {
                format!("{prefix}{low}-{prefix}{high}")
            };
            report(format!("{prefix}{low}"), shown, holders);
        }
    }
    warnings.sort_by(|a, b| a.0.cmp(&b.0));
    warnings.into_iter().map(|(_, warning)| warning).collect()
}

/// Search one library body for top-level symbols whose name contains `query`
/// (case-insensitive), returning result objects shaped like `search_symbols`.
#[cfg(test)]
pub(super) fn search_lib_symbols(
    nickname: &str,
    content: &str,
    query: &str,
) -> Vec<serde_json::Value> {
    let Ok(names) = top_level_symbol_names(content) else {
        return Vec::new();
    };
    search_symbol_names(nickname, &names, query)
}

/// The matches among names already read from a library, shaped as
/// `search_lib_symbols` returns them.
fn search_symbol_names(nickname: &str, names: &[String], query: &str) -> Vec<serde_json::Value> {
    names
        .iter()
        .filter(|n| n.to_lowercase().contains(query))
        .map(|sym_name| symbol_hit(nickname, sym_name))
        .collect()
}

fn symbol_hit(nickname: &str, sym_name: &str) -> serde_json::Value {
    json!({
        "library": nickname,
        "name": sym_name,
        "id": format!("{}:{}", nickname, sym_name)
    })
}

/// The top-level symbol names of each library `search_symbols` has read, kept
/// between calls on one context (#1582). Each call otherwise reads and scans
/// every library in the searched tables: 223 files and 246 MB with KiCad
/// 10.0.9's stock table.
///
/// An entry is reused only while the file's modified time and length are the
/// ones recorded with it; otherwise the file is read again and the entry
/// replaced, so a library changed between calls, by Copperpour or any other
/// program, is searched as it is now. File systems stamp the modified time
/// from a clock that advances in steps (milliseconds on NTFS and ext4, 2 s on
/// FAT), so a same-length rewrite in the step that a cached read also fell in
/// would keep its old time. As git does for its index, an entry is therefore
/// reused only if the file's modified time was [`SETTLED`] older than the
/// moment it was read; a library changed more recently is read on every
/// search until it has settled. A file whose modified time is set back, or
/// that becomes unreadable without a new time or length, is still answered
/// from what was read.
///
/// A library that cannot be read or does not parse is dropped from the
/// cache: the search skips it as before and tries it again on the next call.
/// Each search first drops the libraries its tables do not list, so the names
/// held are those of the tables searched last (about 23,000 names for the
/// stock table), apart from those of a search still running.
#[derive(Default)]
pub(super) struct SymbolNameCache {
    libraries: Mutex<HashMap<PathBuf, CachedSymbolNames>>,
}

struct CachedSymbolNames {
    modified: SystemTime,
    len: u64,
    /// Whether the file's modified time was [`SETTLED`] older than its read.
    settled: bool,
    names: Arc<Vec<String>>,
}

/// How much older than its read a library's modified time must be before the
/// names read are reused: one step of the coarsest clock a file system stamps
/// with (FAT's 2 s).
const SETTLED: std::time::Duration = std::time::Duration::from_secs(2);

impl SymbolNameCache {
    /// The top-level symbol names of the library at `path`, or `None` when it
    /// cannot be read or parsed.
    async fn names(&self, path: &Path) -> Option<Arc<Vec<String>>> {
        let names = self.read_names(path).await;
        if names.is_none() {
            let dropped = self.lock().remove(path);
            drop(dropped);
        }
        names
    }

    async fn read_names(&self, path: &Path) -> Option<Arc<Vec<String>>> {
        // The metadata is read before the content: a change in between leaves
        // the entry keyed to the older metadata, so the next call reads the
        // file again instead of keeping names it no longer has.
        let metadata = tokio::fs::metadata(path).await.ok()?;
        let key = metadata
            .modified()
            .ok()
            .map(|modified| (modified, metadata.len()));
        if let Some((modified, len)) = key
            && let Some(cached) = self
                .lock()
                .get(path)
                .filter(|cached| cached.settled && cached.modified == modified && cached.len == len)
        {
            return Some(Arc::clone(&cached.names));
        }
        let read_at = SystemTime::now();
        let content = tokio::fs::read_to_string(path).await.ok()?;
        let names = Arc::new(top_level_symbol_names(&content).ok()?);
        // A file system that keeps no modified time gives no key: read each time.
        if let Some((modified, len)) = key {
            let settled = modified
                .checked_add(SETTLED)
                .is_some_and(|settled_at| settled_at <= read_at);
            self.lock().insert(
                path.to_path_buf(),
                CachedSymbolNames {
                    modified,
                    len,
                    settled,
                    names: Arc::clone(&names),
                },
            );
        }
        Some(names)
    }

    /// Forget every library but `paths`.
    fn keep_only(&self, paths: &HashSet<PathBuf>) {
        let removed: Vec<CachedSymbolNames> = {
            let mut libraries = self.lock();
            let gone: Vec<PathBuf> = libraries
                .keys()
                .filter(|path| !paths.contains(*path))
                .cloned()
                .collect();
            gone.iter()
                .filter_map(|path| libraries.remove(path))
                .collect()
        };
        drop(removed);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, CachedSymbolNames>> {
        self.libraries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(super) fn holds(&self, path: &Path) -> bool {
        self.lock().contains_key(path)
    }
}

pub(super) async fn handle_list_symbols_in_library<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let lib_path = get_path(args, "library_path")?;
    let limit = match crate::tools::response_limit(args, 100) {
        Ok(limit) => limit,
        Err(error) => return Ok(error),
    };
    let content = tokio::fs::read_to_string(&lib_path).await?;
    let symbols = match top_level_symbol_names(&content) {
        Ok(symbols) => symbols,
        Err(error) => {
            return Ok(crate::tools::malformed_file_refusal(
                &lib_path,
                "Cannot parse symbol library",
                error.to_string(),
            ));
        }
    };
    let bounded = crate::tools::BoundedList::new(&symbols, limit);

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "library": lib_path.to_str().unwrap_or(""),
            "count": symbols.len(),
            "shown": bounded.shown,
            "truncated": bounded.truncated,
            "symbols": bounded.items
        }))
        .unwrap(),
    ))
}

pub(super) async fn handle_search_symbols<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let query = match require_str(args, "query") {
        Ok(v) => v.to_lowercase(),
        Err(e) => return Ok(e),
    };
    let limit = match crate::tools::response_limit(args, 50) {
        Ok(limit) => limit,
        Err(error) => return Ok(error),
    };

    // The global sym-lib-table and, given a project, the project's own, the
    // project's libraries first. Nested `(type "Table")` references are
    // followed and `${KICAD*_DIR}` URIs expanded, so the libraries KiCad ships
    // are included.
    let project_dir = search_project_dir(args, ctx);
    let project_table = project_dir.as_ref().map(|dir| dir.join("sym-lib-table"));
    let mut libraries = match searched_libraries(global_sym_lib_table(), project_table) {
        Ok(libraries) => libraries,
        Err(refusal) => return Ok(refusal),
    };
    // KiCad's symbol chooser leaves a hidden library out. One is typically
    // there for a database library to take its symbols from (#139).
    libraries.retain(|lib| lib["hidden"] != true);
    let (database_hits, warnings) = search_databases(
        &libraries,
        project_dir.as_deref(),
        F::dblib_provider(),
        &query,
        limit,
    );
    let entries: Vec<(String, String)> = libraries
        .iter()
        .filter_map(
            |lib| match (lib["nickname"].as_str(), lib["path"].as_str()) {
                (Some(nick), Some(path)) => Some((nick.to_string(), path.to_string())),
                _ => None,
            },
        )
        .collect();

    let cache =
        copperpour_tool_api::tools::ContextInternals::get_or_init_extension::<SymbolNameCache>(ctx);
    let results = search_symbol_entries(&cache, entries, database_hits, &query, limit).await;
    let response = search_response(&query, &results, limit);
    Ok(match warnings.is_empty() {
        true => response,
        false => outcome::extend(response, json!({ "warnings": warnings })),
    })
}

/// The matches in each database library of `libraries`, by nickname, one more
/// than `limit` at most, and why any of them could not be searched.
fn search_databases(
    libraries: &[serde_json::Value],
    project_dir: Option<&Path>,
    provider: &dyn DbLibProvider,
    query: &str,
    limit: usize,
) -> (HashMap<String, Vec<serde_json::Value>>, Vec<String>) {
    let mut hits = HashMap::new();
    let mut warnings = Vec::new();
    for lib in libraries.iter().filter(|lib| is_database(lib)) {
        let nickname = lib["nickname"].as_str().unwrap_or_default();
        let names = DatabaseLibrary::open(lib, project_dir, provider)
            .and_then(|database| database.search(query, limit.saturating_add(1)))
            .unwrap_or_else(|refusal| {
                warnings.push(refusal.message().to_owned());
                Vec::new()
            });
        let found = names.iter().map(|name| symbol_hit(nickname, name));
        hits.insert(nickname.to_owned(), found.collect());
    }
    (hits, warnings)
}

/// The project whose library table a search reads besides the global one:
/// `project_dir`, or the configured project.
fn search_project_dir<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    ctx: &ToolContext<F>,
) -> Option<PathBuf> {
    args["project_dir"]
        .as_str()
        .map(PathBuf::from)
        .or_else(|| ctx.config.project_dir.clone())
}

/// Stop after one extra match: enough to prove truncation without scanning the
/// rest of the installed catalogue just to compute a total we never promised.
/// `database_hits` holds the matches of the libraries that are databases.
pub(super) async fn search_symbol_entries(
    cache: &SymbolNameCache,
    entries: Vec<(String, String)>,
    mut database_hits: HashMap<String, Vec<serde_json::Value>>,
    query: &str,
    limit: usize,
) -> Vec<serde_json::Value> {
    cache.keep_only(
        &entries
            .iter()
            .map(|(_, resolved)| PathBuf::from(resolved))
            .collect(),
    );
    let mut results = Vec::new();
    // `entries` holds resolved filesystem paths, not the raw uris they came
    // from — read_flat_lib_table does that expansion now.
    'outer: for (nickname, resolved) in entries {
        let lib_path = PathBuf::from(&resolved);
        let hits = if let Some(hits) = database_hits.remove(&nickname) {
            hits
        } else if let Some(names) = cache.names(&lib_path).await {
            search_symbol_names(&nickname, &names, query)
        } else {
            // A missing library fails its metadata read: skipped, and dropped
            // from the cache.
            continue;
        };
        for hit in hits {
            results.push(hit);
            if results.len() > limit {
                break 'outer;
            }
        }
    }

    results
}

pub(super) fn search_response(
    query: &str,
    results: &[serde_json::Value],
    limit: usize,
) -> CallToolResult {
    let bounded = crate::tools::BoundedList::new(results, limit);
    CallToolResult::json(&json!({
        "query": query,
        "count": bounded.shown,
        "shown": bounded.shown,
        "truncated": bounded.truncated,
        "results": bounded.items
    }))
}

pub(super) async fn handle_list_library_footprints<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let library_path_str = match require_str(args, "library_path") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let lib_dir = PathBuf::from(library_path_str);

    if !lib_dir.is_dir() {
        let message = format!("Not a directory: {}", library_path_str);
        let kind = if lib_dir.exists() {
            ToolErrorKind::InvalidArgument {
                field: "library_path".to_string(),
                reason: message.clone(),
            }
        } else {
            ToolErrorKind::file_not_found(&lib_dir)
        };
        return Ok(CallToolResult::error_kind(kind, message));
    }

    let mut footprints = Vec::new();
    let mut rd = tokio::fs::read_dir(&lib_dir).await?;
    while let Ok(Some(entry)) = rd.next_entry().await {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.ends_with(".kicad_mod") {
            footprints.push(name_str.trim_end_matches(".kicad_mod").to_string());
        }
    }
    footprints.sort();

    Ok(CallToolResult::text(
        serde_json::to_string(&json!({
            "library": library_path_str,
            "count": footprints.len(),
            "footprints": footprints
        }))
        .unwrap(),
    ))
}

pub(super) async fn handle_get_footprint_info<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let fp_path_str = match require_str(args, "footprint_path") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    // Resolve "Library:Footprint" against the project's fp-lib-table as well
    // as the global one, when the caller says which project they mean.
    let project_dir = args["project"]
        .as_str()
        .map(PathBuf::from)
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let path = match resolve_footprint_path(fp_path_str, project_dir.as_deref()) {
        Ok(p) => p,
        Err(msg) => {
            let kind = if is_lib_id(fp_path_str) {
                ToolErrorKind::FileNotFound {
                    path: fp_path_str.to_string(),
                    absolute_path: String::new(),
                }
            } else {
                ToolErrorKind::file_not_found(fp_path_str)
            };
            return Ok(CallToolResult::error_kind(kind, msg));
        }
    };

    let content = tokio::fs::read_to_string(&path).await?;
    let footprint = crate::tools::parse_footprint(&content)?;

    // KiCad controls indentation and line endings, so every field here is read
    // from the parsed footprint rather than inferred from source text — a
    // `descr` mentioning a pad must not be counted as one. The name is the
    // root node's first datum; pads, models and graphics are its direct
    // children.
    let description = footprint.find_str("descr").unwrap_or_default().to_string();
    let fp_name = footprint
        .get(1)
        .and_then(|node| node.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        });
    let pad_count = footprint
        .children()
        .unwrap_or(&[])
        .iter()
        .filter(|node| node.head() == Some("pad"))
        .count();
    let has_courtyard = footprint.children().unwrap_or(&[]).iter().any(|node| {
        matches!(
            node.head(),
            Some("fp_line" | "fp_rect" | "fp_circle" | "fp_arc" | "fp_poly" | "fp_curve")
        ) && matches!(node.find_str("layer"), Some("B.CrtYd" | "F.CrtYd"))
    });
    let has_3d = footprint.find("model").is_some();

    let mut response = json!({
        "name": fp_name,
        "description": description,
        "attributes": crate::tools::footprint_metadata::attributes(&footprint),
        "pad_count": pad_count,
        "has_courtyard": has_courtyard,
        "has_3d_model": has_3d,
        "models": crate::tools::footprint_models::written_models(&footprint)
            .iter()
            .map(crate::tools::footprint_models::WrittenModel::to_json)
            .collect::<Vec<_>>(),
        // Each field with what field_placements sets (#1080).
        "fields": crate::tools::footprint_field_placements::listed_fields(&content),
        "rule_areas": crate::tools::footprint_rule_areas::inspect_rule_areas(&footprint),
        "net_tie_pad_groups": crate::tools::footprint_metadata::net_tie_pad_groups(&footprint),
        "path": path.to_str().unwrap_or("")
    });
    if args["include_pads"].as_bool().unwrap_or(false) {
        let malformed_pad = |message: String| {
            CallToolResult::error_kind(
                ToolErrorKind::MalformedFile {
                    path: copperpour_sexp::paths::display_path(&path),
                    reason: message.clone(),
                },
                message,
            )
        };
        let mut pads = Vec::with_capacity(pad_count);
        for pad in footprint
            .children()
            .unwrap_or(&[])
            .iter()
            .filter(|node| node.head() == Some("pad"))
        {
            let pad_number = pad
                .get(1)
                .and_then(SexpNode::as_str)
                .unwrap_or("<unreadable>");
            let Some(at) = pad.find("at") else {
                return Ok(malformed_pad(format!(
                    "Pad '{pad_number}' has no readable footprint-local position"
                )));
            };
            let (Some(x), Some(y)) = (at.get_f64(1), at.get_f64(2)) else {
                return Ok(malformed_pad(format!(
                    "Pad '{pad_number}' has an invalid footprint-local position"
                )));
            };
            let rotation_deg = at.get_f64(3).unwrap_or(0.0);
            let info = match crate::tools::pad_primitives::pad_info_from_sexp(
                pad,
                x,
                y,
                rotation_deg,
                String::new(),
            ) {
                Ok(info) => info,
                Err(error) => {
                    return Ok(malformed_pad(format!(
                        "Could not read pad '{pad_number}': {error}"
                    )));
                }
            };
            let mut info = serde_json::to_value(info)?;
            // A custom pad's anchor, clearance and primitives, in the form
            // edit_footprint_pad and create_footprint take as custom_shape.
            if pad.get(3).and_then(SexpNode::as_str) == Some("custom") {
                match crate::tools::pad_primitives::CustomPadShape::from_pad(pad) {
                    Ok(custom) => info["custom_shape"] = custom.to_json(),
                    Err(reason) => info["custom_shape_unreadable"] = json!(reason),
                }
            }
            // A chamfered pad's own chamfer, as edit_footprint_pad takes it.
            if let Some(corners) = super::footprint_ops::pad_chamfered_corners(pad) {
                info["chamfer_ratio"] = json!(pad.find("chamfer_ratio").and_then(|r| r.get_f64(1)));
                info["chamfered_corners"] = json!(corners);
            }
            pads.push(info);
        }
        response["coordinate_space"] = json!("footprint_local");
        // Every pad, its drill and its drill offset are read from the saved
        // file; say so, as `get_component_pads` does for a saved board.
        response["source"] = json!("file");
        response["pads"] = json!(pads);
    }
    let graphics_layer = args["graphics_layer"].as_str();
    let include_graphics =
        args["include_graphics"].as_bool().unwrap_or(false) || graphics_layer.is_some();
    if include_graphics {
        let graphics =
            match crate::tools::footprint_graphics::inspect_graphics(&content, graphics_layer) {
                Ok(graphics) => graphics,
                Err(crate::tools::footprint_graphics::FootprintGraphicsError::Conflict(reason)) => {
                    return Ok(CallToolResult::error_kind(
                        ToolErrorKind::Conflict {
                            paths: vec![copperpour_sexp::paths::display_path(&path)],
                        },
                        reason,
                    ));
                }
                Err(error) => return Ok(error.into_refusal(&path)),
            };
        response["graphic_count"] = json!(graphics.len());
        response["graphics"] = serde_json::to_value(graphics)?;
    }

    Ok(CallToolResult::json(&response))
}

// ─── search_footprints (moved from verification toolset) ─────────────────────

pub(super) async fn handle_search_footprints<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let query = match require_str(args, "query") {
        Ok(v) => v.to_lowercase(),
        Err(e) => return Ok(e),
    };
    let limit = match crate::tools::response_limit(args, 50) {
        Ok(limit) => limit,
        Err(error) => return Ok(error),
    };

    // As `search_symbols`: the global fp-lib-table and the project's, the
    // project's libraries first (#1311).
    let project_table = search_project_dir(args, ctx).map(|dir| dir.join("fp-lib-table"));
    let libraries = match searched_libraries(global_fp_lib_table(), project_table) {
        Ok(libraries) => libraries,
        Err(refusal) => return Ok(refusal),
    };
    let results = search_footprint_entries(libraries, &query, limit).await;
    Ok(search_response(
        args["query"].as_str().unwrap(),
        &results,
        limit,
    ))
}

pub(super) async fn search_footprint_entries(
    libraries: Vec<serde_json::Value>,
    query: &str,
    limit: usize,
) -> Vec<serde_json::Value> {
    let mut results = Vec::new();

    'outer: for lib in libraries {
        let nickname = lib["nickname"].as_str().unwrap_or("").to_string();
        let Some(dir) = lib["path"].as_str().map(PathBuf::from) else {
            continue;
        };
        let Ok(mut rd) = tokio::fs::read_dir(&dir).await else {
            continue;
        };
        while let Ok(Some(entry)) = rd.next_entry().await {
            let fname = entry.file_name();
            let fname_str = fname.to_string_lossy();
            let Some(fp_name) = fname_str.strip_suffix(".kicad_mod") else {
                continue;
            };
            if fp_name.to_lowercase().contains(query) {
                results.push(json!({
                    "library": nickname,
                    "name": fp_name,
                    "id": format!("{}:{}", nickname, fp_name)
                }));
                if results.len() > limit {
                    break 'outer;
                }
            }
        }
    }

    results
}

// ─── search_3d_models ────────────────────────────────────────────────────────

const MODEL_3D_EXTENSIONS: &[&str] = &[
    "step", "stp", "stpz", "stp.gz", "step.gz", "igs", "iges", "wrl", "wrz", "x3d", "idf", "emn",
];
const MAX_3D_MODEL_WALK_DEPTH: usize = 6;

pub(super) fn is_3d_model_file(path: &Path) -> bool {
    model_3d_format(path).is_some()
}

fn model_3d_format(path: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    MODEL_3D_EXTENSIONS
        .iter()
        .copied()
        .find(|ext| name.ends_with(&format!(".{ext}")))
}

fn kicad_3dmodel_env_prefix(dir: &Path) -> String {
    for major in crate::tools::KICAD_VARIABLE_MAJORS {
        let var = format!("KICAD{major}_3DMODEL_DIR");
        if std::env::var_os(&var).is_some_and(|v| v == dir.as_os_str()) {
            return format!("${{{var}}}");
        }
    }
    dir.to_string_lossy().into_owned()
}

pub(super) fn collect_3d_models_in_dir(
    root: &Path,
    source: &str,
    prefix: &str,
    query_lower: &str,
    limit: usize,
    results: &mut Vec<serde_json::Value>,
) {
    if !root.is_dir() || results.len() > limit {
        return;
    }
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for entry in entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                if depth < MAX_3D_MODEL_WALK_DEPTH {
                    subdirs.push((path, depth + 1));
                }
                continue;
            }
            if !ft.is_file() || !is_3d_model_file(&path) {
                continue;
            }
            let Ok(rel) = path.strip_prefix(root) else {
                continue;
            };
            let rel_slash = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if !query_lower.is_empty() && !rel_slash.to_ascii_lowercase().contains(query_lower) {
                continue;
            }
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let format = model_3d_format(&path).unwrap();
            let portable = format!("{prefix}/{rel_slash}");
            let project_dir = (source == "project").then(|| root.parent()).flatten();
            let kicad_path =
                if expand_lib_uri(&portable, project_dir).as_deref() == Some(path.as_path()) {
                    portable
                } else {
                    path.to_string_lossy().into_owned()
                };
            results.push(json!({
                "source": source,
                "name": name,
                "format": format,
                "kicad_path": kicad_path,
                "path": path.to_string_lossy(),
            }));
            if results.len() > limit {
                return;
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }
}

pub(super) async fn handle_search_3d_models<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let raw_query = match require_str(args, "query") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let query_lower = raw_query.to_ascii_lowercase();
    let scope = match args.get("scope") {
        None | Some(serde_json::Value::Null) => "all",
        Some(serde_json::Value::String(s)) if matches!(s.as_str(), "all" | "kicad" | "project") => {
            s.as_str()
        }
        Some(_) => {
            return Ok(crate::tools::invalid_arg(
                "scope",
                "must be one of 'all', 'kicad', or 'project'",
            ));
        }
    };
    let limit = match crate::tools::response_limit(args, 50) {
        Ok(limit) => limit,
        Err(error) => return Ok(error),
    };
    let project_dir = match args.get("project_dir") {
        None | Some(serde_json::Value::Null) => ctx.config.project_dir.clone(),
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => Some(PathBuf::from(s)),
        Some(_) => {
            return Ok(crate::tools::invalid_arg(
                "project_dir",
                "must be a non-empty path string",
            ));
        }
    };

    if scope == "project" && project_dir.is_none() {
        return Ok(crate::tools::invalid_arg(
            "project_dir",
            "is required when scope is 'project' and no default project_dir is configured",
        ));
    }

    let mut results = Vec::new();
    if matches!(scope, "all" | "project")
        && let Some(proj) = project_dir.as_deref()
    {
        let models_dir = proj.join("3dmodels");
        collect_3d_models_in_dir(
            &models_dir,
            "project",
            "${KIPRJMOD}/3dmodels",
            &query_lower,
            limit,
            &mut results,
        );
    }
    if matches!(scope, "all" | "kicad") && results.len() <= limit {
        for dir in crate::tools::find_kicad_library_dirs("3dmodels") {
            let prefix = kicad_3dmodel_env_prefix(&dir);
            collect_3d_models_in_dir(&dir, "kicad", &prefix, &query_lower, limit, &mut results);
            if results.len() > limit {
                break;
            }
        }
    }

    Ok(search_response(raw_query, &results, limit))
}

// ─── get_symbol_info (moved from verification toolset) ───────────────────────

pub(super) async fn handle_get_symbol_info<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let given = |name: &str| args.get(name).is_some_and(|value| !value.is_null());
    // The library, the symbol's name in it, how the library is named in
    // messages, and the keys that identify the symbol in the answer.
    let (lib_path, sym_name, lib_label, identity) = if given("library_path") {
        if given("lib_id") {
            return Ok(crate::tools::invalid_arg(
                "library_path",
                "name the symbol by lib_id, or by library_path with symbol_name, not both",
            ));
        }
        if given("project_dir") {
            return Ok(crate::tools::invalid_arg(
                "project_dir",
                "project_dir resolves a lib_id's library through the project's symbol table; \
                 library_path names the file itself, so it takes no project_dir",
            ));
        }
        let path = get_path(args, "library_path")?;
        let sym_name = match require_str(args, "symbol_name") {
            Ok(name) => name,
            Err(error) => return Ok(error),
        };
        if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_sym") {
            return Ok(crate::tools::invalid_arg(
                "library_path",
                format!("'{}' is not a .kicad_sym library file", path.display()),
            ));
        }
        if !path.is_file() {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Symbol library not found: {}", path.display()),
            ));
        }
        let label = path.display().to_string();
        let identity = json!({ "library_path": label });
        (path, sym_name, label, identity)
    } else {
        if given("symbol_name") {
            return Ok(crate::tools::invalid_arg(
                "symbol_name",
                "symbol_name names a symbol in library_path; with lib_id, the symbol is its \
                 'Library:Symbol' suffix",
            ));
        }
        let lib_id = match require_str(args, "lib_id") {
            Ok(v) => v,
            Err(e) => return Ok(e),
        };

        let parts: Vec<&str> = lib_id.splitn(2, ':').collect();
        if parts.len() != 2 {
            let message = "lib_id must be in 'Library:Symbol' format (e.g. 'Device:R')";
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: "lib_id".to_string(),
                    reason: message.to_string(),
                },
                message,
            ));
        }
        let (lib_nick, sym_name) = (parts[0], parts[1]);

        // Project dir is optional: an explicit arg wins, else the server default.
        let project_dir = args["project_dir"]
            .as_str()
            .map(PathBuf::from)
            .or_else(|| ctx.config.project_dir.clone());

        let tables = KiCadSymbolSource::new(project_dir.clone());
        if let Some(row) = tables.row(lib_nick).filter(|row| is_database(row)) {
            return Ok(database_symbol_info(
                lib_id,
                sym_name,
                row,
                project_dir.as_deref(),
                &tables,
                F::dblib_provider(),
            ));
        }

        let lib_path = match resolve_symbol_lib_path(lib_nick, sym_name, project_dir.as_deref()) {
            Some(p) => p,
            None => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::FileNotFound {
                        path: lib_id.to_string(),
                        absolute_path: String::new(),
                    },
                    format!(
                        "Symbol '{}' not found: no library '{}' in the project or global \
                         sym-lib-table, nor in the installed KiCad symbol libraries",
                        lib_id, lib_nick
                    ),
                ));
            }
        };
        let identity = json!({ "lib_id": lib_id, "library": lib_nick });
        (lib_path, sym_name, lib_nick.to_string(), identity)
    };
    let lib_nick = lib_label.as_str();

    let content = tokio::fs::read_to_string(&lib_path).await?;
    // A library that does not parse, a too-deep one included (#1291), is the
    // caller's input, not a fault: `malformed_file`, which files no bug report.
    let root = match parse_sexp(&content) {
        Ok(root) => root,
        Err(error) => {
            return Ok(crate::tools::malformed_file_refusal(
                &lib_path,
                &format!("Cannot parse symbol library '{lib_nick}'"),
                error.to_string(),
            ));
        }
    };

    // Top-level symbol with the exact name (the lib_id suffix). Nested unit
    // sub-symbols (NAME_N_M) are one level deeper, so they are skipped here.
    let sym_node = root
        .find_all("symbol")
        .into_iter()
        .find(|s| s.get(1).and_then(|n| n.as_str()) == Some(sym_name));
    let sym_node = match sym_node {
        Some(n) => n,
        None => {
            let field = if given("library_path") {
                "symbol_name"
            } else {
                "lib_id"
            };
            let message = format!("Symbol '{}' not found in library '{}'", sym_name, lib_nick);
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::InvalidArgument {
                    field: field.to_string(),
                    reason: message.clone(),
                },
                message,
            ));
        }
    };

    let mut answer = identity;
    if let (Some(identity), serde_json::Value::Object(info)) = (
        answer.as_object_mut(),
        symbol_info(&content, &root, sym_node, sym_name),
    ) {
        identity.extend(info);
    }
    Ok(CallToolResult::text(
        serde_json::to_string(&answer).unwrap(),
    ))
}

/// `get_symbol_info` for `lib_id`, the symbol `sym_name` of the database
/// library that `row` of a library table names. It has no `revision`: no file
/// holds the symbol for `set_symbol_graphics` to edit.
fn database_symbol_info(
    lib_id: &str,
    sym_name: &str,
    row: &serde_json::Value,
    project_dir: Option<&Path>,
    tables: &KiCadSymbolSource,
    provider: &dyn DbLibProvider,
) -> CallToolResult {
    let symbol = DatabaseLibrary::open(row, project_dir, provider)
        .and_then(|database| database.symbol(sym_name, tables));
    let library = row["nickname"].as_str().unwrap_or_default();
    let symbol = match symbol {
        Ok(Some(symbol)) => symbol,
        Ok(None) => {
            return crate::tools::invalid_arg(
                "lib_id",
                format!(
                    "Symbol '{sym_name}' not found in database library '{library}': no row has \
                     that key. search_symbols lists its symbols"
                ),
            );
        }
        Err(refusal) => return refusal.into_result("get_symbol_info"),
    };
    let content = format!(
        "(kicad_symbol_lib (version 20251024) {})",
        copperpour_schematic_editor::sexp::writer::write(&symbol)
    );
    let info = parse_sexp(&content).ok().and_then(|root| {
        let symbol = root.find("symbol")?;
        Some(symbol_info(&content, &root, symbol, sym_name))
    });
    let mut answer = json!({ "lib_id": lib_id, "library": library });
    if let (Some(answer), Some(serde_json::Value::Object(mut info))) =
        (answer.as_object_mut(), info)
    {
        info.remove("revision");
        answer.extend(info);
    }
    CallToolResult::json(&answer)
}

/// What `get_symbol_info` reports about the top-level symbol `sym_node` of
/// the library `root` parsed from `content`, without the keys that name the
/// library: its name, pins (a derived symbol's are its root's), properties,
/// attributes, graphics and the library's revision. `derive_symbol` answers
/// with it too, so both report a symbol the same way (#834).
pub(crate) fn symbol_info(
    content: &str,
    root: &SexpNode,
    sym_node: &SexpNode,
    sym_name: &str,
) -> serde_json::Value {
    // Every pin, each with its unit and body style; a derived symbol shows its
    // root's pins, as KiCad does (#712).
    let symbol_pins = resolve_symbol_pins(root, sym_node);
    let pins: Vec<serde_json::Value> = symbol_pins
        .iter()
        .map(|pin| {
            let (px, py) = pin.position();
            json!({
                "number": pin.number(),
                "name": pin.name(),
                "type": pin.node.get(1).and_then(|n| n.as_str()).unwrap_or(""),
                "unit": pin.unit,
                "body_style": pin.body_style,
                "x": px,
                "y": py
            })
        })
        .collect();
    let mut warnings = duplicate_pin_warnings(&symbol_pins);

    // Properties are direct children of the top-level symbol. A private
    // field is written `(property private "NAME" "VALUE" …)`, and KiCad
    // reads the name after that keyword (`SCH_IO_KICAD_SEXPR_PARSER::parseProperty`,
    // `eeschema/sch_io/kicad_sexpr/sch_io_kicad_sexpr_parser.cpp`), as
    // `symbol_fields::symbol_properties` does (#1295).
    let mut properties = serde_json::Map::new();
    for prop in sym_node.find_all("property") {
        let private = matches!(prop.get(1), Some(SexpNode::Atom(atom)) if atom == "private");
        let name = 1 + usize::from(private);
        if let (Some(key), Some(val)) = (
            prop.get(name).and_then(|n| n.as_str()),
            prop.get(name + 1).and_then(|n| n.as_str()),
        ) {
            properties.insert(key.to_string(), json!(val));
        }
    }

    // The attributes a placement takes (#1081): a root symbol's own; a derived
    // symbol's from its immediate parent, root or derived, each one the parent
    // omits at its default (#1088). KiCad reads these tokens on any library
    // symbol (`SCH_IO_KICAD_SEXPR_PARSER::parseLibSymbol`) and `LIB_SYMBOL::Flatten`
    // takes them from the immediate parent; KiCad writes them for root symbols
    // only, so a derived parent carries them only in a hand-edited or generated
    // library.
    let parent = sym_node.find_str("extends");
    let attribute_source = match parent {
        None => Some(sym_node),
        Some(parent) => root.find_all("symbol").into_iter().find(|s| {
            s.get(1)
                .and_then(|n| n.as_str())
                .is_some_and(|name| same_symbol(name, parent))
        }),
    };
    let mut attributes = serde_json::Map::new();
    for (flag, default) in crate::tools::symbol_fields::SYMBOL_FLAGS {
        let value = attribute_source
            .and_then(|node| node.find(flag))
            .and_then(|node| node.get(1))
            .and_then(|value| value.as_str())
            .map_or(default, |value| value == "yes");
        attributes.insert(flag.to_string(), json!(value));
    }

    let mut answer = json!({});
    answer["name"] = json!(sym_name);
    answer["pin_count"] = json!(kicad_pin_count(&symbol_pins));
    answer["pins"] = json!(pins);
    answer["properties"] = json!(properties);
    answer["attributes"] = json!(attributes);
    if parent.is_some() {
        answer["attributes_from"] = json!(attribute_source.and(parent));
    }
    // The drawing, item by item, and the revision set_symbol_graphics takes
    // to name one of them (#867).
    let (revision, graphics) = crate::tools::symbol_graphics::listed_graphics(content, sym_name);
    answer["revision"] = json!(revision);
    match graphics {
        Ok(graphics) => answer["graphics"] = json!(graphics),
        Err(reason) => warnings.push(format!("the symbol's graphics are not listed: {reason}")),
    }
    if !warnings.is_empty() {
        answer["warnings"] = json!(warnings);
    }
    answer
}
