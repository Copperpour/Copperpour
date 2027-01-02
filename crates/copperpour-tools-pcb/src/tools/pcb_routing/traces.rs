//! Trace routing: single traces, pad-to-pad, diff pairs, queries, edits and deletion.

use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::CallToolResult;
use crate::tools::{
    BoardBinding, ToolContext, get_path, invalid_arg, require_f64, require_str,
    with_bound_board_ipc_classified,
};
use copperpour_ipc::client::lost_via_teardrops_note;
use copperpour_ipc::types::{IpcCopperWrite, IpcNetChange, IpcTraceModify};
use serde_json::json;

use crate::tools::pcb_copper_check::{self, PlannedCheck, PlannedCopper};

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

/// A pad as the board open in KiCad holds it: its centre in mm and its net,
/// empty for none.
struct LivePad {
    at: (f64, f64),
    net: String,
}

/// A pad's board position and net on the live board, or the tool error naming
/// what is missing from it.
fn get_live_pad(
    c: &copperpour_ipc::client::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    reference: &str,
    pad: &str,
    ref_field: &str,
    pad_field: &str,
) -> anyhow::Result<Result<LivePad, CallToolResult>> {
    let Some(pads) = c.get_footprint_pads_in(document.clone(), reference)? else {
        return Ok(Err(invalid_routing_endpoint(
            ref_field,
            format!("Footprint '{reference}' not found on the board open in KiCad"),
        )));
    };
    Ok(pads
        .iter()
        .find(|p| p.number == pad)
        .map(|p| LivePad {
            at: (p.x, p.y),
            net: p.net.clone(),
        })
        .ok_or_else(|| {
            invalid_routing_endpoint(pad_field, format!("Pad '{pad}' not found on '{reference}'"))
        }))
}

