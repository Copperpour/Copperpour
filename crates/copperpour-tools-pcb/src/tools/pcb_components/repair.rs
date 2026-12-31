//! Corrupted footprint repair (`repair_corrupted_footprints`, issue #244).

use super::footprint_data::{
    extract_field_placement, extract_graphic_definitions, extract_pad_definitions,
    resolve_footprint_source,
};
use crate::hex::encode_hex;
use crate::mcp::protocol::CallToolResult;
use crate::tools::pcb_board::{BoardWrite, attempt_ipc_write};
use crate::tools::{ToolContext, get_path, require_array};
use anyhow::Context;
use copperpour_ipc::client::KiCadIpcClient;
use prost::Message;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;

pub(super) fn footprint_instance_reference(
    footprint: &copperpour_ipc::proto::kiapi::board::types::FootprintInstance,
) -> String {
    footprint
        .reference_field
        .as_ref()
        .and_then(|field| field.text.as_ref())
        .and_then(|text| text.text.as_ref())
        .map(|text| text.text.clone())
        .unwrap_or_default()
}

pub(super) fn issue_244_phantom_pad(pad: &copperpour_ipc::proto::kiapi::board::types::Pad) -> bool {
    use copperpour_ipc::proto::kiapi;

    let layerless = pad
        .pad_stack
        .as_ref()
        .is_none_or(|stack| stack.layers.is_empty());
    // Once an affected board is saved, KiCad can materialise proto3's empty
    // pad defaults as a PTH pad on *.Cu with a 1 nm drill. That is still #244,
    // not a real hole. The plan additionally requires a one-for-one missing
    // library graphic and an exact match of every legitimate library pad, so
    // a genuine unnumbered mechanical pad cannot be removed by this test.
    let normalised_zero_drill = pad.r#type == kiapi::board::types::PadType::PtPth as i32
        && pad
            .pad_stack
            .as_ref()
            .and_then(|stack| stack.drill.as_ref())
            .and_then(|drill| drill.diameter.as_ref())
            .is_some_and(|diameter| {
                diameter.x_nm.unsigned_abs() <= 1_000 && diameter.y_nm.unsigned_abs() <= 1_000
            });
    pad.number.is_empty()
        // KiCad may normalise an absent proto net into an empty Net message
        // when the board is saved and reloaded. Neither form names copper.
        && pad.net.as_ref().is_none_or(|net| net.name.is_empty())
        && (layerless || normalised_zero_drill)
}

pub(super) fn issue_244_counts(
    footprint: &copperpour_ipc::proto::kiapi::board::types::FootprintInstance,
) -> anyhow::Result<(usize, usize, BTreeMap<String, usize>)> {
    use copperpour_ipc::proto::kiapi;

    let definition = footprint
        .definition
        .as_ref()
        .context("board footprint has no library definition")?;
    let mut phantom_pads = 0usize;
    let mut graphic_shapes = 0usize;
    let mut legitimate_pad_numbers = BTreeMap::new();
    for child in &definition.items {
        if copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
            let pad = kiapi::board::types::Pad::decode(child.value.as_slice())
                .context("footprint declares a pad that cannot be decoded")?;
            if issue_244_phantom_pad(&pad) {
                phantom_pads += 1;
            } else {
                *legitimate_pad_numbers.entry(pad.number).or_insert(0) += 1;
            }
        } else if copperpour_ipc::builders::any_is(child, "kiapi.board.types.BoardGraphicShape") {
            graphic_shapes += 1;
        }
    }
    Ok((phantom_pads, graphic_shapes, legitimate_pad_numbers))
}

