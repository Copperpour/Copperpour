use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tool;
use crate::tools::library_footprint::carries_parent_fields;
use crate::tools::pcb_board::{attempt_ipc_write, BoardWrite};
use crate::tools::{ToolContext, ToolDef};
use anyhow::Result;
use copperpour_ipc::gen::kiapi;
use copperpour_sexp::layers::CopperStack;
use serde_json::json;
use std::collections::BTreeMap;

mod apply;
mod library_footprint;
mod normalize;
mod owned_groups;
mod plan;
mod readback;

pub(crate) use apply::replace_footprint;
pub(in crate::tools) use apply::transform_library_property;
pub(crate) use library_footprint::ReplacementFootprint;
#[cfg(test)]
pub(crate) use owned_groups::OwnedGroupReason;
pub(crate) use owned_groups::{owned_group_reasons, refuse_owned_groups};

use plan::{
    parse_filters, plan_response, plan_updates, refuse_group_replacements, snapshot_routed_nets,
    ChangedDomain, CountPair, PlanStatus, UpdateDiagnostic,
};
use readback::{
    net_ties_not_held, text_effects_not_held, text_effects_uncertain, uncertain_after_commit,
    verify_post_commit_readback,
};

#[cfg(test)]
use owned_groups::owned_group_reasons_in;

pub(crate) fn tool() -> ToolDef {
    tool!(
        "update_footprints_from_library",
        "Plan or atomically apply KiCad's Update Footprints from Library operation to placed \
         footprints on the live board. Defaults to a non-mutating dry run; apply requires its \
         exact plan revision. Preserves placed-instance state and pad nets while refreshing \
         supported library-owned content; field text, fabrication attributes and clearance \
         overrides are kept unless reset_text_content, reset_fabrication_attributes or \
         reset_clearance_overrides is set. Refuses to replace \
         a footprint that owns a group, or whose groups can't be read from the live board.",
        json!({
            "type": "object",
            "properties": {
                "board": {
                    "type": "string",
                    "description": "Open .kicad_pcb path whose placed footprints will be refreshed"
                },
                "references": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional exact reference allowlist; omitted means all eligible footprints"
                },
                "library_ids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional exact Library:Footprint allowlist"
                },
                "reset_text_sizes_and_styles": {
                    "type": "boolean",
                    "default": false,
                    "description": "Also give each Reference and Value field the library's text size, thickness, angle, justification and style, as KiCad's 'Update/reset text sizes and styles' option does. Off by default: Reference and Value keep their placed text effects."
                },
                "reset_text_positions": {
                    "type": "boolean",
                    "default": false,
                    "description": "Also move each Reference and Value field to the library's position, as KiCad's 'Update/reset text positions' option does. Either reset keeps the fields' text, layer and visibility."
                },
                "reset_text_content": {
                    "type": "boolean",
                    "default": false,
                    "description": "Also give Datasheet, Description and each custom field the library also has the library's text, as KiCad's 'Update/reset text content' option does. Off by default: those fields keep their placed text. Reference and Value always keep theirs."
                },
                "reset_fabrication_attributes": {
                    "type": "boolean",
                    "default": false,
                    "description": "Also give each footprint the library's mounting type and BOM and position-file exclusions, as KiCad's 'Update/reset fabrication attributes' option does. Off by default: the placed footprint keeps them. DNP and 'not in schematic' are kept either way."
                },
                "reset_clearance_overrides": {
                    "type": "boolean",
                    "default": false,
                    "description": "Also give each footprint the library's own clearance, zone connection, solder mask and paste margins and solder mask bridge setting, as KiCad's 'Update/reset clearance overrides' option does, which its dialog checks by default. Off by default: the placed footprint keeps them."
                },
                "dry_run": {
                    "type": "boolean",
                    "default": true,
                    "description": "Plan and report changes without mutating the board"
                },
                "expected_plan_revision": {
                    "type": "string",
                    "description": "Required for apply; exact revision returned by the reviewed dry run"
                }
            },
            "required": ["board"],
            "additionalProperties": false
        }),
        |args, ctx| async move { handle_update_footprints_from_library(args, ctx).await }
    )
    .with_board_access(crate::tools::BoardAccess::LiveOnly)
}

