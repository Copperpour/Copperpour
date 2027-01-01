//! `set_custom_rule` and `delete_custom_rule`: add, replace or delete one
//! named rule in a board's sibling `.kicad_dru`, after checking the whole file
//! as KiCad 10 reads it and having kicad-cli load it.
//!
//! KiCad loads a custom rules file whole or not at all, and `kicad-cli`
//! swallows the parse error and checks against its implicit rules alone
//! (#108), so one malformed rule silently disables every other. The check
//! follows KiCad 10.0.6: `DRC_RULES_PARSER` (`pcbnew/drc/drc_rule_parser.cpp`)
//! over `DSNLEXER` (`common/dsnlexer.cpp`), and for conditions and values the
//! expression compiler (`common/libeval_compiler`) with the items and
//! functions of `PCBEXPR_UCODE` (`pcbnew/pcbexpr_evaluator.cpp`,
//! `pcbnew/pcbexpr_functions.cpp`). It names the rule and the fault. It does
//! not check property names, which KiCad looks up in its property manager at
//! run time, so a probe then has kicad-cli load the file on a copy of the
//! board; that verdict is KiCad's own, but names nothing. A board with no item
//! gives the probe nothing to test, so there the check alone decides.
//!
//! `list_custom_rules` lists the file's rules with the same check, without
//! the probe.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::pcb_components::escape_sexp_string;
use crate::tools::verification::sibling_custom_rules_path;
use crate::tools::{
    ToolContext, ToolDef, file_outcome_uncertain, get_path, invalid_arg,
    mutation_outcome_uncertain, opt_str, require_str, write_if_unchanged,
};
use anyhow::Context;
use copperpour_sexp::layers::{self, Layer};
#[cfg(test)]
use copperpour_sexp::parser::MAX_NESTING_DEPTH;
use copperpour_sexp::writer::{read_consistent, with_line_ending};
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;

/// The constraint types a caller may write: those whose values are min, opt
/// and max, the two that take none (`VALUELESS_TYPES`), `disallow`, which
/// takes item types (`DISALLOW_ITEMS`), and `return_path`, which takes a
/// reference layer and net. Lengths are written in mm; `track_angle`,
/// `via_count`, `microvia_stack_depth` and `hole_aspect_ratio` are among
/// KiCad's unitless types.
const CALLER_TYPES: &[&str] = &[
    "annular_width",
    "bridged_mask",
    "clearance",
    "connection_width",
    "courtyard_clearance",
    "creepage",
    "diff_pair_gap",
    "diff_pair_uncoupled",
    "disallow",
    "edge_clearance",
    "hole_aspect_ratio",
    "hole_clearance",
    "hole_size",
    "hole_to_hole",
    "length",
    "line_width",
    "microvia_stack_depth",
    "net_chain_length",
    "physical_clearance",
    "physical_hole_clearance",
    "return_path",
    "silk_clearance",
    "skew",
    "solder_mask_expansion",
    "solder_mask_sliver",
    "solder_paste_abs_margin",
    "stub_length",
    "text_height",
    "text_thickness",
    "thermal_relief_gap",
    "thermal_spoke_width",
    "track_angle",
    "track_segment_length",
    "track_width",
    "via_count",
    "via_dangling",
    "via_diameter",
];

/// The types that take no min, opt or max: KiCad's DRC reads only their
/// rule's severity (`pcbnew/drc/drc_test_provider_solder_mask.cpp`,
/// `pcbnew/drc/drc_test_provider_connectivity.cpp`).
const VALUELESS_TYPES: &[&str] = &["bridged_mask", "via_dangling"];

/// The net chain types that take lengths. KiCad's DRC skips one with neither
/// min nor max without a word
/// (`pcbnew/drc/drc_test_provider_matched_length.cpp`).
const NET_CHAIN_LENGTHS: &[&str] = &["net_chain_length", "stub_length"];

/// The KiCad 11 types whose DRC checks inspect only `max`, silently ignoring
/// `min`, `opt` or a missing `max`
/// (`pcbnew/drc/drc_test_provider_via_stack.cpp`).
const MAX_ONLY_TYPES: &[&str] = &["hole_aspect_ratio", "microvia_stack_depth"];

use copperpour_tool_api::tools::dru_rules::{DISALLOW_ITEMS, SEVERITIES, UNITLESS_TYPES};

/// The rule the probe adds to its copy of the file. Its assertion fails on
/// every item, so kicad-cli reports it when, and only when, it loaded the file.
const PROBE_RULE: &str = "copperpour_probe";

/// A board's top-level nodes that KiCad's DRC tests rules against
/// (`DRC_TEST_PROVIDER::forEachGeometryItem`), KiCad 11's ellipses included. A
/// board with none of them gives the probe nothing to report, and no rule
/// anything to act on yet.
const DRC_ITEMS: &[&str] = &[
    "arc",
    "barcode",
    "dimension",
    "footprint",
    "gr_arc",
    "gr_circle",
    "gr_curve",
    "gr_ellipse",
    "gr_ellipse_arc",
    "gr_line",
    "gr_poly",
    "gr_rect",
    "gr_text",
    "gr_text_box",
    "module",
    "segment",
    "table",
    "target",
    "via",
    "zone",
];

