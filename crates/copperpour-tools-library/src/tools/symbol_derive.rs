//! `derive_symbol`: add a symbol that extends another in the same `.kicad_sym`
//! library, as KiCad 10.0.8's New Symbol dialog makes one with "Derive from
//! existing symbol" (#834).
//!
//! - **Fields** (`LIB_SYMBOL_LIBRARY_MANAGER::CreateSymbol`,
//!   `eeschema/symbol_editor/lib_symbol_library_manager.cpp`): a copy of each of
//!   the parent's mandatory fields; the Value keeps the parent's text except on
//!   a power symbol, which gets the new name; the Footprint and the Datasheet
//!   are emptied unless kept; the parent's user fields only when transferred,
//!   and then emptied unless their content is kept. Keywords and footprint
//!   filters are not fields there: the new symbol gets the nearest ones up the
//!   parent's chain, as KiCad's save writes a derived symbol's
//!   (`LIB_SYMBOL::GetKeyWords`, `GetFPFilters`, `saveDcmInfoAsFields`).
//! - **File** (`SCH_IO_KICAD_SEXPR_LIB_CACHE::SaveSymbol`): `(symbol "<name>"
//!   (extends "<parent>")`, the fields, `(embedded_fonts no)`; no units, pins
//!   or graphics. Symbols are saved by inheritance depth, then by name
//!   (`SCH_IO_KICAD_SEXPR_LIB_CACHE::Save`), and the new one goes where that
//!   order puts it.

use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::symbol_fields::{
    header, kicad_name, parse_mandatory_fields, parse_symbol_fields, prepare_symbol_fields,
    quoted_as_stored, same_symbol, symbol_block, symbol_fields_mismatch, symbol_properties,
    uncertain, unusable, write_checked_readback,
};
use crate::tools::{ToolContext, ToolDef, invalid_arg};
use copperpour_sexp::SexpError;
use copperpour_sexp::writer::{find_direct_child_blocks, quote_string};
use serde_json::json;

const OPERATION: &str = "derive_symbol";

/// KiCad's mandatory fields, in the order it writes them.
const MANDATORY: [&str; 5] = [
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
];

pub(crate) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "derive_symbol",
        "Add a symbol derived from another symbol of the same .kicad_sym library, as KiCad's \
         New Symbol dialog does with 'Derive from existing symbol': it extends the parent, \
         so it has the parent's drawing, units and pins, and its own fields. The new symbol \
         starts with copies of the parent's mandatory fields: the Value stays the parent's \
         (a power symbol's becomes the new name), the Footprint and Datasheet are empty \
         unless keep_footprint / keep_datasheet, and the parent's user fields come only \
         with transfer_user_fields (empty unless keep_user_field_content). The field \
         arguments set_symbol_properties takes are then applied. Written where KiCad would \
         save it; refuses a name the library already has, reading '{slash}' as '/' as KiCad \
         does, a parent it holds in both spellings, and a parent whose chain of extends \
         loops. Answers with the new symbol as get_symbol_info reports it, the root's pins \
         and drawing included.",
        json!({
            "type": "object",
            "properties": {
                "library_path": { "type": "string", "description": "Path to the .kicad_sym library file" },
                "parent": { "type": "string", "description": "The symbol to derive from, in the same library (it may be derived itself)" },
                "name": { "type": "string", "description": "The new symbol's name, without spaces at either end; as KiCad's New Symbol dialog does, a space inside becomes '_'" },
                "keep_footprint": { "type": "boolean", "default": false },
                "keep_datasheet": { "type": "boolean", "default": false },
                "transfer_user_fields": { "type": "boolean", "default": false },
                "keep_user_field_content": { "type": "boolean", "default": false },
                "reference_prefix": { "type": "string", "description": "Reference prefix such as 'D' (the Reference field), as set_symbol_properties takes it" },
                "value": { "type": "string", "description": "The Value field; set after the dialog's rules, so it wins over the copied Value" },
                "footprint": { "type": "string" },
                "datasheet": { "type": "string", "description": "The Datasheet field ('~' is written empty); set after the dialog's rules, so it wins over keep_datasheet" },
                "description": { "type": "string" },
                "keywords": { "type": "string" },
                "fp_filters": { "type": "array", "items": { "type": "string" } },
                "fields": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Custom fields to set, by name"
                }
            },
            "required": ["library_path", "parent", "name"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_derive_symbol(args, ctx).await }
    )
}

