//! `check_design_requirements`: what the datasheets demand of a design, read
//! from a file beside it, against the nets KiCad exports.
//!
//! A requirement names what must hold, so nothing here is inferred from a net's
//! or a pin's name. One the schematic cannot settle is `not_checked`, never a
//! pass.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::sch_analysis::{ProjectPart, ProjectPin, read_project_parts};
use crate::tools::{BoundedList, ToolContext, ToolDef, get_path, invalid_arg, response_limit};
use copperpour_sexp::paths::display_path;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[cfg(test)]
mod tests;

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "check_design_requirements",
        "Check a saved project against a file of written requirements, such as what its \
         datasheets demand, using KiCad's own netlist of the whole hierarchy. The file is JSON: \
         `{\"rails\": [{net, min_v, max_v}], \"requirements\": [{id, kind, citation, …}]}`; \
         `citation`, where the demand comes from, is optional. Kinds: `pin_net` {reference, pin, \
         net}; `pin_unconnected` {reference, pin}; `supply_pin` {reference, pin, net, min_v, \
         max_v}, the range the pin accepts, checked against the net's entry in `rails`; \
         `parts_between` {nets: [a, b], prefix, value, count, fitted, allow_other_values}, \
         exactly `count` (default 1) fitted two-pin parts of that reference prefix and value, or \
         with `fitted: false` that many marked Do Not Populate and none fitted; a part \
         of another value there fails it unless `allow_other_values`; \
         `decoupling` {reference, pin, ground, min_capacitance, count}, at least `count` \
         (default 1) fitted capacitors (C1, C2, …) from the pin's net to `ground` (default \
         GND), shared by every pin on that net. A part excluded from the board is never \
         counted. `pin` is a number or a name, and a name covers every pin that \
         has it. A number wins over a name: give a pin whose name is another pin's number by its \
         own number. `RESET` also finds `~{RESET}` when no pin is named `RESET`. Nets are \
         KiCad's full names, such as /Left/OUT. Each requirement is `pass`, `fail` or \
         `not_checked`, and `verdict` is PASS only when all pass. Reads saved files; \
         placement and copper are not checked.",
        json!({
            "type": "object",
            "properties": {
                "schematic": { "type": "string", "description": "Path to the project's root .kicad_sch file" },
                "requirements_path": { "type": "string", "description": "Path to the JSON file of requirements" },
                "include_passed": { "type": "boolean", "default": false,
                    "description": "Also list the requirements that pass, after the others" },
                "limit": { "type": "integer", "minimum": 0, "default": 50,
                    "description": "Most requirements listed in results; the counts and the verdict cover all" }
            },
            "required": ["schematic", "requirements_path"]
        }),
        |args, ctx| async move { handle_check_design_requirements(args, ctx).await }
    )
}

async fn handle_check_design_requirements(
    args: &Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let schematic = get_path(args, "schematic")?;
    let requirements_path = get_path(args, "requirements_path")?;
    let include_passed = match crate::tools::opt_bool_flag(args, "include_passed") {
        Ok(flag) => flag.unwrap_or(false),
        Err(refusal) => return Ok(refusal),
    };
    let limit = match response_limit(args, 50) {
        Ok(limit) => limit,
        Err(refusal) => return Ok(refusal),
    };
    let file = match read_requirements(&requirements_path) {
        Ok(file) => file,
        Err(refusal) => return Ok(refusal),
    };
    let parts = match read_project_parts(ctx, &schematic).await? {
        Ok(parts) => parts,
        Err(refusal) => return Ok(refusal),
    };

    let mut results = check(&file, &parts);
    let count = |status| results.iter().filter(|r| r.status == status).count();
    let (passed, failed) = (count(Status::Pass), count(Status::Fail));
    let not_checked = count(Status::NotChecked);
    let verdict = match (failed, not_checked) {
        (0, 0) => "PASS",
        (0, _) => "INCOMPLETE",
        _ => "FAIL",
    };
    results.retain(|result| include_passed || result.status != Status::Pass);
    results.sort_by_key(|result| result.status);
    let listed = BoundedList::new(&results, limit);
    Ok(CallToolResult::json(&json!({
        "schematic": schematic,
        "requirements_path": requirements_path,
        "source": "saved_kicad_netlist",
        "verdict": verdict,
        "count": file.requirements.len(),
        "pass_count": passed,
        "fail_count": failed,
        "not_checked_count": not_checked,
        "results_count": listed.count,
        "results_shown": listed.shown,
        "results_truncated": listed.truncated,
        "results": listed.items,
    })))
}

