//! What follows a symbol that `move_connected` moves.
//!
//! The symbol moves as `move_schematic_component` moves it. This module plans
//! the rest from the sheet as loaded:
//!
//! - A wire between two moved pins travels whole. So does a wire island that
//!   holds a moved pin and, those wires aside, nothing that stays, with the
//!   labels, junctions, directive labels and no-connects on it.
//! - A horizontal or vertical wire that goes on to something that stays keeps
//!   its line. Its end on a moved pin slides along it, and a new wire covers
//!   what is left between that end and the pin.
//! - Any other contact of a moved pin stays where it is, and a new wire joins
//!   it to the pin: another pin, a sheet pin, a bus entry, a second such wire
//!   end, a diagonal wire.
//!
//! The plan judges no net. The handler writes the result only when
//! `move_net_changes` finds every pin on the net it had and `contact_changes`
//! finds everything else on the pins it was drawn to.

use crate::tools::sch_block_move::{misplaced_item_in, raw_points, shift_raw};
use crate::tools::sch_connectivity::{
    COINCIDENT_TOLERANCE, NetRoot, bus_entry_wire_ends, drawn_net_graph_for, same_schematic_point,
    schematic_pin_endpoint, schematic_point, schematic_point_on_wire,
};
use crate::tools::sch_layout_score::collinear_overlap;
use crate::tools::sch_wiring::NoConnectCarry;
use copperpour_schematic_editor as cse;
use copperpour_sexp::SexpNode;
use copperpour_sexp::geometry::round6;
use copperpour_sexp::schematic::{
    Wire, extract_buses, extract_labels, extract_sheet_pins, extract_wires, parse_at,
};
use std::collections::{BTreeMap, BTreeSet, HashSet};

type Point = (f64, f64);

/// What the move changes besides the symbol and the no-connects on its pins.
#[derive(Default)]
pub(crate) struct ConnectedMove {
    /// Items that travelled whole, by kind, as `move_region` counts them.
    pub(crate) items_moved: BTreeMap<&'static str, usize>,
    /// Each travelled item's UUID and the anchor the written file must hold:
    /// its `(at …)`, or its first `(xy …)` for a wire.
    pub(crate) anchors: Vec<(String, Point)>,
    /// Each wire whose end slid, with the ends it must be written with.
    pub(crate) stretched: Vec<(String, Point, Point)>,
    /// Each contact left behind and the pin a new wire must join it to.
    pub(crate) bridges: Vec<(Point, Point)>,
    /// No-connects on no pin that travelled with their wire. Markers on a pin
    /// are left to `carry_no_connects`.
    pub(crate) no_connects: Vec<NoConnectCarry>,
}

impl ConnectedMove {
    /// Leave out the travelled junctions that the junction pass pruned: on the
    /// sheet as loaded, and not in `candidate`, the one about to be written.
    pub(crate) fn drop_pruned_junctions(&mut self, before: &SexpNode, candidate: &SexpNode) {
        let dots = |tree: &SexpNode| -> BTreeSet<String> {
            tree.find_all("junction")
                .into_iter()
                .filter_map(|dot| dot.find_str("uuid").map(str::to_owned))
                .collect()
        };
        let pruned = &dots(before) - &dots(candidate);
        let planned = self.anchors.len();
        self.anchors.retain(|(uuid, _)| !pruned.contains(uuid));
        let dropped = planned - self.anchors.len();
        if let Some(count) = self.items_moved.get_mut("junctions") {
            *count -= dropped;
        }
        self.items_moved.retain(|_, count| *count > 0);
    }

