//! Delete existing routing (tracks, arcs and vias) in one revision-bound live
//! commit, returning what was deleted, per net, and a plan that recreates it
//! with `apply_copper`. Together with `set_routing_lock` and the Specctra
//! round trip it re-routes named nets: delete their copper, lock the rest,
//! export, route, compare the plan's per-net figures with these, then apply
//! the session or put the old copper back.

use super::pcb_copper_apply::is_arc;
use super::pcb_routing_items::{
    Item, Picked, Refusal, Selected, Selection, blocked, board_snapshot, parse_mode, parse_picked,
    read_first, read_inside, revision, select_ungenerated, selection_properties, serve, stale,
};
use super::pcb_via_positions::uncertain;
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tool;
use crate::tools::{
    BoardAccess, BoundedList, ToolContext, ToolDef, invalid_arg, opt_bool_flag, response_limit,
};
use copperpour_ipc::builders::{layer_name, nm_to_mm};
use copperpour_ipc::client::{IpcBatchRecovered, IpcOutcomeUnknown, KiCadIpcClient};
use copperpour_ipc::proto::kiapi::board::types::{BoardLayer, ViaType};
use copperpour_ipc::proto::kiapi::common::types::{DocumentSpecifier, Vector2};
use copperpour_sexp::SexpError;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const OPERATION: &str = "delete_routing";

