//! `audit_test_points`: which nets that bring-up needs can be probed on the
//! saved board, and from which side.
//!
//! The board's side of `audit_power_rails`' schematic test-point check. A pad
//! is reachable from a side as KiCad's IPC-D-356 export has it
//! (`pcbnew/exporters/export_d356.cpp`): copper on that outer layer, and that
//! side's solder mask open.

use super::design_review::is_ground_name;
use super::fab_profile_jlcpcb::{layer_names, outer_sides};
use super::library::PadFabricationProperty;
use super::netclass_pattern::wildcard_matches;
use super::{board_source, malformed_file_refusal, opt_str_list, read_file_or_refusal};
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{BoundedList, ToolContext, ToolDef, get_path, invalid_arg, response_limit};
use copperpour_sexp::SexpNode;
use copperpour_sexp::board::{footprint_reference_str, footprints};
use copperpour_sexp::net::net_name;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

const DEFAULT_REFERENCES: [&str; 1] = ["TP*"];
/// KiCad's stock test points, pin headers and sockets, and the headers debug
/// probes plug into, from a project's own copy of a library too. None of the
/// stock ones has the test point pad property.
const DEFAULT_FOOTPRINTS: [&str; 5] = [
    "*TestPoint*",
    "*PinHeader_*",
    "*PinSocket_*",
    "*IDC-Header_*",
    "*Tag-Connect_*",
];

pub(super) fn tool() -> ToolDef {
    tool!(
        "audit_test_points",
        "Report which nets that board bring-up needs have a test point on the saved .kicad_pcb, \
         which have none, and the side (F.Cu, B.Cu) each test point can be probed from. \
         Required nets are those `groups` recognises plus those in `nets`. `power`: a net with a \
         power input or output pin, or a name that starts like a rail's (+5V, 1V8, P3V3, VCC, VDD, \
         VIN, VBAT, VBUS, VSYS), ground and signals such as 5V_EN left out. `reset` and `debug` \
         (SWD, JTAG, UPDI): a usual word for one, such as NRST, SWDIO or TCK, in a pin's name or \
         the net's. `required_by` gives the pin or name. A pin with another use too, such as \
         ~{RESET}/PB5, is not decided: `coverage` lists its net when that has no test point, \
         unless it is a flash memory's data pin or the net is a rail or ground. Name any other \
         critical net, ground and UART or ISP lines included, in `nets`. A test point is a pad \
         of a footprint that matches one of the patterns (by default references TP*, and \
         footprints named as KiCad's test points, pin headers and sockets, IDC headers and \
         Tag-Connect pads), or any pad with KiCad's test point fabrication property. It counts \
         only where its copper is on an outer layer and that side's solder mask is open; one that \
         is not is listed in `unreachable`. Do Not Populate makes no difference: the pad is \
         there. \
         `status` is `missing`, `covered`, or `incomplete` when none is missing but `coverage` \
         names what could not be checked. Not checked: room for a probe, whether copper joins the \
         test point to its net (run_drc lists what is unrouted), and whether the board's nets \
         match the schematic.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "groups": {
                    "type": "array",
                    "items": { "type": "string", "enum": ["power", "reset", "debug"] },
                    "uniqueItems": true,
                    "default": ["power", "reset", "debug"],
                    "description": "Kinds of net to recognise and require; [] requires only `nets`"
                },
                "nets": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "uniqueItems": true,
                    "description": "More nets to require, as the board spells them, or patterns with * and ?, e.g. [\"GND\", \"/UART.*\"]. One that names no connected net is refused"
                },
                "reference_patterns": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "description": "References of test points, with * and ?; replaces the default [\"TP*\"]"
                },
                "footprint_patterns": {
                    "type": "array",
                    "items": { "type": "string", "minLength": 1 },
                    "description": "Library ids of test-point footprints, with * and ?; replaces the default [\"*TestPoint*\", \"*PinHeader_*\", \"*PinSocket_*\", \"*IDC-Header_*\", \"*Tag-Connect_*\"]"
                },
                "field_patterns": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "name": { "type": "string", "minLength": 1 },
                            "pattern": { "type": "string", "minLength": 1 }
                        },
                        "required": ["name", "pattern"]
                    },
                    "description": "Footprint fields that mark a test point, e.g. [{\"name\": \"Function\", \"pattern\": \"Test*\"}]; none by default"
                },
                "limit": { "type": "integer", "minimum": 0, "default": 50,
                    "description": "Most entries in `nets`, missing ones first, and in each list of `coverage`; the counts and the status cover all" }
            },
            "required": ["board"]
        }),
        |args, ctx| async move { handle_audit_test_points(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::SavedSnapshot)
}

