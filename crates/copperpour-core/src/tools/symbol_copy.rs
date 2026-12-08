//! `copy_symbol`: copy a library symbol, drawing included, into a `.kicad_sym`
//! library under a new name, as KiCad 10.0.8's symbol editor does with Save
//! As (#835).
//!
//! `SYMBOL_EDIT_FRAME::saveSymbolCopyAs` and `SYMBOL_SAVE_AS_HANDLER::DoSave`
//! (`eeschema/symbol_editor/symbol_editor.cpp`), by default as the dialog's
//! default of not flattening:
//!
//! - **Flatten** (`flatten: true`): a derived symbol becomes one root symbol,
//!   as `LIB_SYMBOL::Flatten` makes it (see [`flattened`]); nothing else of
//!   the chain is copied, in either library.
//! - **Same library:** a derived symbol keeps its parent.
//! - **Another library:** a derived symbol's parent chain is copied along,
//!   from the root down, each copy under its own name and derived from the
//!   copy before. KiCad overwrites or renames a name the target already has;
//!   this tool refuses it, as `rename_symbol` refuses a taken name.
//! - **Name:** the copy takes the new name (`LIB_SYMBOL::SetName`), and its
//!   unit blocks with it (`<name>_<unit>_<body style>`).
//! - **Value:** when the symbol's Value equals its name
//!   (`valueFollowsName`), every copy's Value becomes that copy's name.
//!
//! Each copy is written where KiCad's save puts it: by inheritance depth, then
//! by name (`SCH_IO_KICAD_SEXPR_LIB_CACHE::Save`).
//!
//! A target library that does not exist yet is created, as `create_symbol`
//! creates one, in the source library's format version (see [`new_library`]).

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::footprint_metadata::quote_string;
use crate::tools::symbol_derive::{depth, entries, flag, indent_at, insert_in_save_order, Entry};
use crate::tools::symbol_fields::{
    create_checked_readback, header, parse_mandatory_fields, parse_symbol_fields,
    prepare_symbol_fields, symbol_fields_mismatch, symbol_properties, uncertain,
    write_checked_readback,
};
use crate::tools::{invalid_arg, ToolContext, ToolDef};
use copperpour_sexp::writer::find_direct_child_blocks;
use copperpour_sexp::SexpError;
use serde_json::json;
use std::borrow::Cow;
use std::path::{Path, PathBuf};

const OPERATION: &str = "copy_symbol";

