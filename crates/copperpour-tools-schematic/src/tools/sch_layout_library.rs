//! Compare saved embedded definitions and prove a few export-neutral edits.

use super::properties;
use crate::tools::{
    library_upgrade::{NEW_OVERBARS, new_overbars},
    sch_connectivity::schematic_point,
    symbol_pins::TILDE_IS_TEXT,
};
use copperpour_sexp::SexpNode;
use copperpour_sexp::schematic::{lib_pin_nodes_for_body_style, lib_pin_nodes_for_unit};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

type Symbols<'a> = BTreeMap<&'a str, &'a SexpNode>;
type Records<'a> = Vec<&'a SexpNode>;
type Field<'a> = (bool, Option<&'a SexpNode>, Option<&'a SexpNode>);
type PinKey<'a> = (&'a str, [Option<&'a str>; 2]);
type PinValues<'a> = BTreeMap<PinKey<'a>, Vec<(Cow<'a, str>, &'a str)>>;

// Export parity was checked on both KiCad releases that write this format.
const CHECKED_EXPORT_VERSION: u32 = 20260306;

struct Pin<'a> {
    node: &'a SexpNode,
    electrical_type: Option<&'a SexpNode>,
    number: Records<'a>,
    name: Records<'a>,
    position: Vec<[Option<&'a SexpNode>; 2]>,
}

impl PartialEq for Pin<'_> {
    fn eq(&self, other: &Self) -> bool {
        // Keep the existing saved metadata comparison. The proof inspects
        // raw pin records separately before making an exception to it.
        self.electrical_type == other.electrical_type
            && self.number == other.number
            && self.name == other.name
            && self.position == other.position
    }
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
            node,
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

    fn number(&self) -> Option<&'a str> {
        let [number] = self.number.as_slice() else {
            return None;
        };
        number.as_str()
    }

    fn record(&self, tag: &str) -> Option<&'a [SexpNode]> {
        let [record]: [_; 1] = self.node.find_all(tag).try_into().ok()?;
        record.children()
    }

    fn other_records_match(&self, other: &Self, edited: &str) -> Option<()> {
        self.node
            .children()?
            .iter()
            .filter(|record| record.head() != Some(edited))
            .eq(other
                .node
                .children()?
                .iter()
                .filter(|record| record.head() != Some(edited)))
            .then_some(())
    }

    fn stack_effects(&self) -> Option<&'a [SexpNode]> {
        let [SexpNode::Atom(tag), SexpNode::Str(_), effects @ ..] = self.record("number")? else {
            return None;
        };
        (tag == "number"
            && (effects.is_empty() || matches!(effects, [node] if node.head() == Some("effects"))))
        .then_some(effects)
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

    fn ordered_pin_numbers(&self) -> Option<Vec<&'a str>> {
        let mut positions = BTreeMap::new();
        for pin in &self.pins {
            let [
                SexpNode::Atom(tag),
                SexpNode::Atom(x),
                SexpNode::Atom(y),
                SexpNode::Atom(angle),
            ] = pin.record("at")?
            else {
                return None;
            };
            if tag != "at" || !matches!(angle.as_str(), "0" | "90" | "180" | "270") {
                return None;
            }
            let x: f64 = x.parse().ok()?;
            let y: f64 = y.parse().ok()?;
            if !x.is_finite() || !y.is_finite() {
                return None;
            }
            // KiCad loads library Y inverted and sorts by integer X then Y.
            if positions
                .insert(schematic_point(x, -y), pin.number()?)
                .is_some()
            {
                return None;
            }
        }
        Some(positions.into_values().collect())
    }
}

