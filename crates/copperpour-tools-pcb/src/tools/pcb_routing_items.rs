//! Routing items (tracks, arcs and vias) as `set_routing_lock`,
//! `delete_routing` and `set_routing_net` select, plan and report them:
//! the selection (`uuids`, `nets` or `all`, narrowed by `item_types`),
//! the plan revision and `set_via_positions`' outcome envelope.

use super::pcb_via_positions::envelope;
use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tools::{
    BoardBinding, ToolContext, get_path, invalid_arg, ipc_failure_result, ipc_unserved_result,
    with_bound_board_ipc_classified,
};
use copperpour_ipc::builders::{any_type_name, pack_any};
use copperpour_ipc::client::{
    IpcOutcomeUnknown, KiCadIpcClient, generated_vias, refuse_generated_vias,
};
use copperpour_ipc::proto::kiapi::{
    board::types::{Arc, Net, Track, Via},
    common::types::{DocumentSpecifier, KiCadObjectType as Kot, LockedState},
};
use prost::Message;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const TRACK: &str = "kiapi.board.types.Track";
const ARC: &str = "kiapi.board.types.Arc";
const VIA: &str = "kiapi.board.types.Via";
const KINDS: [Kot; 3] = [Kot::KotPcbTrace, Kot::KotPcbArc, Kot::KotPcbVia];

pub(super) type Refusal<T> = Result<T, CallToolResult>;

/// The selection arguments the routing tools declare.
pub(super) fn selection_properties() -> Value {
    json!({
        "uuids": {"type": "array", "minItems": 1,
            "items": {"type": "string", "minLength": 1},
            "description": "UUIDs of tracks, arcs or vias"},
        "nets": {"type": "array", "minItems": 1,
            "items": {"type": "string", "minLength": 1},
            "description": "Every track, arc and via on these nets"},
        "all": {"type": "boolean", "const": true,
            "description": "Every track, arc and via on the board"},
        "item_types": {"type": "array", "minItems": 1, "uniqueItems": true,
            "items": {"type": "string", "enum": ["track", "arc", "via"]},
            "description": "Kinds to select; default all three"},
        "dry_run": {"type": "boolean", "default": true},
        "expected_plan_revision": {"type": "string", "minLength": 1,
            "description": "Required when dry_run is false: the plan_revision of a current dry run"}
    })
}

/// One routing item as KiCad stores it.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Item {
    Track(Track),
    Arc(Arc),
    Via(Box<Via>),
}

impl Item {
    pub(super) fn decode(any: &prost_types::Any) -> anyhow::Result<Option<Self>> {
        let bytes = any.value.as_slice();
        Ok(match any_type_name(any) {
            TRACK => Some(Item::Track(Track::decode(bytes)?)),
            ARC => Some(Item::Arc(Arc::decode(bytes)?)),
            VIA => Some(Item::Via(Box::new(Via::decode(bytes)?))),
            _ => None,
        })
    }

    pub(super) fn kind(&self) -> &'static str {
        match self {
            Item::Track(_) => "track",
            Item::Arc(_) => "arc",
            Item::Via(_) => "via",
        }
    }

    pub(super) fn id(&self) -> Option<&str> {
        match self {
            Item::Track(item) => item.id.as_ref(),
            Item::Arc(item) => item.id.as_ref(),
            Item::Via(item) => item.id.as_ref(),
        }
        .map(|id| id.value.as_str())
    }

    pub(super) fn net(&self) -> &str {
        match self {
            Item::Track(item) => item.net.as_ref(),
            Item::Arc(item) => item.net.as_ref(),
            Item::Via(item) => item.net.as_ref(),
        }
        .map_or("", |net| net.name.as_str())
    }

    pub(super) fn locked(&self) -> i32 {
        match self {
            Item::Track(item) => item.locked,
            Item::Arc(item) => item.locked,
            Item::Via(item) => item.locked,
        }
    }

    pub(super) fn is_unlocked(&self) -> bool {
        self.locked() == LockedState::LsUnlocked as i32
    }

    pub(super) fn with_locked(&self, state: LockedState) -> Self {
        let mut item = self.clone();
        match &mut item {
            Item::Track(inner) => inner.locked = state as i32,
            Item::Arc(inner) => inner.locked = state as i32,
            Item::Via(inner) => inner.locked = state as i32,
        }
        item
    }

    pub(super) fn with_net(&self, net: Option<Net>) -> Self {
        let mut item = self.clone();
        match &mut item {
            Item::Track(inner) => inner.net = net,
            Item::Arc(inner) => inner.net = net,
            Item::Via(inner) => inner.net = net,
        }
        item
    }

    pub(super) fn pack(&self) -> prost_types::Any {
        match self {
            Item::Track(item) => pack_any(item, TRACK),
            Item::Arc(item) => pack_any(item, ARC),
            Item::Via(item) => pack_any(item.as_ref(), VIA),
        }
    }
}

