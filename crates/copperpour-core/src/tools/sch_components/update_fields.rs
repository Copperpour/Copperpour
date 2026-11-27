//! `replace_component`'s `update_fields` (#994): the placed symbol takes the
//! new symbol's text for the listed fields, as KiCad 10.0.8's Change Symbol
//! does with "Update field text" the only update option ticked (in Change
//! mode the dialog ticks the field visibility, style and position options by
//! default; those wait for a later change)
//! (`DIALOG_CHANGE_SYMBOLS::processSymbols`,
//! `eeschema/dialogs/dialog_change_symbols.cpp`):
//!
//! - A listed field the placed symbol has gets the library field's text,
//!   unless that text is empty ("Reset fields if empty in new symbol" is off)
//!   or the field is the Value of a power symbol ("Reset custom power
//!   symbols" is off). Its position, visibility and style stay.
//! - A listed custom field the placed symbol lacks is added from the library
//!   field: its attributes (so its own text angle), visibility and text, at
//!   the library field's position through the symbol's placement. KiCad sets
//!   `SetTextPos( symbol->GetPosition() + libField->GetTextPos() )`, and
//!   `SCH_FIELD::GetPosition()` (`eeschema/sch_field.cpp`), which
//!   `SCH_IO_KICAD_SEXPR::saveField` writes, maps that offset through the
//!   symbol's transform: its rotation and mirror.
//! - A listed field the new symbol lacks is left as it is ("Remove fields if
//!   not in new symbol" is off).
//!
//! The Reference is not taken: Change Symbol rewrites its prefix per sheet
//! instance, which `annotate_schematic` and `edit_schematic_component` do.

use crate::mcp::protocol::CallToolResult;
use crate::tools::footprint_metadata::{indent_before, quote_string};
use crate::tools::symbol_fields::{header, symbol_properties};
use crate::tools::{find_all_symbol_instance_blocks, invalid_arg};
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::geometry::{transform_pin, PinTransform};
use copperpour_sexp::writer::{apply_edits, find_direct_child_blocks, SexpEdit};
use copperpour_sexp::{parse_sexp, schematic::parse_at, SexpNode};
use std::collections::BTreeMap;

const MANDATORY: [&str; 5] = [
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
];

/// The `update_fields` argument: field names, each once; or the refusal.
pub(super) fn parse_update_fields(args: &serde_json::Value) -> Result<Vec<String>, CallToolResult> {
    let names = match &args["update_fields"] {
        serde_json::Value::Null => return Ok(Vec::new()),
        serde_json::Value::Array(names) => names,
        _ => {
            return Err(invalid_arg(
                "update_fields",
                "must be a list of field names, e.g. [\"Footprint\", \"Datasheet\"]",
            ))
        }
    };
    let mut parsed: Vec<String> = Vec::new();
    for name in names {
        let Some(name) = name.as_str().filter(|name| !name.trim().is_empty()) else {
            return Err(invalid_arg(
                "update_fields",
                "each entry must be a field name",
            ));
        };
        if name == "Reference" {
            return Err(invalid_arg(
                "update_fields",
                "the Reference is not taken from the new symbol; renumber with \
                 annotate_schematic or set it with edit_schematic_component",
            ));
        }
        if name.starts_with("ki_") {
            return Err(invalid_arg(
                "update_fields",
                &format!("'{name}' is library metadata, not a field of a placed symbol"),
            ));
        }
        if parsed.iter().any(|seen| seen == name) {
            return Err(invalid_arg(
                "update_fields",
                &format!("'{name}' is listed twice"),
            ));
        }
        parsed.push(name.to_string());
    }
    Ok(parsed)
}

/// What `update_fields` did.
#[derive(Default)]
pub(super) struct FieldUpdates {
    /// Field → (previous text, new text), for fields the symbol had.
    pub(super) updated: BTreeMap<String, (String, String)>,
    /// Custom fields added from the new symbol.
    pub(super) added: Vec<String>,
    /// Field → why it was left as it was.
    pub(super) kept: BTreeMap<String, String>,
    /// Field → the text every unit must now carry, for the readback.
    pub(super) expected: BTreeMap<String, String>,
}

/// The text of the property node `node` (after `private` when present).
fn property_text(node: &copperpour_sexp::SexpNode) -> String {
    let private = node.get(1).and_then(|token| token.as_str()) == Some("private")
        && node.get(3).is_some_and(|token| token.as_str().is_some());
    node.get(2 + usize::from(private))
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string()
}

/// A placed unit's `(at x y angle)` and `(mirror x|y)`.
fn placement(unit: &SexpNode) -> Option<PinTransform> {
    let (comp_x, comp_y, rotation_deg) = parse_at(unit)?;
    let mirror = unit
        .find("mirror")
        .and_then(|mirror| mirror.get(1))
        .and_then(|axis| axis.as_str())
        .unwrap_or_default();
    Some(PinTransform {
        comp_x,
        comp_y,
        rotation_deg,
        mirror_x: mirror == "x",
        mirror_y: mirror == "y",
    })
}