pub(crate) fn tool() -> ToolDef {
    tool!(
        "copy_symbol",
        "Copy a library symbol, drawing, units and pins included, into a .kicad_sym library \
         under a new name, as KiCad's symbol editor Save As does. The source is a lib_id \
         resolved through the symbol library tables (KiCad's stock libraries included), or \
         library_path + symbol_name. The copy's unit blocks take the new name, and its Value \
         too when the Value equals the source's name. A derived symbol keeps its parent in \
         the same library; into another library its parent chain is copied along under the \
         parents' own names, as KiCad does without flattening. With flatten: true, a derived \
         symbol is written as one root symbol, as KiCad's Save As with Flatten writes it: the \
         root's drawing with the fields, keywords and footprint filters the chain sets. These \
         field arguments of set_symbol_properties are applied to the copy: reference_prefix, \
         value, footprint, datasheet, description, keywords, fp_filters and fields. Refuses a \
         name the target \
         library already has, for the copy or a parent, a source or parent name the library \
         defines twice, a broken parent chain, a source or target that is not a regular \
         file, and a symbolic link as target; written where \
         KiCad would save it. \
         A target library that does not exist is created (created_library: true), in the \
         source library's format version; it is not added to a library table \
         (register_symbol_library does that). Answers with the copy as get_symbol_info \
         reports it.",
        json!({
            "type": "object",
            "properties": {
                "lib_id": { "type": "string", "description": "Source as Library:Symbol, e.g. 'Device:Q_NMOS_GSD'; or give library_path + symbol_name" },
                "library_path": { "type": "string", "description": "Source .kicad_sym library file, with symbol_name" },
                "symbol_name": { "type": "string", "description": "Source symbol in library_path" },
                "project_dir": { "type": "string", "description": "Project whose sym-lib-table resolves lib_id; defaults to the server's project" },
                "target_library_path": { "type": "string", "description": "The .kicad_sym library to copy into; it may be the source library. Created, with missing folders, when it does not exist" },
                "name": { "type": "string", "description": "The copy's name, without spaces at either end" },
                "flatten": { "type": "boolean", "description": "Write a derived symbol as one root symbol without its parents, as KiCad's Save As with Flatten does (default false: keep or copy the parent chain)" },
                "reference_prefix": { "type": "string", "description": "Reference prefix such as 'U' (the Reference field), as set_symbol_properties takes it" },
                "value": { "type": "string", "description": "The Value field; set after the copy, so it wins over the copied Value and the Value that follows the name" },
                "footprint": { "type": "string" },
                "datasheet": { "type": "string", "description": "The Datasheet field ('~' is written empty)" },
                "description": { "type": "string" },
                "keywords": { "type": "string" },
                "fp_filters": { "type": "array", "items": { "type": "string" } },
                "fields": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Custom fields to set on the copy, by name"
                }
            },
            "required": ["target_library_path", "name"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_copy_symbol(args, ctx).await }
    )
}

/// One symbol to write: its block as in the source (or flattened), the name
/// that block carries, the name it is written under, and its parent.
struct Item {
    block: String,
    source_name: String,
    name: String,
    parent: Option<String>,
}

/// Where the source symbol is: its library file, its name, the argument a
/// miss is reported against, and the argument that names the file.
struct Source {
    path: PathBuf,
    symbol: String,
    field: &'static str,
    path_field: &'static str,
}

fn source_of(args: &serde_json::Value, ctx: &ToolContext) -> Result<Source, CallToolResult> {
    // Checked here too, not only by the served schema: a malformed directory
    // must not fall back to the server's project, and a malformed selector
    // must not count as absent and leave the other source to be copied.
    let read = |key| super::sch_annotate::opt_string(args, key);
    let project_dir = read("project_dir")?;
    let (lib_id, library, symbol) = (read("lib_id")?, read("library_path")?, read("symbol_name")?);
    match (lib_id.as_deref(), library.as_deref(), symbol.as_deref()) {
        (Some(lib_id), None, None) => {
            let Some((nick, name)) = lib_id
                .split_once(':')
                .filter(|(nick, name)| !nick.is_empty() && !name.is_empty())
            else {
                return Err(invalid_arg(
                    "lib_id",
                    "must be in 'Library:Symbol' format (e.g. 'Device:R')",
                ));
            };
            let project_dir = project_dir
                .map(PathBuf::from)
                .or_else(|| ctx.config.project_dir.clone());
            let path = super::library::resolve_symbol_lib_path(nick, name, project_dir.as_deref())
                .ok_or_else(|| {
                    invalid_arg(
                        "lib_id",
                        &format!(
                            "no library '{nick}' in the project or global sym-lib-table, nor in \
                             the installed KiCad symbol libraries"
                        ),
                    )
                })?;
            Ok(Source {
                path,
                symbol: name.to_string(),
                field: "lib_id",
                path_field: "lib_id",
            })
        }
        (None, Some(library), Some(symbol)) => Ok(Source {
            path: PathBuf::from(library),
            symbol: symbol.to_string(),
            field: "symbol_name",
            path_field: "library_path",
        }),
        _ => Err(invalid_arg(
            "lib_id",
            "give either lib_id, or library_path together with symbol_name",
        )),
    }
}

/// The library's text. Only a `.kicad_sym` regular file is read, a symbolic
/// link to one included: reading a FIFO would wait for a writer, and a
/// directory has no text; either, like another extension, is refused against
/// `field`.
fn read_library(path: &Path, field: &str) -> Result<Result<String, CallToolResult>, SexpError> {
    if !is_kicad_sym(path) {
        let reason = format!("'{}' does not end in .kicad_sym", path.display());
        return Ok(Err(invalid_arg(field, &reason)));
    }
    if std::fs::metadata(path).is_ok_and(|metadata| !metadata.is_file()) {
        let reason = format!("'{}' is not a regular file", path.display());
        return Ok(Err(invalid_arg(field, &reason)));
    }
    match copperpour_sexp::read_consistent(path) {
        Ok(source) => {
            if !one_library(&source) {
                return Ok(Err(malformed(
                    path,
                    "it is not one (kicad_symbol_lib ...) expression with nothing after it",
                )));
            }
            if let Some(reason) = header_problem(&source) {
                return Ok(Err(malformed(path, &reason)));
            }
            Ok(Ok(source))
        }
        Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::file_not_found(path),
                format!("Symbol library not found: {}", path.display()),
            )))
        }
        Err(error) => Err(error),
    }
}

/// Whether `path` names a `.kicad_sym` file, the only source or target a copy
/// takes.
fn is_kicad_sym(path: &Path) -> bool {
    path.extension().and_then(|extension| extension.to_str()) == Some("kicad_sym")
}

/// A symbol name as KiCad reads it: `{slash}` is '/' in a symbol's name and in
/// its `(extends …)` (`SCH_IO_KICAD_SEXPR_PARSER::parseLibSymbol`,
/// `eeschema/sch_io/kicad_sexpr/sch_io_kicad_sexpr_parser.cpp`), so both
/// spellings name one symbol.
fn kicad_name(name: &str) -> Cow<'_, str> {
    if name.contains("{slash}") {
        Cow::Owned(name.replace("{slash}", "/"))
    } else {
        Cow::Borrowed(name)
    }
}

/// Whether KiCad reads the names `a` and `b` as one symbol.
fn same_symbol(a: &str, b: &str) -> bool {
    kicad_name(a) == kicad_name(b)
}

/// Whether `text` is one `(kicad_symbol_lib …)` expression and nothing else:
/// the parser wraps any further top-level input with it in a list, and
/// `entries` would see only the first root's symbols. That list starts with
/// the atom `kicad_symbol_lib` when a bare one comes first, so the text must
/// open a list itself.
fn one_library(text: &str) -> bool {
    text.trim_start().starts_with('(')
        && copperpour_sexp::parse_sexp(text).is_ok_and(|root| {
            root.get(0).and_then(|head| head.as_str()) == Some("kicad_symbol_lib")
        })
}

