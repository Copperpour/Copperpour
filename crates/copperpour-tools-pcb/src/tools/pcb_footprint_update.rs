use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::outcome::{self, OutcomeStatus};
use crate::tool;
use crate::tools::library_footprint::carries_parent_fields;
use crate::tools::pcb_board::{BoardWrite, attempt_ipc_write_in};
use crate::tools::{ToolContext, ToolDef};
use anyhow::Result;
use copperpour_ipc::IpcKiCadVersion;
use copperpour_ipc::client::{IpcOutcomeUnknown, KiCadIpcClient};
use copperpour_ipc::proto::kiapi;
use copperpour_sexp::layers::CopperStack;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;

mod apply;
mod library_footprint;
mod normalize;
mod owned_groups;
mod plan;
mod readback;
mod shared;

pub use shared::{ZoneNet, apply_library_fields, zone_net, zone_net_from_settings};

pub use apply::replace_footprint;
pub(in crate::tools) use apply::transform_library_property;
pub(crate) use apply::{mirror_graphic, mirror_pad};
pub use library_footprint::ReplacementFootprint;
pub use normalize::normalized_rule_areas;
#[cfg(test)]
pub(crate) use owned_groups::OwnedGroupReason;
pub(crate) use owned_groups::{owned_group_reasons_by_kiid_in, refuse_owned_groups};

use plan::{
    CountPair, PlanStatus, Reply, UpdateCoverage, UpdateDiagnostic, UpdateFilters, UpdatePlan,
    coverage_json, parse_filters, plan_response, plan_updates, refuse_group_replacements,
    reopen_notes, snapshot_routed_nets,
};
use readback::{uncertain_after_commit, verify_refresh};

#[cfg(test)]
use owned_groups::owned_group_reasons_in;

/// The code of the note a reply carries for footprints it sent with a polygon
/// KiCad holds open until the board is saved and reopened (#949).
pub const REOPEN_FOR_DRC: &str = "lib_footprint_mismatch_until_reopen";

/// That note's message, the same in every tool that sends library
/// footprints: placement, this refresh and the sync's add and replace.
pub fn reopen_for_drc_message(footprints: usize) -> String {
    let subject = if footprints == 1 {
        "The footprint this note names"
    } else {
        "Each footprint this note names"
    };
    format!(
        "{subject} holds a polygon whose last point repeats its first. KiCad keeps it as an \
         open outline until the board is saved and reopened, so the PCB Editor's DRC can \
         report lib_footprint_mismatch for the footprint until then: save the board, reopen \
         it, then run DRC. kicad-cli pcb drc on the saved board is not affected."
    )
}

/// The note for one footprint sent with such a polygon, in the refresh's
/// diagnostic shape, for the replies that build their diagnostics as JSON
/// (placement, `edit_board_footprint_graphic` and `repair_corrupted_footprints`).
pub(crate) fn reopen_for_drc_note(reference: &str) -> serde_json::Value {
    json!({
        "code": REOPEN_FOR_DRC,
        "message": reopen_for_drc_message(1),
        "reference": reference,
    })
}

/// Whether the footprint `item` sent to KiCad holds such a polygon
/// once sent ([`copperpour_ipc::builders::footprint_sends_open_polygon`]).
pub(crate) fn sends_open_polygon(item: &prost_types::Any) -> bool {
    use prost::Message;
    kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
        .is_ok_and(|footprint| copperpour_ipc::builders::footprint_sends_open_polygon(&footprint))
}

