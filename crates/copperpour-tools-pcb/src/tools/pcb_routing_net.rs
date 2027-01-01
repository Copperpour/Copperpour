//! Re-net existing routing (tracks, arcs and vias) onto an existing board net in
//! one revision-bound live KiCad commit (#95, Scope C).

use super::pcb_routing_items::{
    Item, Picked, Refusal, Selected, blocked, board_snapshot, counts, parse_mode, parse_picked,
    read_back, read_first, read_inside, revision, select_ungenerated, selection_properties, serve,
    stale,
};
use super::pcb_via_positions::uncertain;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    BoardAccess, BoundedList, ToolContext, ToolDef, invalid_arg, opt_bool_flag, response_limit,
};
use copperpour_ipc::IpcNet;
use copperpour_ipc::builders;
use copperpour_ipc::client::{
    IpcBatchRecovered, IpcOutcomeUnknown, KiCadIpcClient, refuse_lost_via_teardrops,
};
use copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const OPERATION: &str = "set_routing_net";

pub(crate) fn tool() -> ToolDef {
    let mut properties = selection_properties();
    properties["board"] = json!({"type": "string",
        "description": "Path of the .kicad_pcb KiCad holds open"});
    properties["net"] = json!({"type": "string", "minLength": 1,
        "description": "Existing non-empty board net to assign to the selected routing"});
    properties["include_locked"] = json!({"type": "boolean", "default": false,
        "description": "Also re-net locked items; otherwise a locked item whose net would change refuses the request"});
    properties["limit"] = json!({"type": "integer", "minimum": 0, "default": 50,
        "description": "Most changed UUIDs listed; the plan and its revision stay whole"});
    tool!(
        "set_routing_net",
        "Assign an existing board net to existing tracks, arcs and vias on the board open in \
         KiCad, in one live commit and undo step. Select them by `uuids`, by `nets` (every \
         routing item on those nets), or with `all: true`; `item_types` narrows the selection \
         to track, arc and/or via. `net` must name a non-empty net in KiCad's live net table \
         with a non-zero netcode (never binds to net 0; unknown nets refuse with \
         invalid_argument). Items already on `net` are left untouched and counted in \
         `already_on_net_count`; requested nets with no routing are named. `changed_uuids` \
         lists the first `limit` changed items, `changed_count` all of them. A locked item whose \
         net would change refuses the request (plan_blocked) unless `include_locked: true`, as \
         does a UUID that is not a track, arc or via of the requested kinds. A via a KiCad 11 \
         stitching area generated refuses the request by UUID; by net or `all` it is left out \
         and counted in `generated_vias_left_out`. Dry run by default; apply \
         requires its expected_plan_revision, and a board, net table, selector, item_types, \
         include_locked or target net changed since the dry run is stale_target. \
         Every selected item is read back after the commit; if KiCad stores changed items on \
         another net while preserving all other properties, the batch is restored to its \
         original nets in a second verified commit and refused as plan_blocked naming each \
         overridden item. Non-net mismatches, unchanged-item changes, or unconfirmed commit or \
         restoration outcomes return mutation_outcome_uncertain naming the UUIDs to inspect. \
         No save and no zone refill; refill zones and run DRC after re-netting.",
        json!({
            "type": "object",
            "properties": properties,
            "required": ["board", "net"]
        }),
        |args, ctx| async move { handle_set_routing_net(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

#[derive(Debug)]
struct Request {
    net: String,
    picked: Picked,
    include_locked: bool,
    dry: bool,
    expected: Option<String>,
    limit: usize,
}

fn parse(args: &Value) -> Refusal<Request> {
    let net = args["net"]
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| invalid_arg("net", "must be a nonempty net name"))?
        .to_string();
    let picked = parse_picked(args)?;
    let include_locked = opt_bool_flag(args, "include_locked")?.unwrap_or(false);
    let (dry, expected) = parse_mode(args)?;
    let limit = response_limit(args, 50)?;
    Ok(Request {
        net,
        picked,
        include_locked,
        dry,
        expected,
        limit,
    })
}

/// Resolve `name` against KiCad's live net table; net 0 ("no net") is never a target.
fn resolve_net(nets: &[IpcNet], name: &str) -> Option<IpcNet> {
    nets.iter()
        .find(|net| net.netcode != 0 && net.name == name)
        .cloned()
}

/// Whether `observed` matches `expected` in net name and every non-net property.
/// KiCad 10 deprecates `Net.code` and may omit or populate it independently on readback.
fn same_item(observed: &Item, expected: &Item) -> bool {
    observed.net() == expected.net() && observed.with_net(None) == expected.with_net(None)
}

fn same_items(observed: &BTreeMap<String, Item>, expected: &BTreeMap<String, Item>) -> bool {
    expected
        .iter()
        .all(|(id, item)| observed.get(id).is_some_and(|got| same_item(got, item)))
}

/// Read back `ids` and confirm the read did not observe staged state from a
/// concurrent unresolved commit on this endpoint.
fn settled_read_back(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    #[cfg_attr(not(test), allow(unused_variables))] path: &Path,
    ids: &[String],
) -> anyhow::Result<BTreeMap<String, Item>> {
    #[cfg(test)]
    tests::before_settled_read_back(path);
    let observed = read_back(client, document, ids)?;
    client.check_staged_read(OPERATION)?;
    Ok(observed)
}

fn classify_commit_transport_error(
    path: &Path,
    ids: &[String],
    update_attempted: bool,
    error: &anyhow::Error,
) -> Option<CallToolResult> {
    if let Some(result) = super::pcb_via_positions::commit_blocked(error, ids) {
        return Some(result);
    }
    if error.downcast_ref::<IpcBatchRecovered>().is_some() {
        return Some(crate::tools::ipc_recovered_result(&format!("{error:#}")));
    }
    if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
        return Some(uncertain(
            OPERATION,
            "routing item",
            path,
            ids,
            if update_attempted {
                format!("batch outcome cannot be confirmed: {error:#}")
            } else {
                format!(
                    "no update was sent, but KiCad's commit state is unknown (no reply to \
                     BeginCommit or to the drop); the commit may still be open: {error:#}"
                )
            },
        ));
    }
    None
}

fn previous_nets(before: &BTreeMap<String, Item>) -> Value {
    let mut by_net: BTreeMap<&str, BTreeMap<&'static str, usize>> = BTreeMap::new();
    for item in before.values() {
        *by_net
            .entry(item.net())
            .or_default()
            .entry(item.kind())
            .or_insert(0) += 1;
    }
    json!(by_net)
}

fn net_label(name: &str) -> String {
    if name.is_empty() {
        "no net".to_string()
    } else {
        format!("'{name}'")
    }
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
    let nets = match read_first(OPERATION, client.get_nets_in(document.clone()))? {
        Ok(nets) => nets,
        Err(refusal) => return Ok(refusal),
    };
    let Some(target) = resolve_net(&nets, &request.net) else {
        return Ok(invalid_arg(
            "net",
            format!(
                "the board has no net '{}'. Nothing was written.",
                request.net
            ),
        ));
    };
    let (
        Selected {
            items: selected,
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

    // Bind the target net (name and code), lock policy, selector, and every
    // selected item so changing any of them between dry run and apply is stale.
    let rev = revision(
        "set_routing_net/1",
        document,
        &contents,
        [
            target.name.as_bytes().to_vec(),
            target.netcode.to_le_bytes().to_vec(),
            vec![u8::from(request.include_locked)],
            request.picked.canonical(),
        ]
        .into_iter()
        .chain(selected.values().map(|item| item.pack().value)),
    );

    let (unchanged, before): (BTreeMap<_, _>, BTreeMap<_, _>) = selected
        .iter()
        .map(|(id, item)| (id.clone(), item.clone()))
        .partition(|(_, item)| item.net() == target.name);

    let locked: Vec<_> = before
        .iter()
        .filter(|(_, item)| !item.is_unlocked())
        .map(|(id, _)| id.clone())
        .collect();
    if !locked.is_empty() && !request.include_locked {
        return Ok(blocked(
            OPERATION,
            vec![format!(
                "{} selected item(s) are locked or of unknown lock state; pass include_locked: \
                 true to re-net them, or unlock them first: {}",
                locked.len(),
                locked.join(", ")
            )],
        ));
    }

    let target_proto = builders::net(&target.name, target.netcode);
    let after: BTreeMap<_, _> = before
        .iter()
        .map(|(id, item)| (id.clone(), item.with_net(Some(target_proto.clone()))))
        .collect();
    let updates: Vec<_> = after.values().map(Item::pack).collect();
    if let Err(error) = refuse_lost_via_teardrops(&contents, &updates) {
        return Ok(blocked(OPERATION, vec![format!("{error:#}")]));
    }
    let prev_nets = previous_nets(&before);

    let build_summary = |dry_run: bool, source: &str, reported: &BTreeMap<String, Item>| {
        let reported_net = reported
            .values()
            .next()
            .map_or(target.name.as_str(), Item::net);
        // Only the list is bounded: the revision above and the commit below
        // take every selected item.
        let changed_ids: Vec<_> = reported.keys().collect();
        let listed = BoundedList::new(&changed_ids, request.limit);
        json!({
            "dry_run": dry_run,
            "net": reported_net,
            "plan_revision": rev,
            "changed_count": reported.len(),
            "changed": counts(reported),
            "changed_shown": listed.shown,
            "changed_truncated": listed.truncated,
            "changed_uuids": listed.items,
            "previous_nets": prev_nets,
            "locked_changed_count": locked.len(),
            "already_on_net_count": unchanged.len(),
            "nets_without_routing": nets_without_routing,
            "generated_vias_left_out": generated_vias_left_out,
            "source": source,
        })
    };

    if request.dry {
        client.note_settings_reset_in(document, &updates);
        return Ok(CallToolResult::json(&build_summary(
            true, "ipc_plan", &after,
        )));
    }
    if request.expected.as_deref() != Some(rev.as_str()) {
        return Ok(stale(path, "routing net"));
    }
    if after.is_empty() {
        if let Err(error) = client.check_staged_read(OPERATION) {
            let ids: Vec<_> = unchanged.into_keys().collect();
            return Ok(super::pcb_via_positions::blocked_plan(&error, &ids));
        }
        let mut body = build_summary(false, "ipc_readback", &after);
        body["unchanged"] = json!(true);
        return Ok(CallToolResult::json(&body));
    }

    let ids: Vec<_> = after.keys().cloned().collect();
    let mut stale_inside = false;
    let mut refused_inside = None;
    let mut update_attempted = false;
    let committed =
        client.run_commit_recovering_checked_in(document.clone(), "Set routing net", |scoped| {
            let live_nets = read_inside(scoped.get_nets_in(document.clone()))?;
            let now = match read_inside(select_ungenerated(
                scoped,
                document,
                &contents,
                &request.picked,
            ))? {
                Ok((current, _)) => current.items,
                Err(reasons) => {
                    refused_inside = Some(reasons);
                    anyhow::bail!("the selection no longer resolves");
                }
            };
            if resolve_net(&live_nets, &request.net).map(|net| net.netcode) != Some(target.netcode)
                || read_inside(board_snapshot(scoped, document))? != contents
                || now != selected
            {
                stale_inside = true;
                anyhow::bail!("live board changed before the batch update");
            }
            update_attempted = true;
            scoped.update_items_in(document.clone(), updates)
        });

    let inspect_these = |uuids: &[String], reason: String| {
        uncertain(OPERATION, "routing item", path, uuids, reason)
    };
    let inspect = |reason: String| inspect_these(&ids, reason);

    if let Err(error) = committed {
        if let Some(result) = classify_commit_transport_error(path, &ids, update_attempted, &error)
        {
            return Ok(result);
        }
        if let Some(mut reasons) = refused_inside {
            reasons.push("no update was sent".to_string());
            return Ok(blocked(OPERATION, reasons));
        }
        if stale_inside {
            return Ok(stale(path, "routing net"));
        }
        if !update_attempted {
            return Ok(blocked(
                OPERATION,
                vec![format!(
                    "pre-update check failed; no update was sent: {error:#}"
                )],
            ));
        }
        return Ok(match settled_read_back(client, document, path, &ids) {
            Ok(observed) if same_items(&observed, &before) => blocked(
                OPERATION,
                vec![format!("commit failed; original nets verified: {error:#}")],
            ),
            Ok(_) => inspect(format!(
                "commit failed and original nets could not be verified: {error:#}"
            )),
            Err(read_error) => inspect(format!(
                "commit failed ({error:#}) and original nets could not be verified: {read_error:#}"
            )),
        });
    }

    // Every selected item, those already on the target net included, must read
    // back as planned.
    let planned: BTreeMap<String, Item> = after
        .iter()
        .chain(unchanged.iter())
        .map(|(id, item)| (id.clone(), item.clone()))
        .collect();
    let selected_ids: Vec<String> = planned.keys().cloned().collect();
    let observed = match settled_read_back(client, document, path, &selected_ids) {
        Ok(observed) => observed,
        Err(error) => {
            return Ok(inspect_these(
                &selected_ids,
                format!("selected items cannot be verified: {error:#}"),
            ));
        }
    };

    if same_items(&observed, &planned) {
        let observed_changed: BTreeMap<String, Item> = ids
            .iter()
            .map(|id| (id.clone(), observed[id].clone()))
            .collect();
        let mut body = build_summary(false, "ipc_readback", &observed_changed);
        body["undo"] = json!("One KiCad undo step; board not saved");
        body["refill_required_before_drc"] = json!(true);
        return Ok(CallToolResult::json(&body));
    }

    // Separate unexpected changes (an already-on-net item changed, or a changed
    // item differs in a non-net property) from a proven KiCad net-only override.
    let mut unexpected = BTreeSet::new();
    for (id, item) in &unchanged {
        if !same_item(&observed[id], item) {
            unexpected.insert(id.clone());
        }
    }
    for (id, item) in &after {
        if observed[id].with_net(None) != item.with_net(None) {
            unexpected.insert(id.clone());
        }
    }
    if !unexpected.is_empty() {
        let mut uuids = unexpected;
        uuids.extend(
            ids.iter()
                .filter(|id| observed[*id].net() != target.name)
                .cloned(),
        );
        let uuids: Vec<_> = uuids.into_iter().collect();
        return Ok(inspect_these(
            &uuids,
            "readback differs in a preserved property or an already-on-net item".into(),
        ));
    }

    // Every non-net property and already-on-net item matched, so only KiCad's
    // assigned net differs on one or more changed items. Restore `before` in a
    // second verified commit.
    let mismatched: Vec<String> = after
        .keys()
        .filter(|id| observed[*id].net() != target.name)
        .map(|id| {
            let obs = &observed[id];
            format!(
                "{} '{id}': KiCad stored it on {}, not '{}'",
                obs.kind(),
                net_label(obs.net()),
                target.name
            )
        })
        .collect();
    let observed_changed: BTreeMap<String, Item> = ids
        .iter()
        .map(|id| (id.clone(), observed[id].clone()))
        .collect();
    let restoration = client.run_commit_recovering_checked_in(
        document.clone(),
        "Restore routing nets after net override",
        |scoped| {
            anyhow::ensure!(
                same_items(
                    &read_inside(read_back(scoped, document, &ids))?,
                    &observed_changed
                ),
                "routing items changed before restoration"
            );
            scoped
                .put_back_items_in(document.clone(), before.values().map(Item::pack).collect())
                .map(drop)
        },
    );
    match restoration {
        Ok(()) => match settled_read_back(client, document, path, &selected_ids) {
            Ok(restored) if same_items(&restored, &selected) => {
                let mut reasons = mismatched;
                reasons.push(
                    "restored the batch to its original nets in a second commit \
                     (KiCad's undo history holds both commits)"
                        .to_string(),
                );
                Ok(blocked(OPERATION, reasons))
            }
            Ok(restored) => {
                let unverified: Vec<_> = selected
                    .iter()
                    .filter(|(id, expected)| !same_item(&restored[*id], expected))
                    .map(|(id, _)| id.clone())
                    .collect();
                Ok(inspect_these(
                    &unverified,
                    format!(
                        "KiCad stored routing on another net and restoration could not be verified: {}",
                        mismatched.join("; ")
                    ),
                ))
            }
            Err(read_error) => Ok(inspect_these(
                &selected_ids,
                format!(
                    "KiCad stored routing on another net and restoration could not be verified ({read_error:#}): {}",
                    mismatched.join("; ")
                ),
            )),
        },
        Err(error) => Ok(inspect(format!(
            "KiCad stored routing on another net and restoration failed ({error:#}): {}",
            mismatched.join("; ")
        ))),
    }
}

async fn handle_set_routing_net(args: &Value, ctx: &ToolContext) -> anyhow::Result<CallToolResult> {
    serve(args, ctx, parse, apply).await
}

#[cfg(test)]
#[path = "pcb_routing_net_tests.rs"]
mod tests;
