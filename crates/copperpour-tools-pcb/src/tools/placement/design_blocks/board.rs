//! A saved board as the design-block tools read it, and its items carried to
//! another place, with other nets.

use super::super::repeat_layout::{Swept, carry, file_copper};
use crate::tools::pcb_board::block_tag;
use crate::tools::pcb_board_outline::{beyond_board_limit, board_coordinate_nm, mm_text};
use crate::tools::pcb_components::{check_single_board_form, escape_sexp_string};
use crate::tools::pcb_copper_check::segment_distance;
use copperpour_ipc::builders::{mm_to_nm, nm_to_mm};
use copperpour_sexp::board::{footprint_placement, footprint_reference};
use copperpour_sexp::geometry::transform_pad;
use copperpour_sexp::net::net_name;
use copperpour_sexp::writer::{
    SexpEdit, apply_edits, find_balanced_block, find_block_starts,
    find_block_with_leading_whitespace, find_direct_child_blocks, new_uuid,
};
use copperpour_sexp::{SexpNode, parse_sexp};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// The board file version of KiCad 10.0. Its boards name each item's net in
/// place and a group's design block in `(lib_id …)`.
const KICAD_10: u64 = 20260206;

/// The board items a block carries. A board item of another kind is refused
/// by name.
const CARRIED: [&str; 12] = [
    "footprint",
    "segment",
    "arc",
    "via",
    "zone",
    "gr_line",
    "gr_rect",
    "gr_circle",
    "gr_arc",
    "gr_poly",
    "gr_curve",
    "gr_text",
];

/// A top-level item: its tag, its uuid, its block's span, and that parsed.
pub(super) struct Item {
    pub(super) kind: String,
    pub(super) id: String,
    pub(super) span: (usize, usize),
    pub(super) node: SexpNode,
}

/// A `(group "name" (uuid …) (lib_id …) (members …))`.
pub(super) struct Group {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) block: Option<String>,
    pub(super) members: Vec<String>,
    pub(super) span: (usize, usize),
}

pub(super) struct Board {
    pub(super) text: String,
    pub(super) version: u64,
    /// The names of the layers the board has.
    layers: HashSet<String>,
    /// Those of copper, from the front to the back.
    copper: Vec<String>,
    /// Every top-level item with a uuid but the groups.
    pub(super) items: Vec<Item>,
    pub(super) groups: Vec<Group>,
}

impl Board {
    pub(super) fn read(text: String) -> Result<Self, String> {
        check_single_board_form(&text)?;
        let root = parse_sexp(&text).map_err(|error| format!("it does not parse: {error}"))?;
        let version = root
            .find_str("version")
            .and_then(|version| version.parse().ok())
            .filter(|&version| version >= KICAD_10)
            .ok_or("it was saved before KiCad 10; open it in KiCad 10 and save it")?;
        let mut layers = copperpour_sexp::layers::layers(&root);
        // The file's order was B.Cu before the inner layers in older saves.
        layers.sort_by_key(|layer| match layer.name.as_str() {
            "F.Cu" => 0,
            "B.Cu" => i32::MAX,
            _ => layer.id,
        });
        let mut board = Self {
            version,
            copper: layers
                .iter()
                .filter(|layer| layer.is_copper())
                .map(|layer| layer.name.clone())
                .collect(),
            layers: layers.into_iter().map(|layer| layer.name).collect(),
            items: Vec::new(),
            groups: Vec::new(),
            text: String::new(),
        };
        for span in find_direct_child_blocks(&text, "kicad_pcb") {
            let block = &text[span.0..span.1];
            let kind = block_tag(block).unwrap_or_default();
            let node = parse_sexp(block).map_err(|error| format!("a {kind}: {error}"))?;
            let id = node.find_str("uuid").map(str::to_string);
            if kind == "group" {
                board.groups.push(Group {
                    id: id.ok_or("a group has no uuid")?,
                    name: atom(&node, 1).to_string(),
                    block: node.find_str("lib_id").map(str::to_string),
                    members: atoms(node.find("members")),
                    span,
                });
            } else if let Some(id) = id {
                board.items.push(Item {
                    kind: kind.to_string(),
                    id,
                    span,
                    node,
                });
            }
        }
        board.text = text;
        Ok(board)
    }

    pub(super) fn text_of(&self, item: &Item) -> &str {
        &self.text[item.span.0..item.span.1]
    }

    /// The group `name` names, by uuid or by a name only it has.
    pub(super) fn group(&self, name: &str) -> Vec<&Group> {
        self.groups
            .iter()
            .filter(|group| group.id == name || group.name == name)
            .collect()
    }