pub(super) fn flag(args: &serde_json::Value, key: &str) -> Result<bool, CallToolResult> {
    match &args[key] {
        serde_json::Value::Null => Ok(false),
        serde_json::Value::Bool(value) => Ok(*value),
        _ => Err(invalid_arg(key, "must be true or false")),
    }
}

/// A top-level symbol of the library: its block, name and parent.
pub(super) struct Entry {
    pub(super) block: (usize, usize),
    pub(super) name: String,
    pub(super) parent: Option<String>,
}

pub(super) fn entries(source: &str) -> Vec<Entry> {
    find_direct_child_blocks(source, "kicad_symbol_lib")
        .into_iter()
        .filter(|&(start, _)| header(source, start).is_some_and(|(head, _)| head == "symbol"))
        .filter_map(|block| {
            let node = copperpour_sexp::parse_sexp(&source[block.0..block.1]).ok()?;
            Some(Entry {
                block,
                name: node.get(1)?.as_str()?.to_string(),
                parent: node.find_str("extends").map(str::to_string),
            })
        })
        .collect()
}

/// The symbol of `entries` that KiCad reads as `name` ([`same_symbol`]), as
/// it links a parent by name; the first one when the library has two.
pub(super) fn named<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    entries.iter().find(|entry| same_symbol(&entry.name, name))
}

/// The one top-level symbol of `library` named `name` as KiCad reads names
/// ([`same_symbol`]), or `None`; a name defined more than once, also in two
/// spellings, is refused, as `symbol_block` refuses it, since Copperpour
/// cannot tell which one to `verb`.
pub(super) fn the_entry<'a>(
    library: &'a [Entry],
    name: &str,
    path: &std::path::Path,
    verb: &str,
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
             one to {verb}. Remove the duplicates first.",
            path.display(),
            more + 1
        ),
    ))
}

/// How many parents `name` has before its root, as KiCad counts it
/// (`LIB_SYMBOL::GetInheritanceDepth`); a cycle stops the count.
pub(super) fn depth(entries: &[Entry], name: &str) -> usize {
    let mut depth = 0;
    let mut current = name.to_string();
    while let Some(parent) = named(entries, &current).and_then(|entry| entry.parent.clone()) {
        depth += 1;
        if depth > entries.len() {
            break;
        }
        current = parent;
    }
    depth
}

/// The loop in `name`'s chain of `(extends …)`, written `A -> B -> A`, or
/// `None` when the chain ends at a root or at a name the library lacks.
/// KiCad loads such a library, linking each parent by name
/// (`SCH_IO_KICAD_SEXPR_LIB_CACHE::updateParentSymbolLinks`), and
/// `LIB_SYMBOL::GetRootSymbol` stops at the cycle, so a symbol derived from it
/// would have no root to take its drawing from.
fn extends_loop(entries: &[Entry], name: &str) -> Option<String> {
    let mut chain = vec![name];
    let mut current = name;
    while let Some(parent) = named(entries, current).and_then(|entry| entry.parent.as_deref()) {
        if let Some(at) = chain.iter().position(|&seen| seen == parent) {
            let mut cycle = chain[at..].to_vec();
            cycle.push(parent);
            return Some(cycle.join(" -> "));
        }
        chain.push(parent);
        current = parent;
    }
    None
}

/// The root of `name`'s chain, as `LIB_SYMBOL::GetRootSymbol` follows it.
fn root<'a>(entries: &'a [Entry], name: &str) -> Option<&'a Entry> {
    let mut current = named(entries, name)?;
    for _ in 0..=entries.len() {
        match current
            .parent
            .as_deref()
            .and_then(|parent| named(entries, parent))
        {
            Some(parent) => current = parent,
            None => return Some(current),
        }
    }
    Some(current)
}

