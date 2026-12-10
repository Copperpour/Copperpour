//! Lock or unlock existing routing (tracks, arcs and vias) in one revision-bound
//! live commit. The Specctra export keeps locked straight tracks and through
//! vias as fixed routing and refuses any unlocked one, so a caller locks what
//! must stay and removes what is to be re-routed. It refuses routed arcs and
//! blind, buried or micro vias, locked or not.

use super::pcb_routing_items::{
    blocked, board_snapshot, parse_mode, parse_picked, read_first, revision, select,
    selection_properties, serve, stale, Item, Picked, Refusal, Selected,
};
use super::pcb_via_positions::uncertain;
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{invalid_arg, BoardAccess, ToolContext, ToolDef};
use copperpour_ipc::client::{IpcBatchRecovered, IpcOutcomeUnknown, KiCadIpcClient};
use copperpour_ipc::gen::kiapi::common::types::{DocumentSpecifier, LockedState};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const OPERATION: &str = "set_routing_lock";

pub(crate) fn tool() -> ToolDef {
    let mut properties = selection_properties();
    properties["board"] = json!({"type": "string",
        "description": "Path of the .kicad_pcb KiCad holds open"});
    properties["locked"] = json!({"type": "boolean", "description": "true locks, false unlocks"});
    tool!(
        "set_routing_lock",
        "Lock or unlock existing tracks, arcs and vias on the board open in KiCad, in one live \
         commit and undo step. Select them by `uuids`, by `nets` (every routing item on those \
         nets), or with `all: true`; `item_types` narrows the selection to track, arc and/or \
         via. `locked` is the state to set. Items already in that state are left alone and \
         counted; requested nets with no routing are named. A UUID that is not a track, arc or \
         via of the requested kinds refuses the request (plan_blocked). Dry run by default; \
         apply requires its expected_plan_revision, and a board changed since the dry run is \
         stale_target, as is one whose selector, item_types or locked differs. Every changed \
         item is read back after the commit; an unconfirmed outcome \
         is mutation_outcome_uncertain with the UUIDs to inspect. No save. \
         export_specctra_dsn keeps locked straight tracks and through vias as fixed routing \
         and refuses any unlocked one, so lock what must stay and remove what is to be \
         re-routed. It refuses routed arcs and blind, buried or micro vias whether locked or \
         not, so locking one does not make a board exportable.",
        json!({
            "type": "object",
            "properties": properties,
            "required": ["board", "locked"],
            "oneOf": [
                {"required": ["uuids"]},
                {"required": ["nets"]},
                {"required": ["all"]}
            ]
        }),
        |args, ctx| async move { handle_set_routing_lock(args, ctx).await }
    )
    .with_board_access(BoardAccess::LiveOnly)
}

#[derive(Debug)]
struct Request {
    locked: bool,
    picked: Picked,
    dry: bool,
    expected: Option<String>,
}

fn parse(args: &Value) -> Refusal<Request> {
    let locked = args["locked"]
        .as_bool()
        .ok_or_else(|| invalid_arg("locked", "must be true or false"))?;
    let picked = parse_picked(args)?;
    let (dry, expected) = parse_mode(args)?;
    Ok(Request {
        locked,
        picked,
        dry,
        expected,
    })
}

/// The changed items, read back by UUID; every one must come back once.
fn read_back(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    ids: &[String],
) -> anyhow::Result<BTreeMap<String, Item>> {
    let wanted: BTreeSet<_> = ids.iter().map(String::as_str).collect();
    let mut items = BTreeMap::new();
    for any in client.get_items_by_id_in(document.clone(), ids)? {
        let item = Item::decode(&any)?
            .ok_or_else(|| anyhow::anyhow!("a read-back item is not a track, arc or via"))?;
        let id = item
            .id()
            .ok_or_else(|| anyhow::anyhow!("a read-back item has no UUID"))?
            .to_string();
        anyhow::ensure!(
            wanted.contains(id.as_str()),
            "unrequested item '{id}' in readback"
        );
        anyhow::ensure!(
            items.insert(id, item).is_none(),
            "duplicate UUID in readback"
        );
    }
    anyhow::ensure!(
        items.len() == wanted.len(),
        "a changed item is missing from the readback"
    );
    Ok(items)
}

/// A read inside the commit, before any update is sent. Its reply may be lost
/// (`IpcOutcomeUnknown`), but a read changes nothing, so the loss is raised as
/// a plain failure: the commit helper then drops the open commit and requires
/// KiCad to confirm the drop, rather than leaving the commit open.
fn read_inside<T>(read: anyhow::Result<T>) -> anyhow::Result<T> {
    read.map_err(|error| {
        if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
            anyhow::anyhow!("a read before the update got no usable reply: {error:#}")
        } else {
            error
        }
    })
}

fn counts(items: &BTreeMap<String, Item>) -> Value {
    let mut by_kind = BTreeMap::new();
    for item in items.values() {
        *by_kind.entry(item.kind()).or_insert(0usize) += 1;
    }
    json!(by_kind)
}

