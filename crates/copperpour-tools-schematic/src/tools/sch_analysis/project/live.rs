//! The nets of the schematic KiCad 11 has open, unsaved changes included
//! (#1883). KiCad lists each pin by sheet and UUID. What the pin is comes from
//! the text of its open sheet, read right after the netlist.

use super::pin_map::footprint_pads;
use super::{
    DrawnPin, PadPins, Pin, ProjectNets, State, pad_numbers, pin_paths, refuse_child, unavailable,
};
use crate::mcp::{error::ToolErrorKind, protocol::CallToolResult};
use crate::tools::erc_live::reference;
use crate::tools::live_schematic::{self, Request, instance};
use crate::tools::sch_label_rename::unescaped;
use crate::tools::{
    ToolContext, is_power_symbol_reference, resolve_schematic_ownership, with_ipc_classified,
};
use copperpour_ipc::ApiStatusError;
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi::common::ApiStatusCode;
use copperpour_ipc::proto::kiapi::schematic::types::SchematicNet;
use copperpour_sexp::SexpNode;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, btree_map::Entry};
use std::path::Path;

const NETLIST: Request = Request {
    operation: "live_netlist",
    does: "read the netlist",
    not_done: "Nothing was read.",
    instead: "read the saved project",
    result: "netlist",
};

/// More numbers than this in one stacked pad are a typing mistake.
const MOST_PADS: usize = 10_000;

/// The open schematic's nets, and the text of each sheet they have pins on.
struct Open {
    nets: Vec<SchematicNet>,
    sheets: BTreeMap<String, SexpNode>,
}

/// The nets of the project whose root sheet is `root`, as it is open.
pub(super) async fn read(
    ctx: &ToolContext,
    root: &Path,
) -> anyhow::Result<Result<ProjectNets, CallToolResult>> {
    match resolve_schematic_ownership(root) {
        Ok(Some(owner)) => {
            if let Err(refusal) = refuse_child(root, &owner) {
                return Ok(Err(refusal));
            }
        }
        Ok(None) => {}
        Err(error) => return Ok(Err(error.into_tool_result())),
    }
    let path = root.to_path_buf();
    let open = with_ipc_classified(ctx.ipc_endpoint(), move |client| fetch(client, &path)).await?;
    Ok(match open {
        Ok(open) => open.and_then(|open| project_nets(root, &open)),
        Err(failure) => Err(live_schematic::failed(&failure, &NETLIST)),
    })
}

pub(super) fn provenance(answer: &mut Value, root: &Path) {
    let detail = "KiCad gave the netlist of the schematic it has open, over its IPC API. \
                  References and pin numbers are from its sheets as read after the netlist.";
    live_schematic::provenance(answer, root, "netlist", detail);
}

