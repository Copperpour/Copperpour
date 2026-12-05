//! Lock or unlock existing routing (tracks, arcs and vias) in one revision-bound
//! live commit. The Specctra round trip keeps locked copper and refuses unlocked
//! copper, so a caller locks what must stay and leaves what may be re-routed.

use super::pcb_routing_items::{
    blocked, parse_mode, parse_picked, revision, select, selection_properties, serve, stale, Item,
    Picked, Refusal,
};
use super::pcb_via_positions::{snapshot, uncertain};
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
         stale_target. Every changed item is read back after the commit; an unconfirmed outcome \
         is mutation_outcome_uncertain with the UUIDs to inspect. No save. The Specctra round \
         trip keeps locked copper as fixed routing and refuses unlocked copper, so lock what \
         must stay and delete or leave unlocked what is to be re-routed.",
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
    let contents = snapshot(client, document)?;
    let selected = match select(client, document, &request.picked)? {
        Ok(selected) => selected,
        Err(reasons) => return Ok(blocked(OPERATION, reasons)),
    };
    let (unchanged, before): (BTreeMap<_, _>, BTreeMap<_, _>) = selected
        .into_iter()
        .partition(|(_, item)| item.locked() == target as i32);
    let after: BTreeMap<_, _> = before
        .iter()
        .map(|(id, item)| (id.clone(), item.with_locked(target)))
        .collect();
    let nets_without_routing = request.picked.nets_without_routing(&[&before, &unchanged]);
    let rev = revision(
        "set_routing_lock/1",
        document,
        &contents,
        // `after` carries the requested state, so a plan to lock and one to
        // unlock never share a revision unless both change nothing.
        before
            .values()
            .chain(after.values())
            .map(|item| item.pack().value),
    );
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
    let committed = client.run_commit_recovering_in(document.clone(), undo, |scoped| {
        if snapshot(scoped, document)? != contents || read_back(scoped, document, &ids)? != before {
            stale_inside = true;
            anyhow::bail!("live board changed before the batch update");
        }
        update_attempted = true;
        scoped.update_items_in(document.clone(), after.values().map(Item::pack).collect())
    });
    let inspect = |reason: String| uncertain(OPERATION, "routing item", path, &ids, reason);
    if let Err(error) = committed {
        if error.downcast_ref::<IpcBatchRecovered>().is_some() {
            return Ok(crate::tools::ipc_recovered_result(&format!("{error:#}")));
        }
        if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
            return Ok(inspect(format!(
                "batch outcome cannot be confirmed: {error:#}"
            )));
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
    match read_back(client, document, &ids) {
        Ok(observed) if observed == after => {
            let mut body = summary(false, "ipc_readback");
            body["undo"] = json!("One KiCad undo step; board not saved");
            Ok(CallToolResult::json(&body))
        }
        Ok(_) => Ok(inspect(
            "readback differs from the planned lock state or a preserved property".into(),
        )),
        Err(error) => Ok(inspect(format!(
            "committed items cannot be read back: {error:#}"
        ))),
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