/// The value of the `dcm` property (`ki_keywords` or `ki_fp_filters`) of
/// `name` or, failing that, of the nearest symbol up its chain that has one.
fn inherited(source: &str, entries: &[Entry], name: &str, dcm: &str) -> Option<String> {
    let mut current = named(entries, name)?;
    for _ in 0..=entries.len() {
        let (start, end) = current.block;
        if let Some(value) = symbol_properties(source, start, end)
            .ok()?
            .iter()
            .find(|property| property.name == dcm)
            .and_then(|property| {
                copperpour_sexp::parse_sexp(&source[property.block.0..property.block.1]).ok()
            })
            .and_then(|node| {
                node.get(2)
                    .and_then(|value| value.as_str())
                    .map(String::from)
            })
            .filter(|value| !value.is_empty())
        {
            return Some(value);
        }
        let parent = current.parent.as_deref()?;
        current = named(entries, parent)?;
    }
    None
}

/// The whitespace that starts the line holding `offset`.
pub(super) fn indent_at(source: &str, offset: usize) -> &str {
    let line = source[..offset].rfind('\n').map_or(0, |at| at + 1);
    let text = &source[line..offset];
    &text[..text.len() - text.trim_start_matches([' ', '\t']).len()]
}

/// `source` with `block` (a top-level symbol, its first line unindented)
/// where KiCad's save order puts a symbol of `key` (inheritance depth, name),
/// names compared as KiCad reads them ([`kicad_name`]): after every symbol
/// before it, before the first one after it.
pub(super) fn insert_in_save_order(
    source: &str,
    library: &[Entry],
    block: &str,
    key: (usize, String),
    indent: &str,
    newline: &str,
) -> String {
    let key = (key.0, kicad_name(&key.1));
    let next = library
        .iter()
        .filter(|entry| (depth(library, &entry.name), kicad_name(&entry.name)) > key)
        .min_by_key(|entry| entry.block.0);
    match next {
        Some(next) => {
            let line = source[..next.block.0].rfind('\n').map_or(0, |at| at + 1);
            if source[line..next.block.0]
                .trim_start_matches([' ', '\t'])
                .is_empty()
            {
                // On its own line, before the next symbol's.
                format!(
                    "{}{indent}{block}{newline}{}",
                    &source[..line],
                    &source[line..]
                )
            } else {
                // The next symbol shares its line with what comes before it,
                // as in a library written on one line: the line's start may
                // be outside the root, so the block goes right before the
                // symbol, each on a line of its own.
                let before = source[..next.block.0].trim_end_matches([' ', '\t']);
                format!(
                    "{before}{newline}{indent}{block}{newline}{indent}{}",
                    &source[next.block.0..]
                )
            }
        }
        None => {
            // After the last symbol, or, in a library without one, on its
            // own line before the root's closing parenthesis.
            match library.iter().map(|entry| entry.block.1).max() {
                Some(last) => format!(
                    "{}{newline}{indent}{block}{}",
                    &source[..last],
                    &source[last..]
                ),
                None => {
                    let close = source.trim_end().len().saturating_sub(1);
                    let line = source[..close].trim_end_matches([' ', '\t']);
                    let lead = if line.ends_with('\n') { "" } else { newline };
                    format!("{line}{lead}{indent}{block}{newline}{}", &source[close..])
                }
            }
        }
    }
}

