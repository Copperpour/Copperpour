//! Read the live board and build and verify the IPC mutations for a sync.

use super::footprints::{
    build_added_footprint, listed_pad_properties, sorted_difference, update_footprint_item,
};
use super::plan::{footprint_conflict, listed};
use super::{
    BoardFootprint, BoardState, Bounds, CopperItem, CopperKind, FootprintWithoutSymbol,
    LiveSnapshot, NetChange, PadPin, PlanStatus, PlannedChange, Point, PreparedFootprint,
    RoutedCopper, StagingEvidence, SymbolSheet, SyncDiagnostic, SyncPlan,
};
use crate::tools::library::PadFabricationProperty;
use crate::tools::library_footprint::{CarriedByKiCad, reported_fab_property};
use crate::tools::pcb_footprint_update::{ZoneNet, zone_net_from_settings};
use anyhow::bail;
use anyhow::{Context, Result};
use copperpour_ipc::builders::field_text;
use copperpour_ipc::proto::kiapi::common::types::{
    DocumentSpecifier, LibraryIdentifier, LockedState, Vector2,
};
use copperpour_sexp::SexpNode;
use prost::Message;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// Count bound only: this does not claim a byte-size or listener-size limit.
const SYNC_CREATE_CHUNK_SIZE: usize = 32;

pub(super) fn create_sync_items_in(
    client: &copperpour_ipc::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
    creates: &[prost_types::Any],
) -> Result<()> {
    for chunk in creates.chunks(SYNC_CREATE_CHUNK_SIZE) {
        client.create_items_in(document.clone(), chunk.to_vec())?;
    }
    Ok(())
}

/// How many pads and how many drawn items a footprint carries, its instance
/// attributes, and the 3D model files it names.
///
/// The two counts are the numbers #244 got wrong in opposite directions: every
/// graphic became a pad, so pads went up by exactly the number of drawings, and
/// drawings went to zero. The attributes and models are what #789's sync used
/// to leave off.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct FootprintShape {
    pub(super) pads: usize,
    pub(super) drawings: usize,
    unreadable_pads: usize,
    kiid: Option<String>,
    library_id: Option<LibraryIdentifier>,
    position_nm: Option<Vector2>,
    rotation: Option<f64>,
    layer: i32,
    locked: bool,
    attributes: AttributeSet,
    /// Sorted, so the comparison does not depend on the order KiCad lists them.
    model_files: Vec<String>,
    /// Every field by name: the mandatory four and the custom ones (#789).
    fields: BTreeMap<String, FieldShape>,
    /// Each pad with a fabrication property, by number, sorted (#149). A pad
    /// KiCad reports as `PFP_NONE`, or before 10.0.7 not at all, has none.
    pad_properties: Vec<(String, PadFabricationProperty)>,
    /// Each pad's zone connection style, by number, sorted.
    pad_zones: Vec<(String, i32)>,
    /// Each pad with a pin function or type, by number, sorted (#895).
    pad_pins: Vec<(String, PadPin)>,
    pad_nets: Vec<(String, String)>,
    /// The footprint's own copper clearance override in nm, `None` when
    /// inherited.
    copper_clearance: Option<i64>,
    /// The footprint's own zone connection, an unset one as inherited, as
    /// KiCad reads it (`FromProtoEnum<ZONE_CONNECTION>`).
    zone_connection: i32,
    /// The footprint's private layers, sorted and deduplicated as `LSET`.
    private_layers: Vec<i32>,
    /// Number of reference points on the footprint.
    reference_points: usize,
    /// Its rule areas as the refresh compares them, sorted (#1244); `None`
    /// when a zone could not be read.
    rule_areas: Option<Vec<Vec<u8>>>,
    /// Its sheet name, sheet file and footprint filters (#237).
    sheet: SymbolSheet,
    symbol_path: Option<String>,
}

/// What a field shows: its text, its layer, whether it is visible and
/// whether KiCad keeps it upright as the footprint turns.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldShape {
    text: String,
    layer: i32,
    visible: bool,
    upright: bool,
}

impl FieldShape {
    fn of(field: &copperpour_ipc::proto::kiapi::board::types::Field) -> Self {
        let board_text = field.text.as_ref();
        Self {
            text: board_text
                .and_then(|text| text.text.as_ref())
                .map(|text| text.text.clone())
                .unwrap_or_default(),
            layer: board_text.map(|text| text.layer).unwrap_or_default(),
            visible: field.visible,
            upright: board_text
                .and_then(|text| text.text.as_ref())
                .and_then(|text| text.attributes.as_ref())
                .is_some_and(|attributes| attributes.keep_upright),
        }
    }

    fn listed(&self) -> String {
        let layer = copperpour_ipc::proto::kiapi::board::types::BoardLayer::try_from(self.layer)
            .ok()
            .and_then(copperpour_ipc::builders::layer_name)
            .unwrap_or("unknown layer");
        let shown = if self.visible { "visible" } else { "hidden" };
        let upright = if self.upright {
            "kept upright"
        } else {
            "not kept upright"
        };
        format!("{:?} on {layer}, {shown}, {upright}", self.text)
    }
}

/// Every instance attribute KiCad reports for a footprint, named by the
/// `(attr …)` token a footprint file uses for it. The set includes DNP as it
/// was finally sent, after the schematic overrode the library.
///
/// A message with no attributes, or with every flag clear and no mounting
/// style, is the same empty set: KiCad reports both as an unspecified part.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct AttributeSet(BTreeSet<&'static str>);

impl AttributeSet {
    fn of(
        attributes: Option<&copperpour_ipc::proto::kiapi::board::types::FootprintAttributes>,
    ) -> Self {
        use copperpour_ipc::proto::kiapi::board::types::FootprintMountingStyle;
        let mut names = BTreeSet::new();
        if let Some(attributes) = attributes {
            match attributes.mounting_style() {
                FootprintMountingStyle::FmsSmd => {
                    names.insert("smd");
                }
                FootprintMountingStyle::FmsThroughHole => {
                    names.insert("through_hole");
                }
                _ => {}
            }
            for (set, name) in [
                (attributes.not_in_schematic, "board_only"),
                (
                    attributes.exclude_from_position_files,
                    "exclude_from_pos_files",
                ),
                (
                    attributes.exclude_from_bill_of_materials,
                    "exclude_from_bom",
                ),
                (
                    attributes.exempt_from_courtyard_requirement,
                    "allow_missing_courtyard",
                ),
                (attributes.do_not_populate, "dnp"),
                (
                    attributes.allow_soldermask_bridges,
                    "allow_soldermask_bridges",
                ),
            ] {
                if set {
                    names.insert(name);
                }
            }
        }
        Self(names)
    }

    fn listed(&self) -> String {
        self.0.iter().copied().collect::<Vec<_>>().join(", ")
    }
}

/// Tally the pads and drawings of each footprint in a set of packed items,
/// keyed by reference.
pub(super) fn footprint_shapes<'a>(
    items: impl Iterator<Item = &'a prost_types::Any> + 'a,
) -> BTreeMap<String, FootprintShape> {
    footprint_shape_rows(items).collect()
}

/// The references of the footprints among `items` that hold a polygon KiCad
/// keeps open, once sent, until the board is saved and reopened (#949,
/// #1326), in the order they are sent.
pub(super) fn references_with_open_polygons<'a>(
    items: impl Iterator<Item = &'a prost_types::Any>,
) -> Vec<String> {
    use copperpour_ipc::proto::kiapi;
    use prost::Message;

    items
        .filter_map(|item| {
            let footprint =
                kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()?;
            copperpour_ipc::builders::footprint_sends_open_polygon(&footprint)
                .then(|| field_text(footprint.reference_field.as_ref()).to_string())
                .filter(|reference| !reference.is_empty())
        })
        .collect()
}

