use super::{ConnectorRole, Feedback, PortId, Selection};
use crate::tools::sch_block_placement::inventory::{Inventory, Part, Pin};
use crate::tools::sch_connectivity::NetRoot;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub(super) struct Port<'a> {
    pub node: usize,
    pub physical: &'a Pin,
    boundary: PortId<'a>,
    pub(super) anchor: PortId<'a>,
    through_series: bool,
    direction: Direction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Drive,
    Receive,
    PassiveConnector,
    Unclear,
}

pub(super) struct Edge<'a> {
    pub from: Port<'a>,
    pub to: Port<'a>,
    pub feedback: bool,
}

impl Edge<'_> {
    pub fn name(&self, selection: &Selection<'_>) -> String {
        format!(
            "{} to {}",
            selection.nodes[self.from.node].reference, selection.nodes[self.to.node].reference
        )
    }

    fn evidence(&self, selection: &Selection<'_>) -> Value {
        json!({
            "from": self.from.anchor, "to": self.to.anchor,
            "from_reference": selection.nodes[self.from.node].reference,
            "to_reference": selection.nodes[self.to.node].reference,
            "from_boundary": self.from.boundary,
            "to_boundary": self.to.boundary,
        })
    }
}

type Roots<'a> = BTreeMap<NetRoot, Vec<(&'a Part<'a>, &'a Pin)>>;

pub(super) fn edges<'a>(
    inventory: &'a Inventory<'_>,
    selection: &Selection<'a>,
    feedback: &[Feedback<'_>],
    report: &mut Value,
) -> Result<Vec<Edge<'a>>, String> {
    let mut roots = Roots::new();
    for part in inventory.parts.values() {
        for pin in &part.pins {
            roots.entry(pin.net).or_default().push((part, pin));
        }
    }
    let mut projected = BTreeMap::<_, Vec<Port<'a>>>::new();
    for (node, spec) in selection.nodes.iter().enumerate() {
        let part = inventory.symbol(spec.id)?;
        for &id in &spec.series {
            let member = inventory.symbol(id)?;
            let (far, anchor) = series_port(inventory, part, member)?;
            projected.entry(far.net).or_default().push(Port {
                node,
                physical: far,
                boundary: pin_id(member, far),
                anchor: pin_id(part, anchor),
                through_series: true,
                direction: pin_direction(anchor, None),
            });
        }
        for pin in &part.pins {
            projected.entry(pin.net).or_default().push(Port {
                node,
                physical: pin,
                boundary: pin_id(part, pin),
                anchor: pin_id(part, pin),
                through_series: false,
                direction: pin_direction(pin, spec.connector),
            });
        }
    }

    let mut edges = Vec::new();
    let mut connector_sides = BTreeMap::new();
    // A named root can get a different representative from the connectivity
    // merge. Order evidence and refusals by the saved pins instead.
    let mut roots: Vec<_> = roots.into_iter().collect();
    roots.sort_by_key(|(_, pins)| (pins[0].0.id, pins[0].1.lib.number.as_str()));
    for (root, pins) in roots {
        let nodes: BTreeSet<_> = pins
            .iter()
            .filter_map(|(part, _)| selection.owners.get(part.id.uuid).copied())
            .collect();
        if nodes.len() < 2 {
            continue;
        }
        let participants = nodes
            .iter()
            .map(|&i| selection.nodes[i].reference)
            .collect::<Vec<_>>();
        let description = participants.join(", ");
        if inventory.is_rail(root)
            || pins.iter().any(|(_, pin)| {
                matches!(pin.lib.electrical_type.as_str(), "power_in" | "power_out")
            })
        {
            report["ignored_edges"].as_array_mut().unwrap().push(json!({
                "nodes": participants, "reason": "power_or_ground",
            }));
            continue;
        }
        if nodes.len() > 2 {
            return Err(format!("unsupported signal fanout on {description}"));
        }
        let possible_drivers = pins
            .iter()
            .filter(|(_, pin)| {
                matches!(
                    pin.lib.electrical_type.as_str(),
                    "output" | "open_collector" | "open_emitter" | "tri_state" | "bidirectional"
                )
            })
            .count();
        let ports = projected.get(&root).map_or(&[][..], Vec::as_slice);
        let projected_drivers = ports
            .iter()
            .filter(|port| {
                port.direction == Direction::Drive && port.physical.lib.electrical_type == "passive"
            })
            .count();
        if possible_drivers + projected_drivers > 1 {
            return Err(format!(
                "signal has several possible drivers on {description}"
            ));
        }
        if pins
            .iter()
            .any(|(part, _)| !selection.owners.contains_key(part.id.uuid))
        {
            return Err(format!(
                "signal on {description} has an attachment on an unselected symbol"
            ));
        }
        let [a, b] = ports else {
            return Err(format!(
                "unclear direction or unsupported fanout on {description}"
            ));
        };
        if a.node == b.node || (a.through_series && b.through_series) {
            return Err(format!(
                "signal on {description} needs one unambiguous port per node and at most one series resistor"
            ));
        }
        let (from, to) = match (a.direction, b.direction) {
            (Direction::Drive, Direction::Receive | Direction::PassiveConnector)
            | (Direction::PassiveConnector, Direction::Receive) => (*a, *b),
            (Direction::Receive | Direction::PassiveConnector, Direction::Drive)
            | (Direction::Receive, Direction::PassiveConnector) => (*b, *a),
            _ => return Err(format!("unclear signal direction on {description}")),
        };
        for (port, side) in [(from, ConnectorRole::Input), (to, ConnectorRole::Output)] {
            if selection.nodes[port.node].connector.is_some()
                && connector_sides
                    .insert(port.node, side)
                    .is_some_and(|previous| previous != side)
            {
                return Err(format!(
                    "{} has mixed signal directions; declare its intended connector role",
                    selection.nodes[port.node].reference
                ));
            }
        }
        let feedback = feedback
            .iter()
            .any(|link| link.from == from.anchor && link.to == to.anchor);
        let edge = Edge { from, to, feedback };
        let mut evidence = edge.evidence(selection);
        let output = if feedback {
            evidence["reason"] = json!("declared_feedback");
            "ignored_edges"
        } else {
            "edges"
        };
        report[output].as_array_mut().unwrap().push(evidence);
        edges.push(edge);
    }
    for link in feedback {
        if !edges
            .iter()
            .any(|edge| edge.from.anchor == link.from && edge.to.anchor == link.to)
        {
            let reference = |port: &PortId<'_>| {
                selection
                    .nodes
                    .iter()
                    .find(|node| node.id == port.symbol)
                    .map_or_else(
                        || port.symbol.uuid.to_owned(),
                        |node| node.reference.to_owned(),
                    )
            };
            return Err(format!(
                "declared feedback {}.{} to {}.{} does not match an observed directed link",
                reference(&link.from),
                link.from.pin,
                reference(&link.to),
                link.to.pin
            ));
        }
    }
    Ok(edges)
}