async fn handle_audit_test_points(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board_path = get_path(args, "board")?;
    let limit = match response_limit(args, 50) {
        Ok(limit) => limit,
        Err(refusal) => return Ok(refusal),
    };
    let request = match Request::from_args(args) {
        Ok(request) => request,
        Err(refusal) => return Ok(refusal),
    };
    let text = match read_file_or_refusal(&board_path, "Board file", "Cannot read board")? {
        Ok(text) => text,
        Err(refusal) => return Ok(refusal),
    };
    let tree = match copperpour_sexp::parse_sexp(&text) {
        Ok(tree) => tree,
        Err(error) => {
            return Ok(malformed_file_refusal(
                &board_path,
                "Cannot read board",
                format!("malformed_sexp: {error}"),
            ));
        }
    };

    let board = Board::read(&tree, &request.patterns);
    let required = match request.required(&board) {
        Ok(required) => required,
        Err(refusal) => return Ok(refusal),
    };
    let missing = required.iter().filter(|net| net.is_missing()).count();
    let recognized: BTreeMap<Group, usize> = request
        .groups
        .iter()
        .map(|group| {
            let by = |net: &&RequiredNet| net.required_by.iter().any(|r| r.group == *group);
            (*group, required.iter().filter(by).count())
        })
        .collect();
    let not_checked = board.not_checked(&request, &required, &recognized, limit);
    let listed = BoundedList::new(&required, limit);
    let mut body = json!({
        "audit": "test_points",
        "status": match (missing, not_checked.is_empty()) {
            (0, true) => "covered",
            (0, false) => "incomplete",
            _ => "missing",
        },
        "required_count": required.len(),
        "covered_count": required.len() - missing,
        "missing_count": missing,
        "recognized_counts": recognized,
        "test_point_count": board.test_points,
        "test_points_without_net": board.unassigned,
        "nets_shown": listed.shown,
        "nets_truncated": listed.truncated,
        "nets": listed.items,
        "coverage": {
            "status": if not_checked.is_empty() { "complete" } else { "partial" },
            "not_checked": not_checked,
        },
    });
    board_source::provenance(
        &mut body,
        json!({ "board": board_source::FROM_SAVED_BOARD }),
        board_source::saved_snapshot_evidence(ctx, &board_path),
    );
    Ok(CallToolResult::json(&body))
}

// ─── What is asked ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Group {
    Power,
    Reset,
    Debug,
    /// The caller's `nets`.
    Nets,
}

struct Request {
    groups: Vec<Group>,
    nets: Vec<String>,
    patterns: Patterns,
}

impl Request {
    fn from_args(args: &Value) -> Result<Self, CallToolResult> {
        let groups = match opt_str_list(args, "groups")? {
            None => vec![Group::Power, Group::Reset, Group::Debug],
            Some(names) => names
                .iter()
                .map(|name| match name.as_str() {
                    "power" => Ok(Group::Power),
                    "reset" => Ok(Group::Reset),
                    "debug" => Ok(Group::Debug),
                    _ => Err(invalid_arg("groups", "must be of power, reset and debug")),
                })
                .collect::<Result<_, _>>()?,
        };
        let nets = opt_str_list(args, "nets")?.unwrap_or_default();
        if groups.is_empty() && nets.is_empty() {
            return Err(invalid_arg(
                "nets",
                "name at least one net when `groups` is empty",
            ));
        }
        let fields = match &args["field_patterns"] {
            Value::Null => Vec::new(),
            value => serde_json::from_value(value.clone())
                .map_err(|error| invalid_arg("field_patterns", error.to_string()))?,
        };
        let or_default = |given: Option<Vec<String>>, default: &[&str]| {
            given.unwrap_or_else(|| default.iter().map(|p| (*p).to_owned()).collect())
        };
        Ok(Self {
            groups,
            nets,
            patterns: Patterns {
                references: or_default(
                    opt_str_list(args, "reference_patterns")?,
                    &DEFAULT_REFERENCES,
                ),
                footprints: or_default(
                    opt_str_list(args, "footprint_patterns")?,
                    &DEFAULT_FOOTPRINTS,
                ),
                fields,
            },
        })
    }

