//! Compare saved embedded definitions without reconstructing KiCad's export order.

use super::properties;
use crate::tools::{
    library_upgrade::{new_overbars, NEW_OVERBARS},
    symbol_pins::TILDE_IS_TEXT,
};
use copperpour_sexp::schematic::{lib_pin_nodes_for_body_style, lib_pin_nodes_for_unit};
use copperpour_sexp::SexpNode;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

type Symbols<'a> = BTreeMap<&'a str, &'a SexpNode>;
type Records<'a> = Vec<&'a SexpNode>;
type Field<'a> = (bool, Option<&'a SexpNode>, Option<&'a SexpNode>);
type PinKey<'a> = (&'a str, [Option<&'a str>; 2]);
type PinValues<'a> = BTreeMap<PinKey<'a>, Vec<(Cow<'a, str>, &'a str)>>;

#[derive(PartialEq)]
struct Pin<'a> {
    electrical_type: Option<&'a SexpNode>,
    number: Records<'a>,
    name: Records<'a>,
    position: Vec<[Option<&'a SexpNode>; 2]>,
}

impl<'a> Pin<'a> {
    fn from_node(node: &'a SexpNode) -> Self {
        let text = |key| {
            node.find_all(key)
                .into_iter()
                .filter_map(|n| n.get(1))
                .collect()
        };
        Self {
            electrical_type: node.get(1),
            number: text("number"),
            name: text("name"),
            position: node
                .find_all("at")
                .into_iter()
                .map(|at| [at.get(1), at.get(2)])
                .collect(),
        }
    }
}

struct Unit<'a> {
    key: Option<&'a SexpNode>,
    names: Records<'a>,
    pins: Vec<Pin<'a>>,
}

impl<'a> Unit<'a> {
    fn from_node(node: &'a SexpNode) -> Self {
        Self {
            key: node.get(1),
            names: node.find_all("unit_name"),
            pins: node
                .find_all("pin")
                .into_iter()
                .map(Pin::from_node)
                .collect(),
        }
    }
}

struct Metadata<'a> {
    duplicate_jumpers: Records<'a>,
    jumper_groups: Records<'a>,
    fields: Vec<Field<'a>>,
    export_fields: BTreeMap<&'a str, Vec<Option<&'a SexpNode>>>,
    units: Vec<Unit<'a>>,
}

impl<'a> Metadata<'a> {
    fn from_node(node: &'a SexpNode) -> Self {
        let mut export_fields = BTreeMap::<_, Vec<_>>::new();
        let fields = node
            .find_all("property")
            .into_iter()
            .filter_map(|field| {
                let private = matches!(field.get(1), Some(SexpNode::Atom(tag)) if tag == "private");
                let start = 1 + usize::from(private);
                let name = field.get(start);
                let value = field.get(start + 1);
                match name.and_then(SexpNode::as_str) {
                    // KiCad reads ki_locked as a library attribute, not an exported field.
                    Some("ki_locked") => return None,
                    Some("ki_description") => {
                        export_fields.entry("Description").or_default().push(value);
                    }
                    Some(key) if key.eq_ignore_ascii_case("Description") => {
                        export_fields.entry("Description").or_default().push(value);
                    }
                    Some(key @ ("ki_keywords" | "ki_fp_filters")) => {
                        export_fields.entry(key).or_default().push(value);
                    }
                    _ => return Some((private, name, value)),
                }
                None
            })
            .collect();
        Self {
            duplicate_jumpers: node.find_all("duplicate_pin_numbers_are_jumpers"),
            jumper_groups: node.find_all("jumper_pin_groups"),
            fields,
            export_fields,
            units: std::iter::once(node)
                .chain(node.find_all("symbol"))
                .map(Unit::from_node)
                .collect(),
        }
    }

