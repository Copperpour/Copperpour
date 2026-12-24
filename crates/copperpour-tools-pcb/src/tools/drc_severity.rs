//! `set_drc_severity`: set the severity of named DRC checks in a project's
//! `.kicad_pro`, the sibling of `set_erc_severity`.
//!
//! KiCad 10.0.6 keeps them under `board.design_settings.rule_severities`, one
//! key per check, and reads each by its key
//! (`pcbnew/board_design_settings.cpp:337-376`). A key it does not know is
//! passed over, and any string but `warning` or `ignore` reads as `error`
//! (`common/widgets/ui_common.cpp:56-64`), so a mistyped check or severity
//! would be written and never take effect; both are refused. A check is known
//! when KiCad 10.0.6 has it or the file already names it, as a later KiCad
//! writes the checks it adds. The checks are not a schema enum, whose refusal
//! names only two.

use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::{ToolContext, ToolDef, get_path, invalid_arg};
use serde_json::json;

/// The checks whose severity KiCad 10.0.6 reads and writes: the settings keys
/// of `DRC_ITEM::allItemTypes` before `heading_internal`
/// (`pcbnew/drc/drc_item.cpp:320-401`, `pcbnew/drc/drc_item.h:143-159`).
pub const DRC_CHECKS: &[&str] = &[
    "annular_width",
    "clearance",
    "connection_width",
    "copper_edge_clearance",
    "copper_sliver",
    "courtyards_overlap",
    "creepage",
    "diff_pair_gap_out_of_range",
    "diff_pair_uncoupled_length_too_long",
    "drill_out_of_range",
    "duplicate_footprints",
    "extra_footprint",
    "footprint",
    "footprint_filters_mismatch",
    "footprint_symbol_field_mismatch",
    "footprint_symbol_mismatch",
    "footprint_type_mismatch",
    "hole_clearance",
    "hole_to_hole",
    "holes_co_located",
    "invalid_outline",
    "isolated_copper",
    "item_on_disabled_layer",
    "items_not_allowed",
    "length_out_of_range",
    "lib_footprint_issues",
    "lib_footprint_mismatch",
    "malformed_courtyard",
    "microvia_drill_out_of_range",
    "mirrored_text_on_front_layer",
    "missing_courtyard",
    "missing_footprint",
    "missing_tuning_profile",
    "net_conflict",
    "nonmirrored_text_on_back_layer",
    "npth_inside_courtyard",
    "padstack",
    "pth_inside_courtyard",
    "shorting_items",
    "silk_edge_clearance",
    "silk_over_copper",
    "silk_overlap",
    "skew_out_of_range",
    "solder_mask_bridge",
    "starved_thermal",
    "text_height",
    "text_on_edge_cuts",
    "text_thickness",
    "through_hole_pad_without_hole",
    "too_many_vias",
    "track_angle",
    "track_dangling",
    "track_not_centered_on_via",
    "track_on_post_machined_layer",
    "track_segment_length",
    "track_width",
    "tracks_crossing",
    "tuning_profile_track_geometries",
    "unconnected_items",
    "unresolved_variable",
    "via_dangling",
    "zones_intersect",
];

/// One check: KiCad 11 renamed it and extended it to graphics.
const TEXT_THICKNESS: &str = "text_thickness";
pub(super) const LINE_WIDTH: &str = "line_width";

/// The key a project file has for `check`.
pub(super) fn file_key(check: &str, line_width_names: bool) -> &str {
    match check {
        TEXT_THICKNESS | LINE_WIDTH if line_width_names => LINE_WIDTH,
        LINE_WIDTH => TEXT_THICKNESS,
        other => other,
    }
}

/// Whether the project's `board.design_settings` has KiCad 11's names for the
/// silkscreen text thickness settings, `line_width` and `min_silk_line_width`.
/// Its schema 4 renamed them, and it reads the old names only while migrating
/// an older section (11.0.0-rc1, `BOARD_DESIGN_SETTINGS::migrateSchema3to4`).
pub(super) fn has_line_width_names(project: &serde_json::Value) -> bool {
    project["board"]["design_settings"]["meta"]["version"]
        .as_u64()
        .is_some_and(|version| version >= 4)
}

/// Give a section that has no version KiCad 10's, so that KiCad 11 migrates
/// the old names just written there: it migrates no section without one
/// (11.0.0-rc1, `NESTED_SETTINGS::LoadFromFile`). Returns whether it had none.
pub(super) fn record_schema_for_old_names(project: &mut serde_json::Value) -> bool {
    let Some(settings) = project
        .pointer_mut("/board/design_settings")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return false;
    };
    let missing = !settings.contains_key("meta");
    if missing {
        settings.insert("meta".to_string(), json!({ "version": 2 }));
    }
    missing
}

/// What `SeverityToString` writes (`common/widgets/ui_common.cpp:67-75`).
const SEVERITIES: &[&str] = &["error", "warning", "ignore"];