fn series_port<'a>(
    inventory: &Inventory<'_>,
    anchor: &'a Part<'_>,
    member: &'a Part<'_>,
) -> Result<(&'a Pin, &'a Pin), String> {
    let reason = || {
        format!(
            "{} is not one drawn series resistor to {}",
            member.inst.reference, anchor.inst.reference
        )
    };
    let [a, b] = member.pins.as_slice() else {
        return Err(reason());
    };
    if member.library_reference() != Some("R")
        || a.net == b.net
        || [a, b]
            .iter()
            .any(|pin| pin.lib.electrical_type != "passive" || inventory.is_rail(pin.net))
    {
        return Err(reason());
    }
    let anchor_pins = |pin: &Pin| {
        anchor
            .pins
            .iter()
            .filter(|other| other.net == pin.net)
            .collect::<Vec<_>>()
    };
    match (anchor_pins(a).as_slice(), anchor_pins(b).as_slice()) {
        ([near], []) if near.drawn == a.drawn => Ok((b, *near)),
        ([], [near]) if near.drawn == b.drawn => Ok((a, *near)),
        _ => Err(reason()),
    }
}

fn pin_id<'a>(part: &'a Part<'a>, pin: &'a Pin) -> PortId<'a> {
    PortId {
        symbol: part.id,
        pin: &pin.lib.number,
    }
}

fn pin_direction(pin: &Pin, connector: Option<Option<ConnectorRole>>) -> Direction {
    match (pin.lib.electrical_type.as_str(), connector) {
        ("passive", Some(Some(ConnectorRole::Input)))
        | ("output", None | Some(None | Some(ConnectorRole::Input))) => Direction::Drive,
        ("passive", Some(Some(ConnectorRole::Output)))
        | ("input", None | Some(None | Some(ConnectorRole::Output))) => Direction::Receive,
        ("passive", Some(None)) => Direction::PassiveConnector,
        _ => Direction::Unclear,
    }
}

pub(super) fn columns(edges: &[Edge<'_>], selection: &Selection<'_>) -> Result<Vec<usize>, String> {
    let mut incoming = vec![0; selection.nodes.len()];
    let mut columns = vec![0; selection.nodes.len()];
    let forward: Vec<_> = edges.iter().filter(|edge| !edge.feedback).collect();
    let mut linked = BTreeSet::new();
    for edge in &forward {
        incoming[edge.to.node] += 1;
        linked.extend([edge.from.node, edge.to.node]);
    }
    let mut ready: Vec<_> = (0..incoming.len())
        .filter(|&node| incoming[node] == 0)
        .collect();
    let mut visited = 0;
    while let Some(node) = ready.pop() {
        visited += 1;
        for edge in forward.iter().filter(|edge| edge.from.node == node) {
            let to = edge.to.node;
            columns[to] = columns[to].max(columns[node] + 1);
            incoming[to] -= 1;
            if incoming[to] == 0 {
                ready.push(to);
            }
        }
    }
    if visited != columns.len() {
        return Err("signal order has a cycle without a declared feedback link".into());
    }
    if linked.len() != columns.len() {
        let unlinked = (0..columns.len())
            .filter(|node| !linked.contains(node))
            .map(|node| selection.nodes[node].reference)
            .collect::<Vec<_>>();
        return Err(format!(
            "no forward signal link for {}",
            unlinked.join(", ")
        ));
    }
    Ok(columns)
}