fn footprint_shape_rows<'a>(
    items: impl Iterator<Item = &'a prost_types::Any> + 'a,
) -> impl Iterator<Item = (String, FootprintShape)> + 'a {
    use copperpour_ipc::proto::kiapi;
    use prost::Message;

    items.filter_map(|item| {
        let footprint =
            kiapi::board::types::FootprintInstance::decode(item.value.as_slice()).ok()?;
        let definition = footprint.definition.as_ref()?;
        let reference = field_text(footprint.reference_field.as_ref()).to_string();
        if reference.is_empty() {
            return None;
        }
        let mut shape = FootprintShape {
            kiid: footprint
                .id
                .as_ref()
                .filter(|id| !id.value.is_empty())
                .map(|id| id.value.clone()),
            library_id: definition.id.clone(),
            position_nm: footprint.position,
            rotation: footprint.orientation.map(|angle| angle.value_degrees),
            layer: footprint.layer,
            locked: footprint.locked == LockedState::LsLocked as i32,
            attributes: AttributeSet::of(footprint.attributes.as_ref()),
            sheet: SymbolSheet::of(&footprint),
            symbol_path: board_symbol_path(footprint.symbol_path.as_ref()),
            copper_clearance: footprint
                .overrides
                .as_ref()
                .and_then(|o| o.copper_clearance)
                .map(|d| d.value_nm),
            zone_connection: match footprint.overrides.as_ref().map(|o| o.zone_connection) {
                Some(connection)
                    if connection
                        != kiapi::board::types::ZoneConnectionStyle::ZcsUnknown as i32 =>
                {
                    connection
                }
                _ => kiapi::board::types::ZoneConnectionStyle::ZcsInherited as i32,
            },
            private_layers: {
                let mut layers = definition.private_layers.clone();
                layers.sort_unstable();
                layers.dedup();
                layers
            },
            ..Default::default()
        };
        for (name, field) in [
            ("Reference", &footprint.reference_field),
            ("Value", &footprint.value_field),
            ("Datasheet", &footprint.datasheet_field),
            ("Description", &footprint.description_field),
        ] {
            if let Some(field) = field {
                shape.fields.insert(name.to_string(), FieldShape::of(field));
            }
        }
        for child in &definition.items {
            match copperpour_ipc::builders::any_type_name(child) {
                "kiapi.board.types.Pad" => {
                    shape.pads += 1;
                    if let Ok(pad) = kiapi::board::types::Pad::decode(child.value.as_slice()) {
                        let pin = PadPin::of(pad.symbol_pin.as_ref());
                        if pin != PadPin::default() {
                            shape.pad_pins.push((pad.number.clone(), pin));
                        }
                        if let Some(net) = pad.net.as_ref().filter(|net| !net.name.is_empty()) {
                            shape.pad_nets.push((pad.number.clone(), net.name.clone()));
                        }
                        if let Some(property) = reported_fab_property(pad.fab_property) {
                            shape.pad_properties.push((pad.number.clone(), property));
                        }
                        if let Some(zone) = pad
                            .pad_stack
                            .as_ref()
                            .and_then(|stack| stack.zone_settings.as_ref())
                        {
                            shape.pad_zones.push((pad.number, zone.zone_connection));
                        }
                    } else {
                        shape.unreadable_pads += 1;
                    }
                }
                "kiapi.board.types.ReferencePoint" => shape.reference_points += 1,
                "kiapi.board.types.BoardGraphicShape" | "kiapi.board.types.BoardText" => {
                    shape.drawings += 1
                }
                "kiapi.board.types.Footprint3DModel" => {
                    if let Ok(model) =
                        kiapi::board::types::Footprint3DModel::decode(child.value.as_slice())
                    {
                        shape.model_files.push(model.filename);
                    }
                }
                "kiapi.board.types.Field" => {
                    if let Ok(field) = kiapi::board::types::Field::decode(child.value.as_slice()) {
                        shape
                            .fields
                            .insert(field.name.clone(), FieldShape::of(&field));
                    }
                }
                _ => {}
            }
        }
        shape.rule_areas =
            crate::tools::pcb_footprint_update::normalized_rule_areas(definition).ok();
        shape.model_files.sort();
        shape.pad_properties.sort();
        shape.pad_zones.sort();
        shape.pad_pins.sort();
        shape.pad_nets.sort();
        Some((reference, shape))
    })
}

/// Read the board back and hold it to what was just sent.
///
/// `create_items`/`update_items` only confirm that KiCad *accepted* each item,
/// and the counts this tool reports are copied from the plan — so when #244
/// turned every footprint graphic into a nameless pad, KiCad returned ISC_OK
/// for each one and the response said the sync succeeded. Nothing anywhere
/// looked at what actually landed.
///
/// This is a backstop for that class, not for that bug: with the type-URL fix
/// in place it should never fire. `delete_footprint` already re-queries after
/// mutating; this follows it.
///
/// **It cannot verify an absent footprint or one with a gained pad.** KiCad has no business inventing
/// one, so that is unambiguous and is #244's exact signature. A *drop* in
/// drawings is reported instead of refused, because it has a benign
/// explanation this check cannot yet rule out — KiCad re-creates a footprint's
/// children from the message on deserialize, and if it promotes a `BoardText`
/// child into a `Field` (which this tally deliberately ignores) the count
/// would fall without anything being wrong. Turning a working sync into an
/// error over that is worse than the warning. Tighten it once it has been
/// watched against a live KiCad; see the note on #244.
#[derive(Default)]
pub(super) struct FootprintReadback<'a> {
    pub verified: BTreeSet<&'a str>,
    pub differences: Vec<String>,
    pub uncertain: Vec<String>,
}

