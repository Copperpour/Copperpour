//! Which footprints and nets of the board a block's become, and the board text
//! with the block's items on them.

use super::super::repeat_layout::{Footprint, Pad, carry};
use super::board::{
    Board, Copper, Group, Item, carried_item, deletion, nets_of, on_board, with_nets_and_uuids,
    without_symbol,
};
use crate::tools::pcb_components::{
    carried_footprint, escape_sexp_string, normalize_root_angle, replace_reference,
};
use copperpour_ipc::builders::{mm_to_nm, nm_to_mm};
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, direct_children_with_tag, edits_as_written_into, new_uuid,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// The connections and conflicts a response lists before it only counts them.
const LISTED: usize = 50;

/// What the caller asked for besides the board and the block.
#[derive(Debug)]
pub(super) struct Request {
    /// The block's `library:block` name.
    pub(super) block: String,
    pub(super) target: Target,
    /// The block's footprint that sets where the block goes; the one with the
    /// lowest reference when not named.
    pub(super) anchor: Option<String>,
    pub(super) net_map: BTreeMap<String, String>,
    pub(super) footprint_map: BTreeMap<String, String>,
}

#[derive(Debug)]
pub(super) enum Target {
    /// The uuid of a group on the board.
    Group(String),
    /// A new group, with the anchor at `x_nm`, `y_nm`.
    New {
        name: String,
        x_nm: i64,
        y_nm: i64,
        rotation: f64,
    },
}

/// A block and the board it goes on, each with its footprints.
pub(super) struct Boards {
    pub(super) block: Board,
    pub(super) block_parts: Vec<Footprint>,
    pub(super) board: Board,
    pub(super) board_parts: Vec<Footprint>,
}

/// The board text with the block applied, and what the caller is told of it.
/// `reasons` are why it cannot be applied; there is a text only without any.
pub(super) struct Plan {
    pub(super) reasons: Vec<String>,
    pub(super) updated: Option<String>,
    pub(super) report: Value,
}

/// What a footprint of the block becomes.
enum Onto<'a> {
    /// One on the board, which moves.
    Placed(&'a Footprint),
    /// A copy with this reference.
    Added(String),
}

impl Onto<'_> {
    fn reference(&self) -> &str {
        match self {
            Self::Placed(part) => &part.reference,
            Self::Added(reference) => reference,
        }
    }
}

/// A net of the items the block adds, and the board's net it becomes.
struct Net {
    block: String,
    board: Option<String>,
    source: &'static str,
}

