//! `edit_symbol_pin`: change one pin's electrical type, graphic style, name,
//! number, position, angle, length or visibility in an existing `.kicad_sym`
//! symbol, leaving everything else as written; `edit_symbol_pins`, which
//! changes several pins of one symbol in one write (#868); and
//! `delete_symbol_pin`, which removes one pin chosen the same way (#716).

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::footprint_metadata::quote_string;
use crate::tools::library::{
    off_grid_pin_coordinate_warning, skip_sexp_token, ALLOWED_PIN_ELECTRICAL_TYPES,
};
use crate::tools::sch_annotate::opt_string;
use crate::tools::symbol_fields::{header, symbol_block, unusable, write_checked};
use crate::tools::symbol_rename::symbols;
use crate::tools::{invalid_arg, ToolContext, ToolDef};
use copperpour_schematic_editor::types::fmt_f64;
use copperpour_sexp::writer::{
    apply_edits, find_block_with_leading_whitespace, find_direct_child_blocks, read_consistent,
    SexpEdit,
};
use copperpour_sexp::SexpError;
use serde_json::json;
use std::path::Path;

/// KiCad's pin graphic styles, as `create_symbol` takes them.
const PIN_STYLES: &[&str] = &[
    "line",
    "inverted",
    "clock",
    "inverted_clock",
    "input_low",
    "clock_low",
    "output_low",
    "edge_clock_high",
    "non_logic",
];

/// The first library version in which a pin named or numbered `~` is not
/// empty (KiCad's `sch_file_versions.h`).
pub(super) const TILDE_IS_TEXT: u32 = 20250318;

/// The first file version in which KiCad writes a hidden pin as `(hide yes)`
/// rather than a bare `hide` ("Use booleans for 'hide' in symbols",
/// `sch_file_versions.h`). KiCad 8, at 20231120, reads only the bare form.
const BOOLEAN_HIDE: u32 = 20241004;

/// The pin directions KiCad reads in `(at x y angle)`; any other angle stops it
/// loading the library.
const PIN_ANGLES: [u32; 4] = [0, 90, 180, 270];

/// The parts of a pin a call can set, in the order [`Pin::parts`] gives them.
const PARTS: [&str; 8] = [
    "number", "type", "style", "name", "x", "y", "angle", "length",
];

pub(super) fn tool() -> ToolDef {
    tool!(
        "edit_symbol_pin",
        "Set the electrical type, graphic style, name, number, position, angle, length or \
         visibility of one pin of an existing library symbol. A pin number found in more than one unit or \
         body style needs unit or body_style to choose the pin; pins sharing a number in one \
         unit and body style are chosen by their current name (pin_name) or connection point \
         (pin_x, pin_y). Everything else, and the rest of the library, is left as written. \
         Reports each changed part's previous and current value, and warns in `warnings` if a \
         supplied `x`/`y` leaves the pin off the 1.27 mm schematic grid.",
        {
            let mut properties = serde_json::Map::from_iter([
                (
                    "library_path".to_string(),
                    json!({ "type": "string", "description": "Path to an existing .kicad_sym library file" }),
                ),
                (
                    "symbol_name".to_string(),
                    json!({ "type": "string", "description": "Name of the symbol to change" }),
                ),
            ]);
            properties.extend(pin_properties());
            json!({
                "type": "object",
                "properties": properties,
                "required": ["library_path", "symbol_name", "pin_number"],
                "additionalProperties": false
            })
        },
        |args, ctx| async move { handle_edit_symbol_pin(args, ctx).await }
    )
}

/// The arguments that choose one pin and say what to change in it:
/// `edit_symbol_pin`'s, and those of each entry of `edit_symbol_pins`.
fn pin_properties() -> serde_json::Map<String, serde_json::Value> {
    let properties = json!({
                "pin_number": { "type": "string", "description": "Number of the pin to change, as written in the symbol (for example '1' or 'A3')" },
                "unit": { "type": "integer", "minimum": 0, "description": "Unit holding the pin; 0 for a pin common to all units" },
                "body_style": { "type": "integer", "minimum": 0, "description": "Body style holding the pin: 1 for the first, 2 and up for alternates such as De Morgan, 0 for a pin common to all" },
                "pin_name": { "type": "string", "description": "Current name of the pin to change, to choose between pins that share pin_number in one unit and body style. It only selects the pin; name sets a new name" },
                "pin_x": { "type": "number", "description": "Current X of the pin's connection point in mm, with pin_y, to choose between pins that share pin_number and name. It only selects the pin; x sets a new position" },
                "pin_y": { "type": "number", "description": "Current Y of the pin's connection point in mm, with pin_x. It only selects the pin; y sets a new position" },
                "type": {
                    "type": "string",
                    "enum": ALLOWED_PIN_ELECTRICAL_TYPES,
                    "description": "New pin electrical type"
                },
                "style": {
                    "type": "string",
                    "enum": PIN_STYLES,
                    "description": "New pin graphic style"
                },
                "name": { "type": "string", "description": "New pin name. KiCad keeps no space in a pin name, so a space is written as '_'" },
                "new_number": { "type": "string", "description": "New pin number, a space written as '_'. Refused when another pin of the symbol has it, in any unit, unless the two are in different body styles: the pins KiCad's symbol checker reports as duplicates" },
                "x": { "type": "number", "description": "New X of the pin's connection point in mm, in the symbol's coordinates as create_symbol writes them" },
                "y": { "type": "number", "description": "New Y of the pin's connection point in mm, as for x" },
                "angle": { "type": "integer", "enum": PIN_ANGLES, "description": "New pin direction in degrees, from the connection point toward the body" },
                "length": { "type": "number", "minimum": 0, "description": "New pin length in mm" },
                "hidden": { "type": "boolean", "description": "Hide the pin (true) or show it (false), as KiCad's pin dialog does. Written as (hide yes) in the pin, or as a bare hide in a library older than format 20241004, which KiCad 8 can still open. A pin shown where another pin stands, such as a stacked exposed pad, is drawn over it; move it with x and y" }
    });
    match properties {
        serde_json::Value::Object(properties) => properties,
        _ => unreachable!("an object literal"),
    }
}

/// What a new length keeps in place: the connection point, as
/// `edit_symbol_pin` does, or the end at the body (#868).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Keep {
    ConnectionPoint,
    Body,
}

pub(crate) fn batch_tool() -> ToolDef {
    let mut entry = pin_properties();
    entry.insert(
        "keep".to_string(),
        json!({
            "type": "string",
            "enum": ["connection_point", "body"],
            "default": "connection_point",
            "description": "What a new length keeps in place: the connection point, as edit_symbol_pin does, or the end at the body, moving the connection point along the pin by the difference (out for a longer pin, in for a shorter one). body goes with length, and not with x, y or angle"
        }),
    );
    tool!(
        "edit_symbol_pins",
        "Change several pins of one existing library symbol in one write: each entry of pins \
         chooses a pin and sets its parts as edit_symbol_pin does. Every entry is checked \
         before anything is written, and one refused entry writes nothing. Entries choose \
         pins as the library reads before the call, so two pins can swap numbers; a new \
         number is refused when another pin stands for it once the whole call is applied. \
         With keep: body, a new length keeps the pin's end at the body where it is. Reports \
         each pin's changed parts with their previous and current values, in entry order.",
        json!({
            "type": "object",
            "properties": {
                "library_path": { "type": "string", "description": "Path to an existing .kicad_sym library file" },
                "symbol_name": { "type": "string", "description": "Name of the symbol to change" },
                "pins": {
                    "type": "array",
                    "minItems": 1,
                    "description": "The pins to change, one entry each: its selectors and new values as edit_symbol_pin takes them, and keep",
                    "items": {
                        "type": "object",
                        "properties": entry,
                        "required": ["pin_number"],
                        "additionalProperties": false
                    }
                }
            },
            "required": ["library_path", "symbol_name", "pins"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_edit_symbol_pins(args, ctx).await }
    )
}

/// KiCad's schematic unit, 0.0001 mm (`SCH_IU_PER_MM`, `include/base_units.h:72`).
const UNITS_PER_MM: f64 = 1e4;

/// The largest magnitude KiCad reads in its units, about 151848 mm; it clamps
/// beyond (`parseInternalUnits`, `eeschema/sch_io/kicad_sexpr/sch_io_kicad_sexpr_parser.cpp:691-694`).
/// KiCad's factor is the literal 0.7071, not 1/√2.
const UNITS_LIMIT: f64 = i32::MAX as f64 * 7071.0 / 1e4;

/// Which pin a call names, and what it asks to set; a `None` value leaves
/// that part of the pin alone.
#[derive(Clone)]
struct Request<'a> {
    symbol: &'a str,
    /// As KiCad reads a pin number, a space as '_'.
    number: String,
    unit: Option<u32>,
    body_style: Option<u32>,
    /// The pin's current name, as KiCad reads it, and its current connection
    /// point in KiCad's units: they choose the pin and change nothing.
    pin_name: Option<String>,
    pin_at: Option<(i64, i64)>,
    pin_type: Option<String>,
    style: Option<String>,
    name: Option<String>,
    new_number: Option<String>,
    /// `x`, `y` and `length` in KiCad's units.
    x: Option<i64>,
    y: Option<i64>,
    angle: Option<u32>,
    length: Option<i64>,
    hidden: Option<bool>,
    /// What `length` keeps in place; only `edit_symbol_pins` takes
    /// [`Keep::Body`], and [`keeping_the_body`] turns it into `x` and `y`.
    keep: Keep,
}

/// One `(pin TYPE STYLE (at X Y ANGLE) (length L) (name "N" …) (number "NUM" …))`
/// block: each part a call can set, as written, with its span. KiCad defaults
/// a missing `(at …)` or `(length …)`; such a part reads as empty and has no span.
#[derive(Debug, Clone, PartialEq)]
struct Pin {
    unit: u32,
    body_style: u32,
    /// As KiCad reads it: a space as '_', and, for a library before
    /// [`TILDE_IS_TEXT`], empty where the file says `~`; so is `name`.
    number: String,
    pin_type: String,
    style: String,
    name: String,
    x: String,
    y: String,
    angle: String,
    length: String,
    /// The spans of the parts, in [`PARTS`] order.
    spans: [Option<(usize, usize)>; 8],
    /// The span of the whole `(pin …)` block.
    block: (usize, usize),
    /// Whether KiCad reads the pin as hidden: a bare `hide`, or the last
    /// `(hide yes|no)` (`parseSymbolPin`).
    hidden: bool,
    /// The spans of every bare `hide` and `(hide …)` of the pin.
    hide_spans: Vec<(usize, usize)>,
    /// Where KiCad writes the hide marker, after `(length …)`, and the
    /// whitespace that leads the pin's items there.
    hide_at: usize,
    hide_separator: String,
}

impl Pin {
    fn place(&self) -> String {
        format!("unit {} body style {}", self.unit, self.body_style)
    }

    /// The parts a call can set, in [`PARTS`] order.
    fn parts(&self) -> [&str; 8] {
        [
            &self.number,
            &self.pin_type,
            &self.style,
            &self.name,
            &self.x,
            &self.y,
            &self.angle,
            &self.length,
        ]
    }

    /// Whether KiCad's symbol checker counts two pins with one number as
    /// duplicates: unless they are in different body styles, 0 sharing all
    /// (`eeschema/symbol_checker.cpp`, `CheckDuplicatePins`).
    fn shares_a_body_style(&self, other: &Pin) -> bool {
        self.body_style == 0 || other.body_style == 0 || self.body_style == other.body_style
    }
}

/// A length or coordinate written in mm, in KiCad's units as it reads them.
fn units_of(text: &str) -> Option<i64> {
    text.parse::<f64>()
        .ok()
        .map(|mm| (mm * UNITS_PER_MM).round() as i64)
}

/// KiCad's units as mm, written as `create_symbol` writes them.
fn mm_text(units: i64) -> String {
    fmt_f64(units as f64 / UNITS_PER_MM)
}

/// The whole number at the front of `text`, as KiCad reads a pin's angle
/// (`parseInt`, through `strtol`).
fn leading_integer(text: &str) -> Option<i64> {
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let digits = unsigned.len()
        - unsigned
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .len();
    text[..text.len() - unsigned.len() + digits].parse().ok()
}

/// `pin`'s parts once `request` is applied, as [`prepare_edit`] writes them: a
/// part KiCad would already read as the asked value keeps its text.
fn parts_as_asked(pin: &Pin, request: &Request) -> [String; 8] {
    let measure = |new: Option<i64>, old: &str| match new {
        Some(new) if units_of(old) != Some(new) => mm_text(new),
        _ => old.to_string(),
    };
    let text = |new: &Option<String>, old: &str| new.clone().unwrap_or_else(|| old.to_string());
    [
        text(&request.new_number, &pin.number),
        text(&request.pin_type, &pin.pin_type),
        text(&request.style, &pin.style),
        text(&request.name, &pin.name),
        measure(request.x, &pin.x),
        measure(request.y, &pin.y),
        match request.angle {
            Some(angle) if leading_integer(&pin.angle) != Some(i64::from(angle)) => {
                angle.to_string()
            }
            _ => pin.angle.clone(),
        },
        measure(request.length, &pin.length),
    ]
}

/// One element of a pin number in KiCad's stacked notation: a number, or a
/// run `prefix first..=last` such as `A1-A3`.
#[derive(Debug, PartialEq)]
pub(super) enum Stacked {
    One(String),
    Run(String, i64, i64),
}

/// A trailing run of digits and what comes before it, as KiCad's
/// `ParseAlphaNumericPin` splits a pin number.
pub(super) fn alphanumeric(number: &str) -> (&str, Option<i64>) {
    let digits = number.len() - number.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    let (prefix, value) = number.split_at(number.len() - digits);
    (prefix, value.parse().ok())
}

/// A pin number as KiCad's `ExpandStackedPinNotation` reads it
/// (`common/string_utils.cpp:1672-1757`), its runs kept as runs so that a
/// long range costs nothing; anything else is the number itself.
pub(super) fn stacked(number: &str) -> Vec<Stacked> {
    let whole = || vec![Stacked::One(number.to_string())];
    let Some(inner) = number
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return whole();
    };
    let mut parts = Vec::new();
    for part in inner
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let Some((from, to)) = part.split_once('-') else {
            parts.push(Stacked::One(part.to_string()));
            continue;
        };
        match (alphanumeric(from.trim()), alphanumeric(to.trim())) {
            ((prefix, Some(first)), (end_prefix, Some(last)))
                if prefix == end_prefix && first <= last =>
            {
                parts.push(Stacked::Run(prefix.to_string(), first, last));
            }
            _ => return whole(),
        }
    }
    if parts.is_empty() {
        whole()
    } else {
        parts
    }
}

/// A number two pin numbers both stand for, written as KiCad writes one taken
/// from a run, or `None`.
fn shared_number(a: &[Stacked], b: &[Stacked]) -> Option<String> {
    let in_run = |run: &Stacked, number: &str| match (run, alphanumeric(number)) {
        (Stacked::Run(prefix, first, last), (own, Some(value))) => {
            own == prefix
                && (*first..=*last).contains(&value)
                && format!("{prefix}{value}") == number
        }
        _ => false,
    };
    a.iter()
        .flat_map(|x| b.iter().map(move |y| (x, y)))
        .find_map(|pair| match pair {
            (Stacked::One(m), Stacked::One(n)) => (m == n).then(|| m.clone()),
            (Stacked::One(n), run) | (run, Stacked::One(n)) => in_run(run, n).then(|| n.clone()),
            (Stacked::Run(p, f, l), Stacked::Run(q, g, m)) => {
                (p == q && f.max(g) <= l.min(m)).then(|| format!("{p}{}", f.max(g)))
            }
        })
}

