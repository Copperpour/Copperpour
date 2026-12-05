//! Routing items (tracks, arcs and vias) as `set_routing_lock` selects, plans
//! and reports them: the selection (`uuids`, `nets` or `all`, narrowed by
//! `item_types`), the plan revision and `set_via_positions`' outcome envelope.
//! Kept apart from the tool so other bulk edits of existing routing can share
//! the same selection.

use super::pcb_via_positions::envelope;
use crate::hex::encode_hex;
use crate::mcp::error::ToolErrorKind;
use crate::mcp::protocol::{CallToolResult, ToolContent};
use crate::tools::{
    get_path, invalid_arg, ipc_failure_result, ipc_unserved_result,
    with_bound_board_ipc_classified, BoardBinding, ToolContext,
};
use copperpour_ipc::builders::{any_type_name, pack_any};
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::gen::kiapi::{
    board::types::{Arc, Track, Via},
    common::types::{DocumentSpecifier, KiCadObjectType as Kot, LockedState},
};
use prost::Message;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const TRACK: &str = "kiapi.board.types.Track";
const ARC: &str = "kiapi.board.types.Arc";
const VIA: &str = "kiapi.board.types.Via";
const KINDS: [Kot; 3] = [Kot::KotPcbTrace, Kot::KotPcbArc, Kot::KotPcbVia];

pub(super) type Refusal<T> = Result<T, CallToolResult>;

/// The selection arguments both tools declare.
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

    pub(super) fn with_locked(&self, state: LockedState) -> Self {
        let mut item = self.clone();
        match &mut item {
            Item::Track(inner) => inner.locked = state as i32,
            Item::Arc(inner) => inner.locked = state as i32,
            Item::Via(inner) => inner.locked = state as i32,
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
    /// The requested nets that none of the items in `groups` is on.
    pub(super) fn nets_without_routing(&self, groups: &[&BTreeMap<String, Item>]) -> Vec<String> {
        let Selection::Nets(nets) = &self.selection else {
            return Vec::new();
        };
        nets.iter()
            .filter(|net| {
                !groups
                    .iter()
                    .flat_map(|items| items.values())
                    .any(|item| item.net() == net.as_str())
            })
            .cloned()
            .collect()
    }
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
            return Err(invalid_arg(field, &format!("repeats '{text}'")));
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
        ["uuids"] => Selection::Uuids(string_set(args, "uuids")?),
        ["nets"] => Selection::Nets(string_set(args, "nets")?),
        ["all"] => match args["all"].as_bool() {
            Some(true) => Selection::All,
            _ => return Err(invalid_arg("all", "must be true when given")),
        },
        _ => {
            return Err(invalid_arg(
                "uuids",
                "give exactly one of uuids, nets or all",
            ))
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
            ))
        }
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        _ => {
            return Err(invalid_arg(
                "expected_plan_revision",
                "must be a nonempty string",
            ))
        }
    };
    Ok((dry, expected))
}

/// Every routing item `picked` selects, by UUID, or why the selection is
/// refused: a requested UUID that is not a track, arc or via on the board, or
/// is not of the requested kinds.
pub(super) fn select(
    client: &KiCadIpcClient,
    document: &DocumentSpecifier,
    picked: &Picked,
) -> anyhow::Result<Result<BTreeMap<String, Item>, Vec<String>>> {
    let anys = match &picked.selection {
        Selection::Uuids(ids) => {
            let ids: Vec<_> = ids.iter().cloned().collect();
            client.get_items_by_id_in(document.clone(), &ids)?
        }
        _ => client.get_items_of_types_in(document.clone(), &KINDS)?,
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
    Ok(Ok(found
        .into_iter()
        .filter(|(_, item)| picked.kinds.contains(item.kind()))
        .filter(|(_, item)| match &picked.selection {
            Selection::Nets(nets) => nets.contains(item.net()),
            Selection::Uuids(_) | Selection::All => true,
        })
        .collect()))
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