// ─── The requirements file ───────────────────────────────────────────────────

/// The file's outer shape. Each requirement is read on its own, so that a
/// mistake in one is reported by its id.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    rails: Vec<Rail>,
    requirements: Vec<Value>,
}

#[derive(Debug)]
struct RequirementsFile {
    rails: Vec<Rail>,
    requirements: Vec<Requirement>,
}

/// The voltage a net can have, corners included.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rail {
    net: String,
    min_v: f64,
    max_v: f64,
}

#[derive(Debug, Deserialize)]
struct Requirement {
    id: String,
    #[serde(default)]
    citation: Option<String>,
    #[serde(flatten)]
    demand: Demand,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Demand {
    PinNet {
        reference: String,
        pin: String,
        net: String,
    },
    PinUnconnected {
        reference: String,
        pin: String,
    },
    SupplyPin {
        reference: String,
        pin: String,
        net: String,
        min_v: f64,
        max_v: f64,
    },
    PartsBetween {
        nets: [String; 2],
        prefix: String,
        value: String,
        #[serde(default = "one")]
        count: usize,
        /// `false` asks for a position that is drawn and left empty.
        #[serde(default = "yes")]
        fitted: bool,
        #[serde(default)]
        allow_other_values: bool,
    },
    Decoupling {
        reference: String,
        pin: String,
        #[serde(default = "gnd")]
        ground: String,
        min_capacitance: String,
        #[serde(default = "one")]
        count: usize,
    },
}

fn one() -> usize {
    1
}

fn yes() -> bool {
    true
}

fn gnd() -> String {
    "GND".to_owned()
}

impl Demand {
    fn kind(&self) -> &'static str {
        match self {
            Self::PinNet { .. } => "pin_net",
            Self::PinUnconnected { .. } => "pin_unconnected",
            Self::SupplyPin { .. } => "supply_pin",
            Self::PartsBetween { .. } => "parts_between",
            Self::Decoupling { .. } => "decoupling",
        }
    }
}

fn read_requirements(path: &Path) -> Result<RequirementsFile, CallToolResult> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let message = format!("No requirements file at {}", display_path(path));
            let kind = ToolErrorKind::file_not_found(path);
            return Err(CallToolResult::error_kind(kind, message));
        }
        // A directory, say, or bytes that are not text.
        Err(error) => {
            let reason = format!("cannot be read: {error}");
            return Err(invalid_arg("requirements_path", reason));
        }
    };
    parse_requirements(&text).map_err(|reason| {
        let path = display_path(path);
        let message = format!("{path} is not a usable requirements file: {reason}");
        CallToolResult::error_kind(ToolErrorKind::MalformedFile { path, reason }, message)
    })
}

fn parse_requirements(text: &str) -> Result<RequirementsFile, String> {
    let raw: RawFile = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let mut requirements = Vec::new();
    for (index, entry) in raw.requirements.into_iter().enumerate() {
        let id = entry["id"].as_str().unwrap_or("without an id").to_owned();
        let requirement = serde_json::from_value(entry)
            .map_err(|error| format!("requirement {} ({id}): {error}", index + 1))?;
        requirements.push(requirement);
    }
    let file = RequirementsFile {
        rails: raw.rails,
        requirements,
    };
    validate(&file)?;
    Ok(file)
}