    /// The first planned item the written sheet does not hold as planned: a
    /// travelled item by its anchor, a stretched wire by its UUID and both
    /// ends, a `drawn` leg of a new wire by its ends.
    pub(crate) fn unwritten(&self, written: &SexpNode, drawn: &[[Point; 2]]) -> Option<String> {
        if let Some(reason) = misplaced_item_in(written, &self.anchors) {
            return Some(reason);
        }
        let wires = extract_wires(written);
        let spans = |wire: &Wire, a: Point, b: Point| {
            let (start, end) = ((wire.x1, wire.y1), (wire.x2, wire.y2));
            (same_schematic_point(start, a) && same_schematic_point(end, b))
                || (same_schematic_point(start, b) && same_schematic_point(end, a))
        };
        for (uuid, start, end) in &self.stretched {
            match wires
                .iter()
                .find(|wire| wire.uuid.as_deref() == Some(uuid.as_str()))
            {
                Some(wire) if spans(wire, *start, *end) => {}
                Some(wire) => {
                    return Some(format!(
                        "wire {uuid} was written from ({}, {}) to ({}, {}), expected ({}, {}) to ({}, {})",
                        wire.x1, wire.y1, wire.x2, wire.y2, start.0, start.1, end.0, end.1
                    ));
                }
                None => return Some(format!("wire {uuid} is missing from the written schematic")),
            }
        }
        drawn
            .iter()
            .find(|[a, b]| !wires.iter().any(|wire| spans(wire, *a, *b)))
            .map(|[a, b]| {
                format!(
                    "the new wire from ({}, {}) to ({}, {}) is missing from the written schematic",
                    a.0, a.1, b.0, b.1
                )
            })
    }
}

