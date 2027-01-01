//! `copy_routing_pattern` on the board KiCad holds (#2113). KiCad's text of the
//! board gives the plan, as the file does for a closed one. The copies are
//! KiCad's own messages of the planned items.

use super::{NEW_COPPER_UNDONE, conflicts_result, listed_reasons, written};
use crate::mcp::protocol::CallToolResult;
use crate::tools::invalid_arg;
use crate::tools::pcb_board_outline::{beyond_board_limit, board_coordinate_nm};
use crate::tools::pcb_copper_check::{self, PlannedCopper};
use crate::tools::pcb_routing_items::Item;
use crate::tools::placement::repeat_layout::LiveWire;
use crate::tools::verification::{RoutingCopy, plan_routing_copy};
use anyhow::Context as _;
use copperpour_ipc::client::KiCadIpcClient;
use copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::path::Path;

const OPERATION: &str = "copy_routing_pattern";
const UNDO: &str = "Copy routing pattern";

pub(crate) fn copy_on_open_board(
    client: &KiCadIpcClient,
    document: DocumentSpecifier,
    board: &Path,
    copy: &RoutingCopy,
) -> anyhow::Result<CallToolResult> {
    let Some(dx) = board_coordinate_nm(copy.dx) else {
        return Ok(invalid_arg("dest_x", beyond_board_limit(copy.dx)));
    };
    let Some(dy) = board_coordinate_nm(copy.dy) else {
        return Ok(invalid_arg("dest_y", beyond_board_limit(copy.dy)));
    };
    let text = client.save_document_to_string_in(document.clone())?;
    client.check_staged_read(OPERATION)?;
    let planned = match plan_routing_copy(board, &text, copy) {
        Ok(planned) => planned,
        Err(refusal) => return Ok(refusal),
    };
    if planned.sources.is_empty() {
        return Ok(CallToolResult::json(&copy.reply(&planned, &[])));
    }

    let mut held = HashMap::new();
    for message in client.get_items_by_id_in(document.clone(), &planned.sources)? {
        if let Some(item) = Item::decode(&message)? {
            held.insert(item.id().unwrap_or_default().to_string(), (item, message));
        }
    }
    let (mut items, mut copper) = (Vec::new(), Vec::new());
    for source in &planned.sources {
        let (item, message) = held
            .remove(source)
            .with_context(|| format!("KiCad did not send {source}, which its board text has"))?;
        let wire = LiveWire::decode(&message)?.context("not a track, arc or via")?;
        let net = copy
            .net_map
            .get(item.net())
            .map_or(item.net(), String::as_str);
        let mut copied = wire.copied(net, 0.0, (dx, dy));
        copper.extend(PlannedCopper::from_message(
            format!("copy of {source}"),
            &copied,
        )?);
        client.keep_unread_fields_of(source, &mut copied)?;
        items.push(copied);
    }

    let check =
        pcb_copper_check::check_planned(client, document.clone(), &copper, &HashSet::new())?;
    if check.has_conflicts() {
        let message = format!(
            "{OPERATION} refused: {}. Nothing was written. Copper of two nets that touch is one \
             short, and KiCad can hide it by moving one of them to the other's net. A pad with no \
             net is shorted too. Choose another destination, name the destination's nets in \
             net_map, or clear that copper, then copy again.",
            listed_reasons(&check.conflict_reasons())
        );
        return Ok(conflicts_result(OPERATION, message, &check));
    }
    let not_copied = client.settings_not_copied(&text, &planned.sources)?;
    let write = client.create_copper_in(document, UNDO, items)?;
    let stored = match written(OPERATION, write, NEW_COPPER_UNDONE) {
        Ok(stored) => stored,
        Err(refusal) => return Ok(refusal),
    };
    client.note_settings_lost(not_copied);
    let uuids: Vec<String> = stored
        .iter()
        .filter_map(|message| Some(Item::decode(message).ok()??.id()?.to_string()))
        .collect();
    let mut reply = copy.reply(&planned, &uuids);
    reply["source"] = json!("ipc_readback");
    reply["undo"] = json!(format!(
        "One KiCad undo step ('{UNDO}') removes the copies. The board was not saved."
    ));
    reply["copper_check"] = check.report();
    Ok(CallToolResult::json(&reply))
}