pub(super) fn tool<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    tool!(
        "set_drc_severity",
        "Set the severity of DRC checks in the project file: `severities` maps a check, by \
         the key KiCad gives it in the .kicad_pro (e.g. silk_edge_clearance), to error, \
         warning or ignore. A check is one KiCad 10.0.6 has, one the file already names, or \
         line_width in a KiCad 11 project. text_thickness and line_width are one check, which \
         KiCad 11 renamed and extended to silkscreen graphics; either sets it under the name \
         the file's version reads, given as `key` in the reply where it is not the one passed. \
         Changes only the checks named under board.design_settings.rule_severities (plus \
         meta.version 2 when writing text_thickness into a section without meta, even if that \
         severity is already there, returning changed: true), and run_drc reports by them from \
         its next run; a check set to ignore is not run at all, and run_drc names it in \
         ignored_checks. The reply gives each check's previous and current severity, previous \
         null where the file did not name it. Refuses while KiCad holds the project (its \
         ~<project>.kicad_pro.lck), because pcbnew and Eeschema rewrite the project file \
         from their own copy when they save.",
        json!({
            "type": "object",
            "properties": {
                "project": { "type": "string", "description": "Path to the .kicad_pro file" },
                "severities": {
                    "type": "object",
                    "minProperties": 1,
                    "description": "DRC check to severity, e.g. {\"silk_edge_clearance\": \"error\"}",
                    "additionalProperties": { "type": "string", "enum": SEVERITIES }
                }
            },
            "required": ["project", "severities"]
        }),
        |args, ctx| async move { handle_set_drc_severity(args, ctx).await }
    )
}

pub async fn handle_set_drc_severity(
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
            format!("{reason}. DRC severities live in the project file beside the board."),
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
        crate::tools::pcb_board::refuse_if_project_locked_by_kicad(&project, "severity change")
    {
        return Ok(refusal);
    }
    let read = match std::fs::read_to_string(&project) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::file_not_found(&project),
                format!(
                    "No project file at {}. DRC severities live in the .kicad_pro beside the \
                     board.",
                    project.display()
                ),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let mut settings: serde_json::Value = serde_json::from_str(&read)
        .map_err(|e| anyhow::anyhow!("{} is not valid JSON: {e}", project.display()))?;
    let line_width_names = has_line_width_names(&settings);
    let stored = rule_severities(&mut settings, &project)?;

    let unknown: Vec<&str> = requested
        .iter()
        .map(|(check, _)| file_key(check, line_width_names))
        .filter(|check| {
            // `file_key` gives this only for a file whose KiCad has the check.
            *check != LINE_WIDTH && !DRC_CHECKS.contains(check) && !stored.contains_key(*check)
        })
        .collect();
    if !unknown.is_empty() {
        let mut known: Vec<&str> = DRC_CHECKS.to_vec();
        known.extend(stored.keys().map(String::as_str));
        known.sort_unstable();
        known.dedup();
        return Ok(invalid_arg(
            "severities",
            format!(
                "neither KiCad 10.0.6 nor this project file has a DRC check {}. The checks \
                 are: {}",
                unknown.join(", "),
                known.join(", ")
            ),
        ));
    }

    let mut severities = serde_json::Map::new();
    let mut changed = false;
    let mut old_name = false;
    for (check, severity) in &requested {
        let key = file_key(check, line_width_names);
        old_name |= key == TEXT_THICKNESS;
        let current = json!(severity);
        let previous = stored.insert(key.to_string(), current.clone());
        changed |= previous.as_ref() != Some(&current);
        let mut reply = json!({ "previous": previous, "current": current });
        if key != check {
            reply["key"] = json!(key);
        }
        severities.insert(check.clone(), reply);
    }
    if old_name {
        changed |= record_schema_for_old_names(&mut settings);
    }
    // Saving the severities the file already holds would rewrite the whole
    // project file for a call that decided nothing.
    if changed
        && let Some(refusal) = crate::tools::pcb_board::write_project_if_unchanged(
            &project,
            "set_drc_severity",
            &read,
            &settings,
        )?
    {
        return Ok(refusal);
    }

    Ok(CallToolResult::json(&json!({
        "file": project.display().to_string(),
        "changed": changed,
        "severities": severities
    })))
}

/// `board.design_settings.rule_severities`, made where the file lacks a level.
/// KiCad reads the section without its `meta`: the missing version is caught
/// and the keys loaded anyway (`common/settings/nested_settings.cpp:77-86,123`,
/// `json_settings.cpp:354-355`). So a project that has none gets only the
/// checks named here, and KiCad its defaults for the rest
/// (`pcbnew/board_design_settings.cpp:167-212`).
fn rule_severities<'a>(
    settings: &'a mut serde_json::Value,
    project: &std::path::Path,
) -> anyhow::Result<&'a mut serde_json::Map<String, serde_json::Value>> {
    let mut level = settings
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("{}: top level is not a JSON object", project.display()))?;
    let mut path = String::new();
    for key in ["board", "design_settings", "rule_severities"] {
        if !path.is_empty() {
            path.push('.');
        }
        path.push_str(key);
        level = level
            .entry(key)
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("{}: {path} is not an object", project.display()))?;
    }
    Ok(level)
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
            "must be an object of DRC check to severity",
        ));
    };
    if requested.is_empty() {
        return Err(invalid_arg(
            "severities",
            "must name at least one DRC check",
        ));
    }
    if requested.contains_key(TEXT_THICKNESS) && requested.contains_key(LINE_WIDTH) {
        return Err(invalid_arg(
            "severities",
            "text_thickness and line_width are the same DRC check; name one of them",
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