/// Translate what travels with the `selected` symbols and slide the wire ends
/// that follow their pins, or return why the move cannot be planned. The
/// symbols themselves are the caller's to move, after this.
pub(crate) fn plan_connected_move(
    sch: &mut cse::Schematic,
    before: &SexpNode,
    selected: &BTreeSet<String>,
    (dx, dy): Point,
) -> Result<ConnectedMove, Vec<String>> {
    let Some(placed) = crate::tools::drawn_symbol_pins(before) else {
        return Err(vec![crate::tools::UNRESOLVED_PIN_GEOMETRY.to_owned()]);
    };
    // Stacked pins are one contact, so the moved pins are keyed by their point.
    let mut moved = BTreeMap::new();
    let mut stays: Vec<Point> = Vec::new();
    for (instance, pins) in &placed {
        let follows = instance
            .uuid
            .as_deref()
            .is_some_and(|uuid| selected.contains(uuid));
        for (pin, transform) in pins {
            // Wire ends are written from these, so they are saved coordinates.
            let (x, y) = schematic_pin_endpoint(pin, *transform);
            let at = (round6(x), round6(y));
            if follows {
                moved.insert(schematic_point(x, y), at);
            } else {
                stays.push(at);
            }
        }
    }
    stays.extend(extract_sheet_pins(before));
    let buses = extract_buses(before);
    stays.extend(bus_entry_wire_ends(before, &buses, COINCIDENT_TOLERANCE));
    let fixed: HashSet<NetRoot> = stays.iter().map(|&(x, y)| schematic_point(x, y)).collect();

    let on_moved = |(x, y): Point| moved.contains_key(&schematic_point(x, y));
    let wires: Vec<Wire> = sch
        .wires
        .iter()
        .map(|wire| Wire {
            uuid: Some(wire.uuid.clone()),
            ..span(wire.start, wire.end)
        })
        .collect();
    // A wire between two moved pins moves with them, and holds nothing back.
    let strap = |wire: &Wire| on_moved((wire.x1, wire.y1)) && on_moved((wire.x2, wire.y2));
    let others: Vec<Wire> = wires.iter().filter(|wire| !strap(wire)).cloned().collect();
    // Drawn islands, before KiCad joins them by name: a label travels with the
    // wire it is on, and its name still reaches the rest of its net.
    let mut graph = drawn_net_graph_for(before, &others, &extract_labels(before));
    let held: HashSet<NetRoot> = stays.iter().map(|&(x, y)| graph.root_at(x, y)).collect();
    let free: HashSet<NetRoot> = moved
        .values()
        .map(|&(x, y)| graph.root_at(x, y))
        .filter(|root| !held.contains(root))
        .collect();
    // The moved pins whose contact goes on to something that stays.
    let contacts: Vec<Point> = moved
        .values()
        .copied()
        .filter(|&(x, y)| !free.contains(&graph.root_at(x, y)))
        .collect();
    let rides: Vec<bool> = wires
        .iter()
        .map(|wire| strap(wire) || free.contains(&graph.root_at(wire.x1, wire.y1)))
        .collect();
    // Whether what sits at a point goes with the symbol: on a free island, or
    // on a wire that travels.
    let mut travels = |at: Point| {
        free.contains(&graph.root_at(at.0, at.1))
            || wires
                .iter()
                .zip(&rides)
                .any(|(wire, &rides)| rides && schematic_point_on_wire(at, wire))
    };

    let shifted = |(x, y): Point| (round6(x + dx), round6(y + dy));
    // Each wire's ends as the move leaves them.
    let mut planned: Vec<(Point, Point)> = wires
        .iter()
        .zip(&rides)
        .map(|(wire, &rides)| {
            let (start, end) = ((wire.x1, wire.y1), (wire.x2, wire.y2));
            if rides {
                (shifted(start), shifted(end))
            } else {
                (start, end)
            }
        })
        .collect();
    let mut blocked = Vec::new();
    let mut bridges = Vec::new();
    for pin in contacts {
        let target = shifted(pin);
        let mut contact = pin;
        if let Some((index, far)) = lone_wire_end(&wires, &rides, pin, &fixed) {
            let uuid = &sch.wires.as_slice()[index].uuid;
            // Only the part of the move along the wire can lengthen it.
            let vertical = same_schematic_point((pin.0, far.1), far);
            contact = if vertical {
                (pin.0, target.1)
            } else {
                (target.0, pin.1)
            };
            if same_schematic_point(contact, far) {
                blocked.push(format!(
                    "wire {uuid} from ({}, {}) to ({}, {}) would be left with no length",
                    pin.0, pin.1, far.0, far.1
                ));
                continue;
            }
            planned[index] = if same_schematic_point(planned[index].0, pin) {
                (contact, far)
            } else {
                (far, contact)
            };
        }
        if !same_schematic_point(contact, target) {
            bridges.push((contact, target));
        }
    }
    // The move must not lay one wire along another.
    for (index, &(start, end)) in planned.iter().enumerate() {
        for (other, &(a, b)) in planned.iter().enumerate().skip(index + 1) {
            if collinear_overlap(&span(start, end), &span(a, b))
                && !collinear_overlap(&wires[index], &wires[other])
            {
                blocked.push(format!(
                    "wires {} and {} would lie along each other",
                    sch.wires.as_slice()[index].uuid,
                    sch.wires.as_slice()[other].uuid
                ));
            }
        }
    }
    if !blocked.is_empty() {
        return Err(blocked);
    }

    let mut items_moved = BTreeMap::new();
    let mut anchors = Vec::new();
    let mut record = |kind: &'static str, uuid: &str, anchor: Point| {
        *items_moved.entry(kind).or_default() += 1;
        // KiCad writes a UUID on every item; one without has nothing for the
        // readback to find it by.
        if !uuid.is_empty() {
            anchors.push((uuid.to_owned(), shifted(anchor)));
        }
    };
    let mut stretched = Vec::new();
    for (index, wire) in sch.wires.iter_mut().enumerate() {
        if rides[index] {
            record("wires", &wire.uuid, wire.start);
            wire.translate(dx, dy);
        } else if planned[index] != (wire.start, wire.end) {
            (wire.start, wire.end) = planned[index];
            stretched.push((wire.uuid.clone(), wire.start, wire.end));
        }
    }
    for label in sch.labels.iter_mut() {
        if travels(label.position()) {
            record("labels", &label.uuid, label.position());
            label.translate(dx, dy);
        }
    }
    for label in sch.global_labels.iter_mut() {
        if travels(label.position()) {
            record("global_labels", &label.uuid, label.position());
            label.translate(dx, dy);
        }
    }
    for label in sch.hierarchical_labels.iter_mut() {
        if travels(label.position()) {
            record("hierarchical_labels", &label.uuid, label.position());
            label.translate(dx, dy);
        }
    }
    for junction in &mut sch.junctions {
        if travels(junction.position()) {
            record("junctions", &junction.uuid, junction.position());
            junction.translate(dx, dy);
        }
    }
    for node in &mut sch.raw_other {
        if node.tag() != Some("netclass_flag") {
            continue;
        }
        let Some((kind, Some(points))) = raw_points(node) else {
            continue;
        };
        if travels(points[0]) {
            record(kind, node.get_value("uuid").unwrap_or(""), points[0]);
            shift_raw(node, dx, dy);
        }
    }
    let mut no_connects = Vec::new();
    for marker in &mut sch.no_connects {
        let from = (marker.x, marker.y);
        if !on_moved(from) && travels(from) {
            marker.x += dx;
            marker.y += dy;
            no_connects.push(NoConnectCarry {
                uuid: marker.uuid.clone(),
                from,
                to: (marker.x, marker.y),
            });
        }
    }
    Ok(ConnectedMove {
        items_moved,
        anchors,
        stretched,
        bridges,
        no_connects,
    })
}