pub(crate) async fn handle_update_footprints_from_library(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> Result<CallToolResult> {
    use kiapi::common::types::KiCadObjectType as ObjectType;

    let board_path = crate::tools::get_path(args, "board")?;
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);
    let expected_revision = args["expected_plan_revision"].as_str().map(str::to_string);
    if !dry_run && expected_revision.is_none() {
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "expected_plan_revision".to_string(),
                reason: "required when dry_run is false".to_string(),
            },
            "Apply requires the plan revision returned by a current dry run.",
        ));
    }
    if !board_path.is_file() {
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::file_not_found(&board_path),
            format!("Board file not found: {}", board_path.display()),
        ));
    }
    let filters = match parse_filters(args) {
        Ok(filters) => filters,
        Err(error) => {
            return Ok(CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::InvalidArgument {
                    field: error.field.clone(),
                    reason: error.reason.clone(),
                },
                format!("Argument '{}' is invalid: {}", error.field, error.reason),
            ))
        }
    };

    let ipc_board_path = board_path.clone();
    let planning_board_path = board_path.clone();
    let operation = if dry_run {
        "footprint library update dry run"
    } else {
        "footprint library update apply"
    };
    let result = attempt_ipc_write(
        ctx,
        &board_path,
        operation,
        move |client| {
            let document = client.find_open_board(&ipc_board_path)?;
            let kicad = client.get_kicad_version()?;
            let footprint_items =
                client.get_items_in(document.clone(), ObjectType::KotPcbFootprint)?;
            let nets = client.get_nets_in(document.clone())?;
            let net_codes = nets
                .into_iter()
                .map(|net| (net.name, net.netcode))
                .collect::<BTreeMap<_, _>>();
            let routed_nets = snapshot_routed_nets(client, document.clone())?;
            let copper = client.get_enabled_layers_in(document.clone())?.copper_layer_count;
            let stack = match CopperStack::new(copper) {
                Ok(stack) => stack,
                Err(error) => return Ok(preflight_conflict(error.to_string())),
            };
            let mut plan = plan_updates(
                &planning_board_path,
                &footprint_items,
                stack,
                &net_codes,
                &routed_nets,
                &filters,
                &kicad,
            );

            refuse_group_replacements(client, &document, &mut plan)?;

            if dry_run || plan.status == PlanStatus::Conflict {
                return Ok(plan_response(&plan, false));
            }
            if expected_revision.as_deref() != Some(plan.plan_revision.as_str()) {
                plan.status = PlanStatus::Conflict;
                plan.coverage.conflicts.planned += 1;
                plan.diagnostics.push(UpdateDiagnostic {
                    code: "stale_plan_revision".to_string(),
                    message: "The live board, selected libraries, or filters changed; rerun dry run and apply its new plan revision."
                        .to_string(),
                    reference: None,
                });
                plan.changes.clear();
                plan.prepared_items.clear();
                return Ok(plan_response(&plan, false));
            }
            if plan.status == PlanStatus::Noop {
                return Ok(plan_response(&plan, false));
            }

            let update_count = plan.prepared_items.len();
            let readback_document = document.clone();
            client.run_commit("Update footprints from libraries", |client| {
                client.update_items_in(document, std::mem::take(&mut plan.prepared_items))
            })?;
            // Every apply verifies a fresh board readback rather than trusting
            // the request payload (#85): target KIID presence, footprint and
            // child `parent` KIIDs, preserved instance state, reset text
            // effects, net-tie groups and pad metadata.
            let readback_footprints = match client
                .get_items_in(readback_document, ObjectType::KotPcbFootprint)
            {
                Ok(footprints) => footprints,
                Err(error) => {
                    return Ok(uncertain_after_commit(
                        &ipc_board_path,
                        format!("the board could not be read back after the commit: {error:#}"),
                    ));
                }
            };
            if plan.changes.iter().any(|change| !change.text_effects.is_empty()) {
                let missing = text_effects_not_held(&readback_footprints, &plan.changes);
                if !missing.is_empty() {
                    return Ok(text_effects_uncertain(&ipc_board_path, &missing));
                }
            }
            if plan
                .changes
                .iter()
                .any(|change| change.changed_domains.contains(&ChangedDomain::NetTies))
            {
                let missing = net_ties_not_held(&readback_footprints, &plan.changes);
                if !missing.is_empty() {
                    return Ok(uncertain_after_commit(
                        &ipc_board_path,
                        format!(
                            "the board read after the commit does not hold the library's \
                             net-tie pad groups on {}",
                            missing.join(", ")
                        ),
                    ));
                }
            }
            if let Err(reason) = verify_post_commit_readback(
                &readback_footprints,
                &mut plan.changes,
                carries_parent_fields(&kicad),
            ) {
                return Ok(uncertain_after_commit(&ipc_board_path, reason));
            }
            plan.coverage.selected.applied = plan.coverage.selected.planned;
            plan.coverage.changed.applied = update_count;
            plan.coverage.unchanged.applied = plan.coverage.unchanged.planned;
            plan.coverage.skipped_unlinked.applied = plan.coverage.skipped_unlinked.planned;
            Ok(plan_response(&plan, true))
        },
    )
    .await?;

    Ok(match result {
        BoardWrite::Ipc(response) => response,
        BoardWrite::File(reason) => preflight_conflict(format!(
            "{} update_footprints_from_library is live-IPC-only and never edits the board \
             file directly. Open the requested board in KiCad and retry.",
            reason.premise()
        )),
        BoardWrite::Refused(result) => {
            let message = result
                .content
                .into_iter()
                .find_map(|content| match content {
                    ToolContent::Text { text } => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| "KiCad refused the footprint library update".to_string());
            preflight_conflict(message)
        }
    })
}

fn preflight_conflict(message: impl Into<String>) -> CallToolResult {
    CallToolResult::json(&json!({
        "status": "conflict",
        "coverage": {
            "transport": "live_kicad_ipc",
            "atomicity": "single_kicad_undo_commit",
            "selected": CountPair::default(),
            "changed": CountPair::default(),
            "unchanged": CountPair::default(),
            "skipped_unlinked": CountPair::default(),
            "conflicts": CountPair { planned: 1, applied: 0 }
        },
        "changes": [],
        "diagnostics": [{
            "code": "preflight_conflict",
            "message": message.into()
        }],
        "undo": null
    }))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "footprint_groups_tests.rs"]
mod footprint_groups_tests;