pub(super) fn verify_board_matches_what_was_sent<'a>(
    items: &[prost_types::Any],
    expected: &'a BTreeMap<String, FootprintShape>,
    root_uuid: Option<&str>,
) -> FootprintReadback<'a> {
    let mut readback = FootprintReadback::default();
    if expected.is_empty() {
        return readback;
    }
    let mut actual = BTreeMap::<_, Vec<_>>::new();
    for (reference, shape) in footprint_shape_rows(items.iter()) {
        actual.entry(reference).or_default().push(shape);
    }

    let suspicious = &mut readback.differences;
    for (reference, want) in expected {
        let before = suspicious.len();
        let mut matches = actual.get(reference).into_iter().flatten().filter(|shape| {
            want.kiid
                .as_ref()
                .is_none_or(|kiid| shape.kiid.as_ref() == Some(kiid))
        });
        let Some(got) = matches.next() else {
            let detail = want.kiid.as_ref().map_or_else(
                || format!("the footprint '{reference}' was not found in the live board readback"),
                |kiid| {
                    format!(
                        "the live board readback has no '{reference}' with updated KIID '{kiid}'"
                    )
                },
            );
            readback.uncertain.push(detail);
            continue;
        };
        // KiCad assigns the instance ID of additions. An update must retain
        // the ID from the snapshot, even when its library definition changes.
        if matches.next().is_some() {
            readback
                .uncertain
                .push(format!("the live footprint '{reference}' is ambiguous"));
            continue;
        }
        if got.kiid.is_none() {
            readback
                .uncertain
                .push(format!("the live footprint '{reference}' has no KIID"));
            continue;
        }
        if got.unreadable_pads != 0 {
            readback.uncertain.push(format!(
                "the live footprint '{reference}' has {} unreadable pad(s)",
                got.unreadable_pads
            ));
            continue;
        }
        let Some(got_rule_areas) = &got.rule_areas else {
            readback.uncertain.push(format!(
                "the live footprint '{reference}' has rule areas that cannot be read"
            ));
            continue;
        };
        if got.pads > want.pads {
            readback.uncertain.push(format!(
                "{reference}: KiCad's board gained pads this sync never sent (sent {}, read {}). \
                 Inspect the footprint before saving it.",
                want.pads, got.pads
            ));
            continue;
        }
        if got.library_id != want.library_id {
            suspicious.push(format!(
                "{reference}: sent library ID {:?}, board now has {:?}",
                want.library_id, got.library_id
            ));
        }
        let Some((observed, expected)) = got.rotation.zip(want.rotation) else {
            readback.uncertain.push(format!(
                "the footprint '{reference}' has no verified orientation"
            ));
            continue;
        };
        let rotation_delta = (observed - expected + 180.0).rem_euclid(360.0) - 180.0;
        if got.position_nm != want.position_nm
            || !rotation_delta.is_finite()
            || rotation_delta.abs() > 1e-6
            || got.layer != want.layer
            || got.locked != want.locked
        {
            suspicious.push(format!(
                "{reference}: position, rotation, side or lock differs from the sent footprint"
            ));
        }
        let detail = format!(
            "{reference}: sent {} pads and {} drawings, board now has {} and {}",
            want.pads, want.drawings, got.pads, got.drawings
        );
        if (got.pads, got.drawings) != (want.pads, want.drawings) {
            suspicious.push(detail);
        }
        if got.attributes != want.attributes {
            suspicious.push(format!(
                "{reference}: sent attributes [{}], board now has [{}]",
                want.attributes.listed(),
                got.attributes.listed()
            ));
        }
        if got.pad_properties != want.pad_properties {
            // Only the pads that differ: on a BGA both whole lists would be
            // cut to the same first entries.
            let lost = sorted_difference(&want.pad_properties, &got.pad_properties);
            let gained = sorted_difference(&got.pad_properties, &want.pad_properties);
            suspicious.push(format!(
                "{reference}: pad fabrication properties sent but not on the board [{}], \
                 on the board but not sent [{}]",
                listed_pad_properties(lost),
                listed_pad_properties(gained)
            ));
        }
        if got.pad_zones != want.pad_zones {
            suspicious.push(format!(
                "{reference}: sent {} pad zone settings, board now has {}",
                want.pad_zones.len(),
                got.pad_zones.len()
            ));
        }
        if got.pad_pins != want.pad_pins {
            // Only the pads that differ, as for the fabrication properties.
            let unlike = |a: &[(String, PadPin)], b: &[(String, PadPin)]| {
                a.iter()
                    .filter(|entry| !b.contains(entry))
                    .map(|(number, pin)| {
                        format!("{number} {:?} {:?}", pin.pin_function, pin.pin_type)
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            suspicious.push(format!(
                "{reference}: pad pins sent but not on the board [{}], on the board but not \
                 sent [{}]",
                unlike(&want.pad_pins, &got.pad_pins),
                unlike(&got.pad_pins, &want.pad_pins)
            ));
        }
        if got.pad_nets != want.pad_nets {
            suspicious.push(format!(
                "{reference}: sent pad nets {:?}, board now has {:?}",
                want.pad_nets, got.pad_nets
            ));
        }
        if got.copper_clearance != want.copper_clearance {
            suspicious.push(format!(
                "{reference}: sent footprint copper clearance {:?} nm, board now has {:?} nm",
                want.copper_clearance, got.copper_clearance
            ));
        }
        if got.zone_connection != want.zone_connection {
            let name = |connection| {
                copperpour_ipc::proto::kiapi::board::types::ZoneConnectionStyle::try_from(
                    connection,
                )
                .map_or("unknown", |style| style.as_str_name())
            };
            suspicious.push(format!(
                "{reference}: sent footprint zone connection {}, board now has {}",
                name(want.zone_connection),
                name(got.zone_connection)
            ));
        }
        if got.private_layers != want.private_layers {
            suspicious.push(format!(
                "{reference}: sent footprint private layers {:?}, board now has {:?}",
                want.private_layers, got.private_layers
            ));
        }
        if got.reference_points != want.reference_points {
            suspicious.push(format!(
                "{reference}: sent {} reference point(s), board now has {}",
                want.reference_points, got.reference_points
            ));
        }
        if got.rule_areas != want.rule_areas {
            suspicious.push(format!(
                "{reference}: the board does not hold the {} rule area(s) sent (it has {})",
                want.rule_areas.as_ref().map_or(0, Vec::len),
                got_rule_areas.len()
            ));
        }
        if got.model_files != want.model_files {
            suspicious.push(format!(
                "{reference}: sent 3D models [{}], board now has [{}]",
                want.model_files.join(", "),
                got.model_files.join(", ")
            ));
        }
        if got.sheet != want.sheet {
            suspicious.push(format!(
                "{reference}: sent {}, board now has {}",
                want.sheet.listed(),
                got.sheet.listed()
            ));
        }
        let got_path = got
            .symbol_path
            .as_deref()
            .map(|path| super::netlist::normalize_symbol_path(path, root_uuid));
        let want_path = want
            .symbol_path
            .as_deref()
            .map(|path| super::netlist::normalize_symbol_path(path, root_uuid));
        if got_path != want_path {
            suspicious.push(format!(
                "{reference}: sent schematic link {:?}, board now has {:?}",
                want.symbol_path, got.symbol_path
            ));
        }
        // Only the fields that were sent: KiCad fills in a Datasheet and a
        // Description of its own when none was sent, and those are not a loss.
        for (name, sent) in &want.fields {
            match got.fields.get(name) {
                Some(kept) if kept == sent => {}
                Some(kept) => suspicious.push(format!(
                    "{reference}: sent field {name} as {}, board now has {}",
                    sent.listed(),
                    kept.listed()
                )),
                None => suspicious.push(format!(
                    "{reference}: sent field {name} as {}, board now has none",
                    sent.listed()
                )),
            }
        }
        if before == suspicious.len() {
            readback.verified.insert(reference.as_str());
        }
    }
    readback
}

/// Routed copper on the acknowledged nets, before and after the commit (#38),
/// from the copper and the `tracks` read after it.
pub(super) fn acknowledged_apply_evidence(
    snapshot: &LiveSnapshot,
    plan: &SyncPlan,
    copper: &CopperInventory,
    tracks: &[CopperItem],
) -> Result<Vec<RoutedCopper>> {
    let nets = plan
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "routed_pad_net_change_acknowledged")
        .filter_map(|diagnostic| diagnostic.net_change.as_ref())
        .flat_map(|change| [change.from.as_str(), change.to.as_str()])
        .filter(|net| !net.is_empty())
        .collect::<BTreeSet<_>>();
    let before = snapshot.routed_copper.as_ref().context(
        "a copper zone's net could not be read before the commit, so the routing tally is unknown",
    )?;
    if !copper.unreadable_zones.is_empty() {
        bail!(
            "a copper zone's net could not be read after the commit, so the routing tally is unknown"
        );
    }
    let after = routed_copper(tracks, &copper.entries);
    Ok(nets
        .into_iter()
        .map(|net| RoutedCopper {
            net: net.to_string(),
            before_count: before.get(net).copied().unwrap_or(0),
            after_count: after.get(net).copied().unwrap_or(0),
        })
        .collect())
}

/// The tracks, arcs and vias KiCad connects to one acknowledged pad change
/// (#1224).
#[derive(Debug, PartialEq)]
pub(super) struct PadCopper {
    reference: String,
    change: NetChange,
    /// Routed to the pad.
    routed: BTreeSet<String>,
    /// The rest, which KiCad joins to the pad through a copper zone, or by a
    /// route [`split_by_route`] does not follow (#1305).
    to_inspect: BTreeSet<String>,
}

/// Each acknowledged pad change with an old net, by its part, with no copper
/// yet (#1224). A pad on no net before has no old net to leave copper on.
pub(super) fn acknowledged_changes(plan: &SyncPlan) -> Vec<PadCopper> {
    plan.diagnostics
        .iter()
        .filter(|note| note.code == "routed_pad_net_change_acknowledged")
        .filter_map(|note| Some((note.reference.clone()?, note.net_change.clone()?)))
        .filter(|(_, change)| !change.from.is_empty())
        .map(|(reference, change)| PadCopper {
            reference,
            change,
            routed: BTreeSet::new(),
            to_inspect: BTreeSet::new(),
        })
        .collect()
}

/// The tracks, arcs and vias KiCad connects to each acknowledged pad, by its
/// part and change (#1224). Read before the commit: KiCad lists only the
/// copper on the pad's own net (`CONNECTIVITY_DATA::GetConnectedItems`), and
/// after the commit the pad is on its new one.
pub(super) fn copper_connected_to_acknowledged_pads(
    client: &copperpour_ipc::KiCadIpcClient,
    snapshot: &LiveSnapshot,
    plan: &SyncPlan,
) -> Result<Vec<PadCopper>> {
    use copperpour_ipc::proto::kiapi::board::types::{FootprintInstance, Pad};
    use copperpour_ipc::proto::kiapi::common::types::KiCadObjectType as ObjectType;

    let mut connected = acknowledged_changes(plan);
    if connected.is_empty() {
        return Ok(connected);
    }
    for change in &plan.changes {
        let PlannedChange::Update {
            kiid, reference, ..
        } = change
        else {
            continue;
        };
        let footprint = snapshot
            .items
            .get(kiid)
            .with_context(|| format!("planned footprint {kiid} disappeared"))?;
        let pads = FootprintInstance::decode(footprint.value.as_slice())?
            .definition
            .into_iter()
            .flat_map(|definition| definition.items)
            .filter(|child| copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad"))
            .map(|child| Pad::decode(child.value.as_slice()))
            .collect::<Result<Vec<_>, _>>()?;
        for entry in connected
            .iter_mut()
            .filter(|entry| &entry.reference == reference)
        {
            // Every pad with the number: a thermal or mounting pad often
            // shares it.
            for pad in pads.iter().filter(|pad| pad.number == entry.change.pad) {
                let id = listed_kiid(pad.id.clone(), &format!("{reference} pad {}", pad.number))?;
                let listed = client.get_connected_items_in(
                    snapshot.document.clone(),
                    &id,
                    &[
                        ObjectType::KotPcbTrace,
                        ObjectType::KotPcbArc,
                        ObjectType::KotPcbVia,
                        ObjectType::KotPcbZone,
                    ],
                )?;
                let (routed, to_inspect) = split_by_route(pad, &listed)?;
                entry.routed.extend(routed);
                entry.to_inspect.extend(to_inspect);
            }
        }
    }
    Ok(connected)
}

/// The tracks, arcs and vias KiCad lists as connected to an acknowledged
/// pad that the plan leaves to KiCad's commit (#1249). KiCad's connectivity
/// moves copper routed to pads that all take one new net
/// (`propagateConnections`, KiCad 10.0.8), and leaves alone copper routed
/// only to pads that take two nets, or none, which is no origin
/// (`CN_CLUSTER::Add`). Copper KiCad joins to a pad through a zone, which
/// its connectivity does not follow (`SearchClusters( CSM_PROPAGATE )`), or
/// by a route [`split_by_route`] does not follow, is left too: either may
/// hold. It is counted for inspection after the apply.
pub(super) fn carried_copper(connected: &[PadCopper]) -> BTreeSet<String> {
    let mut new_nets = BTreeMap::<&str, BTreeSet<&str>>::new();
    for entry in connected {
        for kiid in &entry.routed {
            let nets = new_nets.entry(kiid).or_default();
            if !entry.change.to.is_empty() {
                nets.insert(&entry.change.to);
            }
        }
    }
    new_nets
        .into_iter()
        .filter(|(_, nets)| nets.len() == 1)
        .map(|(kiid, _)| kiid)
        .chain(
            connected
                .iter()
                .flat_map(|entry| entry.to_inspect.iter().map(String::as_str)),
        )
        .map(str::to_string)
        .collect()
}

/// An identity KiCad left out makes the check incomplete, not empty.
fn listed_kiid(
    id: Option<copperpour_ipc::proto::kiapi::common::types::Kiid>,
    what: &str,
) -> Result<String> {
    id.map(|id| id.value)
        .filter(|id| !id.is_empty())
        .with_context(|| format!("KiCad listed {what} without a KIID"))
}

/// The tracks, arcs and vias KiCad lists as connected to `pad`, split by
/// KIID into those routed to it and the rest (#1305). KiCad's list runs
/// through filled zones, so when it holds a copper zone only the copper
/// reached from the pad's centre on its layers, through track and arc ends
/// and via centres that meet exactly on a shared layer, is routed. A track
/// routed to the pad that ends off its centre is not reached, so it is
/// inspected, never rerouted.
pub(super) fn split_by_route(
    pad: &copperpour_ipc::proto::kiapi::board::types::Pad,
    listed: &[prost_types::Any],
) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
    use copperpour_ipc::proto::kiapi::board::types::{Arc, Track, Via};

    let mut has_zone = false;
    let mut copper = Vec::new();
    for item in listed {
        let (id, ends, layers) = match item.type_url.rsplit('.').next() {
            Some("Zone") => {
                has_zone = true;
                continue;
            }
            Some("Track") => {
                let track = Track::decode(item.value.as_slice())?;
                (track.id, vec![track.start, track.end], vec![track.layer])
            }
            Some("Arc") => {
                let arc = Arc::decode(item.value.as_slice())?;
                (arc.id, vec![arc.start, arc.end], vec![arc.layer])
            }
            _ => {
                let via = Via::decode(item.value.as_slice())?;
                // KiCad lists a through via's pad stack on its outer layers
                // only; its drill spans the rest.
                let drill = via
                    .pad_stack
                    .and_then(|stack| stack.drill)
                    .unwrap_or_default();
                let (start, end) = (drill.start_layer, drill.end_layer);
                let layers = (start.min(end)..=start.max(end)).collect();
                (via.id, vec![via.position], layers)
            }
        };
        let kiid = listed_kiid(id, "copper connected to a pad")?;
        copper.push((kiid, points(ends.iter().flatten(), &layers)));
    }
    if !has_zone {
        let routed = copper.into_iter().map(|(kiid, _)| kiid).collect();
        return Ok((routed, BTreeSet::new()));
    }
    // Join the copper and the pad that share a point; the pad is the last
    // node.
    let pad_node = copper.len();
    let layers = pad
        .pad_stack
        .as_ref()
        .map_or(&[][..], |stack| &stack.layers);
    let nodes = copper
        .iter()
        .enumerate()
        .flat_map(|(node, (_, item_points))| item_points.iter().map(move |point| (node, *point)))
        .chain(
            points(&pad.position, layers)
                .into_iter()
                .map(|point| (pad_node, point)),
        );
    let mut parent = (0..=pad_node).collect::<Vec<_>>();
    let mut first_at = BTreeMap::new();
    for (node, point) in nodes {
        let first = *first_at.entry(point).or_insert(node);
        let joined = root(&mut parent, first);
        let node = root(&mut parent, node);
        parent[node] = joined;
    }
    let pad_root = root(&mut parent, pad_node);
    let (routed, to_inspect): (Vec<_>, Vec<_>) = copper
        .into_iter()
        .enumerate()
        .partition(|(node, _)| root(&mut parent, *node) == pad_root);
    let kiids = |items: Vec<(usize, (String, Points))>| {
        items.into_iter().map(|(_, (kiid, _))| kiid).collect()
    };
    Ok((kiids(routed), kiids(to_inspect)))
}

/// The root of `node`'s set, halving the path to it.
fn root(parent: &mut [usize], mut node: usize) -> usize {
    while parent[node] != node {
        parent[node] = parent[parent[node]];
        node = parent[node];
    }
    node
}

/// Points on board layers: x and y in nanometres, and the `BoardLayer`.
type Points = Vec<(i64, i64, i32)>;

fn points<'a>(ends: impl IntoIterator<Item = &'a Vector2>, layers: &[i32]) -> Points {
    ends.into_iter()
        .flat_map(|at| layers.iter().map(|layer| (at.x_nm, at.y_nm, *layer)))
        .collect()
}