pub(crate) fn tool() -> ToolDef {
    tool!(
        "update_footprints_from_library",
        "Plan or atomically apply KiCad's Update Footprints from Library operation to placed \
         footprints on the live board. Defaults to a non-mutating dry run; apply requires its \
         exact plan revision. Preserves placed-instance state and pad nets while refreshing \
         supported library-owned content; field text, fabrication attributes and clearance \
         overrides are kept unless reset_text_content, reset_fabrication_attributes or \
         reset_clearance_overrides is set. Skips a footprint whose library entry can't be \
         resolved, read or carried, or that owns a group, listing each in skipped_footprints, \
         and refreshes the rest; refuses the run if a footprint's groups can't be read from \
         the live board.",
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
    let board_path = crate::tools::get_path(args, "board")?;
    let refused = |result| refused_refresh(result, &board_path, "unresolved", 1);
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);
    let expected_revision = args["expected_plan_revision"].as_str().map(str::to_string);
    if !dry_run && expected_revision.is_none() {
        return Ok(refused(CallToolResult::error_kind(
            ToolErrorKind::InvalidArgument {
                field: "expected_plan_revision".to_string(),
                reason: "required when dry_run is false".to_string(),
            },
            "Apply requires the plan revision returned by a current dry run.",
        )));
    }
    if !board_path.is_file() {
        return Ok(refused(CallToolResult::error_kind(
            ToolErrorKind::file_not_found(&board_path),
            format!("Board file not found: {}", board_path.display()),
        )));
    }
    let filters = match parse_filters(args) {
        Ok(filters) => filters,
        Err(error) => {
            return Ok(refused(crate::tools::invalid_arg(
                &error.field,
                error.reason,
            )));
        }
    };

    let ipc_board_path = board_path.clone();
    let operation = if dry_run {
        "footprint library update dry run"
    } else {
        "footprint library update apply"
    };
    let result = attempt_ipc_write_in(
        ctx,
        &board_path,
        operation,
        // Return Ok for every outcome: `board_gate_refusal` reports each
        // gate refusal as made before any edit.
        move |client, document| {
            let planned = plan_live_refresh(client, &document, &ipc_board_path, &filters);
            let (mut plan, kicad) = match planned {
                Ok(planned) => planned,
                Err(error) => {
                    return Ok(refused_refresh(
                        unready_refusal(&error, "could not read the live board for planning")
                            .unwrap_or_else(|| preflight_conflict(format!("{error:#}"))),
                        &ipc_board_path,
                        "live_editor",
                        1,
                    ))
                }
            };

            if dry_run {
                client.note_settings_reset_in(&document, &plan.prepared_items);
            }
            if dry_run || plan.status == PlanStatus::Conflict {
                return Ok(plan_response(&plan, Reply::Preview, &ipc_board_path));
            }
            if expected_revision.as_deref() != Some(plan.plan_revision.as_str()) {
                plan.status = PlanStatus::Conflict;
                plan.coverage.conflicts.planned += 1;
                plan.diagnostics.push(UpdateDiagnostic {
                    code: "stale_plan_revision".to_string(),
                    message: "The revision does not match the current plan. Rerun dry run and apply its new plan revision."
                        .to_string(),
                    reference: None,
                });
                plan.changes.clear();
                plan.prepared_items.clear();
                return Ok(plan_response(&plan, Reply::Preview, &ipc_board_path));
            }
            let uncertain = |error: &anyhow::Error, started| {
                unverified_refresh(
                    crate::tools::ipc_uncertain_result(&format!("{error:#}")),
                    &ipc_board_path,
                    &plan,
                    started,
                    false,
                    &[],
                )
            };
            if plan.status == PlanStatus::Noop {
                if let Err(error) = client.check_staged_read(operation) {
                    return Ok(uncertain(&error, false));
                }
                return Ok(plan_response(&plan, Reply::NothingToApply, &ipc_board_path));
            }

            let update_count = plan.prepared_items.len();
            let readback_document = document.clone();
            let mut update_started = false;
            let commit = client.run_commit_checked("Update footprints from libraries", |client| {
                update_started = true;
                client.update_items_in(document, plan.prepared_items.clone())
            });
            if let Err(error) = commit {
                if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
                    return Ok(uncertain(&error, update_started));
                }
                return Ok(refused_refresh(
                    with_skips(
                        unready_refusal(&error, "was not applied")
                            .unwrap_or_else(|| preflight_conflict(format!("{error:#}"))),
                        &plan,
                        &plan.coverage,
                    ),
                    &ipc_board_path,
                    "live_editor",
                    update_count + plan.skipped_footprints.len(),
                ));
            }
            let unverified = |result| {
                unverified_refresh(result, &ipc_board_path, &plan, true, true, &[])
            };
            // Every apply verifies a fresh board readback rather than trusting
            // the request payload (#85): target KIID presence, footprint and
            // child `parent` KIIDs, preserved instance state, reset text
            // effects, net-tie groups and pad metadata.
            let readback_footprints = match client
                .get_footprints_verified_in(readback_document)
            {
                Ok(footprints) => footprints,
                Err(error) => {
                    return Ok(unverified(uncertain_after_commit(
                        &ipc_board_path,
                        format!("the board could not be read back after the commit: {error:#}"),
                    )));
                }
            };
            let failures = verify_refresh(
                &readback_footprints,
                &mut plan,
                carries_parent_fields(&kicad),
            );
            if !failures.is_empty() {
                let reason = failures
                    .iter()
                    .map(|(_, reason)| reason.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");
                return Ok(unverified_refresh(
                    uncertain_after_commit(&ipc_board_path, reason),
                    &ipc_board_path,
                    &plan,
                    true,
                    true,
                    &failures,
                ));
            }
            plan.coverage.selected.applied = plan.coverage.selected.planned;
            plan.coverage.changed.applied = update_count;
            plan.coverage.unchanged.applied = plan.coverage.unchanged.planned;
            plan.coverage.skipped_unlinked.applied = plan.coverage.skipped_unlinked.planned;
            plan.coverage.skipped_footprint.applied = plan.coverage.skipped_footprint.planned;
            Ok(plan_response(&plan, Reply::Applied, &ipc_board_path))
        },
    )
    .await?;

    Ok(match result {
        BoardWrite::Ipc(response) => response,
        BoardWrite::File(reason) => {
            let error = ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: reason.premise(),
            };
            refused(gate_refusal(
                format!(
                    "{} update_footprints_from_library is live-IPC-only and never edits the \
                     board file directly. Open the requested board in KiCad and retry.",
                    reason.premise()
                ),
                json!({ "error": error }),
            ))
        }
        BoardWrite::Refused(result) => refused(board_gate_refusal(result)),
    })
}

