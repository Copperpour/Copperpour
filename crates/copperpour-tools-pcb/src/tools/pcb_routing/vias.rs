//! Via placement, query, move and deletion on the live board.

use super::routing_preflight;
use super::routing_zone_refill;
use super::traces::{NEW_COPPER_UNDONE, other_net_refusal, written};
use crate::mcp::error::ToolErrorKind;
use crate::mcp::handler::ToolFailureCapture;
use crate::mcp::protocol::CallToolResult;
use crate::tools::pcb_copper_check::PlannedCopper;
use crate::tools::{
    BoardBinding, ToolContext, get_path, invalid_arg, require_f64, require_str,
    with_bound_board_ipc_classified,
};
use copperpour_ipc::PreflightRefusal;
use copperpour_ipc::proto::kiapi::board::types::BoardLayer;
use serde_json::json;

/// A through via as the copper check tests it, rounded as `build_via` does.
pub(crate) fn planned_via(
    item: &str,
    (x, y): (f64, f64),
    pad_size_mm: f64,
    net: &str,
) -> PlannedCopper {
    let nm = copperpour_ipc::builders::mm_to_nm;
    PlannedCopper::via(
        item.to_string(),
        (nm(x), nm(y)),
        nm(pad_size_mm),
        (BoardLayer::BlFCu, BoardLayer::BlBCu),
        net,
    )
}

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
        let planned = [planned_via("via", (x, y), pad_size, &net_ipc)];
        if let Some(refusal) = other_net_refusal(c, &document, "add_via", &planned)? {
            return Ok(Err(refusal));
        }
        c.add_via_verified_in(document, &net_ipc, x, y, drill, pad_size)
            .map(|write| written("add_via", write, NEW_COPPER_UNDONE))
    });
    let via = match placement {
        Ok(via) => via,
        Err(refusal) => return Ok(refusal),
    };
    Ok(CallToolResult::json(&json!({
        "uuid": via.uuid,
        "net": via.net_name,
        "x": via.position.x,
        "y": via.position.y,
        "drill": via.drill_mm,
        "pad_size": via.pad_size_mm,
        "source": "ipc_readback",
        "zone_refill": routing_zone_refill()
    })))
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
    let outcome = ipc!(ctx, args, |c, document| {
        let checked_move = || {
            if let Some(mut via) = c.find_via_in(document.clone(), &uuid_ipc)? {
                via.position = Some(copperpour_ipc::builders::vec2(x, y));
                let moved = copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via");
                let planned = PlannedCopper::from_message("via".to_string(), &moved)?;
                if let Some(refusal) = other_net_refusal(c, &document, "move_via", &planned)? {
                    return Ok(Err(refusal));
                }
            }
            c.move_via_verified(&board_ipc, &uuid_ipc, x, y).map(Ok)
        };
        match checked_move() {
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
        Ok(Ok(outcome)) => outcome,
        Ok(Err(refusal)) => return Ok(refusal),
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
    let Some(write) = outcome else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed via on the requested board".to_string(),
            },
            "The requested UUID is not a via on the requested board. Nothing was moved.",
        ));
    };
    let undone = "The via was moved back to its previous position and each other item put back on \
         its net in a second commit (KiCad's undo history holds both). Choose a position clear \
         of other nets' copper.";
    let (before, after) = match written("move_via", write, undone) {
        Ok(moved) => moved,
        Err(refusal) => return Ok(refusal),
    };
    Ok(CallToolResult::json(&json!({
        "moved_uuid": after.uuid,
        "net": after.net_name,
        "from": { "x": before.position.x, "y": before.position.y },
        "to": { "x": after.position.x, "y": after.position.y },
        "source": "ipc_readback"
    })))
}

#[cfg(test)]
#[path = "tests/via_tests.rs"]
mod via_tests;