fn fetch(client: &KiCadIpcClient, root: &Path) -> anyhow::Result<Result<Open, CallToolResult>> {
    let (_, document) = match live_schematic::open(client, root, &NETLIST)? {
        Ok(open) => open,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let nets = client.schematic_netlist_in(document.clone())?;
    let mut sheets = BTreeMap::new();
    for path in nets
        .iter()
        .flat_map(|net| &net.sheets)
        .filter_map(|s| s.path.as_ref())
    {
        if let Entry::Vacant(sheet) = sheets.entry(instance(path)) {
            match live_schematic::read_sheet(client, &document, Some(path.clone())) {
                Ok(text) => sheet.insert(text),
                // KiCad's answer for a sheet it no longer has.
                Err(error)
                    if ApiStatusError::from_error(&error)
                        .is_some_and(|s| s.code == ApiStatusCode::AsBadRequest as i32) =>
                {
                    return Ok(Err(changed(root)));
                }
                Err(error) => return Err(error),
            };
        }
    }
    Ok(Ok(Open { nets, sheets }))
}

fn project_nets(root: &Path, open: &Open) -> Result<ProjectNets, CallToolResult> {
    let files: Vec<_> = open.sheets.values().map(|sheet| (root, sheet)).collect();
    let sheets: Vec<_> = open.sheets.keys().cloned().zip(0..).collect();
    let (paths, _) = pin_paths(&files, &sheets, State::Live)?;
    let mut ids = HashMap::new();
    for (sheet, tree) in &open.sheets {
        for symbol in tree.find_all("symbol") {
            let reference = reference(symbol, sheet).unwrap_or_default();
            for pin in symbol.find_all("pin") {
                let number = pin.get(1).and_then(SexpNode::as_str);
                if let (Some(number), Some(id)) = (number, pin.find_str("uuid")) {
                    ids.insert(
                        (sheet.as_str(), id),
                        (reference.to_owned(), number.to_owned()),
                    );
                }
            }
        }
    }
    let mut pads = PadPins::new();
    let mut padless = BTreeSet::new();
    let mut footprints = HashMap::new();
    let mut nets = BTreeMap::new();
    let mut net_of = HashMap::<Pin, String>::new();
    for net in &open.nets {
        let name = unescaped(&net.name);
        let mut on_net = BTreeSet::new();
        for sheet in &net.sheets {
            let path = sheet.path.as_ref().map(instance).unwrap_or_default();
            for id in &sheet.items {
                let pin = ids
                    .get(&(path.as_str(), id.value.as_str()))
                    .ok_or_else(|| changed(root))?;
                if is_power_symbol_reference(&pin.0) {
                    continue;
                }
                let placed = paths.get(pin).ok_or_else(|| changed(root))?;
                for pad in &placed.pads {
                    let numbers = pad_numbers(pad, MOST_PADS + 1);
                    if numbers.len() > MOST_PADS {
                        let reason = format!("{} pad {pad} stands for too many pads", pin.0);
                        return Err(unavailable(State::Live, reason));
                    }
                    // As in KiCad's export, which leaves these pins out.
                    let no_pad = placed.unmapped.iter().any(|footprint| {
                        let drawn = footprints
                            .entry(footprint)
                            .or_insert_with(|| footprint_pads(footprint, root));
                        !drawn.is_empty() && !numbers.iter().any(|number| drawn.contains(number))
                    });
                    for number in numbers {
                        let label = if *pad == pin.1 { &number } else { &pin.1 };
                        let key = (pin.0.clone(), number.clone());
                        let other = net_of.insert(key.clone(), name.clone());
                        if let Some(other) = other.filter(|other| *other != name) {
                            let reason = format!(
                                "{} pad {number} is on two nets, {other} and {name}",
                                pin.0
                            );
                            return Err(unavailable(State::Live, reason));
                        }
                        let drawn = DrawnPin {
                            name: placed.name.clone(),
                            sheets: placed.sheets.clone(),
                            on_rail: placed.on_rail,
                        };
                        pads.entry(key.clone())
                            .or_default()
                            .insert(label.clone(), drawn);
                        if no_pad {
                            padless.insert(key.clone());
                        }
                        on_net.insert(key);
                    }
                }
            }
        }
        if nets.insert(name.clone(), on_net).is_some() {
            return Err(unavailable(
                State::Live,
                format!("Repeated KiCad net name {name}"),
            ));
        }
    }
    Ok(ProjectNets {
        state: State::Live,
        pads,
        padless,
        nets,
        parts: BTreeMap::new(),
        no_connect: Default::default(),
        power_pins: Default::default(),
        power_symbols: Default::default(),
    })
}

/// KiCad listed a sheet or pin that it no longer has.
fn changed(root: &Path) -> CallToolResult {
    let shown = root.display().to_string();
    CallToolResult::error_kind(
        ToolErrorKind::Conflict {
            paths: vec![shown.clone()],
        },
        format!("The schematic {shown} changed in KiCad while its netlist was read. Retry."),
    )
}

#[cfg(all(test, unix))]
#[path = "live_tests.rs"]
mod tests;