pub(super) fn plan(boards: &Boards, request: &Request) -> Plan {
    let Boards {
        block,
        block_parts,
        board,
        ..
    } = boards;
    let group = match &request.target {
        Target::Group(id) => board.groups.iter().find(|group| group.id == *id),
        Target::New { .. } => None,
    };
    let mut reasons = Vec::new();
    let ids: Vec<String> = block.items.iter().map(|item| item.id.clone()).collect();
    if let Err(why) = block.carried_items(&ids) {
        reasons.extend(why.iter().map(|why| format!("in the block, {why}")));
    }
    if !block.groups.is_empty() {
        reasons.push("the block holds a group; ungroup its items and save it again".to_string());
    }
    if block_parts.is_empty() {
        reasons.push("the block has no footprint to place it by".to_string());
    }
    if block.version != board.version {
        reasons.push(format!(
            "the block has board file version {} and this board {}; save both in one KiCad version",
            block.version, board.version
        ));
    }
    let replaced: Vec<&Item> = match group.map(|group| board.carried_items(&group.members)) {
        None => Vec::new(),
        Some(Ok(items)) => items
            .into_iter()
            .filter(|item| item.kind != "footprint")
            .collect(),
        Some(Err(why)) => {
            reasons.extend(why.iter().map(|why| format!("in the group, {why}")));
            Vec::new()
        }
    };

    let onto = match_footprints(boards, group, &request.footprint_map, &mut reasons);
    let added: Vec<&Item> = block
        .items
        .iter()
        .filter(|item| {
            let part = block_parts.iter().position(|part| part.id == item.id);
            part.is_none_or(|index| matches!(onto[index], Some(Onto::Added(_))))
        })
        .collect();
    reasons.extend(board.layer_reasons(block, &added));
    let mut unresolved = Vec::new();
    let nets = map_nets(boards, &added, &onto, &request.net_map, &mut unresolved);
    // A footprint without a match may yet give a net its answer.
    if onto.iter().all(Option::is_some) {
        reasons.extend(unresolved);
    }

    // The footprint that sets where the block goes, and where that is.
    let anchor = block_parts
        .iter()
        .zip(&onto)
        .filter(|(part, _)| {
            let named = request.anchor.as_ref();
            named.is_none_or(|named| part.reference == *named)
        })
        .filter_map(|(part, onto)| match (&request.target, onto) {
            // Not one that joins the group now.
            (Target::Group(_), Some(Onto::Placed(at)))
                if group.is_some_and(|group| group.members.contains(&at.id)) =>
            {
                Some((part, (at.x_nm, at.y_nm), at.rotation - part.rotation))
            }
            (
                Target::New {
                    x_nm,
                    y_nm,
                    rotation,
                    ..
                },
                _,
            ) => Some((part, (*x_nm, *y_nm), *rotation)),
            _ => None,
        })
        .min_by_key(|(part, ..)| &part.reference);
    if anchor.is_none() {
        match &request.anchor {
            Some(named) if block_parts.iter().any(|part| part.reference == *named) => reasons.push(
                format!("the block's {named} matches no footprint in the group to anchor it by"),
            ),
            Some(named) => reasons.push(format!("the block has no {named} to anchor it by")),
            None if reasons.is_empty() => reasons.push(
                "no footprint of the block matches one in the group to anchor it by; place the \
                 block in a new group"
                    .to_string(),
            ),
            None => {}
        }
    }
    let mut report = json!({
        "block": request.block,
        "group": {
            "id": group.map(|group| &group.id),
            "name": match &request.target {
                Target::New { name, .. } => name,
                Target::Group(_) => group.map_or("", |group| &group.name),
            },
            "previous_block": group.and_then(|group| group.block.as_ref()),
        },
        "nets": nets.iter().map(|net| json!({
            "block_net": net.block,
            "net": net.board,
            "source": net.source,
        })).collect::<Vec<_>>(),
        "joined_nets": joined(&nets),
        "added": counts(&added),
        "removed": counts(&replaced),
    });
    let Some((part, (x, y), rotation)) = anchor else {
        return Plan {
            reasons,
            updated: None,
            report,
        };
    };
    let (from_x, from_y) = carry(part.x_nm, part.y_nm, rotation, (0, 0));
    let offset = (x - from_x, y - from_y);
    report["anchor"] = json!({
        "block_reference": part.reference,
        "x": nm_to_mm(x),
        "y": nm_to_mm(y),
        "rotation": rotation,
    });
    let pose = |part: &Footprint| {
        let (x, y) = carry(part.x_nm, part.y_nm, rotation, offset);
        (nm_to_mm(x), nm_to_mm(y), part.rotation + rotation)
    };
    for part in block_parts {
        let (x, y, _) = pose(part);
        if let Err(beyond) = on_board(x, y) {
            reasons.push(format!("the block's {}: {beyond}", part.reference));
        }
    }
    report["footprints"] = json!(
        block_parts
            .iter()
            .zip(&onto)
            .map(|(part, onto)| {
                let (x, y, rotation) = pose(part);
                json!({
                    "block_reference": part.reference,
                    "reference": onto.as_ref().map(Onto::reference),
                    "action": match onto {
                        None => "unmatched",
                        Some(Onto::Placed(_)) => "placed",
                        Some(Onto::Added(_)) => "added",
                    },
                    "x": x,
                    "y": y,
                    "rotation": normalize_root_angle(rotation),
                })
            })
            .collect::<Vec<_>>()
    );
    if !reasons.is_empty() {
        return Plan {
            reasons,
            updated: None,
            report,
        };
    }

    let nets: BTreeMap<String, String> = nets
        .into_iter()
        .filter_map(|net| Some((net.block, net.board?)))
        .collect();
    let applied = apply(
        boards,
        group,
        request,
        &onto,
        &added,
        &replaced,
        &nets,
        &|part| pose(part),
        (rotation, offset),
    )
    .and_then(|(updated, members)| {
        let after = Board::read(updated)?;
        let members: HashSet<&str> = members.iter().map(String::as_str).collect();
        // With the footprints that join the group, whose routing they leave.
        let before = group.iter().flat_map(|group| &group.members);
        let before = before.map(String::as_str).chain(members.iter().copied());
        let was = contacts(&board.copper()?, &before.collect());
        let is = contacts(&after.copper()?, &members);
        report["connections"] = json!({
            "gained": listed(is.joined.difference(&was.joined)),
            "lost": listed(was.joined.difference(&is.joined)),
        });
        report["net_conflicts"] = listed(is.crossed.iter());
        report["zones_need_refill"] = json!(after.items.iter().any(|item| item.kind == "zone"));
        Ok(after.text)
    });
    match applied {
        Ok(updated) => Plan {
            reasons,
            updated: Some(updated),
            report,
        },
        Err(reason) => Plan {
            reasons: vec![reason],
            updated: None,
            report,
        },
    }
}