pub(super) async fn handle_route_trace(
    args: &serde_json::Value,
    ctx: &ToolContext,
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
        let planned = [planned_track(
            "track",
            (x1, y1, x2, y2),
            width,
            &layer_ipc,
            &net_ipc,
        )];
        if let Some(refusal) = other_net_refusal(c, &document, "route_trace", &planned)? {
            return Ok(Err(refusal));
        }
        c.add_tracks_in(document, &net_ipc, &layer_ipc, width, &[(x1, y1, x2, y2)])
            .map(|write| written("route_trace", write, NEW_COPPER_UNDONE))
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
    ctx: &ToolContext,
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
    let requested_board = get_path(args, "board")?;
    let (net_ipc, layer_ipc) = (net_name.clone(), layer.clone());
    let ends = [(ref1.clone(), pad1.clone()), (ref2.clone(), pad2.clone())];
    let outcome = with_bound_board_ipc_classified(ctx, &requested_board, move |c, document| {
        if let Some(refusal) =
            routing_preflight(c, &document, Some(&layer_ipc), &[("net_name", &net_ipc)])?
        {
            return Ok(Err(refusal));
        }
        let [(ref1, pad1), (ref2, pad2)] = &ends;
        let LivePad {
            at: from,
            net: from_net,
        } = match get_live_pad(c, &document, ref1, pad1, "ref1", "pad1")? {
            Ok(pad) => pad,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let LivePad {
            at: to,
            net: to_net,
        } = match get_live_pad(c, &document, ref2, pad2, "ref2", "pad2")? {
            Ok(pad) => pad,
            Err(refusal) => return Ok(Err(refusal)),
        };
        // The track joins the pads at both ends whatever layer it is on, so
        // each must be on the route's net: the copper check sees a pad only
        // on a layer that holds its copper (#1711).
        let off_net: Vec<String> = [(ref1, pad1, &from_net), (ref2, pad2, &to_net)]
            .into_iter()
            .filter(|(_, _, net)| **net != *net_ipc || net.is_empty())
            .map(|(reference, pad, net)| {
                if net.is_empty() {
                    format!("{reference} pad {pad} has no net")
                } else {
                    format!("{reference} pad {pad} is on {net}, not {net_ipc}")
                }
            })
            .collect();
        if !off_net.is_empty() {
            return Ok(Err(end_pads_refused(off_net)));
        }
        // Every path is tested in one check, which reads the board once, and
        // before anything is written (#1711).
        let paths = PadToPadPath::between(from, to);
        let planned: Vec<PlannedCopper> = paths
            .iter()
            .flat_map(|path| path.planned(&net_ipc, &layer_ipc, width))
            .collect();
        let check = match run_check(c, &document, "route_pad_to_pad", &planned)? {
            Ok(check) => check,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let mut checks: Vec<PlannedCheck> = paths
            .iter()
            .map(|path| check.of_items(|item| path.owns(item)))
            .collect();
        let Some(clear) = checks.iter().position(|check| !check.has_conflicts()) else {
            return Ok(Err(copper_conflicts_refused(&ends, &paths, &checks)));
        };
        let write = c.add_tracks_in(
            document,
            &net_ipc,
            &layer_ipc,
            width,
            &paths[clear].segments,
        )?;
        if let Err(refusal) = written("route_pad_to_pad", write, NEW_COPPER_UNDONE) {
            return Ok(Err(refusal));
        }
        Ok(Ok((
            from,
            to,
            paths[clear].name,
            checks.swap_remove(clear).report(),
        )))
    })
    .await?;
    let ((x1, y1), (x2, y2), path, copper_check) = match outcome {
        Ok(BoardBinding::Bound(Ok(routed))) => routed,
        Ok(BoardBinding::Bound(Err(refusal))) => return Ok(refusal),
        Ok(BoardBinding::Unserved { absence, message }) => {
            return Ok(crate::tools::ipc_unserved_result(absence, &message));
        }
        Err(failure) => return Ok(crate::tools::ipc_failure_result(failure)),
    };

    Ok(CallToolResult::json(&json!({
        "routed": true,
        "net": net_name, "layer": layer, "width": width,
        "from": { "ref": ref1, "pad": pad1, "x": x1, "y": y1 },
        "to":   { "ref": ref2, "pad": pad2, "x": x2, "y": y2 },
        "path": path,
        "copper_check": copper_check,
        "source": "ipc",
        "zone_refill": routing_zone_refill()
    })))
}

/// One way `route_pad_to_pad` can draw its track between two pad centres:
/// its name in the answer and its segments `(x1, y1, x2, y2)` in mm.
struct PadToPadPath {
    name: &'static str,
    segments: Vec<(f64, f64, f64, f64)>,
}

impl PadToPadPath {
    /// The paths in the order they are tried: one straight segment when the
    /// pads line up within 0.01 mm, else the L drawn horizontal first, then
    /// the L drawn vertical first.
    fn between((x1, y1): (f64, f64), (x2, y2): (f64, f64)) -> Vec<Self> {
        if (x1 - x2).abs() < 0.01 || (y1 - y2).abs() < 0.01 {
            return vec![Self {
                name: "straight",
                segments: vec![(x1, y1, x2, y2)],
            }];
        }
        vec![
            Self {
                name: "horizontal_first",
                segments: vec![(x1, y1, x2, y1), (x2, y1, x2, y2)],
            },
            Self {
                name: "vertical_first",
                segments: vec![(x1, y1, x1, y2), (x1, y2, x2, y2)],
            },
        ]
    }

    /// The path in words, for a refusal.
    fn label(&self) -> &'static str {
        match self.name {
            "straight" => "the straight track",
            "horizontal_first" => "the L drawn horizontal first",
            _ => "the L drawn vertical first",
        }
    }

    /// Whether the copper check's `item` is one of this path's segments,
    /// which it names `horizontal_first[1]`, say.
    fn owns(&self, item: &str) -> bool {
        item.strip_prefix(self.name)
            .is_some_and(|index| index.starts_with('['))
    }

    /// Its segments as the copper check tests them.
    fn planned<'a>(
        &'a self,
        net: &'a str,
        layer: &'a str,
        width_mm: f64,
    ) -> impl Iterator<Item = PlannedCopper> + 'a {
        self.segments
            .iter()
            .enumerate()
            .map(move |(index, &segment)| {
                let item = format!("{}[{index}]", self.name);
                planned_track(&item, segment, width_mm, layer, net)
            })
    }
}

/// An end pad is not on the route's net. Nothing was sent to KiCad but reads.
fn end_pads_refused(reasons: Vec<String>) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: "route_pad_to_pad".to_string(),
            reasons: reasons.clone(),
        },
        format!(
            "route_pad_to_pad refused: {}. Nothing was written. A track between two pads joins \
             their nets: route between pads of net_name, or give the pad its net first.",
            reasons.join("; ")
        ),
    )
}