async fn handle_derive_symbol<F: crate::tools::ContextFlavor>(
    args: &serde_json::Value,
    _ctx: &ToolContext<F>,
) -> anyhow::Result<CallToolResult> {
    let path = super::get_path(args, "library_path")?;
    let parent = match super::require_str(args, "parent") {
        Ok(name) => name.to_string(),
        Err(error) => return Ok(error),
    };
    let requested = match super::require_str(args, "name") {
        Ok(name) => name.to_string(),
        Err(error) => return Ok(error),
    };
    // Escaped as KiCad's New Symbol dialog escapes it, which then replaces
    // each space with '_' because "symbol names cannot include a space, that
    // breaks libraries" (`DIALOG_LIB_NEW_SYMBOL::GetName`,
    // `eeschema/dialogs/dialog_lib_new_symbol.h`).
    let name = match super::symbol_rename::stored_name(&requested) {
        Ok(name) => name.replace(' ', "_"),
        Err(reason) => return Ok(invalid_arg("name", &reason)),
    };
    let mut options = [false; 4];
    for (slot, key) in options.iter_mut().zip([
        "keep_footprint",
        "keep_datasheet",
        "transfer_user_fields",
        "keep_user_field_content",
    ]) {
        match flag(args, key) {
            Ok(value) => *slot = value,
            Err(error) => return Ok(error),
        }
    }
    let [
        keep_footprint,
        keep_datasheet,
        transfer_user_fields,
        keep_user_field_content,
    ] = options;
    let mut fields = match parse_symbol_fields(args) {
        Ok(fields) => fields,
        Err(error) => return Ok(error),
    };
    if let Err(error) = parse_mandatory_fields(args, &mut fields) {
        return Ok(error);
    }
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_sym") {
        return Ok(unusable(&path, "it does not end in .kicad_sym"));
    }
    let source = match copperpour_sexp::read_consistent(&path) {
        Ok(source) => source,
        Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::file_not_found(&path),
                format!("Symbol library not found: {}", path.display()),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let root_at = source.len() - source.trim_start().len();
    if header(&source, root_at).map(|(head, _)| head) != Some("kicad_symbol_lib") {
        return Ok(unusable(&path, "it is not a (kicad_symbol_lib ...) file"));
    }
    let library = entries(&source);
    if let Some(taken) = named(&library, &name) {
        return Ok(invalid_arg(
            "name",
            format!(
                "the library already has a symbol named {}",
                quoted_as_stored(&name, &taken.name)
            ),
        ));
    }
    // The parent as the library writes it, which may spell '/' as `{slash}`.
    let parent = match the_entry(&library, &parent, &path, "derive from") {
        Ok(Some(entry)) => entry.name.clone(),
        Ok(None) => {
            return Ok(invalid_arg(
                "parent",
                format!("no symbol named '{parent}' in the library"),
            ));
        }
        Err(refusal) => return Ok(refusal),
    };
    let (parent_start, parent_end) = match symbol_block(&source, &parent) {
        Ok(block) => block,
        Err(error) => return Ok(error),
    };
    if let Some(cycle) = extends_loop(&library, &parent) {
        return Ok(invalid_arg(
            "parent",
            format!(
                "the chain of symbols '{parent}' extends loops ({cycle}), so it has no root \
                 symbol to draw from; fix the (extends ...) entries first"
            ),
        ));
    }
    let properties = match symbol_properties(&source, parent_start, parent_end) {
        Ok(properties) => properties,
        Err(reason) => return Ok(unusable(&path, &format!("'{parent}': {reason}"))),
    };
    let is_power = root(&library, &parent).is_some_and(|root| {
        copperpour_sexp::parse_sexp(&source[root.block.0..root.block.1])
            .is_ok_and(|node| node.find("power").is_some())
    });

    // The new block, laid out as the parent's: same indent, same unit.
    let indent = indent_at(&source, parent_start).to_string();
    let unit = properties
        .first()
        .map(|property| indent_at(&source, property.block.0))
        .and_then(|inner| inner.strip_prefix(indent.as_str()))
        .filter(|unit| !unit.is_empty())
        .unwrap_or("\t")
        .to_string();
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let field_indent = format!("{indent}{unit}");
    let with_value = |property: &crate::tools::symbol_fields::Property, value: Option<&str>| {
        let (from, to) = property.block;
        match value {
            None => source[from..to].to_string(),
            Some(value) => format!(
                "{}{}{}",
                &source[from..property.value_span.0],
                quote_string(value),
                &source[property.value_span.1..to]
            ),
        }
    };
    let mut field_texts = Vec::new();
    for mandatory in MANDATORY {
        let Some(property) = properties
            .iter()
            .find(|property| property.name == mandatory)
        else {
            return Ok(unusable(
                &path,
                &format!(
                    "'{parent}' has no {mandatory} field; upgrade the library to KiCad 10's \
                     format (upgrade_library) and retry"
                ),
            ));
        };
        let value = match mandatory {
            // The dialog's name, escaped (`CreateSymbol`: `aProps.name`).
            "Value" if is_power => Some(name.as_str()),
            "Footprint" if !keep_footprint => Some(""),
            "Datasheet" if !keep_datasheet => Some(""),
            _ => None,
        };
        field_texts.push(with_value(property, value));
    }
    if transfer_user_fields {
        for property in properties.iter().filter(|property| {
            !MANDATORY.contains(&property.name.as_str()) && !property.name.starts_with("ki_")
        }) {
            field_texts.push(with_value(
                property,
                (!keep_user_field_content).then_some(""),
            ));
        }
    }
    let mut block = format!(
        "(symbol {}{newline}{field_indent}(extends {})",
        quote_string(&name),
        quote_string(&parent)
    );
    for text in &field_texts {
        block.push_str(&format!("{newline}{field_indent}{text}"));
    }
    // A derived symbol without keywords or footprint filters of its own
    // reports its parent's (`LIB_SYMBOL::GetKeyWords`, `GetFPFilters`), and
    // `saveDcmInfoAsFields` writes them, so KiCad's save of the new symbol
    // carries the chain's nearest ones.
    for dcm in ["ki_keywords", "ki_fp_filters"] {
        if let Some(value) = inherited(&source, &library, &parent, dcm) {
            let hidden =
                crate::tools::symbol_fields::hidden_property(dcm, &value, &field_indent, &unit)
                    .replace('\n', newline);
            block.push_str(&format!("{newline}{field_indent}{hidden}"));
        }
    }
    block.push_str(&format!(
        "{newline}{field_indent}(embedded_fonts no){newline}{indent})"
    ));

    let key = (depth(&library, &parent) + 1, name.clone());
    let with_block = insert_in_save_order(&source, &library, &block, key, &indent, newline);

    let (replacement, changes) = if fields.is_empty() {
        (with_block.clone(), serde_json::Map::new())
    } else {
        match prepare_symbol_fields(&path, &with_block, &name, &fields) {
            Ok(prepared) => prepared,
            Err(error) => return Ok(error),
        }
    };
    let check = |text: &str| -> Option<String> {
        let entries = entries(text);
        match entries.iter().find(|entry| entry.name == name) {
            None => Some(format!("symbol '{name}' is not in the library")),
            Some(entry) if entry.parent.as_deref() != Some(parent.as_str()) => {
                Some(format!("symbol '{name}' does not extend '{parent}'"))
            }
            Some(_) if fields.is_empty() => None,
            Some(_) => symbol_fields_mismatch(text, &with_block, &name, &fields),
        }
    };
    let written = match write_checked_readback(&path, &source, replacement, OPERATION, check)? {
        Ok(written) => written,
        Err(refusal) => return Ok(refusal),
    };

    // The new symbol as get_symbol_info reports it (#834): its pins and
    // drawing are its root's, its fields its own. It is built from the text
    // the readback checked, so the file is not read again; the library is
    // replaced by now, so a failure here is uncertain, never a refusal.
    let library = match copperpour_sexp::parse_sexp(&written) {
        Ok(library) => library,
        Err(error) => {
            let reason = format!("its readback could not be parsed: {error}");
            return Ok(uncertain(&path, OPERATION, reason));
        }
    };
    let Some(symbol) = library
        .find_all("symbol")
        .into_iter()
        .find(|symbol| symbol.get(1).and_then(|name| name.as_str()) == Some(name.as_str()))
    else {
        let reason = format!("its readback does not hold symbol '{name}'");
        return Ok(uncertain(&path, OPERATION, reason));
    };
    let mut answer = json!({
        "success": true,
        "library_path": path.display().to_string(),
        "parent": parent,
        "changes": changes,
    });
    if let (Some(answer), serde_json::Value::Object(info)) = (
        answer.as_object_mut(),
        crate::tools::library::symbol_info(&written, &library, symbol, &name),
    ) {
        answer.extend(info);
    }
    Ok(CallToolResult::json(&answer))
}

#[cfg(test)]
#[path = "symbol_derive_tests.rs"]
mod tests;