    /// The required nets, missing ones first.
    fn required<'a>(&self, board: &'a Board) -> Result<Vec<RequiredNet<'a>>, CallToolResult> {
        let mut reasons: BTreeMap<&str, Vec<Reason>> = BTreeMap::new();
        for (name, net) in &board.nets {
            for (&group, evidence) in &net.recognized {
                if self.groups.contains(&group) {
                    let evidence = evidence.clone();
                    reasons
                        .entry(name)
                        .or_default()
                        .push(Reason { group, evidence });
                }
            }
        }
        let mut unknown = Vec::new();
        for wanted in &self.nets {
            let named: Vec<&String> = board
                .nets
                .keys()
                .filter(|name| wildcard_matches(wanted, name))
                .collect();
            if named.is_empty() {
                unknown.push(format!("'{wanted}'"));
            }
            for name in named {
                reasons.entry(name).or_default().push(Reason {
                    group: Group::Nets,
                    evidence: wanted.clone(),
                });
            }
        }
        if !unknown.is_empty() {
            return Err(invalid_arg(
                "nets",
                format!("no connected pad's net is {}", unknown.join(", ")),
            ));
        }
        let mut required: Vec<RequiredNet> = reasons
            .into_iter()
            .map(|(name, required_by)| RequiredNet::new(name, required_by, &board.nets[name]))
            .collect();
        required.sort_by_key(|net| !net.is_missing());
        Ok(required)
    }
}

struct Patterns {
    references: Vec<String>,
    footprints: Vec<String>,
    fields: Vec<FieldPattern>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldPattern {
    name: String,
    pattern: String,
}

impl Patterns {
    fn match_footprint(&self, footprint: &SexpNode, reference: &str) -> bool {
        let any = |patterns: &[String], name| patterns.iter().any(|p| wildcard_matches(p, name));
        any(&self.references, reference)
            || any(&self.footprints, text_at(footprint, 1))
            || self.fields.iter().any(|field| {
                footprint
                    .property_value(&field.name)
                    .is_some_and(|value| wildcard_matches(&field.pattern, value))
            })
    }
}

// ─── What is answered ────────────────────────────────────────────────────────

/// Why a net is required: the pin or name that says so, or the caller's entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Reason {
    group: Group,
    evidence: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
struct TestPad {
    reference: String,
    pad: String,
    /// Where a probe reaches it; empty when it cannot.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sides: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
struct RequiredNet<'a> {
    net: &'a str,
    status: &'static str,
    required_by: Vec<Reason>,
    sides: Vec<&'static str>,
    test_points: Vec<&'a TestPad>,
    /// Test pads on the net that no probe reaches.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unreachable: Vec<&'a TestPad>,
}

impl<'a> RequiredNet<'a> {
    fn new(name: &'a str, required_by: Vec<Reason>, net: &'a Net) -> Self {
        let (test_points, unreachable): (Vec<_>, Vec<_>) =
            net.test_pads.iter().partition(|pad| !pad.sides.is_empty());
        let on = |side| {
            test_points
                .iter()
                .any(|pad: &&TestPad| pad.sides.contains(&side))
        };
        let sides = side_names(SIDES.map(on));
        Self {
            net: name,
            status: if test_points.is_empty() {
                "missing"
            } else {
                "covered"
            },
            required_by,
            sides,
            test_points,
            unreachable,
        }
    }