fn decimal_pin_number(value: &str) -> Option<u32> {
    // StrNumCmp accumulates decimal runs in signed int. Avoid overflow,
    // leading-zero ties and locale-dependent digits.
    if value.len() > 9 || value.starts_with('0') || !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

fn unit_slot(node: &SexpNode) -> Option<u32> {
    let [unit]: [_; 1] = node.find_all("unit").try_into().ok()?;
    decimal_pin_number(unit.get(1)?.as_str()?)
}

fn unit_key_slot(unit_key: &str, library: &str) -> Option<u32> {
    let (prefix, slot) = unit_key.strip_suffix("_1")?.rsplit_once('_')?;
    (Some(prefix) == library.rsplit(':').next()).then_some(())?;
    decimal_pin_number(slot)
}

fn literal_library_key(name: &str) -> bool {
    // KiCad decodes {slash} and drops a leading colon from empty nicknames.
    // The proof requires the saved spelling to identify the actual key.
    !name.contains(['{', '}', '\0']) && name.split(':').all(|segment| !segment.is_empty())
}

fn saved_uuid(record: &SexpNode) -> Option<uuid::Uuid> {
    let [SexpNode::Atom(tag), SexpNode::Str(value)] = record.children()? else {
        return None;
    };
    let uuid = uuid::Uuid::parse_str(value).ok()?;
    // Rust also accepts spellings that KiCad can replace with a random ID.
    (tag == "uuid" && !uuid.is_nil() && uuid.hyphenated().to_string().eq_ignore_ascii_case(value))
        .then_some(uuid)
}

fn root_path(sheet: &SexpNode) -> Option<String> {
    // Neither proof resolves child sheets or legacy top-level instances.
    if sheet.find("sheet").is_some() || sheet.find("symbol_instances").is_some() {
        return None;
    }
    let [uuid]: [_; 1] = sheet.find_all("uuid").try_into().ok()?;
    let uuid = saved_uuid(uuid)?;
    Some(format!("/{uuid}"))
}

struct RootInstance<'a> {
    project: &'a str,
    reference: &'a str,
    slot: u32,
}

fn root_instance<'a>(symbol: &'a SexpNode, root: &str) -> Option<RootInstance<'a>> {
    let [instances]: [_; 1] = symbol.find_all("instances").try_into().ok()?;
    let [project]: [_; 1] = instances.find_all("project").try_into().ok()?;
    let [path]: [_; 1] = project.find_all("path").try_into().ok()?;
    let [saved_reference]: [_; 1] = path.find_all("reference").try_into().ok()?;
    let slot = unit_slot(symbol)?;
    let reference = properties::reference(symbol)?;
    if path.get(1)?.as_str()? != root
        || unit_slot(path)? != slot
        || saved_reference.get(1)?.as_str()? != reference
    {
        return None;
    }
    Some(RootInstance {
        project: project.get(1)?.as_str()?,
        reference,
        slot,
    })
}

/// Require every saved use of this definition to make the same unit choice
/// in its placed symbol and in its one saved root instance.
fn unplaced_unit(sheet: &SexpNode, key: &str, edited: u32, slots: &BTreeSet<u32>) -> Option<()> {
    let root = root_path(sheet)?;
    for symbol in sheet.find_all("symbol") {
        let names = symbol
            .find_all("lib_id")
            .into_iter()
            .chain(symbol.find_all("lib_name"))
            .map(|record| record.get(1)?.as_str())
            .collect::<Option<Vec<_>>>()?;
        if names.iter().any(|name| !literal_library_key(name)) {
            return None;
        }
        if !names.contains(&key) {
            continue;
        }
        let placed = root_instance(symbol, &root)?.slot;
        if symbol.find_all("lib_name").len() > 1
            || symbol.find_all("lib_id").len() != 1
            || !slots.contains(&placed)
            || placed == edited
        {
            return None;
        }
    }
    Some(())
}

fn decimal_stack(value: &str) -> Option<Vec<u32>> {
    const LIMIT: u32 = 64;
    let body = value.strip_prefix('[')?.strip_suffix(']')?;
    if let Some((first, last)) = body.split_once('-') {
        let first = decimal_pin_number(first)?;
        let last = decimal_pin_number(last)?;
        return (last.checked_sub(first)? < LIMIT && first < last)
            .then(|| (first..=last).collect());
    }
    let numbers: Vec<_> = body
        .split(',')
        .take(LIMIT as usize + 1)
        .map(decimal_pin_number)
        .collect::<Option<_>>()?;
    (numbers.len() > 1
        && numbers.len() <= LIMIT as usize
        && numbers.windows(2).all(|pair| pair[0] < pair[1]))
    .then_some(numbers)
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

    fn append_changes(
        &self,
        other: &Self,
        neutral_pin_unit: Option<&str>,
        neutral_name_unit: Option<&str>,
        subject: &str,
        reasons: &mut Vec<String>,
    ) {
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
                if before.names != after.names && neutral_name_unit != Some(key) {
                    reasons.push(format!("{subject} changed embedded unit name in {key:?}"));
                }
                if before.pins != after.pins && neutral_pin_unit != Some(key) {
                    reasons.push(format!("{subject} changed embedded pin records in {key:?}"));
                }
            }
        }
    }
}