fn apply(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    path: &Path,
    request: Request,
) -> anyhow::Result<CallToolResult> {
    let target = if request.locked {
        LockedState::LsLocked
    } else {
        LockedState::LsUnlocked
    };
    // Reads before any commit: a lost reply sent nothing.
    let contents = match read_first(OPERATION, board_snapshot(client, document))? {
        Ok(contents) => contents,
        Err(refusal) => return Ok(refusal),
    };
    let Selected {
        items: selected,
        nets_without_routing,
    } = match read_first(OPERATION, select(client, document, &request.picked))? {
        Ok(Ok(selected)) => selected,
        Ok(Err(reasons)) => return Ok(blocked(OPERATION, reasons)),
        Err(refusal) => return Ok(refusal),
    };
    // The requested state, the request's selector and every selected item,
    // changed or not: an apply whose selection, filter or direction differs
    // from the dry run is stale, even where it would write the same items.
    let rev = revision(
        "set_routing_lock/2",
        document,
        &contents,
        [vec![target as u8], request.picked.canonical()]
            .into_iter()
            .chain(selected.values().map(|item| item.pack().value)),
    );
    let (unchanged, before): (BTreeMap<_, _>, BTreeMap<_, _>) = selected
        .into_iter()
        .partition(|(_, item)| item.locked() == target as i32);
    let after: BTreeMap<_, _> = before
        .iter()
        .map(|(id, item)| (id.clone(), item.with_locked(target)))
        .collect();
    let summary = |dry_run: bool, source: &str| {
        json!({
            "dry_run": dry_run,
            "locked": request.locked,
            "plan_revision": rev,
            "changed_count": after.len(),
            "changed": counts(&after),
            "changed_uuids": after.keys().collect::<Vec<_>>(),
            "already_in_state_count": unchanged.len(),
            "nets_without_routing": nets_without_routing,
            "source": source,
        })
    };
    if request.dry {
        return Ok(CallToolResult::json(&summary(true, "ipc_plan")));
    }
    if request.expected.as_deref() != Some(rev.as_str()) {
        return Ok(stale(path, "routing lock"));
    }
    if after.is_empty() {
        let mut body = summary(false, "ipc_readback");
        body["unchanged"] = json!(true);
        return Ok(CallToolResult::json(&body));
    }
    let ids: Vec<_> = after.keys().cloned().collect();
    let undo = if request.locked {
        "Lock routing"
    } else {
        "Unlock routing"
    };
    let mut stale_inside = false;
    let mut update_attempted = false;
    #[cfg(test)]
    tests::wait_before_commit(path);
    let committed = client.run_commit_recovering_checked_in(document.clone(), undo, |scoped| {
        if read_inside(board_snapshot(scoped, document))? != contents
            || read_inside(read_back(scoped, document, &ids))? != before
        {
            stale_inside = true;
            anyhow::bail!("live board changed before the batch update");
        }
        update_attempted = true;
        scoped.update_items_in(document.clone(), after.values().map(Item::pack).collect())
    });
    let inspect_these = |uuids: &[String], reason: String| {
        uncertain(OPERATION, "routing item", path, uuids, reason)
    };
    let inspect = |reason: String| inspect_these(&ids, reason);
    if let Err(error) = committed {
        if error.downcast_ref::<IpcBatchRecovered>().is_some() {
            return Ok(crate::tools::ipc_recovered_result(&format!("{error:#}")));
        }
        if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
            return Ok(inspect(if update_attempted {
                format!("batch outcome cannot be confirmed: {error:#}")
            } else {
                format!(
                    "no update was sent, but KiCad's commit state is unknown (no reply to \
                     BeginCommit or to the drop); the commit may still be open: {error:#}"
                )
            }));
        }
        if stale_inside {
            return Ok(stale(path, "routing lock"));
        }
        if !update_attempted {
            return Ok(blocked(
                OPERATION,
                vec![format!(
                    "pre-update check failed; no update was sent: {error:#}"
                )],
            ));
        }
        return Ok(match read_back(client, document, &ids) {
            Ok(observed) if observed == before => blocked(
                OPERATION,
                vec![format!(
                    "commit failed; original lock states verified: {error:#}"
                )],
            ),
            _ => inspect(format!(
                "commit failed and original lock states could not be verified: {error:#}"
            )),
        });
    }
    // Every selected item, those already in the requested state included,
    // must read back as planned: the changed ones in their new state, the rest
    // as the dry run saw them.
    let planned: BTreeMap<_, _> = after.iter().chain(unchanged.iter()).collect();
    let selected_ids: Vec<String> = planned.keys().map(|id| id.to_string()).collect();
    match read_back(client, document, &selected_ids) {
        Ok(observed) => {
            let differs: Vec<String> = observed
                .iter()
                .filter(|(id, item)| planned.get(id).copied() != Some(*item))
                .map(|(id, _)| id.clone())
                .collect();
            if differs.is_empty() {
                let mut body = summary(false, "ipc_readback");
                body["undo"] = json!("One KiCad undo step; board not saved");
                Ok(CallToolResult::json(&body))
            } else {
                Ok(inspect_these(
                    &differs,
                    "readback differs from the planned lock state or a preserved property".into(),
                ))
            }
        }
        Err(error) => Ok(inspect_these(
            &selected_ids,
            format!("selected items cannot be read back: {error:#}"),
        )),
    }
}

async fn handle_set_routing_lock(
    args: &Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    serve(args, ctx, parse, apply).await
}

#[cfg(test)]
#[path = "pcb_routing_lock_tests.rs"]
mod tests;
