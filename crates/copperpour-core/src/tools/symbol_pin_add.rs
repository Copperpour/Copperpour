//! `add_symbol_pin` (#716's agreed follow-up): add one pin to an existing
//! library symbol, with the properties `create_symbol` takes for a pin, into a
//! unit and body style the symbol already draws.
//!
//! The pin is written as KiCad 10.0.8 writes one
//! (`SCH_IO_KICAD_SEXPR_LIB_CACHE::savePin`): `(pin TYPE STYLE (at X Y ANGLE)
//! (length L) (hide yes)? (name "N" (effects (font (size S S)))) (number "NUM"
//! (effects (font (size S S)))))`, laid out by KiCad's formatter, and placed
//! among the unit's pins where KiCad's save puts it: a unit's items are written
//! sorted, pins by number (`StrNumCmp`), then x, then y pointing down, then
//! length and direction (`SCH_PIN::compare`, `eeschema/sch_pin.cpp`).

use super::*;
use crate::tools::footprint_kicad10::str_num_cmp;
use crate::tools::footprint_metadata::indent_before;
use std::cmp::Ordering;

pub(crate) fn add_tool() -> ToolDef {
    tool!(
        "add_symbol_pin",
        "Add one pin to an existing library symbol, with the properties create_symbol takes \
         for a pin (number, name, type, style, x, y, angle, length, hide), into a unit and body \
         style the symbol already draws. Refused before writing: a number another pin of the \
         symbol already has, unless the two are in different body styles (the pins KiCad's \
         symbol checker reports as duplicates), a unit and body style the symbol does not \
         draw, and a derived symbol, whose pins are its root's. The pin is written as KiCad \
         writes one, where KiCad's save puts it; everything else is left as written. Symbols \
         that extend this one get the pin too. Reports the added pin and those symbols, and \
         warns if it is off the 1.27 mm schematic grid.",
        json!({
            "type": "object",
            "properties": {
                "library_path": { "type": "string", "description": "Path to an existing .kicad_sym library file" },
                "symbol_name": { "type": "string", "description": "Name of the symbol to add the pin to" },
                "number": { "type": "string", "description": "Pin number, a space written as '_'" },
                "name": { "type": "string", "description": "Pin name, a space written as '_'; empty for none" },
                "type": {
                    "type": "string",
                    "enum": ALLOWED_PIN_ELECTRICAL_TYPES,
                    "description": "Pin electrical type. NC pins are 'no_connect'"
                },
                "style": { "type": "string", "enum": PIN_STYLES, "description": "Pin graphic style (default 'line')" },
                "x": { "type": "number", "description": "X of the pin's connection point in mm, in the symbol's coordinates as create_symbol writes them" },
                "y": { "type": "number", "description": "Y of the pin's connection point in mm, up positive as the library stores it" },
                "angle": { "type": "integer", "enum": PIN_ANGLES, "description": "Pin direction in degrees, from the connection point toward the body (default 0)" },
                "length": { "type": "number", "minimum": 0, "description": "Pin length in mm (default 2.54)" },
                "hide": { "type": "boolean", "description": "true hides the pin, as KiCad's pin dialog does (default false)" },
                "unit": { "type": "integer", "minimum": 0, "description": "Unit to add the pin to (default 1); 0 for a pin common to all units" },
                "body_style": { "type": "integer", "minimum": 0, "description": "Body style to add the pin to (default 1); 0 for a pin common to all" }
            },
            "required": ["library_path", "symbol_name", "number", "name", "type", "x", "y"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_add_symbol_pin(args, ctx).await }
    )
}

/// The pin a call asks for, as KiCad would read it: names and numbers with a
/// space as '_', measures in KiCad's units.
#[derive(Debug, Clone, PartialEq)]
struct NewPin {
    number: String,
    name: String,
    pin_type: String,
    style: String,
    x: i64,
    y: i64,
    angle: u32,
    length: i64,
    hidden: bool,
    unit: u32,
    body_style: u32,
}

fn parse_new_pin(args: &serde_json::Value) -> Result<NewPin, CallToolResult> {
    let number = super::super::require_str(args, "number")?.replace(' ', "_");
    if number.is_empty() {
        return Err(invalid_arg("number", "must not be empty"));
    }
    let name = match args.get("name") {
        Some(serde_json::Value::String(name)) => name.replace(' ', "_"),
        _ => return Err(invalid_arg("name", "must be a string; empty for none")),
    };
    let pin_type = enum_arg(args, "type", &ALLOWED_PIN_ELECTRICAL_TYPES)?
        .ok_or_else(|| invalid_arg("type", "is required"))?;
    let style = enum_arg(args, "style", PIN_STYLES)?.unwrap_or_else(|| "line".to_string());
    let x = measure_arg(args, "x", f64::NEG_INFINITY)?
        .ok_or_else(|| invalid_arg("x", "is required"))?;
    let y = measure_arg(args, "y", f64::NEG_INFINITY)?
        .ok_or_else(|| invalid_arg("y", "is required"))?;
    let angle = match super::super::opt_u32(args, "angle")? {
        None => 0,
        Some(angle) if PIN_ANGLES.contains(&angle) => angle,
        Some(angle) => {
            return Err(invalid_arg(
                "angle",
                &format!("{angle} is not one of 0, 90, 180, 270, the directions KiCad reads"),
            ))
        }
    };
    let length = measure_arg(args, "length", 0.0)?.unwrap_or(25_400);
    let hidden = match args.get("hide") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(hide)) => *hide,
        Some(_) => return Err(invalid_arg("hide", "must be true or false")),
    };
    Ok(NewPin {
        number,
        name,
        pin_type,
        style,
        x,
        y,
        angle,
        length,
        hidden,
        unit: super::super::opt_u32(args, "unit")?.unwrap_or(1),
        body_style: super::super::opt_u32(args, "body_style")?.unwrap_or(1),
    })
}