/// Prove one position edit or one spelling change to an isolated stack.
/// KiCad sorts raw numbers before expanding stacks; a sole stack sorts after
/// every decimal number in either spelling. Position order is checked separately.
fn neutral_pin_edit<'a>(
    before: (&SexpNode, &Metadata<'a>),
    after: (&SexpNode, &Metadata<'_>),
    key: &str,
) -> Option<&'a str> {
    let ((old_sheet, old), (new_sheet, new)) = (before, after);
    if old.units.len() != new.units.len() {
        return None;
    }
    let mut slots = BTreeSet::new();
    let mut numbers = BTreeSet::new();
    let mut changed = None;
    let mut expanded_stack = None;
    for (index, (was, now)) in old.units.iter().zip(&new.units).enumerate() {
        if was.key != now.key || was.pins.len() != now.pins.len() {
            return None;
        }
        if index == 0 {
            if !was.pins.is_empty() {
                return None;
            }
            continue;
        }
        let unit_key = was.key?.as_str()?;
        let slot = unit_key_slot(unit_key, key)?;
        if !slots.insert(slot) {
            return None;
        }
        for (old_pin, new_pin) in was.pins.iter().zip(&now.pins) {
            let (old_number, new_number) = (old_pin.number()?, new_pin.number()?);
            let moved = old_pin.position != new_pin.position;
            let respelled = old_number != new_number;
            if respelled {
                let expansion = decimal_stack(old_number)?;
                old_pin.other_records_match(new_pin, "number")?;
                if old_pin.stack_effects()? != new_pin.stack_effects()?
                    || expansion != decimal_stack(new_number)?
                {
                    return None;
                }
                expanded_stack = Some((old_number, new_number, expansion));
            } else if !numbers.insert(decimal_pin_number(old_number)?) {
                return None;
            } else if moved {
                old_pin.other_records_match(new_pin, "at")?;
                if old_pin.record("at")?.get(3)? != new_pin.record("at")?.get(3)? {
                    return None;
                }
            } else if old_pin.node != new_pin.node {
                return None;
            }
            // One edit per proof, by design: the KiCad fixtures check a single pin.
            if (moved || respelled) && changed.replace((unit_key, slot, was, now)).is_some() {
                return None;
            }
        }
    }
    let (unit_key, slot, was, now) = changed?;
    let old_order = was.ordered_pin_numbers()?;
    let new_order = now.ordered_pin_numbers()?;
    let same_order = if let Some((old, new, expanded)) = expanded_stack {
        expanded.iter().all(|n| !numbers.contains(n))
            && old_order
                .into_iter()
                .map(|number| if number == old { new } else { number })
                .eq(new_order)
    } else {
        old_order == new_order
    };
    if !same_order {
        return None;
    }
    unplaced_unit(old_sheet, key, slot, &slots)?;
    unplaced_unit(new_sheet, key, slot, &slots)?;
    Some(unit_key)
}

fn unique_definition<'a>(sheet: &'a SexpNode, key: &str) -> Option<&'a SexpNode> {
    let [cache]: [_; 1] = sheet.find_all("lib_symbols").try_into().ok()?;
    let mut definition = None;
    for symbol in cache.find_all("symbol") {
        let name = symbol.get(1)?.as_str()?;
        if !literal_library_key(name) {
            return None;
        }
        if name == key && (definition.replace(symbol).is_some() || symbol.find("extends").is_some())
        {
            return None;
        }
    }
    definition
}

fn definition_slots(definition: &SexpNode, key: &str) -> Option<BTreeSet<u32>> {
    let mut slots = BTreeSet::new();
    for unit in definition.find_all("symbol") {
        if !slots.insert(unit_key_slot(unit.get(1)?.as_str()?, key)?) {
            return None;
        }
    }
    Some(slots)
}

struct Placement<'a> {
    instance: RootInstance<'a>,
    lib_id: &'a str,
    key: &'a str,
    uuid: uuid::Uuid,
}

fn unique_saved_uuids(sheet: &SexpNode) -> Option<()> {
    // KiCad increments duplicate IDs during parsing. A duplicate anywhere in
    // the file can consume an ID belonging to a later symbol.
    let mut ids = BTreeSet::new();
    let mut pending = vec![sheet];
    while let Some(node) = pending.pop() {
        if node.head() == Some("uuid") {
            if !ids.insert(saved_uuid(node)?) {
                return None;
            }
        } else if let Some(children) = node.children() {
            pending.extend(children);
        }
    }
    Some(())
}

