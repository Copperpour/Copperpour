//! Order caller-selected blocks without changing their internal drawing.

mod drawing;
mod graph;
mod placement;
#[cfg(test)]
mod tests;
mod trial;

use super::{
    MAX_MOVABLE, SymbolId, accept_candidate, inventory::Inventory, placed_items, stale_item,
    symbol_id_schema,
};
use crate::mcp::protocol::CallToolResult;
use crate::tool;
use crate::tools::{
    ToolDef, get_path, invalid_arg, sch_layout_score::read_saved_sheet, sch_page_fit::SheetBounds,
};
use copperpour_sexp::SexpNode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_NODES: usize = 12;

pub(in crate::tools) fn definition<F: crate::tools::ContextFlavor>() -> ToolDef<F> {
    let id = symbol_id_schema();
    let uuids = json!({
        "type": "array", "uniqueItems": true, "maxItems": MAX_MOVABLE,
        "items": { "type": "string", "minLength": 1 }
    });
    let ids = json!({"type": "array", "uniqueItems": true, "maxItems": MAX_MOVABLE, "items": id});
    let pin = json!({
        "type": "object", "required": ["symbol", "pin"],
        "properties": {"symbol": id, "pin": {"type": "string", "minLength": 1}}
    });
    tool!(
        "preview_block_order",
        "Preview translations and compact boundary routes for explicit blocks and signal connectors on one saved sheet. Does not write or run KiCad.",
        json!({
            "type": "object",
            "required": ["schematic", "blocks"],
            "properties": {
                "schematic": {"type": "string", "description": "Path to a saved .kicad_sch"},
                "blocks": {
                    "type": "array", "minItems": 1, "maxItems": MAX_NODES,
                    "items": {"type": "object", "required": ["anchor", "members"],
                        "properties": {
                            "anchor": id, "members": ids,
                            "series_members": ids, "note_uuids": uuids, "shape_uuids": uuids,
                            "locked": {"type": "boolean", "default": false}
                        }
                    }
                },
                "connectors": {
                    "type": "array", "maxItems": MAX_NODES,
                    "items": {"type": "object", "required": ["symbol"],
                        "properties": {
                            "symbol": id, "power_symbols": ids,
                            "role": {"enum": ["input", "output"]},
                            "locked": {"type": "boolean", "default": false}
                        }
                    }
                },
                "feedback_links": {
                    "type": "array", "uniqueItems": true, "maxItems": MAX_NODES,
                    "items": {"type": "object", "required": ["from", "to"],
                        "properties": {"from": pin, "to": pin}
                    }
                }
            }
        }),
        |args, _ctx| async move { handle_preview_block_order(args) }
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    schematic: &'a str,
    #[serde(borrow)]
    blocks: Vec<Block<'a>>,
    #[serde(default, borrow)]
    connectors: Vec<Connector<'a>>,
    #[serde(default, borrow)]
    feedback_links: Vec<Feedback<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Block<'a> {
    #[serde(borrow)]
    anchor: SymbolId<'a>,
    members: Vec<SymbolId<'a>>,
    #[serde(default)]
    series_members: Vec<SymbolId<'a>>,
    #[serde(default)]
    note_uuids: Vec<&'a str>,
    #[serde(default)]
    shape_uuids: Vec<&'a str>,
    #[serde(default)]
    locked: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Connector<'a> {
    #[serde(borrow)]
    symbol: SymbolId<'a>,
    #[serde(default)]
    power_symbols: Vec<SymbolId<'a>>,
    role: Option<ConnectorRole>,
    #[serde(default)]
    locked: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ConnectorRole {
    Input,
    Output,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feedback<'a> {
    #[serde(borrow)]
    from: PortId<'a>,
    to: PortId<'a>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct PortId<'a> {
    #[serde(borrow)]
    symbol: SymbolId<'a>,
    pin: &'a str,
}

struct Node<'a> {
    id: SymbolId<'a>,
    reference: &'a str,
    connector: Option<Option<ConnectorRole>>,
    series: Vec<SymbolId<'a>>,
    locked: bool,
}

struct Selection<'a> {
    nodes: Vec<Node<'a>>,
    owners: BTreeMap<&'a str, usize>,
}

impl<'a> Selection<'a> {
    fn new(
        request: &Request<'a>,
        items: &BTreeMap<&'a str, &'a SexpNode>,
        inventory: &'a Inventory<'_>,
    ) -> Result<Self, CallToolResult> {
        let mut nodes = Vec::new();
        let mut owners = BTreeMap::new();
        let mut select = |uuid: &'a str, field: &str, owner| {
            let item = items.get(uuid).ok_or_else(|| stale_item(uuid, field))?;
            if owners.insert(uuid, owner).is_some() {
                return Err(invalid_arg(field, "an item can belong to only one node"));
            }
            Ok(*item)
        };
        let mut symbol = |id: SymbolId<'a>, field: &str, index| {
            select(id.uuid, field, index)?;
            inventory
                .symbol(id)
                .map_err(|reason| invalid_arg(field, &reason))
        };
        for (i, block) in request.blocks.iter().enumerate() {
            let field = format!("blocks[{i}]");
            if block.members.contains(&block.anchor) {
                return Err(invalid_arg(
                    &format!("{field}.members"),
                    "each member must be unique and cannot be the anchor",
                ));
            }
            let anchor = symbol(block.anchor, &format!("{field}.anchor"), i)?;
            for (j, &member) in block.members.iter().enumerate() {
                symbol(member, &format!("{field}.members[{j}]"), i)?;
            }
            let mut series = BTreeSet::new();
            for &id in &block.series_members {
                if !block.members.contains(&id) || !series.insert(id) {
                    return Err(invalid_arg(
                        &format!("{field}.series_members"),
                        "expected unique members of the same block",
                    ));
                }
            }
            nodes.push(Node {
                id: block.anchor,
                reference: &anchor.inst.reference,
                connector: None,
                series: series.into_iter().collect(),
                locked: block.locked,
            });
        }
        for (i, connector) in request.connectors.iter().enumerate() {
            let index = nodes.len();
            let field = format!("connectors[{i}]");
            let part = symbol(connector.symbol, &format!("{field}.symbol"), index)?;
            if !part.is_connector() {
                return Err(invalid_arg(
                    &format!("{field}.symbol"),
                    "expected a connector",
                ));
            }
            for (j, &id) in connector.power_symbols.iter().enumerate() {
                let key = format!("{field}.power_symbols[{j}]");
                if symbol(id, &key, index)?.lib.find("power").is_none() {
                    return Err(invalid_arg(&key, "expected a power symbol"));
                }
            }
            nodes.push(Node {
                id: connector.symbol,
                reference: &part.inst.reference,
                connector: Some(connector.role),
                series: Vec::new(),
                locked: connector.locked,
            });
        }
        for (i, block) in request.blocks.iter().enumerate() {
            for (kind, uuids) in [
                ("note_uuids", &block.note_uuids),
                ("shape_uuids", &block.shape_uuids),
            ] {
                for (j, &uuid) in uuids.iter().enumerate() {
                    let field = format!("blocks[{i}].{kind}[{j}]");
                    let item = select(uuid, &field, i)?;
                    let valid = if kind == "note_uuids" {
                        item.head() == Some("text")
                    } else {
                        matches!(
                            item.head(),
                            Some("rectangle" | "polyline" | "arc" | "circle" | "bezier")
                        )
                    };
                    if !valid {
                        return Err(invalid_arg(&field, "UUID has the wrong placed item type"));
                    }
                }
            }
        }
        for (index, link) in request.feedback_links.iter().enumerate() {
            for (end, port) in [("from", &link.from), ("to", &link.to)] {
                let field = format!("feedback_links[{index}].{end}");
                if !items.contains_key(port.symbol.uuid) {
                    return Err(stale_item(port.symbol.uuid, &field));
                }
                if !nodes.iter().any(|node| node.id == port.symbol) {
                    return Err(invalid_arg(&field, "expected a selected node identity"));
                }
                if inventory
                    .symbol(port.symbol)
                    .ok()
                    .and_then(|part| part.pin(port.pin))
                    .is_none()
                {
                    return Err(invalid_arg(
                        &format!("{field}.pin"),
                        "pin does not exist in the selected unit",
                    ));
                }
            }
        }
        Ok(Self { nodes, owners })
    }
}