/// The refusal for what the board gate refused before the update ran. A
/// refusal the gate classified keeps its `error` and `recovery`, except
/// KiCad answering that it cannot take requests yet, which keeps the
/// update's own `plan_blocked` wording. The update sent no edit, so a lost
/// reply to the gate's read stays kindless and reportable without the gate's
/// outcome-unknown recovery, and a rejected read reports no mutation.
fn board_gate_refusal(result: CallToolResult) -> CallToolResult {
    let body = result
        .content
        .into_iter()
        .find_map(|content| match content {
            ToolContent::Text { text } => serde_json::from_str::<serde_json::Value>(&text).ok(),
            _ => None,
        })
        .unwrap_or_default();
    let unready = body["recovery"]["evidence"]["status"]
        .as_str()
        .filter(|status| super::pcb_board::UNREADY_STATUSES.contains(status));
    let reason = body["error"]["reason"].as_str().unwrap_or_default();
    match (body["error"]["kind"].as_str(), unready) {
        (Some("plan_blocked"), Some(status)) => unready_plan_blocked(
            status,
            "could not identify the open board",
            body["recovery"]["evidence"]["message"]
                .as_str()
                .unwrap_or_default(),
        ),
        (Some("ipc_outcome_unknown"), _) => {
            crate::mcp::handler::ToolFailureCapture::ReportDiagnostic.apply_to_current_call();
            let reason = reason.replace(IpcOutcomeUnknown::MUTATION_RETRY_ADVICE, "");
            gate_refusal(
                format!(
                    "KiCad did not return a usable reply to identify the open board. No edits \
                     were sent. {reason}"
                ),
                json!({}),
            )
        }
        (kind, _) => {
            let mut typed: serde_json::Map<_, _> = ["error", "recovery"]
                .into_iter()
                .filter_map(|key| Some((key.to_string(), body.get(key)?.clone())))
                .collect();
            let mut message = body["message"].as_str().unwrap_or_default().to_string();
            // The gate words this for a write; KiCad rejected the read that
            // identifies the board, before the update ran.
            if let (Some("handler_error"), Some(recovery)) = (kind, typed.get_mut("recovery")) {
                message = format!(
                    "KiCad rejected the request that identifies the open board, so the \
                     footprint library update did not run: {reason}"
                );
                recovery["observed"] = json!(
                    "KiCad rejected the read that identifies the open board; no edit was sent."
                );
                recovery["mutation_outcome"] = json!("none");
                recovery["retry_prerequisites"] =
                    json!(["Address the reported KiCad error before retrying."]);
                recovery["next_steps"] = json!([{
                    "actor": "agent",
                    "action": "Address the reported KiCad error, then run the request again."
                }]);
            }
            gate_refusal(message, serde_json::Value::Object(typed))
        }
    }
}

