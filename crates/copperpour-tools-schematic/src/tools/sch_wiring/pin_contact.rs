//! Evidence that a wire endpoint really touches a placed symbol pin.

use crate::tools::NamedPin;
use copperpour_sexp::schematic::{find_lib_symbol, parse_at};

pub(super) fn kicad_reads_symbol_angle(position: Option<&copperpour_sexp::SexpNode>) -> bool {
    use copperpour_sexp::SexpNode::Atom;
    // KiCad requires a numeric token and switches on its truncated value.
    // The general-purpose parse_at defaults missing or malformed angles to zero.
    let read_angle = || {
        let [_, _, _, Atom(value)] = position?.children()? else {
            return None;
        };
        let angle: f64 = value.parse().ok()?;
        Some(angle.trunc())
    };
    matches!(read_angle(), Some(0.0 | 90.0 | 180.0 | 270.0))
}

/// Cut the fraction off each placed symbol's angle, as KiCad does on load, so
/// pins are found where KiCad puts them.
pub(super) fn truncate_symbol_angles(tree: &mut copperpour_sexp::SexpNode) {
    use copperpour_sexp::SexpNode::{Atom, List};
    let List(items) = tree else { return };
    for symbol in items.iter_mut().filter(|n| n.head() == Some("symbol")) {
        let List(fields) = symbol else { continue };
        for at in fields.iter_mut().filter(|n| n.head() == Some("at")) {
            if let List(at) = at
                && let [_, _, _, Atom(angle)] = &mut at[..]
                && let Ok(degrees) = angle.parse::<f64>()
            {
                *angle = degrees.trunc().to_string();
            }
        }
    }
}

pub(super) struct PlacedPinDefinition<'a> {
    placed: &'a copperpour_sexp::SexpNode,
    instance: copperpour_sexp::schematic::SymbolInstance,
    pins: Vec<&'a copperpour_sexp::SexpNode>,
}

pub(super) fn placed_pin_definition<'a>(
    tree: &'a copperpour_sexp::SexpNode,
    named: &NamedPin,
) -> Option<PlacedPinDefinition<'a>> {
    use copperpour_sexp::schematic::{lib_pin_nodes_for_body_style, symbol_instance};
    let uuid = named.instance_uuid.as_deref()?;
    let mut instances = tree
        .find_all("symbol")
        .into_iter()
        .filter(|node| node.find_str("uuid") == Some(uuid));
    let placed = instances.next()?;
    if instances.next().is_some() {
        return None;
    }
    let inst = symbol_instance(placed)?;
    let libs = tree.find("lib_symbols")?.find_all("symbol");
    let lib = find_lib_symbol(&libs, &inst)?;
    let pins: Vec<_> =
        lib_pin_nodes_for_body_style(lib, inst.unit, crate::tools::symbol_body_style(placed))
            .into_iter()
            .filter(|pin| pin.find_str("number") == Some(named.pin.number.as_str()))
            .collect();
    let verified = !pins.is_empty()
        && pins.iter().all(|pin| {
            parse_at(pin).is_some_and(|(x, y, _)| (x, y) == (named.pin.local_x, named.pin.local_y))
        });
    verified.then_some(PlacedPinDefinition {
        placed,
        instance: inst,
        pins,
    })
}