    /// The items with these uuids, or why a block cannot hold one of them.
    pub(super) fn carried_items(&self, ids: &[String]) -> Result<Vec<&Item>, Vec<String>> {
        let wanted: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        let mut reasons = Vec::new();
        let found: Vec<&Item> = self
            .items
            .iter()
            .filter(|item| wanted.contains(item.id.as_str()))
            .collect();
        for id in &wanted {
            if self.groups.iter().any(|group| group.id == *id) {
                reasons.push(format!("{id} is a group inside the selection"));
            } else if !found.iter().any(|item| item.id == *id) {
                reasons.push(format!("no board item has the uuid {id}"));
            }
        }
        for item in &found {
            if !CARRIED.contains(&item.kind.as_str()) {
                reasons.push(format!("{} is a {}", item.id, item.kind));
            }
        }
        if reasons.is_empty() {
            Ok(found)
        } else {
            Err(reasons)
        }
    }

    /// Why this board cannot take `items` of `block` on their own layers.
    pub(super) fn layer_reasons(&self, block: &Board, items: &[&Item]) -> Vec<String> {
        let mut named = BTreeSet::new();
        for item in items {
            layer_names(&item.node, &mut named);
        }
        let mut reasons: Vec<String> = named
            .iter()
            .filter(|layer| !layer.contains(['*', '&']) && !self.layers.contains(*layer))
            .map(|layer| format!("the board has no layer {layer}, which the block uses"))
            .collect();
        let inner = named.iter().any(|layer| layer.starts_with("In"));
        // `(via micro (at …`; one through the board has no type.
        let typed_via = |item: &&Item| item.kind == "via" && !atom(&item.node, 1).is_empty();
        if self.copper.len() != block.copper.len() && (inner || items.iter().any(typed_via)) {
            reasons.push(format!(
                "the block uses inner copper, or a blind, buried or micro via, of a {}-layer board \
                 and this one has {} copper layers",
                block.copper.len(),
                self.copper.len()
            ));
        }
        reasons
    }

    /// Which of the board's copper layers `names` cover, a bit each.
    fn copper_mask(&self, names: &[String], span: bool) -> u32 {
        let bits: Vec<usize> = names
            .iter()
            .flat_map(|name| match name.as_str() {
                "*.Cu" => (0..self.copper.len()).collect(),
                "F&B.Cu" => vec![0, self.copper.len() - 1],
                name => self
                    .copper
                    .iter()
                    .position(|layer| layer == name)
                    .into_iter()
                    .collect(),
            })
            .collect();
        let bits: Vec<usize> = match (span, bits.iter().min(), bits.iter().max()) {
            (true, Some(&from), Some(&to)) => (from..=to).collect(),
            _ => bits,
        };
        bits.into_iter().fold(0, |mask, bit| mask | 1 << bit)
    }

