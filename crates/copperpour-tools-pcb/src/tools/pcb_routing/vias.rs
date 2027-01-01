//! Via placement, query, move and deletion on the live board.

use super::routing_preflight;
use super::routing_zone_refill;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::handler::ToolFailureCapture;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{
    BoardBinding, ToolContext, get_path, invalid_arg, require_f64, require_str,
    with_bound_board_ipc_classified,
};
use copperpour_ipc::PreflightRefusal;
use serde_json::json;

pub(super) async fn handle_add_via(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    // Defaults apply only to omitted fields; null and malformed present values
    // must not silently become a different via geometry.
    let mut dimensions = [0.4, 0.8];
    for (field, value) in ["drill", "pad_size"].into_iter().zip(&mut dimensions) {
        if args.get(field).is_some() {
            *value = match require_f64(args, field) {
                Ok(value) => value,
                Err(refusal) => return Ok(refusal),
            };
        }
        if copperpour_ipc::builders::distance(*value).value_nm <= 0 {
            return Ok(invalid_arg(
                field,
                "must be greater than zero after rounding to nanometres",
            ));
        }
    }
    let [drill, pad_size] = dimensions;
    // KiCad compares integer diameters: distinct mm values can round equal.
    if copperpour_ipc::builders::distance(drill).value_nm
        >= copperpour_ipc::builders::distance(pad_size).value_nm
    {
        return Ok(invalid_arg(
            "drill",
            "must be smaller than pad_size after rounding to nanometres",
        ));
    }

    let net_ipc = net_name.clone();
    let placement = ipc!(ctx, args, |c, document| {
        if let Some(refusal) = routing_preflight(c, &document, None, &[("net_name", &net_ipc)])? {
            return Ok(Err(refusal));
        }
        c.add_via_verified_in(document, &net_ipc, x, y, drill, pad_size)
            .map(Ok)
    });
    let placement = match placement {
        Ok(placement) => placement,
        Err(refusal) => return Ok(refusal),
    };
    match placement {
        copperpour_ipc::IpcViaPlacement::Placed(via) => Ok(CallToolResult::json(&json!({
            "uuid": via.uuid,
            "net": via.net_name,
            "x": via.position.x,
            "y": via.position.y,
            "drill": via.drill_mm,
            "pad_size": via.pad_size_mm,
            "source": "ipc_readback",
            "zone_refill": routing_zone_refill()
        }))),
        copperpour_ipc::IpcViaPlacement::NetMismatch {
            requested_net,
            stored,
            removed: true,
        } => Ok(via_net_mismatch_result(
            "add_via",
            &requested_net,
            &stored,
            "The via was removed again; the board holds no via from this call.",
        )),
        copperpour_ipc::IpcViaPlacement::NetMismatch {
            requested_net,
            stored,
            removed: false,
        } => Ok(crate::tools::ipc_uncertain_result(&format!(
            "KiCad stored the new via {} at ({}, {}) on net '{}', not the requested '{}', and \
             removing it again could not be confirmed",
            stored.uuid, stored.position.x, stored.position.y, stored.net_name, requested_net
        ))),
    }
}

/// The refusal for a via KiCad put on a net other than the one requested.
///
/// KiCad gives a via the net of the copper it lands on, so a mismatch means
/// the requested position touches another net's pad or track. The board was
/// returned to its previous state before this is reported, which is what
/// makes `plan_blocked` (nothing applied) the honest kind.
fn via_net_mismatch_result(
    operation: &str,
    requested_net: &str,
    stored: &copperpour_ipc::IpcVia,
    restored: &str,
) -> CallToolResult {
    let reason = format!(
        "at ({}, {}) KiCad stored the via on net '{}', not '{}': the position touches copper of \
         that net",
        stored.position.x, stored.position.y, stored.net_name, requested_net
    );
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons: vec![reason.clone()],
        },
        format!(
            "{operation} refused: {reason}. {restored} Choose a position clear of other nets' copper."
        ),
    )
}