/// Check `planned` against the live board. A check that cannot complete is
/// `plan_blocked`, as `apply_copper`'s; KiCad turning a read away as busy
/// keeps its retry guidance.
fn run_check(
    c: &copperpour_ipc::client::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    operation: &str,
    planned: &[PlannedCopper],
) -> anyhow::Result<Result<PlannedCheck, CallToolResult>> {
    let nothing_removed = std::collections::HashSet::new();
    match pcb_copper_check::check_planned(c, document.clone(), planned, &nothing_removed) {
        Ok(check) => Ok(Ok(check)),
        Err(error) => match error.downcast_ref::<copperpour_ipc::PreflightRefusal>() {
            Some(refusal) => {
                let kind = crate::tools::pcb_board::preflight_refusal_kind(
                    operation,
                    refusal,
                    |_, name| name.to_string(),
                );
                let what = match operation {
                    "add_via" | "move_via" => "via",
                    "plan_bga_fanout" => "fanout",
                    _ => "track",
                };
                Ok(Err(crate::tools::pcb_board::preflight_refusal_result(
                    what,
                    refusal,
                    Some(kind),
                )))
            }
            None => Err(error),
        },
    }
}

/// A track as the copper check tests it: what KiCad is sent, rounded to the
/// nanometre as `build_track` rounds it.
pub(crate) fn planned_track(
    item: &str,
    (x1, y1, x2, y2): (f64, f64, f64, f64),
    width_mm: f64,
    layer: &str,
    net: &str,
) -> PlannedCopper {
    let nm = copperpour_ipc::builders::mm_to_nm;
    PlannedCopper::track(
        item.to_string(),
        (nm(x1), nm(y1)),
        (nm(x2), nm(y2)),
        nm(width_mm),
        copperpour_ipc::builders::layer_from_name(layer),
        net,
    )
}

/// The refusal for `planned` copper that touches copper of another net or a pad
/// with no net, `None` when it touches none. A via, track or arc with no net is
/// not refused: new copper may join it. Nothing was sent to KiCad but reads
/// (#2154, #2197, #2210).
pub(crate) fn other_net_refusal(
    c: &copperpour_ipc::client::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    operation: &str,
    planned: &[PlannedCopper],
) -> anyhow::Result<Option<CallToolResult>> {
    let check = match run_check(c, document, operation, planned)? {
        Ok(check) => check.between_nets(),
        Err(refusal) => return Ok(Some(refusal)),
    };
    if !check.has_conflicts() {
        return Ok(None);
    }
    let mut message = format!(
        "{operation} refused: {}. Nothing was written. Copper of two nets that touch is one \
         short, and KiCad can hide it by moving one of them to the other's net. Keep clear of \
         that copper, or remove it first.",
        listed_reasons(&check.conflict_reasons())
    );
    if check.touches_no_net() {
        message.push_str(
            " A pad with no net is shorted too: to connect it, give it the new copper's net \
             first with set_pad_net, or write the copper with apply_copper and \
             allow_copper_conflicts: true, which leaves the short until the pad has that net.",
        );
    }
    Ok(Some(conflicts_result(operation, message, &check)))
}

/// The `plan_blocked` answer for `check`'s conflicts.
pub(crate) fn conflicts_result(
    operation: &str,
    message: String,
    check: &PlannedCheck,
) -> CallToolResult {
    let body = json!({
        "message": message,
        "error": ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons: check.conflict_reasons(),
        },
        "copper_check": check.report(),
    });
    CallToolResult {
        content: vec![crate::mcp::protocol::ToolContent::Text {
            text: body.to_string(),
        }],
        is_error: true,
    }
}

/// How many conflicts a refusal's message lists; its `reasons` hold all.
const LISTED_CONFLICTS: usize = 20;

/// The first [`LISTED_CONFLICTS`] of `reasons`, and how many more.
pub(crate) fn listed_reasons(reasons: &[String]) -> String {
    let shown = &reasons[..reasons.len().min(LISTED_CONFLICTS)];
    let mut listed = shown.join("; ");
    if reasons.len() > shown.len() {
        listed.push_str(&format!("; and {} more", reasons.len() - shown.len()));
    }
    listed
}

/// Every path touches copper of another net or a pad with no net. Nothing
/// was sent to KiCad but reads. The reasons are the first path's, the one
/// `route_pad_to_pad` draws when it can; the message counts the others'.
fn copper_conflicts_refused(
    ends: &[(String, String); 2],
    paths: &[PadToPadPath],
    checks: &[PlannedCheck],
) -> CallToolResult {
    let [(ref1, pad1), (ref2, pad2)] = ends;
    let mut listed = listed_reasons(&checks[0].conflict_reasons());
    for (path, check) in paths.iter().zip(checks).skip(1) {
        let count = check.conflict_count();
        listed.push_str(&format!(
            "; {} has {count} conflict{} too",
            path.label(),
            if count == 1 { "" } else { "s" }
        ));
    }
    let message = format!(
        "route_pad_to_pad refused: {} from {ref1} pad {pad1} to {ref2} pad {pad2} would touch \
         copper of another net or a pad with no net: {listed}. Nothing was written. Copper of \
         two nets that touch is one short, and a track on a pad with no net makes a connection \
         the netlist does not have. Check both pads' nets, or draw a path clear of that copper \
         with route_trace.",
        paths[0].label(),
    );
    conflicts_result("route_pad_to_pad", message, &checks[0])
}