/// `property` (a library field's block) as a field of the unit placed at
/// `placement`: its `(at …)` mapped through the placement, its angle kept,
/// laid out as KiCad writes it, its lines after the first indented by
/// `indent`.
fn placed_property(property: &str, placement: PinTransform, indent: &str, newline: &str) -> String {
    let children = find_direct_child_blocks(property, "property");
    let child = |name: &str| {
        children
            .iter()
            .copied()
            .find(|&(start, _)| header(property, start).is_some_and(|(head, _)| head == name))
    };
    let mut text = property.to_string();
    if let Some((start, end)) = child("at") {
        if let Ok(at) = parse_sexp(&property[start..end]) {
            let local_x = at.get_f64(1).unwrap_or(0.0);
            let local_y = at.get_f64(2).unwrap_or(0.0);
            let angle = at.get(3).and_then(|token| token.as_str()).unwrap_or("0");
            // Library coordinates have y up; the sheet's have y down. The
            // text angle is the library field's (`SetAttributes`), not mapped.
            let (x, y) = transform_pin(local_x, local_y, placement);
            let moved = format!("(at {} {} {angle})", fmt_f64(x), fmt_f64(y));
            // A placed field's `(hide yes)` follows its `(at …)`
            // (`SCH_IO_KICAD_SEXPR::saveField`); a library field writes it
            // after `(do_not_autoplace …)`.
            text = match child("hide").filter(|&(hide, _)| hide > end) {
                Some((hide_start, hide_end)) => format!(
                    "{}{moved} {}{}{}",
                    &property[..start],
                    &property[hide_start..hide_end],
                    &property[end..hide_start],
                    &property[hide_end..]
                ),
                None => format!("{}{moved}{}", &property[..start], &property[end..]),
            };
        }
    }
    copperpour_sexp::prettify(&text)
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

/// Apply `names` to every placed unit of `reference` from the embedded
/// definition of `lib_id`, or say why the sheet cannot take it.
pub(super) fn apply_update_fields(
    content: &mut String,
    reference: &str,
    lib_id: &str,
    names: &[String],
) -> Result<FieldUpdates, String> {
    let mut updates = FieldUpdates::default();
    if names.is_empty() {
        return Ok(updates);
    }
    let definition = find_direct_child_blocks(content, "lib_symbols")
        .into_iter()
        .find(|&(start, _)| {
            header(content, start).is_some_and(|(head, name)| {
                head == "symbol" && parse_sexp(name).is_ok_and(|n| n.as_str() == Some(lib_id))
            })
        })
        .ok_or_else(|| format!("the embedded definition of '{lib_id}' was not found"))?;
    let is_power = parse_sexp(&content[definition.0..definition.1])
        .is_ok_and(|node| node.find("power").is_some());
    let library_fields: Vec<(String, String, String)> =
        symbol_properties(content, definition.0, definition.1)?
            .into_iter()
            .filter_map(|property| {
                let block = content[property.block.0..property.block.1].to_string();
                let node = parse_sexp(&block).ok()?;
                Some((property.name.clone(), property_text(&node), block))
            })
            .collect();
    let newline = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };

    for name in names {
        let Some((_, text, library_block)) = library_fields
            .iter()
            .find(|(field, _, _)| field == name)
            .cloned()
        else {
            updates
                .kept
                .insert(name.clone(), "the new symbol has no such field".to_string());
            continue;
        };
        if text.is_empty() {
            updates.kept.insert(
                name.clone(),
                "empty in the new symbol, so the placed text stays, as KiCad keeps it".to_string(),
            );
            continue;
        }
        if name == "Value" && is_power {
            updates.kept.insert(
                name.clone(),
                "a power symbol's Value names its net, so it stays, as KiCad keeps it".to_string(),
            );
            continue;
        }
        let mut edits = Vec::new();
        let mut previous = None;
        let mut added = false;
        for (start, end) in find_all_symbol_instance_blocks(content, reference) {
            let properties = symbol_properties(content, start, end)?;
            if let Some(property) = properties.iter().find(|property| &property.name == name) {
                if previous.is_none() {
                    previous = parse_sexp(&content[property.block.0..property.block.1])
                        .ok()
                        .map(|node| property_text(&node));
                }
                edits.push(SexpEdit::replace(
                    property.value_span.0,
                    property.value_span.1,
                    quote_string(&text),
                ));
                continue;
            }
            if MANDATORY.contains(&name.as_str()) {
                return Err(format!("a unit of '{reference}' has no {name} field"));
            }
            let placement = parse_sexp(&content[start..end])
                .ok()
                .and_then(|node| placement(&node))
                .ok_or_else(|| format!("'{reference}' has no readable (at …) placement"))?;
            let last = properties
                .iter()
                .map(|property| property.block.1)
                .max()
                .ok_or_else(|| format!("a unit of '{reference}' has no fields"))?;
            let indent = properties
                .first()
                .and_then(|property| indent_before(content, property.block.0))
                .unwrap_or_else(|| "\t\t".to_string());
            edits.push(SexpEdit::insert(
                last,
                format!(
                    "{newline}{indent}{}",
                    placed_property(&library_block, placement, &indent, newline)
                ),
            ));
            added = true;
        }
        *content = apply_edits(std::mem::take(content), edits);
        match previous {
            Some(previous) if !added => {
                updates
                    .updated
                    .insert(name.clone(), (previous, text.clone()));
            }
            Some(previous) => {
                updates
                    .updated
                    .insert(name.clone(), (previous, text.clone()));
                updates.added.push(name.clone());
            }
            None => updates.added.push(name.clone()),
        }
        updates.expected.insert(name.clone(), text);
    }
    Ok(updates)
}
