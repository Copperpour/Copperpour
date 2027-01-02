//! KiCad 11 pin-to-pad maps. KiCad's netlist names footprint pads, so the
//! project answer resolves each symbol pin's pad as eeschema's
//! `SCH_PIN::GetEffectivePadNumber` does for the default variant.

use crate::tools::footprint_text;
use crate::tools::library::{is_lib_id, resolve_footprint_path};
use copperpour_sexp::SexpNode;
use copperpour_sexp::parser::parse_sexp;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Clone, Copy, Default, PartialEq)]
enum Mode {
    #[default]
    LibraryDefault,
    NamedMap,
    Identity,
    Delegate,
}

/// A placed symbol's `pin_map_override`; none means the library default.
/// `map` is kept only in named-map mode, the one mode that reads it.
#[derive(Clone, Default)]
pub(super) struct Override<'a> {
    mode: Mode,
    map: Option<&'a str>,
    edits: Vec<(&'a str, &'a str)>,
}

pub(super) enum PinMapError {
    Malformed(String),
    Unresolved(String),
}

fn pair(node: &SexpNode) -> Option<(&str, &str)> {
    Some((node.get(1)?.as_str()?, node.get(2)?.as_str()?))
}

impl<'a> Override<'a> {
    pub(super) fn of(symbol: &'a SexpNode) -> Result<Self, PinMapError> {
        let Some(node) = symbol.find("pin_map_override") else {
            return Ok(Self::default());
        };
        let mode = match node.find_str("mode") {
            None | Some("library_default") => Mode::LibraryDefault,
            Some("named_map") => Mode::NamedMap,
            Some("identity") => Mode::Identity,
            Some("delegate") => Mode::Delegate,
            Some(other) => {
                return Err(PinMapError::Malformed(format!(
                    "unknown pin map mode '{other}'"
                )));
            }
        };
        let edits = node
            .find_all("edit")
            .into_iter()
            .map(pair)
            .collect::<Option<_>>()
            .ok_or_else(|| PinMapError::Malformed("malformed pin map edit".into()))?;
        let map = node.find_str("map").filter(|_| mode == Mode::NamedMap);
        Ok(Self { mode, map, edits })
    }

    /// Units 2..N may follow unit 1's record. A missing or delegating one is
    /// the library default.
    pub(super) fn delegated(self, unit_one: Option<&Self>) -> Self {
        if self.mode != Mode::Delegate {
            return self;
        }
        unit_one
            .filter(|unit_one| unit_one.mode != Mode::Delegate)
            .cloned()
            .unwrap_or_default()
    }
}

/// The pad of each symbol pin that has an entry. Other pins keep their number.
pub(super) fn pin_pads(
    lib: &SexpNode,
    footprint: &str,
    over: &Override,
) -> Result<BTreeMap<String, String>, PinMapError> {
    let mut pads = BTreeMap::new();
    if over.mode == Mode::Identity {
        return Ok(pads);
    }
    let maps = lib
        .find("pin_maps")
        .map(|maps| maps.find_all("pin_map"))
        .unwrap_or_default();
    // A repeated map name replaces the earlier map, as in eeschema's parser.
    let named = |name: &str| {
        maps.iter()
            .rev()
            .find(|map| map.get(1).and_then(SexpNode::as_str) == Some(name))
            .copied()
    };
    let mut map = over.map.and_then(named);
    // A missing named map falls back to the footprint's map, as in eeschema.
    if map.is_none() {
        let associated = lib
            .find("associated_footprints")
            .map(|list| list.find_all("footprint"))
            .unwrap_or_default();
        if !associated.is_empty() && footprint.contains("${") {
            return Err(PinMapError::Unresolved(format!(
                "footprint '{footprint}' uses a text variable, so its pin map is unknown"
            )));
        }
        map = associated
            .into_iter()
            .find(|entry| entry.get(1).and_then(SexpNode::as_str) == Some(footprint))
            .and_then(|entry| entry.find_str("map"))
            .and_then(named);
    }
    let entries = map.map(|map| map.find_all("entry")).unwrap_or_default();
    for entry in entries {
        let (pin, pad) =
            pair(entry).ok_or_else(|| PinMapError::Malformed("malformed pin map entry".into()))?;
        // A repeated entry replaces the earlier one.
        pads.insert(pin.to_owned(), pad.to_owned());
    }
    // The first edit of a pin wins.
    for (pin, pad) in over.edits.iter().rev() {
        pads.insert((*pin).to_owned(), (*pad).to_owned());
    }
    Ok(pads)
}

/// The pad numbers of a footprint in the library tables of the project at
/// `root`. Empty when it is not found or is not one whole footprint, and then
/// KiCad takes every pin to have a pad of its own number.
pub(super) fn footprint_pads(footprint: &str, root: &Path) -> BTreeSet<String> {
    let read = || {
        let path = resolve_footprint_path(footprint, root.parent()).ok()?;
        let source = std::fs::read_to_string(path).ok()?;
        parse_sexp(&footprint_text(&source)).ok()
    };
    let footprint = is_lib_id(footprint).then(read).flatten();
    let Some(footprint) = footprint.filter(|f| matches!(f.head(), Some("footprint" | "module")))
    else {
        return BTreeSet::new();
    };
    let pads = footprint.find_all("pad").into_iter();
    pads.filter_map(|pad| pad.get(1)?.as_str())
        .filter(|number| !number.is_empty())
        .map(str::to_owned)
        .collect()
}