/// Replace only a footprint definition's mixed child list with a clean copy
/// built from its library. Everything owned by the placed instance — KIID,
/// placement, symbol path, flags and fields — stays on the original message.
/// Named/legitimate pads keep their live KIID, net and lock state by number;
/// only #244's anonymous, layerless pads disappear.
pub(super) fn merge_clean_footprint_children(
    current: &prost_types::Any,
    clean: &prost_types::Any,
) -> anyhow::Result<prost_types::Any> {
    use copperpour_ipc::proto::kiapi;

    let mut current = kiapi::board::types::FootprintInstance::decode(current.value.as_slice())
        .context("KiCad returned an invalid current footprint")?;
    let mut clean = kiapi::board::types::FootprintInstance::decode(clean.value.as_slice())
        .context("the library produced an invalid clean footprint")?;
    let current_definition = current
        .definition
        .as_mut()
        .context("current footprint has no library definition")?;
    let clean_definition = clean
        .definition
        .as_mut()
        .context("clean footprint has no library definition")?;

    // #244 changed only BoardGraphicShape children into Pad children. BoardText
    // and any future non-shape child types survived and may contain deliberate
    // per-board customisation, so retain those exact live messages rather than
    // replacing the whole mixed child list from the library.
    let preserved_non_shapes = current_definition
        .items
        .iter()
        .filter(|child| {
            !copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad")
                && !copperpour_ipc::builders::any_is(child, "kiapi.board.types.BoardGraphicShape")
        })
        .cloned()
        .collect::<Vec<_>>();

    let mut current_pads: BTreeMap<String, VecDeque<kiapi::board::types::Pad>> = BTreeMap::new();
    for child in &current_definition.items {
        if !copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
            continue;
        }
        let pad = kiapi::board::types::Pad::decode(child.value.as_slice())
            .context("current footprint declares a pad that cannot be decoded")?;
        if !issue_244_phantom_pad(&pad) {
            current_pads
                .entry(pad.number.clone())
                .or_default()
                .push_back(pad);
        }
    }

    let mut clean_items = Vec::new();
    for mut child in std::mem::take(&mut clean_definition.items) {
        if !copperpour_ipc::builders::any_is(&child, "kiapi.board.types.Pad") {
            if copperpour_ipc::builders::any_is(&child, "kiapi.board.types.BoardGraphicShape") {
                clean_items.push(child);
            }
            continue;
        }
        let mut pad = kiapi::board::types::Pad::decode(child.value.as_slice())
            .context("clean footprint declares a pad that cannot be decoded")?;
        let preserved = current_pads
            .get_mut(&pad.number)
            .and_then(VecDeque::pop_front)
            .with_context(|| {
                format!(
                    "clean library footprint has pad '{}' that the board footprint does not",
                    pad.number
                )
            })?;
        pad.id = preserved.id;
        pad.net = preserved.net;
        pad.locked = preserved.locked;
        child = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
        clean_items.push(child);
    }
    let leftovers = current_pads
        .iter()
        .filter(|(_, pads)| !pads.is_empty())
        .map(|(number, pads)| format!("'{number}' x{}", pads.len()))
        .collect::<Vec<_>>();
    if !leftovers.is_empty() {
        anyhow::bail!(
            "board footprint has legitimate pads absent from the library: {}",
            leftovers.join(", ")
        );
    }

    clean_items.extend(preserved_non_shapes);
    current_definition.items = clean_items;
    Ok(copperpour_ipc::builders::pack_any(
        &current,
        "kiapi.board.types.FootprintInstance",
    ))
}

pub(super) fn merge_corrupted_footprint_candidate(
    reference: &str,
    kiid: &str,
    current: &prost_types::Any,
    clean: &prost_types::Any,
    diagnostics: &mut Vec<serde_json::Value>,
) -> Option<prost_types::Any> {
    match merge_clean_footprint_children(current, clean) {
        Ok(repaired) => Some(repaired),
        Err(error) => {
            diagnostics.push(json!({
                "reference": reference,
                "kiid": kiid,
                "code": "repair_merge_failed",
                "message": format!("{error:#}")
            }));
            None
        }
    }
}

/// KiCad's nil KIID as it sends it (`KIID::AsStdString` of `niluuid`).
const NIL_KIID: &str = "00000000-0000-0000-0000-000000000000";

pub(super) struct CorruptedFootprintRepair {
    /// The footprint's KIID, which tells it apart on read-back from others
    /// with the same reference (#1663).
    kiid: String,
    reference: String,
    footprint: String,
    phantom_pads: usize,
    restored_graphics: usize,
    expected_graphics: usize,
    expected_layer: i32,
    repaired_item: prost_types::Any,
}

pub(super) fn repair_plan_revision(
    board: &Path,
    repairs: &[CorruptedFootprintRepair],
    source_digests: &[(String, Vec<u8>)],
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(board.as_os_str().as_encoded_bytes());
    for repair in repairs {
        hasher.update(repair.reference.as_bytes());
        hasher.update(repair.footprint.as_bytes());
        hasher.update(&repair.repaired_item.value);
    }
    for (reference, source) in source_digests {
        hasher.update(reference.as_bytes());
        hasher.update(source);
    }
    encode_hex(&hasher.finalize())
}