/// Name the top-level argument that failed to deserialize.
fn invalid_section(args: &Value) -> &'static str {
    let fails = |key: &str, parse: fn(&Value) -> bool| args.get(key).is_some_and(|v| !parse(v));
    if fails("connectors", |v| Vec::<Connector>::deserialize(v).is_ok()) {
        "connectors"
    } else if fails("feedback_links", |v| {
        Vec::<Feedback>::deserialize(v).is_ok()
    }) {
        "feedback_links"
    } else {
        "blocks"
    }
}

fn handle_preview_block_order(args: &Value) -> anyhow::Result<CallToolResult> {
    let path = get_path(args, "schematic")?;
    let request = match Request::deserialize(args) {
        Ok(request) => request,
        Err(error) => return Ok(invalid_arg(invalid_section(args), error.to_string())),
    };
    if request.blocks.is_empty() || request.blocks.len() + request.connectors.len() > MAX_NODES {
        return Ok(invalid_arg(
            "blocks",
            format!("select 1 to {MAX_NODES} nodes in total"),
        ));
    }
    let (source, tree) = match read_saved_sheet(&path) {
        Ok(sheet) => sheet,
        Err(error) => return Ok(error),
    };
    let items = match placed_items(&tree) {
        Ok(items) => items,
        Err(error) => return Ok(error),
    };
    let mut report = json!({
        "source": "saved_file", "schematic": request.schematic,
        "revision": crate::hex::sha256_hex(source.as_bytes()),
        "status": "blocked", "blockers": [], "edges": [], "ignored_edges": [],
        "comparison": null, "plan": null
    });
    let inventory = match Inventory::new(&tree) {
        Ok(inventory) => inventory,
        Err(reason) => {
            report["blockers"] = json!([reason]);
            return Ok(CallToolResult::json(&report));
        }
    };
    let selection = match Selection::new(&request, &items, &inventory) {
        Ok(selection) => selection,
        Err(error) => return Ok(error),
    };
    let edges = match graph::edges(&inventory, &selection, &request.feedback_links, &mut report) {
        Ok(edges) => edges,
        Err(reason) => {
            report["blockers"] = json!([reason]);
            return Ok(CallToolResult::json(&report));
        }
    };
    let columns = match graph::columns(&edges, &selection) {
        Ok(columns) => columns,
        Err(reason) => {
            report["blockers"] = json!([reason]);
            return Ok(CallToolResult::json(&report));
        }
    };
    let result = (|| {
        let drawing = drawing::Drawing::from_sheet(&tree, &inventory, &selection, &edges)
            .map_err(|reason| vec![reason])?;
        let page = SheetBounds::new(&path, &tree)
            .map_err(|reason| vec![format!("cannot resolve the drawing sheet: {reason}")])?;
        let placement = placement::pack(&tree, &page, &selection, &drawing, &columns)
            .map_err(|reason| vec![reason])?;
        report["nodes"] = json!(selection.nodes.iter().enumerate().map(|(index, node)| {
            let bounds = |b: copperpour_sexp::schematic::SymbolBounds| {
                json!({"x_min": b.min_x, "y_min": b.min_y, "x_max": b.max_x, "y_max": b.max_y})
            };
            json!({
                "symbol": node.id, "reference": node.reference, "column_index": columns[index],
                "locked": node.locked, "before_mm": bounds(placement.before[index]),
                "after_mm": bounds(placement.after[index]),
            })
        }).collect::<Vec<_>>());
        let (candidate, plan) = trial::build(&tree, &selection, &drawing, &placement, &page)
            .map_err(|reason| vec![reason])?;
        let (comparison, exclusions) =
            accept_candidate(&tree, &candidate, &[], page.label_ratios())?;
        report["comparison"] = comparison.json();
        report["comparison"]["excluded_supply_stubs"] = exclusions;
        if candidate != tree && comparison.verdict != Some("improved") {
            return Err(vec![
                "trial does not improve the shared layout score".into(),
            ]);
        }
        if candidate == tree {
            report["status"] = json!("unchanged");
        } else {
            report["status"] = json!("improved");
            report["plan"] = plan;
        }
        Ok(())
    })();
    if let Err(blockers) = result {
        report["blockers"] = json!(blockers);
    }
    Ok(CallToolResult::json(&report))
}