    fn append_changes(&self, other: &Self, subject: &str, reasons: &mut Vec<String>) {
        if self.duplicate_jumpers != other.duplicate_jumpers {
            reasons.push(format!(
                "{subject} changed duplicate_pin_numbers_are_jumpers"
            ));
        }
        if self.jumper_groups != other.jumper_groups {
            reasons.push(format!("{subject} changed jumper pin groups"));
        }
        if self.fields != other.fields {
            reasons.push(format!("{subject} changed embedded library fields"));
        }
        for field in ["Description", "ki_keywords", "ki_fp_filters"] {
            if self.export_fields.get(field) != other.export_fields.get(field) {
                reasons.push(format!("{subject} changed embedded {field}"));
            }
        }
        if self
            .units
            .iter()
            .map(|u| u.key)
            .ne(other.units.iter().map(|u| u.key))
        {
            reasons.push(format!(
                "{subject} changed embedded unit or body style records"
            ));
        } else {
            for (before, after) in self.units.iter().zip(&other.units) {
                let key = before.key.and_then(SexpNode::as_str).unwrap_or("?");
                if before.names != after.names {
                    reasons.push(format!("{subject} changed embedded unit name in {key:?}"));
                }
                if before.pins != after.pins {
                    reasons.push(format!("{subject} changed embedded pin records in {key:?}"));
                }
            }
        }
    }
}

fn selected_alternate<'a>(pin: &'a SexpNode, selection: &str) -> Option<(&'a str, &'a str)> {
    // KiCad loads alternates into a map, keeping the last entry for a name.
    let alternate = pin
        .find_all("alternate")
        .into_iter()
        .rfind(|alt| alt.get(1).and_then(SexpNode::as_str) == Some(selection))?;
    Some((alternate.get(1)?.as_str()?, alternate.get(2)?.as_str()?))
}

fn pin_values<'a>(
    pin: &'a SexpNode,
    selection: Option<&str>,
    version: u32,
) -> (Cow<'a, str>, &'a str) {
    let raw = pin.find_str("name").unwrap_or_default();
    // KiCad interprets legacy base "~" as empty, but never decodes an alternate that way.
    let base_name = if version < TILDE_IS_TEXT && raw == "~" {
        Cow::Borrowed("")
    } else if version < NEW_OVERBARS {
        Cow::Owned(new_overbars(raw).replace(' ', "_"))
    } else if raw.contains(' ') {
        Cow::Owned(raw.replace(' ', "_"))
    } else {
        Cow::Borrowed(raw)
    };
    match selection
        .filter(|name| *name != base_name.as_ref())
        .and_then(|name| selected_alternate(pin, name))
    {
        Some((name, kind)) => (Cow::Borrowed(name), kind),
        None => (
            base_name,
            pin.get(1).and_then(SexpNode::as_str).unwrap_or_default(),
        ),
    }
}

fn pin_selections(placed: &SexpNode) -> BTreeMap<&str, &str> {
    placed
        .find_all("pin")
        .into_iter()
        .filter_map(|pin| {
            let number = pin.get(1)?.as_str()?;
            let selection = pin.find_all("alternate").last()?.get(1)?.as_str()?;
            (!selection.is_empty()).then_some((number, selection))
        })
        .collect()
}

fn export_body_style(placed: &SexpNode) -> u32 {
    // Eeschema applies both setters in file order.
    placed
        .children()
        .unwrap_or_default()
        .iter()
        .rfind(|record| matches!(record.head(), Some("convert" | "body_style")))
        .and_then(|record| record.get(1)?.as_str()?.parse().ok())
        .unwrap_or(1)
}

fn active_pin_values<'a>(
    library: &'a SexpNode,
    unit: u32,
    body_style: u32,
    selections: &BTreeMap<&str, &str>,
    version: u32,
) -> PinValues<'a> {
    let mut values = PinValues::new();
    // SCH_SYMBOL::UpdatePins treats a placed body style of zero as all styles.
    let pins = if body_style == 0 {
        lib_pin_nodes_for_unit(library, unit)
    } else {
        lib_pin_nodes_for_body_style(library, unit, body_style)
    };
    // Distinguish repeated pad numbers at separate contacts. Coincident repeats
    // still keep their saved order as a conservative fallback.
    for pin in pins {
        let number = pin.find_str("number").unwrap_or_default();
        let at = pin.find("at");
        let key = (number, [1, 2].map(|i| at?.get(i)?.as_str()));
        let selection = selections.get(number).copied();
        values
            .entry(key)
            .or_default()
            .push(pin_values(pin, selection, version));
    }
    values
}