fn enum_arg(
    args: &serde_json::Value,
    key: &str,
    allowed: &[&str],
) -> Result<Option<String>, CallToolResult> {
    let Some(value) = opt_string(args, key)? else {
        return Ok(None);
    };
    if allowed.contains(&value.as_str()) {
        Ok(Some(value))
    } else {
        Err(invalid_arg(
            key,
            &format!("'{value}' is not one of {}", allowed.join(", ")),
        ))
    }
}

/// A length or coordinate in mm, at least `minimum`, in KiCad's units as it
/// would read it; `None` when absent.
fn measure_arg(
    args: &serde_json::Value,
    key: &str,
    minimum: f64,
) -> Result<Option<i64>, CallToolResult> {
    let mm = match args.get(key) {
        None | Some(serde_json::Value::Null) => return Ok(None),
        Some(value) => value
            .as_f64()
            .ok_or_else(|| invalid_arg(key, "must be a number of mm"))?,
    };
    if mm < minimum {
        Err(invalid_arg(key, &format!("must be at least {minimum}")))
    } else if !mm.is_finite() || (mm * UNITS_PER_MM).abs() > UNITS_LIMIT {
        Err(invalid_arg(key, "is beyond the 151848 mm KiCad reads"))
    } else {
        Ok(Some((mm * UNITS_PER_MM).round() as i64))
    }
}

/// `pin_x` and `pin_y`, the pin's current connection point in KiCad's units,
/// given together or not at all.
fn pin_at_arg(args: &serde_json::Value) -> Result<Option<(i64, i64)>, CallToolResult> {
    let together = "give pin_x and pin_y together: the pin's current connection point";
    match (
        measure_arg(args, "pin_x", f64::NEG_INFINITY)?,
        measure_arg(args, "pin_y", f64::NEG_INFINITY)?,
    ) {
        (Some(x), Some(y)) => Ok(Some((x, y))),
        (None, None) => Ok(None),
        (Some(_), None) => Err(invalid_arg("pin_y", together)),
        (None, Some(_)) => Err(invalid_arg("pin_x", together)),
    }
}

fn parse_request(args: &serde_json::Value) -> Result<Request<'_>, CallToolResult> {
    let symbol = super::require_str(args, "symbol_name")?;
    parse_change(args, symbol)
}

/// The pin `args` chooses in `symbol` and what it sets there: the arguments
/// of `edit_symbol_pin`, or one entry of `edit_symbol_pins`.
fn parse_change<'a>(
    args: &'a serde_json::Value,
    symbol: &'a str,
) -> Result<Request<'a>, CallToolResult> {
    let angle = super::opt_u32(args, "angle")?;
    if angle.is_some_and(|angle| !PIN_ANGLES.contains(&angle)) {
        return Err(invalid_arg(
            "angle",
            "must be 0, 90, 180 or 270, the directions KiCad reads",
        ));
    }
    let pin_at = pin_at_arg(args)?;
    let request = Request {
        symbol,
        number: super::require_str(args, "pin_number")?.replace(' ', "_"),
        unit: super::opt_u32(args, "unit")?,
        body_style: super::opt_u32(args, "body_style")?,
        // As a pin's name is read: a space as '_'.
        pin_name: opt_string(args, "pin_name")?.map(|name| name.replace(' ', "_")),
        pin_at,
        pin_type: enum_arg(args, "type", &ALLOWED_PIN_ELECTRICAL_TYPES)?,
        style: enum_arg(args, "style", PIN_STYLES)?,
        // As eeschema's SCH_PIN::SetName and SetNumber store them, so KiCad
        // reads back what is written.
        name: opt_string(args, "name")?.map(|name| name.replace(' ', "_")),
        new_number: opt_string(args, "new_number")?.map(|number| number.replace(' ', "_")),
        x: measure_arg(args, "x", f64::NEG_INFINITY)?,
        y: measure_arg(args, "y", f64::NEG_INFINITY)?,
        angle,
        length: measure_arg(args, "length", 0.0)?,
        hidden: match args.get("hidden") {
            None => None,
            Some(serde_json::Value::Bool(hidden)) => Some(*hidden),
            Some(_) => return Err(invalid_arg("hidden", "must be true or false")),
        },
        keep: Keep::ConnectionPoint,
    };
    if request.pin_type.is_none()
        && request.style.is_none()
        && request.name.is_none()
        && request.new_number.is_none()
        && request.x.is_none()
        && request.y.is_none()
        && request.angle.is_none()
        && request.length.is_none()
        && request.hidden.is_none()
    {
        return Err(invalid_arg(
            "pin_change",
            "supply at least one of type, style, name, new_number, x, y, angle, length or hidden",
        ));
    }
    Ok(request)
}

async fn handle_edit_symbol_pin(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let path = super::get_path(args, "library_path")?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_sym") {
        return Ok(unusable(&path, "it does not end in .kicad_sym"));
    }
    let request = match parse_request(args) {
        Ok(request) => request,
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
    let (target, replacement, changes) = match prepare_edit(&path, &source, &request) {
        Ok(edit) => edit,
        Err(error) => return Ok(error),
    };

    if replacement != source {
        let check =
            |text: &str| readback_mismatch(text, &source, request.symbol, &[(&target, &request)]);
        if let Some(refusal) = write_checked(&path, &source, replacement, "edit_symbol_pin", check)?
        {
            return Ok(refusal);
        }
    }

    let mut response = json!({
        "success": true,
        "library_path": path.display().to_string(),
        "symbol": request.symbol,
        "pin_number": request.number,
        "pin_name": target.name,
        "unit": target.unit,
        "body_style": target.body_style,
        "changes": changes
    });
    if let Some(warning) = off_grid_warning(&target, &request) {
        response["warnings"] = json!([warning]);
    }

    Ok(CallToolResult::json(&response))
}

/// The off-grid warning for a pin whose `x` or `y` the request sets, at the
/// connection point the call leaves it at.
fn off_grid_warning(pin: &Pin, request: &Request) -> Option<String> {
    if request.x.is_none() && request.y.is_none() {
        return None;
    }
    let at = |asked: Option<i64>, written: &str| {
        asked
            .map(|units| units as f64 / UNITS_PER_MM)
            .or_else(|| written.parse::<f64>().ok())
    };
    let number = request.new_number.as_deref().unwrap_or(&request.number);
    off_grid_pin_coordinate_warning(number, at(request.x, &pin.x)?, at(request.y, &pin.y)?)
}

/// `edit_symbol_pins`' symbol and entries, each read as `edit_symbol_pin`'s
/// arguments are, with its `keep`.
fn parse_batch(args: &serde_json::Value) -> Result<(&str, Vec<Request<'_>>), CallToolResult> {
    let symbol = super::require_str(args, "symbol_name")?;
    let entries = match args.get("pins") {
        Some(serde_json::Value::Array(entries)) if !entries.is_empty() => entries,
        Some(serde_json::Value::Array(_)) => {
            return Err(invalid_arg("pins", "give at least one pin to change"))
        }
        _ => {
            return Err(invalid_arg(
                "pins",
                "must be a list of pins to change, one entry each",
            ))
        }
    };
    let mut requests = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        if !entry.is_object() {
            return Err(invalid_arg(
                &format!("pins[{index}]"),
                "must be an object choosing a pin and what to change in it",
            ));
        }
        let mut request = parse_change(entry, symbol).map_err(|error| in_entry(index, error))?;
        request.keep = keep_arg(entry, &request).map_err(|error| in_entry(index, error))?;
        requests.push(request);
    }
    Ok((symbol, requests))
}

/// An entry's `keep`: the connection point unless it asks for the body,
/// which needs a new length and leaves the connection point to the call.
fn keep_arg(entry: &serde_json::Value, request: &Request) -> Result<Keep, CallToolResult> {
    match enum_arg(entry, "keep", &["connection_point", "body"])?.as_deref() {
        None | Some("connection_point") => Ok(Keep::ConnectionPoint),
        _ if request.length.is_none() => Err(invalid_arg(
            "keep",
            "body goes with length: it says what a new length keeps in place",
        )),
        _ if request.x.is_some() || request.y.is_some() || request.angle.is_some() => {
            Err(invalid_arg(
                "keep",
                "body sets the connection point from the length, so it cannot go with x, y or \
                 angle",
            ))
        }
        _ => Ok(Keep::Body),
    }
}

/// `error`, a refusal of entry `index` of `pins`, naming that entry: a field
/// becomes `pins[index].field`, and the message starts with `pins[index]: `.
fn in_entry(index: usize, error: CallToolResult) -> CallToolResult {
    let CallToolResult {
        mut content,
        is_error,
    } = error;
    if let Some(crate::mcp::protocol::ToolContent::Text { text }) = content.first_mut() {
        if let Ok(mut body) = serde_json::from_str::<serde_json::Value>(text) {
            if let Some(field) = body.pointer_mut("/error/field") {
                if let Some(name) = field.as_str() {
                    *field = json!(format!("pins[{index}].{name}"));
                }
            }
            if let Some(message) = body.get_mut("message") {
                if let Some(text) = message.as_str() {
                    *message = json!(format!("pins[{index}]: {text}"));
                }
            }
            *text = body.to_string();
        }
    }
    CallToolResult { content, is_error }
}

async fn handle_edit_symbol_pins(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let path = super::get_path(args, "library_path")?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_sym") {
        return Ok(unusable(&path, "it does not end in .kicad_sym"));
    }
    let (symbol, requests) = match parse_batch(args) {
        Ok(batch) => batch,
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
    let (edited, replacement) = match prepare_batch(&path, &source, symbol, &requests) {
        Ok(batch) => batch,
        Err(error) => return Ok(error),
    };

    if replacement != source {
        let pairs: Vec<(&Pin, &Request)> = edited
            .iter()
            .map(|edit| (&edit.pin, &edit.request))
            .collect();
        let check = |text: &str| readback_mismatch(text, &source, symbol, &pairs);
        if let Some(refusal) =
            write_checked(&path, &source, replacement, "edit_symbol_pins", check)?
        {
            return Ok(refusal);
        }
    }

    let warnings: Vec<String> = edited
        .iter()
        .filter_map(|edit| off_grid_warning(&edit.pin, &edit.request))
        .collect();
    let mut response = json!({
        "success": true,
        "library_path": path.display().to_string(),
        "symbol": symbol,
        "pins": edited.iter().map(|edit| json!({
            "pin_number": edit.request.number,
            "pin_name": edit.pin.name,
            "unit": edit.pin.unit,
            "body_style": edit.pin.body_style,
            "changes": edit.changes
        })).collect::<Vec<_>>()
    });
    if !warnings.is_empty() {
        response["warnings"] = json!(warnings);
    }
    Ok(CallToolResult::json(&response))
}

/// One entry of `edit_symbol_pins` as planned: the pin it chose, the request
/// with `keep: "body"` turned into a connection point, and what changes.
struct PinEdit<'a> {
    pin: Pin,
    request: Request<'a>,
    changes: serde_json::Value,
}

/// Each entry's pin and changes, and the library with all of them: every
/// entry chosen and checked against the library as read, then one plan.
fn prepare_batch<'a>(
    path: &Path,
    source: &str,
    symbol: &str,
    requests: &[Request<'a>],
) -> Result<(Vec<PinEdit<'a>>, String), CallToolResult> {
    let pins = editable_pins(path, source, symbol, "edit")?;
    let mut chosen: Vec<usize> = Vec::with_capacity(requests.len());
    let mut resolved = Vec::with_capacity(requests.len());
    for (index, request) in requests.iter().enumerate() {
        let entry = |error| in_entry(index, error);
        refuse_tilde_names(source, request).map_err(entry)?;
        let pin = choose_pin(path, &pins, request, "edit_symbol_pins").map_err(entry)?;
        let at = index_of(&pins, pin);
        if let Some(earlier) = chosen.iter().position(|&other| other == at) {
            return Err(invalid_arg(
                &format!("pins[{index}]"),
                &format!(
                    "chooses pin '{}' in {}, as pins[{earlier}] does; give each pin one entry",
                    pin.number,
                    pin.place()
                ),
            ));
        }
        chosen.push(at);
        resolved.push(keeping_the_body(pin, request).map_err(entry)?);
    }
    let renumbered: Vec<(usize, &str)> = chosen
        .iter()
        .zip(&resolved)
        .filter_map(|(&at, request)| request.new_number.as_deref().map(|new| (at, new)))
        .collect();
    if let Some((entry, refusal)) = renumber_collision(symbol, &pins, &renumbered) {
        let index = chosen
            .iter()
            .position(|&at| at == renumbered[entry].0)
            .unwrap_or_default();
        return Err(in_entry(index, refusal));
    }
    let mut edits = Vec::new();
    let mut edited = Vec::with_capacity(requests.len());
    for (index, (&at, request)) in chosen.iter().zip(resolved).enumerate() {
        let pin = pins[at].clone();
        let (pin_edits, changes) =
            pin_edits(source, &pin, &request).map_err(|error| in_entry(index, error))?;
        edits.extend(pin_edits);
        edited.push(PinEdit {
            pin,
            request,
            changes,
        });
    }
    Ok((edited, apply_edits(source.to_string(), edits)))
}

/// Where `pin`, one of `pins`, stands among them.
fn index_of(pins: &[Pin], pin: &Pin) -> usize {
    pins.iter()
        .position(|other| std::ptr::eq(other, pin))
        .expect("a pin chosen from these pins")
}

/// `request` with `keep: "body"` turned into the connection point that keeps
/// the pin's end at the body where it is. KiCad puts that end at the
/// connection point plus the length along the pin's direction
/// (`SCH_PIN::GetPinRoot`, `eeschema/sch_pin.cpp`, 10.0.8); the file's y is up
/// (`parseXY( true )` in `parseSymbolPin`), so angles 0, 90, 180 and 270 point
/// to +x, +y, -x and -y, and the connection point moves by the old length less
/// the new one, along the pin.
fn keeping_the_body<'a>(pin: &Pin, request: &Request<'a>) -> Result<Request<'a>, CallToolResult> {
    let mut resolved = request.clone();
    let (Keep::Body, Some(length)) = (request.keep, request.length) else {
        return Ok(resolved);
    };
    let written = |what: &str, value: Option<i64>| {
        value.ok_or_else(|| {
            invalid_arg(
                "keep",
                &format!(
                    "pin '{}' in {} writes no {what}, which KiCad then defaults; add it in KiCad \
                     before keeping the body",
                    pin.number,
                    pin.place()
                ),
            )
        })
    };
    let x = written("(at …)", pin.spans[4].and(units_of(&pin.x)))?;
    let y = written("(at …)", pin.spans[5].and(units_of(&pin.y)))?;
    let old = written("(length …)", pin.spans[7].and(units_of(&pin.length)))?;
    let (dx, dy) = match leading_integer(&pin.angle) {
        Some(0) => (1, 0),
        Some(90) => (0, 1),
        Some(180) => (-1, 0),
        Some(270) => (0, -1),
        _ => {
            return Err(invalid_arg(
                "keep",
                &format!(
                    "pin '{}' in {} points at angle '{}', not one of the directions KiCad reads",
                    pin.number,
                    pin.place(),
                    pin.angle
                ),
            ))
        }
    };
    let shift = old - length;
    if shift == 0 {
        return Ok(resolved);
    }
    let (x, y) = (x + shift * dx, y + shift * dy);
    if (x as f64).abs() > UNITS_LIMIT || (y as f64).abs() > UNITS_LIMIT {
        return Err(invalid_arg(
            "keep",
            "the connection point would move beyond the 151848 mm KiCad reads",
        ));
    }
    resolved.x = Some(x);
    resolved.y = Some(y);
    Ok(resolved)
}

