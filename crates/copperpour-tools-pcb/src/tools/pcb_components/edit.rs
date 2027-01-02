//! Component property, flag, lock, and reference editing (`edit_component`).

use super::placement::typed_failure_result;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{
    BoardBinding, ToolContext, get_path, require_str, with_bound_board_ipc_classified,
};
use serde_json::json;
use std::path::Path;

pub(super) async fn handle_edit_component(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let reference = match require_str(args, "reference") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let kiid = match optional_kiid(args) {
        Ok(kiid) => kiid,
        Err(e) => return Ok(e),
    };
    let new_reference = match &args["new_reference"] {
        serde_json::Value::Null => None,
        serde_json::Value::String(value) => {
            if value.trim().is_empty() {
                return Ok(crate::tools::invalid_arg(
                    "new_reference",
                    "must not be empty",
                ));
            }
            if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Ok(crate::tools::invalid_arg(
                    "new_reference",
                    "must not contain whitespace or control characters",
                ));
            }
            Some(value.clone())
        }
        _ => {
            return Ok(crate::tools::invalid_arg(
                "new_reference",
                "must be a string",
            ));
        }
    };
    let edit = copperpour_ipc::IpcFootprintEdit {
        new_reference,
        value: args["value"].as_str().map(str::to_string),
        dnp: args["dnp"].as_bool(),
        exclude_from_bom: args["exclude_from_bom"].as_bool(),
        exclude_from_pos_files: args["exclude_from_pos_files"].as_bool(),
        locked: args["locked"].as_bool(),
    };
    let live_reference = reference.clone();
    let live_kiid = kiid.clone();
    if edit.is_empty() {
        let lookup = ipc!(ctx, args, edit_failure_result, |c, document| c
            .footprint_state_in(document, &live_reference, live_kiid.as_deref()));
        return Ok(match lookup {
            copperpour_ipc::IpcFootprintLookupOutcome::Found(state) => {
                CallToolResult::json(&edit_component_body(&state, "unchanged", None, None))
            }
            copperpour_ipc::IpcFootprintLookupOutcome::StaleTarget { target, reason } => {
                CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::StaleTarget {
                        target,
                        reason: reason.clone(),
                    },
                    format!("edit_component refused: {reason}. Nothing was written."),
                )
            }
            copperpour_ipc::IpcFootprintLookupOutcome::AmbiguousTarget {
                target,
                candidates,
                reason,
            } => ambiguous_footprint_result(
                target,
                candidates,
                format!("edit_component refused: {reason}. Nothing was written."),
            ),
        });
    }
    let outcome = ipc!(ctx, args, edit_failure_result, |c, document| {
        if let Some(refused) = crate::tools::pcb_footprint_update::refuse_owned_groups(
            c,
            &document,
            "edit_component",
            "edit",
            Some(&[live_reference.as_str()]),
        )? {
            return Ok(Err(refused));
        }
        // A missing or shared reference falls through to the edit, which reports it.
        if edit.locked == Some(false)
            && let copperpour_ipc::IpcFootprintLookupOutcome::Found(state) =
                c.footprint_state_in(document.clone(), &live_reference, live_kiid.as_deref())?
            && let Some(refused) = crate::tools::pcb_item_transform::refuse_unlock_in_locked_group(
                c,
                &document,
                "edit_component",
                &[state.kiid],
            )?
        {
            return Ok(Err(refused));
        }
        c.edit_footprint_in(document, &live_reference, live_kiid.as_deref(), &edit)
            .map(Ok)
    });
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(refused) => return Ok(refused),
    };
    Ok(edit_component_result(outcome, &get_path(args, "board")?))
}