pub(super) async fn handle_query_vias(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let net = match super::optional_str_arg(args, "net_name") {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };
    let vias = match super::query_live_board("query_vias", args, ctx, |c, document| {
        c.get_vias_in(document)
    })
    .await?
    {
        Ok(vias) => vias,
        Err(refusal) => return Ok(refusal),
    };
    let vias: Vec<_> = vias
        .into_iter()
        .filter(|via| net.as_deref().is_none_or(|net| via.net_name == net))
        .map(|via| {
            json!({
                "uuid": via.uuid,
                "net": via.net_name,
                "x": via.position.x,
                "y": via.position.y,
                "drill": via.drill_mm,
                "pad_size": via.pad_size_mm,
                "via_type": via.via_type,
                "start_layer": via.start_layer,
                "end_layer": via.end_layer,
                "locked": via.locked
            })
        })
        .collect();
    let mut body = json!({ "count": vias.len(), "vias": vias });
    crate::tools::board_source::provenance(
        &mut body,
        json!({ "vias": crate::tools::board_source::FROM_IPC }),
        crate::tools::board_source::live_evidence(),
    );
    Ok(CallToolResult::json(&body))
}

pub(super) async fn handle_delete_via(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let board_ipc = board.clone();
    let uuid_ipc = uuid.clone();
    let deleted = ipc!(ctx, args, |c| {
        match c.delete_via_verified(&board_ipc, &uuid_ipc) {
            // A refusal over a failed read of KiCad has a source, and its own
            // answer in `ipc_failure_result`.
            Err(error)
                if error.source().is_none() && PreflightRefusal::from_error(&error).is_some() =>
            {
                Ok(Err(error))
            }
            other => other.map(Ok),
        }
    });
    let deleted = match deleted {
        Ok(deleted) => deleted,
        Err(refusal) => {
            let reasons = vec![refusal.to_string()];
            return Ok(super::super::pcb_via_positions::blocked(
                "delete_via",
                reasons,
            ));
        }
    };
    let Some(via) = deleted else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed via on the requested board".to_string(),
            },
            "The requested UUID is not a via on the requested board. No board item was deleted.",
        ));
    };
    Ok(CallToolResult::json(&json!({
        "deleted_uuid": via.uuid,
        "deleted_type": "via",
        "preimage": {
            "uuid": via.uuid,
            "net": via.net_name,
            "x": via.position.x,
            "y": via.position.y,
            "drill": via.drill_mm,
            "pad_size": via.pad_size_mm,
            "via_type": via.via_type
        },
        "postcondition": "absent_from_via_readback"
    })))
}

pub(super) async fn handle_move_via(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let x = match require_f64(args, "x") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y = match require_f64(args, "y") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let board_ipc = board.clone();
    let uuid_ipc = uuid.clone();
    let outcome = ipc!(ctx, args, |c| {
        match c.move_via_verified(&board_ipc, &uuid_ipc, x, y) {
            // Readback after an acknowledged update names the short command.
            // Transport errors name the full protobuf command instead.
            Err(error)
                if PreflightRefusal::from_error(&error).is_some()
                    || error
                        .downcast_ref::<copperpour_ipc::client::IpcOutcomeUnknown>()
                        .is_some_and(|unknown| unknown.command == "UpdateItems") =>
            {
                Ok(Err(error))
            }
            other => other.map(Ok),
        }
    });
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            return Ok(match copperpour_ipc::IpcFailure::from_error(error) {
                copperpour_ipc::IpcFailure::Preflight(refusal) => {
                    super::super::pcb_via_positions::blocked("move_via", vec![refusal.reason])
                }
                failure => {
                    ToolFailureCapture::ReportUncertain.apply_to_current_call();
                    crate::tools::ipc_failure_result(failure)
                }
            });
        }
    };
    match outcome {
        copperpour_ipc::IpcViaMove::NotFound => Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed via on the requested board".to_string(),
            },
            "The requested UUID is not a via on the requested board. Nothing was moved.",
        )),
        copperpour_ipc::IpcViaMove::Moved { before, after } => Ok(CallToolResult::json(&json!({
            "moved_uuid": after.uuid,
            "net": after.net_name,
            "from": { "x": before.position.x, "y": before.position.y },
            "to": { "x": after.position.x, "y": after.position.y },
            "source": "ipc_readback"
        }))),
        copperpour_ipc::IpcViaMove::NetChanged {
            before,
            moved,
            restored: true,
        } => Ok(via_net_mismatch_result(
            "move_via",
            &before.net_name,
            &moved,
            "The via was moved back to its previous position and net.",
        )),
        copperpour_ipc::IpcViaMove::NetChanged {
            before,
            moved,
            restored: false,
        } => Ok(crate::tools::ipc_uncertain_result(&format!(
            "KiCad stored via {} at ({}, {}) on net '{}' instead of '{}', and moving it back \
             could not be confirmed",
            moved.uuid, moved.position.x, moved.position.y, moved.net_name, before.net_name
        ))),
    }
}

#[cfg(test)]
#[path = "tests/via_tests.rs"]
mod via_tests;