/// What JSON's shape alone does not refuse: each would make a check pass or
/// fail for a reason the file does not state.
fn validate(file: &RequirementsFile) -> Result<(), String> {
    if file.requirements.is_empty() {
        return Err("`requirements` is empty".to_owned());
    }
    let range = |what: String, min_v: f64, max_v: f64| {
        (min_v <= max_v)
            .then_some(())
            .ok_or_else(|| format!("{what}: min_v {min_v} is above max_v {max_v}"))
    };
    let mut rails = BTreeSet::new();
    for rail in &file.rails {
        range(format!("rail {}", rail.net), rail.min_v, rail.max_v)?;
        if !rails.insert(&rail.net) {
            return Err(format!("rail {} is given twice", rail.net));
        }
    }
    let mut ids = BTreeSet::new();
    for Requirement { id, demand, .. } in &file.requirements {
        if !ids.insert(id) {
            return Err(format!("id {id} is given twice"));
        }
        let (readable, value, count) = match demand {
            Demand::SupplyPin { min_v, max_v, .. } => {
                range(id.clone(), *min_v, *max_v)?;
                continue;
            }
            Demand::PartsBetween {
                nets, value, count, ..
            } => {
                if nets[0] == nets[1] {
                    return Err(format!("{id}: both nets are {}", nets[0]));
                }
                (read_value(value).is_some(), value, count)
            }
            Demand::Decoupling {
                min_capacitance,
                count,
                ..
            } => (
                read_farads(min_capacitance).is_some(),
                min_capacitance,
                count,
            ),
            Demand::PinNet { .. } | Demand::PinUnconnected { .. } => continue,
        };
        if !readable {
            return Err(format!("{id}: cannot read the value '{value}'"));
        }
        if *count == 0 {
            return Err(format!("{id}: count must be at least 1"));
        }
    }
    Ok(())
}

// ─── The checks ──────────────────────────────────────────────────────────────

/// In the order results are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Fail,
    NotChecked,
    Pass,
}

#[derive(Debug, Serialize)]
struct CheckedRequirement<'a> {
    id: &'a str,
    kind: &'static str,
    status: Status,
    /// What was found, a pass included.
    found: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    citation: Option<&'a str>,
}

type Parts = BTreeMap<String, ProjectPart>;
type Finding = (Status, String);

fn check<'a>(file: &'a RequirementsFile, parts: &Parts) -> Vec<CheckedRequirement<'a>> {
    file.requirements
        .iter()
        .map(|requirement| {
            let (status, found) =
                check_demand(&requirement.demand, &file.rails, parts).unwrap_or_else(|fault| fault);
            CheckedRequirement {
                id: &requirement.id,
                kind: requirement.demand.kind(),
                status,
                found,
                citation: requirement.citation.as_deref(),
            }
        })
        .collect()
}