/// The copper the acknowledged pad changes left on a pad's old net (#1224),
/// as notes. KiCad's commit moves the copper connected to a pad only when it
/// reaches no pad that keeps another net (`propagateConnections`). A track
/// on an old net that left the schematic stays too, where KiCad's Update PCB
/// removes the net (`RemoveUnusedNets`); vias on such a net are moved or
/// noted in the plan. Copper joined to a pad only through a zone is counted
/// per pad, not named as connected to it (#1305).
pub(super) fn copper_left_on_old_nets(
    tracks: &TrackNets,
    copper: &[CopperItem],
    connected: Vec<PadCopper>,
    net_names: &BTreeSet<String>,
) -> Vec<SyncDiagnostic> {
    let mut notes = Vec::new();
    let mut named = BTreeSet::new();
    let mut gone = BTreeSet::new();
    // The kind of a track, arc or via still on `from`.
    let left_on = |kiid: &str, from: &str| {
        tracks
            .get(kiid)
            .map(|(kind, net)| (*kind, net))
            .or_else(|| {
                copper
                    .iter()
                    .find(|item| item.kind == CopperKind::Via && item.kiid == kiid)
                    .map(|via| ("via", &via.net))
            })
            .filter(|(_, net)| *net == from)
            .map(|(kind, _)| kind)
    };
    for PadCopper {
        reference,
        change,
        routed,
        to_inspect,
    } in connected
    {
        if !net_names.contains(&change.from) {
            gone.insert(change.from.clone());
        }
        // Not named one by one: a pour can join most of a net's copper to
        // the pad, and that copper can stay on its net (#1305).
        let count = to_inspect
            .difference(&routed)
            .filter(|kiid| left_on(kiid, &change.from).is_some())
            .count();
        if count > 0 {
            let mut note = super::plan::conflict(
                "connected_copper_through_zone",
                format!(
                    "{count} track, arc or via item(s) KiCad connected to {reference} pad {} \
                     before the update, through a copper zone or by a route this check cannot \
                     follow from the pad's centre, are still on '{}'; inspect them for a direct \
                     route to the pad",
                    change.pad, change.from
                ),
                Some(&reference),
            );
            note.net_change = Some(change.clone());
            notes.push(note);
        }
        for kiid in routed {
            let Some(kind) = left_on(&kiid, &change.from) else {
                continue;
            };
            // Two changed pads can share the copper.
            if !named.insert(kiid.clone()) {
                continue;
            }
            // It still reaches a pad keeping that net, so moving it to the
            // pad's new net would break that connection.
            let mut note = super::plan::conflict(
                "connected_copper_on_old_net",
                format!(
                    "{kind} {kiid} connected to {reference} pad {} stays on '{}'; reroute it",
                    change.pad, change.from
                ),
                Some(&reference),
            );
            note.net_change = Some(change.clone());
            note.kiid = Some(kiid);
            notes.push(note);
        }
    }
    // Copper two changed pads split stays on their old net, which can leave
    // the schematic; it is named once, above.
    for (kiid, (kind, net)) in tracks {
        if !gone.contains(net) || named.contains(kiid) {
            continue;
        }
        let mut note = super::plan::conflict(
            "track_net_not_in_schematic",
            format!(
                "{kind} {kiid} stays on '{net}', which left the schematic. Reroute or delete it"
            ),
            None,
        );
        note.kiid = Some(kiid.clone());
        notes.push(note);
    }
    notes
}