/// What each footprint of the block becomes. `footprint_map` names it by
/// reference. A group's others are matched by the symbol they stand for, as
/// `ApplyDesignBlockLayout` does, then by a library footprint, value and pads
/// that one footprint left on each side has. A new group's others are added
/// under their own references. Every footprint without an answer, and every
/// one of the group's the block does not have, is a reason.
fn match_footprints<'a>(
    boards: &'a Boards,
    group: Option<&Group>,
    footprint_map: &BTreeMap<String, String>,
    reasons: &mut Vec<String>,
) -> Vec<Option<Onto<'a>>> {
    let parts = &boards.block_parts;
    let mut onto: Vec<Option<Onto>> = parts.iter().map(|_| None).collect();
    let owners: HashMap<&str, &Group> = boards
        .board
        .groups
        .iter()
        .flat_map(|group| group.members.iter().map(move |id| (id.as_str(), group)))
        .collect();
    let in_group = |part: &Footprint| {
        group.is_some_and(|group| {
            owners
                .get(part.id.as_str())
                .is_some_and(|g| g.id == group.id)
        })
    };
    for (index, part) in parts.iter().enumerate() {
        if parts[..index].iter().any(|p| p.reference == part.reference) {
            reasons.push(format!("the block has two footprints {}", part.reference));
        }
    }
    for reference in footprint_map.keys() {
        if !parts.iter().any(|part| part.reference == *reference) {
            reasons.push(format!("the block has no footprint {reference} to map"));
        }
    }

    for (part, onto) in parts.iter().zip(&mut onto) {
        let (reference, mapped) = match footprint_map.get(&part.reference) {
            Some(reference) => (reference, true),
            None if group.is_none() => (&part.reference, false),
            None => continue,
        };
        let on_board: Vec<&Footprint> = boards
            .board_parts
            .iter()
            .filter(|on_board| on_board.reference == *reference)
            .collect();
        *onto = match on_board.as_slice() {
            [] => Some(Onto::Added(reference.clone())),
            _ if !mapped => {
                reasons.push(format!(
                    "{reference} is on the board already; give the block's {reference} a \
                     reference in footprint_map"
                ));
                None
            }
            [placed] if in_group(placed) || !owners.contains_key(placed.id.as_str()) => {
                Some(Onto::Placed(placed))
            }
            [_] => {
                reasons.push(format!("{reference} is in another group"));
                None
            }
            _ => {
                reasons.push(format!("the board has several footprints {reference}"));
                None
            }
        };
    }
    let mut taken = HashSet::new();
    for onto in onto.iter().flatten() {
        if !taken.insert(onto.reference().to_string()) {
            reasons.push(format!("two footprints become {}", onto.reference()));
        }
    }

    let left: Vec<&Footprint> = boards
        .board_parts
        .iter()
        .filter(|part| in_group(part))
        .collect();
    let free = |onto: &[Option<Onto>], part: &Footprint| {
        !onto
            .iter()
            .flatten()
            .any(|onto| matches!(onto, Onto::Placed(placed) if placed.id == part.id))
    };
    for key in [symbol as fn(&Board, &Footprint) -> Option<String>, likeness] {
        for index in 0..parts.len() {
            let Some(wanted) = key(&boards.block, &parts[index]).filter(|_| onto[index].is_none())
            else {
                continue;
            };
            let same = |board: &Board, part: &Footprint| key(board, part).as_ref() == Some(&wanted);
            let rivals = (0..parts.len())
                .filter(|&other| onto[other].is_none() && same(&boards.block, &parts[other]))
                .count();
            let found: Vec<&&Footprint> = left
                .iter()
                .filter(|part| free(&onto, part) && same(&boards.board, part))
                .collect();
            if let (1, [placed]) = (rivals, found.as_slice()) {
                onto[index] = Some(Onto::Placed(placed));
            }
        }
    }
    if group.is_some() {
        for (part, onto) in parts.iter().zip(&onto) {
            if onto.is_none() {
                reasons.push(format!(
                    "no one footprint of the group matches the block's {}; name it in \
                     footprint_map, or a new reference to add it",
                    part.reference
                ));
            }
        }
        for part in left.iter().filter(|part| free(&onto, part)) {
            reasons.push(format!(
                "{} in the group matches no footprint of the block",
                part.reference
            ));
        }
    }

    for (part, onto) in parts.iter().zip(&onto) {
        let Some(Onto::Placed(placed)) = onto else {
            continue;
        };
        let differ = |what: &str, block: &str, board: &str| {
            format!(
                "the block's {} has {what} {block} and {} has {board}",
                part.reference, placed.reference
            )
        };
        if part.library_id != placed.library_id {
            reasons.push(differ("footprint", &part.library_id, &placed.library_id));
        } else if pad_numbers(part) != pad_numbers(placed) {
            reasons.push(differ("pads", &pad_numbers(part), &pad_numbers(placed)));
        } else if split_number(placed)
            && pad_places(&boards.block, part) != pad_places(&boards.board, placed)
        {
            reasons.push(format!(
                "{} has pads that share a number on several nets, and not where the block's {} \
                 has them",
                placed.reference, part.reference
            ));
        }
        if part.back != placed.back {
            reasons.push(differ("side", part.side(), placed.side()));
        }
    }
    onto
}