/// The result for a failed `edit_component`. A refusal Copperpour made is typed
/// as the other footprint tools type it. One KiCad explained is `plan_blocked`
/// with nothing applied: it came before the call's one write, or
/// `edit_footprint_in` read the footprint back unchanged after it. Every other
/// failure keeps the shared classification.
fn edit_failure_result(failure: copperpour_ipc::IpcFailure) -> CallToolResult {
    const TOOL: &str = "edit_component";
    let message = match &failure {
        // A status KiCad gave an item or an item request always explains itself.
        copperpour_ipc::IpcFailure::Rejected {
            message,
            status: Some(status),
        } if copperpour_ipc::client::is_explicit_refusal(status) || !status.starts_with("AS_") => {
            message.clone()
        }
        _ => return typed_failure_result(TOOL, "reference", failure),
    };
    let recovery = crate::tools::ipc_recovery::for_refused_footprint_write(
        &failure,
        "KiCad refused the request, and the footprint is unchanged.".to_string(),
        "Address KiCad's reason, or list the board's footprints again.",
        "List the live board's footprints to see whether this one is still there.",
    );
    CallToolResult::error_kind_with_recovery(
        crate::mcp::error::ToolErrorKind::PlanBlocked {
            operation: TOOL.to_string(),
            reasons: vec![message.clone()],
        },
        message,
        recovery,
    )
}

/// Sent with every footprint `edit_component` sent back to KiCad.
pub(super) const WHOLE_FOOTPRINT_WARNING: &str = "Whole-footprint IPC edits can drop symbol-unit mappings \
     on KiCad 10.0–10.0.7. They can also rewrite rule areas inside footprints. Readback verifies \
     neither. See https://github.com/Copperpour/Copperpour/blob/main/docs/TROUBLESHOOTING.md#footprint-unit-metadata-disappears-after-a-live-pcb-edit";

/// The flags `update_pcb_from_schematic` sets from a linked footprint's
/// symbol, as they would undo an edit of them on the board.
fn schematic_owned_flags_changed(
    before: &copperpour_ipc::IpcFootprintState,
    after: &copperpour_ipc::IpcFootprintState,
) -> Vec<&'static str> {
    let mut changed = Vec::new();
    if after.linked_to_schematic {
        if before.dnp != after.dnp {
            changed.push("dnp");
        }
        if before.exclude_from_bom != after.exclude_from_bom {
            changed.push("exclude_from_bom");
        }
        if before.exclude_from_pos_files != after.exclude_from_pos_files {
            changed.push("exclude_from_pos_files");
        }
    }
    changed
}

fn edit_component_state_json(state: &copperpour_ipc::IpcFootprintState) -> serde_json::Value {
    json!({
        "reference": state.reference,
        "value": state.value,
        "dnp": state.dnp,
        "exclude_from_bom": state.exclude_from_bom,
        "exclude_from_pos_files": state.exclude_from_pos_files,
        "locked": state.locked,
    })
}

/// `edit_component`'s answer: the footprint as KiCad holds it, at the top
/// level as the tool always answered, with `before` and the changed
/// properties when it sent an edit.
fn edit_component_body(
    state: &copperpour_ipc::IpcFootprintState,
    status: &str,
    before: Option<&copperpour_ipc::IpcFootprintState>,
    warning: Option<String>,
) -> serde_json::Value {
    let after = edit_component_state_json(state);
    let before_json = before.map(edit_component_state_json);
    let changed: Vec<&str> = match &before_json {
        Some(before_json) => [
            "reference",
            "value",
            "dnp",
            "exclude_from_bom",
            "exclude_from_pos_files",
            "locked",
        ]
        .into_iter()
        .filter(|key| before_json[*key] != after[*key])
        .collect(),
        None => Vec::new(),
    };
    json!({
        "status": status,
        "applied": status == "applied",
        "source": "ipc",
        "kiid": state.kiid,
        "reference": state.reference,
        "value": state.value,
        "footprint": state.footprint,
        "dnp": state.dnp,
        "exclude_from_bom": state.exclude_from_bom,
        "exclude_from_pos_files": state.exclude_from_pos_files,
        "locked": state.locked,
        "linked_to_schematic": state.linked_to_schematic,
        "changed": changed,
        "before": before_json.unwrap_or_else(|| after.clone()),
        "undo": if status == "applied" { json!("one KiCad undo step") } else { serde_json::Value::Null },
        "warning": warning,
    })
}