pub(super) async fn handle_repair_corrupted_footprints(
    args: &serde_json::Value,
    ctx: &ToolContext,
) -> anyhow::Result<CallToolResult> {
    use copperpour_ipc::proto::kiapi;

    let board = get_path(args, "board")?;
    let dry_run = args["dry_run"].as_bool().unwrap_or(true);
    let expected_revision = args["expected_plan_revision"].as_str().map(str::to_string);
    if !dry_run && expected_revision.is_none() {
        return Ok(CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::InvalidArgument {
                field: "expected_plan_revision".to_string(),
                reason: "required when dry_run is false".to_string(),
            },
            "Apply requires the plan revision returned by a current dry run.",
        ));
    }

    let selected = if args
        .get("references")
        .is_none_or(serde_json::Value::is_null)
    {
        None
    } else {
        let values = match require_array(args, "references") {
            Ok(values) => values,
            Err(error) => return Ok(error),
        };
        let mut selected = HashSet::new();
        for (index, value) in values.iter().enumerate() {
            let Some(reference) = value.as_str().filter(|reference| !reference.is_empty()) else {
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "references".to_string(),
                        reason: format!("item {index} must be a non-empty string"),
                    },
                    format!("Argument 'references' item {index} must be a non-empty string"),
                ));
            };
            if !selected.insert(reference.to_string()) {
                return Ok(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::InvalidArgument {
                        field: "references".to_string(),
                        reason: format!("duplicate reference '{reference}'"),
                    },
                    format!("Argument 'references' contains duplicate '{reference}'"),
                ));
            }
        }
        Some(selected)
    };

    let board_for_ipc = board.clone();
    let expected_for_ipc = expected_revision.clone();
    let outcome = attempt_ipc_write(
        ctx,
        &board,
        "legacy footprint repair",
        move |client| {
            let document = client.find_open_board(&board_for_ipc)?;
            let items = client.get_items_in(
                document.clone(),
                kiapi::common::types::KiCadObjectType::KotPcbFootprint,
            )?;
            let mut seen = HashSet::new();
            let mut repairs = Vec::new();
            let mut source_digests = Vec::new();
            let mut diagnostics = Vec::new();
            let mut not_carried = Vec::new();
            let mut not_carried_seen = HashSet::new();
            let mut kiid_counts: HashMap<String, usize> = HashMap::new();
            let mut kicad_version: Option<copperpour_ipc::IpcKiCadVersion> = None;
            let mut board_copper_stack: Option<copperpour_sexp::layers::CopperStack> = None;

            for item in items {
                let footprint = kiapi::board::types::FootprintInstance::decode(
                    item.value.as_slice(),
                )
                .context("KiCad returned an invalid footprint instance")?;
                // Diagnostics and candidates carry the footprint's KIID too:
                // footprints can share a reference (#1663).
                let kiid = footprint
                    .id
                    .as_ref()
                    .map_or_else(String::new, |id| id.value.clone());
                *kiid_counts.entry(kiid.clone()).or_default() += 1;
                let reference = footprint_instance_reference(&footprint);
                if reference.is_empty()
                    || selected
                        .as_ref()
                        .is_some_and(|selected| !selected.contains(&reference))
                {
                    continue;
                }
                seen.insert(reference.clone());
                let (phantom_pads, current_graphics, board_pad_numbers) =
                    issue_244_counts(&footprint)?;
                if phantom_pads == 0 {
                    continue;
                }

                // Read from this item, never looked up by reference: footprints
                // that share a reference (`REF**` before annotation, copies)
                // each keep their own library entry, placement and side (#1663).
                let summary = KiCadIpcClient::ipc_footprint(&footprint);
                let source = match resolve_footprint_source(&summary.footprint, &board_for_ipc) {
                    Ok(source) => source,
                    Err(error) => {
                        diagnostics.push(json!({
                            "reference": reference,
                            "kiid": kiid,
                            "code": "library_resolution_failed",
                            "message": format!("{error:#}")
                        }));
                        continue;
                    }
                };
                let pads = match extract_pad_definitions(&source) {
                    Ok(pads) => pads,
                    Err(error) => {
                        diagnostics.push(json!({
                            "reference": reference,
                            "kiid": kiid,
                            "code": "library_pad_parse_failed",
                            "message": format!("{error:#}")
                        }));
                        continue;
                    }
                };
                let graphics = match extract_graphic_definitions(&source) {
                    Ok(graphics) => graphics,
                    Err(error) => {
                        diagnostics.push(json!({
                            "reference": reference,
                            "kiid": kiid,
                            "code": "library_graphic_parse_failed",
                            "message": format!("{error:#}")
                        }));
                        continue;
                    }
                };
                let expected_graphics = graphics
                    .iter()
                    .filter(|graphic| {
                        !matches!(graphic, copperpour_ipc::IpcGraphicDefinition::Text { .. })
                    })
                    .count();
                let restored_graphics = expected_graphics.saturating_sub(current_graphics);
                let library_pad_numbers = pads.iter().fold(BTreeMap::new(), |mut counts, pad| {
                    *counts.entry(pad.number.clone()).or_insert(0) += 1;
                    counts
                });
                if phantom_pads != restored_graphics || board_pad_numbers != library_pad_numbers {
                    diagnostics.push(json!({
                        "reference": reference,
                        "kiid": kiid,
                        "code": "signature_mismatch",
                        "message": format!(
                            "found {phantom_pads} anonymous layerless pads but the library is missing {restored_graphics} drawing shapes; legitimate board pads and library pads must also match exactly"
                        )
                    }));
                    continue;
                }

                let root = copperpour_sexp::parse_sexp(&source)
                    .context("invalid footprint S-expression")?;
                let pad_nodes = root.find_all("pad");
                // Mirror before reading pad settings, asking KiCad's version, or
                // emitting not_carried: a footprint refused as
                // unsupported_library_footprint is not rebuilt, emits no
                // not_carried entries, and needs no KiCad version read.
                let expected_layer = footprint.layer;
                let on_back = expected_layer == kiapi::board::types::BoardLayer::BlBCu as i32;
                let (pads, graphics) = if on_back {
                    let stack = match board_copper_stack {
                        Some(stack) => stack,
                        None => {
                            let copper =
                                client.get_enabled_layers_in(document.clone())?.copper_layer_count;
                            let stack = copperpour_sexp::layers::CopperStack::new(copper)?;
                            board_copper_stack = Some(stack);
                            stack
                        }
                    };
                    let mirrored_pads = pads
                        .iter()
                        .map(|pad| crate::tools::pcb_footprint_update::mirror_pad(pad, stack))
                        .collect::<anyhow::Result<Vec<_>>>();
                    let mirrored_graphics = graphics
                        .iter()
                        .map(|graphic| {
                            crate::tools::pcb_footprint_update::mirror_graphic(graphic, stack)
                        })
                        .collect::<anyhow::Result<Vec<_>>>();
                    match (mirrored_pads, mirrored_graphics) {
                        (Ok(pads), Ok(graphics)) => (pads, graphics),
                        (Err(error), _) | (_, Err(error)) => {
                            diagnostics.push(json!({
                                "reference": reference,
                                "kiid": kiid,
                                "code": "unsupported_library_footprint",
                                "message": format!("{error:#}")
                            }));
                            continue;
                        }
                    }
                } else {
                    (pads, graphics)
                };
                let masked_copper =
                    crate::tools::library_footprint::masked_copper_count(&graphics) > 0;
                let pad_properties =
                    crate::tools::library_footprint::pad_properties(&pad_nodes, pads.len())?;
                let pad_zones = crate::tools::library_footprint::pad_zones(&root, &pad_nodes)?;
                let pad_margins = crate::tools::library_footprint::pad_margins(&root, &pad_nodes)?;
                let has_fab_props = pad_properties
                    .iter()
                    .any(|p| *p != crate::tools::library::PadFabricationProperty::None);
                let carry_10_0_7 = if has_fab_props || masked_copper {
                    let kicad = match &kicad_version {
                        Some(v) => v,
                        None => {
                            let v = client.get_kicad_version()?;
                            kicad_version.insert(v)
                        }
                    };
                    let carries = crate::tools::library_footprint::carries_kicad_10_0_7_fields(kicad);
                    if !carries {
                        for reason in crate::tools::library_footprint::not_carried_10_0_7_reasons(
                            &pad_properties,
                            &pads,
                            &[],
                            &graphics,
                            kicad,
                        ) {
                            let entry = format!("{reference} ({}): {reason}", summary.footprint);
                            if not_carried_seen.insert(entry.clone()) {
                                not_carried.push(entry);
                            }
                        }
                    }
                    carries
                } else {
                    false
                };
                for reason in crate::tools::library_footprint::unsupported_features(&root)? {
                    let entry = format!("{reference} ({}): {reason}", summary.footprint);
                    if not_carried_seen.insert(entry.clone()) {
                        not_carried.push(entry);
                    }
                }

                let mut clean = KiCadIpcClient::build_footprint_item(
                    &summary.footprint,
                    &summary.reference,
                    &summary.value,
                    &pads,
                    &crate::tools::library_footprint::graphics_carried(&graphics, carry_10_0_7),
                    &extract_field_placement(&source),
                    summary.position.x,
                    summary.position.y,
                    summary.rotation,
                    // merge_clean_footprint_children keeps the live footprint's
                    // layer and fields and takes only pads and drawing shapes
                    // from clean.
                    "F.Cu",
                )?;
                let mut clean_fp = kiapi::board::types::FootprintInstance::decode(
                    clean.value.as_slice(),
                )?;
                if let Some(definition) = clean_fp.definition.as_mut() {
                    crate::tools::library_footprint::apply_pad_settings_for_side(
                        definition,
                        &pad_properties,
                        &pad_zones,
                        &pad_margins,
                        carry_10_0_7,
                        on_back,
                    )?;
                }
                clean = copperpour_ipc::builders::pack_any(
                    &clean_fp,
                    "kiapi.board.types.FootprintInstance",
                );
                let Some(repaired_item) = merge_corrupted_footprint_candidate(
                    &reference,
                    &kiid,
                    &item,
                    &clean,
                    &mut diagnostics,
                ) else {
                    continue;
                };
                source_digests.push((reference.clone(), source.into_bytes()));
                repairs.push(CorruptedFootprintRepair {
                    kiid: summary.kiid.clone(),
                    reference,
                    footprint: summary.footprint.clone(),
                    phantom_pads,
                    restored_graphics,
                    expected_graphics,
                    expected_layer,
                    repaired_item,
                });
            }

            if let Some(selected) = &selected {
                for reference in selected.difference(&seen) {
                    diagnostics.push(json!({
                        "reference": reference,
                        "code": "reference_not_found",
                        "message": "the requested footprint reference is not present on the open board"
                    }));
                }
            }
            // KiCad writes each repair to the footprint its KIID names
            // (`API_HANDLER_PCB::handleCreateUpdateItemsInternal` through
            // `BOARD::ResolveItem`), and the read-back finds it by that KIID.
            // A board loads with the duplicate KIIDs a hand-edited file
            // gives it; only Tools > Repair Board
            // (`BOARD::RepairDuplicateItemUuids`) replaces them, and it keeps
            // the first. A legacy `(tstamp 0)` loads as the nil KIID
            // (`KIID::KIID(const std::string&)`), which `ResolveItem` never
            // finds, so its update could not land. So a repair whose KIID is
            // empty, nil or shared with another footprint is refused before
            // anything is written (#1663). `ResolveItem` looks the KIID up
            // across every board item, not only footprints, and a hand-edited
            // file can give a group, zone, field or other item the footprint's
            // KIID, some of which KiCad's saved board leaves out (an empty
            // group, a teardrop's UUID). So each KIID is resolved the way the
            // update will resolve it: `GetItemsById` goes through the same
            // `API_HANDLER_PCB::getItemById`, and a KIID that does not resolve
            // to this footprint is refused, naming the item it resolves to.
            let mut resolved_elsewhere: HashMap<String, String> = HashMap::new();
            for repair in &repairs {
                if repair.kiid.is_empty()
                    || repair.kiid == NIL_KIID
                    || kiid_counts.get(&repair.kiid).copied().unwrap_or(0) != 1
                {
                    continue;
                }
                let items =
                    client.get_items_by_id_in(document.clone(), std::slice::from_ref(&repair.kiid))?;
                if let Some(message) = kiid_resolution_refusal(&repair.kiid, &items, &kiid_counts) {
                    resolved_elsewhere.insert(repair.kiid.clone(), message);
                }
            }
            // The repairs go in one `UpdateItems`, where KiCad deserializes
            // each sent footprint onto the board before it looks up the next
            // target (`handleCreateUpdateItemsInternal`), and `FOOTPRINT::Add`
            // caches every child's KIID (`BOARD::CacheItemSubtreeById`). So an
            // item inside one sent footprint that carries another repaired
            // footprint's KIID would take that lookup over, whatever kind of
            // item it is. A child that carries its own footprint's KIID is
            // cached the same way, but its KIID is legitimately in that
            // message too, so the saved board's count below catches it.
            let sent: Vec<(&str, &[u8])> = repairs
                .iter()
                .map(|repair| (repair.kiid.as_str(), repair.repaired_item.value.as_slice()))
                .collect();
            for (kiid, owner) in kiids_carried_by_other_sent_footprints(&sent) {
                resolved_elsewhere.entry(kiid.clone()).or_insert_with(|| {
                    format!(
                        "an item inside the footprint with KIID {owner}, which this repair also sends, carries this footprint's KIID {kiid} too, and KiCad takes it for the footprint once that one is sent, so the repair would update that item; run Tools > Repair Board in KiCad, which keeps each footprint's KIID and gives the other items new ones, then retry; it does not renew a footprint field other than Reference and Value, a point inside a footprint or a table cell, so delete such an item and add it again, or, for a Datasheet or Description field, which KiCad does not let you delete, duplicate the footprint that holds it and delete the original"
                    )
                });
            }
            let board_text = if repairs.is_empty() {
                None
            } else {
                Some(client.save_document_to_string_in(document.clone())?)
            };
            // `GetItemsById` answers from KiCad's id cache, and once an entry
            // is dropped (`BOARD::UncacheItemByPtr`, as when Repair Board
            // renews one of two items that shared the KIID),
            // `BOARD::ResolveItem` scans and finds a footprint before its
            // children. So the KIIDs are also counted in the saved board, as
            // before: a footprint whose KIID another saved item carries, its
            // own children included, is refused.
            let item_kiids = board_text
                .as_deref()
                .and_then(|text| copperpour_sexp::parse_sexp(text).ok())
                .map(|board| {
                    let mut uses = HashMap::new();
                    count_item_kiids(&board, &mut uses);
                    uses
                });
            repairs.retain(|repair| {
                let count = kiid_counts.get(&repair.kiid).copied().unwrap_or(0);
                let nil = repair.kiid == NIL_KIID;
                let elsewhere = resolved_elsewhere.get(&repair.kiid);
                let items = item_kiids
                    .as_ref()
                    .and_then(|uses| uses.get(&repair.kiid))
                    .copied()
                    .unwrap_or(0);
                if !repair.kiid.is_empty()
                    && !nil
                    && count == 1
                    && elsewhere.is_none()
                    && items <= 1
                {
                    return true;
                }
                let message = if repair.kiid.is_empty() {
                    "KiCad listed this footprint without a KIID, so the repair cannot tell it apart from other footprints; run Tools > Repair Board in KiCad, then retry".to_string()
                } else if nil {
                    "KiCad lists this footprint with the nil KIID (a legacy `(tstamp 0)`), which its API cannot update; repair it in KiCad's PCB editor".to_string()
                } else if count > 1 {
                    format!("{count} footprints on the board share this footprint's KIID {}, so the repair cannot tell them apart; run Tools > Repair Board in KiCad to give them their own, then retry", repair.kiid)
                } else if let Some(message) = elsewhere {
                    message.clone()
                } else {
                    format!("{items} items on the board carry this footprint's KIID {}, so KiCad's API could update another item in its place; run Tools > Repair Board in KiCad, which keeps each footprint's KIID and gives the other items new ones, then retry; it does not renew a footprint field other than Reference and Value, a point inside a footprint or a table cell, so delete such an item and add it again, or, for a Datasheet or Description field, which KiCad does not let you delete, duplicate the footprint and delete the original", repair.kiid)
                };
                diagnostics.push(json!({
                    "reference": repair.reference,
                    "kiid": repair.kiid,
                    "code": "ambiguous_footprint_kiid",
                    "message": message,
                }));
                false
            });
            // A repair sends the whole footprint back, which drops its groups
            // (#701) and unlocks its zones (#1792). Read at the dry run and
            // again at apply, by KIID: a footprint that shares its reference
            // with one that owns either is repaired, and only the owner is
            // refused (#1663).
            if let Some(board_text) = &board_text {
                let targets: Vec<(&str, &str)> = repairs
                    .iter()
                    .map(|repair| (repair.reference.as_str(), repair.kiid.as_str()))
                    .collect();
                for (kiid, found) in
                    crate::tools::pcb_footprint_update::owned_group_reasons_by_kiid_in(
                        board_text, "update", &targets,
                    )
                {
                    let mut diagnostic = json!({
                        "reference": found.reference,
                        "code": "footprint_children_not_carried",
                        "message": found.reason,
                    });
                    if let Some(kiid) = kiid {
                        diagnostic["kiid"] = json!(kiid);
                    }
                    diagnostics.push(diagnostic);
                }
            }
            repairs.sort_by(|left, right| {
                (&left.reference, &left.kiid).cmp(&(&right.reference, &right.kiid))
            });
            source_digests.sort();
            let plan_revision = repair_plan_revision(&board_for_ipc, &repairs, &source_digests);
            let candidates = repairs
                .iter()
                .map(|repair| json!({
                    "reference": repair.reference,
                    "kiid": repair.kiid,
                    "footprint": repair.footprint,
                    "phantom_pads_removed": repair.phantom_pads,
                    "drawing_shapes_restored": repair.restored_graphics,
                    "expected_drawing_shapes": repair.expected_graphics
                }))
                .collect::<Vec<_>>();

            if !diagnostics.is_empty() {
                return Ok(Ok(json!({
                    "status": "conflict",
                    "plan_revision": plan_revision,
                    "candidate_count": repairs.len(),
                    "candidates": candidates,
                    "diagnostics": diagnostics,
                    "applied": false
                })));
            }
            if repairs.is_empty() {
                if !dry_run {
                    client.check_staged_read("Repair corrupted footprints")?;
                }
                return Ok(Ok(json!({
                    "status": "noop",
                    "plan_revision": plan_revision,
                    "candidate_count": 0,
                    "candidates": [],
                    "diagnostics": [],
                    "applied": false
                })));
            }
            let repaired_items = repairs
                .iter()
                .map(|repair| repair.repaired_item.clone())
                .collect::<Vec<_>>();
            if dry_run {
                client.note_settings_reset_in(&document, &repaired_items);
                let mut response = json!({
                    "status": "ready",
                    "plan_revision": plan_revision,
                    "candidate_count": repairs.len(),
                    "candidates": candidates,
                    "diagnostics": [],
                    "applied": false
                });
                if !not_carried.is_empty() {
                    response["not_carried"] = json!(not_carried);
                }
                return Ok(Ok(response));
            }
            if expected_for_ipc.as_deref() != Some(plan_revision.as_str()) {
                return Ok(Ok(json!({
                    "status": "conflict",
                    "plan_revision": plan_revision,
                    "candidate_count": repairs.len(),
                    "candidates": candidates,
                    "diagnostics": [{
                        "code": "stale_plan_revision",
                        "message": "The live board or footprint library changed; rerun dry run and apply its new plan revision."
                    }],
                    "applied": false
                })));
            }

            // Each footprint the repair sent with a polygon KiCad holds open until the board is saved and reopened (#949).
            let reopen = repairs
                .iter()
                .filter(|repair| {
                    crate::tools::pcb_footprint_update::sends_open_polygon(&repair.repaired_item)
                })
                .map(|repair| {
                    let mut note =
                        crate::tools::pcb_footprint_update::reopen_for_drc_note(&repair.reference);
                    note["kiid"] = json!(repair.kiid);
                    note
                })
                .collect::<Vec<_>>();
            client.run_commit_checked("Repair legacy-corrupted footprint graphics", |client| {
                client.update_items_in(document.clone(), repaired_items)
            })?;

            let uncertain = |reason: String| {
                Ok(Err(CallToolResult::error_kind(
                    crate::mcp::error::ToolErrorKind::MutationOutcomeUncertain {
                        operation: "repair_corrupted_footprints".to_string(),
                        path: board_for_ipc.display().to_string(),
                        reason: reason.clone(),
                    },
                    format!(
                        "{reason}; inspect the live board and undo history first, \
                         and use Ctrl-Z only if the repair needs reverting and is still the latest undo step"
                    ),
                )))
            };
            let layer_name = |layer: i32| {
                kiapi::board::types::BoardLayer::try_from(layer)
                    .ok()
                    .and_then(copperpour_ipc::builders::layer_name)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("layer({layer})"))
            };
            let updated = match client.get_items_in(
                document,
                kiapi::common::types::KiCadObjectType::KotPcbFootprint,
            ) {
                Ok(updated) => updated,
                Err(error) => {
                    return uncertain(format!(
                        "KiCad committed the repair but post-commit read-back failed: {error:#}"
                    ));
                }
            };
            let expected = repairs
                .iter()
                .map(|repair| {
                    (
                        repair.kiid.as_str(),
                        (
                            repair.reference.as_str(),
                            repair.expected_graphics,
                            repair.expected_layer,
                        ),
                    )
                })
                .collect::<HashMap<_, _>>();
            let mut verified = HashSet::new();
            for item in updated {
                let footprint = match kiapi::board::types::FootprintInstance::decode(
                    item.value.as_slice(),
                ) {
                    Ok(footprint) => footprint,
                    Err(error) => {
                        return uncertain(format!(
                            "KiCad committed the repair but returned an invalid repaired footprint: {error}"
                        ));
                    }
                };
                let kiid = footprint.id.as_ref().map_or("", |id| id.value.as_str());
                let Some(&(reference, expected_graphics, expected_layer)) = expected.get(kiid)
                else {
                    continue;
                };
                let (phantom_pads, graphic_shapes, _) = match issue_244_counts(&footprint) {
                    Ok(counts) => counts,
                    Err(error) => {
                        return uncertain(format!(
                            "KiCad committed the repair for {reference} but read-back could not inspect it: {error:#}"
                        ));
                    }
                };
                if phantom_pads != 0
                    || graphic_shapes != expected_graphics
                    || footprint.layer != expected_layer
                {
                    return uncertain(format!(
                        "KiCad accepted the repair for {reference} but read-back found layer {} \
                         (expected {}), {phantom_pads} phantom pads and \
                         {graphic_shapes}/{expected_graphics} drawing shapes",
                        layer_name(footprint.layer),
                        layer_name(expected_layer),
                    ));
                }
                verified.insert(kiid.to_string());
            }
            if verified.len() != repairs.len() {
                return uncertain(format!(
                    "KiCad accepted {} repairs but only {} repaired footprints were found on read-back",
                    repairs.len(),
                    verified.len()
                ));
            }

            let mut response = json!({
                "status": "applied",
                "plan_revision": plan_revision,
                "candidate_count": repairs.len(),
                "repaired_count": repairs.len(),
                "candidates": candidates,
                "diagnostics": reopen,
                "applied": true,
                "undo": "Ctrl-Z reverses the complete repair."
            });
            if !not_carried.is_empty() {
                response["not_carried"] = json!(not_carried);
            }
            Ok(Ok(response))
        },
    )
    .await?;

    Ok(match outcome {
        BoardWrite::Ipc(Ok(value)) => CallToolResult::json(&value),
        BoardWrite::Ipc(Err(refusal)) => refusal,
        BoardWrite::Refused(result) => result,
        BoardWrite::File(reason) => CallToolResult::error_kind(
            crate::mcp::error::ToolErrorKind::EditorUnavailable {
                editor: "pcb".to_string(),
                reason: reason.premise().to_string(),
            },
            format!(
                "{} repair_corrupted_footprints is live-IPC-only and never edits the board file \
                 directly. Open the requested board in KiCad and retry.",
                reason.premise()
            ),
        ),
    })
}