#[derive(Debug)]
pub(super) enum Selection {
    Uuids(BTreeSet<String>),
    Nets(BTreeSet<String>),
    All,
}

/// Which routing items a request names: a selection narrowed to kinds.
#[derive(Debug)]
pub(super) struct Picked {
    pub(super) selection: Selection,
    pub(super) kinds: BTreeSet<&'static str>,
}

impl Picked {
    /// The request's selection in one canonical form, for the plan revision:
    /// the sorted UUIDs (lowercased) or nets, or `all`, and the sorted kinds.
    /// A repeat or a reordered list gives the same bytes; any other selector,
    /// such as a net added that selects nothing, does not.
    pub(super) fn canonical(&self) -> Vec<u8> {
        let (selection, names): (&str, Vec<&str>) = match &self.selection {
            Selection::Uuids(ids) => ("uuids", ids.iter().map(String::as_str).collect()),
            Selection::Nets(nets) => ("nets", nets.iter().map(String::as_str).collect()),
            Selection::All => ("all", Vec::new()),
        };
        json!({"selection": selection, "names": names, "item_types": self.kinds})
            .to_string()
            .into_bytes()
    }
}

/// What a selection resolved to on the board.
#[derive(Debug)]
pub(super) struct Selected {
    /// The selected items, by UUID.
    pub(super) items: BTreeMap<String, Item>,
    /// The requested nets with no track, arc or via at all, whatever
    /// `item_types` asks for, so a misspelt net stands out.
    pub(super) nets_without_routing: Vec<String>,
}

fn string_set(args: &Value, field: &str) -> Refusal<BTreeSet<String>> {
    let items = args[field]
        .as_array()
        .ok_or_else(|| invalid_arg(field, "must be an array of strings"))?;
    if items.is_empty() {
        return Err(invalid_arg(field, "must not be empty"));
    }
    let mut set = BTreeSet::new();
    for (index, item) in items.iter().enumerate() {
        let text = item
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .ok_or_else(|| {
                invalid_arg(&format!("{field}[{index}]"), "must be a nonempty string")
            })?;
        if !set.insert(text.to_string()) {
            return Err(invalid_arg(field, format!("repeats '{text}'")));
        }
    }
    Ok(set)
}

/// The `uuids` / `nets` / `all` selection and its `item_types`.
pub(super) fn parse_picked(args: &Value) -> Refusal<Picked> {
    let given: Vec<_> = ["uuids", "nets", "all"]
        .into_iter()
        .filter(|field| !args[*field].is_null())
        .collect();
    let selection = match given.as_slice() {
        // KiCad writes KIIDs in lowercase and reads them in either case, so
        // a UUID is matched by value, not by spelling.
        ["uuids"] => {
            let given = string_set(args, "uuids")?;
            let ids: BTreeSet<_> = given.iter().map(|id| id.to_ascii_lowercase()).collect();
            if ids.len() != given.len() {
                return Err(invalid_arg("uuids", "repeats a UUID in another case"));
            }
            Selection::Uuids(ids)
        }
        ["nets"] => Selection::Nets(string_set(args, "nets")?),
        ["all"] => match args["all"].as_bool() {
            Some(true) => Selection::All,
            _ => return Err(invalid_arg("all", "must be true when given")),
        },
        _ => {
            return Err(invalid_arg(
                "uuids",
                "give exactly one of uuids, nets or all",
            ));
        }
    };
    let kinds = match &args["item_types"] {
        Value::Null => ["track", "arc", "via"].into_iter().collect(),
        value => {
            let items = value
                .as_array()
                .filter(|items| !items.is_empty())
                .ok_or_else(|| invalid_arg("item_types", "must be a nonempty array"))?;
            let mut kinds = BTreeSet::new();
            for item in items {
                let kind = match item.as_str() {
                    Some("track") => "track",
                    Some("arc") => "arc",
                    Some("via") => "via",
                    _ => return Err(invalid_arg("item_types", "takes only track, arc and via")),
                };
                kinds.insert(kind);
            }
            kinds
        }
    };
    Ok(Picked { selection, kinds })
}

/// `dry_run` (default true) and, for an apply, `expected_plan_revision`.
pub(super) fn parse_mode(args: &Value) -> Refusal<(bool, Option<String>)> {
    let dry = crate::tools::opt_bool_flag(args, "dry_run")?.unwrap_or(true);
    let expected = match &args["expected_plan_revision"] {
        Value::Null if dry => None,
        Value::Null => {
            return Err(invalid_arg(
                "expected_plan_revision",
                "required when dry_run is false",
            ));
        }
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        _ => {
            return Err(invalid_arg(
                "expected_plan_revision",
                "must be a nonempty string",
            ));
        }
    };
    Ok((dry, expected))
}