/// Run DRC on the live board under the project's rules without saving the board.
pub(super) fn acknowledged_apply_drc(
    client: &copperpour_ipc::KiCadIpcClient,
    document: &DocumentSpecifier,
    runtime: &tokio::runtime::Handle,
    cli: &str,
    board: &Path,
) -> Result<(serde_json::Value, Option<String>)> {
    let text = client.save_verified_board_snapshot_in(document.clone())?;
    let dir = tempfile::tempdir()?;
    let candidate = dir.path().join("synced.kicad_pcb");
    std::fs::write(&candidate, text).with_context(|| format!("write {}", candidate.display()))?;
    let report = runtime.block_on(crate::tools::cli::run_drc_as_project(
        cli, &candidate, board, false,
    ))?;
    let violations = report.violations.len();
    let unconnected_items = report.unconnected_items.as_ref().map(Vec::len);
    let schematic_parity_violations = report.schematic_parity.as_ref().map(Vec::len);
    let mut missing = Vec::new();
    if unconnected_items.is_none() {
        missing.push("DRC report has no unconnected-items result");
    }
    if schematic_parity_violations.is_none() {
        missing.push(
            report
                .schematic_parity_diagnostic
                .as_deref()
                .unwrap_or("DRC report has no schematic parity result"),
        );
    }
    Ok((
        serde_json::json!({
            "clean": violations == 0
                && unconnected_items == Some(0) && schematic_parity_violations == Some(0),
            "violations": violations,
            "unconnected_items": unconnected_items,
            "schematic_parity_violations": schematic_parity_violations,
            "project_rules_applied": true,
            "creepage_skipped": report.creepage_skipped
        }),
        (!missing.is_empty()).then(|| missing.join("; ")),
    ))
}

pub(super) fn snapshot_board(
    client: &copperpour_ipc::KiCadIpcClient,
    document: DocumentSpecifier,
) -> Result<LiveSnapshot> {
    use copperpour_ipc::proto::kiapi;

    let footprint_items = client.get_footprints_verified_in(document.clone())?;
    let mut footprints = Vec::new();
    let mut items = BTreeMap::new();
    let mut pad_owners = BTreeMap::new();
    for item in footprint_items {
        let instance = kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
            .context("KiCad returned an invalid footprint item")?;
        let footprint = board_footprint_from_instance(&instance)?;
        let kiid = footprint.kiid.clone();
        for child in instance
            .definition
            .iter()
            .flat_map(|definition| &definition.items)
        {
            if !copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
                continue;
            }
            if let Ok(pad) = kiapi::board::types::Pad::decode(child.value.as_slice())
                && let Some(id) = pad.id.filter(|id| !id.value.is_empty())
            {
                pad_owners.insert(id.value, (kiid.clone(), pad.number));
            }
        }
        footprints.push(footprint);
        items.insert(kiid, item);
    }

    let nets = client.get_nets_in(document.clone())?;
    let net_codes = nets
        .iter()
        .map(|net| (net.name.clone(), net.netcode))
        .collect::<BTreeMap<_, _>>();
    let copper = read_copper_items(client, &document)?;
    let (tracks, track_items) = read_tracks(client, &document)?;
    let routed_copper = routed_copper(&tracks, &copper.entries);
    let mut routed_nets = routed_copper.clone();
    if !copper.unreadable_zones.is_empty() {
        // A zone whose net cannot be read could pour any net, so every pad-net
        // reassignment fails closed.
        for net in net_codes.keys() {
            *routed_nets.entry(net.clone()).or_insert(0) += 1;
        }
    }
    // Every item KiCad holds, measured as KiCad measures it (#688). A board
    // with nothing measured stages from the origin. The classes KiCad would
    // not list are kept, so the response can say the extent is partial, and
    // that a board with nothing measured is not known to be empty.
    let bounds = client.get_board_bounds_in(document.clone())?;
    let staging = StagingEvidence::of(&bounds);
    let extents = bounds.extents.unwrap_or(copperpour_ipc::IpcBoardExtents {
        min: copperpour_ipc::IpcVector2 { x: 0.0, y: 0.0 },
        max: copperpour_ipc::IpcVector2 { x: 0.0, y: 0.0 },
    });
    Ok(LiveSnapshot {
        state: BoardState {
            footprints,
            routed_nets,
            bounds: Bounds {
                min_x: extents.min.x,
                min_y: extents.min.y,
                max_x: extents.max.x,
                max_y: extents.max.y,
            },
        },
        staging,
        items,
        net_codes,
        routed_copper: copper.unreadable_zones.is_empty().then_some(routed_copper),
        copper: copper.entries,
        tracks,
        copper_items: copper.items.into_iter().chain(track_items).collect(),
        pad_owners,
        document,
    })
}

/// The same via and zone inventory drives both move verification and the
/// routed-net tally. Rule areas do not carry a net.
pub(super) struct CopperInventory {
    pub entries: Vec<CopperItem>,
    items: BTreeMap<String, prost_types::Any>,
    pub unreadable_zones: BTreeSet<String>,
}

pub(super) fn read_copper_items(
    client: &copperpour_ipc::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
) -> Result<CopperInventory> {
    use copperpour_ipc::proto::kiapi;
    use kiapi::common::types::KiCadObjectType as ObjectType;

    let mut copper = Vec::new();
    let mut items = BTreeMap::new();
    let mut unreadable_zones = BTreeSet::new();
    for (kiid, via) in client.read_item_inventory_in_order::<kiapi::board::types::Via>(
        document,
        ObjectType::KotPcbVia,
        "kiapi.board.types.Via",
        |via| via.id.as_ref(),
    )? {
        let item = copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via");
        copper.push(CopperItem {
            kind: CopperKind::Via,
            kiid: kiid.clone(),
            net: via.net.map(|net| net.name).unwrap_or_default(),
            name: String::new(),
        });
        items.insert(kiid, item);
    }
    for (kiid, zone) in client.read_item_inventory_in_order::<kiapi::board::types::Zone>(
        document,
        ObjectType::KotPcbZone,
        "kiapi.board.types.Zone",
        |zone| zone.id.as_ref(),
    )? {
        let item = copperpour_ipc::builders::pack_any(&zone, "kiapi.board.types.Zone");
        let net = match zone_net_from_settings(zone.settings) {
            ZoneNet::Copper(net) => net,
            ZoneNet::RuleArea => continue,
            ZoneNet::Unreadable => {
                unreadable_zones.insert(kiid);
                continue;
            }
        };
        copper.push(CopperItem {
            kind: CopperKind::Zone,
            kiid: kiid.clone(),
            net: net.name,
            name: zone.name,
        });
        items.insert(kiid, item);
    }
    Ok(CopperInventory {
        entries: copper,
        items,
        unreadable_zones,
    })
}