    fn is_missing(&self) -> bool {
        self.test_points.is_empty()
    }
}

// ─── Reading the board ───────────────────────────────────────────────────────

#[derive(Default)]
struct Net {
    /// The groups it belongs to, each with the first evidence found.
    recognized: BTreeMap<Group, String>,
    /// The groups it may belong to, by a pin that has another use too.
    shared: BTreeMap<Group, String>,
    /// A converter's switch pin is on it.
    switched: bool,
    test_pads: Vec<TestPad>,
}

#[derive(Default)]
struct Board {
    /// The nets that join pads, by name.
    nets: BTreeMap<String, Net>,
    /// Footprints with a test pad.
    test_points: usize,
    /// Those with no net on any pad.
    unassigned: Vec<String>,
    /// Pads whose net could not be read, and test pads without layers.
    unreadable: Vec<String>,
    /// Nets with a pad that has no pin type, as no schematic gave it.
    untyped: BTreeSet<String>,
}

impl Board {
    fn read(tree: &SexpNode, patterns: &Patterns) -> Self {
        let mut board = Self::default();
        for footprint in footprints(tree) {
            let reference = footprint_reference_str(footprint).unwrap_or_default();
            let matches = patterns.match_footprint(footprint, reference);
            let mut connected = false;
            // Each test pin's net, number and sides: one pin can be several
            // pads that share its number.
            let mut pins: Vec<(Option<&str>, &str, [bool; 2])> = Vec::new();
            for pad in footprint.find_all("pad") {
                let layers = layer_names(pad);
                let number = text_at(pad, 1);
                let is_test_pad = matches
                    || PadFabricationProperty::of_pad(pad) == PadFabricationProperty::Testpoint;
                let net = pad.find("net").map_or(Some(""), net_name);
                if net.is_none() || (is_test_pad && layers.is_empty()) {
                    board.unreadable.push(format!("{reference}.{number}"));
                }
                connected |= net.is_none();
                // KiCad's net for a pin that joins nothing is `unconnected-(…)`.
                let net = net.filter(|name| !name.is_empty() && !name.starts_with("unconnected-("));
                connected |= net.is_some();
                if is_test_pad {
                    let sides = reachable_sides(&layers);
                    match pins.iter_mut().find(|pin| (pin.0, pin.1) == (net, number)) {
                        Some(pin) => pin.2 = [pin.2[0] || sides[0], pin.2[1] || sides[1]],
                        None => pins.push((net, number, sides)),
                    }
                }
                let Some(net) = net else { continue };
                let entry = board.nets.entry(net.to_owned()).or_default();
                let kind = pad.find_str("pintype").unwrap_or_default();
                if kind.is_empty() {
                    board.untyped.insert(net.to_owned());
                }
                // KiCad 10 writes a pad's pin as `<name>_<pad number>`
                // (`eeschema/netlist_exporters/netlist_exporter_xml.cpp`),
                // KiCad 9 as its name.
                let function = pad.find_str("pinfunction").unwrap_or_default();
                let function = function
                    .strip_suffix(number)
                    .and_then(|name| name.strip_suffix('_'))
                    .unwrap_or(function);
                entry.switched |= is_switch_pin(function);
                let (groups, shared) = pin_groups(net, function, kind);
                let found = if shared {
                    &mut entry.shared
                } else {
                    &mut entry.recognized
                };
                for group in groups {
                    let evidence = format!("pin {reference}.{number} {function}");
                    let evidence = evidence.trim_end().to_owned();
                    found.entry(group).or_insert(evidence);
                }
            }
            board.test_points += usize::from(!pins.is_empty());
            if !pins.is_empty() && !connected {
                board.unassigned.push(reference.to_owned());
            }
            for (net, number, sides) in pins {
                if let Some(net) = net.and_then(|net| board.nets.get_mut(net)) {
                    net.test_pads.push(TestPad {
                        reference: reference.to_owned(),
                        pad: number.to_owned(),
                        sides: side_names(sides),
                    });
                }
            }
        }
        for (name, net) in &mut board.nets {
            for group in name_groups(name, net.switched) {
                let evidence = || "net name".to_owned();
                net.recognized.entry(group).or_insert_with(evidence);
            }
            // A reset or debug pin tied to a rail makes it no reset or debug net.
            if net.recognized.contains_key(&Group::Power) {
                net.recognized.retain(|group, _| *group == Group::Power);
                net.shared.clear();
            }
        }
        board
    }

