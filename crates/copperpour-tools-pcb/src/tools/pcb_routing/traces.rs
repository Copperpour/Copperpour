//! Trace routing: single traces, pad-to-pad, diff pairs, queries, edits and deletion.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{
    BoardBinding, ToolContext, get_path, invalid_arg, require_f64, require_str,
    with_bound_board_ipc_classified,
};
use copperpour_ipc::types::{IpcNetChange, IpcTraceModify};
use serde_json::json;

use super::routing_dimension;
use super::routing_preflight;
use super::routing_zone_refill;

fn invalid_routing_endpoint(field: &str, message: String) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::InvalidArgument {
            field: field.to_string(),
            reason: message.clone(),
        },
        message,
    )
}

/// A pad's board position on the live board, or the tool error naming what
/// is missing from it.
fn get_live_pad(
    c: &copperpour_ipc::client::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    reference: &str,
    pad: &str,
    ref_field: &str,
    pad_field: &str,
) -> anyhow::Result<Result<(f64, f64), CallToolResult>> {
    let Some(pads) = c.get_footprint_pads_in(document.clone(), reference)? else {
        return Ok(Err(invalid_routing_endpoint(
            ref_field,
            format!("Footprint '{reference}' not found on the board open in KiCad"),
        )));
    };
    Ok(pads
        .iter()
        .find(|p| p.number == pad)
        .map(|p| (p.x, p.y))
        .ok_or_else(|| {
            invalid_routing_endpoint(pad_field, format!("Pad '{pad}' not found on '{reference}'"))
        }))
}

pub(super) async fn handle_route_trace(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match crate::tools::pcb_board::copper_layer_arg(args, None) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.25) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let net_ipc = net_name.clone();
    let layer_ipc = layer.clone();
    let routed = ipc!(ctx, args, |c, document| {
        if let Some(refusal) =
            routing_preflight(c, &document, Some(&layer_ipc), &[("net_name", &net_ipc)])?
        {
            return Ok(Err(refusal));
        }
        c.add_tracks_in(document, &net_ipc, &layer_ipc, width, &[(x1, y1, x2, y2)])?;
        Ok(Ok(()))
    });
    if let Err(refusal) = routed {
        return Ok(refusal);
    }
    Ok(CallToolResult::json(&json!({
        "net": net_name, "layer": layer, "width": width,
        "from": { "x": x1, "y": y1 }, "to": { "x": x2, "y": y2 },
        "zone_refill": routing_zone_refill()
    })))
}

pub(super) async fn handle_route_pad_to_pad(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let ref1 = match require_str(args, "ref1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pad1 = match require_str(args, "pad1") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let ref2 = match require_str(args, "ref2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let pad2 = match require_str(args, "pad2") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match crate::tools::pcb_board::copper_layer_arg(args, Some("F.Cu")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.25) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    // Both pads come from the board open in KiCad, the one the tracks are
    // written to. The saved file lags any unsaved move, including
    // move_component's own, and routing to it left a dangling track (#700).
    let (net_ipc, layer_ipc) = (net_name.clone(), layer.clone());
    let ends = [(ref1.clone(), pad1.clone()), (ref2.clone(), pad2.clone())];
    let routed = ipc!(ctx, args, |c, document| {
        if let Some(refusal) =
            routing_preflight(c, &document, Some(&layer_ipc), &[("net_name", &net_ipc)])?
        {
            return Ok(Err(refusal));
        }
        let [(ref1, pad1), (ref2, pad2)] = &ends;
        let (x1, y1) = match get_live_pad(c, &document, ref1, pad1, "ref1", "pad1")? {
            Ok(at) => at,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let (x2, y2) = match get_live_pad(c, &document, ref2, pad2, "ref2", "pad2")? {
            Ok(at) => at,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let segments: &[_] = if (x1 - x2).abs() < 0.01 || (y1 - y2).abs() < 0.01 {
            // Already axis-aligned: single segment
            &[(x1, y1, x2, y2)]
        } else {
            // L-bend: horizontal then vertical
            &[(x1, y1, x2, y1), (x2, y1, x2, y2)]
        };
        c.add_tracks_in(document, &net_ipc, &layer_ipc, width, segments)?;
        Ok(Ok(((x1, y1), (x2, y2))))
    });
    let ((x1, y1), (x2, y2)) = match routed {
        Ok(ends) => ends,
        Err(refusal) => return Ok(refusal),
    };

    Ok(CallToolResult::json(&json!({
        "routed": true,
        "net": net_name, "layer": layer, "width": width,
        "from": { "ref": ref1, "pad": pad1, "x": x1, "y": y1 },
        "to":   { "ref": ref2, "pad": pad2, "x": x2, "y": y2 },
        "source": "ipc",
        "zone_refill": routing_zone_refill()
    })))
}

pub(super) async fn handle_delete_trace(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let board = get_path(args, "board")?;
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };

    let board_ipc = board.clone();
    let uuid_ipc = uuid.clone();
    let deleted = match with_bound_board_ipc_classified(ctx, &board, move |client, _| {
        client.delete_trace_segment_verified(&board_ipc, &uuid_ipc)
    })
    .await?
    {
        Ok(BoardBinding::Bound(deleted)) => deleted,
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(error) => return Ok(crate::tools::ipc_failure_result(error)),
    };

    let Some(trace) = deleted else {
        return Ok(CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed trace segment on the requested board"
                    .to_string(),
            },
            "The requested UUID is not a trace segment on the requested board. No board item was deleted.",
        ));
    };

    Ok(CallToolResult::json(&json!({
        "deleted_uuid": trace.uuid,
        "deleted_type": "trace_segment",
        "preimage": {
            "uuid": trace.uuid,
            "net": trace.net_name,
            "layer": trace.layer,
            "width": trace.width,
            "from": { "x": trace.start.x, "y": trace.start.y },
            "to": { "x": trace.end.x, "y": trace.end.y }
        },
        "postcondition": "absent_from_trace_readback",
        "zone_refill": routing_zone_refill()
    })))
}