/// The symbol a footprint stands for: the last uuid of its path.
fn symbol(_: &Board, part: &Footprint) -> Option<String> {
    part.path.last().cloned()
}

/// What two footprints of the same kind and value share.
fn likeness(board: &Board, part: &Footprint) -> Option<String> {
    let item = board.items.iter().find(|item| item.id == part.id)?;
    Some(format!(
        "{}\n{}\n{}",
        part.library_id,
        item.node.property_value("Value").unwrap_or_default(),
        pad_numbers(part)
    ))
}

fn pad_numbers(part: &Footprint) -> String {
    let numbers: Vec<&str> = by_number(part)
        .iter()
        .map(|pad| pad.number.as_str())
        .collect();
    numbers.join(" ")
}

fn by_number(part: &Footprint) -> Vec<&Pad> {
    let mut pads: Vec<&Pad> = part.pads.iter().collect();
    pads.sort_by_key(|pad| &pad.number);
    pads
}

/// Whether pads that share a number are on several nets, so that only its place
/// says which is which.
fn split_number(part: &Footprint) -> bool {
    let pads = by_number(part);
    pads.iter().any(|pad| {
        pads.iter()
            .any(|other| other.number == pad.number && other.net != pad.net)
    })
}

/// Where a footprint's pads are in it, in nm.
fn pad_places(board: &Board, part: &Footprint) -> Vec<Option<(i64, i64)>> {
    let item = board.items.iter().find(|item| item.id == part.id);
    let pads = item.map_or(Vec::new(), |item| item.node.find_all("pad"));
    pads.into_iter()
        .map(|pad| {
            let (x, y) = pad.find("at")?.finite_pair()?;
            Some((mm_to_nm(x), mm_to_nm(y)))
        })
        .collect()
}