/// Why the header of the library `text`, one `(kicad_symbol_lib …)`
/// expression, is not one KiCad reads, or `None` when it is. KiCad reads the
/// root's first item as `(version N)`, one number and then `)`, and refuses a
/// `version` anywhere after it (`SCH_IO_KICAD_SEXPR_PARSER::ParseLib` and
/// `parseHeader`, `eeschema/sch_io/kicad_sexpr/sch_io_kicad_sexpr_parser.cpp`);
/// the number is taken as KiCad writes it, decimal digits.
fn header_problem(text: &str) -> Option<String> {
    use copperpour_sexp::SexpNode::{Atom, List};
    let root = copperpour_sexp::parse_sexp(text).ok()?;
    let items = root
        .children()
        .and_then(|root| root.get(1..))
        .unwrap_or_default();
    let header = match items.first() {
        Some(List(header)) if matches!(header.first(), Some(Atom(head)) if head == "version") => {
            header
        }
        _ => return Some("its first item is not its format version, (version N)".to_string()),
    };
    if !matches!(header.as_slice(), [_, Atom(number)]
        if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Some("its format version is not one number, (version N)".to_string());
    }
    if items[1..].iter().any(|item| item.head() == Some("version")) {
        return Some("it states its format version more than once".to_string());
    }
    None
}

/// A source or target library whose structure the copy cannot take: an
/// expected refusal (`malformed_file`), not a fault of Copperpour's, so no
/// issue report is captured for it.
fn malformed(path: &Path, reason: &str) -> CallToolResult {
    super::malformed_file_refusal(path, "Cannot copy with symbol library", reason.to_string())
}

/// A copy that well-formed libraries do not allow as asked (`plan_blocked`),
/// such as libraries of two format versions or what flattening cannot carry:
/// expected too, so no issue report is captured for it.
fn blocked(path: &Path, reason: &str) -> CallToolResult {
    let reason = format!("'{}': {reason}", path.display());
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: OPERATION.to_string(),
            reasons: vec![reason.clone()],
        },
        format!("{OPERATION} wrote nothing: {reason}"),
    )
}

/// Whether `block` is a root symbol, or a derived one whose one `(extends …)`
/// names exactly one parent. KiCad's parser reads a parent name and then
/// needs the closing parenthesis (`SCH_IO_KICAD_SEXPR_PARSER::parseLibSymbol`,
/// `T_extends`), so it does not load a library with `(extends)` or two names;
/// a second clause would replace the first parent there, while `entries`
/// reads the first.
fn extends_names_one_parent(block: &str) -> bool {
    copperpour_sexp::parse_sexp(block).is_ok_and(|node| {
        let clauses = node.find_all("extends");
        clauses.len() <= 1
            && clauses.iter().all(|clause| {
                clause
                    .children()
                    .is_some_and(|items| items.len() == 2 && items[1].as_str().is_some())
            })
    })
}

/// The target library's text, or `None` when there is no file at `path` yet
/// and the copy creates it; refusals as [`read_library`]'s. Only a regular
/// file is a target. A symbolic link is refused: the replacing rename would
/// put the copy in place of the link and leave the library it names
/// unchanged.
fn read_target(path: &Path) -> Result<Result<Option<String>, CallToolResult>, SexpError> {
    let kicad_sym = is_kicad_sym(path);
    match std::fs::symlink_metadata(path) {
        Err(error) if kicad_sym && error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Ok(None));
        }
        Ok(metadata) if !metadata.is_file() => {
            let shown = path.display().to_string();
            let reason = if metadata.file_type().is_symlink() {
                "use the actual file path, not a symbolic link"
            } else {
                "it is not a regular file"
            };
            return Ok(Err(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidWriteTarget {
                    path: shown.clone(),
                    reason: reason.to_string(),
                },
                format!("{OPERATION} wrote nothing to '{shown}': {reason}."),
            )));
        }
        _ => {}
    }
    read_library(path, "target_library_path").map(|read| read.map(Some))
}

/// The one top-level symbol of `library` named `name` as KiCad reads names
/// ([`same_symbol`]), or `None`; a name defined more than once, also in two
/// spellings, is refused, as `symbol_block` refuses it, since Copperpour
/// cannot tell which one is meant.
fn the_entry<'a>(
    library: &'a [Entry],
    name: &str,
    path: &Path,
) -> Result<Option<&'a Entry>, CallToolResult> {
    let mut found = library
        .iter()
        .filter(|entry| same_symbol(&entry.name, name));
    let first = found.next();
    let more = found.count();
    if more == 0 {
        return Ok(first);
    }
    Err(CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::AmbiguousTarget {
            target: name.to_string(),
            candidates: library
                .iter()
                .filter(|entry| same_symbol(&entry.name, name))
                .map(|entry| format!("byte offset {}", entry.block.0))
                .collect(),
        },
        format!(
            "The library '{}' defines {} symbols named '{name}'; Copperpour cannot tell which \
             one to copy. Remove the duplicates first.",
            path.display(),
            more + 1
        ),
    ))
}

/// A new library's text before the copy: the header `create_symbol` writes,
/// in the source library's format version, so the copied blocks are read as
/// they were written (`upgrade_library` brings an older one to KiCad 10's).
fn new_library(source: &str) -> String {
    let version = version(source)
        .map(|version| format!("\t(version {version})\n"))
        .unwrap_or_default();
    format!(
        "(kicad_symbol_lib\n{version}\t(generator \"copperpour\")\n\t(generator_version \"10.0\")\n)\n"
    )
}

/// The library's file format version, `(version …)`.
fn version(source: &str) -> Option<String> {
    let node = copperpour_sexp::parse_sexp(source).ok()?;
    node.find_str("version").map(str::to_string)
}

/// Whether a field named `name` is KiCad's mandatory field `canonical`, which
/// KiCad reads in any case (`SCH_IO_KICAD_SEXPR_PARSER::parseProperty`,
/// `eeschema/sch_io/kicad_sexpr/sch_io_kicad_sexpr_parser.cpp`).
fn is_field(name: &str, canonical: &str) -> bool {
    name.eq_ignore_ascii_case(canonical)
}