/// For each footprint in `sent` (KIID, encoded `FootprintInstance`), the
/// KIID of another sent footprint whose message carries it as an item's KIID,
/// wherever: KiCad writes every KIID as a 36-character UUID
/// (`KIID::AsStdString`) in a `KIID` message, and any item inside the message
/// would be cached under it. Linear
/// in the bytes sent.
pub(super) fn kiids_carried_by_other_sent_footprints(
    sent: &[(&str, &[u8])],
) -> BTreeMap<String, String> {
    let targets: HashSet<&str> = sent.iter().map(|(kiid, _)| *kiid).collect();
    let mut carried = BTreeMap::new();
    for (owner, message) in sent {
        for id in uuid_strings(message) {
            if id != *owner && targets.contains(id) {
                carried
                    .entry(id.to_string())
                    .or_insert_with(|| (*owner).to_string());
            }
        }
    }
    carried
}

/// The UUID-shaped strings (`8-4-4-4-12` hex digits) in `bytes` that are
/// encoded as a `kiapi.common.types.KIID`: its `value` is field 1, so the
/// string follows the tag `0x0A` and its length `0x24`. A cross-reference
/// KiCad stores as `${<KIID>:VALUE}` (`BOARD::ConvertCrossReferencesToKIIDs`)
/// is not matched, nor is text that holds only a KIID (`Text.text` is field
/// 5). Text whose own characters spell the frame, a newline then `$`, before
/// a KIID is taken for one: that refuses the repair and writes nothing.
fn uuid_strings(bytes: &[u8]) -> impl Iterator<Item = &str> {
    const LEN: usize = 36;
    const FRAME: [u8; 2] = [0x0A, LEN as u8];
    bytes.windows(FRAME.len() + LEN).filter_map(|window| {
        let (frame, uuid) = window.split_at(FRAME.len());
        let shaped = frame == FRAME
            && uuid.iter().enumerate().all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => *byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            });
        shaped.then(|| std::str::from_utf8(uuid).ok()).flatten()
    })
}