/// Each track's and arc's kind and net, by KIID.
pub(super) type TrackNets = BTreeMap<String, (&'static str, String)>;

/// The board's tracks and arcs, in KiCad's order, and each as KiCad listed
/// it, by KIID.
pub(super) fn read_tracks(
    client: &copperpour_ipc::KiCadIpcClient,
    document: &copperpour_ipc::proto::kiapi::common::types::DocumentSpecifier,
) -> Result<(Vec<CopperItem>, BTreeMap<String, prost_types::Any>)> {
    use copperpour_ipc::proto::kiapi;
    use kiapi::common::types::KiCadObjectType as ObjectType;

    let mut tracks = Vec::new();
    let mut items = BTreeMap::new();
    let mut listed = |kind, kiid: String, net: Option<kiapi::board::types::Net>, item| {
        tracks.push(CopperItem {
            kind,
            kiid: kiid.clone(),
            net: net.map(|net| net.name).unwrap_or_default(),
            name: String::new(),
        });
        items.insert(kiid, item);
    };
    for (kiid, track) in client.read_item_inventory_in_order::<kiapi::board::types::Track>(
        document,
        ObjectType::KotPcbTrace,
        "kiapi.board.types.Track",
        |track| track.id.as_ref(),
    )? {
        let item = copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track");
        listed(CopperKind::Track, kiid, track.net, item);
    }
    for (kiid, arc) in client.read_item_inventory_in_order::<kiapi::board::types::Arc>(
        document,
        ObjectType::KotPcbArc,
        "kiapi.board.types.Arc",
        |arc| arc.id.as_ref(),
    )? {
        let item = copperpour_ipc::builders::pack_any(&arc, "kiapi.board.types.Arc");
        listed(CopperKind::Arc, kiid, arc.net, item);
    }
    Ok((tracks, items))
}

/// Each of `tracks` as [`TrackNets`] holds it.
pub(super) fn track_nets(tracks: &[CopperItem]) -> TrackNets {
    tracks
        .iter()
        .map(|track| {
            let kind = if track.kind == CopperKind::Arc {
                "arc"
            } else {
                "track"
            };
            (track.kiid.clone(), (kind, track.net.clone()))
        })
        .collect()
}

/// Each net's routed copper: its tracks, arcs, vias and zones, from the
/// exact observations used to plan or verify moves.
fn routed_copper(tracks: &[CopperItem], copper: &[CopperItem]) -> BTreeMap<String, usize> {
    let mut routed_nets = BTreeMap::new();
    for net in tracks
        .iter()
        .chain(copper)
        .map(|item| &item.net)
        .filter(|net| !net.is_empty())
    {
        *routed_nets.entry(net.clone()).or_insert(0) += 1;
    }
    routed_nets
}

/// Convert one live KiCad footprint into the planner's board-side view.
///
/// Split out of [`snapshot_board`] so the IPC-to-planner mapping is reachable
/// without a live editor: the planner's own tests build `BoardFootprint`
/// directly and therefore cannot see a defect that lives in this conversion.
pub(super) fn board_footprint_from_instance(
    footprint: &copperpour_ipc::proto::kiapi::board::types::FootprintInstance,
) -> Result<BoardFootprint> {
    use copperpour_ipc::proto::kiapi;

    let kiid = footprint
        .id
        .as_ref()
        .map(|id| id.value.clone())
        .filter(|id| !id.is_empty())
        .context("KiCad returned a footprint without a KIID")?;
    let definition = footprint
        .definition
        .as_ref()
        .context("KiCad returned a footprint without a definition")?;
    let mut pad_nets = BTreeMap::new();
    let mut pad_numbers = BTreeSet::new();
    let mut pad_pins = BTreeMap::new();
    for child in &definition.items {
        // Same discriminator as `apply_footprint_fields`, for the same
        // reason: a graphic can decode as an empty pad.
        //
        // No test covers this one, and deliberately so: it has no effect
        // that a message KiCad actually sends can show. Every drawing, field
        // and text in the checked-in KiCad 10 captures fails `Pad::decode` on
        // a wire-type mismatch and is skipped by the `else` below, so
        // neutering this check changes nothing. That was measured again for
        // #657, which added `pad_numbers` to this loop: a shape that did
        // decode would add the empty pad number. It stays so the next person
        // to touch this loop does not have to rediscover why reading
        // `definition.items` untyped is unsafe.
        if !copperpour_ipc::builders::any_is(child, "kiapi.board.types.Pad") {
            continue;
        }
        let Ok(pad) = kiapi::board::types::Pad::decode(child.value.as_slice()) else {
            continue;
        };
        pad_numbers.insert(pad.number.clone());
        pad_pins.insert(pad.number.clone(), PadPin::of(pad.symbol_pin.as_ref()));
        if let Some(net) = pad.net.filter(|net| !net.name.is_empty()) {
            pad_nets.insert(pad.number, net.name);
        }
    }
    let mut fields = BTreeMap::new();
    for (name, field) in [
        ("Datasheet", &footprint.datasheet_field),
        ("Description", &footprint.description_field),
    ] {
        if field.is_some() {
            fields.insert(name.to_string(), field_text(field.as_ref()).to_string());
        }
    }
    for child in &definition.items {
        if !copperpour_ipc::builders::any_is(child, "kiapi.board.types.Field") {
            continue;
        }
        // A field the snapshot cannot read would plan a second field of the
        // same name, so it refuses, as an unreadable pad refuses an apply.
        let field =
            kiapi::board::types::Field::decode(child.value.as_slice()).with_context(|| {
                format!(
                    "footprint {} ({kiid}) has a field Copperpour cannot read",
                    field_text(footprint.reference_field.as_ref())
                )
            })?;
        fields.insert(field.name.clone(), field_text(Some(&field)).to_string());
    }
    let position = footprint.position.as_ref();
    Ok(BoardFootprint {
        kiid,
        reference: field_text(footprint.reference_field.as_ref()).to_string(),
        value: field_text(footprint.value_field.as_ref()).to_string(),
        footprint_id: definition
            .id
            .as_ref()
            .map(|id| format!("{}:{}", id.library_nickname, id.entry_name))
            .unwrap_or_default(),
        symbol_path: board_symbol_path(footprint.symbol_path.as_ref()),
        pad_nets,
        pad_numbers,
        pad_pins,
        position: Point {
            x: position
                .map(|point| copperpour_ipc::builders::nm_to_mm(point.x_nm))
                .unwrap_or(0.0),
            y: position
                .map(|point| copperpour_ipc::builders::nm_to_mm(point.y_nm))
                .unwrap_or(0.0),
        },
        rotation: footprint
            .orientation
            .as_ref()
            .map(|angle| angle.value_degrees)
            .unwrap_or(0.0),
        layer: board_layer_name(footprint.layer),
        locked: footprint.locked == kiapi::common::types::LockedState::LsLocked as i32,
        dnp: footprint
            .attributes
            .as_ref()
            .map(|attributes| attributes.do_not_populate)
            .unwrap_or(false),
        exclude_from_bom: footprint
            .attributes
            .as_ref()
            .map(|attributes| attributes.exclude_from_bill_of_materials)
            .unwrap_or(false),
        exclude_from_pos_files: footprint
            .attributes
            .as_ref()
            .map(|attributes| attributes.exclude_from_position_files)
            .unwrap_or(false),
        not_in_schematic: footprint
            .attributes
            .as_ref()
            .map(|attributes| attributes.not_in_schematic)
            .unwrap_or(false),
        fields,
        sheet: SymbolSheet::of(footprint),
    })
}

/// The board-side schematic identity of a footprint, or `None` when it has no
/// schematic symbol behind it at all.
///
/// KiCad's IPC layer sends a *present but empty* `SheetPath` for a footprint
/// placed directly on the board — a logo, a fiducial, a mounting hole. Passing
/// that through [`sheet_path_string`] renders `/`, so every such footprint
/// arrives carrying the same synthetic identity and the planner reads them as
/// duplicates of one another, blocking the sync (#452). Absence of an identity
/// must arrive as absence, which is what the rest of this module already
/// assumes `None` to mean.
pub(super) fn board_symbol_path(
    path: Option<&copperpour_ipc::proto::kiapi::common::types::SheetPath>,
) -> Option<String> {
    let path = path?;
    // A path made only of empty KIIDs names no symbol either, so it is absence
    // too. Only this all-empty case is normalised: an empty segment *inside* an
    // otherwise real path is left to render as it always has, because that is a
    // shape KiCad does not emit and inventing a meaning for it here would be
    // guessing. `apply_footprint_fields` drops empty segments on the way out, so
    // the round trip is exact for every path either side can actually produce.
    if path.path.iter().all(|part| part.value.is_empty()) {
        return None;
    }
    Some(sheet_path_string(path))
}

fn sheet_path_string(path: &copperpour_ipc::proto::kiapi::common::types::SheetPath) -> String {
    format!(
        "/{}",
        path.path
            .iter()
            .map(|part| part.value.as_str())
            .collect::<Vec<_>>()
            .join("/")
    )
}

fn board_layer_name(layer: i32) -> String {
    use copperpour_ipc::proto::kiapi::board::types::BoardLayer;
    match BoardLayer::try_from(layer).ok() {
        Some(BoardLayer::BlFCu) => "F.Cu".to_string(),
        Some(BoardLayer::BlBCu) => "B.Cu".to_string(),
        Some(layer) => layer.as_str_name().to_string(),
        None => format!("layer_{layer}"),
    }
}

/// KiCad's version, asked at most once per call.
pub(super) fn kicad_version(
    client: &copperpour_ipc::KiCadIpcClient,
    asked: &mut Option<copperpour_ipc::IpcKiCadVersion>,
) -> Result<copperpour_ipc::IpcKiCadVersion> {
    if let Some(kicad) = asked {
        return Ok(kicad.clone());
    }
    let kicad = client.get_kicad_version()?;
    *asked = Some(kicad.clone());
    Ok(kicad)
}

/// What a footprint owns that KiCad's API cannot carry through an update (#836).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct NotCarried {
    pub(super) groups: usize,
    pub(super) points: usize,
    pub(super) variants: Vec<String>,
    /// Its zones written `(locked yes)`, which an update unlocks (#1832).
    pub(super) locked_zones: usize,
}