/// The one wire that ends on `pin` and can follow it, as its index and its
/// other end. `None` leaves the contact as it is: for a second wire end there,
/// a pin, sheet pin or bus entry that does not move, or a diagonal wire. A
/// wire that travels is no wire end to wait for.
fn lone_wire_end(
    wires: &[Wire],
    rides: &[bool],
    pin: Point,
    fixed: &HashSet<NetRoot>,
) -> Option<(usize, Point)> {
    let at = |x, y| same_schematic_point((x, y), pin);
    let mut ends = wires
        .iter()
        .enumerate()
        .filter(|&(index, _)| !rides[index])
        .filter_map(
            |(index, wire)| match (at(wire.x1, wire.y1), at(wire.x2, wire.y2)) {
                (true, false) => Some((index, (wire.x2, wire.y2))),
                (false, true) => Some((index, (wire.x1, wire.y1))),
                _ => None,
            },
        );
    let (index, far) = ends.next()?;
    let on_axis =
        same_schematic_point((pin.0, far.1), far) || same_schematic_point((far.0, pin.1), far);
    let held = ends.next().is_some() || fixed.contains(&schematic_point(pin.0, pin.1));
    (on_axis && !held).then_some((index, far))
}

/// How the move would change what a pin, label, junction, directive label or
/// no-connect touches. `move_net_changes` compares pins and net names: it sees
/// no directive label or no-connect, no label left off its wire while another
/// keeps the net's name, and no wire that only passes over a pin.
pub(crate) fn contact_changes(before: &SexpNode, after: &SexpNode) -> Vec<String> {
    let (was, now) = (item_pins(before), item_pins(after));
    was.iter()
        .filter(|(key, (_, pins))| now.get(*key).is_some_and(|(_, held)| held != pins))
        .map(|(_, ((kind, (x, y)), _))| {
            format!("the {kind} at ({x}, {y}) would not touch what it touches now")
        })
        .collect()
}

