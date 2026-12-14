//! `set_erc_severity`: set the severity of named ERC checks in a project's
//! `.kicad_pro`.
//!
//! KiCad 10.0.6 keeps them under `erc.rule_severities`, one key per check,
//! and reads each by its key (`eeschema/erc/erc_settings.cpp:126-160`). A key
//! it does not know is passed over, and any string but `warning` or `ignore`
//! reads as `error` (`common/widgets/ui_common.cpp:56-64`), so a mistyped
//! check or severity would be written and never take effect; both are
//! refused. A check is known when KiCad 10.0.6 has it or the file already
//! names it, as a later KiCad writes the checks it adds. The checks are not a
//! schema enum, whose refusal names only two.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::{get_path, invalid_arg, ToolContext, ToolDef};
use serde_json::json;

/// The checks whose severity KiCad 10.0.6 reads and writes: the non-empty
/// settings keys of `ERC_ITEM::allItemTypes` before `heading_internal`
/// (`eeschema/erc/erc_item.cpp:246-305`, `eeschema/erc/erc_item.h:76-92`).
pub const ERC_CHECKS: &[&str] = &[
    "bus_definition_conflict",
    "bus_entry_needed",
    "bus_to_bus_conflict",
    "bus_to_net_conflict",
    "different_unit_footprint",
    "different_unit_net",
    "duplicate_reference",
    "duplicate_sheet_names",
    "endpoint_off_grid",
    "extra_units",
    "field_name_whitespace",
    "footprint_filter",
    "footprint_link_issues",
    "four_way_junction",
    "ground_pin_not_ground",
    "hier_label_mismatch",
    "isolated_pin_label",
    "label_dangling",
    "label_multiple_wires",
    "lib_symbol_issues",
    "lib_symbol_mismatch",
    "missing_bidi_pin",
    "missing_input_pin",
    "missing_power_pin",
    "missing_unit",
    "multiple_net_names",
    "net_not_bus_member",
    "no_connect_connected",
    "no_connect_dangling",
    "pin_not_connected",
    "pin_not_driven",
    "pin_to_pin",
    "power_pin_not_driven",
    "same_local_global_label",
    "similar_label_and_power",
    "similar_labels",
    "similar_power",
    "simulation_model_issue",
    "single_global_label",
    "stacked_pin_name",
    "unannotated",
    "unconnected_wire_endpoint",
    "undefined_netclass",
    "unit_value_mismatch",
    "unresolved_variable",
    "wire_dangling",
];

/// What `SeverityToString` writes (`common/widgets/ui_common.cpp:67-75`). Of
/// `pin_to_pin` KiCad reads only whether it is `ignore`: the pin map sets
/// each pin conflict's severity (`eeschema/erc/erc_settings.cpp:277-296`).
const SEVERITIES: &[&str] = &["error", "warning", "ignore"];

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "set_erc_severity",
        "Set the severity of ERC checks in the project file: `severities` maps a check, by \
         the key KiCad gives it in the .kicad_pro (e.g. single_global_label), to error, \
         warning or ignore. A check is one KiCad 10.0.6 has or one the file already names. \
         For pin_to_pin, error and warning both turn the check on, and the pin map sets \
         each conflict's severity. Changes only the checks named, under \
         erc.rule_severities, and run_erc reports by them from its next run. The reply \
         gives each check's previous and current severity, previous null where the file \
         did not name it. Refuses while KiCad holds the project (its \
         ~<project>.kicad_pro.lck), because Eeschema and pcbnew rewrite the project file \
         from their own copy when they save.",
        json!({
            "type": "object",
            "properties": {
                "project": { "type": "string", "description": "Path to the .kicad_pro file" },
                "severities": {
                    "type": "object",
                    "minProperties": 1,
                    "description": "ERC check to severity, e.g. {\"single_global_label\": \"error\"}",
                    "additionalProperties": { "type": "string", "enum": SEVERITIES }
                }
            },
            "required": ["project", "severities"]
        }),
        |args, ctx| async move { handle_set_erc_severity(args, ctx).await }
    )
}