impl NotCarried {
    fn of(footprint: &SexpNode) -> Self {
        NotCarried {
            groups: footprint.find_all("group").len(),
            points: footprint.find_all("point").len(),
            variants: footprint
                .find_all("variant")
                .into_iter()
                // KiCad always writes a variant's name.
                .map(|variant| variant.find_str("name").unwrap_or_default().to_string())
                .collect(),
            locked_zones: footprint
                .find_all("zone")
                .into_iter()
                .filter(|zone| zone.find_str("locked") == Some("yes"))
                .count(),
        }
    }

    /// What it owns, each with what KiCad does to it. `why` says why its
    /// points are not carried.
    fn described(&self, why: Option<String>) -> String {
        fn counted(count: usize, noun: &str) -> Option<String> {
            match count {
                0 => None,
                1 => Some(format!("1 {noun}")),
                n => Some(format!("{n} {noun}s")),
            }
        }
        let variants = match self.variants.as_slice() {
            [] => None,
            [only] => Some(format!("variant '{only}'")),
            all => Some(format!(
                "variants {}",
                listed(
                    &all.iter()
                        .map(|name| format!("'{name}'"))
                        .collect::<Vec<_>>()
                )
            )),
        };
        let mut parts = [
            counted(self.groups, "group"),
            counted(self.points, "point"),
            variants,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let dropped = parts.pop().map(|last| {
            let all = if parts.is_empty() {
                last
            } else {
                format!("{} and {last}", parts.join(", "))
            };
            let why = why.map_or(String::new(), |why| format!(" ({why})"));
            format!("{all}{why}, which KiCad drops")
        });
        let unlocked = counted(self.locked_zones, "locked zone")
            .map(|zones| format!("{zones}, which KiCad unlocks"));
        [dropped, unlocked]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", and ")
    }
}

/// Every footprint in a board KiCad wrote, by KIID, with what it owns that an
/// update would drop or unlock. A KIID written twice owns what both
/// footprints own.
pub(super) fn not_carried_by_kiid(board_text: &str) -> Result<BTreeMap<String, NotCarried>> {
    let tree =
        copperpour_sexp::parse_sexp(board_text).context("the board KiCad wrote did not parse")?;
    let mut owned = BTreeMap::<String, NotCarried>::new();
    for footprint in copperpour_sexp::board::footprints(&tree) {
        let Some(kiid) = footprint.find_str("uuid") else {
            continue;
        };
        let found = NotCarried::of(footprint);
        let entry = owned.entry(kiid.to_string()).or_default();
        entry.groups += found.groups;
        entry.points += found.points;
        entry.variants.extend(found.variants);
        entry.locked_zones += found.locked_zones;
    }
    Ok(owned)
}

/// Each updated footprint that owns groups, points or variants (#836) or a
/// locked zone (#1832): the conflicts, and the updates that would set only a
/// footprint's sheet, to be left out with a diagnostic that refuses nothing
/// (#237), by KIID.
///
/// KiCad's API updates a footprint by replacing it with a new one built from
/// the `FootprintInstance` sent (`handleCreateUpdateItemsInternal`), and that
/// message carries no groups or variants (`FOOTPRINT::Serialize`), nor a
/// zone's lock, which `ZONE::Serialize` leaves out (#1792). No item read
/// lists them, so `board_text` is the board as KiCad writes it. From
/// KiCad 10.0.7 it carries points, and the item read in `items` lists them,
/// so an update that re-sends a footprint's own definition keeps them
/// (#1195); a replacement takes the new footprint's instead. `version` is
/// asked only for an update of a footprint that owns a point.
pub(super) fn updates_not_carried(
    plan: &SyncPlan,
    footprints: &[BoardFootprint],
    board_text: &str,
    items: &BTreeMap<String, prost_types::Any>,
    mut version: impl FnMut() -> Result<copperpour_ipc::IpcKiCadVersion>,
) -> Result<UpdatesNotCarried> {
    let owned = not_carried_by_kiid(board_text);
    let footprint_id = |kiid: &str| {
        // The plan was made from these footprints, so the update's is among them.
        footprints
            .iter()
            .find(|footprint| footprint.kiid == kiid)
            .map_or("", |footprint| footprint.footprint_id.as_str())
    };
    let mut diagnostics = Vec::new();
    let mut left_out = Vec::new();
    let mut unknown = false;
    for change in &plan.changes {
        let PlannedChange::Update {
            kiid,
            reference,
            sheet_only,
            replace_footprint,
            ..
        } = change
        else {
            continue;
        };
        let found = owned.as_ref().map(|owned| owned.get(kiid));
        unknown |= !matches!(found, Ok(Some(_)));
        let message = match found {
            Ok(Some(found)) => {
                let mut found = found.clone();
                let mut why = None;
                if found.points > 0 && replace_footprint.is_none() {
                    let kicad = version()?;
                    if !crate::tools::library_footprint::carries_kicad_10_0_7_fields(&kicad) {
                        why = Some(format!(
                            "KiCad's API carries points from KiCad 10.0.7; this KiCad is {}",
                            kicad.full_version
                        ));
                    } else {
                        // Read apart from the board text, so a point added
                        // in between is not in the item the update sends.
                        let listed = items.get(kiid).map_or(0, listed_points);
                        if listed == found.points {
                            found.points = 0;
                        } else {
                            why = Some(format!(
                                "KiCad's item read lists {listed} points where the board KiCad \
                                 wrote has {}; run the dry run again",
                                found.points
                            ));
                        }
                    }
                }
                if found == NotCarried::default() {
                    continue;
                }
                let owns = found.described(why);
                if *sheet_only {
                    left_out.push((
                        kiid.clone(),
                        footprint_conflict(
                            "footprint_sheet_not_updated",
                            format!(
                                "{reference} differs from the schematic only in its sheet name, \
                                 sheet file, footprint filters, symbol-unit mapping or pad pins, \
                                 and owns {owns} when its API updates a footprint; it is left \
                                 out of this sync, and KiCad's Update PCB from Schematic sets \
                                 them in place"
                            ),
                            footprint_id(kiid),
                            vec![reference.clone()],
                        ),
                    ));
                    continue;
                }
                format!(
                    "{reference} owns {owns} when its API updates a footprint; update \
                     {reference} with KiCad's Update PCB from Schematic, which edits it in \
                     place"
                )
            }
            Ok(None) => format!(
                "{reference} ({kiid}) is not in the board KiCad wrote, so what an update \
                 would drop is unknown; run the dry run again"
            ),
            Err(error) => format!("what an update of {reference} would drop is unknown: {error:#}"),
        };
        diagnostics.push(footprint_conflict(
            "footprint_children_not_carried",
            message,
            footprint_id(kiid),
            vec![reference.clone()],
        ));
    }
    Ok(UpdatesNotCarried {
        refused: diagnostics,
        left_out,
        unknown,
        malformed_snapshot: owned.is_err(),
    })
}

/// How many reference points KiCad's item read lists in `item`, a footprint.
fn listed_points(item: &prost_types::Any) -> usize {
    copperpour_ipc::proto::kiapi::board::types::FootprintInstance::decode(item.value.as_slice())
        .ok()
        .and_then(|footprint| footprint.definition)
        .map_or(0, |definition| {
            definition
                .items
                .iter()
                .filter(|child| {
                    copperpour_ipc::builders::any_is(child, "kiapi.board.types.ReferencePoint")
                })
                .count()
        })
}

/// What [`updates_not_carried`] found in the board KiCad wrote.
pub(super) struct UpdatesNotCarried {
    /// A `footprint_children_not_carried` conflict per update it refuses.
    pub(super) refused: Vec<SyncDiagnostic>,
    /// The sheet-only updates to leave out, by KIID.
    pub(super) left_out: Vec<(String, SyncDiagnostic)>,
    /// The board text could not be read, or lacks a footprint the plan
    /// updates. What an update would drop is then unknown for a reason that
    /// is not the part's, so the plan is refused whole rather than skipping
    /// each update.
    pub(super) unknown: bool,
    /// The snapshot itself did not parse, rather than a footprint being absent.
    pub(super) malformed_snapshot: bool,
}