/// `block` with its Value field's text set to `text`: also a private one, or
/// one named in another case, as `value_of` reads it.
fn with_value(block: &str, text: &str) -> Result<String, String> {
    let properties = symbol_properties(block, 0, block.len())?;
    let Some(value) = properties
        .iter()
        .find(|property| is_field(&property.name, "Value"))
    else {
        return Ok(block.to_string());
    };
    Ok(format!(
        "{}{}{}",
        &block[..value.value_span.0],
        quote_string(text),
        &block[value.value_span.1..]
    ))
}

/// The Value field's text of `block`, as `symbol_properties` reads it: also
/// of a private field, `(property private "Value" "…" …)`, whose third item
/// is its name, not its text; and of one named in another case, as `value`.
fn value_of(block: &str) -> Option<String> {
    symbol_properties(block, 0, block.len())
        .ok()?
        .into_iter()
        .find(|property| is_field(&property.name, "Value"))
        .map(|property| property.value)
}

/// KiCad's mandatory fields (`MANDATORY_FIELDS`, `include/template_fieldnames.h`).
const MANDATORY: [&str; 5] = [
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
];
/// The ordinal of a symbol's first custom field (`LIB_SYMBOL::GetNextFieldOrdinal`).
const FIRST_ORDINAL: usize = 42;
/// The attributes a derived symbol holds in memory, which are not in its file
/// block: the `LIB_SYMBOL` constructor's (nothing excluded).
const DEFAULT_ATTRIBUTES: [(&str, &str); 4] = [
    ("exclude_from_sim", "no"),
    ("in_bom", "yes"),
    ("on_board", "yes"),
    ("in_pos_files", "yes"),
];

/// A custom field of one symbol in a chain, with what KiCad orders it by.
struct CustomField<'a> {
    name: String,
    text: String,
    ordinal: usize,
    /// `GetLibPosition()` in internal units: x, and y pointing down.
    position: (i64, i64),
    block: &'a str,
}

/// One symbol's fields, sorted the way `LIB_SYMBOL::Flatten` reads them.
struct ChainFields<'a> {
    mandatory: Vec<(&'static str, String, Cow<'a, str>)>,
    custom: Vec<CustomField<'a>>,
    keywords: Option<(String, &'a str)>,
    filters: Option<(String, &'a str)>,
    locked: Option<&'a str>,
}

fn chain_fields<'a>(block: &'a str, name: &str) -> Result<ChainFields<'a>, String> {
    let properties =
        symbol_properties(block, 0, block.len()).map_err(|reason| format!("'{name}': {reason}"))?;
    let mut fields = ChainFields {
        mandatory: Vec::new(),
        custom: Vec::new(),
        keywords: None,
        filters: None,
        locked: None,
    };
    for property in &properties {
        let text = &block[property.block.0..property.block.1];
        let value = property.value.clone();
        if let Some(canonical) = MANDATORY
            .iter()
            .find(|field| is_field(&property.name, field))
        {
            // KiCad reads a mandatory field's name in any case, the later of
            // two winning; a flattened symbol is refused that choice.
            if fields.mandatory.iter().any(|(name, ..)| name == canonical) {
                let first = properties
                    .iter()
                    .find(|earlier| is_field(&earlier.name, canonical))
                    .map_or(*canonical, |earlier| earlier.name.as_str());
                return Err(format!(
                    "'{name}' has two {canonical} fields, '{first}' and '{}', which KiCad reads \
                     as one",
                    property.name
                ));
            }
            // KiCad writes the canonical name (`SCH_IO_KICAD_SEXPR_LIB_CACHE::saveField`).
            let text = if property.name == *canonical {
                Cow::Borrowed(text)
            } else {
                let (start, end) = property.name_span;
                Cow::Owned(format!(
                    "{}{}{}",
                    &block[property.block.0..start],
                    quote_string(canonical),
                    &block[end..property.block.1]
                ))
            };
            fields.mandatory.push((*canonical, value, text));
            continue;
        }
        match property.name.as_str() {
            "ki_keywords" => fields.keywords = Some((value, text)),
            "ki_fp_filters" => fields.filters = Some((value, text)),
            "ki_locked" => fields.locked = Some(text),
            "ki_description" => {
                return Err(format!(
                    "'{name}' keeps its description as a KiCad 6/7 library does; upgrade the \
                     library to KiCad 10's format (upgrade_library) and retry"
                ))
            }
            _ => {
                let node = copperpour_sexp::parse_sexp(text)
                    .map_err(|_| format!("'{name}': field '{}' does not parse", property.name))?;
                let at = node.find("at").ok_or_else(|| {
                    format!("'{name}': field '{}' has no position", property.name)
                })?;
                let coordinate = |index: usize| -> Result<i64, String> {
                    let mm = at
                        .get(index)
                        .and_then(|value| value.as_str())
                        .and_then(|value| value.parse::<f64>().ok())
                        .ok_or_else(|| {
                            format!("'{name}': field '{}' has no position", property.name)
                        })?;
                    // Schematic internal units: 100 nm (`schIUScale`), which
                    // KiCad holds in an `int` (`VECTOR2I`).
                    let units = (mm * 10_000.0).round();
                    if !units.is_finite() || units.abs() > f64::from(i32::MAX) {
                        return Err(format!(
                            "'{name}': field '{}' has a position KiCad cannot hold ({mm} mm)",
                            property.name
                        ));
                    }
                    Ok(units as i64)
                };
                fields.custom.push(CustomField {
                    name: property.name.clone(),
                    text: value,
                    ordinal: FIRST_ORDINAL + fields.custom.len(),
                    // The file's y points up; KiCad negates it on load.
                    position: (coordinate(1)?, -coordinate(2)?),
                    block: text,
                });
            }
        }
    }
    Ok(fields)
}