/// `Err` ends a check early; it is a finding as much as `Ok` is.
fn check_demand(demand: &Demand, rails: &[Rail], parts: &Parts) -> Result<Finding, Finding> {
    match demand {
        Demand::PinNet {
            reference,
            pin,
            net,
        } => on_net(&pins(parts, reference, pin)?, reference, net),
        Demand::PinUnconnected { reference, pin } => {
            let pins = pins(parts, reference, pin)?;
            let wired = pins.iter().any(|pin| pin.net.is_some());
            let status = if wired { Status::Fail } else { Status::Pass };
            Ok((status, where_pins_are(reference, &pins)))
        }
        Demand::SupplyPin {
            reference,
            pin,
            net,
            min_v,
            max_v,
        } => {
            let (_, found) = on_net(&pins(parts, reference, pin)?, reference, net)?;
            let Some(rail) = rails.iter().find(|rail| rail.net == *net) else {
                let reason = format!("{found}; `rails` gives no voltage for {net}");
                return Err((Status::NotChecked, reason));
            };
            let inside = *min_v <= rail.min_v && rail.max_v <= *max_v;
            let status = if inside { Status::Pass } else { Status::Fail };
            let found = format!(
                "{found}, {} to {} V; the pin takes {min_v} to {max_v} V",
                rail.min_v, rail.max_v
            );
            Ok((status, found))
        }
        Demand::PartsBetween {
            nets,
            prefix,
            value,
            count,
            fitted,
            allow_other_values,
        } => {
            let by_value = |fitted| {
                let across = parts_between(parts, prefix, &nets[0], &nets[1]);
                sort_by_value(across, fitted, |found| same_value(found, value))
            };
            let between = by_value(*fitted);
            // The fitted parts at a position that is to be left empty.
            let filled = if *fitted {
                ByValue::default()
            } else {
                by_value(true)
            };
            let (sure, unread) = (between.matching.len(), between.unread.len());
            let stray = [&between.other, &filled.other, &filled.unread]
                .iter()
                .any(|parts| !parts.is_empty());
            let status = if !filled.matching.is_empty()
                || (stray && !allow_other_values)
                || sure > *count
                || sure + unread < *count
            {
                Status::Fail
            } else if unread > 0 || !filled.unread.is_empty() {
                Status::NotChecked
            } else {
                Status::Pass
            };
            Ok((status, between.describe(&nets[0], &nets[1], *fitted)))
        }
        Demand::Decoupling {
            reference,
            pin,
            ground,
            min_capacitance,
            count,
        } => {
            let pins = pins(parts, reference, pin)?;
            let mut status = Status::Pass;
            let mut found = Vec::new();
            let nets: BTreeSet<_> = pins.iter().map(|pin| pin.net.as_deref()).collect();
            for net in nets {
                let Some(net) = net.filter(|net| net != ground) else {
                    return Err((Status::Fail, where_pins_are(reference, &pins)));
                };
                let across = parts_between(parts, "C", net, ground);
                let capacitors = sort_by_value(across, true, |found| {
                    let (found, least) = (read_farads(found)?, read_farads(min_capacitance)?);
                    Some(found >= least * (1.0 - TOLERANCE))
                });
                let sure = capacitors.matching.len();
                status = status.min(if sure >= *count {
                    Status::Pass
                } else if sure + capacitors.unread.len() >= *count {
                    Status::NotChecked
                } else {
                    Status::Fail
                });
                found.push(capacitors.describe(net, ground, true));
            }
            Ok((status, found.join("; ")))
        }
    }
}

/// The pins of `reference` that `pin` names: the one with that number, or else
/// every pin with that name, with or without KiCad's overbar markup.
fn pins<'a>(parts: &'a Parts, reference: &str, pin: &str) -> Result<Vec<&'a ProjectPin>, Finding> {
    let fail = |reason| Err((Status::Fail, reason));
    let Some(part) = parts.get(reference) else {
        return fail(format!("the project has no {reference}"));
    };
    let plain = |name: &str| name.replace("~{", "").replace('}', "");
    let by = |matches: &dyn Fn(&ProjectPin) -> bool| -> Vec<&'a ProjectPin> {
        part.pins.iter().filter(|p| matches(p)).collect()
    };
    let mut found = by(&|p| p.number == pin);
    if found.is_empty() {
        found = by(&|p| p.name == pin);
    }
    if found.is_empty() {
        found = by(&|p| plain(&p.name) == pin);
    }
    if found.is_empty() {
        return fail(format!("{reference} has no pin numbered or named {pin}"));
    }
    Ok(found)
}

/// `R1.2 (OUT) is on /A`, one entry per net.
fn where_pins_are(reference: &str, pins: &[&ProjectPin]) -> String {
    let mut nets = BTreeMap::<_, Vec<String>>::new();
    for pin in pins {
        let name = match pin.name.as_str() {
            "" | "~" => String::new(),
            name => format!(" ({name})"),
        };
        let label = format!("{reference}.{}{name}", pin.number);
        nets.entry(pin.net.as_deref()).or_default().push(label);
    }
    nets.into_iter()
        .map(|(net, pins)| format!("{} on {}", pins.join(", "), net.unwrap_or("no net")))
        .collect::<Vec<_>>()
        .join("; ")
}

fn on_net(pins: &[&ProjectPin], reference: &str, net: &str) -> Result<Finding, Finding> {
    let found = where_pins_are(reference, pins);
    if pins.iter().all(|pin| pin.net.as_deref() == Some(net)) {
        Ok((Status::Pass, found))
    } else {
        Err((Status::Fail, found))
    }
}