/// The pads connected to copper zones, read for `plan_copper_nets` (#862).
pub(super) struct ZonePads {
    /// For each copper zone whose net is not in the schematic, the footprint
    /// pads KiCad's connectivity joins to it, as `(footprint kiid, pad
    /// number)`, sorted.
    pub(super) pads: BTreeMap<String, Vec<(String, String)>>,
    /// The KiCad holding the board cannot list them (before 10.0.1) and a
    /// zone needed them.
    pub(super) unread: bool,
    pub(super) kicad: String,
}

/// Read the pads connected to each copper zone whose net is not in the
/// schematic, when the plan changes a pad so a zone could follow one.
///
/// KiCad's Update PCB caches the pads each zone touches
/// (`CONNECTIVITY_DATA::GetConnectedPads`); the API gives the zone's whole
/// copper cluster on its net (`GetConnectedItems`, KiCad 10.0.1+), which adds
/// the pads a track joins to the zone. Both are on the zone's net before the
/// update, so they differ only when that net splits, where KiCad's own choice
/// follows the order its pads sit in memory.
pub(super) fn connected_zone_pads(
    client: &copperpour_ipc::KiCadIpcClient,
    snapshot: &LiveSnapshot,
    plan: &SyncPlan,
    net_names: &BTreeSet<String>,
) -> Result<ZonePads> {
    use copperpour_ipc::proto::kiapi;

    let mut found = ZonePads {
        pads: BTreeMap::new(),
        unread: false,
        kicad: String::new(),
    };
    let changes_a_pad = plan
        .changes
        .iter()
        .any(|change| matches!(change, PlannedChange::Update { .. }));
    if plan.status == PlanStatus::Conflict || !changes_a_pad {
        return Ok(found);
    }
    let zones = snapshot
        .copper
        .iter()
        .filter(|item| item.kind == CopperKind::Zone && !item.net.is_empty())
        .filter(|item| {
            !net_names
                .iter()
                .any(|name| !name.is_empty() && item.net.starts_with(name.as_str()))
        })
        .collect::<Vec<_>>();
    if zones.is_empty() {
        return Ok(found);
    }
    let kicad = client.get_kicad_version()?;
    if !crate::tools::library_footprint::carries_net_ties(&kicad) {
        // `GetConnectedItems` came with 10.0.1, as net-tie pad groups did.
        found.unread = true;
        found.kicad = format!("{}.{}.{}", kicad.major, kicad.minor, kicad.patch);
        return Ok(found);
    }
    for zone in zones {
        let mut pads = client
            .get_connected_items_in(
                snapshot.document.clone(),
                &zone.kiid,
                &[kiapi::common::types::KiCadObjectType::KotPcbPad],
            )?
            .iter()
            .filter_map(|item| kiapi::board::types::Pad::decode(item.value.as_slice()).ok())
            .filter_map(|pad| {
                pad.id
                    .and_then(|id| snapshot.pad_owners.get(&id.value).cloned())
            })
            .collect::<Vec<_>>();
        pads.sort();
        pads.dedup();
        found.pads.insert(zone.kiid.clone(), pads);
    }
    Ok(found)
}

/// Each item the plan moves, as `UpdateItems` receives it: the item KiCad
/// listed with only its net changed. KiCad finds the net by name, so a net
/// the commit's pads bring is found too, and an empty name finds net 0 (no
/// net), which KiCad registers under the empty name (`BOARD_CONNECTED_ITEM::UnpackNet`,
/// `NETINFO_LIST::NETINFO_LIST`, KiCad 10.0.8).
pub(super) fn copper_net_updates(
    plan: &SyncPlan,
    snapshot: &LiveSnapshot,
) -> Result<Vec<prost_types::Any>> {
    use copperpour_ipc::proto::kiapi::board::types::{
        Arc, Net, NetCode, Track, Via, Zone, zone::Settings,
    };

    plan.copper_net_changes
        .iter()
        .map(|change| {
            let item = snapshot.copper_items.get(&change.kiid).with_context(|| {
                format!("planned {:?} {} disappeared", change.kind, change.kiid)
            })?;
            let net = Net {
                code: snapshot
                    .net_codes
                    .get(&change.to)
                    .copied()
                    .map(|value| NetCode { value }),
                name: change.to.clone(),
            };
            Ok(match change.kind {
                CopperKind::Via => {
                    let mut via = Via::decode(item.value.as_slice())
                        .context("KiCad listed an invalid via")?;
                    via.net = Some(net);
                    copperpour_ipc::builders::pack_any(&via, "kiapi.board.types.Via")
                }
                CopperKind::Zone => {
                    let mut zone = Zone::decode(item.value.as_slice())
                        .context("KiCad listed an invalid zone")?;
                    let Some(Settings::CopperSettings(copper)) = zone.settings.as_mut() else {
                        bail!("planned copper zone {} is not a copper zone", change.kiid);
                    };
                    copper.net = Some(net);
                    copperpour_ipc::builders::pack_any(&zone, "kiapi.board.types.Zone")
                }
                CopperKind::Track => {
                    let mut track = Track::decode(item.value.as_slice())
                        .context("KiCad listed an invalid track")?;
                    track.net = Some(net);
                    copperpour_ipc::builders::pack_any(&track, "kiapi.board.types.Track")
                }
                CopperKind::Arc => {
                    let mut arc = Arc::decode(item.value.as_slice())
                        .context("KiCad listed an invalid arc")?;
                    arc.net = Some(net);
                    copperpour_ipc::builders::pack_any(&arc, "kiapi.board.types.Arc")
                }
            })
        })
        .collect()
}

/// Each of `deletions` KiCad still lists after the commit.
pub(super) fn footprints_still_on_board(
    items: &[prost_types::Any],
    deletions: &[FootprintWithoutSymbol],
) -> Result<Vec<FootprintWithoutSymbol>> {
    use copperpour_ipc::proto::kiapi;

    if deletions.is_empty() {
        return Ok(Vec::new());
    }
    let listed = items
        .iter()
        .map(|item| {
            let footprint = kiapi::board::types::FootprintInstance::decode(item.value.as_slice())?;
            footprint
                .id
                .map(|id| id.value)
                .filter(|id| !id.is_empty())
                .context("live footprint inventory has an empty or missing KIID")
        })
        .collect::<Result<BTreeSet<_>>>()?;
    Ok(deletions
        .iter()
        .filter(|footprint| listed.contains(&footprint.kiid))
        .cloned()
        .collect())
}

pub(super) fn build_mutation_items(
    plan: &SyncPlan,
    prepared: &BTreeMap<String, PreparedFootprint>,
    replacements: &BTreeMap<String, crate::tools::pcb_footprint_update::ReplacementFootprint>,
    copper_layers: u32,
    snapshot: &LiveSnapshot,
    carried: CarriedByKiCad,
) -> Result<(Vec<prost_types::Any>, Vec<prost_types::Any>)> {
    let mut creates = Vec::new();
    let mut updates = Vec::new();
    for change in &plan.changes {
        match change {
            PlannedChange::Add { footprint_id, .. } => {
                let part = prepared
                    .get(footprint_id)
                    .with_context(|| format!("no prepared footprint for {footprint_id}"))?;
                creates.push(build_added_footprint(
                    change,
                    part,
                    &snapshot.net_codes,
                    copper_layers,
                    carried,
                )?);
            }
            PlannedChange::Update {
                kiid,
                replace_footprint,
                ..
            } => {
                let item = snapshot
                    .items
                    .get(kiid)
                    .with_context(|| format!("planned footprint {kiid} disappeared"))?;
                let replaced;
                let item = match replace_footprint {
                    Some(replace) => {
                        let library = replacements.get(&replace.to).with_context(|| {
                            format!("no prepared footprint {} for the replacement", replace.to)
                        })?;
                        let current =
                            copperpour_ipc::proto::kiapi::board::types::FootprintInstance::decode(
                                item.value.as_slice(),
                            )
                            .context("KiCad returned an invalid footprint item")?;
                        replaced = copperpour_ipc::builders::pack_any(
                            &crate::tools::pcb_footprint_update::replace_footprint(
                                &current,
                                library,
                                copper_layers,
                                &snapshot.net_codes,
                                carried
                                    .zone_frame
                                    .context("a replacement needs KiCad's version")?,
                            )?,
                            "kiapi.board.types.FootprintInstance",
                        );
                        &replaced
                    }
                    None => item,
                };
                updates.push(update_footprint_item(item, change, &snapshot.net_codes)?);
            }
            // Sent by the handler, in the same commit (`planned_deletions`).
            PlannedChange::Delete { .. } => {}
        }
    }
    Ok((creates, updates))
}
