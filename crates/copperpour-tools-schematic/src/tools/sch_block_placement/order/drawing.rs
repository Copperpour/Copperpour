use super::graph::Edge;
use super::Selection;
use crate::tools::sch_block_placement::{
    inventory::{Inventory, Point},
    topology::{Island, Terminal, Topology},
};
use crate::tools::sch_connectivity::{redraw_net_graph, same_schematic_point, NetRoot};
use crate::tools::sch_wire_runs::measure_wire_runs;
use copperpour_sexp::schematic::{extract_labels, parse_at, Label, Wire};
use copperpour_sexp::SexpNode;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Boundary<'a> {
    pub edge: &'a Edge<'a>,
    pub ends: [Point; 2],
    pub wires: Vec<&'a str>,
    pub length_mm: f64,
    pub attachments: Vec<Value>,
}

pub(super) struct Drawing<'a> {
    pub owners: BTreeMap<&'a str, usize>,
    pub boundaries: Vec<Boundary<'a>>,
}

impl<'a> Drawing<'a> {
    pub fn from_sheet(
        tree: &'a SexpNode,
        inventory: &'a Inventory<'_>,
        selection: &Selection<'a>,
        edges: &'a [Edge<'a>],
    ) -> Result<Self, String> {
        let labels = extract_labels(tree);
        let topology = Topology::new(tree, inventory, &labels);
        let measured = measure_wire_runs(tree)?;
        let mut runs = BTreeMap::<_, Vec<_>>::new();
        let mut graph = redraw_net_graph(tree, &inventory.wires, &labels);
        for (ends, length_mm, ids) in measured.runs_with_wire_ids() {
            runs.entry(root(&mut graph, ends[0]))
                .or_default()
                .push((ends, length_mm, ids));
        }
        let mut drawing = Self {
            owners: selection.owners.clone(),
            boundaries: Vec::new(),
        };
        let mut by_island = BTreeMap::new();
        for edge in edges {
            if edge.from.physical.drawn != edge.to.physical.drawn {
                return Err(format!(
                    "{} has no single drawn boundary island",
                    edge.name(selection)
                ));
            }
            by_island.insert(edge.from.physical.drawn, edge);
        }
        let mut islands: Vec<_> = topology.islands.iter().collect();
        islands.sort_by_key(|(_, island)| {
            island.terminals.iter().find_map(|terminal| match terminal {
                Terminal::Pin(part, pin) => Some((part.id, pin.lib.number.as_str())),
                Terminal::Label(_) => None,
            })
        });
        for (&island_id, island) in islands {
            let owners: BTreeSet<_> = island
                .terminals
                .iter()
                .filter_map(|terminal| match terminal {
                    Terminal::Pin(part, _) => selection.owners.get(part.id.uuid).copied(),
                    Terminal::Label(_) => None,
                })
                .collect();
            if owners.is_empty() {
                continue;
            }
            if let Some(&edge) = by_island.get(&island_id) {
                let mut candidates = runs.remove(&island_id).unwrap_or_default();
                // Keep attached drawing with its block. If an intermediate
                // label allows two safe cuts, replace the longer free run.
                candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
                let selected = candidates.into_iter().find_map(|(ends, length_mm, ids)| {
                    let (ends, items) = split(tree, island, edge, selection, &labels, ends, &ids)?;
                    // IDs read by the run checker refer to the same saved wires
                    // already indexed in the placement inventory.
                    let wires = tree
                        .find_all("wire")
                        .into_iter()
                        .filter_map(|wire| wire.find_str("uuid"))
                        .filter(|id| ids.contains(id))
                        .collect();
                    Some((
                        Boundary {
                            edge,
                            ends,
                            wires,
                            length_mm,
                            attachments: island
                                .terminals
                                .iter()
                                .filter_map(|terminal| match terminal {
                                    Terminal::Label(label) => Some(json!({
                                        "kind": "label", "uuid": label.uuid, "name": label.net,
                                        "at_mm": [label.x, label.y],
                                    })),
                                    Terminal::Pin(_, _) => None,
                                })
                                .chain(
                                    island
                                        .junctions
                                        .iter()
                                        .map(|point| json!({"kind": "junction", "at_mm": point})),
                                )
                                .collect(),
                        },
                        items,
                    ))
                });
                let (boundary, items) = selected.ok_or_else(|| {
                    format!(
                        "{} has no replaceable drawn run with its taps and labels preserved",
                        edge.name(selection)
                    )
                })?;
                for (uuid, owner) in items {
                    drawing.claim(uuid, owner)?;
                }
                drawing.boundaries.push(boundary);
            } else {
                let owner = *owners.first().unwrap();
                if owners.len() != 1 || island.terminals.iter().any(|terminal| {
                    matches!(terminal, Terminal::Pin(part, _) if selection.owners.get(part.id.uuid) != Some(&owner))
                }) {
                    let name = selection.nodes[owner].reference;
                    return Err(format!("{name} has a drawn connection outside its block without a supported signal boundary"));
                }
                for uuid in island_items(tree, island) {
                    drawing.claim(uuid, owner)?;
                }
            }
        }
        drawing
            .boundaries
            .sort_by_key(|boundary| (boundary.edge.from.anchor, boundary.edge.to.anchor));
        Ok(drawing)
    }

    fn claim(&mut self, uuid: &'a str, owner: usize) -> Result<(), String> {
        if self
            .owners
            .insert(uuid, owner)
            .is_some_and(|previous| previous != owner)
        {
            return Err(format!("item {uuid} belongs to more than one drawing"));
        }
        Ok(())
    }
}