pub async fn handle_set_erc_severity(
    args: &serde_json::Value,
    _ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let project = get_path(args, "project")?;
    // KiCad's project lock is found only beside a .kicad_pro, so any other
    // path would pass the guard below unexamined.
    if !project
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("kicad_pro"))
    {
        let reason = format!("{} is not a .kicad_pro file", project.display());
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::HandlerError {
                reason: reason.clone(),
            },
            format!("{reason}. ERC severities live in the project file beside the root schematic."),
        ));
    }
    let requested = match read_severities(args) {
        Ok(requested) => requested,
        Err(refusal) => return Ok(refusal),
    };
    // Before the read as well as the write: while KiCad holds the project the
    // file can be older than what KiCad holds, so even a reply that changes
    // nothing would report severities from a stale copy.
    if let Some(refusal) =
        crate::tools::live_board::refuse_if_project_locked_by_kicad(&project, "severity change")
    {
        return Ok(refusal);
    }
    let read = match std::fs::read_to_string(&project) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&project),
                format!(
                    "No project file at {}. ERC severities live in the .kicad_pro beside the \
                     root schematic.",
                    project.display()
                ),
            ))
        }
        Err(error) => return Err(error.into()),
    };
    let mut settings: serde_json::Value = serde_json::from_str(&read)
        .map_err(|e| anyhow::anyhow!("{} is not valid JSON: {e}", project.display()))?;
    // KiCad reads the section without its `meta`: the missing version is
    // caught and the keys loaded anyway (`common/settings/nested_settings.cpp:
    // 77-86,123`, `json_settings.cpp:354-355`). So a project that has none gets
    // only the checks named here.
    let stored = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: top level is not a JSON object", project.display()))?
        .entry("erc")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: erc is not an object", project.display()))?
        .entry("rule_severities")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "{}: erc.rule_severities is not an object",
                project.display()
            )
        })?;

    let unknown: Vec<&str> = requested
        .iter()
        .map(|(check, _)| check.as_str())
        .filter(|check| !ERC_CHECKS.contains(check) && !stored.contains_key(*check))
        .collect();
    if !unknown.is_empty() {
        let mut known: Vec<&str> = ERC_CHECKS.to_vec();
        known.extend(stored.keys().map(String::as_str));
        known.sort_unstable();
        known.dedup();
        return Ok(invalid_arg(
            "severities",
            &format!(
                "neither KiCad 10.0.6 nor this project file has an ERC check {}. The checks \
                 are: {}",
                unknown.join(", "),
                known.join(", ")
            ),
        ));
    }

    let mut severities = serde_json::Map::new();
    let mut changed = false;
    for (check, severity) in requested {
        let current = json!(severity);
        let previous = stored.insert(check.clone(), current.clone());
        changed |= previous.as_ref() != Some(&current);
        severities.insert(check, json!({ "previous": previous, "current": current }));
    }
    // Saving the severities the file already holds would rewrite the whole
    // project file for a call that decided nothing.
    if changed {
        if let Some(refusal) = crate::tools::live_board::write_project_if_unchanged(
            &project,
            "set_erc_severity",
            &read,
            &settings,
        )? {
            return Ok(refusal);
        }
    }

    Ok(CallToolResult::json(&json!({
        "file": project.display().to_string(),
        "changed": changed,
        "severities": severities
    })))
}

/// The requested severities, each one KiCad reads; the schema says the same,
/// and a direct call is held to it here. The checks are judged against the
/// file, once it is read.
fn read_severities(
    args: &serde_json::Value,
) -> Result<Vec<(String, &'static str)>, CallToolResult> {
    let Some(requested) = args["severities"].as_object() else {
        return Err(invalid_arg(
            "severities",
            "must be an object of ERC check to severity",
        ));
    };
    if requested.is_empty() {
        return Err(invalid_arg(
            "severities",
            "must name at least one ERC check",
        ));
    }
    let mut read = Vec::new();
    for (check, severity) in requested {
        let field = format!("severities.{check}");
        let Some(severity) = severity
            .as_str()
            .and_then(|severity| SEVERITIES.iter().find(|known| **known == severity))
        else {
            return Err(invalid_arg(
                &field,
                "must be error, warning or ignore; KiCad reads any other string as error",
            ));
        };
        read.push((check.clone(), *severity));
    }
    Ok(read)
}