pub(crate) fn tool() -> ToolDef {
    let mut properties = selection_properties();
    properties["board"] = json!({"type": "string",
        "description": "Path of the .kicad_pcb KiCad holds open"});
    properties["include_locked"] = json!({"type": "boolean", "default": false,
        "description": "Also delete locked items; otherwise a locked item refuses the request"});
    properties["unlocked_only"] = json!({"type": "boolean", "default": false,
        "description": "With nets or all: delete only the unlocked items and keep the locked ones, listed in kept_locked. A locked item named in uuids still refuses the request. Not with include_locked"});
    properties["limit"] = json!({"type": "integer", "minimum": 0, "default": 50,
        "description": "Most UUIDs listed in deleted_uuids, not_restorable and kept_locked; the plan, its revision and restore_plan stay whole"});
    properties["output"] = json!({"type": "string", "minLength": 1,
        "description": "Optional path to write restore_plan to as JSON, on a dry run too and before anything is deleted; the response then gives the path and the plan's counts in its place. A file holding anything but this same plan is refused"});
    tool!(
        "delete_routing",
        "Delete existing tracks, arcs and vias on the board open in KiCad, in one live commit \
         and undo step. Select them by `uuids`, by `nets` (every routing item on those nets), or \
         with `all: true`; `item_types` narrows the selection to track, arc and/or via. A locked \
         item refuses the request (plan_blocked) unless `include_locked: true` deletes it too or, \
         with `nets` or `all`, `unlocked_only: true` keeps it. A UUID that is not a track, arc or \
         via of the requested kinds refuses it as well; requested nets with no routing \
         are named. A via a KiCad 11 stitching area generated refuses the request by UUID; by \
         net or `all` it is left out and counted in `generated_vias_left_out`. Dry run \
         by default; apply requires its expected_plan_revision, and a board changed since the \
         dry run is stale_target. The response gives, per net, the deleted \
         copper (track count and length per layer, arc count, via count) and `restore_plan`, \
         the deleted tracks, arcs and vias in `apply_copper`'s argument shape, so a rejected \
         re-route can put them back (without lock state: re-lock with set_routing_lock); `output` \
         writes a large one to a file instead; what \
         `apply_copper` cannot recreate (copper on no net, arcs whose three points lie in line, \
         vias without a padstack, of unknown type or whose copper differs by layer) is listed in \
         `not_restorable`. \
         `deleted_uuids` and `not_restorable` list the first `limit` items each, \
         `changed_count` and `not_restorable_count` all of them. After \
         the commit every deleted UUID is read back as absent; an unconfirmed outcome is \
         mutation_outcome_uncertain with the UUIDs to inspect. No save and no zone refill.",
        json!({
            "type": "object",
            "properties": properties,
            "required": ["board"]
        }),
        |args, ctx| async move { handle_delete_routing(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

#[derive(Debug)]
struct Request {
    picked: Picked,
    include_locked: bool,
    unlocked_only: bool,
    dry: bool,
    expected: Option<String>,
    limit: usize,
    output: Option<PathBuf>,
}

fn parse(args: &Value) -> Refusal<Request> {
    let picked = parse_picked(args)?;
    let include_locked = opt_bool_flag(args, "include_locked")?.unwrap_or(false);
    let unlocked_only = opt_bool_flag(args, "unlocked_only")?.unwrap_or(false);
    if unlocked_only && include_locked {
        return Err(invalid_arg(
            "unlocked_only",
            "cannot be combined with include_locked: one keeps the locked items, the other \
             deletes them",
        ));
    }
    let (dry, expected) = parse_mode(args)?;
    let limit = response_limit(args, 50)?;
    let output = parse_output(args)?;
    Ok(Request {
        picked,
        include_locked,
        unlocked_only,
        dry,
        expected,
        limit,
        output,
    })
}

/// The file for the restore plan, refused where it would be the board, one of
/// its project files or a schematic.
fn parse_output(args: &Value) -> Refusal<Option<PathBuf>> {
    let Some(output) = args["output"].as_str().map(PathBuf::from) else {
        return Ok(None);
    };
    let board = Path::new(args["board"].as_str().unwrap_or_default());
    match super::drc::report_destination_is_safe(&output, board) {
        Ok(true) => Ok(Some(output)),
        Ok(false) => Err(invalid_arg(
            "output",
            "destination overlaps the board or its project or custom-rules file, is a \
             schematic file or a directory, or cannot be resolved safely",
        )),
        Err(error) => Err(CallToolResult::error_kind(
            ToolErrorKind::HandlerError {
                reason: format!(
                    "could not resolve report destination {}: {error}",
                    output.display()
                ),
            },
            "Nothing was deleted.",
        )),
    }
}

/// Write the restore plan before anything is deleted. The file can be the only
/// record of copper another call deleted, so it is created, never replaced: one
/// that holds another plan is refused. The apply finds its own dry run's. Any
/// other failed write refuses the call whatever the file holds: the writer can
/// also fail with the file made but not known to be durable.
fn write_restore_plan(output: &Path, plan: &Value) -> Refusal<()> {
    let text = format!("{plan:#}\n");
    let Err(error) = super::drc::create_report_parent(output)
        .and_then(|()| Ok(copperpour_sexp::write_new_atomic(output, &text)?))
    else {
        return Ok(());
    };
    let existed = matches!(
        error.downcast_ref::<SexpError>(),
        Some(SexpError::Io(error)) if error.kind() == ErrorKind::AlreadyExists
    );
    match std::fs::read(output) {
        Ok(held) if existed && held == text.as_bytes() => Ok(()),
        Ok(_) if existed => Err(invalid_arg(
            "output",
            "the file exists and does not hold this restore plan; nothing was deleted. \
             Choose a new path",
        )),
        _ => Err(CallToolResult::error_kind(
            ToolErrorKind::HandlerError {
                reason: format!("the restore plan was not written: {error:#}"),
            },
            "Nothing was deleted. Choose a writable output path and run the call again.",
        )),
    }
}

fn layer(raw: i32) -> String {
    BoardLayer::try_from(raw)
        .ok()
        .and_then(layer_name)
        .unwrap_or("unknown")
        .to_string()
}

fn mm(point: Option<Vector2>) -> (f64, f64) {
    let point = point.unwrap_or_default();
    (nm_to_mm(point.x_nm), nm_to_mm(point.y_nm))
}

fn distance(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Length of the circular arc through `start`, `mid` and `end`, or the
/// chord sum when the three points are collinear.
fn arc_length(start: (f64, f64), mid: (f64, f64), end: (f64, f64)) -> f64 {
    let (ax, ay) = start;
    let (bx, by) = mid;
    let (cx, cy) = end;
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d.abs() < 1e-12 {
        return distance(start, mid) + distance(mid, end);
    }
    let ux = ((ax * ax + ay * ay) * (by - cy)
        + (bx * bx + by * by) * (cy - ay)
        + (cx * cx + cy * cy) * (ay - by))
        / d;
    let uy = ((ax * ax + ay * ay) * (cx - bx)
        + (bx * bx + by * by) * (ax - cx)
        + (cx * cx + cy * cy) * (bx - ax))
        / d;
    let radius = distance((ux, uy), start);
    let angle = |(x, y): (f64, f64)| (y - uy).atan2(x - ux);
    let (a0, a1, a2) = (angle(start), angle(mid), angle(end));
    let sweep = |from: f64, to: f64| (to - from).rem_euclid(std::f64::consts::TAU);
    // The arc runs from start to end through mid, in whichever direction holds mid.
    let ccw = sweep(a0, a2);
    let total = if sweep(a0, a1) <= ccw {
        ccw
    } else {
        std::f64::consts::TAU - ccw
    };
    radius * total
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// Per-net figures of `items`, the plan that recreates them with
/// `apply_copper`, and the UUIDs of those it cannot.
fn summarize(items: &BTreeMap<String, Item>) -> (Value, Value, Vec<String>) {
    #[derive(Default)]
    struct Net {
        tracks: usize,
        length: BTreeMap<String, f64>,
        arcs: usize,
        vias: usize,
    }
    let mut nets: BTreeMap<String, Net> = BTreeMap::new();
    let mut tracks = Vec::new();
    let mut arcs = Vec::new();
    let mut vias = Vec::new();
    let mut not_restorable = Vec::new();
    for (id, item) in items {
        let net = nets.entry(item.net().to_string()).or_default();
        match item {
            Item::Track(track) => {
                let (start, end) = (mm(track.start), mm(track.end));
                let name = layer(track.layer);
                net.tracks += 1;
                *net.length.entry(name.clone()).or_default() += distance(start, end);
                // apply_copper refuses an empty net, and one refused row
                // refuses the whole restore.
                if item.net().is_empty() {
                    not_restorable.push(id.clone());
                    continue;
                }
                tracks.push(json!({
                    "start": {"x": start.0, "y": start.1},
                    "end": {"x": end.0, "y": end.1},
                    "layer": name,
                    "net": item.net(),
                    "width": nm_to_mm(track.width.map_or(0, |width| width.value_nm)),
                }));
            }
            Item::Arc(arc) => {
                let (start, mid, end) = (mm(arc.start), mm(arc.mid), mm(arc.end));
                let name = layer(arc.layer);
                net.arcs += 1;
                *net.length.entry(name.clone()).or_default() += arc_length(start, mid, end);
                let nm = |point: Option<Vector2>| point.map_or((0, 0), |p| (p.x_nm, p.y_nm));
                // As for a track; apply_copper also refuses three points in line.
                if item.net().is_empty() || !is_arc(nm(arc.start), nm(arc.mid), nm(arc.end)) {
                    not_restorable.push(id.clone());
                    continue;
                }
                arcs.push(json!({
                    "start": {"x": start.0, "y": start.1},
                    "mid": {"x": mid.0, "y": mid.1},
                    "end": {"x": end.0, "y": end.1},
                    "layer": name,
                    "net": item.net(),
                    "width": nm_to_mm(arc.width.map_or(0, |width| width.value_nm)),
                }));
            }
            Item::Via(via) => {
                net.vias += 1;
                let stack = via.pad_stack.as_ref();
                let drill = stack.and_then(|stack| stack.drill.as_ref());
                let diameter = drill
                    .and_then(|drill| drill.diameter)
                    .map(|diameter| nm_to_mm(diameter.x_nm));
                let size = stack
                    .and_then(|stack| stack.copper_layers.first())
                    .and_then(|layer| layer.size)
                    .map(|size| nm_to_mm(size.x_nm));
                // apply_copper needs both; without KiCad's padstack there is
                // nothing to recreate the via from. It makes one size on every
                // layer, so a padstack whose copper differs by layer can't be
                // recreated either, nor can a via with no net or of unknown type.
                let (Some(drill), Some(diameter), Some(size)) = (drill, diameter, size) else {
                    not_restorable.push(id.clone());
                    continue;
                };
                let uniform = stack.is_some_and(|stack| {
                    stack
                        .copper_layers
                        .iter()
                        .all(|layer| layer.size == stack.copper_layers[0].size)
                });
                let start = BoardLayer::try_from(drill.start_layer).ok();
                let end = BoardLayer::try_from(drill.end_layer).ok();
                let outer = |layer: Option<BoardLayer>| {
                    matches!(layer, Some(BoardLayer::BlFCu | BoardLayer::BlBCu))
                };
                // apply_copper's names for the span. Blind and buried are
                // chosen by the ends, as apply_copper checks them, since a
                // via saved before KiCad 10 is VT_BLIND_BURIED whichever it is.
                let kind = match ViaType::try_from(via.r#type).ok() {
                    Some(ViaType::VtThrough) => Some(None),
                    Some(ViaType::VtMicro) => Some(Some("micro")),
                    Some(ViaType::VtBlind | ViaType::VtBuried | ViaType::VtBlindBuried) => {
                        Some(match (outer(start), outer(end)) {
                            (true, true) => None,
                            (false, false) => Some("buried"),
                            _ => Some("blind"),
                        })
                    }
                    _ => None,
                };
                let (Some(kind), true, false) = (kind, uniform, item.net().is_empty()) else {
                    not_restorable.push(id.clone());
                    continue;
                };
                let (x, y) = mm(via.position);
                let mut row = json!({
                    "position": {"x": x, "y": y},
                    "net": item.net(),
                    "drill": diameter,
                    "size": size,
                });
                if let Some(kind) = kind {
                    row["via_type"] = json!(kind);
                    row["start_layer"] = json!(layer(drill.start_layer));
                    row["end_layer"] = json!(layer(drill.end_layer));
                }
                vias.push(row);
            }
        }
    }
    let per_net = nets
        .into_iter()
        .map(|(name, net)| {
            let total: f64 = net.length.values().sum();
            (
                name,
                json!({
                    "track_count": net.tracks,
                    "arc_count": net.arcs,
                    "via_count": net.vias,
                    "length_mm": round3(total),
                    "length_mm_by_layer": net
                        .length
                        .into_iter()
                        .map(|(layer, length)| (layer, round3(length)))
                        .collect::<BTreeMap<_, _>>(),
                }),
            )
        })
        .collect::<BTreeMap<_, _>>();
    (
        json!(per_net),
        json!({"tracks": tracks, "arcs": arcs, "vias": vias}),
        not_restorable,
    )
}

/// The requested UUIDs that are still on the board.
fn still_present(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    ids: &[String],
) -> anyhow::Result<Vec<String>> {
    let mut present = Vec::new();
    for any in client.get_items_by_id_in(document.clone(), ids)? {
        if let Some(item) = Item::decode(&any)? {
            // A row without an id can't be told apart from a requested item
            // still on the board, so the readback is not confirmed.
            let Some(id) = item.id() else {
                anyhow::bail!("KiCad returned a {} without an id", item.kind());
            };
            present.push(id.to_string());
        }
    }
    Ok(present)
}

fn apply(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    path: &Path,
    request: Request,
) -> anyhow::Result<CallToolResult> {
    // Reads before any commit: a lost reply sent nothing.
    let contents = match read_first(OPERATION, board_snapshot(client, document))? {
        Ok(contents) => contents,
        Err(refusal) => return Ok(refusal),
    };
    let (
        Selected {
            items,
            nets_without_routing,
        },
        generated_vias_left_out,
    ) = match read_first(
        OPERATION,
        select_ungenerated(client, document, &contents, &request.picked),
    )? {
        Ok(Ok(selected)) => selected,
        Ok(Err(reasons)) => return Ok(blocked(OPERATION, reasons)),
        Err(refusal) => return Ok(refusal),
    };
    let locked: Vec<_> = items
        .iter()
        .filter(|(_, item)| !item.is_unlocked())
        .map(|(id, _)| id.clone())
        .collect();
    // As with item_types, a filter never skips an item the caller named.
    let named = matches!(request.picked.selection, Selection::Uuids(_));
    if !locked.is_empty() && !request.include_locked && (named || !request.unlocked_only) {
        return Ok(blocked(
            OPERATION,
            vec![format!(
                "{} selected item(s) are locked or of unknown lock state; pass include_locked: \
                 true to delete them, {} to keep them, or unlock them first: {}",
                locked.len(),
                if named {
                    "leave them out of uuids"
                } else {
                    "unlocked_only: true"
                },
                locked.join(", ")
            )],
        ));
    }
    // `items` stays the whole selection: the revision and the check inside the
    // commit compare the kept items too, so a changed lock is a stale plan.
    let mut deleting = items.clone();
    if request.unlocked_only {
        deleting.retain(|_, item| item.is_unlocked());
    }
    let (per_net, restore_plan, not_restorable) = summarize(&deleting);
    // The request's selector and every selected item: an apply whose
    // selection or filter differs from the dry run is stale, even where it
    // would delete the same items. unlocked_only is bound too: its dry run
    // must not let an apply with include_locked delete what it showed as kept.
    let rev = revision(
        "delete_routing/2",
        document,
        &contents,
        std::iter::once(request.picked.canonical())
            .chain(request.unlocked_only.then(|| b"unlocked_only".to_vec()))
            .chain(items.values().map(|item| item.pack().value)),
    );
    let ids: Vec<_> = deleting.keys().cloned().collect();
    // Only the lists are bounded: the revision above, the restore plan and the
    // commit below take every item.
    let deleted = BoundedList::new(&ids, request.limit);
    let unrestorable = BoundedList::new(&not_restorable, request.limit);
    let restorable = |kind: &str| restore_plan[kind].as_array().map_or(0, Vec::len);
    let body = |dry_run: bool, source: &str| {
        let mut body = json!({
            "dry_run": dry_run,
            "plan_revision": rev,
            "changed_count": ids.len(),
            "changed_shown": deleted.shown,
            "changed_truncated": deleted.truncated,
            "deleted_uuids": deleted.items,
            "locked_deleted_count": deleting.values().filter(|item| !item.is_unlocked()).count(),
            "nets": per_net,
            "nets_without_routing": nets_without_routing,
            "generated_vias_left_out": generated_vias_left_out,
            "not_restorable_count": unrestorable.count,
            "not_restorable_shown": unrestorable.shown,
            "not_restorable_truncated": unrestorable.truncated,
            "not_restorable": unrestorable.items,
            "source": source,
        });
        if request.unlocked_only {
            let kept = BoundedList::new(&locked, request.limit);
            body["kept_locked_count"] = json!(kept.count);
            body["kept_locked_shown"] = json!(kept.shown);
            body["kept_locked_truncated"] = json!(kept.truncated);
            body["kept_locked"] = json!(kept.items);
        }
        match &request.output {
            None => body["restore_plan"] = restore_plan.clone(),
            Some(output) => {
                body["restore_plan_output"] = json!(output);
                body["restore_plan_tracks"] = json!(restorable("tracks"));
                body["restore_plan_arcs"] = json!(restorable("arcs"));
                body["restore_plan_vias"] = json!(restorable("vias"));
            }
        }
        body
    };
    if !request.dry && request.expected.as_deref() != Some(rev.as_str()) {
        return Ok(stale(path, "routing deletion"));
    }
    if let Some(output) = &request.output
        && let Err(refusal) = write_restore_plan(output, &restore_plan)
    {
        return Ok(refusal);
    }
    if request.dry {
        return Ok(CallToolResult::json(&body(true, "ipc_plan")));
    }
    if ids.is_empty() {
        if let Err(error) = client.check_staged_read(OPERATION) {
            return Ok(super::pcb_via_positions::blocked_plan(&error, &ids));
        }
        let mut result = body(false, "ipc_readback");
        result["unchanged"] = json!(true);
        return Ok(CallToolResult::json(&result));
    }
    let mut stale_inside = false;
    let mut refused_inside = None;
    let mut delete_attempted = false;
    let committed =
        client.run_commit_recovering_checked_in(document.clone(), "Delete routing", |scoped| {
            let now = match read_inside(select_ungenerated(
                scoped,
                document,
                &contents,
                &request.picked,
            ))? {
                Ok((selected, _)) => selected.items,
                // The request no longer resolves (a requested UUID is gone):
                // refused as before the commit, not stale.
                Err(reasons) => {
                    refused_inside = Some(reasons);
                    anyhow::bail!("the selection no longer resolves");
                }
            };
            if read_inside(board_snapshot(scoped, document))? != contents || now != items {
                stale_inside = true;
                anyhow::bail!("live board changed before the deletion");
            }
            delete_attempted = true;
            scoped.delete_items_in(document.clone(), ids.clone())
        });
    let inspect = |uuids: &[String], reason: String| {
        uncertain(OPERATION, "routing item", path, uuids, reason)
    };
    if let Err(error) = committed {
        if let Some(result) = super::pcb_via_positions::commit_blocked(&error, &ids) {
            return Ok(result);
        }
        if error.downcast_ref::<IpcBatchRecovered>().is_some() {
            return Ok(crate::tools::ipc_recovered_result(&format!("{error:#}")));
        }
        if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
            return Ok(inspect(
                &ids,
                if delete_attempted {
                    format!("deletion outcome cannot be confirmed: {error:#}")
                } else {
                    format!(
                        "no deletion was sent, but KiCad's commit state is unknown (no reply \
                         to BeginCommit or to the drop); the commit may still be open: {error:#}"
                    )
                },
            ));
        }
        if let Some(mut reasons) = refused_inside {
            reasons.push("nothing was deleted".to_string());
            return Ok(blocked(OPERATION, reasons));
        }
        if stale_inside {
            return Ok(stale(path, "routing deletion"));
        }
        if !delete_attempted {
            return Ok(blocked(
                OPERATION,
                vec![format!(
                    "pre-delete check failed; nothing was deleted: {error:#}"
                )],
            ));
        }
        return Ok(match still_present(client, document, &ids) {
            Ok(present) if present.len() == ids.len() => blocked(
                OPERATION,
                vec![format!(
                    "commit failed; every item verified present: {error:#}"
                )],
            ),
            _ => inspect(
                &ids,
                format!("commit failed and the items' presence could not be verified: {error:#}"),
            ),
        });
    }
    match still_present(client, document, &ids) {
        Ok(present) if present.is_empty() => {
            let mut result = body(false, "ipc_readback");
            result["undo"] = json!("One KiCad undo step; board not saved");
            result["refill_required_before_drc"] = json!(true);
            Ok(CallToolResult::json(&result))
        }
        Ok(present) => Ok(inspect(
            &present,
            format!(
                "{} item(s) are still present after the commit",
                present.len()
            ),
        )),
        Err(error) => Ok(inspect(
            &ids,
            format!("deleted items cannot be read back: {error:#}"),
        )),
    }
}

async fn handle_delete_routing(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    serve(args, ctx, parse, apply).await
}

#[cfg(test)]
#[path = "pcb_routing_delete_tests.rs"]
mod tests;