/// The parts whose pins are all on the two nets, some on each, and whose
/// reference has exactly this prefix: `R` finds `R1`, not `RN1`.
fn parts_between<'a>(
    parts: &'a Parts,
    prefix: &'a str,
    a: &'a str,
    b: &'a str,
) -> impl Iterator<Item = (&'a String, &'a ProjectPart)> {
    parts.iter().filter(move |(reference, part)| {
        let number = reference.strip_prefix(prefix);
        let nets: BTreeSet<_> = part.pins.iter().map(|pin| pin.net.as_deref()).collect();
        number.is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
            && nets == BTreeSet::from([Some(a), Some(b)])
    })
}

/// How many pins a part has. One the netlist gives on several pads is one pin.
fn pin_count(part: &ProjectPart) -> usize {
    let numbers: BTreeSet<_> = part.pins.iter().map(|pin| &pin.number).collect();
    numbers.len()
}

/// Parts across two nets, by whether their value is the one asked for. With more
/// than two pins a part can be several in one, so its value is not read. `misfit`
/// holds those marked Do Not Populate where fitted ones are asked for, and the
/// other way round.
#[derive(Default)]
struct ByValue {
    matching: Vec<String>,
    other: Vec<String>,
    unread: Vec<String>,
    misfit: Vec<String>,
    off_board: Vec<String>,
}

fn sort_by_value<'a>(
    parts: impl Iterator<Item = (&'a String, &'a ProjectPart)>,
    fitted: bool,
    wanted: impl Fn(&str) -> Option<bool>,
) -> ByValue {
    let mut sorted = ByValue::default();
    for (reference, part) in parts {
        let pins = pin_count(part);
        let value = (pins == 2).then(|| wanted(&part.value)).flatten();
        let list = match value {
            _ if part.exclude_from_board => &mut sorted.off_board,
            _ if part.dnp == fitted => &mut sorted.misfit,
            Some(true) => &mut sorted.matching,
            Some(false) => &mut sorted.other,
            None => &mut sorted.unread,
        };
        let mut found = format!("{reference} {}", part.value);
        if pins > 2 {
            found += &format!(" ({pins} pins)");
        }
        list.push(found);
    }
    sorted
}

impl ByValue {
    fn describe(&self, a: &str, b: &str, fitted: bool) -> String {
        let list = |parts: &[String]| match parts {
            [] => "none".to_owned(),
            parts => parts.join(", "),
        };
        let mut text = format!("between {a} and {b}: {}", list(&self.matching));
        if !self.other.is_empty() {
            text += &format!("; of another value: {}", list(&self.other));
        }
        if !self.unread.is_empty() {
            text += &format!("; value not readable: {}", list(&self.unread));
        }
        if !self.misfit.is_empty() {
            let not = if fitted { "not " } else { "" };
            text += &format!("; {not}fitted: {}", list(&self.misfit));
        }
        if !self.off_board.is_empty() {
            text += &format!("; excluded from the board: {}", list(&self.off_board));
        }
        text
    }
}

// ─── Values ──────────────────────────────────────────────────────────────────

/// Two spellings of one value differ by rounding alone.
const TOLERANCE: f64 = 1e-6;

/// Whether two values are the same; `None` when either cannot be read, or when
/// only one of them is a capacitance or an inductance: `100` on a capacitor
/// can be the `100pF` asked for.
fn same_value(a: &str, b: &str) -> Option<bool> {
    let (a, b) = (read_value(a)?, read_value(b)?);
    if a.is_reactive() != b.is_reactive() {
        return None;
    }
    let units_agree = a.unit.is_none() || b.unit.is_none() || a.unit == b.unit;
    let (a, b) = (a.amount, b.amount);
    Some(units_agree && (a - b).abs() <= TOLERANCE * a.abs().max(b.abs()))
}