pub(super) async fn handle_query_traces(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let net = match super::optional_str_arg(args, "net_name") {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };
    let layer = match super::optional_str_arg(args, "layer") {
        Ok(value) => value,
        Err(refusal) => return Ok(refusal),
    };

    let tracks = match super::query_live_board("query_traces", args, ctx, move |c, document| {
        c.get_tracks_in(document, net.as_deref(), layer.as_deref())
    })
    .await?
    {
        Ok(tracks) => tracks,
        Err(refusal) => return Ok(refusal),
    };

    let items: Vec<serde_json::Value> = tracks
        .iter()
        .map(|t| {
            json!({
                "uuid": t.uuid,
                "net": t.net_name, "layer": t.layer, "width": t.width,
                "x1": t.start.x, "y1": t.start.y,
                "x2": t.end.x,   "y2": t.end.y
            })
        })
        .collect();

    let mut body = json!({ "count": items.len(), "traces": items });
    crate::tools::board_source::provenance(
        &mut body,
        json!({ "traces": crate::tools::board_source::FROM_IPC }),
        crate::tools::board_source::live_evidence(),
    );
    Ok(CallToolResult::json(&body))
}

pub(super) async fn handle_modify_trace(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let uuid = match require_str(args, "uuid") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let net_name = match require_str(args, "net_name") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let layer = match crate::tools::pcb_board::copper_layer_arg(args, None) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.25) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };

    let board = get_path(args, "board")?;
    let (uuid_ipc, net_ipc, layer_ipc) = (uuid.clone(), net_name.clone(), layer.clone());
    let outcome = match with_bound_board_ipc_classified(ctx, &board, move |client, document| {
        let edit = copperpour_ipc::types::IpcTrackEdit {
            net_name: &net_ipc,
            layer: &layer_ipc,
            width,
            start: copperpour_ipc::types::IpcVector2 { x: x1, y: y1 },
            end: copperpour_ipc::types::IpcVector2 { x: x2, y: y2 },
        };
        client.modify_trace_segment_verified(document, &uuid_ipc, &edit)
    })
    .await?
    {
        Ok(BoardBinding::Bound(outcome)) => outcome,
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
    };
    let unchanged = "The board is unchanged.";
    Ok(match outcome {
        IpcTraceModify::Modified => CallToolResult::json(&json!({
            "modified_uuid": uuid,
            "net": net_name, "layer": layer, "width": width,
            "from": { "x": x1, "y": y1 }, "to": { "x": x2, "y": y2 },
            "zone_refill": routing_zone_refill()
        })),
        IpcTraceModify::NotFound => CallToolResult::error_kind(
            ToolErrorKind::StaleTarget {
                target: uuid,
                reason: "the UUID is not an observed trace segment on the requested board"
                    .to_string(),
            },
            format!(
                "The requested UUID is not a trace segment on the requested board. {unchanged}"
            ),
        ),
        IpcTraceModify::LayerNotOnBoard { copper } => invalid_arg(
            "layer",
            format!(
                "the board has no copper layer '{layer}'; it has {}. {unchanged}",
                copper.join(", ")
            ),
        ),
        IpcTraceModify::UnknownNet => invalid_arg(
            "net_name",
            format!("the board has no net '{net_name}'. {unchanged}"),
        ),
        // A live edit, not a file one: the saved board was never touched.
        IpcTraceModify::Unproven(reason) => crate::tools::ipc_uncertain_result(&format!(
            "KiCad committed the modify_trace update, but {reason}"
        )),
        IpcTraceModify::NetChanged { changes } => trace_net_change_result(&uuid, &changes),
    })
}