    fn not_checked(
        &self,
        request: &Request,
        required: &[RequiredNet],
        recognized: &BTreeMap<Group, usize>,
        limit: usize,
    ) -> Vec<Value> {
        let mut out = Vec::new();
        let mut add = |reason: &str, detail: &str, key: &str, entries: Vec<Value>| {
            if !entries.is_empty() {
                let listed = BoundedList::new(&entries, limit);
                out.push(json!({
                    "reason": reason, "detail": detail, "count": listed.count, key: listed.items,
                }));
            }
        };
        add(
            "unreadable_pads",
            "the net or the layers of these pads could not be read",
            "pads",
            self.unreadable.iter().map(|pad| json!(pad)).collect(),
        );
        // A net with a test point is covered, whether it is required or not.
        let open = |name: &str| {
            !required.iter().any(|net| net.net == name)
                && self.nets[name]
                    .test_pads
                    .iter()
                    .all(|pad| pad.sides.is_empty())
        };
        if !request.groups.is_empty() {
            let untyped = self.untyped.iter();
            add(
                "no_pin_types",
                "these nets have no test point and a pad without a pin type, so a power, reset or \
                 debug pin on them would not show. Update the board from the schematic, or pass \
                 `groups: []` and name all their nets in `nets`",
                "nets",
                untyped
                    .filter(|name| !is_ground_net(name) && open(name))
                    // A rail is no reset or debug net, whatever is on it.
                    .filter(|name| !self.nets[*name].recognized.contains_key(&Group::Power))
                    .map(|name| json!(name))
                    .collect(),
            );
        }
        let shared = self.nets.iter().filter(|(name, _)| open(name));
        add(
            "shared_pins",
            "these nets have no test point, and a reset or debug pin that can be something else \
             too. Name those that matter in `nets`; if others are left, leave the group out of \
             `groups` ([] for none) and name all its nets",
            "nets",
            shared
                .filter_map(|(name, net)| {
                    let mut pins = net.shared.iter();
                    let (_, pin) = pins.find(|(group, _)| request.groups.contains(group))?;
                    Some(json!({ "net": name, "evidence": pin }))
                })
                .collect(),
        );
        let none = recognized.iter().filter(|(_, count)| **count == 0);
        add(
            "no_required_nets",
            "no connected net was recognised as one of these groups. Name theirs in `nets`, and \
             leave the group out of `groups` ([] for none)",
            "groups",
            none.map(|(group, _)| json!(group)).collect(),
        );
        out
    }
}

fn text_at(node: &SexpNode, index: usize) -> &str {
    node.get(index)
        .and_then(SexpNode::as_str)
        .unwrap_or_default()
}

const SIDES: [&str; 2] = ["F.Cu", "B.Cu"];

fn side_names(reached: [bool; 2]) -> Vec<&'static str> {
    let sides = SIDES.into_iter().zip(reached);
    sides.filter_map(|(side, on)| on.then_some(side)).collect()
}

/// Whether a probe reaches a pad from each of [`SIDES`]: outer copper, and
/// that side's mask open.
fn reachable_sides(layers: &[&str]) -> [bool; 2] {
    let copper = outer_sides(layers, "Cu");
    let mask = outer_sides(layers, "Mask");
    [copper.0 && mask.0, copper.1 && mask.1]
}

// ─── Recognising nets ────────────────────────────────────────────────────────

const RESET: [&str; 18] = [
    "RESET", "RESETN", "NRESET", "RESETB", "RST", "RSTN", "NRST", "RSTB", "SRST", "SRSTN", "NSRST",
    "PERST", "PERSTN", "MCLR", "SYSRESET", "SYSRST", "RSTI", "RSTO",
];
const DEBUG: [&str; 23] = [
    "SWD", "SWDIO", "SWCLK", "SWDCLK", "SWO", "JTAG", "TCK", "TMS", "TDI", "TDO", "TRST", "TRSTN",
    "NTRST", "JTCK", "JTMS", "JTDI", "JTDO", "NJTRST", "MTCK", "MTMS", "MTDI", "MTDO", "UPDI",
];
/// What a flash memory calls the data line that its reset can share.
const MEMORY_DATA: [&str; 3] = ["HOLD", "SIO", "DQ"];
/// How a supply's name starts, `AVDD` and `PVIN` by what follows their first letter.
const RAILS: [&str; 7] = ["V+", "VCC", "VDD", "VBUS", "VIN", "VBAT", "VSYS"];
/// Signals named after the rail they belong to, as `5V_EN`.
const NOT_A_RAIL: [&str; 11] = [
    "EN", "FB", "BOOT", "BST", "PHASE", "MODE", "PG", "PGOOD", "SENSE", "DET", "MON",
];
/// A converter's switch pin, which its symbol can have as a power output.
const SWITCH_NODE: [&str; 2] = ["SW", "LX"];

fn is_digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// Whether one of a name's words is in `list`, a digit at its end aside.
fn has_word(name: &str, list: &[&str]) -> bool {
    words(name).any(|word| list.contains(&word.strip_suffix(is_digit).unwrap_or(&word)))
}

fn words(name: &str) -> impl Iterator<Item = String> + '_ {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .map(str::to_ascii_uppercase)
}

fn word_groups(name: &str) -> Vec<Group> {
    let lists = [(Group::Reset, &RESET[..]), (Group::Debug, &DEBUG[..])];
    let found = lists.into_iter().filter(|(_, list)| has_word(name, list));
    found.map(|(group, _)| group).collect()
}