/// Every routing item `picked` selects, or why the selection is refused: a
/// requested UUID that is not a track, arc or via on the board, or is not of
/// the requested kinds.
pub(super) fn select(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    picked: &Picked,
) -> anyhow::Result<Result<Selected, Vec<String>>> {
    let anys = match &picked.selection {
        Selection::Uuids(ids) => {
            let ids: Vec<_> = ids.iter().cloned().collect();
            client.get_items_by_id_in(document.clone(), &ids)?
        }
        // A typed reply is required: a missing one is not an empty board.
        _ => client.get_items_of_types_verified_in(document.clone(), &KINDS)?,
    };
    let mut reasons = Vec::new();
    let mut found = BTreeMap::new();
    for any in &anys {
        // Another item type is answered only for a requested UUID, which is
        // then named below as not being routing.
        let Some(item) = Item::decode(any)? else {
            continue;
        };
        let Some(id) = item.id().map(str::to_string) else {
            reasons.push(format!("a {} has no UUID", item.kind()));
            continue;
        };
        if found.insert(id.clone(), item).is_some() {
            reasons.push(format!("KiCad returned UUID '{id}' twice"));
        }
    }
    if let Selection::Uuids(ids) = &picked.selection {
        let missing: Vec<_> = ids.iter().filter(|id| !found.contains_key(*id)).collect();
        if !missing.is_empty() {
            reasons.push(format!(
                "UUIDs [{}] are not tracks, arcs or vias on the board",
                missing
                    .iter()
                    .map(|id| id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let unrequested: Vec<_> = found
            .keys()
            .filter(|id| !ids.contains(*id))
            .map(String::as_str)
            .collect();
        if !unrequested.is_empty() {
            reasons.push(format!(
                "KiCad returned UUIDs [{}] that were not requested",
                unrequested.join(", ")
            ));
        }
        let excluded: Vec<_> = found
            .iter()
            .filter(|(_, item)| !picked.kinds.contains(item.kind()))
            .map(|(id, _)| id.as_str())
            .collect();
        if !excluded.is_empty() {
            reasons.push(format!(
                "UUIDs [{}] are not of the requested item_types",
                excluded.join(", ")
            ));
        }
    }
    if !reasons.is_empty() {
        return Ok(Err(reasons));
    }
    let nets_without_routing = match &picked.selection {
        Selection::Nets(nets) => nets
            .iter()
            .filter(|net| !found.values().any(|item| item.net() == net.as_str()))
            .cloned()
            .collect(),
        Selection::Uuids(_) | Selection::All => Vec::new(),
    };
    let items = found
        .into_iter()
        .filter(|(_, item)| picked.kinds.contains(item.kind()))
        .filter(|(_, item)| match &picked.selection {
            Selection::Nets(nets) => nets.contains(item.net()),
            Selection::Uuids(_) | Selection::All => true,
        })
        .collect();
    Ok(Ok(Selected {
        items,
        nets_without_routing,
    }))
}

/// [`select`] for a tool that deletes or re-nets what it selects: a via that a
/// stitching area in `contents` generated is refused when `uuids` names it, and
/// is left out of a selection by net or of `all`, which its count reports.
pub(super) fn select_ungenerated(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    contents: &str,
    picked: &Picked,
) -> anyhow::Result<Result<(Selected, usize), Vec<String>>> {
    let mut selected = match select(client, document, picked)? {
        Ok(selected) => selected,
        Err(reasons) => return Ok(Err(reasons)),
    };
    let before = selected.items.len();
    let checked = match picked.selection {
        Selection::Uuids(_) => refuse_generated_vias(contents, selected.items.keys()),
        Selection::Nets(_) | Selection::All => generated_vias(contents)
            .map(|vias| selected.items.retain(|id, _| !vias.contains_key(id))),
    };
    let left_out = before - selected.items.len();
    Ok(checked
        .map(|()| (selected, left_out))
        .map_err(|error| vec![format!("{error:#}")]))
}

/// The items `ids` name, read back by UUID; every one must come back once.
pub(super) fn read_back(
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

/// Counts of `items` grouped by kind (`track`, `arc`, `via`).
pub(super) fn counts(items: &BTreeMap<String, Item>) -> Value {
    let mut by_kind = BTreeMap::new();
    for item in items.values() {
        *by_kind.entry(item.kind()).or_insert(0usize) += 1;
    }
    json!(by_kind)
}

/// The board text, from a reply that must name `document`: the plan
/// revision and the recheck inside the commit compare it.
pub(super) fn board_snapshot(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
) -> anyhow::Result<String> {
    client.save_verified_board_snapshot_in(document.clone())
}

/// A read before any commit is opened. Its reply may be lost
/// (`IpcOutcomeUnknown`), but nothing has been sent, so the loss is a refusal
/// that changed nothing (`plan_blocked`), not an uncertain outcome that asks
/// the caller to reconcile applied work.
pub(super) fn read_first<T>(
    operation: &str,
    read: anyhow::Result<T>,
) -> anyhow::Result<Result<T, CallToolResult>> {
    match read {
        Ok(value) => Ok(Ok(value)),
        Err(error) if error.downcast_ref::<IpcOutcomeUnknown>().is_some() => Ok(Err(blocked(
            operation,
            vec![format!(
                "a read before any change got no usable reply; nothing was sent: {error:#}"
            )],
        ))),
        Err(error) => Err(error),
    }
}

/// A read inside the commit, before any change is sent. Its reply may be lost
/// (`IpcOutcomeUnknown`), but a read changes nothing, so the loss is raised as
/// a plain failure: the commit helper then drops the open commit and requires
/// KiCad to confirm the drop, rather than leaving the commit open.
pub(super) fn read_inside<T>(read: anyhow::Result<T>) -> anyhow::Result<T> {
    read.map_err(|error| {
        if error.downcast_ref::<IpcOutcomeUnknown>().is_some() {
            anyhow::anyhow!("a read before the change got no usable reply: {error:#}")
        } else {
            error
        }
    })
}

/// A SHA-256 plan revision over `tag`, the document, the board text and
/// every further part, each length-prefixed.
pub(super) fn revision(
    tag: &str,
    document: &DocumentSpecifier,
    contents: &str,
    parts: impl IntoIterator<Item = Vec<u8>>,
) -> String {
    let mut hash = Sha256::new();
    for bytes in [
        tag.as_bytes().to_vec(),
        document.encode_to_vec(),
        contents.as_bytes().to_vec(),
    ]
    .into_iter()
    .chain(parts)
    {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    format!("sha256:{}", encode_hex(&hash.finalize()))
}

/// A refusal that leaves every selected item as it was.
pub(super) fn blocked(operation: &str, reasons: Vec<String>) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::PlanBlocked {
            operation: operation.into(),
            reasons: reasons.clone(),
        },
        format!(
            "{operation} refused: {}. No requested change remains applied.",
            reasons.join("; ")
        ),
    )
}

/// A stale plan: the board or the selected items changed since the dry run.
pub(super) fn stale(path: &Path, operation: &str) -> CallToolResult {
    CallToolResult::error_kind(
        ToolErrorKind::StaleTarget {
            target: path.display().to_string(),
            reason: format!("board or {operation} plan changed since the dry run"),
        },
        "The plan is stale. Nothing was written; dry-run again against the live board.",
    )
}

/// Runs `work` against the board KiCad holds open at `board`, classifies a
/// board KiCad does not serve, and wraps every result, refusals included, in
/// the outcome envelope.
pub(super) async fn serve<Request, Work>(
    args: &Value,
    ctx: &ToolContext,
    parse: impl FnOnce(&Value) -> Refusal<Request>,
    work: Work,
) -> anyhow::Result<CallToolResult>
where
    Request: Send + 'static,
    Work: FnOnce(
            &KiCadIpcClient,
            &DocumentSpecifier,
            &Path,
            Request,
        ) -> anyhow::Result<CallToolResult>
        + Send
        + 'static,
{
    let path = get_path(args, "board")?;
    let result = match parse(args) {
        Err(refusal) => refusal,
        Ok(request) => {
            let target = path.clone();
            let bound = with_bound_board_ipc_classified(ctx, &path, move |client, document| {
                work(client, &document, &target, request)
            })
            .await?;
            match bound {
                Ok(BoardBinding::Bound(result)) => result,
                Ok(BoardBinding::Unserved { absence, message }) => {
                    ipc_unserved_result(absence, &message)
                }
                Err(failure) => ipc_failure_result(failure),
            }
        }
    };
    let count = item_count(&result);
    Ok(envelope(result, &path, count))
}

/// The items a response accounts for: `changed_count` of a plan or apply, or
/// the `uuids` an uncertain outcome names, else 0.
fn item_count(result: &CallToolResult) -> usize {
    let Some(ToolContent::Text { text }) = result.content.first() else {
        return 0;
    };
    let Ok(body) = serde_json::from_str::<Value>(text) else {
        return 0;
    };
    body.get("changed_count")
        .and_then(Value::as_u64)
        .map(|count| count as usize)
        .or_else(|| body.get("uuids").and_then(Value::as_array).map(Vec::len))
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "pcb_routing_items_tests.rs"]
pub(super) mod tests;