/// The refusal for an edit after which KiCad stored copper on another net.
///
/// KiCad gives connected copper the net of the pads it reaches, so a change
/// means the segment, where it was asked to go, joins copper of another net,
/// or was asked for a net its run's pads do not have. The segment and every
/// changed item were put back before this is reported, which is what makes
/// `plan_blocked` (nothing applied) the honest kind.
fn trace_net_change_result(uuid: &str, changes: &[IpcNetChange]) -> CallToolResult {
    let reasons: Vec<String> = changes.iter().map(|change| change.describe(uuid)).collect();
    let message = format!(
        "modify_trace refused: KiCad stored {} item(s) on another net ({}). On commit KiCad \
         gives connected copper the net of the pads it reaches. The segment and each item \
         were put back as they were in a second commit (KiCad's undo history holds both). \
         Move the segment clear of other nets' copper, or give it the net of the copper it \
         joins.",
        changes.len(),
        reasons.join("; ")
    );
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "modify_trace".to_string(),
            reasons,
        },
        message,
    )
}

pub(super) async fn handle_route_diff_pair(
    args: &serde_json::Value,
    ctx: &ToolContext<impl crate::tools::ContextFlavor>,
) -> anyhow::Result<CallToolResult> {
    let net_pos = match require_str(args, "net_pos") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    let net_neg = match require_str(args, "net_neg") {
        Ok(v) => v.to_string(),
        Err(e) => return Ok(e),
    };
    if net_neg == net_pos {
        return Ok(invalid_arg(
            "net_neg",
            format!("must differ from net_pos ('{net_pos}'). The board is unchanged."),
        ));
    }
    let layer = match crate::tools::pcb_board::copper_layer_arg(args, Some("F.Cu")) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x1 = match require_f64(args, "x1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y1 = match require_f64(args, "y1") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let x2 = match require_f64(args, "x2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let y2 = match require_f64(args, "y2") {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let width = match routing_dimension(args, "width", 0.1) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let gap = match routing_dimension(args, "gap", 0.1) {
        Ok(v) => v,
        Err(e) => return Ok(e),
    };
    let offset = (gap + width) / 2.0;

    // Route two parallel traces offset perpendicular to the direction
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len = (dx * dx + dy * dy).sqrt().max(1e-9);
    let perp_x = -dy / len * offset;
    let perp_y = dx / len * offset;

    let board = get_path(args, "board")?;
    let np_ipc = net_pos.clone();
    let nn_ipc = net_neg.clone();
    let layer_ipc = layer.clone();
    let outcome = with_bound_board_ipc_classified(ctx, &board, move |c, document| {
        // Both nets must exist before either side is created.
        if let Some(refusal) = routing_preflight(
            c,
            &document,
            Some(&layer_ipc),
            &[("net_pos", &np_ipc), ("net_neg", &nn_ipc)],
        )? {
            return Ok(Err(refusal));
        }
        let sides = [
            (
                &np_ipc,
                c.resolve_net_code_in(document.clone(), &np_ipc)?,
                (x1 + perp_x, y1 + perp_y, x2 + perp_x, y2 + perp_y),
            ),
            (
                &nn_ipc,
                c.resolve_net_code_in(document.clone(), &nn_ipc)?,
                (x1 - perp_x, y1 - perp_y, x2 - perp_x, y2 - perp_y),
            ),
        ];
        let items = sides
            .into_iter()
            .map(|(net, code, (x1, y1, x2, y2))| {
                let track = copperpour_ipc::builders::build_track(
                    net, code, &layer_ipc, width, x1, y1, x2, y2,
                );
                copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track")
            })
            .collect();
        // KiCad keeps the items of a CreateItems it accepts even when it
        // refuses others (`handleCreateUpdateItemsInternal` in
        // `pcbnew/api/api_handler_pcb.cpp`), so both sides go in one inside one
        // commit: a refused side drops the commit, and a pair is one undo step.
        c.run_commit("Route differential pair", |c| {
            c.create_items_in(document, items)
        })?;
        Ok(Ok(()))
    })
    .await?;
    let routed = match outcome {
        Ok(BoardBinding::Bound(routed)) => routed,
        Ok(BoardBinding::Unserved { message, .. }) => {
            let refusal =
                format!("KiCAD must be running with the board loaded (IPC error: {message})");
            return Ok(CallToolResult::error_kind(
                ToolErrorKind::EditorUnavailable {
                    editor: "pcb".to_string(),
                    reason: message,
                },
                refusal,
            ));
        }
        // A commit whose drop KiCad did not confirm is ipc_outcome_unknown.
        Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
    };
    if let Err(refusal) = routed {
        return Ok(refusal);
    }

    Ok(CallToolResult::json(&json!({
        "net_pos": net_pos, "net_neg": net_neg,
        "layer": layer, "width": width, "gap": gap,
        "zone_refill": routing_zone_refill()
    })))
}

#[cfg(test)]
#[path = "tests/delete_trace_tests.rs"]
mod delete_trace_tests;

#[cfg(test)]
use super::EXPECTED_ROUTING_REFILL_REMEDY;

#[cfg(test)]
#[path = "tests/route_pad_to_pad_tests.rs"]
pub(super) mod route_pad_to_pad_tests;