/// The library's `(version N)`.
fn library_version(source: &str) -> Option<u32> {
    find_direct_child_blocks(source, "kicad_symbol_lib")
        .into_iter()
        .find_map(|(start, _)| match header(source, start) {
            Some(("version", version)) => version.parse().ok(),
            _ => None,
        })
}

/// Every pin of the symbol block at `start..end`, in file order: those of its
/// `NAME_<unit>_<body style>` units, and any written directly under the
/// symbol, which KiCad reads as unit 1, body style 1.
fn symbol_pins(source: &str, start: usize, end: usize) -> Result<Vec<Pin>, String> {
    let tilde_is_empty = library_version(source).is_some_and(|version| version < TILDE_IS_TEXT);
    let read =
        |pin_start, pin_end, place| read_pin(source, pin_start, pin_end, place, tilde_is_empty);
    let mut pins = Vec::new();
    for (child_start, child_end) in find_direct_child_blocks(&source[start..end], "symbol") {
        let (child_start, child_end) = (start + child_start, start + child_end);
        match header(source, child_start) {
            Some(("pin", _)) => pins.push(read(child_start, child_end, (1, 1))?),
            Some(("symbol", name)) => {
                let place = unit_and_body_style(name).ok_or_else(|| {
                    format!("it holds a unit named {name}, which KiCad would not read")
                })?;
                for (pin_start, pin_end) in
                    find_direct_child_blocks(&source[child_start..child_end], "symbol")
                {
                    let (pin_start, pin_end) = (child_start + pin_start, child_start + pin_end);
                    if header(source, pin_start).is_some_and(|(head, _)| head == "pin") {
                        pins.push(read(pin_start, pin_end, place)?);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(pins)
}

/// The unit and body style a `"NAME_<unit>_<body style>"` unit name carries.
fn unit_and_body_style(quoted: &str) -> Option<(u32, u32)> {
    let name = copperpour_sexp::parse_sexp(quoted).ok()?;
    let mut parts = name.as_str()?.rsplitn(3, '_');
    let body_style = parts.next()?.parse().ok()?;
    let unit = parts.next()?.parse().ok()?;
    parts.next()?;
    Some((unit, body_style))
}

fn read_pin(
    source: &str,
    start: usize,
    end: usize,
    place: (u32, u32),
    tilde_is_empty: bool,
) -> Result<Pin, String> {
    const BAD: &str = "it holds a pin that does not read as KiCad writes one";
    let (_, head_end) = skip_sexp_token(source, start + 1).ok_or(BAD)?;
    let type_span = skip_sexp_token(source, head_end).ok_or(BAD)?;
    let style_span = skip_sexp_token(source, type_span.1).ok_or(BAD)?;
    let mut name = None;
    let mut number = None;
    let mut at = None;
    let mut length = None;
    let lists: Vec<(usize, usize)> = find_direct_child_blocks(&source[start..end], "pin")
        .into_iter()
        .map(|(from, to)| (start + from, start + to))
        .collect();
    // The pin's items after its style, in order: KiCad reads a bare `hide`
    // and each `(hide yes|no)` as it meets them.
    let mut hidden = false;
    let mut hide_spans = Vec::new();
    let mut index = style_span.1;
    loop {
        let rest = &source[index..end];
        let skipped = rest.len() - rest.trim_start().len();
        index += skipped;
        if index >= end || source[index..].starts_with(')') {
            break;
        }
        if let Some(&(from, to)) = lists.iter().find(|(from, _)| *from == index) {
            if header(source, from).map(|(head, _)| head) == Some("hide") {
                let value = header(source, from).map(|(_, value)| value);
                hidden = value != Some("no");
                hide_spans.push((from, to));
            }
            index = to;
        } else {
            let (from, to) = skip_sexp_token(source, index).ok_or(BAD)?;
            if &source[from..to] == "hide" {
                hidden = true;
                hide_spans.push((from, to));
            }
            index = to;
        }
    }
    for &(child_start, _) in &lists {
        let (_, after_head) = skip_sexp_token(source, child_start + 1).ok_or(BAD)?;
        let first = skip_sexp_token(source, after_head).ok_or(BAD)?;
        // As SCH_PIN::SetName and SetNumber store what the parser hands them.
        let quoted = |span: (usize, usize)| -> Result<(String, (usize, usize)), String> {
            let text = copperpour_sexp::parse_sexp(&source[span.0..span.1]).map_err(|_| BAD)?;
            let mut text = text.as_str().ok_or(BAD)?.replace(' ', "_");
            if tilde_is_empty && text == "~" {
                text.clear();
            }
            Ok((text, span))
        };
        match header(source, child_start).map(|(head, _)| head) {
            Some("name") => name = Some(quoted(first)?),
            Some("number") => number = Some(quoted(first)?),
            Some("at") => {
                let second = skip_sexp_token(source, first.1).ok_or(BAD)?;
                let third = skip_sexp_token(source, second.1).ok_or(BAD)?;
                at = Some([first, second, third]);
            }
            Some("length") => length = Some(first),
            _ => {}
        }
    }
    // After `(length …)`, else `(at …)`, else the style, as the pin is written.
    let anchor = ["length", "at"].iter().find_map(|wanted| {
        lists
            .iter()
            .find(|(from, _)| header(source, *from).is_some_and(|(head, _)| head == *wanted))
    });
    let (hide_at, hide_separator) = match anchor {
        Some(&(from, to)) => {
            let lead = source[..from].trim_end_matches(|c: char| c.is_ascii_whitespace());
            (to, source[lead.len()..from].to_string())
        }
        None => (style_span.1, " ".to_string()),
    };
    let ((name, name_span), (number, number_span)) = name.zip(number).ok_or(BAD)?;
    let at = at.map_or([None; 3], |at| at.map(Some));
    let spans = [
        Some(number_span),
        Some(type_span),
        Some(style_span),
        Some(name_span),
        at[0],
        at[1],
        at[2],
        length,
    ];
    let text = |index: usize| {
        spans[index].map_or(String::new(), |(from, to)| source[from..to].to_string())
    };
    if (4..8).any(|index| spans[index].is_some() && text(index).parse::<f64>().is_err()) {
        return Err(BAD.to_string());
    }
    Ok(Pin {
        unit: place.0,
        body_style: place.1,
        number,
        pin_type: text(1),
        style: text(2),
        name,
        x: text(4),
        y: text(5),
        angle: text(6),
        length: text(7),
        spans,
        block: (start, end),
        hidden,
        hide_spans,
        hide_at,
        hide_separator,
    })
}

/// The symbol a derived symbol's `(extends "PARENT")` names.
pub(super) fn extends(source: &str, start: usize, end: usize) -> Option<String> {
    find_direct_child_blocks(&source[start..end], "symbol")
        .into_iter()
        .find_map(
            |(child_start, _)| match header(source, start + child_start) {
                Some(("extends", parent)) => copperpour_sexp::parse_sexp(parent)
                    .ok()
                    .and_then(|parent| parent.as_str().map(str::to_owned)),
                _ => None,
            },
        )
}

/// The pins whose `part` (unit or body style) is `wanted`, else those common
/// to all (0), as KiCad draws a 0 item in every unit or body style.
fn in_place(pins: Vec<&Pin>, wanted: Option<u32>, part: fn(&Pin) -> u32) -> Vec<&Pin> {
    let Some(wanted) = wanted else {
        return pins;
    };
    let exact: Vec<&Pin> = pins
        .iter()
        .copied()
        .filter(|pin| part(pin) == wanted)
        .collect();
    if exact.is_empty() {
        pins.into_iter().filter(|pin| part(pin) == 0).collect()
    } else {
        exact
    }
}

/// The one pin the request names, refusing a number it does not narrow to one.
fn choose_pin<'p>(
    path: &Path,
    pins: &'p [Pin],
    request: &Request,
    tool: &str,
) -> Result<&'p Pin, CallToolResult> {
    let (symbol, number) = (request.symbol, request.number.as_str());
    let numbered: Vec<&Pin> = pins.iter().filter(|pin| pin.number == number).collect();
    if numbered.is_empty() {
        return Err(invalid_arg(
            "pin_number",
            &format!("symbol '{symbol}' has no pin numbered '{number}'"),
        ));
    }
    let places = |pins: &[&Pin]| pins.iter().map(|pin| pin.place()).collect::<Vec<_>>();
    let in_unit = in_place(numbered.clone(), request.unit, |pin| pin.unit);
    let in_style = in_place(in_unit.clone(), request.body_style, |pin| pin.body_style);
    if in_style.is_empty() {
        return Err(invalid_arg(
            if in_unit.is_empty() {
                "unit"
            } else {
                "body_style"
            },
            &format!(
                "pin '{number}' of symbol '{symbol}' is in {}",
                places(&numbered).join(", ")
            ),
        ));
    }
    // A pin as the selectors see it: its place, current name and connection point.
    let described = |pins: &[&Pin]| {
        pins.iter()
            .map(|pin| {
                let mm = |text: &str| units_of(text).map_or(text.to_string(), mm_text);
                format!(
                    "{} named '{}' at ({}, {})",
                    pin.place(),
                    pin.name,
                    mm(&pin.x),
                    mm(&pin.y)
                )
            })
            .collect::<Vec<_>>()
    };
    let named: Vec<&Pin> = match &request.pin_name {
        Some(name) => in_style
            .iter()
            .copied()
            .filter(|pin| pin.name == *name)
            .collect(),
        None => in_style.clone(),
    };
    if named.is_empty() {
        return Err(invalid_arg(
            "pin_name",
            &format!(
                "no pin numbered '{number}' of symbol '{symbol}' is named '{}'; the pins are {}",
                request.pin_name.as_deref().unwrap_or_default(),
                described(&in_style).join(", ")
            ),
        ));
    }
    let chosen: Vec<&Pin> = match request.pin_at {
        Some((x, y)) => named
            .iter()
            .copied()
            .filter(|pin| units_of(&pin.x) == Some(x) && units_of(&pin.y) == Some(y))
            .collect(),
        None => named.clone(),
    };
    if chosen.is_empty() {
        let (x, y) = request.pin_at.unwrap_or_default();
        return Err(invalid_arg(
            "pin_x",
            &format!(
                "no pin numbered '{number}' of symbol '{symbol}' has its connection point at \
                 ({}, {}); the pins are {}",
                mm_text(x),
                mm_text(y),
                described(&named).join(", ")
            ),
        ));
    }
    let one_point = |pins: &[&Pin]| {
        pins.iter().all(|pin| {
            pin.place() == pins[0].place()
                && pin.name == pins[0].name
                && units_of(&pin.x) == units_of(&pins[0].x)
                && units_of(&pin.y) == units_of(&pins[0].y)
        })
    };
    match chosen.as_slice() {
        [pin] => Ok(pin),
        // Pins that share number, name and connection point: nothing tells them
        // apart, so they stay refused.
        [first, ..] if one_point(&chosen) => Err(unusable(
            path,
            &format!(
                "symbol '{symbol}' has {} pins numbered '{number}' named '{}' at one point in \
                 {}, which {tool} cannot tell apart",
                chosen.len(),
                first.name,
                first.place()
            ),
        )),
        [first, rest @ ..] if rest.iter().all(|pin| pin.place() == first.place()) => {
            Err(CallToolResult::error_kind(
                ToolErrorKind::AmbiguousTarget {
                    target: number.to_string(),
                    candidates: described(&chosen),
                },
                format!(
                    "Symbol '{symbol}' has {} pins numbered '{number}' in {}: {}; give pin_name, \
                     or pin_x and pin_y, to choose one.",
                    chosen.len(),
                    first.place(),
                    described(&chosen).join(", ")
                ),
            ))
        }
        _ => Err(CallToolResult::error_kind(
            ToolErrorKind::AmbiguousTarget {
                target: number.to_string(),
                candidates: places(&chosen),
            },
            format!(
                "Pin '{number}' of symbol '{symbol}' is in {}; give unit and body_style to \
                 choose one.",
                places(&chosen).join(", ")
            ),
        )),
    }
}

/// The chosen pin, the library with it changed, and what changed.
fn prepare_edit(
    path: &Path,
    source: &str,
    request: &Request,
) -> Result<(Pin, String, serde_json::Value), CallToolResult> {
    let pins = editable_pins(path, source, request.symbol, "edit")?;
    refuse_tilde_names(source, request)?;
    let pin = choose_pin(path, &pins, request, "edit_symbol_pin")?;
    let renumbered: Vec<(usize, &str)> = request
        .new_number
        .as_deref()
        .map(|new| (index_of(&pins, pin), new))
        .into_iter()
        .collect();
    if let Some((_, refusal)) = renumber_collision(request.symbol, &pins, &renumbered) {
        return Err(refusal);
    }
    let pin = pin.clone();
    let (edits, changes) = pin_edits(source, &pin, request)?;
    Ok((pin, apply_edits(source.to_string(), edits), changes))
}

/// The pins of `symbol`, a root symbol of the library `source`, which a call
/// may change: a derived symbol is refused, naming the root whose pins it
/// uses, for the caller to `action` there.
fn editable_pins(
    path: &Path,
    source: &str,
    symbol: &str,
    action: &str,
) -> Result<Vec<Pin>, CallToolResult> {
    let root = source.len() - source.trim_start().len();
    if header(source, root).map(|(head, _)| head) != Some("kicad_symbol_lib") {
        return Err(unusable(path, "it is not a (kicad_symbol_lib ...) file"));
    }
    let (start, end) = symbol_block(source, symbol)?;
    if let Some(parent) = extends(source, start, end) {
        return Err(invalid_arg(
            "symbol_name",
            &format!(
                "symbol '{symbol}' extends '{parent}', whose pins it uses; {action} '{parent}'"
            ),
        ));
    }
    symbol_pins(source, start, end).map_err(|reason| unusable(path, &reason))
}

/// A `~` asked as a name or number of a library KiCad reads it in as empty.
fn refuse_tilde_names(source: &str, request: &Request) -> Result<(), CallToolResult> {
    let tilde_is_empty = library_version(source).is_some_and(|version| version < TILDE_IS_TEXT);
    for (key, value) in [("name", &request.name), ("new_number", &request.new_number)] {
        if tilde_is_empty && value.as_deref() == Some("~") {
            return Err(invalid_arg(
                key,
                "this library is older than version 20250318, so KiCad reads '~' in it as \
                 empty; give an empty string for none",
            ));
        }
    }
    Ok(())
}

/// The first of `renumbered`, each a pin of `pins` by index and its new
/// number, whose new number another pin stands for once every renumbering is
/// applied, with its refusal on `new_number`; `None` when there is none. Pins
/// in different body styles may share a number, as KiCad's symbol checker
/// allows.
fn renumber_collision(
    symbol: &str,
    pins: &[Pin],
    renumbered: &[(usize, &str)],
) -> Option<(usize, CallToolResult)> {
    let after = |index: usize| {
        renumbered
            .iter()
            .find(|(at, _)| *at == index)
            .map_or(pins[index].number.as_str(), |(_, new)| *new)
    };
    renumbered
        .iter()
        .enumerate()
        .filter(|(_, (at, new))| *new != pins[*at].number)
        .find_map(|(entry, &(at, new))| {
            let wanted = stacked(new);
            let pin = &pins[at];
            let (other, shared) = (0..pins.len())
                .filter(|&other| other != at && pin.shares_a_body_style(&pins[other]))
                .find_map(|other| {
                    shared_number(&wanted, &stacked(after(other))).map(|shared| (other, shared))
                })?;
            let other_pin = &pins[other];
            let holder = if after(other) == other_pin.number {
                format!(
                    "pin '{}' in {} of symbol '{symbol}' already stands",
                    other_pin.number,
                    other_pin.place()
                )
            } else {
                format!(
                    "pin '{}' in {} of symbol '{symbol}', which this call renumbers to '{}', \
                     would stand",
                    other_pin.number,
                    other_pin.place(),
                    after(other)
                )
            };
            Some((
                entry,
                invalid_arg(
                    "new_number",
                    &format!(
                        "{holder} for number '{shared}', so KiCad's symbol checker would report \
                         the two as duplicates"
                    ),
                ),
            ))
        })
}

/// The edits that set `pin`'s parts as `request` asks, and what changes.
fn pin_edits(
    source: &str,
    pin: &Pin,
    request: &Request,
) -> Result<(Vec<SexpEdit>, serde_json::Value), CallToolResult> {
    let mut edits = Vec::new();
    let mut changes = serde_json::Map::new();
    let asked = parts_as_asked(pin, request);
    for (index, (old, new)) in pin.parts().into_iter().zip(&asked).enumerate() {
        if old == new {
            continue;
        }
        let key = if PARTS[index] == "number" {
            "new_number"
        } else {
            PARTS[index]
        };
        let Some((start, end)) = pin.spans[index] else {
            return Err(invalid_arg(
                key,
                &format!(
                    "pin '{}' in {} writes no {}, which KiCad then defaults; add it in KiCad \
                     before changing it",
                    pin.number,
                    pin.place(),
                    if key == "length" {
                        "(length …)"
                    } else {
                        "(at …)"
                    }
                ),
            ));
        };
        let quoted = matches!(PARTS[index], "number" | "name");
        edits.push(SexpEdit::replace(
            start,
            end,
            if quoted {
                quote_string(new)
            } else {
                new.clone()
            },
        ));
        // Measures and the angle are reported as numbers, as KiCad reads them.
        let value = |text: &str| match PARTS[index] {
            "x" | "y" | "length" => {
                units_of(text).map_or(json!(text), |units| json!(units as f64 / UNITS_PER_MM))
            }
            "angle" => leading_integer(text).map_or(json!(text), |angle| json!(angle)),
            _ => json!(text),
        };
        changes.insert(
            PARTS[index].into(),
            json!({"previous": value(old), "current": value(new)}),
        );
    }
    if let Some(hidden) = request.hidden.filter(|hidden| *hidden != pin.hidden) {
        // Every marker goes, then one is written in the library's own form.
        for &(from, to) in &pin.hide_spans {
            let lead = source[..from].trim_end_matches(|c: char| c.is_ascii_whitespace());
            edits.push(SexpEdit::delete(lead.len(), to));
        }
        if hidden {
            let boolean = library_version(source).is_none_or(|version| version >= BOOLEAN_HIDE);
            let marker = if boolean { "(hide yes)" } else { "hide" };
            edits.push(SexpEdit::insert(
                pin.hide_at,
                format!("{}{marker}", pin.hide_separator),
            ));
        }
        changes.insert(
            "hidden".into(),
            json!({"previous": pin.hidden, "current": hidden}),
        );
    }
    Ok((edits, serde_json::Value::Object(changes)))
}

/// Why `written` is not `before` with only the `edited` pins changed, each as
/// its request asks, or `None` when it is. Each pin's unit, body style and
/// every part a call can set are compared, in file order.
fn readback_mismatch(
    written: &str,
    before: &str,
    symbol: &str,
    edited: &[(&Pin, &Request)],
) -> Option<String> {
    let pins_of = |text: &str| {
        let (start, end) = symbol_block(text, symbol).ok()?;
        symbol_pins(text, start, end).ok()
    };
    let Some(after) = pins_of(written) else {
        return Some(format!("symbol '{symbol}' no longer has readable pins"));
    };
    let Some(original) = pins_of(before) else {
        return Some(format!("symbol '{symbol}' had no readable pins"));
    };
    if after.len() != original.len() {
        return Some("the pin count changed".to_string());
    }
    for (was, now) in original.iter().zip(&after) {
        let (expected, hidden) = match edited.iter().find(|(target, _)| *target == was) {
            Some((_, request)) => (
                parts_as_asked(was, request),
                request.hidden.unwrap_or(was.hidden),
            ),
            None => (was.parts().map(str::to_string), was.hidden),
        };
        if now.unit != was.unit
            || now.body_style != was.body_style
            || now.parts() != expected
            || now.hidden != hidden
        {
            return Some(format!(
                "pin '{}' of {} does not read as asked",
                was.number,
                was.place()
            ));
        }
    }
    None
}

pub(crate) fn delete_tool() -> ToolDef {
    tool!(
        "delete_symbol_pin",
        "Remove one pin of an existing library symbol, chosen as edit_symbol_pin chooses one: \
         by pin_number, with unit or body_style when the number is in more than one unit or \
         body style, and pin_name or pin_x and pin_y when pins share a number in one unit and \
         body style. An ambiguous choice is refused before writing; a derived symbol is \
         refused, since its pins are its root's. Everything else, and the rest of the library, \
         is left as written. The pin is also gone from every symbol that extends the symbol, \
         since their pins are its. Reports the removed pin and those symbols.",
        json!({
            "type": "object",
            "properties": {
                "library_path": { "type": "string", "description": "Path to an existing .kicad_sym library file" },
                "symbol_name": { "type": "string", "description": "Name of the symbol to change" },
                "pin_number": { "type": "string", "description": "Number of the pin to remove, as written in the symbol (for example '1' or 'A3')" },
                "unit": { "type": "integer", "minimum": 0, "description": "Unit holding the pin; 0 for a pin common to all units" },
                "body_style": { "type": "integer", "minimum": 0, "description": "Body style holding the pin: 1 for the first, 2 and up for alternates such as De Morgan, 0 for a pin common to all" },
                "pin_name": { "type": "string", "description": "Current name of the pin, to choose between pins that share pin_number in one unit and body style" },
                "pin_x": { "type": "number", "description": "Current X of the pin's connection point in mm, with pin_y, to choose between pins that share pin_number and name" },
                "pin_y": { "type": "number", "description": "Current Y of the pin's connection point in mm, with pin_x" }
            },
            "required": ["library_path", "symbol_name", "pin_number"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_delete_symbol_pin(args, ctx).await }
    )
}

/// A request that only chooses a pin: `edit_symbol_pin`'s selectors, nothing
/// to set.
fn parse_selection(args: &serde_json::Value) -> Result<Request<'_>, CallToolResult> {
    Ok(Request {
        symbol: super::require_str(args, "symbol_name")?,
        number: super::require_str(args, "pin_number")?.replace(' ', "_"),
        unit: super::opt_u32(args, "unit")?,
        body_style: super::opt_u32(args, "body_style")?,
        pin_name: opt_string(args, "pin_name")?.map(|name| name.replace(' ', "_")),
        pin_at: pin_at_arg(args)?,
        pin_type: None,
        style: None,
        name: None,
        new_number: None,
        x: None,
        y: None,
        angle: None,
        length: None,
        hidden: None,
        keep: Keep::ConnectionPoint,
    })
}

async fn handle_delete_symbol_pin(
    args: &serde_json::Value,
    _ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let path = super::get_path(args, "library_path")?;
    if path.extension().and_then(|extension| extension.to_str()) != Some("kicad_sym") {
        return Ok(unusable(&path, "it does not end in .kicad_sym"));
    }
    let request = match parse_selection(args) {
        Ok(request) => request,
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
    let (removed, replacement, derived) = match prepare_delete(&path, &source, &request) {
        Ok(delete) => delete,
        Err(error) => return Ok(error),
    };
    let check = |text: &str| delete_readback_mismatch(text, &source, request.symbol, &removed);
    if let Some(refusal) = write_checked(&path, &source, replacement, "delete_symbol_pin", check)? {
        return Ok(refusal);
    }

    // Measures and the angle as numbers, as KiCad reads them.
    let measure = |text: &str| units_of(text).map(|units| units as f64 / UNITS_PER_MM);
    Ok(CallToolResult::json(&json!({
        "success": true,
        "library_path": path.display().to_string(),
        "symbol": request.symbol,
        "removed": {
            "number": removed.number,
            "name": removed.name,
            "type": removed.pin_type,
            "style": removed.style,
            "unit": removed.unit,
            "body_style": removed.body_style,
            "x": measure(&removed.x),
            "y": measure(&removed.y),
            "angle": leading_integer(&removed.angle),
            "length": measure(&removed.length),
            "hidden": removed.hidden
        },
        "derived_symbols": derived
    })))
}

/// The chosen pin, the library without it, and the symbols that lose it too
/// ([`derived_from`]): its block goes with the whitespace that leads it, so
/// its line goes and nothing else moves.
fn prepare_delete(
    path: &Path,
    source: &str,
    request: &Request,
) -> Result<(Pin, String, Vec<String>), CallToolResult> {
    let root = source.len() - source.trim_start().len();
    if header(source, root).map(|(head, _)| head) != Some("kicad_symbol_lib") {
        return Err(unusable(path, "it is not a (kicad_symbol_lib ...) file"));
    }
    let (start, end) = symbol_block(source, request.symbol)?;
    if let Some(parent) = extends(source, start, end) {
        return Err(invalid_arg(
            "symbol_name",
            &format!(
                "symbol '{}' extends '{parent}', whose pins it uses; remove the pin from \
                 '{parent}'",
                request.symbol
            ),
        ));
    }
    let pins = symbol_pins(source, start, end).map_err(|reason| unusable(path, &reason))?;
    let pin = choose_pin(path, &pins, request, "delete_symbol_pin")?.clone();
    let (from, to) = find_block_with_leading_whitespace(source, pin.block.0)
        .ok_or_else(|| unusable(path, "it holds a pin whose block does not close"))?;
    Ok((
        pin,
        apply_edits(source.to_string(), vec![SexpEdit::delete(from, to)]),
        derived_from(source, start),
    ))
}

/// The symbols of the library whose pins are those of the root symbol whose
/// block starts at `root`, in library order: each symbol whose `extends`
/// chain reaches it, directly or through other derived symbols. KiCad follows
/// the chain the same way and stops at a cycle (`LIB_SYMBOL::GetRootSymbol`,
/// `eeschema/lib_symbol.cpp`), so a symbol in a cycle that leaves the root out
/// is not listed.
pub(super) fn derived_from(source: &str, root: usize) -> Vec<String> {
    let symbols = symbols(source);
    let Some(root) = symbols.iter().find(|symbol| symbol.start == root) else {
        return Vec::new();
    };
    let parent_of = |name: &str| {
        symbols
            .iter()
            .find(|symbol| symbol.name == name)
            .and_then(|symbol| symbol.extends.as_deref())
    };
    symbols
        .iter()
        .filter(|symbol| {
            let mut visited = std::collections::BTreeSet::from([symbol.name.as_str()]);
            let mut parent = symbol.extends.as_deref();
            while let Some(name) = parent {
                if name == root.name {
                    return true;
                }
                if !visited.insert(name) {
                    return false;
                }
                parent = parent_of(name);
            }
            false
        })
        .map(|symbol| symbol.name.clone())
        .collect()
}

/// Why `written` is not `before` without `removed`, or `None` when it is:
/// every other pin of the symbol is still there, in order, as it was.
fn delete_readback_mismatch(
    written: &str,
    before: &str,
    symbol: &str,
    removed: &Pin,
) -> Option<String> {
    let pins_of = |text: &str| {
        let (start, end) = symbol_block(text, symbol).ok()?;
        symbol_pins(text, start, end).ok()
    };
    let Some(after) = pins_of(written) else {
        return Some(format!("symbol '{symbol}' no longer has readable pins"));
    };
    let Some(original) = pins_of(before) else {
        return Some(format!("symbol '{symbol}' had no readable pins"));
    };
    let kept: Vec<&Pin> = original.iter().filter(|pin| *pin != removed).collect();
    if kept.len() + 1 != original.len() || after.len() != kept.len() {
        return Some("not exactly one pin was removed".to_string());
    }
    for (was, now) in kept.iter().zip(&after) {
        if now.unit != was.unit
            || now.body_style != was.body_style
            || now.parts() != was.parts()
            || now.hidden != was.hidden
        {
            return Some(format!(
                "pin '{}' in {} changed, which delete_symbol_pin does not do",
                was.number,
                was.place()
            ));
        }
    }
    None
}

#[path = "symbol_pin_add.rs"]
mod add;
pub(crate) use add::add_tool;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::handler::McpHandler;
    use crate::tools::ServerConfig;

    /// KiCad's stock `74xx` library, read from the installed KiCad rather than
    /// committed, because KiCad's libraries are CC BY-SA, as `symbol_fields`'
    /// tests read theirs. Its 74LS00 has four gates, each drawn in two body
    /// styles whose pins carry opposite graphic styles, and a power unit common
    /// to both (`74LS00_5_0`); its 7400 extends 74LS00. `None`, and the test
    /// skips, without an installed KiCad or when the library has lost that shape.
    fn stock_74xx() -> Option<String> {
        let Some(dir) = super::super::symbol_fields::tests::installed_symbol_dir() else {
            eprintln!("SKIP: no installed KiCad symbol library");
            return None;
        };
        let path = dir.join("74xx.kicad_sym");
        let Ok(library) = std::fs::read_to_string(&path) else {
            eprintln!("SKIP: {} is not installed", path.display());
            return None;
        };
        let shape = [
            "(symbol \"74LS00_1_2\"",
            "(symbol \"74LS00_5_0\"",
            "(extends \"74LS00\")",
        ];
        if !shape.iter().all(|part| library.contains(part)) {
            eprintln!("SKIP: {} no longer draws 74LS00 so", path.display());
            return None;
        }
        Some(library)
    }

    async fn call(arguments: serde_json::Value) -> serde_json::Value {
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 113, "method": "tools/call",
                "params": {"name": "edit_symbol_pin", "arguments": arguments}
            }))
            .await
            .unwrap()
            .result
            .unwrap();
        let mut body: serde_json::Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        body["is_error"] = response["isError"].clone();
        body
    }

    fn library_with(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("74xx.kicad_sym");
        std::fs::write(&path, content).unwrap();
        (dir, path)
    }

    /// The index, old text and new text of each line of `a` that `b` changes;
    /// both must have as many lines.
    fn changed_lines<'t>(a: &'t str, b: &'t str) -> Vec<(usize, &'t str, &'t str)> {
        assert_eq!(a.lines().count(), b.lines().count());
        a.lines()
            .zip(b.lines())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .map(|(index, (a, b))| (index, a, b))
            .collect()
    }

    /// The indices of the `(pin …` and `(name …` lines of pin `number` in the
    /// unit block `unit`, found by text alone, apart from the tool's reading.
    fn pin_lines(library: &str, unit: &str, number: &str) -> (usize, usize) {
        let lines: Vec<&str> = library.lines().collect();
        let opens = format!("(symbol \"{unit}\"");
        let start = lines.iter().position(|line| line.trim() == opens).unwrap();
        let numbered = format!("(number \"{number}\"");
        let at = start
            + lines[start..]
                .iter()
                .position(|line| line.trim() == numbered)
                .unwrap();
        let pin = (start..at)
            .rev()
            .find(|&index| lines[index].trim_start().starts_with("(pin "))
            .unwrap();
        let name = (pin..at)
            .find(|&index| lines[index].trim_start().starts_with("(name "))
            .unwrap();
        (pin, name)
    }

    /// The index of the first line opening `(head …` in pin `number` of the
    /// unit block `unit`, by text alone.
    fn pin_line(library: &str, unit: &str, number: &str, head: &str) -> usize {
        let (pin, _) = pin_lines(library, unit, number);
        let opens = format!("({head} ");
        library
            .lines()
            .enumerate()
            .skip(pin)
            .find(|(_, line)| line.trim_start().starts_with(&opens))
            .unwrap()
            .0
    }

    /// `text` with line `index` replaced by `line`, line endings kept.
    fn with_line(text: &str, index: usize, line: &str) -> String {
        text.split_inclusive('\n')
            .enumerate()
            .map(|(at, old)| {
                if at == index {
                    format!("{line}{}", &old[old.trim_end_matches(['\r', '\n']).len()..])
                } else {
                    old.to_string()
                }
            })
            .collect()
    }

    /// With KiCad 10.0.6's library, `kicad-cli sym upgrade --force` of this
    /// call's output differs from the same resave of the untouched library in
    /// this one line: KiCad reads the edit as written.
    #[tokio::test]
    async fn a_rename_changes_that_pin_and_no_other_byte() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 1, "body_style": 1, "name": "A"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!((&body["unit"], &body["body_style"]), (&json!(1), &json!(1)));
        assert_eq!(
            body["changes"],
            json!({"name": {"previous": "", "current": "A"}})
        );
        let (_, name) = pin_lines(&stock, "74LS00_1_1", "1");
        assert_eq!(
            changed_lines(&stock, &std::fs::read_to_string(&path).unwrap()),
            [(name, "\t\t\t\t(name \"\"", "\t\t\t\t(name \"A\"")]
        );
    }

    /// As above, KiCad 10.0.6's resave differs from its resave of the untouched
    /// library in these two lines, with the space written as `_`.
    #[tokio::test]
    async fn type_style_and_name_change_on_one_pin() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "3",
            "unit": 1, "body_style": 2, "type": "open_collector",
            "style": "inverted", "name": "~{Y} \"OC\""
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["changes"],
            json!({
                "type": {"previous": "output", "current": "open_collector"},
                "style": {"previous": "line", "current": "inverted"},
                "name": {"previous": "", "current": "~{Y}_\"OC\""}
            })
        );
        let (pin, name) = pin_lines(&stock, "74LS00_1_2", "3");
        assert_eq!(
            changed_lines(&stock, &std::fs::read_to_string(&path).unwrap()),
            [
                (
                    pin,
                    "\t\t\t(pin output line",
                    "\t\t\t(pin open_collector inverted"
                ),
                (
                    name,
                    "\t\t\t\t(name \"\"",
                    "\t\t\t\t(name \"~{Y}_\\\"OC\\\"\""
                )
            ]
        );
    }

    #[tokio::test]
    async fn a_number_in_one_place_needs_no_unit() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "14", "name": "VDD"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!((&body["unit"], &body["body_style"]), (&json!(5), &json!(0)));
        let (_, name) = pin_lines(&stock, "74LS00_5_0", "14");
        assert_eq!(
            changed_lines(&stock, &std::fs::read_to_string(&path).unwrap()),
            [(name, "\t\t\t\t(name \"VCC\"", "\t\t\t\t(name \"VDD\"")]
        );
    }

    /// Pin 7 is in 74LS00_5_0, common to both body styles, so either names it.
    #[tokio::test]
    async fn a_pin_common_to_all_body_styles_is_in_each() {
        let Some(stock) = stock_74xx() else { return };
        let (_, name) = pin_lines(&stock, "74LS00_5_0", "7");
        for body_style in [0, 1, 2] {
            let (_dir, path) = library_with(&stock);
            let body = call(json!({
                "library_path": path, "symbol_name": "74LS00", "pin_number": "7",
                "unit": 5, "body_style": body_style, "name": "VSS"
            }))
            .await;
            assert_ne!(body["is_error"], true, "{body_style}: {body}");
            assert_eq!(body["body_style"], 0, "{body_style}: {body}");
            assert_eq!(
                changed_lines(&stock, &std::fs::read_to_string(&path).unwrap()),
                [(name, "\t\t\t\t(name \"GND\"", "\t\t\t\t(name \"VSS\"")]
            );
        }
    }

    #[tokio::test]
    async fn a_pin_already_as_asked_writes_nothing() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "7",
            "type": "power_in"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["changes"], json!({}));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), stock);
    }

    /// Before version 20250318 KiCad reads a pin named `~` as unnamed.
    #[tokio::test]
    async fn an_older_library_s_tilde_is_an_empty_name() {
        let Some(stock) = stock_74xx() else { return };
        let version = stock
            .lines()
            .position(|line| line.starts_with("\t(version "))
            .unwrap();
        let (_, name) = pin_lines(&stock, "74LS00_1_1", "1");
        let older = with_line(
            &with_line(&stock, version, "\t(version 20231120)"),
            name,
            "\t\t\t\t(name \"~\"",
        );
        let (_dir, path) = library_with(&older);
        let pin_1 = json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 1, "body_style": 1
        });
        let mut unnamed = pin_1.clone();
        unnamed["name"] = json!("");
        let body = call(unnamed).await;
        assert_eq!(body["changes"], json!({}), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), older);

        let mut named = pin_1;
        named["name"] = json!("A");
        let body = call(named).await;
        assert_eq!(
            body["changes"],
            json!({"name": {"previous": "", "current": "A"}}),
            "{body}"
        );
    }

    /// KiCad reads a pin written directly under a symbol as unit 1, body style 1.
    #[tokio::test]
    async fn a_pin_directly_under_the_symbol_is_unit_1() {
        const BARE: &str = "(kicad_symbol_lib\n\t(version 20251024)\n\t(symbol \"BARE\"\n\t\t(pin passive line\n\t\t\t(at 0 0 0)\n\t\t\t(length 2.54)\n\t\t\t(name \"P\")\n\t\t\t(number \"1\")\n\t\t)\n\t)\n)\n";
        let (_dir, path) = library_with(BARE);
        let body = call(json!({
            "library_path": path, "symbol_name": "BARE", "pin_number": "1",
            "unit": 1, "body_style": 1, "name": "Q"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            BARE.replace("(name \"P\")", "(name \"Q\")")
        );
    }

    #[tokio::test]
    async fn refusals_name_the_argument_and_leave_the_file_alone() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        for (arguments, field, says) in [
            (
                json!({"pin_number": "1", "unit": 2, "name": "A"}),
                "unit",
                "is in unit 1 body style 1, unit 1 body style 2",
            ),
            (
                json!({"pin_number": "1", "unit": 1, "body_style": 3, "name": "A"}),
                "body_style",
                "is in unit 1 body style 1, unit 1 body style 2",
            ),
            (
                json!({"pin_number": "99", "name": "A"}),
                "pin_number",
                "no pin numbered '99'",
            ),
            (
                json!({"symbol_name": "NOPE", "pin_number": "1", "name": "A"}),
                "symbol_name",
                "no symbol named 'NOPE'",
            ),
            (
                json!({"symbol_name": "7400", "pin_number": "1", "name": "A"}),
                "symbol_name",
                "extends '74LS00'",
            ),
            (
                json!({"pin_number": "7", "type": "sink"}),
                "type",
                "is not one of",
            ),
            (
                json!({"pin_number": "7", "style": "round"}),
                "style",
                "is not one of",
            ),
            (
                json!({"pin_number": "7", "angle": 45}),
                "angle",
                "is not one of",
            ),
            (
                json!({"pin_number": "7", "length": -1}),
                "length",
                "minimum",
            ),
            (json!({"pin_number": "7", "x": "far"}), "x", "not of type"),
            (
                json!({"pin_number": "7"}),
                "pin_change",
                "supply at least one",
            ),
        ] {
            let mut arguments = arguments;
            arguments["library_path"] = json!(path);
            if arguments.get("symbol_name").is_none() {
                arguments["symbol_name"] = json!("74LS00");
            }
            let body = call(arguments.clone()).await;
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{arguments}: {body}"
            );
            assert_eq!(body["error"]["field"], field, "{arguments}: {body}");
            assert!(body.to_string().contains(says), "{arguments}: {body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), stock);
        }
    }

    /// KiCad 10.0.6 reads the renumbered pin. Its next save also moves the pin
    /// into number order (`SCH_PIN::compare`), as the tool does not.
    #[tokio::test]
    async fn a_renumber_changes_that_number_only() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 1, "body_style": 1, "new_number": "15"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["changes"],
            json!({"number": {"previous": "1", "current": "15"}})
        );
        let number = pin_line(&stock, "74LS00_1_1", "1", "number");
        assert_eq!(
            changed_lines(&stock, &std::fs::read_to_string(&path).unwrap()),
            [(number, "\t\t\t\t(number \"1\"", "\t\t\t\t(number \"15\"")]
        );

        // A space is written as '_', as KiCad's SCH_PIN::SetNumber stores it.
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "15",
            "new_number": "B 15"
        }))
        .await;
        assert_eq!(
            body["changes"],
            json!({"number": {"previous": "15", "current": "B_15"}}),
            "{body}"
        );
    }

    /// KiCad's symbol checker reports two pins with one number as duplicates
    /// across units, and across body styles where one is common to all; a
    /// stacked number counts as each number it stands for.
    #[tokio::test]
    async fn a_renumber_onto_another_pin_s_number_is_refused() {
        let Some(stock) = stock_74xx() else { return };
        let fourteen = pin_line(&stock, "74LS00_5_0", "14", "number");
        let stacked = with_line(&stock, fourteen, "\t\t\t\t(number \"[14-16]\"");
        for (library, new_number, holder) in [
            (stock.as_str(), "2", "pin '2' in unit 1 body style 1"),
            (stock.as_str(), "4", "pin '4' in unit 2 body style 1"),
            (stock.as_str(), "14", "pin '14' in unit 5 body style 0"),
            (
                stacked.as_str(),
                "15",
                "pin '[14-16]' in unit 5 body style 0",
            ),
        ] {
            let (_dir, path) = library_with(library);
            let body = call(json!({
                "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
                "unit": 1, "body_style": 1, "new_number": new_number
            }))
            .await;
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{new_number}: {body}"
            );
            assert_eq!(body["error"]["field"], "new_number", "{new_number}: {body}");
            assert!(body.to_string().contains(holder), "{new_number}: {body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), library);
        }
    }

    /// The two drawings of a De Morgan pin may share a number: KiCad does not
    /// count pins in different body styles as duplicates.
    #[tokio::test]
    async fn a_number_in_the_other_body_style_is_not_a_duplicate() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        for body_style in [1, 2] {
            let body = call(json!({
                "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
                "unit": 1, "body_style": body_style, "new_number": "15"
            }))
            .await;
            assert_ne!(body["is_error"], true, "{body_style}: {body}");
        }
        let numbers = [("74LS00_1_1", "1"), ("74LS00_1_2", "1")]
            .map(|(unit, number)| pin_line(&stock, unit, number, "number"));
        assert_eq!(
            changed_lines(&stock, &std::fs::read_to_string(&path).unwrap()),
            numbers.map(|line| (line, "\t\t\t\t(number \"1\"", "\t\t\t\t(number \"15\""))
        );
    }

    /// With KiCad 10.0.6's library, `kicad-cli sym upgrade --force` of this
    /// output differs from the same resave of the untouched library in exactly
    /// these two lines. A part already at the asked value is not reported.
    #[tokio::test]
    async fn position_angle_and_length_change_on_one_pin() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 1, "body_style": 1,
            "x": -10.16, "y": 2.54, "angle": 90, "length": 6.35
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["changes"],
            json!({
                "x": {"previous": -7.62, "current": -10.16},
                "angle": {"previous": 0, "current": 90},
                "length": {"previous": 3.81, "current": 6.35}
            })
        );
        let at = pin_line(&stock, "74LS00_1_1", "1", "at");
        let length = pin_line(&stock, "74LS00_1_1", "1", "length");
        assert_eq!(
            changed_lines(&stock, &std::fs::read_to_string(&path).unwrap()),
            [
                (
                    at,
                    "\t\t\t\t(at -7.62 2.54 0)",
                    "\t\t\t\t(at -10.16 2.54 90)"
                ),
                (length, "\t\t\t\t(length 3.81)", "\t\t\t\t(length 6.35)")
            ]
        );
    }

    /// Pin 1 is drawn in both body styles of unit 1. Pin 4 renumbered 1 puts
    /// the number in unit 2 as well; pin 2 renumbered 1 puts it twice in each
    /// place of unit 1.
    #[tokio::test]
    async fn an_ambiguous_number_is_refused_until_a_place_names_one_pin() {
        let Some(stock) = stock_74xx() else { return };
        let several_units = stock.replace("(number \"4\"", "(number \"1\"");
        let twice_in_one = stock.replace("(number \"2\"", "(number \"1\"");
        for (library, place, candidates) in [
            (
                stock.as_str(),
                json!({}),
                json!(["unit 1 body style 1", "unit 1 body style 2"]),
            ),
            (
                stock.as_str(),
                json!({"unit": 1}),
                json!(["unit 1 body style 1", "unit 1 body style 2"]),
            ),
            (
                several_units.as_str(),
                json!({}),
                json!([
                    "unit 1 body style 1",
                    "unit 1 body style 2",
                    "unit 2 body style 1",
                    "unit 2 body style 2"
                ]),
            ),
        ] {
            let (_dir, path) = library_with(library);
            let mut arguments = place.clone();
            arguments["library_path"] = json!(path);
            arguments["symbol_name"] = json!("74LS00");
            arguments["pin_number"] = json!("1");
            arguments["name"] = json!("A");
            let body = call(arguments).await;
            assert_eq!(body["error"]["kind"], "ambiguous_target", "{place}: {body}");
            assert_eq!(body["error"]["candidates"], candidates, "{place}: {body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), library);
        }

        let (_dir, path) = library_with(&several_units);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 2, "body_style": 1, "name": "A"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!((&body["unit"], &body["body_style"]), (&json!(2), &json!(1)));

        // Two pins numbered 1 in one place, both unnamed: their connection
        // points tell them apart (#626).
        let (_dir, path) = library_with(&twice_in_one);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 1, "body_style": 1, "name": "A"
        }))
        .await;
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(
            body["error"]["candidates"],
            json!([
                "unit 1 body style 1 named '' at (-7.62, 2.54)",
                "unit 1 body style 1 named '' at (-7.62, -2.54)"
            ]),
            "{body}"
        );
        assert!(
            body.to_string()
                .contains("give pin_name, or pin_x and pin_y"),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), twice_in_one);

        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 1, "body_style": 1, "pin_x": -7.62, "pin_y": -2.54, "new_number": "2"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["changes"],
            json!({"number": {"previous": "1", "current": "2"}}),
            "{body}"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        let changed = changed_lines(&twice_in_one, &written);
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(
            (changed[0].1.trim(), changed[0].2.trim()),
            ("(number \"1\"", "(number \"2\"")
        );
        let at = pin_line(&twice_in_one, "74LS00_1_1", "1", "at");
        assert!(
            changed[0].0 > at,
            "the second pin numbered 1 is the one renumbered"
        );
    }

    /// KiCad's stock `Video` library, read from the installed KiCad as
    /// [`stock_74xx`] reads its library. Its TDA1950 has two pins numbered 14
    /// in its one unit, `C` and `+12`, and none numbered 15: the duplicate
    /// KiCad's symbol checker reports. `None`, and the test skips, without an
    /// installed KiCad or when the library no longer draws TDA1950 so.
    fn stock_video() -> Option<String> {
        let Some(dir) = super::super::symbol_fields::tests::installed_symbol_dir() else {
            eprintln!("SKIP: no installed KiCad symbol library");
            return None;
        };
        let path = dir.join("Video.kicad_sym");
        let Ok(library) = std::fs::read_to_string(&path) else {
            eprintln!("SKIP: {} is not installed", path.display());
            return None;
        };
        let (start, end) = symbol_block(&library, "TDA1950").ok()?;
        let tda1950 = &library[start..end];
        if tda1950.matches("(number \"14\"").count() != 2
            || tda1950.contains("(number \"15\"")
            || !tda1950.contains("(name \"+12\"")
        {
            eprintln!("SKIP: {} no longer draws TDA1950 so", path.display());
            return None;
        }
        Some(library)
    }

    /// #626: stock TDA1950's two pins numbered 14 differ in name, so
    /// `pin_name` chooses one. Renumbering `+12` to the free 15 changes that
    /// number and no other byte, and the answer names the pin chosen.
    #[tokio::test]
    async fn a_pin_name_chooses_between_pins_sharing_a_number() {
        let Some(stock) = stock_video() else { return };
        let (_dir, path) = library_with(&stock);
        let body = call(json!({
            "library_path": path, "symbol_name": "TDA1950", "pin_number": "14",
            "new_number": "15"
        }))
        .await;
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(
            body["error"]["candidates"],
            json!([
                "unit 1 body style 1 named 'C' at (12.7, 24.13)",
                "unit 1 body style 1 named '+12' at (30.48, 13.97)"
            ]),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), stock);

        let body = call(json!({
            "library_path": path, "symbol_name": "TDA1950", "pin_number": "14",
            "pin_name": "+12", "new_number": "15"
        }))
        .await;

        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["pin_name"], "+12", "{body}");
        assert_eq!(
            body["changes"],
            json!({"number": {"previous": "14", "current": "15"}}),
            "{body}"
        );
        let written = std::fs::read_to_string(&path).unwrap();
        let changed = changed_lines(&stock, &written);
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert_eq!(changed[0].1.trim(), "(number \"14\"");
        assert_eq!(changed[0].2.trim(), "(number \"15\"");
        let lines: Vec<&str> = stock.lines().collect();
        let name = lines[..changed[0].0]
            .iter()
            .rev()
            .find(|line| line.trim_start().starts_with("(name "))
            .unwrap();
        assert_eq!(name.trim(), "(name \"+12\"", "the renumbered pin is +12");
    }

    /// Pins that share number, name and connection point stay refused: no
    /// selector tells them apart (#626).
    #[tokio::test]
    async fn pins_at_one_point_with_one_name_stay_refused() {
        let Some(stock) = stock_74xx() else { return };
        let twice_in_one = stock.replace("(number \"2\"", "(number \"1\"");
        // The pin numbered 2 in the stock library is the second pin numbered 1
        // here; its (at …) line is moved onto the first's. The replacement keeps
        // every line where it was.
        let first = pin_line(&stock, "74LS00_1_1", "1", "at");
        let second = pin_line(&stock, "74LS00_1_1", "2", "at");
        let lines: Vec<&str> = twice_in_one.lines().collect();
        let indent = &lines[second][..lines[second].len() - lines[second].trim_start().len()];
        let one_point = with_line(
            &twice_in_one,
            second,
            &format!("{indent}{}", lines[first].trim()),
        );
        let (_dir, path) = library_with(&one_point);

        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "1",
            "unit": 1, "body_style": 1, "pin_name": "", "new_number": "2"
        }))
        .await;

        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert!(
            body.to_string()
                .contains("has 2 pins numbered '1' named '' at one point in unit 1 body style 1"),
            "{body}"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), one_point);
    }

    /// A selector that matches no pin, or a connection point given by half,
    /// is refused naming its argument, and nothing is written.
    #[tokio::test]
    async fn selectors_that_match_no_pin_are_refused() {
        let Some(stock) = stock_video() else { return };
        let (_dir, path) = library_with(&stock);
        for (selectors, field, says) in [
            (
                json!({"pin_name": "VCC"}),
                "pin_name",
                "no pin numbered '14' of symbol 'TDA1950' is named 'VCC'",
            ),
            (
                json!({"pin_name": "+12", "pin_x": 12.7, "pin_y": 24.13}),
                "pin_x",
                "has its connection point at (12.7, 24.13)",
            ),
            (
                json!({"pin_x": 12.7}),
                "pin_y",
                "give pin_x and pin_y together",
            ),
            (
                json!({"pin_y": 24.13}),
                "pin_x",
                "give pin_x and pin_y together",
            ),
        ] {
            let mut arguments = selectors.clone();
            arguments["library_path"] = json!(path);
            arguments["symbol_name"] = json!("TDA1950");
            arguments["pin_number"] = json!("14");
            arguments["new_number"] = json!("15");
            let body = call(arguments).await;
            assert_eq!(
                body["error"]["kind"], "invalid_argument",
                "{selectors}: {body}"
            );
            assert_eq!(body["error"]["field"], field, "{selectors}: {body}");
            assert!(body.to_string().contains(says), "{selectors}: {body}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), stock);
        }
    }

    #[tokio::test]
    async fn a_symbol_named_twice_is_left_alone() {
        let Some(stock) = stock_74xx() else { return };
        let duplicated = stock.replace("(symbol \"7400\"", "(symbol \"74LS00\"");
        let (_dir, path) = library_with(&duplicated);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "7", "name": "A"
        }))
        .await;
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), duplicated);
    }

    #[tokio::test]
    async fn a_file_that_is_not_a_library_is_left_alone() {
        let board = "(kicad_pcb (version 20241229))\n";
        let (_dir, path) = library_with(board);
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "7", "name": "A"
        }))
        .await;
        assert_eq!(body["error"]["kind"], "handler_error", "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), board);
        let dir = tempfile::tempdir().unwrap();
        let body = call(json!({
            "library_path": dir.path().join("missing.kicad_sym"),
            "symbol_name": "74LS00", "pin_number": "7", "name": "A"
        }))
        .await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
    }

    #[tokio::test]
    async fn a_library_saved_after_the_read_is_left_as_saved() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let newer = stock.replace("(name \"VCC\"", "(name \"VCC1\"");
        crate::tools::write_hook::set(newer.clone());
        let body = call(json!({
            "library_path": path, "symbol_name": "74LS00", "pin_number": "7", "name": "VSS"
        }))
        .await;
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    // The tests below need no installed KiCad, so CI runs them.

    /// `create_symbol` output resaved by KiCad 10.0.6, committed for
    /// `symbol_fields`' tests. FIELDS_BARE_0_1 holds pin 1 (VCC, at -8.89 0 0)
    /// and pin 2 (GND, at 8.89 0 180), each 2.54 long.
    const OURS: &str = include_str!("../../tests/fixtures/symbol_fields_kicad10.kicad_sym");
    /// KiCad's stock Fiber_Optic library at 7.0.10, committed for
    /// `symbol_fields`' tests: version 20220914, each pin on one line.
    const KICAD7: &str = include_str!("../../tests/fixtures/fiber_optic_kicad7.kicad_sym");

    #[tokio::test]
    async fn renumber_move_and_resize_one_pin() {
        let (_dir, path) = library_with(OURS);
        let body = call(json!({
            "library_path": path, "symbol_name": "FIELDS_BARE", "pin_number": "1",
            "new_number": "3", "x": -10.16, "y": 2.54, "angle": 0, "length": 3.81
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["changes"],
            json!({
                "number": {"previous": "1", "current": "3"},
                "x": {"previous": -8.89, "current": -10.16},
                "y": {"previous": 0.0, "current": 2.54},
                "length": {"previous": 2.54, "current": 3.81}
            })
        );
        let line = |head| pin_line(OURS, "FIELDS_BARE_0_1", "1", head);
        assert_eq!(
            changed_lines(OURS, &std::fs::read_to_string(&path).unwrap()),
            [
                (
                    line("at"),
                    "\t\t\t\t(at -8.89 0 0)",
                    "\t\t\t\t(at -10.16 2.54 0)"
                ),
                (
                    line("length"),
                    "\t\t\t\t(length 2.54)",
                    "\t\t\t\t(length 3.81)"
                ),
                (
                    line("number"),
                    "\t\t\t\t(number \"1\"",
                    "\t\t\t\t(number \"3\""
                )
            ]
        );
    }

    /// KiCad keeps 0.0001 mm, so a value it would read the same is no change,
    /// whatever its text; nor is the pin's own number.
    #[tokio::test]
    async fn what_kicad_reads_the_same_writes_nothing() {
        let at = pin_line(OURS, "FIELDS_BARE_0_1", "1", "at");
        let padded = with_line(OURS, at, "\t\t\t\t(at -8.890 0 0.0)");
        let (_dir, path) = library_with(&padded);
        let body = call(json!({
            "library_path": path, "symbol_name": "FIELDS_BARE", "pin_number": "1",
            "new_number": "1", "x": -8.89001, "y": -0.00001, "angle": 0, "length": 2.54
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["changes"], json!({}));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), padded);
    }

    /// Pin 2's number is set in memory, pin 1 renumbered against it. A stacked
    /// number collides through any number it stands for, as KiCad expands it;
    /// a malformed one is taken whole, and a long range costs nothing.
    #[tokio::test]
    async fn a_renumber_collides_through_stacked_numbers() {
        let two = pin_line(OURS, "FIELDS_BARE_0_1", "2", "number");
        for (held, asked, shared) in [
            ("2", "2", Some("2")),
            ("[2-4]", "3", Some("3")),
            ("4", "[3-5]", Some("4")),
            ("[5-7]", "[6-9]", Some("6")),
            ("[A1-A3]", "A2", Some("A2")),
            ("[A1-A3]", "A02", None),
            ("[3-1]", "3", None),
            ("[1-99999999999]", "5", Some("5")),
            ("2", "[100-99999999999]", None),
        ] {
            let library = with_line(OURS, two, &format!("\t\t\t\t(number \"{held}\""));
            let (_dir, path) = library_with(&library);
            let body = call(json!({
                "library_path": path, "symbol_name": "FIELDS_BARE", "pin_number": "1",
                "new_number": asked
            }))
            .await;
            match shared {
                Some(shared) => {
                    assert_eq!(
                        body["error"]["field"], "new_number",
                        "{held} {asked}: {body}"
                    );
                    let says = format!("already stands for number '{shared}'");
                    assert!(body.to_string().contains(&says), "{held} {asked}: {body}");
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), library);
                }
                None => assert_ne!(body["is_error"], true, "{held} {asked}: {body}"),
            }
        }
    }

    /// KiCad's own vectors, `qa/tests/eeschema/test_stacked_pin_conversion.cpp`.
    #[test]
    fn stacked_numbers_read_as_kicad_reads_them() {
        let one = |number: &str| Stacked::One(number.to_string());
        let run = |first, last| Stacked::Run(String::new(), first, last);
        assert_eq!(stacked("[1,2,3]"), [one("1"), one("2"), one("3")]);
        assert_eq!(stacked("[5-7]"), [run(5, 7)]);
        assert_eq!(stacked("[1,3,5-7]"), [one("1"), one("3"), run(5, 7)]);
        assert_eq!(stacked("1"), [one("1")]);
        assert_eq!(stacked("[1,2"), [one("[1,2")]);
    }

    /// KiCad 7 writes a pin's at, length and hide on one line.
    #[tokio::test]
    async fn a_single_line_pin_changes_in_place() {
        const OLD: &str = "(pin no_connect line (at -7.62 5.08 0) (length 2.54) hide";
        const NEW: &str = "(pin no_connect line (at -10.16 5.08 0) (length 5.08) hide";
        let (_dir, path) = library_with(KICAD7);
        let body = call(json!({
            "library_path": path, "symbol_name": "AFBR-1624Z", "pin_number": "2",
            "x": -10.16, "length": 5.08, "new_number": "9"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        let at = KICAD7.find(OLD).unwrap();
        let number = at + KICAD7[at..].find("(number \"2\"").unwrap();
        let mut expected = KICAD7.to_string();
        expected.replace_range(number..number + 11, "(number \"9\"");
        expected.replace_range(at..at + OLD.len(), NEW);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);
    }

    /// The Fiber_Optic library is version 20220914, before '~' was text.
    #[tokio::test]
    async fn a_tilde_kicad_would_read_as_empty_is_refused() {
        let (_dir, path) = library_with(KICAD7);
        for field in ["name", "new_number"] {
            let mut arguments = json!({
                "library_path": path, "symbol_name": "AFBR-1624Z", "pin_number": "2"
            });
            arguments[field] = json!("~");
            let body = call(arguments).await;
            assert_eq!(body["error"]["field"], field, "{body}");
            assert!(
                body.to_string().contains("reads '~' in it as empty"),
                "{body}"
            );
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD7);
    }

    /// KiCad defaults a pin's missing (length …); its other parts still change.
    #[tokio::test]
    async fn a_pin_without_a_length_takes_every_other_edit() {
        let length = pin_line(OURS, "FIELDS_BARE_0_1", "1", "length");
        let library = with_line(OURS, length, "");
        let (_dir, path) = library_with(&library);
        let body = call(json!({
            "library_path": path, "symbol_name": "FIELDS_BARE", "pin_number": "1",
            "length": 5.08
        }))
        .await;
        assert_eq!(body["error"]["field"], "length", "{body}");
        assert!(body.to_string().contains("writes no (length …)"), "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), library);
        let body = call(json!({
            "library_path": path, "symbol_name": "FIELDS_BARE", "pin_number": "1",
            "type": "passive"
        }))
        .await;
        assert_eq!(
            body["changes"],
            json!({"type": {"previous": "power_in", "current": "passive"}}),
            "{body}"
        );
    }

    /// The handler checks what the schema checks, for a call that reaches it
    /// directly.
    #[test]
    fn arguments_are_checked_without_the_schema() {
        let field_of = |error: CallToolResult| {
            let crate::mcp::protocol::ToolContent::Text { text } = &error.content[0] else {
                panic!("a refusal carries text");
            };
            serde_json::from_str::<serde_json::Value>(text).unwrap()["error"]["field"].clone()
        };
        for (extra, field) in [
            (json!({"angle": 45}), "angle"),
            (json!({"length": -1}), "length"),
            (json!({"x": "far"}), "x"),
            (json!({"y": 1e9}), "y"),
            (json!({"new_number": 5}), "new_number"),
            (json!({}), "pin_change"),
        ] {
            let mut arguments = json!({"symbol_name": "S", "pin_number": "1"});
            for (key, value) in extra.as_object().unwrap() {
                arguments[key] = value.clone();
            }
            let Err(error) = parse_request(&arguments) else {
                panic!("{arguments} was taken");
            };
            assert_eq!(field_of(error), field, "{arguments}");
        }
    }

    /// KiCad stores a space in a pin name as '_', so pin_name is read the
    /// same way: "Data in" selects the pin named Data_in.
    #[tokio::test]
    async fn a_pin_name_with_a_space_selects_the_pin_named_with_an_underscore() {
        let (_dir, path) = library_with(KICAD7);
        let body = call(json!({
            "library_path": path, "symbol_name": "AFBR-1624Z", "pin_number": "4",
            "pin_name": "Data in", "type": "output"
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["pin_name"], "Data_in", "{body}");
        assert_eq!(
            body["changes"]["type"],
            json!({ "previous": "input", "current": "output" })
        );
    }

    /// KiCad 10 writes a hidden pin's `(hide yes)` after its length. Showing
    /// stock 74ALVC164245's hidden GND pin 10 removes that line alone, and
    /// hiding it again gives back KiCad's own library byte for byte.
    #[tokio::test]
    async fn a_stock_hidden_pin_is_shown_and_hidden_again_as_kicad_writes_it() {
        let Some(stock) = stock_74xx() else { return };
        let (_dir, path) = library_with(&stock);
        let pin = json!({
            "library_path": path, "symbol_name": "74ALVC164245", "pin_number": "10"
        });
        let mut show = pin.clone();
        show["hidden"] = json!(false);
        let body = call(show).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["changes"],
            json!({ "hidden": { "previous": true, "current": false } })
        );
        let shown = std::fs::read_to_string(&path).unwrap();
        let start = stock.find("(symbol \"74ALVC164245_1_1\"").unwrap();
        let number = start + stock[start..].find("(number \"10\"").unwrap();
        let hide = stock[..number].rfind("(hide yes)").unwrap();
        // The line break before it goes too, LF or CRLF as the library has it.
        let line_start = stock[..hide].trim_end().len();
        let mut expected = stock.clone();
        expected.replace_range(line_start..hide + "(hide yes)".len(), "");
        assert!(shown == expected, "only the pin's (hide yes) line may go");

        let mut hide = pin;
        hide["hidden"] = json!(true);
        let body = call(hide).await;
        assert_eq!(
            body["changes"],
            json!({ "hidden": { "previous": false, "current": true } })
        );
        assert!(
            std::fs::read_to_string(&path).unwrap() == stock,
            "hiding it again must give back KiCad's library"
        );
    }

    /// A library older than format 20241004 keeps KiCad 8's bare `hide`: the
    /// stacked, hidden pin 8 of the KiCad 7 library is shown and moved off pin
    /// 5, then put back, which restores the file.
    #[tokio::test]
    async fn a_stacked_hidden_pin_in_an_older_library_is_shown_and_moved() {
        const HIDDEN: &str = "(pin passive line (at -2.54 -10.16 90) (length 2.54) hide\n        (name \"HP\" (effects (font (size 1.27 1.27))))\n        (number \"8\"";
        const SHOWN: &str = "(pin passive line (at -5.08 -10.16 90) (length 2.54)\n        (name \"HP\" (effects (font (size 1.27 1.27))))\n        (number \"8\"";
        let (_dir, path) = library_with(KICAD7);
        let body = call(json!({
            "library_path": path, "symbol_name": "AFBR-1624Z", "pin_number": "8",
            "hidden": false, "x": -5.08
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["changes"]["hidden"],
            json!({ "previous": true, "current": false })
        );
        assert_eq!(
            body["changes"]["x"],
            json!({ "previous": -2.54, "current": -5.08 })
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            KICAD7.replacen(HIDDEN, SHOWN, 1)
        );

        let body = call(json!({
            "library_path": path, "symbol_name": "AFBR-1624Z", "pin_number": "8",
            "hidden": true, "x": -2.54
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD7);
    }

    /// Asking for the visibility a pin already has writes nothing.
    #[tokio::test]
    async fn a_pin_already_as_asked_is_left_alone() {
        let (_dir, path) = library_with(KICAD7);
        for (number, hidden) in [("8", true), ("5", false)] {
            let body = call(json!({
                "library_path": path, "symbol_name": "AFBR-1624Z", "pin_number": number,
                "hidden": hidden
            }))
            .await;
            assert_ne!(body["is_error"], true, "{body}");
            assert_eq!(body["changes"], json!({}), "{number}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD7);
    }

    /// KiCad reads the pin's markers in order, so the last one decides, and
    /// a hidden pin keeps one `(hide yes)` in place of all of them.
    #[tokio::test]
    async fn the_last_hide_marker_decides_and_all_are_replaced() {
        let library = "(kicad_symbol_lib (version 20251024)\n  (symbol \"P\"\n    (symbol \"P_1_1\"\n      (pin passive line\n        (at 0 0 0)\n        (length 2.54)\n        hide\n        (hide no)\n        (name \"A\")\n        (number \"1\")\n      )\n    )\n  )\n)\n";
        let (_dir, path) = library_with(library);
        let body = call(json!({
            "library_path": path, "symbol_name": "P", "pin_number": "1", "hidden": true
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["changes"]["hidden"]["previous"], false, "{body}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            library.replace("        hide\n        (hide no)\n", "        (hide yes)\n")
        );
    }

    #[tokio::test]
    async fn hidden_that_is_not_a_boolean_is_refused() {
        let (_dir, path) = library_with(KICAD7);
        for hidden in [json!("yes"), json!(1), json!(null)] {
            let body = call(json!({
                "library_path": path, "symbol_name": "AFBR-1624Z", "pin_number": "8",
                "hidden": hidden
            }))
            .await;
            assert_eq!(body["error"]["field"], "hidden", "{hidden}: {body}");
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), KICAD7);
    }

    /// The handler refuses a non-boolean itself, not only the schema.
    #[test]
    fn the_request_refuses_a_hidden_that_is_not_a_boolean() {
        for hidden in [json!("yes"), json!(1), json!(null)] {
            let args = json!({
                "library_path": "x.kicad_sym", "symbol_name": "S", "pin_number": "1",
                "length": 2.54, "hidden": hidden
            });
            let Err(refusal) = parse_request(&args) else {
                panic!("{hidden} must be refused");
            };
            assert!(
                format!("{refusal:?}").contains("must be true or false"),
                "{refusal:?}"
            );
        }
    }

    #[tokio::test]
    async fn moving_a_pin_off_the_1_27_mm_grid_warns_and_on_grid_stays_quiet() {
        let (_dir, path) = library_with(OURS);
        // Move pin 1 to an off-grid X (-5.26 is 0.18 mm off 1.27 mm grid).
        let off = call(json!({
            "library_path": path,
            "symbol_name": "FIELDS_BARE",
            "pin_number": "1",
            "x": -5.26
        }))
        .await;
        assert_eq!(off["success"], true, "{off}");
        let warnings = off["warnings"]
            .as_array()
            .expect("off-grid edit_symbol_pin must warn");
        assert!(
            warnings.iter().any(|w| {
                let text = w.as_str().unwrap_or("");
                text.contains("1.27") && text.contains("pin 1") && text.contains("-5.26")
            }),
            "expected off-grid warning, got {warnings:?}"
        );

        // Non-position edit on the now-off-grid pin does not emit a spurious warning.
        let rename = call(json!({
            "library_path": path,
            "symbol_name": "FIELDS_BARE",
            "pin_number": "1",
            "name": "IN_A"
        }))
        .await;
        assert_eq!(rename["success"], true, "{rename}");
        assert!(
            rename.get("warnings").is_none(),
            "non-position edit should not warn: {rename}"
        );

        // Moving pin 1 back onto the 1.27 mm grid clears the warning.
        let on = call(json!({
            "library_path": path,
            "symbol_name": "FIELDS_BARE",
            "pin_number": "1",
            "x": -5.08,
            "y": 0.0
        }))
        .await;
        assert_eq!(on["success"], true, "{on}");
        assert!(
            on.get("warnings").is_none(),
            "on-grid move must not warn: {on}"
        );
    }

    // kicad-cli 10.0.8 saved each from symbols drawn for these tests (no stock
    // symbol); provenance in tests/fixtures/delete_symbol_pin_kicad10.README.md.
    const DELETE_SOURCE: &str =
        include_str!("../../tests/fixtures/delete_symbol_pin_source_kicad10.kicad_sym");
    const DUPLICATE_REMOVED: &str =
        include_str!("../../tests/fixtures/delete_symbol_pin_duplicate_removed_kicad10.kicad_sym");
    const DE_MORGAN_REMOVED: &str =
        include_str!("../../tests/fixtures/delete_symbol_pin_de_morgan_removed_kicad10.kicad_sym");

    async fn delete_pin(arguments: serde_json::Value) -> (CallToolResult, String) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pins.kicad_sym");
        std::fs::write(&path, DELETE_SOURCE).unwrap();
        let mut arguments = arguments;
        arguments["library_path"] = json!(path);
        let ctx = ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::new()),
        );
        let result = handle_delete_symbol_pin(&arguments, &ctx).await.unwrap();
        (result, std::fs::read_to_string(&path).unwrap())
    }

    fn body_of(result: &CallToolResult) -> serde_json::Value {
        match result.content.first() {
            Some(crate::mcp::protocol::ToolContent::Text { text }) => {
                serde_json::from_str(text).unwrap()
            }
            other => panic!("expected text, got {other:?}"),
        }
    }

    /// The library without the chosen pin is byte for byte what KiCad saves
    /// for that library: removing the duplicate pin 2 of DUP, chosen by its
    /// connection point, and pin 1 of GATE's body style 2.
    #[tokio::test]
    async fn delete_symbol_pin_writes_what_kicad_saves() {
        let (result, written) = delete_pin(json!({
            "symbol_name": "DUP", "pin_number": "2", "pin_x": 6.35, "pin_y": 2.54
        }))
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(written, DUPLICATE_REMOVED);
        assert_eq!(
            body_of(&result)["removed"],
            json!({
                "number": "2", "name": "NC", "type": "passive", "style": "line",
                "unit": 1, "body_style": 1, "x": 6.35, "y": 2.54, "angle": 180,
                "length": 2.54, "hidden": false
            })
        );
        assert_eq!(body_of(&result)["derived_symbols"], json!([]));

        let (result, written) = delete_pin(json!({
            "symbol_name": "GATE", "pin_number": "1", "body_style": 2
        }))
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(written, DE_MORGAN_REMOVED);
        assert_eq!(body_of(&result)["removed"]["style"], "inverted");
        assert_eq!(body_of(&result)["derived_symbols"], json!(["GATE_ALT"]));
    }

    /// The symbols that lose the pin too: every symbol whose `extends` chain
    /// reaches the root, through other derived symbols as well, and none that
    /// only loops among themselves.
    #[test]
    fn the_symbols_that_extend_the_root_lose_the_pin_too() {
        let end = DELETE_SOURCE.trim_end().strip_suffix(')').unwrap();
        let library = format!(
            "{end}\t(symbol \"GATE_ALT_2\"\n\t\t(extends \"GATE_ALT\")\n\t)\n\
             \t(symbol \"LOOP_A\"\n\t\t(extends \"LOOP_B\")\n\t)\n\
             \t(symbol \"LOOP_B\"\n\t\t(extends \"LOOP_A\")\n\t)\n\
             \t(symbol \"ORPHAN\"\n\t\t(extends \"MISSING\")\n\t)\n)\n"
        );
        let derived =
            |symbol: &str| derived_from(&library, symbol_block(&library, symbol).unwrap().0);
        assert_eq!(derived("GATE"), ["GATE_ALT", "GATE_ALT_2"]);
        assert_eq!(derived("DUP"), Vec::<String>::new());
    }

    /// The pin is chosen as edit_symbol_pin chooses one; a choice that names
    /// more than one pin is refused before writing.
    #[tokio::test]
    async fn an_ambiguous_choice_is_refused_without_writing() {
        for (arguments, kind, field) in [
            (
                json!({ "symbol_name": "DUP", "pin_number": "2" }),
                "ambiguous_target",
                None,
            ),
            (
                json!({ "symbol_name": "DUP", "pin_number": "2", "pin_name": "NC" }),
                "ambiguous_target",
                None,
            ),
            (
                json!({ "symbol_name": "GATE", "pin_number": "1" }),
                "ambiguous_target",
                None,
            ),
            (
                json!({ "symbol_name": "DUP", "pin_number": "9" }),
                "invalid_argument",
                Some("pin_number"),
            ),
            (
                json!({ "symbol_name": "DUP", "pin_number": "2", "pin_x": 1, "pin_y": 1 }),
                "invalid_argument",
                Some("pin_x"),
            ),
            (
                json!({ "symbol_name": "DUP", "pin_number": "2", "pin_x": 6.35 }),
                "invalid_argument",
                Some("pin_y"),
            ),
        ] {
            let (result, written) = delete_pin(arguments.clone()).await;
            assert!(result.is_error, "{arguments}");
            let body = body_of(&result);
            assert_eq!(body["error"]["kind"], kind, "{arguments}: {body}");
            if let Some(field) = field {
                assert_eq!(body["error"]["field"], field, "{arguments}: {body}");
            }
            assert_eq!(written, DELETE_SOURCE, "{arguments}");
        }
    }

    /// A derived symbol's pins are its root's: refused, naming the root.
    #[tokio::test]
    async fn a_derived_symbol_is_refused() {
        let (result, written) =
            delete_pin(json!({ "symbol_name": "GATE_ALT", "pin_number": "1", "body_style": 1 }))
                .await;
        assert!(result.is_error);
        let body = body_of(&result);
        assert_eq!(body["error"]["field"], "symbol_name", "{body}");
        assert!(
            body["message"].as_str().unwrap().contains("'GATE'"),
            "{body}"
        );
        assert_eq!(written, DELETE_SOURCE);
    }

    /// The check before writing refuses a plan that removes anything but the
    /// one pin.
    #[test]
    fn the_readback_check_wants_exactly_that_pin_gone() {
        let (start, end) = symbol_block(DELETE_SOURCE, "DUP").unwrap();
        let pins = symbol_pins(DELETE_SOURCE, start, end).unwrap();
        let removed = &pins[2];
        assert_eq!(
            delete_readback_mismatch(DUPLICATE_REMOVED, DELETE_SOURCE, "DUP", removed),
            None
        );
        assert!(delete_readback_mismatch(DELETE_SOURCE, DELETE_SOURCE, "DUP", removed).is_some());
        let other = &pins[1];
        assert!(delete_readback_mismatch(DUPLICATE_REMOVED, DELETE_SOURCE, "DUP", other).is_some());
        // One pin too many removed: the last one, which nothing else would notice.
        let (start, end) = symbol_block(DUPLICATE_REMOVED, "DUP").unwrap();
        let last = symbol_pins(DUPLICATE_REMOVED, start, end)
            .unwrap()
            .pop()
            .unwrap();
        let (from, to) =
            find_block_with_leading_whitespace(DUPLICATE_REMOVED, last.block.0).unwrap();
        let two_gone = format!("{}{}", &DUPLICATE_REMOVED[..from], &DUPLICATE_REMOVED[to..]);
        assert!(delete_readback_mismatch(&two_gone, DELETE_SOURCE, "DUP", removed).is_some());
    }

    /// Deleting one block cannot move another pin to another unit or body
    /// style, or hide it, but the check before writing would refuse a plan
    /// that did: each kept pin's unit, body style and visibility are compared
    /// on their own (#830's review).
    #[test]
    fn the_readback_check_wants_the_kept_pins_where_and_as_they_were() {
        let (start, end) = symbol_block(DELETE_SOURCE, "DUP").unwrap();
        let removed = &symbol_pins(DELETE_SOURCE, start, end).unwrap()[2];
        let check =
            |written: &str| delete_readback_mismatch(written, DELETE_SOURCE, "DUP", removed);
        assert_eq!(check(DUPLICATE_REMOVED), None);
        assert_eq!(DUPLICATE_REMOVED.matches("(symbol \"DUP_1_1\"").count(), 1);
        for moved in ["DUP_2_1", "DUP_1_2"] {
            let written =
                DUPLICATE_REMOVED.replace("(symbol \"DUP_1_1\"", &format!("(symbol \"{moved}\""));
            let reason = check(&written).unwrap_or_else(|| panic!("{moved}: no mismatch"));
            assert!(reason.contains("unit 1 body style 1"), "{moved}: {reason}");
        }
        assert_eq!(DUPLICATE_REMOVED.matches("(pin passive line").count(), 2);
        let hidden = DUPLICATE_REMOVED.replacen("(pin passive line", "(pin passive line hide", 1);
        let reason = check(&hidden).expect("a newly hidden pin is a mismatch");
        assert!(reason.contains("pin '1'"), "{reason}");
    }

    #[test]
    fn delete_symbol_pin_takes_edit_symbol_pins_selectors_only() {
        let schema = delete_tool().input_schema;
        let properties: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
        assert_eq!(
            properties,
            [
                "body_style",
                "library_path",
                "pin_name",
                "pin_number",
                "pin_x",
                "pin_y",
                "symbol_name",
                "unit"
            ]
        );
        assert_eq!(schema["additionalProperties"], false);
    }

    // kicad-cli 10.0.8 saved each from symbols drawn for these tests (no stock
    // symbol); provenance in tests/fixtures/edit_symbol_pins_kicad10.README.md.
    const PINS_SOURCE: &str =
        include_str!("../../tests/fixtures/edit_symbol_pins_source_kicad10.kicad_sym");
    const PINS_KEPT: &str =
        include_str!("../../tests/fixtures/edit_symbol_pins_kept_kicad10.kicad_sym");
    const PINS_SWAPPED: &str =
        include_str!("../../tests/fixtures/edit_symbol_pins_swapped_kicad10.kicad_sym");

    /// `edit_symbol_pins` on a copy of `library`: its result and the file after.
    async fn edit_pins(library: &str, arguments: serde_json::Value) -> (CallToolResult, String) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pins.kicad_sym");
        std::fs::write(&path, library).unwrap();
        let mut arguments = arguments;
        arguments["library_path"] = json!(path);
        let ctx = ToolContext::new(
            ServerConfig::default(),
            std::sync::Arc::new(crate::router::ToolRouter::new()),
        );
        let result = handle_edit_symbol_pins(&arguments, &ctx).await.unwrap();
        (result, std::fs::read_to_string(&path).unwrap())
    }

    /// One entry per pin of BOX, each `length` with `keep: "body"`.
    fn every_box_pin(length: f64) -> serde_json::Value {
        let pins: Vec<serde_json::Value> = (1..=6)
            .map(|number| json!({"pin_number": number.to_string(), "length": length, "keep": "body"}))
            .collect();
        json!({ "symbol_name": "BOX", "pins": pins })
    }

    /// All six pins of BOX, one on each side of the body at each of KiCad's
    /// four angles, to 3.81 mm with their ends at the body kept: byte for byte
    /// KiCad's save of BOX drawn so, and back to 2.54 mm gives the source.
    #[tokio::test]
    async fn keeping_the_body_writes_what_kicad_saves() {
        let (result, written) = edit_pins(PINS_SOURCE, every_box_pin(3.81)).await;
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(written, PINS_KEPT);
        let body = body_of(&result);
        assert_eq!(body["pins"].as_array().unwrap().len(), 6, "{body}");
        assert_eq!(
            body["pins"][0],
            json!({
                "pin_number": "1", "pin_name": "IN1", "unit": 1, "body_style": 1,
                "changes": {
                    "x": {"previous": -10.16, "current": -11.43},
                    "length": {"previous": 2.54, "current": 3.81}
                }
            })
        );
        assert_eq!(
            body["pins"][4]["changes"]["y"],
            json!({"previous": 6.35, "current": 7.62})
        );
        assert!(body.get("warnings").is_none(), "{body}");

        let (result, written) = edit_pins(PINS_KEPT, every_box_pin(2.54)).await;
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(written, PINS_SOURCE);
    }

    /// The ends at the body, as KiCad places them (`SCH_PIN::GetPinRoot`), are
    /// on the edges of BOX's rectangle both before and after: read from the
    /// fixtures, apart from the tool's arithmetic.
    #[test]
    fn the_kept_ends_are_on_the_body() {
        for library in [PINS_SOURCE, PINS_KEPT] {
            let (start, end) = symbol_block(library, "BOX").unwrap();
            for pin in symbol_pins(library, start, end).unwrap() {
                let (x, y) = (units_of(&pin.x).unwrap(), units_of(&pin.y).unwrap());
                let length = units_of(&pin.length).unwrap();
                let root = match pin.angle.as_str() {
                    "0" => (x + length, y),
                    "90" => (x, y + length),
                    "180" => (x - length, y),
                    "270" => (x, y - length),
                    other => panic!("angle {other}"),
                };
                let on_edge = (root.0.abs() == 76200 && root.1.abs() <= 38100)
                    || (root.1.abs() == 38100 && root.0.abs() <= 76200);
                assert!(on_edge, "pin {} ends at {root:?}", pin.number);
            }
        }
    }

    /// `text` with the blocks of its first two pins of `symbol` exchanged.
    fn first_two_pins_exchanged(text: &str, symbol: &str) -> String {
        let (start, end) = symbol_block(text, symbol).unwrap();
        let pins = symbol_pins(text, start, end).unwrap();
        let ((a, b), (c, d)) = (pins[0].block, pins[1].block);
        format!(
            "{}{}{}{}{}",
            &text[..a],
            &text[c..d],
            &text[b..c],
            &text[a..b],
            &text[d..]
        )
    }

    /// Pins 1 and 2 swap numbers, chosen as the library reads before the call,
    /// and three other pins change one part each, in one write. The result is
    /// KiCad's save of BOX drawn so, but for the order of pins 1 and 2: KiCad
    /// keeps a unit's pins sorted by number (`SCH_PIN::compare`,
    /// `eeschema/sch_pin.cpp`), and a renumbered pin keeps its line, as with
    /// `edit_symbol_pin`.
    #[tokio::test]
    async fn two_pins_swap_numbers_in_one_write() {
        let (result, written) = edit_pins(
            PINS_SOURCE,
            json!({ "symbol_name": "BOX", "pins": [
                {"pin_number": "1", "new_number": "2"},
                {"pin_number": "2", "new_number": "1"},
                {"pin_number": "3", "name": "Q"},
                {"pin_number": "4", "type": "tri_state"},
                {"pin_number": "6", "hidden": true}
            ]}),
        )
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(written, first_two_pins_exchanged(PINS_SWAPPED, "BOX"));
        let body = body_of(&result);
        assert_eq!(
            body["pins"][1]["changes"],
            json!({"number": {"previous": "2", "current": "1"}})
        );
        assert_eq!(body["pins"][1]["pin_name"], "IN2");
        assert_eq!(
            body["pins"][4]["changes"],
            json!({"hidden": {"previous": false, "current": true}})
        );
    }

    /// Each refusal names its entry and leaves the file as it was, even when
    /// the entries before it were fine.
    #[tokio::test]
    async fn one_refused_entry_writes_nothing() {
        let fine = json!({"pin_number": "1", "length": 3.81, "keep": "body"});
        for (library, symbol, entries, kind, field) in [
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "9", "name": "X"}]),
                "invalid_argument",
                "pins[1].pin_number",
            ),
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "1", "name": "X"}]),
                "invalid_argument",
                "pins[1]",
            ),
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "3", "new_number": "4"}]),
                "invalid_argument",
                "pins[1].new_number",
            ),
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "3", "new_number": "7"}, {"pin_number": "4", "new_number": "7"}]),
                "invalid_argument",
                "pins[1].new_number",
            ),
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "2", "keep": "body"}]),
                "invalid_argument",
                "pins[1].pin_change",
            ),
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "2", "name": "X", "keep": "body"}]),
                "invalid_argument",
                "pins[1].keep",
            ),
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "2", "length": 5.08, "x": 1, "keep": "body"}]),
                "invalid_argument",
                "pins[1].keep",
            ),
            (
                PINS_SOURCE,
                "BOX",
                json!([fine, {"pin_number": "2", "length": 5.08, "angle": 90, "keep": "body"}]),
                "invalid_argument",
                "pins[1].keep",
            ),
            (PINS_SOURCE, "BOX", json!([]), "invalid_argument", "pins"),
            (
                DELETE_SOURCE,
                "DUP",
                json!([{"pin_number": "1", "name": "X"}, {"pin_number": "2", "name": "Y"}]),
                "ambiguous_target",
                "",
            ),
            (
                DELETE_SOURCE,
                "GATE_ALT",
                json!([{"pin_number": "1", "body_style": 1, "name": "X"}]),
                "invalid_argument",
                "symbol_name",
            ),
        ] {
            let (result, written) =
                edit_pins(library, json!({"symbol_name": symbol, "pins": entries})).await;
            assert!(result.is_error, "{entries}");
            let body = body_of(&result);
            assert_eq!(body["error"]["kind"], kind, "{entries}: {body}");
            if field.is_empty() {
                let message = body["message"].as_str().unwrap();
                assert!(message.starts_with("pins[1]: "), "{entries}: {message}");
            } else {
                assert_eq!(body["error"]["field"], field, "{entries}: {body}");
            }
            assert_eq!(written, library, "{entries}");
        }
    }

    /// A renumber collides with what the other pins are numbered once the
    /// whole call is applied, and the refusal says which.
    #[tokio::test]
    async fn a_renumber_collides_with_the_numbers_after_the_call() {
        let (result, _) = edit_pins(
            PINS_SOURCE,
            json!({ "symbol_name": "BOX", "pins": [
                {"pin_number": "3", "new_number": "7"},
                {"pin_number": "4", "new_number": "7"}
            ]}),
        )
        .await;
        let message = body_of(&result)["message"].as_str().unwrap().to_string();
        assert!(
            message.starts_with("pins[0]: ")
                && message.contains(
                    "pin '4' in unit 1 body style 1 of symbol 'BOX', which this call renumbers \
                     to '7', would stand for number '7'"
                ),
            "{message}"
        );
        // Away from a number another entry leaves, onto it: fine.
        let (result, written) = edit_pins(
            PINS_SOURCE,
            json!({ "symbol_name": "BOX", "pins": [
                {"pin_number": "3", "new_number": "4"},
                {"pin_number": "4", "new_number": "8"}
            ]}),
        )
        .await;
        assert!(!result.is_error, "{:?}", result.content);
        assert_eq!(written.matches("(number \"4\"").count(), 1);
        assert_eq!(written.matches("(number \"8\"").count(), 1);
    }

    /// The handler checks what the schema checks, for a call that reaches it
    /// directly.
    #[test]
    fn batch_arguments_are_checked_without_the_schema() {
        let field_of = |error: CallToolResult| body_of(&error)["error"]["field"].clone();
        for (pins, field) in [
            (json!(null), "pins"),
            (json!({"pin_number": "1"}), "pins"),
            (json!([]), "pins"),
            (json!(["1"]), "pins[0]"),
            (json!([{"length": 1}]), "pins[0].pin_number"),
            (
                json!([{"pin_number": "1", "length": 1}, {"pin_number": "2", "angle": 45}]),
                "pins[1].angle",
            ),
            (
                json!([{"pin_number": "1", "length": 1, "keep": "pin"}]),
                "pins[0].keep",
            ),
            (
                json!([{"pin_number": "1", "hidden": true, "keep": "body"}]),
                "pins[0].keep",
            ),
        ] {
            let mut arguments = json!({"symbol_name": "S"});
            if !pins.is_null() {
                arguments["pins"] = pins.clone();
            }
            let Err(error) = parse_batch(&arguments) else {
                panic!("{pins} was taken");
            };
            assert_eq!(field_of(error), field, "{pins}");
        }
        let arguments = json!({"symbol_name": "S", "pins": [
            {"pin_number": "1", "length": 1, "keep": "connection_point"},
            {"pin_number": "2", "length": 1, "keep": "body"}
        ]});
        let (_, requests) = parse_batch(&arguments).unwrap();
        assert_eq!(
            requests
                .iter()
                .map(|request| request.keep)
                .collect::<Vec<_>>(),
            [Keep::ConnectionPoint, Keep::Body]
        );
    }

    /// The check before writing wants every edited pin as its request asks,
    /// and the others as they were.
    #[test]
    fn the_check_wants_every_entry_as_asked() {
        let (start, end) = symbol_block(PINS_SOURCE, "BOX").unwrap();
        let pins = symbol_pins(PINS_SOURCE, start, end).unwrap();
        let arguments = every_box_pin(3.81);
        let (_, requests) = parse_batch(&arguments).unwrap();
        let resolved: Vec<Request> = pins
            .iter()
            .zip(&requests)
            .map(|(pin, request)| keeping_the_body(pin, request).unwrap())
            .collect();
        let pairs: Vec<(&Pin, &Request)> = pins.iter().zip(&resolved).collect();
        assert_eq!(
            readback_mismatch(PINS_KEPT, PINS_SOURCE, "BOX", &pairs),
            None
        );
        // One pin left as it was.
        assert!(readback_mismatch(PINS_KEPT, PINS_SOURCE, "BOX", &pairs[1..]).is_some());
        let unchanged = PINS_KEPT.replacen("(at -11.43 2.54 0)", "(at -10.16 2.54 0)", 1);
        let reason = readback_mismatch(&unchanged, PINS_SOURCE, "BOX", &pairs).unwrap();
        assert!(reason.contains("pin '1'"), "{reason}");
    }

    /// Through `tools/call`, once `library_maintenance` is loaded, with an
    /// entry the schema refuses named by its path.
    #[tokio::test]
    async fn edit_symbol_pins_is_called_through_library_maintenance() {
        let (_dir, path) = library_with(PINS_SOURCE);
        let handler = McpHandler::new(ServerConfig {
            eager_toolsets: true,
            ..Default::default()
        })
        .await
        .unwrap();
        let mut answers = Vec::new();
        for pins in [
            json!([{"pin_number": "5", "length": 3.81, "keep": "body"}]),
            json!([{"pin_number": "5", "lenght": 3.81}]),
        ] {
            let response = handler
                .handle_message(json!({
                    "jsonrpc": "2.0", "id": 868, "method": "tools/call",
                    "params": {"name": "edit_symbol_pins", "arguments": {
                        "library_path": path, "symbol_name": "BOX", "pins": pins
                    }}
                }))
                .await
                .unwrap()
                .result
                .unwrap();
            answers.push(response);
        }
        assert_eq!(answers[0]["isError"], false, "{}", answers[0]);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("(at 0 7.62 270)"));
        assert_eq!(answers[1]["isError"], true, "{}", answers[1]);
        let refusal: serde_json::Value =
            serde_json::from_str(answers[1]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert!(
            refusal["error"]["field"]
                .as_str()
                .unwrap()
                .starts_with("pins[0]"),
            "{refusal}"
        );
    }

    #[test]
    fn each_entry_takes_edit_symbol_pins_arguments_and_keep() {
        let single = tool().input_schema;
        let mut expected: Vec<String> = single["properties"]
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| !["library_path", "symbol_name"].contains(&key.as_str()))
            .cloned()
            .collect();
        expected.push("keep".to_string());
        expected.sort();
        let batch = batch_tool().input_schema;
        let entry = &batch["properties"]["pins"]["items"];
        let mut keys: Vec<String> = entry["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        keys.sort();
        assert_eq!(keys, expected);
        assert_eq!(entry["required"], json!(["pin_number"]));
        assert_eq!(entry["additionalProperties"], false);
        assert_eq!(batch["additionalProperties"], false);
    }
}