fn append_active_pin_changes(
    (was, old_lib): (&SexpNode, &SexpNode),
    (now, new_lib): (&SexpNode, &SexpNode),
    version: u32,
    subject: &str,
    reasons: &mut Vec<String>,
) {
    // A symbol on a reused sheet can export a different unit on each instance path.
    let (_, instances) = properties::instance_identity(was);
    let units = [was.find_str("unit"), now.find_str("unit")]
        .into_iter()
        .chain(instances.into_values().map(|[_, unit, ..]| unit))
        .map(|unit| unit.and_then(|u| u.parse().ok()).unwrap_or(1))
        .collect::<BTreeSet<u32>>();
    let [old_selections, new_selections] = [was, now].map(pin_selections);
    let mut changes = BTreeSet::new();
    for unit in units {
        let old = active_pin_values(
            old_lib,
            unit,
            export_body_style(was),
            &old_selections,
            version,
        );
        let new = active_pin_values(
            new_lib,
            unit,
            export_body_style(now),
            &new_selections,
            version,
        );
        for &key in old.keys().chain(new.keys()) {
            let (number, _) = key;
            let before = old.get(&key).into_iter().flatten();
            let after = new.get(&key).into_iter().flatten();
            if !before
                .clone()
                .map(|pin| &pin.0)
                .eq(after.clone().map(|pin| &pin.0))
            {
                changes.insert((number, "function"));
            }
            if !before.map(|pin| pin.1).eq(after.map(|pin| pin.1)) {
                changes.insert((number, "electrical type"));
            }
        }
    }
    reasons.extend(
        changes
            .into_iter()
            .map(|(pin, aspect)| format!("{subject} changed pin {pin} {aspect}")),
    );
}

fn definitions(sheet: &SexpNode) -> Symbols<'_> {
    // KiCad reads all cache blocks and keeps the last definition for each key.
    sheet
        .find_all("lib_symbols")
        .into_iter()
        .flat_map(|libs| libs.find_all("symbol"))
        .filter_map(|node| Some((node.get(1)?.as_str()?, node)))
        .collect()
}

fn library_key(symbol: &SexpNode) -> Option<&str> {
    symbol
        .find_str("lib_name")
        .or_else(|| symbol.find_str("lib_id"))
}

pub(super) fn append_changes(
    before: (&SexpNode, &Symbols<'_>),
    after: (&SexpNode, &Symbols<'_>),
    reasons: &mut Vec<String>,
) {
    let (old_defs, new_defs) = (definitions(before.0), definitions(after.0));
    // Identical saved records can have different meanings across file formats.
    let version_changed = before.0.find_all("version") != after.0.find_all("version");
    let version = before
        .0
        .find_str("version")
        .and_then(|version| version.parse::<u32>().ok())
        .unwrap_or(u32::MAX);
    let mut old_metadata = BTreeMap::new();
    let mut new_metadata = BTreeMap::new();
    for (&uuid, &was) in before.1 {
        let Some(&now) = after.1.get(uuid) else {
            continue;
        };
        if version_changed {
            let baseline_version = before.0.find_str("version").unwrap_or("unknown");
            let candidate_version = after.0.find_str("version").unwrap_or("unknown");
            reasons.push(format!(
                "cannot compare embedded symbol metadata across schematic format versions \
                 (baseline {baseline_version}, candidate {candidate_version})"
            ));
            return;
        }
        let reference = properties::reference(was).unwrap_or("?");
        let subject = format!("symbol {uuid} ({reference})");
        if was.find_all("lib_name") != now.find_all("lib_name") {
            reasons.push(format!(
                "{subject} changed embedded library identity (lib_name)"
            ));
            continue;
        }
        if let Some(key) = library_key(was) {
            // The earlier identity and connectivity checks have already run.
            if let (Some(&old_lib), Some(&new_lib)) = (old_defs.get(key), new_defs.get(key)) {
                let old = old_metadata
                    .entry(key)
                    .or_insert_with(|| Metadata::from_node(old_lib));
                let new = new_metadata
                    .entry(key)
                    .or_insert_with(|| Metadata::from_node(new_lib));
                old.append_changes(new, &subject, reasons);
                append_active_pin_changes(
                    (was, old_lib),
                    (now, new_lib),
                    version,
                    &subject,
                    reasons,
                );
            }
        }
    }
}