/// Prove which single unit slot an alias supplies in this flat saved context.
fn secondary_alias_slot(sheet: &SexpNode, alias: &str) -> Option<u32> {
    let root = root_path(sheet)?;
    unique_saved_uuids(sheet)?;
    let mut placements = Vec::new();
    for symbol in sheet.find_all("symbol") {
        let instance = root_instance(symbol, &root)?;
        let reference = instance.reference;
        let digit = reference.find(|c: char| !c.is_ascii_alphabetic())?;
        decimal_pin_number(reference.get(digit..)?)?;
        let [lib_id]: [_; 1] = symbol.find_all("lib_id").try_into().ok()?;
        let [uuid]: [_; 1] = symbol.find_all("uuid").try_into().ok()?;
        let key = library_key(symbol)?;
        let id = lib_id.get(1)?.as_str()?;
        if symbol.find_all("lib_name").len() > 1
            || !literal_library_key(key)
            || !literal_library_key(id)
        {
            return None;
        }
        placements.push(Placement {
            instance,
            lib_id: id,
            key,
            uuid: saved_uuid(uuid)?,
        });
    }
    let mut uses = placements.iter().filter(|placement| placement.key == alias);
    let secondary = uses.next()?;
    if uses.next().is_some() || secondary.lib_id == alias {
        return None;
    }
    let reference = secondary.instance.reference;
    let mut peers = placements.iter().filter(|placement| {
        placement.key != alias && placement.instance.reference.eq_ignore_ascii_case(reference)
    });
    let primary = peers.next()?;
    // The exporters keep the lowest UUID among equivalent references, then
    // use the other placement's definition only for its saved unit.
    if peers.next().is_some()
        || primary.instance.project != secondary.instance.project
        || primary.instance.reference != reference
        || primary.lib_id != secondary.lib_id
        || primary.key != primary.lib_id
        || primary.uuid >= secondary.uuid
        || primary.instance.slot == secondary.instance.slot
    {
        return None;
    }
    let slot = secondary.instance.slot;
    let defaults = definition_slots(unique_definition(sheet, primary.key)?, primary.key)?;
    let overrides = definition_slots(unique_definition(sheet, alias)?, alias)?;
    (defaults.contains(&primary.instance.slot)
        && defaults.contains(&slot)
        && overrides.contains(&slot))
    .then_some(slot)
}

fn neutral_alias_unit_name<'a>(
    before: (&SexpNode, &Metadata<'a>),
    after: (&SexpNode, &Metadata<'_>),
    key: &str,
) -> Option<&'a str> {
    let (old, new) = (before.1, after.1);
    if old.units.len() != new.units.len() {
        return None;
    }
    let mut changed = None;
    for (was, now) in old.units.iter().zip(&new.units) {
        if was.key != now.key || was.pins != now.pins {
            return None;
        }
        if was.names != now.names {
            let unit_key = was.key?.as_str()?;
            let plain_unit_name = |records: &[&SexpNode]| match records {
                [] => true,
                [record] => matches!(
                    record.children(),
                    Some([SexpNode::Atom(tag), SexpNode::Str(_)]) if tag == "unit_name"
                ),
                _ => false,
            };
            if !plain_unit_name(&was.names)
                || !plain_unit_name(&now.names)
                || changed.replace(unit_key).is_some()
            {
                return None;
            }
        }
    }
    let unit_key = changed?;
    let changed_slot = unit_key_slot(unit_key, key)?;
    let placed_slot = secondary_alias_slot(before.0, key)?;
    (placed_slot != changed_slot && secondary_alias_slot(after.0, key)? == placed_slot)
        .then_some(unit_key)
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
    let mut neutral_units = BTreeMap::new();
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
                let (neutral_pin_unit, neutral_name_unit) =
                    *neutral_units.entry(key).or_insert_with(|| {
                        if version == CHECKED_EXPORT_VERSION
                            && before.0.find_all("version").len() == 1
                            && old_lib != new_lib
                            && unique_definition(before.0, key).is_some()
                            && unique_definition(after.0, key).is_some()
                        {
                            (
                                neutral_pin_edit((before.0, old), (after.0, new), key),
                                neutral_alias_unit_name((before.0, old), (after.0, new), key),
                            )
                        } else {
                            (None, None)
                        }
                    });
                old.append_changes(new, neutral_pin_unit, neutral_name_unit, &subject, reasons);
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