/// The root symbol KiCad 10.0.8's Save As writes with "Flatten" ticked
/// (`LIB_SYMBOL::Flatten`, `eeschema/lib_symbol.cpp`), from `chain` (root first,
/// the copied symbol last) of `source`, still under the root's name:
///
/// - the root's drawing, units, pins and attributes;
/// - down the chain, each mandatory field with text replaces the one above
///   it, each custom field replaces the one of its name or is added, and
///   non-empty keywords and footprint filters replace those above;
/// - the attributes come from the copied symbol's parent, so below a derived
///   parent they are a derived symbol's in-memory defaults;
/// - custom fields are written in ordinal order (each symbol's custom fields
///   count from 42 in file order), ties in KiCad's item order: text, then x,
///   then y, then name (`SCH_FIELD::operator<`, `LIB_SYMBOL::GetFields`). That
///   is KiCad's own output while its sort is stable: up to 30 or 32 fields on
///   macOS and Windows, 16 on Linux, where more fields reorder ties.
///
/// `empty` tells whether a mandatory field's text counts as empty, which in
/// libraries older than KiCad 10 includes `~`.
fn flattened(
    source: &str,
    chain: &[&Entry],
    empty: impl Fn(&str) -> bool,
) -> Result<String, String> {
    let root = chain[0];
    let root_block = &source[root.block.0..root.block.1];
    let mut levels = Vec::with_capacity(chain.len());
    for entry in chain {
        let block = &source[entry.block.0..entry.block.1];
        if entry.parent.is_some() {
            for (start, _) in find_direct_child_blocks(block, "symbol") {
                match header(block, start).map(|(head, _)| head) {
                    Some("extends" | "property" | "embedded_fonts") => {}
                    Some("embedded_files") => {
                        return Err(format!(
                            "'{}' has embedded files of its own; copy it without flatten",
                            entry.name
                        ))
                    }
                    Some(head) => {
                        return Err(format!(
                            "'{}' holds ({head} …), which KiCad does not write in a derived \
                             symbol",
                            entry.name
                        ))
                    }
                    None => {}
                }
            }
        }
        levels.push(chain_fields(block, &entry.name)?);
    }

    let mut mandatory: Vec<&str> = Vec::new();
    for field in MANDATORY {
        let Some((_, _, text)) = levels[0].mandatory.iter().find(|(name, ..)| *name == field)
        else {
            return Err(format!(
                "'{}' has no {field} field, as KiCad 10 writes every symbol; upgrade the \
                 library (upgrade_library) and retry",
                root.name
            ));
        };
        let chosen = levels[1..]
            .iter()
            .filter_map(|level| level.mandatory.iter().find(|(name, ..)| *name == field))
            .filter(|(_, value, _)| !empty(value))
            .map(|(_, _, text)| text.as_ref())
            .last()
            .unwrap_or(text.as_ref());
        mandatory.push(chosen);
    }
    let mut custom: Vec<&CustomField> = levels[0].custom.iter().collect();
    for level in &levels[1..] {
        for field in &level.custom {
            custom.retain(|kept| kept.name != field.name);
            custom.push(field);
        }
    }
    custom.sort_by(|a, b| {
        (a.ordinal, &a.text, a.position, &a.name).cmp(&(b.ordinal, &b.text, b.position, &b.name))
    });
    // The last non-empty one down the chain (`m_keyWords`, `m_fpFilters`).
    fn last_set<'a>(
        set: impl Iterator<Item = &'a Option<(String, &'a str)>>,
        empty: impl Fn(&str) -> bool,
    ) -> Option<&'a str> {
        set.flatten()
            .filter(|(value, _)| !empty(value))
            .map(|(_, text)| *text)
            .last()
    }
    // KiCad keeps the keywords as one string, and splits the footprint
    // filters at spaces, tabs and line breaks (`parseProperty`,
    // `ki_fp_filters`): filters of only those are none, and the parent's stay.
    let no_filters = |value: &str| value.split([' ', '\t', '\r', '\n']).all(str::is_empty);
    let properties: Vec<&str> = mandatory
        .into_iter()
        .chain(custom.iter().map(|field| field.block))
        .chain(levels[0].locked)
        .chain(last_set(
            levels.iter().map(|level| &level.keywords),
            str::is_empty,
        ))
        .chain(last_set(
            levels.iter().map(|level| &level.filters),
            no_filters,
        ))
        .collect();

    // The root's block with its properties replaced, where its first one was.
    let children = find_direct_child_blocks(root_block, "symbol");
    let mut out = String::with_capacity(root_block.len());
    let mut at = 0;
    let mut placed = false;
    for (start, end) in children {
        let head = header(root_block, start).map(|(head, _)| head);
        let replacement = match head {
            Some("property") if placed => String::new(),
            Some("property") => {
                placed = true;
                properties.join(" ")
            }
            Some(attribute) if chain.len() > 2 => match DEFAULT_ATTRIBUTES
                .iter()
                .find(|(name, _)| *name == attribute)
            {
                Some((name, value)) => format!("({name} {value})"),
                None => continue,
            },
            _ => continue,
        };
        out.push_str(&root_block[at..start]);
        out.push_str(&replacement);
        at = end;
    }
    out.push_str(&root_block[at..]);
    Ok(out)
}