pub(super) async fn handle_delete_trace(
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
    ctx: &ToolContext,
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
    ctx: &ToolContext,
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
        IpcTraceModify::NetChanged {
            changes,
            lost_teardrops,
        } => net_change_result(
            "modify_trace",
            &changes,
            &lost_teardrops,
            "The segment and each item were put back as they were in a second commit (KiCad's \
             undo history holds both). Move the segment clear of other nets' copper, or give it \
             the net of the copper it joins.",
        ),
    })
}

/// What `write` put on the board, or [`net_change_result`]'s refusal.
pub(crate) fn written<T>(
    operation: &str,
    write: IpcCopperWrite<T>,
    undone: &str,
) -> Result<T, CallToolResult> {
    match write {
        IpcCopperWrite::Written(items) => Ok(items),
        IpcCopperWrite::NetChanged {
            changes,
            lost_teardrops,
        } => Err(net_change_result(
            operation,
            &changes,
            &lost_teardrops,
            undone,
        )),
    }
}

/// How a tool that creates copper undid its write, for [`written`].
pub(crate) const NEW_COPPER_UNDONE: &str = "Everything this call created was removed again and \
     each other item put back on its net in a second commit (KiCad's undo history holds both), so \
     the board holds nothing from this call. Keep the new copper clear of other nets' copper.";

/// The refusal for a write after which KiCad stored copper on another net.
///
/// KiCad gives connected copper the net of the pads it reaches, so a change
/// means what was written joins copper of another net, or was asked for a net
/// its run's pads do not have. The write was undone and every changed item
/// put back before this is reported, as `undone` says, which is what makes
/// `plan_blocked` (nothing applied) the honest kind.
fn net_change_result(
    operation: &str,
    changes: &[IpcNetChange],
    lost_teardrops: &[String],
    undone: &str,
) -> CallToolResult {
    let mut reasons: Vec<String> = changes.iter().map(IpcNetChange::describe).collect();
    let mut message = format!(
        "{operation} refused: KiCad stored {} item(s) on another net ({}). On commit KiCad \
         gives connected copper the net of the pads it reaches. {undone}",
        changes.len(),
        reasons.join("; ")
    );
    if !lost_teardrops.is_empty() {
        let note = lost_via_teardrops_note(lost_teardrops);
        message = format!("{message} Not as it was: {note}.");
        reasons.push(note);
    }
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.to_string(),
            reasons,
        },
        message,
    )
}

pub(super) async fn handle_route_diff_pair(
    args: &serde_json::Value,
    ctx: &ToolContext,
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
                (x1 + perp_x, y1 + perp_y, x2 + perp_x, y2 + perp_y),
            ),
            (
                &nn_ipc,
                (x1 - perp_x, y1 - perp_y, x2 - perp_x, y2 - perp_y),
            ),
        ];
        let planned =
            sides.map(|(net, segment)| planned_track("track", segment, width, &layer_ipc, net));
        if let Some(refusal) = other_net_refusal(c, &document, "route_differential_pair", &planned)?
        {
            return Ok(Err(refusal));
        }
        let mut items = Vec::with_capacity(sides.len());
        for (net, (x1, y1, x2, y2)) in sides {
            let code = c.resolve_net_code_in(document.clone(), net)?;
            let track =
                copperpour_ipc::builders::build_track(net, code, &layer_ipc, width, x1, y1, x2, y2);
            items.push(copperpour_ipc::builders::pack_any(
                &track,
                "kiapi.board.types.Track",
            ));
        }
        // KiCad keeps the items of a CreateItems it accepts even when it
        // refuses others (`handleCreateUpdateItemsInternal` in
        // `pcbnew/api/api_handler_pcb.cpp`), so both sides go in one inside one
        // commit: a refused side drops the commit, and a pair is one undo step.
        c.create_copper_in(document, "Route differential pair", items)
            .map(|write| written("route_differential_pair", write, NEW_COPPER_UNDONE))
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

#[cfg(test)]
#[path = "tests/route_pad_to_pad_copper_tests.rs"]
mod route_pad_to_pad_copper_tests;