/// The optional `kiid` that pins one placed footprint, or the
/// `invalid_argument` refusal for one that is not a non-empty string.
pub(in crate::tools) fn optional_kiid(
    args: &serde_json::Value,
) -> Result<Option<String>, CallToolResult> {
    match &args["kiid"] {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(value) => {
            if value.trim().is_empty() {
                return Err(crate::tools::invalid_arg("kiid", "must not be empty"));
            }
            Ok(Some(value.clone()))
        }
        _ => Err(crate::tools::invalid_arg("kiid", "must be a string")),
    }
}

/// `ambiguous_target` for a reference several placed footprints carry,
/// naming their KIIDs so the caller can retry with `kiid`.
pub(super) fn ambiguous_footprint_result(
    target: String,
    candidates: Vec<String>,
    message: String,
) -> CallToolResult {
    CallToolResult::error_kind(
        crate::mcp::error::ToolErrorKind::AmbiguousTarget { target, candidates },
        message,
    )
}

fn edit_component_result(
    outcome: copperpour_ipc::IpcFootprintEditOutcome,
    board: &Path,
) -> CallToolResult {
    use copperpour_ipc::IpcFootprintEditOutcome;
    match outcome {
        IpcFootprintEditOutcome::Unchanged { current } => {
            CallToolResult::json(&edit_component_body(&current, "unchanged", None, None))
        }
        IpcFootprintEditOutcome::Applied { before, after } => {
            let mut warning = WHOLE_FOOTPRINT_WARNING.to_string();
            let owned = schematic_owned_flags_changed(&before, &after);
            if !owned.is_empty() {
                warning.push_str(&format!(
                    " '{}' is linked to a schematic symbol: update_pcb_from_schematic sets {} \
                     from the symbol again. Set the symbol too to keep the change \
                     (edit_schematic_component takes dnp, in_bom and in_pos_files).",
                    after.reference,
                    match owned.split_last() {
                        Some((last, [])) => last.to_string(),
                        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
                        None => String::new(),
                    }
                ));
            }
            CallToolResult::json(&edit_component_body(
                &after,
                "applied",
                Some(&before),
                Some(warning),
            ))
        }
        IpcFootprintEditOutcome::Blocked { reason } => CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::PlanBlocked {
                operation: "edit_component".to_string(),
                reasons: vec![reason.clone()],
            },
            format!("edit_component refused: {reason}. Nothing was written."),
        ),
        IpcFootprintEditOutcome::StaleTarget { target, reason } => CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::StaleTarget {
                target,
                reason: reason.clone(),
            },
            format!("edit_component refused: {reason}. Nothing was written."),
        ),
        IpcFootprintEditOutcome::AmbiguousTarget {
            target,
            candidates,
            reason,
        } => ambiguous_footprint_result(
            target,
            candidates,
            format!("edit_component refused: {reason}. Nothing was written."),
        ),
        IpcFootprintEditOutcome::Uncertain {
            expected,
            observed,
            mismatches,
            reason,
            ..
        } => {
            let detail = json!({
                "expected": edit_component_state_json(&expected),
                "observed": observed.as_ref().map(edit_component_state_json),
                "mismatches": mismatches,
            });
            CallToolResult::error_kind(
                crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
                    operation: "edit_component".to_string(),
                    path: board.display().to_string(),
                    reason: if mismatches.is_empty() {
                        reason.clone()
                    } else {
                        format!("{reason}; {}", mismatches.join("; "))
                    },
                },
                format!(
                    "KiCad may have changed the footprint, but a fresh readback did not prove \
                     the requested result. If it did change, it is one KiCad undo step. Inspect \
                     before retrying. {reason}. Evidence: {detail}"
                ),
            )
        }
    }
}