/// A port, as `PB4`, `GPIO12` or the `IO` of an FPGA's pin.
fn is_port(word: &str) -> bool {
    let port = word.trim_end_matches(is_digit);
    ["GPIO", "IO"].contains(&port) || (port != word && port.len() == 2 && port.starts_with('P'))
}

/// `0V`, `0V0` and `ISO_0V` are ground, `0V9` is a supply.
fn is_ground(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let mut volts = upper.split('_').filter_map(|part| part.strip_prefix("0V"));
    is_ground_name(name)
        || upper.contains("VSS")
        || volts.any(|rest| !rest.trim_start_matches('0').starts_with(is_digit))
}

fn is_ground_net(net: &str) -> bool {
    let name = own_name(net);
    is_ground(name) || is_ground(bus_member(name))
}

/// A converter's switch pin. `5V_SW` is a load switch's output.
fn is_switch_pin(function: &str) -> bool {
    has_word(function, &SWITCH_NODE) && !is_rail_name(function)
}

/// Whether a net or a pin is named as a supply is: `+12V`, `P3V3`, `1V8`,
/// `V_{BAT}`, and not as a reset or debug line of that supply.
fn is_rail_name(name: &str) -> bool {
    let plain = name.replace("_{", "").replace('}', "").to_ascii_uppercase();
    let volts = plain.trim_start_matches(['+', '-', 'P']);
    let unit = volts.trim_start_matches(|c| is_digit(c) || c == '.');
    let voltage = unit.len() < volts.len() && unit.starts_with('V');
    let positive = plain.trim_start_matches('+');
    let after_first = positive.strip_prefix(['A', 'D', 'P']).unwrap_or(positive);
    (voltage || RAILS.iter().any(|rail| after_first.starts_with(rail)))
        && !is_ground(name)
        && word_groups(name).is_empty()
}

/// The groups a pin puts its net in, and whether it can also be something
/// else: `SWDIO/TMS` is a debug pin by both its names, `~{RESET}/PB5` and
/// `PB4(NJTRST)` may be ports. The reset of a flash memory's
/// `~{HOLD}/~{RESET}/IO3` is a data line.
fn pin_groups(net: &str, function: &str, kind: &str) -> (Vec<Group>, bool) {
    if is_ground_net(net) || (own_name(net).starts_with("Net-(") && is_ground(function)) {
        return (Vec::new(), false);
    }
    let signal = has_word(function, &NOT_A_RAIL);
    let supply = match kind {
        "power_in" => true,
        "power_out" => !signal && !is_switch_pin(function),
        // Many imported symbols' pins have no type that says more.
        "unspecified" | "passive" | "" => !signal && is_rail_name(function),
        _ => false,
    };
    if supply {
        return (vec![Group::Power], false);
    }
    let mut groups = word_groups(function);
    if has_word(function, &MEMORY_DATA) {
        groups.retain(|group| *group != Group::Reset);
    }
    let other_use = function
        .split(['/', '('])
        .any(|name| word_groups(name).is_empty())
        || words(function).any(|word| is_port(&word));
    (groups, other_use)
}

/// What a net's own name makes it. KiCad's `Net-(U1-VBAT)` is no name of its
/// own: it repeats a pin's, which [`pin_groups`] reads. `5V_SW` is a rail,
/// unless a converter's switch pin is on it (`switched`).
fn name_groups(net: &str, switched: bool) -> Vec<Group> {
    let name = own_name(net);
    if name.starts_with("Net-(") || is_ground_net(net) {
        return Vec::new();
    }
    let mut groups = word_groups(name);
    // KiCad's own power nets start with a plus, `+BATT` among them.
    let plus = |name: &str| name.len() > 1 && name.starts_with('+') && groups.is_empty();
    let rail = [name, bus_member(name)]
        .iter()
        .any(|name| plus(name) || is_rail_name(name));
    let signal = has_word(name, &NOT_A_RAIL) || (switched && has_word(name, &SWITCH_NODE));
    if rail && !signal {
        groups.push(Group::Power);
    }
    groups
}

/// The part after the dot where a net is a member of a bus, as `USB.VBUS`;
/// `VREF_2.5V` is a voltage.
fn bus_member(name: &str) -> &str {
    name.rsplit_once('.')
        .filter(|(bus, member)| !(bus.ends_with(is_digit) && member.starts_with(is_digit)))
        .map_or(name, |(_, member)| member)
}

/// A net's name without its sheet path.
fn own_name(net: &str) -> &str {
    net.rsplit('/').next().unwrap_or(net)
}