fn root(graph: &mut crate::tools::sch_connectivity::NetGraph, point: Point) -> NetRoot {
    graph.root_at(point.0, point.1)
}

type Assigned<'a> = Vec<(&'a str, usize)>;

fn split<'a>(
    tree: &'a SexpNode,
    island: &Island<'_, 'a>,
    edge: &Edge<'_>,
    selection: &Selection<'_>,
    labels: &[Label],
    mut ends: [Point; 2],
    removed: &[&str],
) -> Option<([Point; 2], Assigned<'a>)> {
    let remaining: Vec<Wire> = island
        .wires
        .iter()
        .filter(|w| !removed.contains(&w.uuid.as_deref().unwrap_or_default()))
        .map(|w| (*w).clone())
        .collect();
    let mut graph = redraw_net_graph(tree, &remaining, labels);
    let from = root(&mut graph, edge.from.physical.tip);
    let to = root(&mut graph, edge.to.physical.tip);
    if from == to {
        return None;
    }
    if root(&mut graph, ends[0]) == to {
        ends.reverse();
    }
    if root(&mut graph, ends[0]) != from || root(&mut graph, ends[1]) != to {
        return None;
    }
    let mut owner_at = |point| {
        let root = root(&mut graph, point);
        if root == from {
            Some(edge.from.node)
        } else if root == to {
            Some(edge.to.node)
        } else {
            None
        }
    };
    for terminal in &island.terminals {
        let owner = owner_at(terminal.tip())?;
        if let Terminal::Pin(part, _) = terminal {
            if selection.owners.get(part.id.uuid) != Some(&owner) {
                return None;
            }
        }
    }
    let retained_items = island_items_at(tree, island)
        .filter(|(uuid, _)| !removed.contains(uuid))
        .map(|(uuid, at)| Some((uuid, owner_at(at)?)))
        .collect::<Option<_>>()?;
    Some((ends, retained_items))
}

fn island_items<'a>(tree: &'a SexpNode, island: &Island<'_, 'a>) -> impl Iterator<Item = &'a str> {
    island_items_at(tree, island).map(|(uuid, _)| uuid)
}

fn island_items_at<'a>(
    tree: &'a SexpNode,
    island: &Island<'_, 'a>,
) -> impl Iterator<Item = (&'a str, Point)> {
    let mut items = Vec::new();
    for wire in &island.wires {
        let uid = wire.uuid.as_deref().unwrap();
        // The wire UUID is owned by Inventory rather than borrowed from the tree.
        if let Some(item) = tree
            .find_all("wire")
            .into_iter()
            .find(|item| item.find_str("uuid") == Some(uid))
        {
            items.push((item.find_str("uuid").unwrap(), wire.ends()[0]));
        }
    }
    for item in tree.children().into_iter().flatten() {
        let Some((x, y, _)) = parse_at(item) else {
            continue;
        };
        let at = (x, y);
        let attached = match item.head() {
            Some("junction") => island.junctions.iter().any(|&p| same_schematic_point(p, at)),
            Some("no_connect") => island.terminals.iter().any(|t| same_schematic_point(t.tip(), at)),
            Some("label" | "global_label" | "hierarchical_label") => island.terminals.iter().any(
                |t| matches!(t, Terminal::Label(label) if label.uuid.as_deref() == item.find_str("uuid") && same_schematic_point(t.tip(), at))
            ),
            _ => false,
        };
        if attached {
            if let Some(uuid) = item.find_str("uuid") {
                items.push((uuid, at));
            }
        }
    }
    items.into_iter()
}