/// How KiCad's save orders two pins of one unit (`SCH_PIN::compare`): by
/// number (`StrNumCmp`), then x, then y pointing down (the file's y negated).
/// Its further keys (length, direction, …) cannot decide for an added pin: a
/// number its unit already has is refused, so only numbers `StrNumCmp` reads
/// as equal, such as `01` and `1`, come to x and y.
fn kicad_order(a: (&str, i64, i64), b: (&str, i64, i64)) -> Ordering {
    str_num_cmp(a.0, b.0)
        .then(a.1.cmp(&b.1))
        .then((-a.2).cmp(&-b.2))
}

/// The font size of the symbol's first pin name and number, which a new pin
/// takes so it looks like the others; 1.27 mm, KiCad's default, without pins.
fn text_sizes(source: &str, pins: &[Pin]) -> (String, String) {
    let size_of = |pin: &Pin, part: &str| {
        let node = copperpour_sexp::parse_sexp(&source[pin.block.0..pin.block.1]).ok()?;
        let size = node
            .find(part)?
            .find("effects")?
            .find("font")?
            .find("size")?;
        size.get(1)?.as_str().map(str::to_string)
    };
    let first = pins.first();
    (
        first
            .and_then(|pin| size_of(pin, "name"))
            .unwrap_or_else(|| "1.27".to_string()),
        first
            .and_then(|pin| size_of(pin, "number"))
            .unwrap_or_else(|| "1.27".to_string()),
    )
}