/// KiCad answering one of [`super::pcb_board::UNREADY_STATUSES`] to a request
/// the update made, as `plan_blocked`. KiCad kept no change: a refused
/// planning read came before any edit, and a refused commit was never begun
/// or was dropped (a drop that fails takes the unknown-outcome branch first).
fn unready_refusal(error: &anyhow::Error, what: &str) -> Option<CallToolResult> {
    let status = &copperpour_ipc::client::ApiStatusError::from_error(error)?.code_name;
    super::pcb_board::UNREADY_STATUSES
        .contains(&status.as_str())
        .then(|| unready_plan_blocked(status, what, &format!("{error:#}")))
}

/// The `plan_blocked` refusal for KiCad answering `status` (`AS_BUSY` or
/// `AS_NOT_READY`): the update `what`, because of `reason`.
fn unready_plan_blocked(status: &str, what: &str, reason: &str) -> CallToolResult {
    let (cause, advice) = super::pcb_board::unready(status);
    let mut refusal = copperpour_ipc::PreflightRefusal::check_failed(format!(
        "{cause} ({status}), so the footprint library update {what}: {reason}. {advice}"
    ));
    refusal.kicad_status = Some(status.to_string());
    let error = super::pcb_board::preflight_refusal_kind(
        "update_footprints_from_library",
        &refusal,
        |_, field| field.to_string(),
    );
    let recovery = super::ipc_recovery::for_preflight_refusal(&refusal);
    gate_refusal(
        refusal.reason,
        json!({ "error": error, "recovery": recovery }),
    )
}

/// The preflight conflict for a refusal before the update ran, as an error
/// with `typed` (its `error` and `recovery`, when classified) added.
fn gate_refusal(message: String, typed: serde_json::Value) -> CallToolResult {
    let mut result = outcome::extend(preflight_conflict(message), typed);
    result.is_error = true;
    result
}

fn plan_live_refresh(
    client: &KiCadIpcClient,
    document: &kiapi::common::types::DocumentSpecifier,
    board: &Path,
    filters: &UpdateFilters,
) -> Result<(UpdatePlan, IpcKiCadVersion)> {
    let kicad = client.get_kicad_version()?;
    let footprint_items = client.get_footprints_verified_in(document.clone())?;
    let net_codes = client
        .get_nets_in(document.clone())?
        .into_iter()
        .map(|net| (net.name, net.netcode))
        .collect::<BTreeMap<_, _>>();
    let routed_nets = snapshot_routed_nets(client, document.clone())?;
    let copper = client
        .get_enabled_layers_in(document.clone())?
        .copper_layer_count;
    let stack = CopperStack::new(copper)?;
    let mut plan = plan_updates(
        board,
        &footprint_items,
        stack,
        &net_codes,
        &routed_nets,
        filters,
        &kicad,
    );
    refuse_group_replacements(client, document, &mut plan)?;
    Ok((plan, kicad))
}