/// The board's net for each net of the `added` items: the one the pads of the
/// matched footprints are on, as `fixupNet` finds it
/// (`multichannel_tool.cpp`), or else `net_map`'s. No net is taken by its
/// name. A net without an answer, or with two, is a reason.
fn map_nets(
    boards: &Boards,
    added: &[&Item],
    onto: &[Option<Onto>],
    net_map: &BTreeMap<String, String>,
    reasons: &mut Vec<String>,
) -> Vec<Net> {
    let mut pads: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (part, onto) in boards.block_parts.iter().zip(onto) {
        let Some(Onto::Placed(placed)) = onto else {
            continue;
        };
        // KiCad saves pads that share a number in the order of their places
        // (`FOOTPRINT::cmp_pads`), so each has its own counterpart;
        // `match_footprints` blocks a plan where the places differ.
        for (pad, there) in by_number(part).into_iter().zip(by_number(placed)) {
            pads.entry(&pad.net).or_default().insert(&there.net);
        }
    }
    let nets: BTreeSet<String> = added
        .iter()
        .flat_map(|item| nets_of(boards.block.text_of(item)))
        .filter(|net| !net.is_empty())
        .collect();
    for net in net_map.keys().filter(|net| !nets.contains(*net)) {
        reasons.push(format!("the block adds nothing on a net {net} to map"));
    }
    nets.into_iter()
        .map(|net| {
            let given = net_map.get(&net);
            let on: Vec<&str> = pads
                .get(net.as_str())
                .map(|on| on.iter().copied().collect())
                .unwrap_or_default();
            let (board, source) = match (on.as_slice(), given) {
                ([], Some(given)) => (Some(given.clone()), "net_map"),
                // KiCad's name for the net of a pad left unconnected.
                ([], None) if net.starts_with("unconnected-(") => {
                    (Some(String::new()), "unconnected")
                }
                ([], None) => {
                    reasons.push(format!(
                        "name the board's net for the block's {net} in net_map"
                    ));
                    (None, "unresolved")
                }
                ([one], given) if given.is_none_or(|given| given == one) => {
                    if one.is_empty() && given.is_none() {
                        reasons.push(format!("the matched pads of {net} are on no net"));
                        (None, "unresolved")
                    } else {
                        (Some(one.to_string()), "pads")
                    }
                }
                (several, given) => {
                    let mut names: BTreeSet<&str> = several.iter().copied().collect();
                    names.extend(given.map(String::as_str));
                    let names: Vec<&str> = names
                        .into_iter()
                        .map(|name| if name.is_empty() { "no net" } else { name })
                        .collect();
                    reasons.push(format!("{net} becomes {}", names.join(" and ")));
                    (None, "unresolved")
                }
            };
            Net {
                block: net,
                board,
                source,
            }
        })
        .collect()
}

/// The board's nets that several of the block's become.
fn joined(nets: &[Net]) -> Value {
    let mut from: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for net in nets {
        if let Some(board) = net.board.as_deref().filter(|name| !name.is_empty()) {
            from.entry(board).or_default().push(&net.block);
        }
    }
    from.retain(|_, nets| nets.len() > 1);
    json!(from)
}

fn counts(items: &[&Item]) -> Value {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for item in items {
        *counts.entry(&item.kind).or_default() += 1;
    }
    json!(counts)
}