    /// The copper of the board's tracks, vias and pads.
    pub(super) fn copper(&self) -> Result<Vec<Copper>, String> {
        let mut copper = Vec::new();
        for item in &self.items {
            let net = |node: &SexpNode| {
                let net = node.find("net").and_then(net_name);
                net.unwrap_or_default().to_string()
            };
            match item.kind.as_str() {
                "segment" | "arc" | "via" => {
                    let via = item.kind == "via";
                    let layers = if via { "layers" } else { "layer" };
                    copper.push(Copper {
                        item: item.id.clone(),
                        name: format!("{} {}", item.kind, item.id),
                        net: net(&item.node),
                        layers: self.copper_mask(&atoms(item.node.find(layers)), via),
                        shape: file_copper(&item.node, &item.kind, &item.id)?,
                    });
                }
                "footprint" => {
                    let at = footprint_placement(&item.node)
                        .map_err(|error| format!("footprint {}: {error}", item.id))?;
                    let reference = footprint_reference(&item.node).unwrap_or_default();
                    for pad in item.node.find_all("pad") {
                        if let Some(shape) = pad_copper(pad, at) {
                            copper.push(Copper {
                                item: item.id.clone(),
                                name: format!("pad {reference}.{}", atom(pad, 1)),
                                net: net(pad),
                                layers: self.copper_mask(&atoms(pad.find("layers")), false),
                                shape,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(copper)
    }
}

/// A track's, via's or pad's copper, by the uuid of its board item.
pub(super) struct Copper {
    pub(super) item: String,
    pub(super) name: String,
    pub(super) net: String,
    layers: u32,
    shape: Vec<Swept>,
}

impl Copper {
    pub(super) fn touches(&self, other: &Copper) -> bool {
        self.layers & other.layers != 0
            && self.shape.iter().any(|a| {
                other
                    .shape
                    .iter()
                    .any(|b| segment_distance(a.a, a.b, b.a, b.b) <= a.radius + b.radius)
            })
    }
}

/// A pad's copper: the longest rounded bar inside its size and, for a pad with
/// corners, bars along its sides and into its corners. An unplated hole has
/// none.
fn pad_copper(pad: &SexpNode, (x, y, rotation): (f64, f64, f64)) -> Option<Vec<Swept>> {
    if atom(pad, 2) == "np_thru_hole" {
        return None;
    }
    let (at, size) = (pad.find("at")?, pad.find("size")?);
    let (x, y) = transform_pad(at.get_f64(1)?, at.get_f64(2)?, x, y, rotation);
    let (right, top) = (size.get_f64(1)? / 2.0, size.get_f64(2)? / 2.0);
    // A saved pad's angle holds its footprint's.
    let angle = at.get_f64(3).unwrap_or(0.0);
    let bar = |a: (f64, f64), b: (f64, f64), radius: f64| {
        let nm = |(dx, dy)| {
            let (x, y) = transform_pad(dx, dy, x, y, angle);
            (mm_to_nm(x) as f64, mm_to_nm(y) as f64)
        };
        Swept {
            a: nm(a),
            b: nm(b),
            radius: mm_to_nm(radius) as f64,
        }
    };
    let half = right.min(top);
    let end = (right - half, top - half);
    let mut copper = vec![bar(end, (-end.0, -end.1), half)];
    let round = match atom(pad, 3) {
        "rect" => 0.0,
        "roundrect" => 2.0 * half * pad.find_f64("roundrect_rratio").unwrap_or(0.0),
        _ => return Some(copper),
    };
    for (across, up) in [(1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0)] {
        let corner = |across, up| (across * (right - round), up * (top - round));
        copper.push(bar(corner(across, up), corner(-up, across), round));
        copper.push(bar(corner(across, up), (across * end.0, up * end.1), round));
    }
    Some(copper)
}

fn atom(node: &SexpNode, index: usize) -> &str {
    node.get(index)
        .and_then(SexpNode::as_str)
        .unwrap_or_default()
}

/// The values after a node's tag.
fn atoms(node: Option<&SexpNode>) -> Vec<String> {
    node.and_then(SexpNode::children)
        .unwrap_or_default()
        .iter()
        .skip(1)
        .filter_map(SexpNode::as_str)
        .map(str::to_string)
        .collect()
}

/// Every layer `node` names, at any depth.
fn layer_names(node: &SexpNode, names: &mut BTreeSet<String>) {
    if matches!(node.head(), Some("layer" | "layers")) {
        names.extend(atoms(Some(node)));
    }
    for child in node.children().unwrap_or_default() {
        layer_names(child, names);
    }
}

/// The blocks of `text` with this tag, at any depth.
fn blocks<'a>(text: &'a str, tag: &'a str) -> impl Iterator<Item = (usize, usize)> + 'a {
    find_block_starts(text, tag)
        .into_iter()
        .filter_map(|start| find_balanced_block(text, start))
}

/// The nets an item's block names.
pub(super) fn nets_of(text: &str) -> BTreeSet<String> {
    blocks(text, "net")
        .filter_map(|(start, end)| {
            let node = parse_sexp(&text[start..end]).ok()?;
            net_name(&node).map(str::to_string)
        })
        .collect()
}

/// An item's block with each net replaced as `nets` says, `""` for none, and
/// a new uuid for each of its own.
pub(super) fn with_nets_and_uuids(text: &str, nets: &BTreeMap<String, String>) -> String {
    let parsed = |(start, end)| Some(((start, end), parse_sexp(&text[start..end]).ok()?));
    let mut edits = Vec::new();
    let mut ids = Vec::new();
    for ((start, end), node) in blocks(text, "uuid").filter_map(parsed) {
        let new = new_uuid();
        edits.push(SexpEdit::replace(start, end, format!("(uuid \"{new}\")")));
        ids.push((format!("\"{}\"", atom(&node, 1)), format!("\"{new}\"")));
    }
    // A footprint's groups and KiCad 11's constraints name their members by
    // uuid, a constraint as `(member "uuid" ...)`.
    for (start, end) in blocks(text, "members") {
        let block = ids
            .iter()
            .fold(text[start..end].to_string(), |block, (id, new)| {
                block.replace(id, new)
            });
        edits.push(SexpEdit::replace(start, end, block));
    }
    for ((start, end), node) in blocks(text, "net").filter_map(parsed) {
        let Some(net) = net_name(&node).and_then(|name| nets.get(name)) else {
            continue;
        };
        edits.push(if net.is_empty() {
            deletion(text, (start, end))
        } else {
            SexpEdit::replace(start, end, format!("(net \"{}\")", escape_sexp_string(net)))
        });
    }
    apply_edits(text.to_string(), edits)
}

/// The edit that takes the block at `span` out with the space before it.
pub(super) fn deletion(text: &str, span: (usize, usize)) -> SexpEdit {
    let (start, end) = find_block_with_leading_whitespace(text, span.0).unwrap_or(span);
    SexpEdit::delete(start, end)
}

/// A footprint's block without its link to a schematic symbol, as KiCad
/// places a block's footprints (`PCB_CONTROL::placeBoardItems`).
pub(super) fn without_symbol(footprint: &str) -> String {
    let edits = find_direct_child_blocks(footprint, "footprint")
        .into_iter()
        .filter(|&(start, end)| {
            matches!(
                block_tag(&footprint[start..end]),
                Some("path" | "sheetname" | "sheetfile")
            )
        })
        .map(|span| deletion(footprint, span))
        .collect();
    apply_edits(footprint.to_string(), edits)
}

/// The block of an item other than a footprint, turned by `rotation` degrees
/// about the origin and moved by `offset`. A zone comes without its fill.
pub(super) fn carried_item(
    text: &str,
    kind: &str,
    rotation: f64,
    offset: (i64, i64),
) -> Result<String, String> {
    if kind == "gr_rect" && rotation % 90.0 != 0.0 {
        return Err(format!(
            "a rectangle cannot turn by {rotation} degrees; draw it as a polygon"
        ));
    }
    let mut edits = Vec::new();
    for (start, end) in find_direct_child_blocks(text, kind) {
        let child = &text[start..end];
        match block_tag(child).unwrap_or_default() {
            // Its corners and curves, at any depth.
            "polygon" | "pts" => {
                for tag in ["xy", "start", "mid", "end"] {
                    for (from, to) in blocks(child, tag) {
                        let moved = carried_point(&child[from..to], tag, rotation, offset)?;
                        edits.push(SexpEdit::replace(start + from, start + to, moved));
                    }
                }
            }
            "at" if kind == "gr_text" => {
                let node = parse_sexp(child).map_err(|error| error.to_string())?;
                let angle = (node.get_f64(3).unwrap_or(0.0) + rotation).rem_euclid(360.0);
                let mut moved = carried_point(child, "at", rotation, offset)?;
                moved.insert_str(moved.len() - 1, &format!(" {angle}"));
                edits.push(SexpEdit::replace(start, end, moved));
            }
            tag @ ("start" | "mid" | "end" | "center" | "at") => {
                let moved = carried_point(child, tag, rotation, offset)?;
                edits.push(SexpEdit::replace(start, end, moved));
            }
            // KiCad draws these again.
            "filled_polygon" | "render_cache" => edits.push(deletion(text, (start, end))),
            "fill" if kind == "zone" => {
                if let Some(rest) = child.strip_prefix("(fill yes") {
                    edits.push(SexpEdit::replace(start, end, format!("(fill{rest}")));
                }
            }
            _ => {}
        }
    }
    Ok(apply_edits(text.to_string(), edits))
}

/// Whether a board can hold something at `x`, `y`, in mm.
pub(super) fn on_board(x: f64, y: f64) -> Result<(), String> {
    match [x, y]
        .into_iter()
        .find(|&mm| board_coordinate_nm(mm).is_none())
    {
        Some(mm) => Err(beyond_board_limit(mm)),
        None => Ok(()),
    }
}

/// A `(tag x y)` turned and moved.
fn carried_point(
    point: &str,
    tag: &str,
    rotation: f64,
    offset: (i64, i64),
) -> Result<String, String> {
    let node = parse_sexp(point).map_err(|error| error.to_string())?;
    let (x, y) = node
        .finite_pair()
        .ok_or_else(|| format!("an item has an unreadable {point}"))?;
    let (x, y) = carry(mm_to_nm(x), mm_to_nm(y), rotation, offset);
    on_board(nm_to_mm(x), nm_to_mm(y))?;
    Ok(format!("({tag} {} {})", mm_text(x), mm_text(y)))
}