/// Each such item, by its UUID or as a pin of its owner: its kind and place,
/// and the pins on the wires drawn through it. Nets joined by name alone are
/// not joined here.
fn item_pins(tree: &SexpNode) -> BTreeMap<String, ((&'static str, Point), BTreeSet<String>)> {
    const KINDS: [(&str, &str); 6] = [
        ("label", "label"),
        ("global_label", "global label"),
        ("hierarchical_label", "hierarchical label"),
        ("junction", "junction"),
        ("netclass_flag", "directive label"),
        ("no_connect", "no-connect"),
    ];
    let wires = extract_wires(tree);
    let mut graph = drawn_net_graph_for(tree, &wires, &extract_labels(tree));
    let mut found: Vec<(String, &'static str, Point)> = Vec::new();
    let mut pins = Vec::new();
    for (instance, unit) in crate::tools::drawn_symbol_pins(tree).unwrap_or_default() {
        let owner = instance.uuid.as_deref().unwrap_or(&instance.reference);
        // By place among the unit's pins: two pins can share a number.
        for (place, (pin, transform)) in unit.into_iter().enumerate() {
            let (x, y) = schematic_pin_endpoint(&pin, transform);
            let key = format!("{owner} pin {place}");
            pins.push((graph.root_at(x, y), key.clone()));
            found.push((key, "pin", (x, y)));
        }
    }
    for (tag, kind) in KINDS {
        for node in tree.find_all(tag) {
            let uuid = node.find("uuid").and_then(|uuid| uuid.get(1)?.as_str());
            let (Some(uuid), Some((x, y, _))) = (uuid, parse_at(node)) else {
                continue;
            };
            found.push((uuid.to_owned(), kind, (x, y)));
        }
    }
    found
        .into_iter()
        .map(|(key, kind, at)| {
            // The graph joins what meets at a point, not a point within a
            // wire's span to that wire.
            let mut roots = BTreeSet::from([graph.root_at(at.0, at.1)]);
            for wire in &wires {
                if schematic_point_on_wire(at, wire) {
                    roots.insert(graph.root_at(wire.x1, wire.y1));
                }
            }
            let held = pins
                .iter()
                .filter(|(root, _)| roots.contains(root))
                .map(|(_, pin)| pin.clone())
                .collect();
            (key, ((kind, at), held))
        })
        .collect()
}

/// The straight line from `a` to `b`, as a wire to compare with the sheet's.
fn span(a: Point, b: Point) -> Wire {
    Wire {
        x1: a.0,
        y1: a.1,
        x2: b.0,
        y2: b.1,
        uuid: None,
    }
}

/// Whether a leg of `path` would lie along a wire already on the sheet.
pub(crate) fn stacks_on_wire(path: &[Point], wires: &[Wire]) -> bool {
    path.windows(2).any(|leg| {
        let leg = span(leg[0], leg[1]);
        wires.iter().any(|wire| collinear_overlap(&leg, wire))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str =
        include_str!("../../../copperpour-core/tests/fixtures/move_connected_kicad10.kicad_sch");

    /// The readback the handler runs after its write, against a sheet that
    /// does not hold the move.
    #[test]
    fn unwritten_names_the_first_item_the_sheet_does_not_hold() {
        let tree = copperpour_sexp::parse_sexp(FIXTURE).unwrap();
        let riser = "900efb54-1894-464c-95c9-f7bb218bdec0".to_owned();
        let plan = |anchors: &[(&str, Point)], stretched: &[(&str, Point, Point)]| ConnectedMove {
            items_moved: BTreeMap::new(),
            anchors: anchors
                .iter()
                .map(|&(uuid, at)| (uuid.to_owned(), at))
                .collect(),
            stretched: stretched
                .iter()
                .map(|&(uuid, start, end)| (uuid.to_owned(), start, end))
                .collect(),
            bridges: Vec::new(),
            no_connects: Vec::new(),
        };
        let rail = [[(50.8, 54.61), (63.5, 54.61)]];
        let as_saved = plan(
            &[(&riser, (50.8, 46.99))],
            &[(&riser, (50.8, 38.1), (50.8, 46.99))],
        );
        assert_eq!(as_saved.unwritten(&tree, &rail), None);

        assert_eq!(
            plan(&[(&riser, (50.8, 44.45))], &[]).unwritten(&tree, &[]),
            Some(format!(
                "item {riser} was written at (50.8, 46.99), expected (50.8, 44.45)"
            ))
        );
        assert_eq!(
            plan(&[], &[(&riser, (50.8, 44.45), (50.8, 38.1))]).unwritten(&tree, &[]),
            Some(format!(
                "wire {riser} was written from (50.8, 46.99) to (50.8, 38.1), expected \
                 (50.8, 44.45) to (50.8, 38.1)"
            ))
        );
        let gone = "00000000-0000-4000-8000-000000000000";
        assert_eq!(
            plan(&[], &[(gone, (0.0, 0.0), (2.54, 0.0))]).unwritten(&tree, &[]),
            Some(format!("wire {gone} is missing from the written schematic"))
        );
        assert_eq!(
            plan(&[], &[]).unwritten(&tree, &[[(50.8, 54.61), (50.8, 52.07)]]),
            Some(
                "the new wire from (50.8, 54.61) to (50.8, 52.07) is missing from the written \
                 schematic"
                    .to_owned()
            )
        );
    }
}