fn refused_refresh(
    result: CallToolResult,
    board: &Path,
    source: &str,
    requested: usize,
) -> CallToolResult {
    outcome::attach(
        result,
        outcome::summary(
            OutcomeStatus::Failed,
            board.display().to_string(),
            source,
            requested,
            0,
            requested,
            Some(outcome::retry_whole_request()),
        ),
    )
}

fn unverified_refresh(
    result: CallToolResult,
    board: &Path,
    plan: &UpdatePlan,
    update_started: bool,
    commit_acknowledged: bool,
    failures: &[(usize, String)],
) -> CallToolResult {
    // The skips were never attempted, so they are requested and failed
    // whatever the commit did, as in an applied reply.
    // A no-op with no skips counts as one request, as in plan_response.
    let requested = (plan.changes.len() + plan.skipped_footprints.len()).max(1);
    let failed: std::collections::BTreeSet<_> = failures.iter().map(|(index, _)| *index).collect();
    let mut verified_footprints = Vec::new();
    let mut unverified_footprints = Vec::new();
    if update_started {
        for (index, change) in plan.changes.iter().enumerate() {
            let identity = json!({"reference": change.reference, "kiid": change.kiid});
            if !failures.is_empty() && !failed.contains(&index) {
                verified_footprints.push(identity);
            } else {
                unverified_footprints.push(identity);
            }
        }
    }
    let completed = verified_footprints.len();
    // An acknowledged commit sent the footprints whatever its readback finds,
    // so the reply notes them as an applied refresh does, as the sync does
    // before its readback (#949).
    let reopen: Vec<UpdateDiagnostic> = if commit_acknowledged {
        reopen_notes(plan).collect()
    } else {
        Vec::new()
    };
    // The plan's coverage, with the footprints the readback verified as the
    // changes applied: none when nothing verified.
    let mut coverage = plan.coverage.clone();
    coverage.changed.applied = completed;
    let result = outcome::extend(
        with_skips(result, plan, &coverage),
        json!({
            "plan_revision": plan.plan_revision,
            "update_started": update_started,
            "commit_acknowledged": commit_acknowledged,
            "diagnostics": reopen,
            "verified_footprints": verified_footprints,
            "unverified_footprints": unverified_footprints,
        }),
    );
    outcome::attach(
        result,
        outcome::summary(
            if completed > 0 {
                OutcomeStatus::Partial
            } else {
                OutcomeStatus::Uncertain
            },
            board.display().to_string(),
            "live_editor",
            requested,
            completed,
            requested - completed,
            Some(outcome::inspect_before_retry()),
        ),
    )
}

/// `result` with the plan's `skipped_footprints` and `coverage`, for a reply
/// built after planning without them: a refused or uncertain commit left
/// those footprints out too (#1164). `coverage` is the plan's, with what the
/// reply's caller counted as applied. It replaces the counts of a refusal's
/// placeholder coverage, which keeps only its own `conflicts`: the refusal.
fn with_skips(
    mut result: CallToolResult,
    plan: &UpdatePlan,
    coverage: &UpdateCoverage,
) -> CallToolResult {
    let Some(ToolContent::Text { text }) = result.content.first_mut() else {
        return result;
    };
    let Ok(serde_json::Value::Object(mut body)) = serde_json::from_str::<serde_json::Value>(text)
    else {
        return result;
    };
    body.insert(
        "skipped_footprints".to_string(),
        json!(plan.skipped_footprints),
    );
    let mut planned = coverage_json(coverage);
    if let Some(conflicts) = body
        .get("coverage")
        .and_then(|reply| reply.get("conflicts"))
    {
        planned["conflicts"] = conflicts.clone();
    }
    body.insert("coverage".to_string(), planned);
    if let Ok(serialized) = serde_json::to_string(&body) {
        *text = serialized;
    }
    result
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
            "skipped_footprint": CountPair::default(),
            "conflicts": CountPair { planned: 1, applied: 0 }
        },
        "changes": [],
        "skipped_footprints": [],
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

#[cfg(test)]
#[path = "padstack_tests.rs"]
mod padstack_tests;

#[cfg(test)]
#[path = "rule_area_tests.rs"]
mod rule_area_tests;