/// A capacitance. `100` and `1R0` on a capacitor mean picofarads and `MF`
/// microfarads, so none of them is read.
fn read_farads(text: &str) -> Option<f64> {
    let value = read_value(text)?;
    let is_capacitance = match value.unit {
        Some(unit) => unit == 'F' && value.scale <= 1.0,
        None => value.scale < 1.0,
    };
    is_capacitance.then_some(value.amount)
}

struct ReadValue {
    amount: f64,
    /// The multiplier its prefix letter stands for, 1 without one.
    scale: f64,
    /// `R`, `F` or `H`, when the text names one.
    unit: Option<char>,
}

impl ReadValue {
    /// A capacitance or an inductance, by its unit or by a `p`, `n` or `u`.
    fn is_reactive(&self) -> bool {
        matches!(self.unit, Some('F' | 'H')) || (self.unit.is_none() && self.scale < 1e-3)
    }
}

/// The value a part's Value field starts with: `4.7k`, `4k7`, `100nF 16V`, `10 uF/25V`, `0R05`. `None` for anything that
/// can be read two ways, `4,7k` among them.
fn read_value(text: &str) -> Option<ReadValue> {
    let mut text = text
        .trim()
        .replace(['\u{b5}', '\u{3bc}'], "u")
        .replace(['\u{2126}', '\u{3a9}'], "R")
        .replace("ohms", "R")
        .replace("ohm", "R")
        .replace("Ohm", "R");
    let digits = |s: &str| s.chars().take_while(char::is_ascii_digit).count();
    // `R010`, as a shunt is marked.
    if text.strip_prefix('R').is_some_and(|rest| digits(rest) > 0) {
        text.insert(0, '0');
    }
    let whole = digits(&text);
    let mut number = text[..whole].to_owned();
    let mut rest = &text[whole..];
    let mut point = false;
    if let Some(after) = rest.strip_prefix('.') {
        let decimals = digits(after);
        number += &format!(".{}", &after[..decimals]);
        rest = &after[decimals..];
        point = true;
    }
    if !number.starts_with(|c: char| c.is_ascii_digit()) && number.len() < 2 {
        return None;
    }
    // `10 uF`: the unit may stand apart.
    let apart = rest.trim_start();
    if apart.len() < rest.len() && apart.starts_with(is_scale_or_unit) {
        rest = apart;
    }
    let mut scale = 1.0;
    let mut unit = None;
    let mut letters = 0;
    if let Some(power) = rest.chars().next().and_then(scale_of) {
        scale = power;
        letters = 1;
    }
    if let Some(named) = rest[letters..].chars().next().and_then(unit_of) {
        unit = Some(named);
        letters += 1;
    }
    rest = &rest[letters..];
    // `4k7`: one letter stands where the point would.
    let decimals = digits(rest);
    if decimals > 0 {
        if letters != 1 || point {
            return None;
        }
        number += &format!(".{}", &rest[..decimals]);
        rest = &rest[decimals..];
        if unit.is_none()
            && let Some(named) = rest.chars().next().and_then(unit_of)
        {
            unit = Some(named);
            rest = &rest[1..];
        }
    }
    let ends = |c: char| c.is_whitespace() || "/;(_@".contains(c);
    let tail_is_apart = rest.is_empty()
        || rest.starts_with(ends)
        || rest
            .strip_prefix(',')
            .is_some_and(|after| letters > 0 || !after.starts_with(|c: char| c.is_ascii_digit()));
    if !tail_is_apart {
        return None;
    }
    let amount = number.parse::<f64>().ok()? * scale;
    amount.is_finite().then_some(ReadValue {
        amount,
        scale,
        unit,
    })
}

fn is_scale_or_unit(c: char) -> bool {
    scale_of(c).is_some() || unit_of(c).is_some()
}

fn scale_of(c: char) -> Option<f64> {
    Some(match c {
        'p' => 1e-12,
        'n' => 1e-9,
        'u' => 1e-6,
        'm' => 1e-3,
        'k' | 'K' => 1e3,
        'M' => 1e6,
        'G' => 1e9,
        _ => return None,
    })
}

fn unit_of(c: char) -> Option<char> {
    matches!(c, 'R' | 'F' | 'H').then_some(c)
}