/// `text` (one item) laid out by KiCad's formatter, its lines after the first
/// indented by `indent`.
fn laid_out(text: &str, indent: &str, newline: &str) -> String {
    copperpour_sexp::prettify(text)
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

/// The library with `pin` added to `symbol`, and the symbols that extend it.
fn prepare_add(
    path: &Path,
    source: &str,
    symbol: &str,
    pin: &NewPin,
) -> Result<(String, Vec<String>), CallToolResult> {
    let root = source.len() - source.trim_start().len();
    if header(source, root).map(|(head, _)| head) != Some("kicad_symbol_lib") {
        return Err(unusable(path, "it is not a (kicad_symbol_lib ...) file"));
    }
    let (start, end) = symbol_block(source, symbol)?;
    if let Some(parent) = extends(source, start, end) {
        return Err(invalid_arg(
            "symbol_name",
            &format!(
                "symbol '{symbol}' extends '{parent}', whose pins it uses; add the pin to \
                 '{parent}'"
            ),
        ));
    }
    let pins = symbol_pins(source, start, end).map_err(|reason| unusable(path, &reason))?;

    // KiCad's symbol checker rule (`CheckDuplicatePins`): one number twice is a
    // duplicate unless the body styles keep the pins apart, 0 sharing all.
    let wanted = stacked(&pin.number);
    let shares = |other: &Pin| {
        pin.body_style == 0 || other.body_style == 0 || pin.body_style == other.body_style
    };
    if let Some((other, shared)) = pins.iter().filter(|other| shares(other)).find_map(|other| {
        shared_number(&wanted, &stacked(&other.number)).map(|shared| (other, shared))
    }) {
        return Err(invalid_arg(
            "number",
            &format!(
                "pin '{}' in {} of symbol '{symbol}' already stands for number '{shared}', so \
                 KiCad's symbol checker would report the two as duplicates",
                other.number,
                other.place()
            ),
        ));
    }

    // The unit block for the unit and body style.
    let mut units = Vec::new();
    let mut target = None;
    for (child_start, child_end) in find_direct_child_blocks(&source[start..end], "symbol") {
        let (child_start, child_end) = (start + child_start, start + child_end);
        if let Some(("symbol", name)) = header(source, child_start) {
            if let Some(place) = unit_and_body_style(name) {
                units.push(place);
                if place == (pin.unit, pin.body_style) {
                    target = Some((child_start, child_end));
                }
            }
        }
    }
    let Some((unit_start, unit_end)) = target else {
        units.sort_unstable();
        let drawn: Vec<String> = units
            .iter()
            .map(|(unit, body_style)| format!("unit {unit} body style {body_style}"))
            .collect();
        return Err(invalid_arg(
            "unit",
            &format!(
                "symbol '{symbol}' draws no unit {} body style {}; it draws {}. add_symbol_pin \
                 adds to a unit and body style the symbol already has",
                pin.unit,
                pin.body_style,
                if drawn.is_empty() {
                    "none".to_string()
                } else {
                    drawn.join(", ")
                }
            ),
        ));
    };

    let version = library_version(source);
    let tilde_is_empty = version.is_some_and(|version| version < TILDE_IS_TEXT);
    let boolean_hide = version.is_none_or(|version| version >= BOOLEAN_HIDE);
    let quote = |text: &str| {
        if text.is_empty() && tilde_is_empty {
            quote_string("~")
        } else {
            quote_string(text)
        }
    };
    let (name_size, number_size) = text_sizes(source, &pins);
    let hide = match (pin.hidden, boolean_hide) {
        (false, _) => "",
        (true, true) => " (hide yes)",
        (true, false) => " hide",
    };
    let text = format!(
        "(pin {} {} (at {} {} {}) (length {}){hide} (name {} (effects (font (size {name_size} \
         {name_size})))) (number {} (effects (font (size {number_size} {number_size})))))",
        pin.pin_type,
        pin.style,
        mm_text(pin.x),
        mm_text(pin.y),
        pin.angle,
        mm_text(pin.length),
        quote(&pin.name),
        quote(&pin.number),
    );

    // Where KiCad's save puts it: before the first pin of the unit it sorts
    // before, else after the unit's last item.
    let in_unit: Vec<&Pin> = pins
        .iter()
        .filter(|other| other.block.0 > unit_start && other.block.1 < unit_end)
        .collect();
    let key = (pin.number.as_str(), pin.x, pin.y);
    let before = in_unit.iter().find(|other| {
        let other_key = (
            other.number.as_str(),
            units_of(&other.x).unwrap_or(0),
            units_of(&other.y).unwrap_or(0),
        );
        kicad_order(key, other_key) == Ordering::Less
    });
    let newline = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let children = find_direct_child_blocks(&source[unit_start..unit_end], "symbol");
    let unit_indent = indent_before(source, unit_start).unwrap_or_else(|| "\t\t".to_string());
    let unit_step = if unit_indent.contains('\t') {
        "\t"
    } else {
        "  "
    };
    let item_indent = children
        .first()
        .and_then(|(child, _)| indent_before(source, unit_start + child))
        .unwrap_or_else(|| format!("{unit_indent}{unit_step}"));
    let block = laid_out(&text, &item_indent, newline);
    let edit = match before {
        Some(other) => SexpEdit::insert(other.block.0, format!("{block}{newline}{item_indent}")),
        None => match children.last() {
            Some(&(_, last_end)) => SexpEdit::insert(
                unit_start + last_end,
                format!("{newline}{item_indent}{block}"),
            ),
            // An empty unit: the pin goes before its closing parenthesis.
            None => SexpEdit::insert(
                unit_end - 1,
                format!("{newline}{item_indent}{block}{newline}{unit_indent}"),
            ),
        },
    };
    Ok((
        apply_edits(source.to_string(), vec![edit]),
        derived_from(source, start),
    ))
}

/// Why `written` is not `before` with `pin` added, or `None` when it is: the
/// symbol's pins are the ones before plus one that reads as asked.
fn add_readback_mismatch(
    written: &str,
    before: &str,
    symbol: &str,
    pin: &NewPin,
) -> Option<String> {
    let pins_of = |text: &str| {
        let (start, end) = symbol_block(text, symbol).ok()?;
        symbol_pins(text, start, end).ok()
    };
    let (Some(after), Some(original)) = (pins_of(written), pins_of(before)) else {
        return Some(format!("symbol '{symbol}' no longer has readable pins"));
    };
    if after.len() != original.len() + 1 {
        return Some("not exactly one pin was added".to_string());
    }
    let added: Vec<&Pin> = after
        .iter()
        .filter(|now| {
            !original.iter().any(|was| {
                was.unit == now.unit
                    && was.body_style == now.body_style
                    && was.parts() == now.parts()
                    && was.hidden == now.hidden
            })
        })
        .collect();
    let [added] = added.as_slice() else {
        return Some("the other pins did not stay as they were".to_string());
    };
    let reads_as_asked = added.number == pin.number
        && added.name == pin.name
        && added.pin_type == pin.pin_type
        && added.style == pin.style
        && units_of(&added.x) == Some(pin.x)
        && units_of(&added.y) == Some(pin.y)
        && leading_integer(&added.angle) == Some(i64::from(pin.angle))
        && units_of(&added.length) == Some(pin.length)
        && added.hidden == pin.hidden
        && (added.unit, added.body_style) == (pin.unit, pin.body_style);
    (!reads_as_asked).then(|| format!("the new pin reads {:?}", added.parts()))
}

async fn handle_add_symbol_pin(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let path = super::super::get_path(args, "library_path")?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_sym") {
        return Ok(unusable(&path, "it does not end in .kicad_sym"));
    }
    let symbol = match super::super::require_str(args, "symbol_name") {
        Ok(symbol) => symbol,
        Err(error) => return Ok(error),
    };
    let pin = match parse_new_pin(args) {
        Ok(pin) => pin,
        Err(error) => return Ok(error),
    };
    let source = match read_consistent(&path) {
        Ok(source) => source,
        Err(SexpError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&path),
                format!("Symbol library not found: {}", path.display()),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let (replacement, derived) = match prepare_add(&path, &source, symbol, &pin) {
        Ok(add) => add,
        Err(error) => return Ok(error),
    };
    let check = |text: &str| add_readback_mismatch(text, &source, symbol, &pin);
    if let Some(refusal) = write_checked(&path, &source, replacement, "add_symbol_pin", check)? {
        return Ok(refusal);
    }
    let mm = |units: i64| units as f64 / UNITS_PER_MM;
    let mut body = json!({
        "success": true,
        "library_path": path.display().to_string(),
        "symbol": symbol,
        "added": {
            "number": pin.number,
            "name": pin.name,
            "type": pin.pin_type,
            "style": pin.style,
            "unit": pin.unit,
            "body_style": pin.body_style,
            "x": mm(pin.x),
            "y": mm(pin.y),
            "angle": pin.angle,
            "length": mm(pin.length),
            "hidden": pin.hidden
        },
        "derived_symbols": derived
    });
    if let Some(warning) = off_grid_pin_coordinate_warning(&pin.number, mm(pin.x), mm(pin.y)) {
        body["warnings"] = json!([warning]);
    }
    Ok(CallToolResult::json(&body))
}

#[cfg(test)]
#[path = "symbol_pin_add_tests.rs"]
mod tests;