/// The board text with the block's items in the group, and the uuids of the
/// group's members in it.
#[allow(clippy::too_many_arguments)]
fn apply(
    boards: &Boards,
    group: Option<&Group>,
    request: &Request,
    onto: &[Option<Onto>],
    added: &[&Item],
    replaced: &[&Item],
    nets: &BTreeMap<String, String>,
    pose: &dyn Fn(&Footprint) -> (f64, f64, f64),
    (rotation, offset): (f64, (i64, i64)),
) -> Result<(String, Vec<String>), String> {
    let board = &boards.board;
    let mut edits: Vec<SexpEdit> = replaced
        .iter()
        .map(|item| deletion(&board.text, item.span))
        .collect();
    let mut members = BTreeSet::new();
    for (part, onto) in boards.block_parts.iter().zip(onto) {
        if let Some(Onto::Placed(placed)) = onto {
            let item = board.items.iter().find(|item| item.id == placed.id);
            let item = item.ok_or("a matched footprint has no uuid")?;
            members.insert(placed.id.clone());
            let (x, y, turned) = pose(part);
            // One already in its place keeps its text as KiCad wrote it.
            if (mm_to_nm(x), mm_to_nm(y)) == (placed.x_nm, placed.y_nm)
                && normalize_root_angle(turned) == normalize_root_angle(placed.rotation)
            {
                continue;
            }
            let text = carried_footprint(&board.text, board.text_of(item), (x, y, turned))
                .map_err(|error| format!("{}: {error:#}", placed.reference))?;
            edits.push(SexpEdit::replace(item.span.0, item.span.1, text));
        }
    }

    let mut zone_names: HashSet<String> = board
        .items
        .iter()
        .filter(|item| !replaced.iter().any(|old| old.id == item.id))
        .filter_map(|item| item.node.find_str("name").map(str::to_string))
        .collect();
    let mut insertion = String::new();
    for item in added {
        let text = boards.block.text_of(item);
        let part = boards
            .block_parts
            .iter()
            .zip(onto)
            .find(|(p, _)| p.id == item.id);
        let mut text = match part {
            Some((part, onto)) => {
                let named = onto.as_ref().map_or("", Onto::reference);
                let mut text = carried_footprint(&board.text, &without_symbol(text), pose(part))
                    .map_err(|error| format!("the block's {}: {error:#}", part.reference))?;
                replace_reference(&mut text, named).map_err(|error| error.to_string())?;
                text
            }
            None => carried_item(text, &item.kind, rotation, offset)?,
        };
        if let Some(name) = item.node.find_str("name") {
            // KiCad gives no two zones one name (`BOARD::GetUniqueZoneName`).
            let free = (0..)
                .map(|n| {
                    if n == 0 {
                        name.to_string()
                    } else {
                        format!("{name}_{n}")
                    }
                })
                .find(|free| !zone_names.contains(free))
                .unwrap_or_default();
            if let Some(&(start, end)) = direct_children_with_tag(&text, "zone", "name").first() {
                text.replace_range(
                    start..end,
                    &format!("(name \"{}\")", escape_sexp_string(&free)),
                );
            }
            zone_names.insert(free);
        }
        let text = with_nets_and_uuids(&text, nets);
        let node = copperpour_sexp::parse_sexp(&text).map_err(|error| error.to_string())?;
        members.insert(node.find_str("uuid").unwrap_or_default().to_string());
        insertion.push_str(&format!("\n\t{text}"));
    }

    let link = format!("(lib_id \"{}\")", escape_sexp_string(&request.block));
    let quoted: Vec<String> = members.iter().map(|id| format!("\"{id}\"")).collect();
    let mut held = format!("(members {})", quoted.join(" "));
    match (group, &request.target) {
        (Some(group), _) => {
            let text = &board.text[group.span.0..group.span.1];
            let child = |tag| {
                let found = direct_children_with_tag(text, "group", tag);
                found
                    .first()
                    .map(|&(start, end)| (group.span.0 + start, group.span.0 + end))
            };
            let (start, end) = child("members").ok_or("the group has no members")?;
            match child("lib_id") {
                Some((start, end)) => edits.push(SexpEdit::replace(start, end, link)),
                None => held = format!("{link}\n\t\t{held}"),
            }
            edits.push(SexpEdit::replace(start, end, held));
        }
        (None, Target::New { name, .. }) => insertion.push_str(&format!(
            "\n\t(group \"{}\"\n\t\t(uuid \"{}\")\n\t\t{link}\n\t\t{held}\n\t)",
            escape_sexp_string(name),
            new_uuid()
        )),
        (None, Target::Group(_)) => return Err("the group is not on the board".to_string()),
    }
    let close = board.text.trim_end().len() - 1;
    let end = board.text[..close].trim_end().len();
    edits.push(SexpEdit::insert(end, insertion));
    let edits = edits_as_written_into(edits, &board.text);
    Ok((
        apply_edits(board.text.clone(), edits),
        members.into_iter().collect(),
    ))
}

/// The copper of the board that touches a group's, by its name and net:
/// `joined` on the same net, `crossed` on another, with the group's net.
struct Contacts {
    joined: BTreeSet<(String, String, String)>,
    crossed: BTreeSet<(String, String, String)>,
}

fn contacts(copper: &[Copper], members: &HashSet<&str>) -> Contacts {
    let (group, outside): (Vec<&Copper>, Vec<&Copper>) = copper
        .iter()
        .partition(|copper| members.contains(copper.item.as_str()));
    let mut contacts = Contacts {
        joined: BTreeSet::new(),
        crossed: BTreeSet::new(),
    };
    for other in outside {
        for own in group.iter().filter(|own| own.touches(other)) {
            let row = (other.name.clone(), other.net.clone(), own.net.clone());
            if own.net == other.net {
                contacts.joined.insert(row);
            } else {
                contacts.crossed.insert(row);
            }
        }
    }
    contacts
}

fn listed<'a>(rows: impl Iterator<Item = &'a (String, String, String)>) -> Value {
    let rows: Vec<_> = rows.collect();
    let items: Vec<Value> = rows
        .iter()
        .take(LISTED)
        .map(|(item, net, group_net)| {
            if net == group_net {
                json!({ "item": item, "net": net })
            } else {
                json!({ "item": item, "net": net, "group_net": group_net })
            }
        })
        .collect();
    json!({ "count": rows.len(), "items": items })
}