pub(super) fn tool() -> ToolDef {
    tool!(
        "set_custom_rule",
        "Add or replace one named rule in the board's sibling .kicad_dru custom rules file: \
         its constraints and their values, and an optional condition, layer and \
         severity. A rule of the same name is replaced where it stands; a new one goes last, \
         where KiCad gives it precedence over every earlier rule that matches the same items. \
         The rest of the file is left as written. kicad-cli drops a rules file it cannot \
         parse, so the whole file is first checked as KiCad 10 reads it, then loaded by \
         kicad-cli on a copy of the board; a fault, or kicad-cli not loading it, refuses the \
         write. A line_width constraint, which KiCad 11 reads and KiCad 10 does not, is no \
         fault in that first check, though KiCad 10's kicad-cli still refuses it on a board \
         with items. Net chain constraints, microvia_stack_depth and hole_aspect_ratio, \
         KiCad 11's too, are faults unless KiCad 11 saved the board. On a board with no item \
         yet kicad-cli has nothing to test, so the first check alone decides, and the reply \
         names the property names it left unchecked.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "name": { "type": "string", "description": "Rule name. A rule of this name already in the file is replaced" },
                "constraints": {
                    "type": "array",
                    "minItems": 1,
                    "description": "The rule's constraints. Values are in mm, except track_angle in degrees, and via_count, microvia_stack_depth and hole_aspect_ratio without units. bridged_mask and via_dangling take no value, and one given a value is refused: KiCad's DRC reads only the rule's severity. disallow takes no value but items, the item types it disallows; items on any other type is refused. net_chain_length, stub_length and return_path check KiCad 11 net chains, and are refused while the board is saved in a format older than net chains, because KiCad 10 drops a rules file that has one: net_chain_length limits the length of a whole chain, stub_length that of its branches, and each needs min or max; return_path, which takes no value but reference_layer and an optional reference_net, wants zones on that layer along the chain. microvia_stack_depth and hole_aspect_ratio are KiCad 11 constraints too, and are refused while the board is saved in a KiCad 10 or older format: both take only max (KiCad ignores min and opt); microvia_stack_depth takes a whole number of 0 or more hops, and hole_aspect_ratio takes a positive ratio that rounds to at least 0.001 at three decimals (KiCad keeps three decimals and skips zero or negative limits). line_width is KiCad 11's name for text_thickness, which on KiCad 11 also checks graphics; the rule is written as text_thickness, which KiCad 10 and 11 both read. zone_connection, min_resolved_spokes and assertion take other arguments, and solder_paste_rel_margin is not a length, so this tool does not write them",
                    "items": {
                        "type": "object",
                        "properties": {
                            "type": { "type": "string", "enum": CALLER_TYPES },
                            "min": { "type": "number" },
                            "opt": { "type": "number" },
                            "max": { "type": "number" },
                            "items": {
                                "type": "array",
                                "minItems": 1,
                                "items": { "type": "string", "enum": DISALLOW_ITEMS }
                            },
                            "reference_layer": { "type": "string", "description": "return_path only, and required there: the copper layer, as the board names it, whose zones must cover the chain's tracks" },
                            "reference_net": { "type": "string", "minLength": 1, "description": "return_path only: count only zones of this net. KiCad matches * and ? as wildcards. Without it any zone on the layer counts" }
                        },
                        "required": ["type"],
                        "additionalProperties": false
                    }
                },
                "condition": { "type": "string", "description": "KiCad rule condition, for example A.hasNetclass('DP') && A.Layer == 'F.Cu'" },
                "layer": { "type": "string", "description": "A layer name as the board names it, 'outer' or 'inner'. KiCad matches * and ? as wildcards" },
                "severity": { "type": "string", "enum": SEVERITIES }
            },
            "required": ["board", "name", "constraints"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_set_custom_rule(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly)
}

pub(super) fn delete_tool() -> ToolDef {
    tool!(
        "delete_custom_rule",
        "Delete one named rule from the board's sibling .kicad_dru custom rules file, with \
         the blank space before it; the rest of the file is left as written. kicad-cli drops \
         a rules file it cannot parse, so, as for set_custom_rule, the file left is first \
         checked as KiCad 10 reads it, then loaded by kicad-cli on a copy of the board; a \
         fault, or kicad-cli not loading it, refuses the delete. A line_width constraint, \
         which KiCad 11 reads and KiCad 10 does not, is no fault in that first check, though \
         KiCad 10's kicad-cli still refuses it on a board with items. Net chain constraints, \
         microvia_stack_depth and hole_aspect_ratio are faults unless KiCad 11 saved the \
         board. On a board with no item yet the first check alone decides. A name no rule \
         has, or one two rules have, is refused.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "name": { "type": "string", "description": "Name of the rule to delete" }
            },
            "required": ["board", "name"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_delete_custom_rule(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::ClosedBoardOnly)
}

pub(super) fn list_tool() -> ToolDef {
    tool!(
        "list_custom_rules",
        "List the rules in the board's sibling .kicad_dru custom rules file. 'board_source' \
         selects 'auto' (default), 'live', or 'saved'. When 'board_source' is 'auto' or 'live' \
         and the exact board is open in KiCad 11, reads them through KiCad 11's \
         GetCustomDesignRules IPC command, mapping KiCad's parse status to exists, rules, and \
         faults (no raw status field is returned): no file sets exists=false, invalid sets \
         exists=true with KiCad's error text in faults, and valid returns structured rules with \
         severity, condition, layer, layer_reported, comments, and constraints; line and raw \
         text are null because KiCad returns parsed rules rather than file slices. On KiCad \
         11.0.0-rc1, GetCustomDesignRules parses the .kicad_dru on disk and omits \
         layer_condition for outer, inner, and wildcard/user-defined layer names; whenever \
         KiCad IPC omits layer_condition (or sends CRLM_UNKNOWN), the rule sets layer to null, \
         layer_reported to false, and includes layer_note explaining that a rule with no layer \
         filter cannot be distinguished from an unreported layer limit (pass \
         board_source='saved' to read raw (layer ...) clauses). board_source='saved' skips \
         IPC and reads the saved .kicad_dru file even when the board is open. \
         board_source='live' never falls back: it refuses with editor_unavailable when KiCad \
         is unreachable, a wrong-document refusal when the board is not open, or \
         unsupported_capability on KiCad 10. Under 'auto', falls back to the saved .kicad_pcb \
         and .kicad_dru files when KiCad is unreachable, the board is not open, or KiCad \
         predates KiCad 11, but refuses with unsafe_file_fallback if the board is lost after a \
         live observation. On the saved path, rules are returned in file order, each with its \
         name, line and text as written, and the faults set_custom_rule's check of the file \
         finds; a fault the check cannot read past hides the rules after it; a string \
         left open, or a text variable, hides them all; line_width is no fault; net chain \
         constraints, microvia_stack_depth and hole_aspect_ratio are faults unless KiCad 11 \
         saved the board; a rule with no name is not listed; kicad-cli is not run, so \
         property names come back unchecked. A board with no rules file has none. Reports \
         provenance.",
        json!({
            "type": "object",
            "properties": {
                "board": { "type": "string", "description": "Path to .kicad_pcb file" },
                "board_source": super::board_source::board_source_schema()
            },
            "required": ["board"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_list_custom_rules(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LivePreferredWithFallback)
}

/// One constraint of the requested rule.
struct Constraint {
    kind: String,
    values: Vec<(&'static str, f64)>,
    items: Vec<String>,
    reference: Option<Reference>,
}

/// What a `return_path` constraint wants copper on.
struct Reference {
    layer: String,
    net: Option<String>,
}

/// The rule a call asks for.
struct Request {
    name: String,
    constraints: Vec<Constraint>,
    condition: Option<String>,
    layer: Option<String>,
    severity: Option<String>,
}

impl Request {
    fn read(args: &serde_json::Value) -> Result<Self, CallToolResult> {
        let name = require_str(args, "name")?.to_string();
        if name.contains(['\n', '\r']) {
            return Err(invalid_arg("name", "KiCad reads a rule name on one line"));
        }
        let mut constraints = Vec::new();
        for (index, item) in args["constraints"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let kind = match require_str(item, "type")? {
                // KiCad 10 drops a rules file that says `line_width`; KiCad 11
                // reads either name.
                "line_width" => "text_thickness",
                kind => kind,
            };
            let values: Vec<_> = ["min", "opt", "max"]
                .into_iter()
                .filter_map(|key| {
                    item[key]
                        .as_f64()
                        .map(|value| (key, if value == 0.0 { 0.0 } else { value }))
                })
                .collect();
            let instead = match kind {
                "disallow" => Some("it takes the item types it disallows in items"),
                "return_path" => Some("it takes reference_layer and reference_net"),
                kind if VALUELESS_TYPES.contains(&kind) => {
                    Some("KiCad reads only the rule's severity")
                }
                _ => None,
            };
            if let (Some(instead), Some((key, _))) = (instead, values.first()) {
                return Err(invalid_arg(
                    &format!("constraints[{index}].{key}"),
                    format!("{kind} takes no min, opt or max; {instead}"),
                ));
            }
            if NET_CHAIN_LENGTHS.contains(&kind)
                && !values.iter().any(|(key, _)| ["min", "max"].contains(key))
            {
                return Err(invalid_arg(
                    &format!("constraints[{index}]"),
                    format!("{kind} needs min or max; KiCad checks nothing against opt alone"),
                ));
            }
            if MAX_ONLY_TYPES.contains(&kind) {
                if let Some((key, _)) = values.iter().find(|(key, _)| *key != "max") {
                    return Err(invalid_arg(
                        &format!("constraints[{index}].{key}"),
                        format!("{kind} takes only max; KiCad ignores min and opt"),
                    ));
                }
                let Some((_, max)) = values.iter().find(|(key, _)| *key == "max") else {
                    return Err(invalid_arg(
                        &format!("constraints[{index}].max"),
                        format!("{kind} needs max; KiCad checks nothing without it"),
                    ));
                };
                if kind == "hole_aspect_ratio" && (*max * 1000.0).round() < 1.0 {
                    return Err(invalid_arg(
                        &format!("constraints[{index}].max"),
                        "hole_aspect_ratio's max must round to at least 0.001 at three decimals; \
                         KiCad keeps three decimals and skips zero or negative limits",
                    ));
                }
                if kind == "microvia_stack_depth" && (*max < 0.0 || max.fract() != 0.0) {
                    return Err(invalid_arg(
                        &format!("constraints[{index}].max"),
                        "microvia_stack_depth's max must be a whole number of 0 or more",
                    ));
                }
            }
            let reference = Self::reference(kind, item, index)?;
            let items: Option<Vec<String>> = item["items"].as_array().map(|items| {
                items
                    .iter()
                    .filter_map(|name| name.as_str().map(str::to_string))
                    .collect()
            });
            if kind == "disallow" {
                if items.is_none() {
                    return Err(invalid_arg(
                        &format!("constraints[{index}].items"),
                        format!(
                            "disallow needs items, one or more of the item types it disallows: {}",
                            DISALLOW_ITEMS.join(", ")
                        ),
                    ));
                }
            } else if items.is_some() {
                return Err(invalid_arg(
                    &format!("constraints[{index}].items"),
                    format!("{kind} takes no items; only disallow does"),
                ));
            }
            constraints.push(Constraint {
                kind: kind.to_string(),
                values,
                items: items.unwrap_or_default(),
                reference,
            });
        }
        Ok(Self {
            name,
            constraints,
            condition: opt_str(args, "condition").map(str::to_string),
            layer: opt_str(args, "layer").map(str::to_string),
            severity: opt_str(args, "severity").map(str::to_string),
        })
    }

    /// A `return_path` constraint's reference, or the refusal for one that is
    /// missing or on another type. KiCad's DRC skips a return_path with no
    /// layer without a word.
    fn reference(
        kind: &str,
        item: &serde_json::Value,
        index: usize,
    ) -> Result<Option<Reference>, CallToolResult> {
        let argument = |key: &str| format!("constraints[{index}].{key}");
        if kind != "return_path" {
            return match ["reference_layer", "reference_net"]
                .into_iter()
                .find(|key| item.get(key).is_some())
            {
                Some(key) => Err(invalid_arg(
                    &argument(key),
                    format!("{kind} takes no {key}; only return_path does"),
                )),
                None => Ok(None),
            };
        }
        match opt_str(item, "reference_layer") {
            Some(layer) => Ok(Some(Reference {
                layer: layer.to_string(),
                net: opt_str(item, "reference_net").map(str::to_string),
            })),
            None => Err(invalid_arg(
                &argument("reference_layer"),
                "return_path needs reference_layer; KiCad skips the check without one",
            )),
        }
    }

    /// The refusal for a reference layer that is not a copper layer of the
    /// board. KiCad's DRC skips a return_path on a layer it does not know
    /// without a word, and no zone can be on one the board does not have.
    fn unknown_reference_layer(&self, layers: &[Layer]) -> Option<CallToolResult> {
        let copper = layers::copper(layers);
        self.constraints
            .iter()
            .enumerate()
            .find_map(|(index, constraint)| {
                let name = constraint.reference.as_ref()?.layer.as_str();
                let known = copper
                    .iter()
                    .any(|layer| layer.name == name || layer.user_name.as_deref() == Some(name));
                (!known).then(|| {
                    let names: Vec<&str> = copper.iter().map(|layer| layer.name.as_str()).collect();
                    invalid_arg(
                        &format!("constraints[{index}].reference_layer"),
                        format!(
                            "'{name}' is not a copper layer of the board, whose copper layers \
                             are {}",
                            names.join(", ")
                        ),
                    )
                })
            })
    }

    /// The rule as written to the file, in `set_layer_constraints`' layout.
    fn text(&self) -> String {
        let mut text = format!("(rule \"{}\"", escape_sexp_string(&self.name));
        if let Some(condition) = &self.condition {
            text += &format!("\n  (condition \"{}\")", escape_sexp_string(condition));
        }
        match self.layer.as_deref() {
            Some(keyword @ ("outer" | "inner")) => text += &format!("\n  (layer {keyword})"),
            Some(layer) => text += &format!("\n  (layer \"{}\")", escape_sexp_string(layer)),
            None => {}
        }
        for constraint in &self.constraints {
            let unit = if UNITLESS_TYPES.contains(&constraint.kind.as_str()) {
                ""
            } else {
                "mm"
            };
            text += &format!("\n  (constraint {}", constraint.kind);
            for item in &constraint.items {
                text += &format!(" {item}");
            }
            if let Some(Reference { layer, net }) = &constraint.reference {
                text += &format!(" (layer \"{}\")", escape_sexp_string(layer));
                if let Some(net) = net {
                    text += &format!(" (net \"{}\")", escape_sexp_string(net));
                }
            }
            for (key, value) in &constraint.values {
                text += &format!(" ({key} {value}{unit})");
            }
            text.push(')');
        }
        if let Some(severity) = &self.severity {
            text += &format!("\n  (severity {severity})");
        }
        text.push(')');
        text
    }
}

async fn handle_set_custom_rule(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "set_custom_rule";
    let board = get_path(args, "board")?;
    let request = match Request::read(args) {
        Ok(request) => request,
        Err(refusal) => return Ok(refusal),
    };
    let BoardFacts {
        rules_board,
        has_items,
    } = read_board(&board)?;
    if let Some(refusal) = request.unknown_reference_layer(&rules_board.layers) {
        return Ok(refusal);
    }
    let rules_path = sibling_custom_rules_path(&board);
    let read =
        match super::read_optional_file_or_refusal(&rules_path, "Cannot read custom rules file")? {
            Ok(text) => text,
            Err(refusal) => return Ok(refusal),
        };
    let base = rules_base(read.as_deref());

    let named: Vec<RuleSpan> = check_rules(&base, &rules_board)
        .rules
        .into_iter()
        .filter(|rule| rule.name == request.name)
        .collect();
    if named.len() > 1 {
        return Ok(ambiguous_name(
            &rules_path,
            &base,
            &named,
            &request.name,
            "replace",
        ));
    }
    // In the file's line ending; the readback below compares this text.
    let rule = as_written_into_rules(&request.text(), &base);
    let previous = named
        .first()
        .map(|span| base[span.start..span.end].to_string());
    let next = match named.first() {
        Some(span) => format!("{}{}{}", &base[..span.start], rule, &base[span.end..]),
        None => {
            let mut next = base.trim_end().to_string();
            next.push_str(&as_written_into_rules(&format!("\n\n{rule}\n"), &base));
            next
        }
    };

    let checked = check_rules(&next, &rules_board);
    if let Some(refusal) = refusal_to_write(
        ctx,
        OPERATION,
        &board,
        &next,
        &checked,
        has_items,
        "with this rule",
    )
    .await?
    {
        return Ok(refusal);
    }

    let changed = read.as_deref() != Some(next.as_str());
    if changed
        && let Some(refusal) = write_if_unchanged(
            &rules_path,
            "custom rules file",
            OPERATION,
            read.as_deref(),
            next.clone(),
        )?
    {
        return Ok(refusal);
    }

    let written = match read_consistent(&rules_path) {
        Ok(text) => text,
        Err(error) => {
            return Ok(file_outcome_uncertain(
                &rules_path,
                OPERATION,
                format!("the file could not be read back: {error}"),
            ));
        }
    };
    let current = check_rules(&written, &rules_board)
        .rules
        .into_iter()
        .find(|span| span.name == request.name)
        .map(|span| written[span.start..span.end].to_string());
    if current.as_deref() != Some(rule.as_str()) {
        return Ok(mutation_outcome_uncertain(
            &rules_path,
            OPERATION,
            "the rule read back is not the rule written",
        ));
    }

    Ok(CallToolResult::json(&json!({
        "success": true,
        "rules_file": rules_path,
        "name": request.name,
        "created": read.is_none(),
        "changed": changed,
        "previous": previous,
        "current": current,
        "kicad_checked": has_items,
        "unchecked_properties": if has_items { BTreeSet::new() } else { checked.properties },
    })))
}

async fn handle_delete_custom_rule(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    const OPERATION: &str = "delete_custom_rule";
    let board = get_path(args, "board")?;
    let name = match require_str(args, "name") {
        Ok(name) => name,
        Err(refusal) => return Ok(refusal),
    };
    let BoardFacts {
        rules_board,
        has_items,
    } = read_board(&board)?;
    let rules_path = sibling_custom_rules_path(&board);
    let read =
        match super::read_optional_file_or_refusal(&rules_path, "Cannot read custom rules file")? {
            Ok(Some(text)) => text,
            Ok(None) => {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::file_not_found(&rules_path),
                    format!(
                        "'{}' does not exist, so it holds no rule '{name}' to delete.",
                        rules_path.display()
                    ),
                ));
            }
            Err(refusal) => return Ok(refusal),
        };

    let found = check_rules(&read, &rules_board);
    let named: Vec<RuleSpan> = found
        .rules
        .iter()
        .filter(|rule| rule.name == name)
        .cloned()
        .collect();
    let span = match named.as_slice() {
        [span] => span,
        [] => {
            let names: Vec<String> = found
                .rules
                .iter()
                .map(|rule| format!("'{}'", rule.name))
                .collect();
            let mut reason = format!(
                "'{}' holds no rule named '{name}'; the rules read are {}",
                rules_path.display(),
                if names.is_empty() {
                    "none".to_string()
                } else {
                    names.join(", ")
                }
            );
            if !found.faults.is_empty() {
                reason += &format!(
                    ". The check also found: {}. A fault it cannot read past hides every \
                     rule after it",
                    found.faults.join("; ")
                );
            }
            return Ok(invalid_arg("name", &reason));
        }
        _ => return Ok(ambiguous_name(&rules_path, &read, &named, name, "delete")),
    };
    let previous = read[span.start..span.end].to_string();
    let next = without_rule(&read, span);
    if !only_the_rule_went(&read, &next, span) {
        let reason = format!(
            "cutting rule '{name}' out would change how KiCad reads the text beside it on \
             its line: text that then opens the line with '#' is read as a comment"
        );
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::PlanBlocked {
                operation: OPERATION.to_string(),
                reasons: vec![reason.clone()],
            },
            format!(
                "{OPERATION} wrote nothing to '{}': {reason}. Edit the file by hand.",
                rules_path.display()
            ),
        ));
    }

    let checked = check_rules(&next, &rules_board);
    if let Some(refusal) = refusal_to_write(
        ctx,
        OPERATION,
        &board,
        &next,
        &checked,
        has_items,
        "without this rule",
    )
    .await?
    {
        return Ok(refusal);
    }
    if let Some(refusal) = write_if_unchanged(
        &rules_path,
        "custom rules file",
        OPERATION,
        Some(&read),
        next,
    )? {
        return Ok(refusal);
    }

    Ok(CallToolResult::json(&json!({
        "success": true,
        "rules_file": rules_path,
        "name": name,
        "previous": previous,
        "kicad_checked": has_items,
        "unchecked_properties": if has_items { BTreeSet::new() } else { checked.properties },
    })))
}

enum LiveCustomRules {
    Response(copperpour_ipc::proto::kiapi::board::commands::CustomRulesResponse),
    Unsupported { kicad_version: Option<String> },
}

fn live_rule_severity(raw: i32) -> serde_json::Value {
    use copperpour_ipc::proto::kiapi::common::types::RuleSeverity;
    match RuleSeverity::try_from(raw) {
        Ok(RuleSeverity::RsError) => json!("error"),
        Ok(RuleSeverity::RsWarning) => json!("warning"),
        Ok(RuleSeverity::RsExclusion) => json!("exclusion"),
        Ok(RuleSeverity::RsIgnore) => json!("ignore"),
        Ok(RuleSeverity::RsInfo) => json!("info"),
        Ok(RuleSeverity::RsAction) => json!("action"),
        Ok(RuleSeverity::RsDebug) => json!("debug"),
        Ok(RuleSeverity::RsUnknown | RuleSeverity::RsUndefined) => serde_json::Value::Null,
        Err(_) => json!(format!("unknown_{raw}")),
    }
}

fn live_rule_layer(
    condition: Option<&copperpour_ipc::proto::kiapi::board::custom_rule::LayerCondition>,
) -> (serde_json::Value, bool) {
    use copperpour_ipc::proto::kiapi::board::{
        CustomRuleLayerMode, custom_rule::LayerCondition, types::BoardLayer,
    };
    match condition {
        None => (serde_json::Value::Null, false),
        Some(LayerCondition::LayerMode(mode)) => match CustomRuleLayerMode::try_from(*mode) {
            Ok(CustomRuleLayerMode::CrlmOuter) => (json!("outer"), true),
            Ok(CustomRuleLayerMode::CrlmInner) => (json!("inner"), true),
            Ok(CustomRuleLayerMode::CrlmUnknown) => (serde_json::Value::Null, false),
            Err(_) => (json!(format!("unknown_{mode}")), true),
        },
        Some(LayerCondition::SingleLayer(layer)) => {
            let value = match BoardLayer::try_from(*layer) {
                Ok(layer) => match copperpour_ipc::builders::layer_name(layer) {
                    Some(name) => json!(name),
                    None => json!(format!("unknown_{}", layer as i32)),
                },
                Err(_) => json!(format!("unknown_{layer}")),
            };
            (value, true)
        }
    }
}

fn live_disallow_type(raw: i32) -> String {
    use copperpour_ipc::proto::kiapi::board::CustomRuleDisallowType;
    match CustomRuleDisallowType::try_from(raw) {
        Ok(CustomRuleDisallowType::CrdtThroughVias) => "through_via".into(),
        Ok(CustomRuleDisallowType::CrdtMicroVias) => "micro_via".into(),
        Ok(CustomRuleDisallowType::CrdtBlindVias) => "blind_via".into(),
        Ok(CustomRuleDisallowType::CrdtBuriedVias) => "buried_via".into(),
        Ok(CustomRuleDisallowType::CrdtTracks) => "track".into(),
        Ok(CustomRuleDisallowType::CrdtPads) => "pad".into(),
        Ok(CustomRuleDisallowType::CrdtZones) => "zone".into(),
        Ok(CustomRuleDisallowType::CrdtTexts) => "text".into(),
        Ok(CustomRuleDisallowType::CrdtGraphics) => "graphic".into(),
        Ok(CustomRuleDisallowType::CrdtHoles) => "hole".into(),
        Ok(CustomRuleDisallowType::CrdtFootprints) => "footprint".into(),
        Ok(CustomRuleDisallowType::CrdtUnknown) | Err(_) => format!("unknown_{raw}"),
    }
}

fn live_constraint_json(
    constraint: &copperpour_ipc::proto::kiapi::board::CustomRuleConstraint,
) -> serde_json::Value {
    use copperpour_ipc::builders::nm_to_mm;
    use copperpour_ipc::proto::kiapi::board::{
        CustomRuleConstraintOption, CustomRuleConstraintType, custom_rule_constraint::Value,
        types::ZoneConnectionStyle,
    };

    let mut within_diff_pairs = constraint
        .options
        .contains(&(CustomRuleConstraintOption::CrcoSkewWithinDiffPairs as i32));
    let time_domain = constraint
        .options
        .contains(&(CustomRuleConstraintOption::CrcoTimeDomain as i32));

    let kind_enum = CustomRuleConstraintType::try_from(constraint.r#type).ok();
    let kind = match kind_enum {
        Some(CustomRuleConstraintType::CrctClearance) => "clearance".into(),
        Some(CustomRuleConstraintType::CrctCreepage) => "creepage".into(),
        Some(CustomRuleConstraintType::CrctHoleClearance) => "hole_clearance".into(),
        Some(CustomRuleConstraintType::CrctHoleToHole) => "hole_to_hole".into(),
        Some(CustomRuleConstraintType::CrctEdgeClearance) => "edge_clearance".into(),
        Some(CustomRuleConstraintType::CrctHoleSize) => "hole_size".into(),
        Some(CustomRuleConstraintType::CrctCourtyardClearance) => "courtyard_clearance".into(),
        Some(CustomRuleConstraintType::CrctSilkClearance) => "silk_clearance".into(),
        Some(CustomRuleConstraintType::CrctTextHeight) => "text_height".into(),
        // CrctLineWidth and CrctTextThickness share tag 10 (alias in proto).
        Some(CustomRuleConstraintType::CrctLineWidth) => "line_width".into(),
        Some(CustomRuleConstraintType::CrctTrackWidth) => "track_width".into(),
        Some(CustomRuleConstraintType::CrctTrackSegmentLength) => "track_segment_length".into(),
        Some(CustomRuleConstraintType::CrctAnnularWidth) => "annular_width".into(),
        Some(CustomRuleConstraintType::CrctZoneConnection) => "zone_connection".into(),
        Some(CustomRuleConstraintType::CrctThermalReliefGap) => "thermal_relief_gap".into(),
        Some(CustomRuleConstraintType::CrctThermalSpokeWidth) => "thermal_spoke_width".into(),
        Some(CustomRuleConstraintType::CrctMinResolvedSpokes) => "min_resolved_spokes".into(),
        Some(CustomRuleConstraintType::CrctSolderMaskExpansion) => "solder_mask_expansion".into(),
        Some(CustomRuleConstraintType::CrctSolderPasteAbsMargin) => {
            "solder_paste_abs_margin".into()
        }
        Some(CustomRuleConstraintType::CrctSolderPasteRelMargin) => {
            "solder_paste_rel_margin".into()
        }
        Some(CustomRuleConstraintType::CrctDisallow) => "disallow".into(),
        Some(CustomRuleConstraintType::CrctViaDiameter) => "via_diameter".into(),
        Some(CustomRuleConstraintType::CrctLength) => "length".into(),
        Some(CustomRuleConstraintType::CrctSkew) => "skew".into(),
        Some(CustomRuleConstraintType::CrctDiffPairGap) => "diff_pair_gap".into(),
        Some(CustomRuleConstraintType::CrctMaxUncoupled) => "diff_pair_uncoupled".into(),
        Some(CustomRuleConstraintType::CrctDiffPairIntraSkew) => {
            within_diff_pairs = true;
            "skew".into()
        }
        Some(CustomRuleConstraintType::CrctViaCount) => "via_count".into(),
        Some(CustomRuleConstraintType::CrctPhysicalClearance) => "physical_clearance".into(),
        Some(CustomRuleConstraintType::CrctPhysicalHoleClearance) => {
            "physical_hole_clearance".into()
        }
        Some(CustomRuleConstraintType::CrctAssertion) => "assertion".into(),
        Some(CustomRuleConstraintType::CrctConnectionWidth) => "connection_width".into(),
        Some(CustomRuleConstraintType::CrctTrackAngle) => "track_angle".into(),
        Some(CustomRuleConstraintType::CrctViaDangling) => "via_dangling".into(),
        Some(CustomRuleConstraintType::CrctBridgedMask) => "bridged_mask".into(),
        Some(CustomRuleConstraintType::CrctSolderMaskSliver) => "solder_mask_sliver".into(),
        Some(CustomRuleConstraintType::CrctNetChainLength) => "net_chain_length".into(),
        Some(CustomRuleConstraintType::CrctNetChainStubLength) => "stub_length".into(),
        Some(CustomRuleConstraintType::CrctNetChainReturnPath) => "return_path".into(),
        Some(CustomRuleConstraintType::CrctMicroviaStackDepth) => "microvia_stack_depth".into(),
        Some(CustomRuleConstraintType::CrctHoleAspectRatio) => "hole_aspect_ratio".into(),
        Some(CustomRuleConstraintType::CrctUnknown) | None => {
            format!("unknown_{}", constraint.r#type)
        }
    };

    let mut obj = serde_json::Map::new();
    obj.insert("type".into(), json!(kind));
    if let Some(name) = constraint.name.as_deref().filter(|s| !s.is_empty()) {
        obj.insert("name".into(), json!(name));
    }
    if within_diff_pairs {
        obj.insert("within_diff_pairs".into(), json!(true));
    }

    match &constraint.value {
        Some(Value::Numeric(numeric)) => {
            enum Scale {
                Mm,
                Ps,
                Deg,
                Ratio,
                Int,
            }
            let scale = match kind_enum {
                Some(CustomRuleConstraintType::CrctTrackAngle) => Scale::Deg,
                Some(CustomRuleConstraintType::CrctHoleAspectRatio) => Scale::Ratio,
                // Solder paste relative margin is not a length (KiCad 11.0.0-rc1
                // rejects '%' and bare numbers in its parser), and unknown future
                // types may carry non-length units; keep both raw without "mm".
                Some(
                    CustomRuleConstraintType::CrctViaCount
                    | CustomRuleConstraintType::CrctMinResolvedSpokes
                    | CustomRuleConstraintType::CrctViaDangling
                    | CustomRuleConstraintType::CrctBridgedMask
                    | CustomRuleConstraintType::CrctMicroviaStackDepth
                    | CustomRuleConstraintType::CrctSolderPasteRelMargin
                    | CustomRuleConstraintType::CrctUnknown,
                )
                | None => Scale::Int,
                _ if time_domain => Scale::Ps,
                _ => Scale::Mm,
            };
            let convert = |raw: i32| match scale {
                Scale::Mm => json!(nm_to_mm(i64::from(raw))),
                // Verified on KiCad 11.0.0-rc1: 100ps -> 100_000_000 (1e6 per ps).
                Scale::Ps => json!(f64::from(raw) / 1_000_000.0),
                Scale::Deg => json!(raw),
                // Verified on KiCad 11.0.0-rc1: 8.5 -> 8_500 (thousandths).
                Scale::Ratio => json!(f64::from(raw) / 1_000.0),
                Scale::Int => json!(raw),
            };
            let has_any = numeric.min.is_some() || numeric.opt.is_some() || numeric.max.is_some();
            if has_any {
                if let Some(min) = numeric.min {
                    obj.insert("min".into(), convert(min));
                }
                if let Some(opt) = numeric.opt {
                    obj.insert("opt".into(), convert(opt));
                }
                if let Some(max) = numeric.max {
                    obj.insert("max".into(), convert(max));
                }
                match scale {
                    Scale::Mm => {
                        obj.insert("unit".into(), json!("mm"));
                    }
                    Scale::Ps => {
                        obj.insert("unit".into(), json!("ps"));
                    }
                    Scale::Deg => {
                        obj.insert("unit".into(), json!("deg"));
                    }
                    Scale::Ratio => {
                        obj.insert("unit".into(), json!("ratio"));
                    }
                    Scale::Int => {}
                }
            }
        }
        Some(Value::Disallow(disallow)) => {
            let items: Vec<String> = disallow
                .types
                .iter()
                .map(|raw| live_disallow_type(*raw))
                .collect();
            obj.insert("items".into(), json!(items));
        }
        Some(Value::ZoneConnection(style)) => {
            let name = match ZoneConnectionStyle::try_from(*style) {
                Ok(ZoneConnectionStyle::ZcsFull) => "solid".into(),
                Ok(ZoneConnectionStyle::ZcsThermal) => "thermal_reliefs".into(),
                Ok(ZoneConnectionStyle::ZcsNone) => "none".into(),
                Ok(
                    ZoneConnectionStyle::ZcsUnknown
                    | ZoneConnectionStyle::ZcsInherited
                    | ZoneConnectionStyle::ZcsPthThermal,
                )
                | Err(_) => format!("unknown_{style}"),
            };
            obj.insert("zone_connection".into(), json!(name));
        }
        Some(Value::AssertionExpression(expr)) => {
            obj.insert("assertion".into(), json!(expr));
        }
        Some(Value::ReturnPath(rp)) => {
            obj.insert("reference_layer".into(), json!(rp.reference_layer));
            if !rp.reference_net.is_empty() {
                obj.insert("reference_net".into(), json!(rp.reference_net));
            }
        }
        None => {}
    }

    serde_json::Value::Object(obj)
}

fn live_custom_rule_json(
    rule: &copperpour_ipc::proto::kiapi::board::CustomRule,
) -> serde_json::Value {
    let constraints: Vec<serde_json::Value> =
        rule.constraints.iter().map(live_constraint_json).collect();
    let (layer, layer_reported) = live_rule_layer(rule.layer_condition.as_ref());
    let mut obj = serde_json::Map::new();
    obj.insert("name".into(), json!(rule.name));
    obj.insert("line".into(), serde_json::Value::Null);
    obj.insert("text".into(), serde_json::Value::Null);
    obj.insert("severity".into(), live_rule_severity(rule.severity));
    obj.insert(
        "condition".into(),
        json!((!rule.condition.is_empty()).then_some(rule.condition.as_str())),
    );
    obj.insert("layer".into(), layer);
    obj.insert("layer_reported".into(), json!(layer_reported));
    if !layer_reported {
        obj.insert(
            "layer_note".into(),
            json!(
                "KiCad IPC did not report a layer condition; cannot distinguish a rule with no \
                 layer filter from one limited to outer, inner, or wildcard/user-defined layers. \
                 Pass board_source='saved' to read raw (layer ...) clauses."
            ),
        );
    }
    obj.insert("comments".into(), json!(rule.comments));
    obj.insert("constraints".into(), json!(constraints));
    serde_json::Value::Object(obj)
}

async fn handle_list_custom_rules(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    use super::board_source::{self, BoardRead, BoardSource};
    use copperpour_ipc::client::ApiStatusError;
    use copperpour_ipc::proto::kiapi::board::commands::CustomRulesStatus;

    let board = get_path(args, "board")?;
    let source = match BoardSource::from_args(args) {
        Ok(source) => source,
        Err(refusal) => return Ok(refusal),
    };
    let rules_path = sibling_custom_rules_path(&board);

    let observation = board_source::read_board(
        ctx,
        &board,
        source,
        "custom design rules",
        |client, document| match client.get_custom_design_rules_in(document) {
            Ok(response) => Ok(LiveCustomRules::Response(response)),
            Err(error)
                if ApiStatusError::from_error(&error)
                    .is_some_and(ApiStatusError::is_unsupported) =>
            {
                Ok(LiveCustomRules::Unsupported {
                    kicad_version: client.get_kicad_version().ok().map(|v| v.full_version),
                })
            }
            Err(error) => Err(error),
        },
    )
    .await?;

    let evidence = match observation {
        BoardRead::Refused(refusal) => return Ok(refusal),
        BoardRead::Live(LiveCustomRules::Response(response)) => {
            let status = CustomRulesStatus::try_from(response.status).ok();
            let (exists, rules, faults) = match status {
                Some(CustomRulesStatus::CrsNone) => (false, Vec::new(), Vec::new()),
                Some(CustomRulesStatus::CrsInvalid) => {
                    let message = response.error_text.trim();
                    let fault = if message.is_empty() {
                        "KiCad reported the custom rules file as invalid"
                    } else {
                        message
                    };
                    (true, Vec::new(), vec![fault.to_string()])
                }
                Some(CustomRulesStatus::CrsValid) => (
                    true,
                    response.rules.iter().map(live_custom_rule_json).collect(),
                    Vec::new(),
                ),
                Some(CustomRulesStatus::CrsUnknown) | None => {
                    return Ok(crate::tools::malformed_reply_result(&format!(
                        "KiCad's GetCustomDesignRules reply reported unexpected status {}",
                        response.status
                    )));
                }
            };
            let mut body = json!({
                "rules_file": rules_path,
                "exists": exists,
                "count": rules.len(),
                "rules": rules,
                "faults": faults,
                "unchecked_properties": [],
            });
            board_source::provenance(
                &mut body,
                json!({ "rules": board_source::FROM_IPC }),
                board_source::live_evidence(),
            );
            return Ok(CallToolResult::json(&body));
        }
        BoardRead::Live(LiveCustomRules::Unsupported { kicad_version }) => {
            if source == BoardSource::Live {
                return Ok(CallToolResult::error_kind(
                    ToolErrorKind::UnsupportedCapability {
                        capability: "live_custom_rules".into(),
                        kicad_version,
                    },
                    "The running KiCad cannot read custom design rules over its API, which needs \
                     KiCad 11. Pass board_source='saved' to inspect the saved .kicad_dru file \
                     instead.",
                ));
            }
            board_source::unsupported_live_evidence(
                board_source::FROM_SAVED_BOARD,
                "The running KiCad does not support GetCustomDesignRules (requires KiCad 11), so \
                 the saved .kicad_dru file path was checked instead; unsaved editor changes are \
                 excluded.",
            )
        }
        BoardRead::Saved(why) => why.evidence(),
    };

    let BoardFacts { rules_board, .. } = read_board(&board)?;
    let text =
        match super::read_optional_file_or_refusal(&rules_path, "Cannot read custom rules file")? {
            Ok(Some(text)) => text,
            Ok(None) => {
                let mut body = json!({
                    "rules_file": rules_path,
                    "exists": false,
                    "count": 0,
                    "rules": [],
                    "faults": [],
                    "unchecked_properties": [],
                });
                board_source::provenance(
                    &mut body,
                    json!({
                        "rules": board_source::FROM_UNAVAILABLE,
                        "user_layers": board_source::FROM_SAVED_BOARD,
                    }),
                    evidence,
                );
                return Ok(CallToolResult::json(&body));
            }
            Err(refusal) => return Ok(refusal),
        };
    let checked = check_rules(&text, &rules_board);
    let rules: Vec<serde_json::Value> = checked
        .rules
        .iter()
        .map(|rule| {
            json!({
                "name": rule.name,
                "line": line_of(&text, rule.start),
                "text": &text[rule.start..rule.end],
            })
        })
        .collect();
    let mut body = json!({
        "rules_file": rules_path,
        "exists": true,
        "count": rules.len(),
        "rules": rules,
        "faults": checked.faults,
        "unchecked_properties": checked.properties,
    });
    board_source::provenance(
        &mut body,
        json!({
            "rules": board_source::FROM_CUSTOM_RULES_FILE,
            "user_layers": board_source::FROM_SAVED_BOARD,
        }),
        evidence,
    );
    Ok(CallToolResult::json(&body))
}

/// `text` as written into the rules file `rules`: in the file's line ending,
/// or as given when the file mixes CRLF and LF (#1513).
///
/// KiCad's rules editor writes LF (`common/scintilla_tricks.cpp`,
/// `SetEOLMode( wxSTC_EOL_LF )`); a CRLF rules file comes from a text editor
/// or git's `autocrlf`, and keeps its CRLF. Every `\n` of the file counts:
/// KiCad's lexer ends a string within its line and skips a `#` comment line
/// whole (`common/dsnlexer.cpp`, `DSNLEXER::NextTok`), so a `"` in a comment
/// opens no string, as `writer::line_ending` would take it to.
pub(crate) fn as_written_into_rules(text: &str, rules: &str) -> String {
    let breaks = rules.matches('\n').count();
    let crlf = rules.matches("\r\n").count();
    match (crlf, breaks - crlf) {
        (0, _) => with_line_ending(text, "\n"),
        (_, 0) => with_line_ending(text, "\r\n"),
        _ => text.to_owned(),
    }
}

/// `text` without the rule at `span`. A rule that ends its line goes with the
/// blank space before it, so a rule `set_custom_rule` added goes as it came;
/// one that shares its line with what follows goes with the spaces after it,
/// so that the rest of its line does not join a comment line above it.
fn without_rule(text: &str, span: &RuleSpan) -> String {
    let rest = text[span.end..].trim_start_matches([' ', '\t']);
    if rest.is_empty() || rest.starts_with(['\n', '\r']) {
        let before =
            text[..span.start].trim_end_matches(|c: char| c.is_ascii() && is_space(c as u8));
        format!("{before}{rest}")
    } else {
        format!("{}{rest}", &text[..span.start])
    }
}

/// Whether `next` reads as `text`'s tokens less those of the rule at `span`:
/// the cut moved nothing beside the rule into a comment line or another token.
fn only_the_rule_went(text: &str, next: &str, span: &RuleSpan) -> bool {
    let (Ok(before), Ok(after)) = (lex(text), lex(next)) else {
        return false;
    };
    before
        .iter()
        .filter(|token| token.end <= span.start || token.start >= span.end)
        .map(|token| &token.tok)
        .eq(after.iter().map(|token| &token.tok))
}

/// The refusal for a name two or more rules in `text` have: Copperpour cannot
/// tell which one the call means.
fn ambiguous_name(
    rules_path: &Path,
    text: &str,
    named: &[RuleSpan],
    name: &str,
    action: &str,
) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::AmbiguousTarget {
            target: name.to_string(),
            candidates: named
                .iter()
                .map(|rule| format!("line {}", line_of(text, rule.start)))
                .collect(),
        },
        format!(
            "'{}' has {} rules named '{}', so Copperpour cannot tell which one to {action}. \
             Rename all but one, then retry.",
            rules_path.display(),
            named.len(),
            name
        ),
    )
}

/// A new file, or one holding only whitespace, starts with KiCad's header,
/// in the line ending of what was read (#1513); a new file is LF.
pub(super) fn rules_base(read: Option<&str>) -> String {
    match read {
        Some(text) if !text.trim().is_empty() => text.to_owned(),
        _ => as_written_into_rules("(version 1)\n", read.unwrap_or("")),
    }
}

/// The `plan_blocked` refusal when `checked` reports any fault KiCad 10's rule
/// parser would reject.
pub(super) fn rules_fault_refusal(
    operation: &str,
    rules_path: &Path,
    checked: &Checked,
    change: &str,
) -> Option<CallToolResult> {
    if checked.faults.is_empty() {
        return None;
    }
    Some(CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons: checked.faults.clone(),
        },
        format!(
            "{operation} wrote nothing: {change}, KiCad would report errors in '{}': \
             {}. kicad-cli drops a rules file it cannot parse and checks against its \
             implicit rules alone.",
            rules_path.display(),
            checked.faults.join("; ")
        ),
    ))
}

/// The refusal when `next`, the file a call would write, is not one KiCad 10
/// loads: `checked`, its check, found a fault, or, on a board with an item,
/// kicad-cli does not load it. `change` says what the call does to the file.
async fn refusal_to_write(
    ctx: &ToolContext,
    operation: &str,
    board: &Path,
    next: &str,
    checked: &Checked,
    has_items: bool,
    change: &str,
) -> anyhow::Result<Option<CallToolResult>> {
    let rules_path = sibling_custom_rules_path(board);
    if let Some(refusal) = rules_fault_refusal(operation, &rules_path, checked, change) {
        return Ok(Some(refusal));
    }
    // With no item on the board the probe could not tell a loaded file from a
    // dropped one, and no rule acts on anything yet.
    if has_items {
        let verdict =
            kicad_verdict(&ctx.config.kicad_cli, board, next, &checked.properties).await?;
        if let Some(reason) = verdict {
            return Ok(Some(CallToolResult::error_kind(
                ToolErrorKind::PlanBlocked {
                    operation: operation.to_string(),
                    reasons: vec![reason.clone()],
                },
                format!(
                    "{operation} wrote nothing to '{}': {reason}",
                    rules_path.display()
                ),
            )));
        }
    }
    Ok(None)
}

/// Why a DRC of `board` cannot be read as checked by its custom rules, with
/// `rules` the read of its `.kicad_dru` made before the run. `None` when there
/// is no such file, when [`check_rules`] finds no fault in it, or when KiCad
/// loads it all the same: the check also faults text that KiCad accepts, such
/// as a text variable, so [`kicad_verdict`] has the last word. With
/// `skip_creepage`, the run left the creepage constraints out, and so does the
/// probe.
pub(super) async fn rules_not_loaded(
    cli: &str,
    board: &Path,
    rules: std::io::Result<Vec<u8>>,
    skip_creepage: bool,
) -> Option<String> {
    let path = sibling_custom_rules_path(board);
    let unknown = |reason: String| {
        Some(format!(
            "this result cannot be read as checked by the custom rules in '{}': {reason}",
            path.display()
        ))
    };
    let mut text = match rules {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => return unknown(format!("the file could not be read: {error}")),
    };
    let facts = match read_board(board) {
        Ok(facts) => facts,
        Err(error) => return unknown(format!("it could not be checked: {error:#}")),
    };
    let checked = check_rules(&text, &facts.rules_board);
    // With no item on the board no rule acts, and the probe could not tell.
    if checked.faults.is_empty() || !facts.has_items {
        return None;
    }
    if skip_creepage && let Some(stripped) = crate::tools::cli::strip_creepage_constraints(&text) {
        text = stripped;
    }
    let verdict = match kicad_verdict(cli, board, &text, &checked.properties).await {
        Ok(verdict) => verdict?,
        Err(error) => format!("KiCad could not be asked whether it loads the file: {error:#}"),
    };
    unknown(format!(
        "{verdict}. Copperpour's check of the file: {}",
        checked.faults.join("; ")
    ))
}

/// What the check and the probe need from the board.
struct BoardFacts {
    rules_board: RulesBoard,
    /// Whether the board holds an item KiCad's DRC tests rules against.
    has_items: bool,
}

fn read_board(board: &Path) -> anyhow::Result<BoardFacts> {
    let text = std::fs::read_to_string(board)
        .with_context(|| format!("reading the layers of '{}'", board.display()))?;
    let tree = copperpour_sexp::parse_sexp(&text)?;
    let has_items = tree
        .children()
        .unwrap_or(&[])
        .iter()
        .filter_map(|node| node.children().and(node.head()))
        .any(|head| DRC_ITEMS.contains(&head));
    Ok(BoardFacts {
        rules_board: RulesBoard::of(&tree),
        has_items,
    })
}

/// KiCad's own verdict on `rules`: `None` when kicad-cli loads them, else why
/// the write is refused. KiCad 10 drops a rules file it cannot parse without a
/// word, so the probe runs kicad-cli's DRC on a copy of the board with the
/// file and [`PROBE_RULE`] beside it, and looks for that rule in the report.
/// Of the `.kicad_pro` only the text variables go along, which the rules may
/// use: it also holds the DRC severities, and one that ignores assertion
/// failures would hide the probe.
async fn kicad_verdict(
    cli: &str,
    board: &Path,
    rules: &str,
    properties: &BTreeSet<String>,
) -> anyhow::Result<Option<String>> {
    let dir = tempfile::tempdir()?;
    let copy = dir
        .path()
        .join(board.file_name().context("the board path names no file")?);
    tokio::fs::copy(board, &copy).await?;
    if let Ok(project) = tokio::fs::read(board.with_extension("kicad_pro")).await
        && let Ok(project) = serde_json::from_slice::<serde_json::Value>(&project)
        && let Some(variables) = project.get("text_variables")
    {
        tokio::fs::write(
            copy.with_extension("kicad_pro"),
            json!({ "text_variables": variables }).to_string(),
        )
        .await?;
    }
    tokio::fs::write(
        copy.with_extension("kicad_dru"),
        format!(
            "{}\n\n(rule \"{PROBE_RULE}\"\n  (constraint assertion \"1mm < 0mm\"))\n",
            rules.trim_end()
        ),
    )
    .await?;
    let report = match crate::tools::cli::run_drc(cli, &copy, false).await {
        Ok(report) => report,
        Err(error) => {
            return Ok(Some(format!(
                "kicad-cli could not check the file: {error:#}"
            )));
        }
    };
    if report.violations.iter().any(|violation| {
        violation.rule == "assertion_failure" && violation.description.contains(PROBE_RULE)
    }) {
        return Ok(None);
    }
    let mut reason = "kicad-cli did not load the file: a probe rule that fails on every item \
                      reported nothing, which is how KiCad 10 drops a rules file it cannot parse"
        .to_string();
    if !properties.is_empty() {
        let names: Vec<String> = properties.iter().map(|name| format!("'{name}'")).collect();
        reason += &format!(
            ". Copperpour's own check does not know KiCad's property names, and the file \
             uses {}",
            names.join(", ")
        );
    }
    Ok(Some(reason))
}

pub(crate) use copperpour_tool_api::tools::dru_rules::router_invariant_rules;
use copperpour_tool_api::tools::dru_rules::{
    Checked, RuleSpan, RulesBoard, check_rules, is_space, lex, line_of,
};
#[cfg(test)]
use copperpour_tool_api::tools::dru_rules::{
    Quantity, Resolver, RuleDependency, check_expression, check_rule_independence,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_guard_reads_rule_conditions_not_comments_or_literals() {
        let check_net_name_independent_conditions =
            |text: &str| check_rule_independence(text, RuleDependency::NetNames);
        let assertion =
            |expr| format!("(version 1)\n(rule \"r\" (constraint assertion \"{expr}\"))");
        assert!(check_net_name_independent_conditions(&assertion("A.NetName == '/SIG'")).is_err());
        assert!(check_net_name_independent_conditions(&assertion("A.Type == 'Track'")).is_ok());
        assert!(check_net_name_independent_conditions("(version 1)\n# ${EXTRA_RULE}\n").is_err());
        let rule = |condition: &str| {
            format!(
                "(version 1)\n# (condition \"A.NetName\")\n(rule \"r\" (condition \"{condition}\"))"
            )
        };
        assert!(check_net_name_independent_conditions("(version 1)").is_ok());
        assert!(
            check_net_name_independent_conditions(&rule("A.Type == 'NetName inDiffPair'")).is_ok()
        );
        for condition in [
            "A.nEtNaMe == '/Source/SIG'",
            "A.(NetName) == '/Source/SIG'",
            "A.inDiffPair('Data')",
            "A.isCoupledDiffPair()",
            "A.futureNetFunction('Data')",
            "A.Type == '${TEXT}'",
        ] {
            let result = check_net_name_independent_conditions(&rule(condition));
            assert!(result.is_err(), "{condition}: {result:?}");
        }
        assert!(check_net_name_independent_conditions(&rule("A.fromTo('J1-1', 'J2-1')")).is_ok());
        assert!(
            check_net_name_independent_conditions(&rule("A.intersectsCourtyard('${Class:Power}')"))
                .is_ok()
        );
    }
    use crate::tools::{ServerConfig, write_hook};

    /// Rules of our own in the forms KiCad 10's parser reads: comment lines,
    /// unquoted and escaped names, a renamed constraint, the types that take
    /// other arguments, a time, a wildcard and a user layer name.
    const RULES: &str = r#"(version 1)

# Fan-out under the BGA.
(rule "fanout"
	(condition "A.hasNetclass('Fanout') && A.intersectsArea('bga')")
	(constraint track_width (min 0.1mm) (opt 0.15mm) (max 0.2mm))
	(constraint diff_pair_gap (min 0.1mm) (opt 0.15mm)))

(rule keepout
  (layer "*.Cu")
  (condition "A.Type == 'Via' && A.memberOfFootprint('J3')")
  (constraint disallow track via)
  (constraint hole (min 0.3mm)))

(rule "slot \"edge\""
  (layer "F.Silkscreen")
  (constraint edge_clearance (min 0.4mm))
  (constraint zone_connection solid)
  (constraint min_resolved_spokes 2)
  (constraint assertion "A.Width > 0.1mm")
  (constraint skew (max 5ps) (within_diff_pairs))
  (constraint track_angle (min 45))
  (severity exclusion))
"#;

    const KEEPOUT: &str = r#"(rule keepout
  (layer "*.Cu")
  (condition "A.Type == 'Via' && A.memberOfFootprint('J3')")
  (constraint disallow track via)
  (constraint hole (min 0.3mm)))"#;

    /// A real KiCad 10 board (`specctra_two_resistors.kicad_pcb`, see its
    /// README), whose layer table names F.SilkS "F.Silkscreen", with `rules`
    /// as its `.kicad_dru` when given.
    fn board_with(rules: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("board.kicad_pcb");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../copperpour-core/tests/fixtures/specctra_two_resistors.kicad_pcb"),
            &board,
        )
        .unwrap();
        if let Some(rules) = rules {
            std::fs::write(board.with_extension("kicad_dru"), rules).unwrap();
        }
        (dir, board)
    }

    fn rules_of(board: &Path) -> Option<String> {
        std::fs::read_to_string(board.with_extension("kicad_dru")).ok()
    }

    /// A DRC report in which the probe rule fails, as kicad-cli writes one
    /// when it loaded the rules, trimmed to the fields the parser reads. No
    /// character in it is special to `cmd.exe`'s `echo`.
    const PROBE_HIT: &str = r#"{"violations":[{"type":"assertion_failure","severity":"error","description":"Assertion failure rule copperpour_probe","items":[]}]}"#;

    /// What kicad-cli reports when it dropped the rules: no probe failure.
    const PROBE_MISS: &str = r#"{"violations":[]}"#;

    /// A kicad-cli that writes `report` to its `--output` path, `$4` in
    /// `drc_args`, and exits with `exit_code`.
    fn fake_kicad_cli(dir: &Path, report: Option<&str>, exit_code: i32) -> std::path::PathBuf {
        let unix_report = report
            .map(|contents| format!("printf '%s' '{contents}' > \"$4\"\n"))
            .unwrap_or_default();
        let windows_report = report
            .map(|contents| format!("> \"%~4\" echo {contents}\r\n"))
            .unwrap_or_default();
        crate::tools::cli::test_support::write_script(
            dir,
            "kicad-cli",
            &format!("#!/bin/sh\n{unix_report}exit {exit_code}\n"),
            &format!("@echo off\r\n{windows_report}exit /b {exit_code}\r\n"),
        )
    }

    /// The tool, called with a kicad-cli that loads the rules.
    async fn call(arguments: serde_json::Value) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(dir.path(), Some(PROBE_HIT), 0);
        call_with(&cli.display().to_string(), arguments).await
    }

    async fn call_with(kicad_cli: &str, arguments: serde_json::Value) -> serde_json::Value {
        call_tool("set_custom_rule", kicad_cli, arguments).await
    }

    /// `delete_custom_rule`, called with a kicad-cli that loads the rules.
    async fn delete(arguments: serde_json::Value) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(dir.path(), Some(PROBE_HIT), 0);
        call_tool("delete_custom_rule", &cli.display().to_string(), arguments).await
    }

    /// `list_custom_rules`, called with a kicad-cli that fails, which the
    /// list does not run.
    async fn list(board: &Path) -> serde_json::Value {
        let dir = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(dir.path(), None, 9);
        call_tool(
            "list_custom_rules",
            &cli.display().to_string(),
            json!({ "board": board }),
        )
        .await
    }

    fn names_and_lines(body: &serde_json::Value) -> Vec<(String, u64)> {
        body["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| {
                (
                    rule["name"].as_str().unwrap().to_string(),
                    rule["line"].as_u64().unwrap(),
                )
            })
            .collect()
    }

    async fn call_tool(
        tool: &str,
        kicad_cli: &str,
        arguments: serde_json::Value,
    ) -> serde_json::Value {
        let handler = crate::test_handler(ServerConfig {
            eager_toolsets: true,
            kicad_cli: kicad_cli.to_string(),
            ..Default::default()
        })
        .await
        .unwrap();
        let response = handler
            .handle_message(json!({
                "jsonrpc": "2.0", "id": 108, "method": "tools/call",
                "params": {"name": tool, "arguments": arguments}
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

    fn dp_pairs(board: &Path) -> serde_json::Value {
        json!({
            "board": board, "name": "dp",
            "condition": "A.hasNetclass('DP_Diff')",
            "constraints": [{"type": "track_width", "min": 0.254, "opt": 0.254, "max": 0.254}]
        })
    }

    const DP_PAIRS: &str = "(rule \"dp\"\n  (condition \"A.hasNetclass('DP_Diff')\")\n  \
                            (constraint track_width (min 0.254mm) (opt 0.254mm) (max 0.254mm)))";

    #[test]
    fn every_form_kicad_reads_here_passes() {
        let (_dir, board) = board_with(None);
        let checked = check_rules(RULES, &read_board(&board).unwrap().rules_board);
        assert_eq!(checked.faults, Vec::<String>::new());
        assert_eq!(
            checked
                .rules
                .iter()
                .map(|rule| rule.name.as_str())
                .collect::<Vec<_>>(),
            ["fanout", "keepout", "slot \"edge\""]
        );
        assert_eq!(
            &RULES[checked.rules[1].start..checked.rules[1].end],
            KEEPOUT
        );
        assert_eq!(checked.properties, BTreeSet::from(["Width".to_string()]));
    }

    #[tokio::test]
    async fn a_new_rule_goes_last_and_the_rest_stays_as_written() {
        let (_dir, board) = board_with(Some(RULES));
        let body = call(dp_pairs(&board)).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            rules_of(&board).unwrap(),
            format!("{}\n\n{DP_PAIRS}\n", RULES.trim_end())
        );
        assert_eq!(
            (
                &body["created"],
                &body["changed"],
                &body["previous"],
                &body["current"]
            ),
            (&json!(false), &json!(true), &json!(null), &json!(DP_PAIRS))
        );
        // kicad-cli loaded the file, `Width` in it included.
        assert_eq!(
            (&body["kicad_checked"], &body["unchecked_properties"]),
            (&json!(true), &json!([]))
        );
    }

    #[tokio::test]
    async fn a_rule_of_the_same_name_is_replaced_where_it_stands() {
        let (_dir, board) = board_with(Some(RULES));
        let body = call(json!({
            "board": board, "name": "keepout", "layer": "outer", "severity": "warning",
            "constraints": [{"type": "clearance", "min": 0.5}, {"type": "via_count", "max": 2}]
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        let replaced = "(rule \"keepout\"\n  (layer outer)\n  (constraint clearance (min 0.5mm))\n  \
                        (constraint via_count (max 2))\n  (severity warning))";
        assert_eq!(rules_of(&board).unwrap(), RULES.replace(KEEPOUT, replaced));
        assert_eq!(
            (&body["previous"], &body["current"]),
            (&json!(KEEPOUT), &json!(replaced))
        );
    }

    #[tokio::test]
    async fn a_missing_file_is_created_with_its_version() {
        let (_dir, board) = board_with(None);
        let body = call(dp_pairs(&board)).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            rules_of(&board).unwrap(),
            format!("(version 1)\n\n{DP_PAIRS}\n")
        );
        assert_eq!(
            (&body["created"], &body["changed"]),
            (&json!(true), &json!(true))
        );
    }

    /// `line_width` is KiCad 11's name for `text_thickness`. Only KiCad 11
    /// reads it, so a rule is written with the older one (#1553).
    #[tokio::test]
    async fn line_width_is_written_as_text_thickness_and_read_as_no_fault() {
        let (_dir, board) = board_with(None);
        let body = call(json!({
            "board": board, "name": "silk", "constraints": [{"type": "line_width", "min": 0.1}]
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            rules_of(&board).unwrap(),
            "(version 1)\n\n(rule \"silk\"\n  (constraint text_thickness (min 0.1mm)))\n"
        );

        let (_dir, board) = board_with(Some(
            "(version 1)\n(rule \"silk\" (constraint line_width (min 0.1mm)))\n",
        ));
        let body = list(&board).await;
        assert_eq!(
            (&body["count"], &body["faults"]),
            (&json!(1), &json!([])),
            "{body}"
        );
    }

    /// A board KiCad 11 saved, with two net chains and no rules file; see
    /// `net_chains_kicad11.README.md` for what KiCad reports on it.
    fn chain_board(rules: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, board) = board_with(rules);
        std::fs::write(&board, CHAIN_BOARD).unwrap();
        (dir, board)
    }

    const CHAIN_BOARD: &str =
        include_str!("../../../copperpour-core/tests/fixtures/net_chains_kicad11.kicad_pcb");

    /// The three net chain constraints, as a call names them.
    fn chain_constraints() -> serde_json::Value {
        json!([
            {"type": "net_chain_length", "min": 1, "max": 10},
            {"type": "stub_length", "max": 0.5},
            {"type": "return_path", "reference_layer": "B.Cu", "reference_net": "GND*"}
        ])
    }

    const CHAIN_RULE: &str = "(rule \"chain\"\n  \
                              (constraint net_chain_length (min 1mm) (max 10mm))\n  \
                              (constraint stub_length (max 0.5mm))\n  \
                              (constraint return_path (layer \"B.Cu\") (net \"GND*\")))";

    #[tokio::test]
    async fn net_chain_constraints_are_written_beside_a_kicad_11_board() {
        let (_dir, board) = chain_board(None);
        let body = call(json!({
            "board": board, "name": "chain", "constraints": chain_constraints()
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["current"], CHAIN_RULE);
        assert_eq!(
            rules_of(&board).unwrap(),
            format!("(version 1)\n\n{CHAIN_RULE}\n")
        );
        let body = list(&board).await;
        assert_eq!(
            (&body["count"], &body["faults"]),
            (&json!(1), &json!([])),
            "{body}"
        );
    }

    /// KiCad 10 drops a rules file with any of the three, so none is written
    /// beside a board it can open.
    #[tokio::test]
    async fn a_net_chain_constraint_is_refused_beside_a_kicad_10_board() {
        for constraint in chain_constraints().as_array().unwrap() {
            let kind = constraint["type"].as_str().unwrap();
            let (_dir, board) = board_with(Some(RULES));
            let body = call(json!({
                "board": board, "name": "chain", "constraints": [constraint]
            }))
            .await;
            assert_eq!(body["error"]["kind"], "plan_blocked", "{kind}: {body}");
            let reasons = body["error"]["reasons"].to_string();
            assert!(
                reasons.contains(&format!("'{kind}' is a KiCad 11 constraint"))
                    && reasons.contains("Save the board in KiCad 11 first"),
                "{body}"
            );
            assert_eq!(rules_of(&board).unwrap(), RULES, "{kind}");
        }
    }

    /// One already beside such a board is listed as a fault, holds up a write
    /// of another rule, and can be deleted.
    #[tokio::test]
    async fn a_net_chain_rule_beside_a_kicad_10_board_is_a_fault_until_deleted() {
        let before = format!("{RULES}\n{CHAIN_RULE}\n");
        let (_dir, board) = board_with(Some(&before));
        let faults = list(&board).await["faults"].clone();
        assert_eq!(faults.as_array().unwrap().len(), 1, "{faults}");
        assert!(
            faults[0]
                .as_str()
                .unwrap()
                .starts_with("rule 'chain', line 25: 'net_chain_length'"),
            "{faults}"
        );
        let body = call(dp_pairs(&board)).await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert_eq!(rules_of(&board).unwrap(), before);

        let body = delete(json!({ "board": board, "name": "chain" })).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    /// KiCad's DRC skips a return_path whose layer is missing or unknown
    /// without a word, so the call is refused instead.
    #[tokio::test]
    async fn a_return_path_needs_a_copper_layer_of_the_board() {
        for (constraint, field, says) in [
            (json!({"type": "return_path"}), "reference_layer", "needs"),
            (
                json!({"type": "return_path", "reference_net": "GND"}),
                "reference_layer",
                "needs",
            ),
            (
                json!({"type": "return_path", "reference_layer": "In1.Cu"}),
                "reference_layer",
                "whose copper layers are F.Cu, B.Cu",
            ),
            (
                json!({"type": "return_path", "reference_layer": "F.SilkS"}),
                "reference_layer",
                "not a copper layer",
            ),
            (
                json!({"type": "return_path", "reference_layer": "B.Cu", "max": 1}),
                "max",
                "takes no min, opt or max",
            ),
            (
                json!({"type": "return_path", "reference_layer": "B.Cu", "items": ["via"]}),
                "items",
                "takes no items",
            ),
            (
                json!({"type": "clearance", "min": 1, "reference_layer": "B.Cu"}),
                "reference_layer",
                "only return_path does",
            ),
            (
                json!({"type": "stub_length", "max": 1, "reference_net": "GND"}),
                "reference_net",
                "only return_path does",
            ),
        ] {
            let (_dir, board) = chain_board(None);
            let body = call(json!({
                "board": board, "name": "chain",
                "constraints": [{"type": "track_width", "min": 0.1}, constraint]
            }))
            .await;
            assert_eq!(
                (&body["error"]["kind"], &body["error"]["field"]),
                (
                    &json!("invalid_argument"),
                    &json!(format!("constraints[1].{field}"))
                ),
                "{constraint}: {body}"
            );
            assert!(body.to_string().contains(says), "{constraint}: {body}");
            assert_eq!(rules_of(&board), None);
        }
    }

    /// KiCad's DRC checks nothing against an opt, or no value at all.
    #[tokio::test]
    async fn a_net_chain_length_needs_min_or_max() {
        for kind in ["net_chain_length", "stub_length"] {
            for constraint in [json!({"type": kind}), json!({"type": kind, "opt": 1})] {
                let (_dir, board) = chain_board(None);
                let body = call(json!({
                    "board": board, "name": "chain", "constraints": [constraint]
                }))
                .await;
                assert_eq!(
                    (&body["error"]["kind"], &body["error"]["field"]),
                    (&json!("invalid_argument"), &json!("constraints[0]")),
                    "{body}"
                );
                assert_eq!(rules_of(&board), None);
            }
        }
    }

    /// Net chains came with board format 20260512; a board that states no
    /// format is older than any of KiCad 11's.
    #[tokio::test]
    async fn the_board_format_decides_whether_a_net_chain_rule_is_a_fault() {
        let rules = format!("(version 1)\n{CHAIN_RULE}\n");
        for (version, faults) in [
            ("(version 20260511)", 1),
            ("(version 20260512)", 0),
            ("", 1),
        ] {
            let (_dir, board) = chain_board(Some(&rules));
            let text = CHAIN_BOARD.replacen("(version 20261031)", version, 1);
            assert_ne!(text, CHAIN_BOARD);
            std::fs::write(&board, text).unwrap();
            let body = list(&board).await;
            assert_eq!(
                body["faults"].as_array().unwrap().len(),
                faults,
                "{version}: {body}"
            );
        }
    }

    /// KiCad looks a reference layer up by either name.
    #[tokio::test]
    async fn a_reference_layer_may_be_the_boards_own_name_for_it() {
        let (_dir, board) = chain_board(None);
        let renamed = CHAIN_BOARD.replace(
            "(2 \"B.Cu\" signal)",
            "(2 \"B.Cu\" signal \"Ground plane\")",
        );
        assert_ne!(renamed, CHAIN_BOARD);
        std::fs::write(&board, renamed).unwrap();
        for layer in ["Ground plane", "B.Cu"] {
            let body = call(json!({
                "board": board, "name": "chain",
                "constraints": [{"type": "return_path", "reference_layer": layer}]
            }))
            .await;
            assert_ne!(body["is_error"], true, "{body}");
            assert_eq!(
                body["current"],
                format!("(rule \"chain\"\n  (constraint return_path (layer \"{layer}\")))")
            );
        }
    }

    /// What KiCad 11.0.0-rc1 loaded, by its probe rule, and what its parser
    /// (`pcbnew/drc/drc_rule_parser.cpp`) faults.
    #[test]
    fn net_chain_constraints_are_checked_as_kicad_11_reads_them() {
        let fault = |constraint: &str| {
            check_rules(
                &format!("(version 1)\n(rule \"r\" (constraint {constraint}))\n"),
                &RulesBoard::default(),
            )
            .faults
            .first()
            .cloned()
        };
        for loaded in [
            "return_path",
            "return_path (layer \"B.Cu\")",
            "return_path (layer \"B.Cu\") (net \"GND\")",
            "return_path (layer \"F.Cu\") (layer \"B.Cu\")",
            "return_path (foo \"No.Cu\")",
            "return_path (layer \"B.Cu\") (foo (bar) baz)",
            "net_chain_length (max 1ps)",
            "stub_length (max 1ps)",
        ] {
            assert_eq!(fault(loaded), None, "{loaded}");
        }
        for (faulty, says) in [
            ("return_path (layer)", "return_path's layer has no name"),
            ("return_path (net \"A\" \"B\")", "missing its ')'"),
            ("return_path \"B.Cu\"", "the file ends inside the rule"),
            ("return_path (foo (bar))", "its last ')'"),
            ("net_chain_length (max 1)", "needs units"),
            ("clearance (min 1ps)", "is a time"),
        ] {
            let fault = fault(faulty).unwrap_or_default();
            assert!(fault.contains(says), "{faulty}: {fault}");
        }
    }

    /// Renaming a net would leave a return_path naming the old one.
    #[test]
    fn a_return_path_net_ties_the_rules_to_net_names() {
        let check = |constraint: &str, dependency| {
            check_rule_independence(
                &format!("(version 1)\n(rule \"r\" (constraint {constraint}))\n"),
                dependency,
            )
        };
        let sheets = RuleDependency::FootprintSheets {
            dynamic_component_classes: false,
        };
        let named = "return_path (layer \"B.Cu\") (net \"GND\")";
        assert_eq!(
            check(named, RuleDependency::NetNames),
            Err("a return_path constraint names its reference net".to_string())
        );
        assert_eq!(check(named, sheets), Ok(()));
        assert_eq!(
            check("return_path (layer \"net\")", RuleDependency::NetNames),
            Ok(())
        );
    }

    /// Live, against KiCad 11's kicad-cli: it loads the three constraints as
    /// written, and its DRC reports what the fixture's README records.
    ///
    ///     KICAD_CLI=<KiCad 11 kicad-cli> \
    ///     cargo test -p copperpour-tools-pcb --lib custom_rules::tests::kicad_11 -- --ignored
    #[tokio::test]
    #[ignore = "needs a real KiCad 11 kicad-cli"]
    async fn kicad_11_checks_the_net_chain_constraints() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let (dir, board) = chain_board(None);
        // With empty settings of its own, never the account's.
        let settings = dir.path().join("settings").display().to_string();
        let cli = crate::tools::cli::test_support::write_script(
            dir.path(),
            "isolated-kicad-cli",
            &format!("#!/bin/sh\nexport KICAD_CONFIG_HOME='{settings}'\nexec '{cli}' \"$@\"\n"),
            &format!("@set \"KICAD_CONFIG_HOME={settings}\"\r\n@\"{cli}\" %*\r\n"),
        );
        let cli = cli.to_str().unwrap();
        let body = call_with(
            cli,
            json!({
                "board": board, "name": "chain", "constraints": [
                    {"type": "net_chain_length", "max": 1},
                    {"type": "stub_length", "max": 0.1},
                    {"type": "return_path", "reference_layer": "B.Cu", "reference_net": "GND"}
                ]
            }),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["kicad_checked"], true, "{body}");
        let report = crate::tools::cli::run_drc(cli, &board, false)
            .await
            .unwrap();
        let count = |rule: &str| {
            report
                .violations
                .iter()
                .filter(|violation| violation.rule == rule)
                .count()
        };
        assert_eq!(
            [
                count("length_out_of_range"),
                count("net_chain_stub_length"),
                count("net_chain_return_path")
            ],
            [2, 6, 6]
        );
    }

    /// A board KiCad 11 saved, with microvia stacks and plated holes; see
    /// `via_stacks_kicad11.README.md` for what KiCad reports on it.
    fn via_stack_board(rules: Option<&str>) -> (tempfile::TempDir, std::path::PathBuf) {
        let (dir, board) = board_with(rules);
        std::fs::write(&board, VIA_STACK_BOARD).unwrap();
        (dir, board)
    }

    const VIA_STACK_BOARD: &str =
        include_str!("../../../copperpour-core/tests/fixtures/via_stacks_kicad11.kicad_pcb");

    fn hole_stack_constraints() -> serde_json::Value {
        json!([
            {"type": "hole_aspect_ratio", "max": 8},
            {"type": "microvia_stack_depth", "max": 2}
        ])
    }

    const HOLE_STACK_RULE: &str = "(rule \"vias\"\n  \
                                   (constraint hole_aspect_ratio (max 8))\n  \
                                   (constraint microvia_stack_depth (max 2)))";

    #[tokio::test]
    async fn hole_and_stack_constraints_are_written_beside_a_kicad_11_board() {
        let (_dir, board) = via_stack_board(None);
        let body = call(json!({
            "board": board, "name": "vias", "constraints": hole_stack_constraints()
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["current"], HOLE_STACK_RULE);
        assert_eq!(
            rules_of(&board).unwrap(),
            format!("(version 1)\n\n{HOLE_STACK_RULE}\n")
        );
        let body = list(&board).await;
        assert_eq!(
            (&body["count"], &body["faults"]),
            (&json!(1), &json!([])),
            "{body}"
        );
        // Fractional hole_aspect_ratio and zero microvia_stack_depth are unitless.
        let body = call(json!({
            "board": board, "name": "vias",
            "constraints": [
                {"type": "hole_aspect_ratio", "max": 0.75},
                {"type": "microvia_stack_depth", "max": 0}
            ]
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["current"],
            "(rule \"vias\"\n  (constraint hole_aspect_ratio (max 0.75))\n  (constraint microvia_stack_depth (max 0)))"
        );
    }

    #[tokio::test]
    async fn hole_and_stack_rules_beside_a_kicad_11_board_list_with_no_fault() {
        let rules = format!("(version 1)\n{HOLE_STACK_RULE}\n");
        let (_dir, board) = via_stack_board(Some(&rules));
        let body = list(&board).await;
        assert_eq!(
            (&body["count"], &body["faults"]),
            (&json!(1), &json!([])),
            "{body}"
        );
    }

    /// KiCad 10 drops a rules file with either constraint, so neither is
    /// written beside a board it can open.
    #[tokio::test]
    async fn hole_and_stack_constraints_are_refused_beside_a_kicad_10_board() {
        for constraint in hole_stack_constraints().as_array().unwrap() {
            let kind = constraint["type"].as_str().unwrap();
            let (_dir, board) = board_with(Some(RULES));
            let body = call(json!({
                "board": board, "name": "vias", "constraints": [constraint]
            }))
            .await;
            assert_eq!(body["error"]["kind"], "plan_blocked", "{kind}: {body}");
            let reasons = body["error"]["reasons"].to_string();
            assert!(
                reasons.contains(&format!("'{kind}' is a KiCad 11 constraint"))
                    && reasons.contains("Save the board in KiCad 11 first"),
                "{body}"
            );
            assert_eq!(rules_of(&board).unwrap(), RULES, "{kind}");
        }
    }

    /// Either rule already beside a KiCad 10 board is listed as a fault, holds
    /// up a write of another rule, and can be deleted.
    #[tokio::test]
    async fn hole_and_stack_rules_beside_a_kicad_10_board_are_faults_until_deleted() {
        for (kind, constraint) in [
            (
                "hole_aspect_ratio",
                "(constraint hole_aspect_ratio (max 8))",
            ),
            (
                "microvia_stack_depth",
                "(constraint microvia_stack_depth (max 2))",
            ),
        ] {
            let rule = format!("(rule \"vias\" {constraint})");
            let before = format!("{RULES}\n{rule}\n");
            let (_dir, board) = board_with(Some(&before));
            let faults = list(&board).await["faults"].clone();
            assert_eq!(faults.as_array().unwrap().len(), 1, "{kind}: {faults}");
            assert!(
                faults[0]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("rule 'vias', line 25: '{kind}'")),
                "{kind}: {faults}"
            );
            let body = call(dp_pairs(&board)).await;
            assert_eq!(body["error"]["kind"], "plan_blocked", "{kind}: {body}");
            assert_eq!(rules_of(&board).unwrap(), before, "{kind}");

            let body = delete(json!({ "board": board, "name": "vias" })).await;
            assert_ne!(body["is_error"], true, "{kind}: {body}");
            assert_eq!(rules_of(&board).unwrap(), RULES, "{kind}");
        }
    }

    /// KiCad 10's last board format is 20260206; a board that states no format
    /// is older than any of KiCad 11's.
    #[tokio::test]
    async fn the_board_format_decides_whether_hole_and_stack_rules_are_faults() {
        for constraint in [
            "(constraint hole_aspect_ratio (max 8))",
            "(constraint clearance (min 0.2mm)) (constraint microvia_stack_depth (max 2))",
        ] {
            let rules = format!("(version 1)\n(rule \"vias\" {constraint})\n");
            for (version, faults) in [
                ("(version 20260206)", 1),
                ("(version 20260207)", 0),
                ("(version 20260511)", 0),
                ("", 1),
            ] {
                let (_dir, board) = via_stack_board(Some(&rules));
                let text = VIA_STACK_BOARD.replacen("(version 20261031)", version, 1);
                assert_ne!(text, VIA_STACK_BOARD);
                std::fs::write(&board, text).unwrap();
                let body = list(&board).await;
                assert_eq!(
                    body["faults"].as_array().unwrap().len(),
                    faults,
                    "{constraint} @ {version}: {body}"
                );
            }
        }
        // A permitted hole/stack constraint on 20260207..=20260511 must not
        // mask a net chain constraint in the same rule.
        let mixed = "(version 1)\n(rule \"mixed\" \
                     (constraint hole_aspect_ratio (max 8)) \
                     (constraint net_chain_length (max 10mm)))\n";
        let (_dir, board) = via_stack_board(Some(mixed));
        let text = VIA_STACK_BOARD.replacen("(version 20261031)", "(version 20260511)", 1);
        std::fs::write(&board, text).unwrap();
        let faults = list(&board).await["faults"].clone();
        assert_eq!(faults.as_array().unwrap().len(), 1, "{faults}");
        assert!(
            faults[0]
                .as_str()
                .unwrap()
                .contains("'net_chain_length' is a KiCad 11 constraint"),
            "{faults}"
        );
    }

    /// Both DRC checks inspect only `max`; `hole_aspect_ratio` skips zero or
    /// negative limits after three-decimal rounding, and `microvia_stack_depth`
    /// is a non-negative whole number.
    #[tokio::test]
    async fn hole_and_stack_constraints_take_only_valid_max() {
        for (constraint, field, says) in [
            (
                json!({"type": "hole_aspect_ratio"}),
                "constraints[1].max",
                "needs max",
            ),
            (
                json!({"type": "microvia_stack_depth"}),
                "constraints[1].max",
                "needs max",
            ),
            (
                json!({"type": "hole_aspect_ratio", "min": 1}),
                "constraints[1].min",
                "takes only max",
            ),
            (
                json!({"type": "hole_aspect_ratio", "opt": 1}),
                "constraints[1].opt",
                "takes only max",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": 8, "min": 1}),
                "constraints[1].min",
                "takes only max",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": 8, "opt": 2}),
                "constraints[1].opt",
                "takes only max",
            ),
            (
                json!({"type": "microvia_stack_depth", "min": 1}),
                "constraints[1].min",
                "takes only max",
            ),
            (
                json!({"type": "microvia_stack_depth", "opt": 1}),
                "constraints[1].opt",
                "takes only max",
            ),
            (
                json!({"type": "microvia_stack_depth", "max": 2, "min": 1}),
                "constraints[1].min",
                "takes only max",
            ),
            (
                json!({"type": "microvia_stack_depth", "max": 2, "opt": 1}),
                "constraints[1].opt",
                "takes only max",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": 0}),
                "constraints[1].max",
                "at least 0.001",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": -0.0}),
                "constraints[1].max",
                "at least 0.001",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": -1}),
                "constraints[1].max",
                "at least 0.001",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": 0.0004}),
                "constraints[1].max",
                "at least 0.001",
            ),
            (
                json!({"type": "microvia_stack_depth", "max": -1}),
                "constraints[1].max",
                "whole number of 0 or more",
            ),
            (
                json!({"type": "microvia_stack_depth", "max": 1.5}),
                "constraints[1].max",
                "whole number of 0 or more",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": 8, "items": ["via"]}),
                "constraints[1].items",
                "takes no items",
            ),
            (
                json!({"type": "microvia_stack_depth", "max": 2, "items": ["via"]}),
                "constraints[1].items",
                "takes no items",
            ),
            (
                json!({"type": "hole_aspect_ratio", "max": 8, "reference_layer": "B.Cu"}),
                "constraints[1].reference_layer",
                "only return_path does",
            ),
            (
                json!({"type": "microvia_stack_depth", "max": 2, "reference_net": "GND"}),
                "constraints[1].reference_net",
                "only return_path does",
            ),
        ] {
            let (_dir, board) = via_stack_board(None);
            let body = call(json!({
                "board": board, "name": "vias",
                "constraints": [{"type": "track_width", "min": 0.1}, constraint]
            }))
            .await;
            assert_eq!(
                (&body["error"]["kind"], &body["error"]["field"]),
                (&json!("invalid_argument"), &json!(field)),
                "{constraint}: {body}"
            );
            assert!(body.to_string().contains(says), "{constraint}: {body}");
            assert_eq!(rules_of(&board), None, "{constraint}");
        }
        // Boundary valid values: 0.0005 rounds to 0.001 at three decimals,
        // and -0.0 stack depth is normalized to 0.
        let (_dir, board) = via_stack_board(None);
        let body = call(json!({
            "board": board, "name": "vias",
            "constraints": [
                {"type": "hole_aspect_ratio", "max": 0.0005},
                {"type": "microvia_stack_depth", "max": -0.0}
            ]
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            body["current"],
            "(rule \"vias\"\n  (constraint hole_aspect_ratio (max 0.0005))\n  (constraint microvia_stack_depth (max 0)))"
        );
    }

    /// What KiCad 11.0.0-rc1 loaded, by its probe rule, and what its parser
    /// (`pcbnew/drc/drc_rule_parser.cpp`) faults.
    #[test]
    fn hole_and_stack_constraints_are_checked_as_kicad_11_reads_them() {
        let fault = |constraint: &str| {
            check_rules(
                &format!("(version 1)\n(rule \"r\" (constraint {constraint}))\n"),
                &RulesBoard::default(),
            )
            .faults
            .first()
            .cloned()
        };
        for loaded in [
            "microvia_stack_depth (max 2)",
            "microvia_stack_depth (min 1)",
            "microvia_stack_depth (opt 1)",
            "microvia_stack_depth",
            "hole_aspect_ratio (max 8)",
            "hole_aspect_ratio (max 1.35)",
            "hole_aspect_ratio (min 0.5)",
            "hole_aspect_ratio (opt 0.5)",
            "hole_aspect_ratio",
        ] {
            assert_eq!(fault(loaded), None, "{loaded}");
        }
        for (faulty, says) in [
            ("hole_aspect_ratio (max 8mm)", "syntax error"),
            ("microvia_stack_depth (max 2mm)", "syntax error"),
            ("hole_aspect_ratio (max 8ps)", "syntax error"),
        ] {
            let fault = fault(faulty).unwrap_or_default();
            assert!(fault.contains(says), "{faulty}: {fault}");
        }
        for kind in ["hole_aspect_ratio", "microvia_stack_depth"] {
            let dup = format!(
                "(version 1)\n(rule \"r\" (constraint {kind} (max 2)) (constraint {kind} (max 3)))\n"
            );
            let faults = check_rules(&dup, &RulesBoard::default()).faults;
            assert!(
                faults
                    .iter()
                    .any(|f| f.contains(&format!("second '{kind}' constraint"))),
                "{kind}: {faults:?}"
            );
            // A route adds vias and microvias, so neither is router-invariant.
            let pad_only = format!(
                "(version 1)\n(rule \"r\" (condition \"A.Type == 'Pad'\") (constraint {kind} (max 2)))\n"
            );
            assert!(
                router_invariant_rules(&pad_only)
                    .unwrap_err()
                    .contains(&format!("rule 'r' has a '{kind}' constraint"))
            );
            // Neither depends on net names or footprint sheets.
            for dependency in [
                RuleDependency::NetNames,
                RuleDependency::FootprintSheets {
                    dynamic_component_classes: false,
                },
            ] {
                assert_eq!(
                    check_rule_independence(
                        &format!("(version 1)\n(rule \"r\" (constraint {kind} (max 2)))\n"),
                        dependency,
                    ),
                    Ok(())
                );
            }
        }
    }

    /// Live, against KiCad 11's kicad-cli: it loads both constraints as
    /// written, and its DRC reports what `via_stacks_kicad11.README.md` records.
    ///
    ///     KICAD_CLI=<KiCad 11 kicad-cli> \
    ///     cargo test -p copperpour-tools-pcb --lib custom_rules::tests::kicad_11_checks_hole_and_stack_constraints -- --ignored
    #[tokio::test]
    #[ignore = "needs a real KiCad 11 kicad-cli"]
    async fn kicad_11_checks_hole_and_stack_constraints() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let (dir, board) = via_stack_board(None);
        // With empty settings of its own, never the account's.
        let settings = dir.path().join("settings").display().to_string();
        let cli = crate::tools::cli::test_support::write_script(
            dir.path(),
            "isolated-kicad-cli",
            &format!("#!/bin/sh\nexport KICAD_CONFIG_HOME='{settings}'\nexec '{cli}' \"$@\"\n"),
            &format!("@set \"KICAD_CONFIG_HOME={settings}\"\r\n@\"{cli}\" %*\r\n"),
        );
        let cli = cli.to_str().unwrap();
        let run = |stack_max: u64, ratio_max: f64| {
            let board = board.clone();
            async move {
                let body = call_with(
                    cli,
                    json!({
                        "board": board, "name": "vias", "constraints": [
                            {"type": "microvia_stack_depth", "max": stack_max},
                            {"type": "hole_aspect_ratio", "max": ratio_max}
                        ]
                    }),
                )
                .await;
                assert_ne!(body["is_error"], true, "{body}");
                assert_eq!(body["kicad_checked"], true, "{body}");
                let report = crate::tools::cli::run_drc(cli, &board, false)
                    .await
                    .unwrap();
                let count = |rule: &str| {
                    report
                        .violations
                        .iter()
                        .filter(|violation| violation.rule == rule)
                        .count()
                };
                [count("microvia_stack_depth"), count("hole_aspect_ratio")]
            }
        };
        assert_eq!(run(1, 1.349).await, [1, 4]);
        assert_eq!(run(2, 1.35).await, [0, 2]);
    }

    #[tokio::test]
    async fn the_same_rule_again_writes_nothing() {
        let (_dir, board) = board_with(Some(RULES));
        call(dp_pairs(&board)).await;
        let written = rules_of(&board).unwrap();
        let body = call(dp_pairs(&board)).await;
        assert_eq!(
            (&body["changed"], &body["previous"]),
            (&json!(false), &json!(DP_PAIRS))
        );
        assert_eq!(rules_of(&board).unwrap(), written);
    }

    /// Each fault refuses the call and leaves the file as it was, whether it
    /// is in the rule asked for or in one already there. The first two are
    /// the rules #108 measured disabling every custom rule in `kicad-cli`.
    #[tokio::test]
    async fn a_fault_in_any_rule_refuses_and_writes_nothing() {
        let unclosed = "\n(rule \"unclosed\"\n  (constraint clearance (min 20mm))\n";
        for (added, arguments, says) in [
            (unclosed, json!({}), "never closed"),
            (
                "\n(rule \"odd\" (constraint no_such_thing (min 1mm)))\n",
                json!({}),
                "'no_such_thing' is not a constraint type",
            ),
            (
                "\n(rule \"s\" (constraint clearance (min 1mm)) (severity fatal))\n",
                json!({}),
                "'fatal' is not a severity",
            ),
            (
                "\n(rule \"u\" (constraint clearance (min 0.2)))\n",
                json!({}),
                "needs units",
            ),
            (
                "\n(rule \"t\" (constraint clearance (min 10ps)))\n",
                json!({}),
                "is a time",
            ),
            (
                "\n(rule \"v\" (constraint via_count (max 2mm)))\n",
                json!({}),
                "syntax error",
            ),
            (
                "\n(rule \"c\" # a note\n  (constraint clearance (min 1mm)))\n",
                json!({}),
                "expected '(' before '#'",
            ),
            (
                "",
                json!({"condition": "A.hasNetclass('DP'"}),
                "syntax error",
            ),
            (
                "",
                json!({"condition": "A.hasNetClas('DP')"}),
                "'hasNetClas' is not a function",
            ),
            ("", json!({"layer": "Top"}), "'Top' is not a layer name"),
            ("", json!({"layer": "F.Cuu"}), "'F.Cuu' is not a layer name"),
            (
                "",
                json!({"condition": "A.NetName == '${NET}'"}),
                "holds a text variable",
            ),
            (
                "\n(rule \"twice\" (constraint clearance (min 1mm)) \
                 (constraint clearance (min 2mm)))\n",
                json!({}),
                "second 'clearance' constraint",
            ),
            (
                "\n(rule \"layers\" (layer outer) (layer inner) \
                 (constraint clearance (min 1mm)))\n",
                json!({}),
                "second layer clause",
            ),
        ] {
            let before = format!("{RULES}{added}");
            let (_dir, board) = board_with(Some(&before));
            let mut request = dp_pairs(&board);
            for (key, value) in arguments.as_object().unwrap() {
                request[key] = value.clone();
            }
            let body = call(request).await;
            assert_eq!(body["error"]["kind"], "plan_blocked", "{says}: {body}");
            assert!(
                body["error"]["reasons"].to_string().contains(says),
                "{says}: {body}"
            );
            assert_eq!(rules_of(&board).unwrap(), before, "{says}");
        }
    }

    /// `depth` copies of `open` before `inner` and of `close` after it.
    fn nested_in(open: &str, close: &str, depth: usize, inner: &str) -> String {
        format!("{}{inner}{}", open.repeat(depth), close.repeat(depth))
    }

    fn too_deep() -> Result<(), String> {
        Err(format!(
            "the expression is nested deeper than {MAX_NESTING_DEPTH} levels"
        ))
    }

    fn checked(text: &str) -> Result<(), String> {
        check_expression(text, Resolver::Pcb, &mut BTreeSet::new()).map(|_| ())
    }

    /// #1399: each recursive form KiCad's grammar has, at the limit and one
    /// level past it.
    #[test]
    fn an_expression_nested_to_the_limit_is_read_and_one_level_more_is_refused() {
        for (open, close) in [("(", ")"), ("!", ""), ("-", ""), ("+", "")] {
            let at = nested_in(open, close, MAX_NESTING_DEPTH, "1mm");
            assert_eq!(checked(&at), Ok(()), "{open}");
            let past = nested_in(open, close, MAX_NESTING_DEPTH + 1, "1mm");
            assert_eq!(checked(&past), too_deep(), "{open}");
        }
    }

    /// #1399: on a 1 MiB stack, so without the limit, or with the tree walked
    /// or dropped recursively, the test process aborts instead of passing. A
    /// chain of `&&` is read in a loop and is not limited, as in KiCad.
    #[test]
    fn deep_and_long_expressions_are_checked_on_a_small_stack() {
        let chain = vec!["A.Type == 'Via'"; 100_000].join(" && ");
        let cases = [
            nested_in("(", ")", 100_000, "A.Type == 'Via'"),
            nested_in("!", "", 100_000, "A.Type == 'Via'"),
            chain.clone(),
            format!("{chain} && )"),
        ];
        let results = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || cases.map(|text| checked(&text)))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(
            results,
            [
                too_deep(),
                too_deep(),
                Ok(()),
                Err("syntax error".to_string())
            ]
        );
    }

    /// The walk visits left before right, so the first fault reported is the
    /// leftmost, as before the walk kept its own stack.
    #[test]
    fn the_leftmost_fault_is_the_one_reported() {
        assert_eq!(
            checked("X.Type == 'a' && Y.Type == 'b'"),
            Err("'X' is not an item; KiCad's are A, B, AB, L and null".to_string())
        );
        assert_eq!(
            checked("A.memberOfSheet(X.Type, Y.Type)"),
            Err("'X' is not an item; KiCad's are A, B, AB, L and null".to_string())
        );
    }

    /// #1399, served: a condition nested too deep is a fault like any other,
    /// so `set_custom_rule` refuses it and writes nothing.
    #[tokio::test]
    async fn a_condition_nested_too_deep_is_refused_and_writes_nothing() {
        let (_dir, board) = board_with(Some(RULES));
        let mut request = dp_pairs(&board);
        request["condition"] = json!(nested_in("(", ")", 100_000, "A.Type == 'Via'"));
        let body = call(request).await;
        assert_eq!(body["error"]["kind"], "plan_blocked");
        assert!(
            body["error"]["reasons"]
                .to_string()
                .contains("nested deeper than 256 levels"),
            "{}",
            body["error"]["reasons"]
        );
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    /// #1399, served: a rule file holding such a condition is listed, with the
    /// rule's fault, instead of ending the server.
    #[tokio::test]
    async fn a_listed_rule_nested_too_deep_reports_its_fault() {
        let deep = format!(
            "(version 1)\n(rule \"deep\"\n  (condition \"{}\")\n  (constraint clearance (min 1mm)))\n",
            nested_in("(", ")", 100_000, "A.Type == 'Via'")
        );
        let (_dir, board) = board_with(Some(&deep));
        let body = list(&board).await;
        assert_ne!(body["is_error"], true);
        assert!(
            body["faults"]
                .to_string()
                .contains("nested deeper than 256 levels"),
            "{}",
            body["faults"]
        );
    }

    #[tokio::test]
    async fn replacing_a_faulty_rule_mends_the_file() {
        let faulty = "(rule \"dp\" (constraint track_width (min 0.254)))";
        let (_dir, board) = board_with(Some(&format!("{RULES}\n{faulty}\n")));
        let body = call(dp_pairs(&board)).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["previous"], json!(faulty));
        assert_eq!(rules_of(&board).unwrap(), format!("{RULES}\n{DP_PAIRS}\n"));
    }

    #[tokio::test]
    async fn two_rules_of_the_name_are_not_guessed_between() {
        let twice = format!("{RULES}\n{DP_PAIRS}\n\n{DP_PAIRS}\n");
        let (_dir, board) = board_with(Some(&twice));
        let body = call(dp_pairs(&board)).await;
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(body["error"]["candidates"], json!(["line 25", "line 29"]));
        assert_eq!(rules_of(&board).unwrap(), twice);
    }

    #[tokio::test]
    async fn a_file_saved_after_the_read_is_left_as_saved() {
        let (_dir, board) = board_with(Some(RULES));
        let saved = format!("{RULES}\n(rule \"theirs\" (constraint clearance (min 1mm)))\n");
        write_hook::set(saved.clone());
        let body = call(dp_pairs(&board)).await;
        assert!(!write_hook::armed());
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(rules_of(&board).unwrap(), saved);
    }

    /// No file at the read, one there at the write: the create leaves it.
    #[tokio::test]
    async fn a_file_created_after_the_read_is_left_as_created() {
        let (_dir, board) = board_with(None);
        let saved = "(version 1)\n(rule \"theirs\" (constraint clearance (min 1mm)))\n";
        write_hook::set(saved.to_string());
        let body = call(dp_pairs(&board)).await;
        assert!(!write_hook::armed());
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(rules_of(&board).unwrap(), saved);
    }

    #[tokio::test]
    async fn a_constraint_type_with_other_arguments_is_refused_by_the_schema() {
        let (_dir, board) = board_with(Some(RULES));
        let mut request = dp_pairs(&board);
        request["constraints"] = json!([{"type": "zone_connection"}]);
        let body = call(request).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    /// The form of KiCad's own example, a rule that lets solder mask bridge
    /// (`pcbnew/dialogs/panel_setup_rules_help_9more_examples.md`).
    #[tokio::test]
    async fn a_constraint_that_takes_no_value_is_written_bare() {
        let (_dir, board) = board_with(Some(RULES));
        let body = call(json!({
            "board": board, "name": "bridging", "severity": "ignore",
            "condition": "A.memberOfFootprint('R1')",
            "constraints": [{"type": "bridged_mask"}, {"type": "via_dangling"}]
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        let written = "(rule \"bridging\"\n  (condition \"A.memberOfFootprint('R1')\")\n  \
                       (constraint bridged_mask)\n  (constraint via_dangling)\n  \
                       (severity ignore))";
        assert_eq!(body["current"], json!(written));
        assert_eq!(
            rules_of(&board).unwrap(),
            format!("{}\n\n{written}\n", RULES.trim_end())
        );
    }

    /// The form of KiCad's own example, a copper keepout
    /// (`pcbnew/dialogs/panel_setup_rules_help_9more_examples.md`).
    #[tokio::test]
    async fn a_disallow_constraint_is_written_with_its_items() {
        let (_dir, board) = board_with(Some(RULES));
        let body = call(json!({
            "board": board, "name": "copper keepout",
            "condition": "A.intersectsArea('zone3')",
            "constraints": [{"type": "disallow", "items": ["track", "via", "zone"]}]
        }))
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        let written = "(rule \"copper keepout\"\n  (condition \"A.intersectsArea('zone3')\")\n  \
                       (constraint disallow track via zone))";
        assert_eq!(body["current"], json!(written));
        assert_eq!(
            rules_of(&board).unwrap(),
            format!("{}\n\n{written}\n", RULES.trim_end())
        );
    }

    #[tokio::test]
    async fn a_value_on_a_constraint_that_takes_none_is_refused() {
        for (field, constraints) in [
            (
                "constraints[0].min",
                json!([{"type": "bridged_mask", "min": 0.1}]),
            ),
            (
                "constraints[1].max",
                json!([{"type": "clearance", "min": 0.1}, {"type": "via_dangling", "max": 1}]),
            ),
            (
                "constraints[0].opt",
                json!([{"type": "via_dangling", "opt": 1, "max": 2}]),
            ),
            (
                "constraints[0].min",
                json!([{"type": "disallow", "items": ["track"], "min": 0.1}]),
            ),
        ] {
            let (_dir, board) = board_with(Some(RULES));
            let mut request = dp_pairs(&board);
            request["constraints"] = constraints;
            let body = call(request).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
            assert_eq!(rules_of(&board).unwrap(), RULES);
        }
    }

    /// disallow needs one or more of the item types KiCad's parser reads.
    #[tokio::test]
    async fn a_disallow_constraint_without_kicads_items_is_refused() {
        for (field, items) in [
            ("constraints[0].items", None),
            ("constraints[0].items", Some(json!([]))),
            ("constraints[0].items[1]", Some(json!(["track", "trace"]))),
        ] {
            let (_dir, board) = board_with(Some(RULES));
            let mut request = dp_pairs(&board);
            request["constraints"] = json!([{"type": "disallow"}]);
            if let Some(items) = items {
                request["constraints"][0]["items"] = items;
            }
            let body = call(request).await;
            assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
            assert_eq!(body["error"]["field"], field, "{body}");
            assert_eq!(rules_of(&board).unwrap(), RULES);
        }
    }

    #[tokio::test]
    async fn items_on_a_constraint_other_than_disallow_are_refused() {
        let (_dir, board) = board_with(Some(RULES));
        let mut request = dp_pairs(&board);
        request["constraints"] = json!([
            {"type": "disallow", "items": ["via"]},
            {"type": "clearance", "min": 0.1, "items": ["track"]}
        ]);
        let body = call(request).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert_eq!(body["error"]["field"], "constraints[1].items", "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    #[tokio::test]
    async fn a_name_on_two_lines_is_refused_as_an_argument() {
        let (_dir, board) = board_with(Some(RULES));
        let mut request = dp_pairs(&board);
        request["name"] = json!("dp\npairs");
        let body = call(request).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert!(body.to_string().contains("on one line"), "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    /// The copied check passes the file, kicad-cli does not load it: the
    /// write is refused, naming the property names only KiCad could check.
    #[tokio::test]
    async fn a_file_kicad_cli_does_not_load_is_refused() {
        let (_dir, board) = board_with(Some(RULES));
        let cli_dir = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(cli_dir.path(), Some(PROBE_MISS), 0);
        let body = call_with(&cli.display().to_string(), dp_pairs(&board)).await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        let reasons = body["error"]["reasons"].to_string();
        assert!(reasons.contains("did not load the file"), "{body}");
        assert!(reasons.contains("'Width'"), "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    #[tokio::test]
    async fn a_kicad_cli_that_fails_refuses_the_write() {
        let (_dir, board) = board_with(Some(RULES));
        let cli_dir = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(cli_dir.path(), None, 3);
        let body = call_with(&cli.display().to_string(), dp_pairs(&board)).await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(
            body["error"]["reasons"]
                .to_string()
                .contains("could not check the file"),
            "{body}"
        );
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    /// With no item on the board the probe rule has nothing to fail on, so a
    /// file kicad-cli loaded would look like one it dropped. The copied check
    /// alone decides, and the reply names what it left unchecked. kicad-cli is
    /// not run: this one would fail if it were.
    #[tokio::test]
    async fn a_board_with_no_item_is_written_on_the_check_alone() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("empty.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb\n\t(version 20241229)\n\t(generator \"pcbnew\")\n\t(general\n\t\t(thickness 1.6)\n\t)\n\t(paper \"A4\")\n\t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(2 \"B.Cu\" signal)\n\t)\n\t(setup)\n)\n",
        )
        .unwrap();
        let cli = fake_kicad_cli(dir.path(), None, 9);
        let mut request = dp_pairs(&board);
        request["condition"] = json!("A.Width > 0.1mm");
        let body = call_with(&cli.display().to_string(), request).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            (&body["kicad_checked"], &body["unchecked_properties"]),
            (&json!(false), &json!(["Width"]))
        );
        assert!(rules_of(&board).unwrap().contains("A.Width > 0.1mm"));
    }

    #[tokio::test]
    async fn a_deleted_rule_goes_with_the_blank_lines_before_it() {
        let (_dir, board) = board_with(Some(RULES));
        let body = delete(json!({"board": board, "name": "keepout"})).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            rules_of(&board).unwrap(),
            RULES.replace(&format!("\n\n{KEEPOUT}"), "")
        );
        assert_eq!(body["previous"], json!(KEEPOUT));
        assert_eq!(
            (&body["kicad_checked"], &body["unchecked_properties"]),
            (&json!(true), &json!([]))
        );
    }

    #[tokio::test]
    async fn a_rule_set_then_deleted_leaves_the_file_as_it_was() {
        let (_dir, board) = board_with(Some(RULES));
        call(dp_pairs(&board)).await;
        let body = delete(json!({"board": board, "name": "dp"})).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    /// The next rule on the deleted one's line stays on that line, not on
    /// the comment line above it, where KiCad would read it as comment.
    #[tokio::test]
    async fn a_rule_sharing_its_line_leaves_the_rest_of_the_line() {
        let shared = "(version 1)\n# two rules\n(rule \"a\" (constraint clearance (min 1mm))) \
                      (rule \"b\" (constraint clearance (min 2mm)))\n";
        let (_dir, board) = board_with(Some(shared));
        let body = delete(json!({"board": board, "name": "a"})).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            rules_of(&board).unwrap(),
            "(version 1)\n# two rules\n(rule \"b\" (constraint clearance (min 2mm)))\n"
        );
    }

    /// `#x` after a rule is a symbol; with the rule cut out it would open the
    /// line, and KiCad would read it and rule `b` as a comment.
    #[tokio::test]
    async fn a_cut_that_would_open_a_line_with_a_hash_is_refused() {
        let hash = "(version 1)\n(rule \"a\" (constraint clearance (min 1mm))) #x \
                    (rule \"b\" (constraint clearance (min 2mm)))\n";
        let (_dir, board) = board_with(Some(hash));
        let body = delete(json!({"board": board, "name": "a"})).await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(
            body["error"]["reasons"].to_string().contains("'#'"),
            "{body}"
        );
        assert_eq!(rules_of(&board).unwrap(), hash);
    }

    /// Where each cut ends: line endings, tabs and a missing final newline are
    /// kept as the file had them.
    #[test]
    fn a_cut_keeps_the_line_endings_around_it() {
        let rule = "(rule \"a\" (constraint clearance (min 1mm)))";
        let b = "(rule \"b\" (constraint clearance (min 2mm)))";
        for (text, left) in [
            (
                format!("(version 1)\r\n\r\n{rule}\r\n"),
                "(version 1)\r\n".to_string(),
            ),
            (format!("(version 1)\n\n{rule}"), "(version 1)".to_string()),
            (format!("(version 1) {rule}\n"), "(version 1)\n".to_string()),
            (
                format!("(version 1)\n\t{rule}\t\n{b}\n"),
                format!("(version 1)\n{b}\n"),
            ),
            (
                format!("(version 1)\n# two rules\n{rule} {b}\n"),
                format!("(version 1)\n# two rules\n{b}\n"),
            ),
        ] {
            let span = check_rules(&text, &RulesBoard::default())
                .rules
                .into_iter()
                .find(|span| span.name == "a")
                .unwrap();
            let next = without_rule(&text, &span);
            assert_eq!(next, left, "{text:?}");
            assert!(only_the_rule_went(&text, &next, &span), "{text:?}");
        }
    }

    #[tokio::test]
    async fn a_name_no_rule_has_is_refused_naming_the_rules() {
        let (_dir, board) = board_with(Some(RULES));
        let body = delete(json!({"board": board, "name": "dp"})).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert!(body.to_string().contains("'fanout', 'keepout'"), "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    /// A rule never closed stops the check, so a rule after it is not read:
    /// the refusal says so rather than that the file has none.
    #[tokio::test]
    async fn a_name_after_a_fault_the_check_stops_at_is_refused_naming_the_fault() {
        let before =
            format!("{RULES}\n(rule \"open\"\n  (constraint clearance (min 1mm))\n\n{DP_PAIRS}\n");
        let (_dir, board) = board_with(Some(&before));
        let body = delete(json!({"board": board, "name": "dp"})).await;
        assert_eq!(body["error"]["kind"], "invalid_argument", "{body}");
        assert!(body.to_string().contains("never closed"), "{body}");
        assert!(
            body.to_string().contains("hides every rule after it"),
            "{body}"
        );
        assert_eq!(rules_of(&board).unwrap(), before);
    }

    /// As for set_custom_rule: with no item on the board, kicad-cli is not
    /// run (this one would fail) and the reply names what was left unchecked.
    #[tokio::test]
    async fn a_delete_on_a_board_with_no_item_rests_on_the_check_alone() {
        let dir = tempfile::tempdir().unwrap();
        let board = dir.path().join("empty.kicad_pcb");
        std::fs::write(
            &board,
            "(kicad_pcb\n\t(version 20241229)\n\t(generator \"pcbnew\")\n\t(general\n\t\t(thickness 1.6)\n\t)\n\t(paper \"A4\")\n\t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(2 \"B.Cu\" signal)\n\t)\n\t(setup)\n)\n",
        )
        .unwrap();
        std::fs::write(
            board.with_extension("kicad_dru"),
            format!(
                "(version 1)\n\n(rule \"w\" (condition \"A.Width > 0.1mm\") \
                 (constraint clearance (min 1mm)))\n\n{DP_PAIRS}\n"
            ),
        )
        .unwrap();
        let cli = fake_kicad_cli(dir.path(), None, 9);
        let body = call_tool(
            "delete_custom_rule",
            &cli.display().to_string(),
            json!({"board": board, "name": "dp"}),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            (&body["kicad_checked"], &body["unchecked_properties"]),
            (&json!(false), &json!(["Width"]))
        );
        assert!(!rules_of(&board).unwrap().contains("\"dp\""));
    }

    #[tokio::test]
    async fn a_delete_from_no_file_is_refused() {
        let (_dir, board) = board_with(None);
        let body = delete(json!({"board": board, "name": "dp"})).await;
        assert_eq!(body["error"]["kind"], "file_not_found", "{body}");
        assert_eq!(rules_of(&board), None);
    }

    #[tokio::test]
    async fn a_delete_does_not_guess_between_two_rules_of_the_name() {
        let twice = format!("{RULES}\n{DP_PAIRS}\n\n{DP_PAIRS}\n");
        let (_dir, board) = board_with(Some(&twice));
        let body = delete(json!({"board": board, "name": "dp"})).await;
        assert_eq!(body["error"]["kind"], "ambiguous_target", "{body}");
        assert_eq!(body["error"]["candidates"], json!(["line 25", "line 29"]));
        assert_eq!(rules_of(&board).unwrap(), twice);
    }

    /// A fault in a rule left refuses the delete; deleting the faulty rule
    /// itself mends the file.
    #[tokio::test]
    async fn a_delete_leaving_a_fault_is_refused() {
        let before = format!("{RULES}\n(rule \"u\" (constraint clearance (min 0.2)))\n");
        let (_dir, board) = board_with(Some(&before));
        let body = delete(json!({"board": board, "name": "keepout"})).await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(
            body["error"]["reasons"].to_string().contains("needs units"),
            "{body}"
        );
        assert_eq!(rules_of(&board).unwrap(), before);
        let body = delete(json!({"board": board, "name": "u"})).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    #[tokio::test]
    async fn a_delete_kicad_cli_does_not_load_is_refused() {
        let (_dir, board) = board_with(Some(RULES));
        let cli_dir = tempfile::tempdir().unwrap();
        let cli = fake_kicad_cli(cli_dir.path(), Some(PROBE_MISS), 0);
        let body = call_tool(
            "delete_custom_rule",
            &cli.display().to_string(),
            json!({"board": board, "name": "keepout"}),
        )
        .await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(
            body["error"]["reasons"]
                .to_string()
                .contains("did not load the file"),
            "{body}"
        );
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    #[tokio::test]
    async fn a_delete_after_a_save_leaves_the_file_as_saved() {
        let (_dir, board) = board_with(Some(RULES));
        let saved = format!("{RULES}\n(rule \"theirs\" (constraint clearance (min 1mm)))\n");
        write_hook::set(saved.clone());
        let body = delete(json!({"board": board, "name": "keepout"})).await;
        assert!(!write_hook::armed());
        assert_eq!(body["error"]["kind"], "conflict", "{body}");
        assert_eq!(rules_of(&board).unwrap(), saved);
    }

    #[tokio::test]
    async fn a_list_gives_each_rule_as_written_in_file_order() {
        let (_dir, board) = board_with(Some(RULES));
        let body = list(&board).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!((&body["exists"], &body["count"]), (&json!(true), &json!(3)));
        assert_eq!(
            names_and_lines(&body),
            [
                ("fanout".to_string(), 4),
                ("keepout".to_string(), 9),
                ("slot \"edge\"".to_string(), 15)
            ]
        );
        assert_eq!(body["rules"][1]["text"], json!(KEEPOUT));
        assert_eq!(
            (&body["faults"], &body["unchecked_properties"]),
            (&json!([]), &json!(["Width"]))
        );
        assert_eq!(rules_of(&board).unwrap(), RULES);
    }

    #[tokio::test]
    async fn a_rule_set_is_listed_as_set_custom_rule_wrote_it() {
        let (_dir, board) = board_with(Some(RULES));
        let set = call(dp_pairs(&board)).await;
        assert_ne!(set["is_error"], true, "{set}");
        let written = rules_of(&board).unwrap();
        let body = list(&board).await;
        assert_eq!(body["count"], 4, "{body}");
        assert_eq!(
            body["rules"][3],
            json!({ "name": "dp", "line": 25, "text": set["current"] })
        );
        assert_eq!(rules_of(&board).unwrap(), written);
    }

    #[tokio::test]
    async fn a_list_on_a_board_with_no_rules_file_gives_none() {
        let (_dir, board) = board_with(None);
        let body = list(&board).await;
        assert_eq!(
            body,
            json!({
                "rules_file": board.with_extension("kicad_dru"),
                "exists": false,
                "count": 0,
                "rules": [],
                "faults": [],
                "unchecked_properties": [],
                "sources": {
                    "rules": "unavailable",
                    "user_layers": "saved_board",
                },
                "source_evidence": {
                    "board_state": "saved_board",
                    "excludes_unsaved_editor_state": true,
                    "reason": "kicad_ipc_unreachable",
                    "detail": "KiCad IPC is unreachable, and no exact-board sibling lock was present.",
                },
                "is_error": false
            })
        );
        assert_eq!(rules_of(&board), None);
    }

    /// An empty file and one of comment lines alone hold no rule and no
    /// fault, as KiCad 10's parser reads them: it reports nothing on a file
    /// with no token.
    #[tokio::test]
    async fn a_file_with_no_rule_lists_none() {
        for text in ["", "# rules to come\n"] {
            let (_dir, board) = board_with(Some(text));
            let body = list(&board).await;
            assert_eq!(
                (&body["exists"], &body["count"], &body["faults"]),
                (&json!(true), &json!(0), &json!([])),
                "{text:?}: {body}"
            );
        }
    }

    /// Lines are counted with CRLF endings as with LF, and a rule's text
    /// keeps the endings inside it.
    #[tokio::test]
    async fn a_list_reads_a_file_with_crlf_endings() {
        let crlf = RULES.replace('\n', "\r\n");
        let (_dir, board) = board_with(Some(&crlf));
        let body = list(&board).await;
        assert_eq!(
            names_and_lines(&body),
            [
                ("fanout".to_string(), 4),
                ("keepout".to_string(), 9),
                ("slot \"edge\"".to_string(), 15)
            ]
        );
        assert_eq!(
            body["rules"][1]["text"],
            json!(KEEPOUT.replace('\n', "\r\n"))
        );
        assert_eq!(body["faults"], json!([]));
    }

    /// A rule with a fault inside it is listed with the rest, and the fault
    /// is named: kicad-cli would drop the whole file.
    #[tokio::test]
    async fn a_list_names_a_fault_and_lists_its_rule() {
        let faulty = format!("{RULES}\n(rule \"u\" (constraint clearance (min 0.2)))\n");
        let (_dir, board) = board_with(Some(&faulty));
        let body = list(&board).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["count"], 4, "{body}");
        assert_eq!(names_and_lines(&body)[3], ("u".to_string(), 25));
        let faults = body["faults"].to_string();
        assert!(
            faults.contains("rule 'u', line 25") && faults.contains("needs units"),
            "{body}"
        );
        assert_eq!(rules_of(&board).unwrap(), faulty);
    }

    /// A rule never closed stops the check, so the rules after it are not
    /// listed, and the fault says where.
    #[tokio::test]
    async fn a_list_names_a_fault_that_hides_the_rules_after_it() {
        let before =
            format!("{RULES}\n(rule \"open\"\n  (constraint clearance (min 1mm))\n\n{DP_PAIRS}\n");
        let (_dir, board) = board_with(Some(&before));
        let body = list(&board).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            names_and_lines(&body),
            [
                ("fanout".to_string(), 4),
                ("keepout".to_string(), 9),
                ("slot \"edge\"".to_string(), 15)
            ]
        );
        assert_eq!(
            body["faults"],
            json!(["line 25: the rule opened here is never closed"])
        );
        assert_eq!(rules_of(&board).unwrap(), before);
    }

    /// A string left open stops the lexer, and a text variable, which KiCad
    /// expands from the board, stops the check before it reads any rule, so
    /// none is listed, the rules before the fault included.
    #[tokio::test]
    async fn a_list_names_a_fault_that_hides_every_rule() {
        for (tail, fault) in [
            (
                "(rule \"open\" (condition \"A.NetName == 'x))\n",
                "line 25: a quoted string is not closed on its line",
            ),
            (
                "(rule \"var\" (constraint clearance (min ${GAP})))\n",
                "holds a text variable",
            ),
        ] {
            let text = format!("{RULES}\n{tail}");
            let (_dir, board) = board_with(Some(&text));
            let body = list(&board).await;
            assert_ne!(body["is_error"], true, "{body}");
            assert_eq!(
                (&body["count"], &body["rules"]),
                (&json!(0), &json!([])),
                "{body}"
            );
            assert!(body["faults"].to_string().contains(fault), "{body}");
            assert_eq!(rules_of(&board).unwrap(), text);
        }
    }

    /// A rule whose name cannot be read is not listed; its fault gives its
    /// line, and the rules around it are listed.
    #[tokio::test]
    async fn a_rule_with_no_name_is_not_listed() {
        let text = format!("{RULES}\n(rule (constraint clearance (min 1mm)))\n\n{DP_PAIRS}\n");
        let (_dir, board) = board_with(Some(&text));
        let body = list(&board).await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(
            names_and_lines(&body),
            [
                ("fanout".to_string(), 4),
                ("keepout".to_string(), 9),
                ("slot \"edge\"".to_string(), 15),
                ("dp".to_string(), 27)
            ]
        );
        assert_eq!(body["faults"], json!(["line 25: the rule has no name"]));
    }

    /// Live, against a real kicad-cli on the fixture board: a known property
    /// is written, an unknown one, which only KiCad can judge, is refused.
    ///
    ///     KICAD_CLI=/usr/bin/kicad-cli \
    ///     cargo test -p copperpour-tools-pcb --lib custom_rules::tests::live -- --ignored
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_kicad_cli_judges_property_names() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let (_dir, board) = board_with(None);
        let mut request = dp_pairs(&board);
        request["condition"] = json!("A.Width > 0.1mm");
        let body = call_with(&cli, request.clone()).await;
        assert_ne!(body["is_error"], true, "{body}");
        let written = rules_of(&board).unwrap();
        request["condition"] = json!("A.No_Such_Property == 'x'");
        let body = call_with(&cli, request).await;
        assert_eq!(body["error"]["kind"], "plan_blocked", "{body}");
        assert!(
            body["error"]["reasons"]
                .to_string()
                .contains("'No_Such_Property'"),
            "{body}"
        );
        assert_eq!(rules_of(&board).unwrap(), written);
    }

    /// Live, as above: kicad-cli loads a rule whose constraints take no value.
    ///
    ///     KICAD_CLI=/usr/bin/kicad-cli \
    ///     cargo test -p copperpour-tools-pcb --lib custom_rules::tests::live -- --ignored
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_kicad_cli_loads_a_constraint_that_takes_no_value() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let (_dir, board) = board_with(None);
        let body = call_with(
            &cli,
            json!({
                "board": board, "name": "bridging", "severity": "ignore",
                "constraints": [{"type": "bridged_mask"}, {"type": "via_dangling"}]
            }),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["kicad_checked"], true, "{body}");
    }

    /// Live, as above: kicad-cli loads a disallow constraint naming every
    /// item type the schema offers.
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_kicad_cli_loads_a_disallow_constraint_of_every_item() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let (_dir, board) = board_with(None);
        let body = call_with(
            &cli,
            json!({
                "board": board, "name": "keepout",
                "constraints": [{"type": "disallow", "items": DISALLOW_ITEMS}]
            }),
        )
        .await;
        assert_ne!(body["is_error"], true, "{body}");
        assert_eq!(body["kicad_checked"], true, "{body}");
    }

    /// Live, as above: kicad-cli loads the pad-only rules #75 accepts for
    /// the Specctra round trip, as `set_custom_rule` writes them, and the
    /// file it wrote passes `router_invariant_rules`.
    ///
    ///     KICAD_CLI=/usr/bin/kicad-cli \
    ///     cargo test -p copperpour-tools-pcb --lib custom_rules::tests::live -- --ignored
    #[tokio::test]
    #[ignore = "needs a real kicad-cli"]
    async fn live_kicad_cli_loads_the_pad_only_rules() {
        let cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
        let (_dir, board) = board_with(None);
        for (name, condition, constraint) in [
            (
                "jlc_pth_annular",
                "A.Type == 'Pad' && A.Pad_Type == 'Through-hole'",
                json!({"type": "annular_width", "min": 0.18}),
            ),
            (
                "jlc_npth_min",
                "A.Pad_Type == 'NPTH, mechanical'",
                json!({"type": "hole_size", "min": 0.5}),
            ),
            (
                "jlc_silk_to_pad",
                "A.Type == 'Pad'",
                json!({"type": "silk_clearance", "min": 0.15}),
            ),
        ] {
            let body = call_with(
                &cli,
                json!({
                    "board": board, "name": name,
                    "condition": condition, "constraints": [constraint]
                }),
            )
            .await;
            assert_ne!(body["is_error"], true, "{name}: {body}");
            assert_eq!(body["kicad_checked"], true, "{name}: {body}");
        }
        assert_eq!(
            router_invariant_rules(&rules_of(&board).unwrap()).unwrap(),
            ["jlc_pth_annular", "jlc_npth_min", "jlc_silk_to_pad"]
        );
    }

    #[test]
    fn expressions_are_read_as_kicads_compiler_reads_them() {
        for accepted in [
            "",
            "A.NetClass == 'HV'",
            "A.Type == 'Via' && !A.isPlated()",
            "A.Width > 0.2mm",
            "(A.Width + 1mm) * 2 < 3mm",
            "-0.1mm",
            "A.fromTo('U1-1', 'U2-1')",
            "B.memberOfSheet('/a/') || A.existsOnLayer('F.Cu')",
            "A.hasnetclass('x')",
            "AB.Foo == 1mm",
            "null.Foo == 1mm",
            "A.Name == 'unclosed",
        ] {
            let result = check_expression(accepted, Resolver::Pcb, &mut BTreeSet::new());
            assert!(result.is_ok(), "{accepted}: {result:?}");
        }
        for (refused, says) in [
            ("A.Width < 1mm < 2mm", "syntax error"),
            ("A.b.c == 'x'", "syntax error"),
            ("A.Type == 'Via';", "syntax error"),
            ("A.Width > 0.2", "needs units"),
            ("isPlated()", "called on no item"),
            ("C.Type == 'Via'", "'C' is not an item"),
            ("L.NetClass == 'x'", "A and B only"),
            ("A.fromTo('U1')", "takes 2 arguments"),
            ("A.noSuch('x')", "'noSuch' is not a function"),
            ("'x'.Type == 'y'", "must follow an item"),
            ("A.'x' == 'y'", "only a property or a function"),
            ("A.Width\t> 1mm", "unrecognized character"),
            ("A.Type = 'Via'", "unrecognized character '='"),
            ("A.Name == '${X}'", ""),
            ("${X}", "text variable"),
        ] {
            let result = check_expression(refused, Resolver::Pcb, &mut BTreeSet::new());
            match says {
                // Inside a string KiCad's compiler takes `${` as text.
                "" => assert!(result.is_ok(), "{refused}: {result:?}"),
                _ => assert!(
                    result.as_ref().is_err_and(|fault| fault.contains(says)),
                    "{refused}: {result:?}"
                ),
            }
        }
        let mut none = BTreeSet::new();
        assert_eq!(
            check_expression("2", Resolver::Unitless, &mut none),
            Ok(Quantity::Unitless)
        );
        assert!(check_expression("2mm", Resolver::Unitless, &mut none).is_err());
        assert_eq!(
            check_expression("5ps", Resolver::Pcb, &mut none),
            Ok(Quantity::Time)
        );
    }

    /// JLCPCB capability floors limited to pads, as a keyboard project
    /// writes them: an annular ring and a hole size on pads, and silkscreen
    /// kept off pads.
    const PAD_ONLY_RULES: &str = "(version 1)

(rule \"jlc_pth_annular\"
  (condition \"A.Type == 'Pad' && A.Pad_Type == 'Through-hole'\")
  (constraint annular_width (min 0.18mm)))

(rule \"jlc_npth_min\"
  (condition \"A.Pad_Type == 'NPTH, mechanical'\")
  (constraint hole_size (min 0.5mm)))

(rule \"jlc_silk_to_pad\"
  (condition \"A.Type == 'Pad'\")
  (constraint silk_clearance (min 0.15mm))
  (severity warning))
";

    /// Rules that bind only pads, holes and silkscreen are accepted by name;
    /// a file with no rule has nothing a route could break.
    #[test]
    fn pad_only_rules_are_router_invariant() {
        assert_eq!(
            router_invariant_rules(PAD_ONLY_RULES).unwrap(),
            ["jlc_pth_annular", "jlc_npth_min", "jlc_silk_to_pad"]
        );
        assert_eq!(
            router_invariant_rules("(version 1)\n").unwrap(),
            Vec::<String>::new()
        );
    }

    /// Spaces round the names and operators don't matter; the quoted values
    /// are taken as written.
    #[test]
    fn pad_only_conditions_may_be_spaced_freely() {
        let text = "(version 1)\n(rule \"s\" (condition \"A.Type=='Pad'&&  A.Pad_Type ==  'SMD' \") \
                    (constraint annular_width (min 0.1mm)) (constraint hole_size (min 0.3mm)))";
        assert_eq!(router_invariant_rules(text).unwrap(), ["s"]);
    }

    /// Anything else keeps the refusal of the whole file, naming the rule:
    /// a constraint a route can break, a layer clause, an unconditional rule
    /// (it binds vias too), a condition that reaches past pads in any way, or
    /// a file that does not parse.
    #[test]
    fn rules_a_route_can_break_are_refused() {
        let rule = |name: &str, condition: &str| {
            format!(
                "(version 1)\n(rule \"{name}\" (condition \"{condition}\") \
                 (constraint hole_size (min 0.5mm)))"
            )
        };
        let past_pads = "does not limit its first item to pads";
        let cases = [
            (
                "(version 1)\n(rule \"c\" (condition \"A.Type == 'Pad'\") (constraint clearance (min 0.2mm)))".to_string(),
                "rule 'c' has a 'clearance' constraint, which a route can break",
            ),
            (
                "(version 1)\n(rule \"two\" (condition \"A.Type == 'Pad'\") (constraint hole_size (min 0.5mm)) (constraint track_width (min 0.2mm)))".to_string(),
                "rule 'two' has a 'track_width' constraint",
            ),
            (
                "(version 1)\n(rule \"l\" (condition \"A.Type == 'Pad'\") (layer F.Cu) (constraint annular_width (min 0.18mm)))".to_string(),
                "rule 'l' has a layer clause",
            ),
            (
                "(version 1)\n(rule \"ring\" (constraint annular_width (min 0.18mm)))".to_string(),
                "rule 'ring' has no condition",
            ),
            (rule("b", "A.Type == 'Pad' && B.Type == 'Via'"), past_pads),
            (rule("b_only", "B.Type == 'Pad'"), past_pads),
            (rule("or", "A.Type == 'Pad' || A.Type == 'Via'"), past_pads),
            (rule("or_type", "A.Pad_Type == 'SMD' || B.Type == 'Via'"), past_pads),
            (rule("via", "A.Type == 'Via'"), past_pads),
            (rule("spaced", "A.Type == 'P ad'"), past_pads),
            (rule("class", "A.NetClass == 'Power'"), past_pads),
            (rule("not", "A.Type != 'Pad'"), past_pads),
            (rule("empty_type", "A.Pad_Type == ''"), past_pads),
            (
                "(rule custom)".to_string(),
                "the rules file does not parse",
            ),
        ];
        for (text, expected) in cases {
            let error = router_invariant_rules(&text).unwrap_err();
            assert!(error.contains(expected), "{text}: {error}");
        }
        // One breakable rule refuses the whole file, after rules that pass.
        let mixed =
            format!("{PAD_ONLY_RULES}\n(rule \"w\" (constraint track_width (min 0.2mm)))\n");
        assert!(
            router_invariant_rules(&mixed)
                .unwrap_err()
                .contains("rule 'w' has a 'track_width' constraint")
        );
    }
}