/// Counts, into `uses`, the items in KiCad's serialization of a board that
/// carry each KIID: every `(uuid …)` clause, at any depth (footprints, their
/// pads and fields, groups, tracks, zones and the rest).
fn count_item_kiids(node: &copperpour_sexp::SexpNode, uses: &mut HashMap<String, usize>) {
    let Some(children) = node.children() else {
        return;
    };
    if node.head() == Some("uuid") {
        if let Some(kiid) = node.get(1).and_then(copperpour_sexp::SexpNode::as_str) {
            *uses.entry(kiid.to_string()).or_default() += 1;
        }
        return;
    }
    for child in children {
        count_item_kiids(child, uses);
    }
}

/// Why a repair of the footprint with `kiid` is refused when KiCad's
/// `GetItemsById` for it answers `items`: `None` when it resolves to that
/// footprint alone, which is where the update will land.
///
/// For another item, the message names it and what to do in KiCad. Tools >
/// Repair Board keeps a footprint's KIID and renews the board's other items
/// (`BOARD::RepairDuplicateItemUuids`), but not a footprint field other than
/// Reference and Value, a point inside a footprint, or a table cell: those
/// are deleted and added again, which gives them a new KIID.
pub(super) fn kiid_resolution_refusal(
    kiid: &str,
    items: &[prost_types::Any],
    footprint_kiids: &HashMap<String, usize>,
) -> Option<String> {
    use copperpour_ipc::builders::{any_is, any_type_name};
    use copperpour_ipc::proto::kiapi::board::types::{Field, FootprintInstance, ReferencePoint};

    let other = items.iter().find(|item| {
        !(any_is(item, "kiapi.board.types.FootprintInstance")
            && FootprintInstance::decode(item.value.as_slice())
                .is_ok_and(|footprint| footprint.id.is_some_and(|id| id.value == kiid)))
    });
    let Some(other) = other else {
        if items.is_empty() {
            return Some(format!(
                "KiCad's API resolves this footprint's KIID {kiid} to no item, so the repair could not land; run the dry run again"
            ));
        }
        return None;
    };
    enum Fix {
        RepairBoard,
        DeleteAndAdd,
        DuplicateFootprint,
    }
    let (what, fix) = if any_is(other, "kiapi.board.types.Field") {
        let name = Field::decode(other.value.as_slice())
            .map(|field| field.name)
            .unwrap_or_default();
        // `RepairDuplicateItemUuids` renews Reference and Value only, and
        // `PCB_FIELD::IsMandatory` (pcb_field.cpp) keeps Datasheet and
        // Description from being deleted, while `FOOTPRINT::Duplicate`
        // (footprint.cpp) gives every child of the copy a new KIID.
        let fix = match name.as_str() {
            "Reference" | "Value" => Fix::RepairBoard,
            "Datasheet" | "Description" => Fix::DuplicateFootprint,
            _ => Fix::DeleteAndAdd,
        };
        (format!("the footprint field \"{name}\""), fix)
    } else if any_is(other, "kiapi.board.types.ReferencePoint") {
        // A board-level point names the board as its parent
        // (`PCB_POINT::Serialize`), so its parent is checked against the
        // board's footprints.
        let in_footprint = ReferencePoint::decode(other.value.as_slice()).is_ok_and(|point| {
            point
                .parent
                .is_some_and(|parent| footprint_kiids.contains_key(&parent.value))
        });
        if in_footprint {
            ("a point inside a footprint".to_string(), Fix::DeleteAndAdd)
        } else {
            ("a point".to_string(), Fix::RepairBoard)
        }
    } else if any_is(other, "kiapi.board.types.TableCell") {
        ("a table cell".to_string(), Fix::DeleteAndAdd)
    } else {
        // KiCad sends an empty `Any` for an item it cannot serialize
        // (`SERIALIZABLE::Serialize` is a no-op for tuning patterns,
        // markers and targets).
        let name = any_type_name(other).trim_start_matches("kiapi.board.types.");
        let what = if name.is_empty() {
            "an item KiCad's API does not describe".to_string()
        } else {
            format!("a {name}")
        };
        (what, Fix::RepairBoard)
    };
    let advice = match fix {
        Fix::RepairBoard => {
            "run Tools > Repair Board in KiCad, which keeps each footprint's KIID and gives the other items new ones, then retry"
        }
        Fix::DeleteAndAdd => {
            "Tools > Repair Board does not renew its KIID, so delete it in KiCad and add it again, then retry"
        }
        Fix::DuplicateFootprint => {
            "Tools > Repair Board does not renew its KIID and KiCad does not let this field be deleted, so duplicate the footprint that holds it in KiCad, which gives the copy's items new KIIDs, delete the original, then run the dry run again"
        }
    };
    Some(format!(
        "KiCad's API resolves this footprint's KIID {kiid} to {what} instead of the footprint, so the repair would update that item; {advice}"
    ))
}