pub(super) fn can_confirm_pin_contact(definition: &PlacedPinDefinition<'_>, number: &str) -> bool {
    let PlacedPinDefinition { placed, pins, .. } = definition;
    // KiCad uses the last position if (at ...) is repeated, but pin lookup
    // uses the first. Only confirm contact when the saved position is unique.
    let positions = placed.find_all("at");
    let [position] = positions.as_slice() else {
        return false;
    };
    // Read the saved angle without parse_at's zero default.
    let angle = position.get_f64(3);
    if !matches!(angle.map(f64::trunc), Some(0.0 | 90.0 | 180.0 | 270.0)) {
        return false;
    }
    // The same first-vs-last placement ambiguity applies inside library pins.
    if pins.iter().any(|pin| pin.find_all("at").len() != 1) {
        return false;
    }
    let mut placed_pins = placed
        .find_all("pin")
        .into_iter()
        .filter(|pin| pin.get(1).and_then(|n| n.as_str()) == Some(number));
    let selected = placed_pins.next();
    if placed_pins.next().is_some() {
        return false;
    }
    let selections = selected.map_or_else(Vec::new, |pin| pin.find_all("alternate"));
    let alternate = match selections.as_slice() {
        [] => None,
        [selection] => match selection.get(1).and_then(|n| n.as_str()) {
            Some(name) => (!name.is_empty()).then_some(name),
            None => return false,
        },
        _ => return false,
    };
    // Visibility does not disqualify a pin from electrical contact.
    let eligible = |pin: &copperpour_sexp::SexpNode| {
        let kind = match alternate {
            None => pin.get(1)?.as_str()?,
            Some(name) => {
                let mut definitions = pin
                    .find_all("alternate")
                    .into_iter()
                    .filter(|alt| alt.get(1).and_then(|n| n.as_str()) == Some(name));
                let selected = definitions.next()?;
                if definitions.next().is_some() {
                    return Some(false);
                }
                selected.get(2)?.as_str()?
            }
        };
        Some(!matches!(kind, "no_connect" | "unconnected"))
    };
    // A repeated pin number in one body must not let one eligible copy mask
    // an ineligible one. Resolve the electrical type of each.
    pins.iter().all(|pin| eligible(pin) == Some(true))
}

pub(super) fn saved_contact_references<'a>(
    definition: &PlacedPinDefinition<'a>,
) -> Option<Vec<(&'a str, &'a str)>> {
    let mut records = Vec::new();
    for instances in definition.placed.find_all("instances") {
        for project in instances.find_all("project") {
            for path in project.find_all("path") {
                let (references, units) = (path.find_all("reference"), path.find_all("unit"));
                let ([reference], [unit]) = (references.as_slice(), units.as_slice()) else {
                    return None;
                };
                let reference = reference
                    .get(1)?
                    .as_str()
                    .filter(|value| !value.is_empty())?;
                let path = path.get(1)?.as_str()?;
                if unit.get_f64(1) != Some(f64::from(definition.instance.unit)) {
                    return None;
                }
                records.push((path, reference));
            }
        }
    }
    Some(records)
}

pub(crate) fn contact_instance_paths(
    schematic: &std::path::Path,
    tree: &copperpour_sexp::SexpNode,
) -> Option<Vec<String>> {
    let owners = crate::tools::resolve_schematic_owners(schematic).ok()?;
    if owners.is_empty() {
        return tree.find_str("uuid").map(|uuid| vec![format!("/{uuid}")]);
    }
    Some(
        owners
            .into_iter()
            .flat_map(|owner| owner.instance_paths)
            .collect(),
    )
}

pub(super) fn is_canonical_instance_path(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|path| {
        path.split('/').all(|segment| {
            uuid::Uuid::try_parse(segment).is_ok_and(|id| {
                id.hyphenated()
                    .encode_lower(&mut uuid::Uuid::encode_buffer())
                    == segment
            })
        })
    })
}

pub(super) fn contact_references_agree<'a>(
    from: &PlacedPinDefinition<'_>,
    to: &PlacedPinDefinition<'_>,
    instance_paths: impl FnOnce() -> Option<&'a [String]>,
) -> bool {
    let (Some(from_records), Some(to_records)) =
        (saved_contact_references(from), saved_contact_references(to))
    else {
        return false;
    };
    let endpoints = [
        (from.instance.reference.as_str(), from_records),
        (to.instance.reference.as_str(), to_records),
    ];
    // If KiCad can pick a different annotation, prove both requested
    // references occur together in the actual hierarchy, not a foreign path.
    if endpoints
        .iter()
        .all(|(reference, records)| records.iter().all(|(_, saved)| saved == reference))
    {
        return true;
    }
    // KiCad treats alternate UUID spellings and extra slashes as the same
    // path. Do not let a second spelling evade the conflict check.
    if endpoints.iter().any(|(_, records)| {
        records
            .iter()
            .any(|(path, _)| !is_canonical_instance_path(path))
    }) {
        return false;
    }
    instance_paths().is_some_and(|paths| {
        paths.iter().any(|path| {
            endpoints.iter().all(|(reference, records)| {
                if records.is_empty() {
                    return true;
                }
                let mut on_path = records.iter().filter(|(saved_path, _)| *saved_path == path);
                on_path.next().is_some_and(|(_, saved)| saved == reference)
                    && on_path.next().is_none()
            })
        })
    })
}