/// `block` laid out as KiCad writes a library symbol, its lines after the
/// first indented by `indent` (the target's top-level indent).
fn laid_out(block: &str, indent: &str, newline: &str) -> String {
    copperpour_sexp::prettify(block)
        .trim_end()
        .lines()
        .enumerate()
        .map(|(index, line)| {
            if index == 0 || line.is_empty() {
                line.to_string()
            } else {
                format!("{indent}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join(newline)
}

/// Why `written` does not hold the copy as `planned` holds it, or `None` when
/// it does: one library root in the planned format version, by which the
/// blocks are read and which heads it as KiCad reads a header
/// (`header_problem`), and each symbol the copy writes present once, extending
/// what it should, its parent chain one symbol at each step up to a root,
/// without a loop and each the planned block, and its block (pins, drawing
/// and fields) the planned one. Other symbols may have changed. Asked of the planned text before the write
/// and of the file after it; after the write, a second symbol of a written
/// name leaves the outcome uncertain, as any mismatch does.
fn copy_mismatch(written: &str, planned: &str, items: &[Item]) -> Option<String> {
    if !one_library(written) {
        return Some("it is not one (kicad_symbol_lib ...) expression".to_string());
    }
    if let Some(reason) = header_problem(written) {
        return Some(reason);
    }
    let (found, wanted) = (version(written), version(planned));
    if found != wanted {
        return Some(format!(
            "its format version is {}, not {}",
            found.as_deref().unwrap_or("none"),
            wanted.as_deref().unwrap_or("none")
        ));
    }
    let now = entries(written);
    let wanted = entries(planned);
    for item in items {
        let mut named = now
            .iter()
            .filter(|found| same_symbol(&found.name, &item.name));
        let Some(found) = named.next() else {
            return Some(format!("symbol '{}' is not in the library", item.name));
        };
        if named.next().is_some() {
            return Some(format!(
                "the library defines symbol '{}' more than once",
                item.name
            ));
        }
        if found.parent != item.parent {
            return Some(format!(
                "symbol '{}' does not extend '{}'",
                item.name,
                item.parent.as_deref().unwrap_or("nothing")
            ));
        }
        // Its parent chain must still resolve, one symbol at each step and no
        // loop, also where the copy kept it and did not write it (a copy
        // within one library), as KiCad resolves it on load.
        let mut seen = vec![item.name.as_str()];
        let mut chain: Vec<&Entry> = Vec::new();
        let mut next = item.parent.as_deref();
        while let Some(parent) = next {
            if seen.contains(&parent) {
                return Some(format!(
                    "symbol '{}' inherits through a loop: {} -> {parent}",
                    item.name,
                    seen.join(" -> ")
                ));
            }
            let relation = if seen.len() == 1 {
                "extends"
            } else {
                "inherits from"
            };
            let defined: Vec<&Entry> = now
                .iter()
                .filter(|entry| same_symbol(&entry.name, parent))
                .collect();
            let [entry] = defined.as_slice() else {
                return Some(format!(
                    "symbol '{}' {relation} '{parent}', which the library defines {} times, \
                     not once",
                    item.name,
                    defined.len()
                ));
            };
            seen.push(parent);
            chain.push(entry);
            next = entry.parent.as_deref();
        }
        // Each ancestor is the planned block too, its pins, drawing, fields
        // and parent: the copy is drawn with the root's pins and drawing, and
        // the answer reports them.
        for (step, entry) in chain.iter().enumerate() {
            let kept = wanted
                .iter()
                .find(|planned_entry| planned_entry.name == entry.name)
                .map(|planned_entry| &planned[planned_entry.block.0..planned_entry.block.1]);
            if kept != Some(&written[entry.block.0..entry.block.1]) {
                let relation = if step == 0 {
                    "extends"
                } else {
                    "inherits from"
                };
                return Some(format!(
                    "symbol '{}', which '{}' {relation}, is not the planned block: its \
                     pins, drawing, fields or parent differ",
                    entry.name, item.name
                ));
            }
        }
        let block = wanted
            .iter()
            .find(|entry| entry.name == item.name)
            .map(|entry| &planned[entry.block.0..entry.block.1]);
        if block != Some(&written[found.block.0..found.block.1]) {
            return Some(format!(
                "symbol '{}' is not the block that was written: its pins, drawing or fields \
                 differ",
                item.name
            ));
        }
    }
    None
}

async fn handle_copy_symbol(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let source_at = match source_of(args, ctx) {
        Ok(source) => source,
        Err(error) => return Ok(error),
    };
    let target_path = super::get_path(args, "target_library_path")?;
    let requested = match super::require_str(args, "name") {
        Ok(name) => name.to_string(),
        Err(error) => return Ok(error),
    };
    let name = match super::symbol_rename::stored_name(&requested) {
        Ok(name) => name,
        Err(reason) => return Ok(invalid_arg("name", &reason)),
    };
    let mut fields = match parse_symbol_fields(args) {
        Ok(fields) => fields,
        Err(error) => return Ok(error),
    };
    if let Err(error) = parse_mandatory_fields(args, &mut fields) {
        return Ok(error);
    }
    let flatten = match flag(args, "flatten") {
        Ok(flatten) => flatten,
        Err(error) => return Ok(error),
    };

    let existing = match read_target(&target_path)? {
        Ok(existing) => existing,
        Err(error) => return Ok(error),
    };
    let same_library = match (
        std::fs::canonicalize(&source_at.path),
        std::fs::canonicalize(&target_path),
    ) {
        (Ok(source), Ok(target)) => source == target,
        _ => false,
    };
    // A source that is the target is read once, as the target; it is still
    // held to a source's extension, also when it links to the target.
    let source = match (same_library, &existing) {
        (true, Some(target)) if is_kicad_sym(&source_at.path) => target.clone(),
        _ => match read_library(&source_at.path, source_at.path_field)? {
            Ok(source) => source,
            Err(error) => return Ok(error),
        },
    };
    let target = existing.clone().unwrap_or_else(|| new_library(&source));
    let library = entries(&source);
    let leaf = match the_entry(&library, &source_at.symbol, &source_at.path) {
        Ok(leaf) => leaf,
        Err(refusal) => return Ok(refusal),
    };
    let Some(leaf) = leaf else {
        return Ok(invalid_arg(
            source_at.field,
            &format!(
                "no symbol '{}' in {}",
                source_at.symbol,
                source_at.path.display()
            ),
        ));
    };
    if !same_library && version(&source) != version(&target) {
        return Ok(blocked(
            &target_path,
            &format!(
                "its format version ({}) is not the source library's ({}); upgrade the older \
                 one to KiCad 10's format (upgrade_library) and retry",
                version(&target).unwrap_or_else(|| "none".to_string()),
                version(&source).unwrap_or_else(|| "none".to_string()),
            ),
        ));
    }

    // The parent chain, from the copied symbol up. It is checked for every
    // copy, also one that keeps its parent in the same library: a copy of a
    // symbol whose parent is missing could otherwise take that parent's name
    // and extend itself. A malformed `(extends …)` reads as no parent, so it
    // is refused before `Entry::parent` decides what is a root.
    let malformed_extends = |entry: &Entry| {
        (!extends_names_one_parent(&source[entry.block.0..entry.block.1])).then(|| {
            malformed(
                &source_at.path,
                &format!(
                    "'{}' has an (extends ...) that does not name exactly one parent symbol, \
                     which KiCad does not load",
                    entry.name
                ),
            )
        })
    };
    if let Some(refusal) = malformed_extends(leaf) {
        return Ok(refusal);
    }
    let flatten = flatten && leaf.parent.is_some();
    let mut chain: Vec<&Entry> = vec![leaf];
    while let Some(parent) = chain.last().and_then(|entry| entry.parent.as_deref()) {
        let found = match the_entry(&library, parent, &source_at.path) {
            Ok(found) => found,
            Err(refusal) => return Ok(refusal),
        };
        let Some(found) = found else {
            return Ok(malformed(
                &source_at.path,
                &format!(
                    "'{}' extends '{parent}', which the library does not have",
                    chain.last().map_or("", |entry| entry.name.as_str())
                ),
            ));
        };
        if chain.iter().any(|entry| entry.name == found.name) {
            return Ok(malformed(
                &source_at.path,
                &format!("'{}' is part of an inheritance cycle", found.name),
            ));
        }
        if let Some(refusal) = malformed_extends(found) {
            return Ok(refusal);
        }
        chain.push(found);
    }
    // Within one library and not flattened, only the copy is written; it
    // keeps its parent (`SYMBOL_SAVE_AS_HANDLER::DoSave`, `sameLib`).
    if same_library && !flatten {
        chain.truncate(1);
    }
    chain.reverse();

    // The symbols to write, from the root down. Flattened, the copy is one
    // root symbol: the chain's root block, which carries the root's name.
    let version_of_source = version(&source);
    let mut items: Vec<Item> = Vec::new();
    if flatten {
        // Before KiCad 10's format, a `~` field was read as empty (`parseProperty`).
        let old_format = version_of_source
            .as_deref()
            .and_then(|version| version.parse::<u32>().ok())
            .is_some_and(|version| version < 20250318);
        let empty = |text: &str| text.is_empty() || (old_format && text == "~");
        match flattened(&source, &chain, empty) {
            Ok(block) => items.push(Item {
                block,
                source_name: chain[0].name.clone(),
                name: name.clone(),
                parent: None,
            }),
            Err(reason) => return Ok(blocked(&source_at.path, &reason)),
        }
    } else {
        for (index, entry) in chain.iter().enumerate() {
            items.push(Item {
                block: source[entry.block.0..entry.block.1].to_string(),
                source_name: entry.name.clone(),
                name: if index + 1 == chain.len() {
                    name.clone()
                } else {
                    entry.name.clone()
                },
                parent: entry.parent.clone(),
            });
        }
    }
    let names: Vec<String> = items.iter().map(|item| item.name.clone()).collect();
    let taken = entries(&target);
    for (index, new_name) in names.iter().enumerate() {
        let is_copy = index + 1 == names.len();
        if taken.iter().any(|entry| same_symbol(&entry.name, new_name))
            || names[..index]
                .iter()
                .any(|earlier| same_symbol(earlier, new_name))
        {
            let reason = if is_copy {
                format!("the target library already has a symbol named '{new_name}'")
            } else {
                format!(
                    "the copy needs its parent '{new_name}' in the target library, which \
                     already has a symbol of that name; copy_symbol does not overwrite one. \
                     To base a new symbol on that one, use derive_symbol in the target library"
                )
            };
            return Ok(invalid_arg("name", &reason));
        }
    }

    // KiCad's `valueFollowsName`: the source's Value equals its name, as
    // KiCad read the name (`{slash}` as '/'; the Value's text is taken as is).
    let leaf_block = &source[leaf.block.0..leaf.block.1];
    let value_follows = value_of(leaf_block).as_deref() == Some(&*kicad_name(&leaf.name));

    let newline = if target.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let indent = taken
        .first()
        .map(|entry| indent_at(&target, entry.block.0).to_string())
        .filter(|indent| !indent.is_empty())
        .unwrap_or_else(|| "\t".to_string());
    let mut text = target.clone();
    for item in &items {
        // Each block's fields must read, also one copied under its own name,
        // which no rename or Value edit reads: the copy is refused as a
        // renamed one would be.
        if let Err(reason) = symbol_properties(&item.block, 0, item.block.len()) {
            return Ok(malformed(
                &source_at.path,
                &format!("'{}': {reason}", item.source_name),
            ));
        }
        let renamed = if item.name == item.source_name {
            Ok((item.block.clone(), None))
        } else {
            super::symbol_rename::renamed_block(&item.block, &item.source_name, &item.name)
        };
        // Save As renames only the symbol (`LIB_SYMBOL::SetName`) and sets the
        // Value only when it followed the copied symbol's name, to the name as
        // KiCad reads it, `A/B` for `A{slash}B` (`symbol_editor.cpp`,
        // `SYMBOL_SAVE_AS_HANDLER`: `GetValueField().SetText( newName )`, and
        // `SaveSymbol` writes field text as it is). `renamed_block`
        // also renames a Value that was the block's old name, which for a
        // flattened copy is the root's name, so that Value is put back.
        let block =
            match renamed.and_then(
                |(block, renamed_value)| match (value_follows, renamed_value) {
                    (true, _) => with_value(&block, &kicad_name(&item.name)),
                    (false, Some((old, _))) => with_value(&block, &old),
                    (false, None) => Ok(block),
                },
            ) {
                Ok(block) => block,
                Err(reason) => {
                    return Ok(malformed(
                        &source_at.path,
                        &format!("'{}': {reason}", item.source_name),
                    ))
                }
            };
        let block = laid_out(&block, &indent, newline);
        let now = entries(&text);
        let key_depth = item
            .parent
            .as_deref()
            .map_or(0, |parent| depth(&now, parent) + 1);
        text = insert_in_save_order(
            &text,
            &now,
            &block,
            (key_depth, item.name.clone()),
            &indent,
            newline,
        );
    }

    let parents: Vec<String> = names[..names.len() - 1].to_vec();
    let parent_of_copy = items.last().and_then(|item| item.parent.clone());
    let with_copy = text;
    let (replacement, changes) = if fields.is_empty() {
        (with_copy.clone(), serde_json::Map::new())
    } else {
        match prepare_symbol_fields(&target_path, &with_copy, &name, &fields) {
            Ok(prepared) => prepared,
            Err(error) => return Ok(error),
        }
    };
    let planned = replacement.clone();
    let check = |written: &str| -> Option<String> {
        copy_mismatch(written, &planned, &items).or_else(|| {
            if fields.is_empty() {
                None
            } else {
                symbol_fields_mismatch(written, &with_copy, &name, &fields)
            }
        })
    };
    let written = match &existing {
        Some(target) => {
            write_checked_readback(&target_path, target, replacement, OPERATION, check)?
        }
        None => {
            if let Some(folder) = target_path.parent() {
                std::fs::create_dir_all(folder)?;
            }
            create_checked_readback(&target_path, replacement, OPERATION, check)?
        }
    };
    let written = match written {
        Ok(written) => written,
        Err(refusal) => return Ok(refusal),
    };

    // The copy as get_symbol_info reports it (#835), as derive_symbol answers:
    // a derived copy's pins and drawing are its root's, its fields its own.
    // It is read off the text the readback checked, so the file is not read
    // again; the library is written by now, so a failure here is uncertain,
    // never a refusal.
    let library = match copperpour_sexp::parse_sexp(&written) {
        Ok(library) => library,
        Err(error) => {
            let reason = format!("its readback could not be parsed: {error}");
            return Ok(uncertain(&target_path, OPERATION, reason));
        }
    };
    let Some(symbol) = library
        .find_all("symbol")
        .into_iter()
        .find(|symbol| symbol.get(1).and_then(|name| name.as_str()) == Some(name.as_str()))
    else {
        let reason = format!("its readback does not hold symbol '{name}'");
        return Ok(uncertain(&target_path, OPERATION, reason));
    };
    let mut body = json!({
        "success": true,
        "source_library_path": source_at.path.display().to_string(),
        "source_symbol": source_at.symbol,
        "target_library_path": target_path.display().to_string(),
        "created_library": existing.is_none(),
        "parent": parent_of_copy,
        "copied_parents": parents,
        "flattened": flatten,
        "changes": changes
    });
    if name != requested {
        body["escaped"] = json!(format!(
            "KiCad stores '{requested}' as '{name}'; use the stored name in a library id"
        ));
    }
    if let (Some(body), serde_json::Value::Object(info)) = (
        body.as_object_mut(),
        crate::tools::library::symbol_info(&written, &library, symbol, &name),
    ) {
        body.extend(info);
    }
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "symbol_copy_tests.rs"]
mod tests;
