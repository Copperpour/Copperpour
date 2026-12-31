//! Fail-closed KiCad PCB snapshot to Specctra DSN lowering.
//!
//! The input is the exact string returned by KiCad's IPC
//! `SaveDocumentToString`; this module never reads or edits the live board
//! file. The first supported profile is intentionally narrow and rejects
//! every feature it cannot represent without approximation.

mod board;
mod native;
mod outline;
mod writer;

/// Each placed pin's `(rotate ...)`, keyed by reference and pin number,
/// with an absent rotate read as 0. Exposed under `test-support` for
/// downstream `pcb_export` tests.
#[cfg(any(test, feature = "test-support"))]
pub fn test_pin_rotations(dsn: &str) -> BTreeMap<(String, String), String> {
    let root = native::parse_dsn_sexp(dsn).unwrap();
    let library = root.find("library").unwrap();
    let mut rotations = BTreeMap::new();
    for component in root.find("placement").unwrap().find_all("component") {
        let image_name = component.get(1).and_then(SexpNode::as_str).unwrap();
        let image = library
            .find_all("image")
            .into_iter()
            .find(|image| image.get(1).and_then(SexpNode::as_str) == Some(image_name))
            .unwrap();
        for place in component.find_all("place") {
            let reference = place.get(1).and_then(SexpNode::as_str).unwrap();
            for pin in image.find_all("pin") {
                let number = pin.children().unwrap()[2..]
                    .iter()
                    .find_map(SexpNode::as_str)
                    .unwrap();
                let rotate = pin
                    .find("rotate")
                    .and_then(|rotate| rotate.get(1))
                    .and_then(SexpNode::as_str)
                    .unwrap_or("0");
                rotations.insert(
                    (reference.to_string(), number.to_string()),
                    rotate.to_string(),
                );
            }
        }
    }
    rotations
}

#[cfg(test)]
pub(crate) mod tests;

pub use board::{
    board_pin_identities, board_rule_area_inventory, board_zone_inventory, stack_layer_names,
};
#[cfg(any(test, feature = "test-support"))]
pub use native::adopt_native_dsn;
pub use native::{OpenNets, open_nets};

use board::{
    board_zones_and_rule_areas, copper_layers, footprints, locked_routing, power_layers,
    top_level_net_table,
};
use outline::{board_boundary, project_arc_error_um};
use writer::{build_manifest, build_pcb, component_side, serialize_and_validate};
pub(crate) use writer::{kicad_text, point_text};

use crate::hex::sha256_hex;
use anyhow::{Context, Result, bail};
use copperpour_ipc::IpcEffectiveRoutingRules;
use copperpour_sexp::{SexpNode, parse_sexp};
use serde::{Deserialize, Serialize};
use specctra::structure as dsn;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const UM_PER_MM: f64 = 1_000.0;
const NM_PER_UM: f64 = 1_000.0;
const DSN_RESOLUTION: f32 = 10.0;
const DEFAULT_OUTLINE_ARC_ERROR_UM: f64 = 5.0;
/// KiCad's default board minimum hole clearance, 0.25 mm, used when the
/// project file or its `min_hole_clearance` is absent, as KiCad does.
const DEFAULT_HOLE_CLEARANCE_UM: i64 = 250;
const MAX_OUTLINE_ARC_SEGMENTS: usize = 1_000_000;
const I64_UPPER_EXCLUSIVE: f64 = 9_223_372_036_854_775_808.0;

#[derive(Debug, Clone)]
pub struct ExportBundle {
    pub dsn: String,
    pub manifest: String,
    pub source_sha256: String,
    pub component_count: usize,
    pub pad_count: usize,
    pub net_count: usize,
    pub class_count: usize,
    /// Copper layers of the exported board, counted from its layer table.
    pub copper_layer_count: usize,
    /// Copper zones of the exported board, each written as one `plane` per
    /// copper layer it covers.
    pub copper_zone_count: usize,
    /// Rule areas of the exported board, each written as one keep-out per
    /// copper layer it covers, except fill-only ones.
    pub rule_area_count: usize,
    /// Fill-only rule areas, recorded in the manifest but not written to the
    /// DSN: they put no constraint on routing (#81).
    pub rule_areas_not_exported: Vec<NotExportedRuleArea>,
    /// Full keep-outs that KiCad's native exporter wrote for fill-only rule
    /// areas and that adoption removed from the native DSN (#81).
    pub native_keepouts_dropped: usize,
    /// The sides the exported footprints sit on: `front`, `back` or `both`.
    pub component_side: &'static str,
}

/// A fill-only rule area the export left out of the DSN, and why (#81).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotExportedRuleArea {
    pub label: String,
    pub layers: Vec<String>,
    pub reason: &'static str,
}

/// Why a fill-only rule area is not written to the DSN.
pub const FILL_ONLY_REASON: &str = "allows tracks and vias: only copper fills, pads or footprints are restricted, which refill and DRC enforce after apply";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum PadShape {
    Circle,
    Rect,
    #[serde(rename = "roundrect")]
    RoundRect,
    /// An obround: a stadium whose width is the pad's shorter side (#384).
    Oval,
    /// Copper drawn from primitives around an anchor, which only KiCad's
    /// native exporter writes (#1465).
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct PadstackKey {
    shape: PadShape,
    layers: Vec<String>,
    /// KiCad writes the size as it is and keeps pads of any two sizes on
    /// separate padstacks, so whole micrometres would merge some (#1916).
    size_x_nm: i64,
    size_y_nm: i64,
    /// KiCad distinguishes roundrects by their radius in nanometres.
    corner_radius_nm: Option<i64>,
    /// The copper's offset from the pad's position, in the padstack's frame
    /// (DSN axes, in the pad's own turn). KiCad names the padstack by it, so
    /// pads of one copper at different offsets have different padstacks.
    offset_x_nm: i64,
    offset_y_nm: i64,
    /// A custom pad's anchor options and primitives as read, so pads that
    /// share an anchor size but not a shape keep apart, as KiCad's native
    /// exporter keeps their padstacks apart.
    custom_copper: Option<String>,
}

/// The Rust writer's refusal of a board only KiCad's native exporter can
/// write, through `native_bridge_mode` 'prefer' or 'require'.
#[derive(Debug)]
pub struct NativeExportOnly(pub String);

impl std::fmt::Display for NativeExportOnly {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NativeExportOnly {}

/// A restriction on the export inputs, distinct from a broken IPC snapshot
/// or a failure to serialize or validate the generated DSN.
#[derive(Debug)]
pub enum ExportRefusal {
    Profile(String),
    Outline(String),
    Project(anyhow::Error),
}

impl std::fmt::Display for ExportRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Profile(reason) | Self::Outline(reason) => formatter.write_str(reason),
            Self::Project(error) => write!(formatter, "{error:#}"),
        }
    }
}

impl std::error::Error for ExportRefusal {}

#[derive(Debug, Clone)]
struct PadModel {
    /// KiCad's pad number, which several pads of a footprint may share.
    number: String,
    /// The pad's own KiCad UUID: its physical identity (#338).
    uuid: String,
    /// Its pin name in the DSN image, unique in the footprint: see
    /// `board::dsn_pin_names`.
    pin: String,
    x_um: f64,
    y_um: f64,
    /// Relative to the footprint, like `x_um`/`y_um`.
    rotation_degrees: f64,
    net: Option<String>,
    padstack: PadstackKey,
    /// A through-hole pad's drill: its diameter, or an oval drill's shorter
    /// side. The DSN carries no drill; the manifest records it per pad, as
    /// KiCad's DSN gives pads of one copper and different drills one padstack.
    drill_um: Option<i64>,
}

#[derive(Debug, Clone)]
struct FootprintModel {
    reference: String,
    kiid: String,
    image_name: String,
    x_um: i64,
    y_um: i64,
    /// The `place` rotation: KiCad's for a front footprint, KiCad's plus 180
    /// for a bottom one, as KiCad's own Specctra export writes it.
    rotation_degrees: f64,
    side: Side,
    pads: Vec<PadModel>,
    /// Pads on no copper layer, such as the paste apertures of a QFN's
    /// exposed pad. KiCad's Specctra export leaves them out of the image, and
    /// so does this one; the manifest still lists them (#458).
    non_copper_pads: Vec<NonCopperPadModel>,
    /// Non-plated holes, such as a key switch's locating pegs or a mounting
    /// hole. KiCad's Specctra export writes each round one as a keep-out circle
    /// in the image, the drill grown by twice the board's hole clearance, and
    /// so does this one; a slot is a keep-out path of that width between its
    /// two end centres. The manifest lists them with their drill.
    holes: Vec<HoleModel>,
}

/// A non-plated hole: a keep-out to the router, part of the footprint the
/// manifest is checked against.
#[derive(Debug, Clone, PartialEq)]
struct HoleModel {
    /// KiCad's pad number, usually empty for a mechanical hole.
    number: String,
    uuid: String,
    /// Position in the image, in the same frame and units as its pins.
    x_um: f64,
    y_um: f64,
    /// The drill's diameter, or a slot's width, its shorter side.
    drill_um: i64,
    slot: Option<SlotModel>,
}

/// A non-plated slot: the long side of its oval drill and where it points.
#[derive(Debug, Clone, PartialEq)]
struct SlotModel {
    length_um: i64,
    /// The long side's direction in the image, counter-clockwise from the
    /// positive X axis as a pin's `rotate` is.
    degrees: f64,
}

impl SlotModel {
    /// The direction as a line, in thousandths of a degree from 0 up to 180
    /// (a slot has no head): what the manifest records and the import compares.
    fn direction_mdeg(&self) -> i64 {
        ((self.degrees * 1_000.0).round() as i64).rem_euclid(180_000)
    }
}

impl HoleModel {
    /// The image position in whole nanometres, as the manifest records it.
    fn position_nm(&self) -> (i64, i64) {
        (
            (self.x_um * 1_000.0).round() as i64,
            (self.y_um * 1_000.0).round() as i64,
        )
    }

    /// A slot's two centres in the image, the ends of the segment a round pen of
    /// the slot's width sweeps to cover it, at the DSN's resolution.
    fn slot_ends(&self) -> Option<[(f64, f64); 2]> {
        let slot = self.slot.as_ref()?;
        let half_um = (slot.length_um - self.drill_um) as f64 / 2.0;
        let (sin, cos) = slot.degrees.to_radians().sin_cos();
        let snap = |value_um: f64| dsn_resolution_nm(value_um) as f64 / NM_PER_UM + 0.0;
        Some(
            [-half_um, half_um]
                .map(|along| (snap(self.x_um + along * cos), snap(self.y_um + along * sin))),
        )
    }
}

/// A pad on no copper layer: not routed, but part of the footprint the
/// manifest is checked against (#458).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct NonCopperPadModel {
    /// KiCad's pad number, often empty for a paste aperture.
    number: String,
    uuid: String,
    /// Its KiCad layers, all technical (`F.Paste`, `B.Mask`, ...).
    layers: Vec<String>,
}

/// The board side a footprint sits on, by its `F.Cu` or `B.Cu` layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Front,
    Back,
}

impl Side {
    fn name(self) -> &'static str {
        match self {
            Side::Front => "front",
            Side::Back => "back",
        }
    }
}

#[derive(Debug, Clone)]
struct LockedTrackModel {
    /// DSN axes, y up.
    start_nm: (i64, i64),
    end_nm: (i64, i64),
    width_nm: i64,
    layer: String,
    net: String,
}

#[derive(Debug, Clone)]
struct LockedViaModel {
    /// DSN axes, y up.
    at_nm: (i64, i64),
    diameter_nm: i64,
    drill_nm: i64,
    net: String,
}

/// One copper zone of the board: its net, the copper layers it covers (top to
/// bottom) and its outline, in DSN micrometres. Its fill is not exported: like
/// KiCad's own exporter, the DSN gives Freerouting the outline as a `plane`.
#[derive(Debug, Clone)]
struct CopperZoneModel {
    net: String,
    layers: Vec<String>,
    outline: Vec<(i64, i64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAreaKind {
    /// Forbids both tracks and vias (`keepout`).
    Keepout,
    /// Forbids tracks while allowing vias (`wire_keepout`).
    WireKeepout,
    /// Forbids vias while allowing tracks (`via_keepout`).
    ViaKeepout,
    /// Allows tracks and vias; only copper fills, pads or footprints are
    /// restricted. Not written to the DSN: a router places none of these (#81).
    FillOnly,
}

impl RuleAreaKind {
    pub fn keeps_out_tracks(self) -> bool {
        matches!(self, Self::Keepout | Self::WireKeepout)
    }

    pub fn keeps_out_vias(self) -> bool {
        matches!(self, Self::Keepout | Self::ViaKeepout)
    }

    /// The DSN keep-out kind, or `None` for an area the DSN does not carry.
    fn dsn_kind(self) -> Option<dsn::KeepoutKind> {
        match self {
            Self::Keepout => Some(dsn::KeepoutKind::Normal),
            Self::WireKeepout => Some(dsn::KeepoutKind::Wire),
            Self::ViaKeepout => Some(dsn::KeepoutKind::Via),
            Self::FillOnly => None,
        }
    }
}

struct RuleAreaModel {
    label: String,
    kind: RuleAreaKind,
    layers: Vec<String>,
    outline: Vec<(i64, i64)>,
}

#[derive(Debug, Clone, Default)]
struct LockedRouting {
    tracks: Vec<LockedTrackModel>,
    vias: Vec<LockedViaModel>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct RuleKey {
    // Track width and clearance, rounded to the DSN resolution, so 6 mil
    // stays 152.4 um (#1324).
    track_width_nm: i64,
    clearance_nm: i64,
    /// KiCad writes a via of any size as it is, so whole micrometres would
    /// place another via than the class's (#1935).
    via_diameter_nm: i64,
    via_drill_nm: i64,
}

type RuleGroups = BTreeMap<RuleKey, Vec<String>>;
type NetClassNames = BTreeMap<String, String>;

/// 2 adds each pin's `pad_uuid` and lets pads share a number (#338).
/// 3 adds the copper-zone inventory, `zones` (#430).
/// 4 adds each component's pads on no copper layer, `non_copper_pads` (#458).
/// 5 adds the rule-area keep-out inventory, `rule_areas` (#81).
/// 6 adds each component's non-plated holes, `holes`.
/// 7 adds the pad-only custom rules the export accepted and the rules file's
/// hash, `router_invariant_rules`.
/// 8 adds `dsn_pin_names`: `kicad` when an adopted KiCad-native DSN named a
/// repeated pad number's pins in its own order (#386).
/// 9 moves a pad's drill from its padstack to its pin, as one padstack serves
/// pads of different drills; adds a padstack's copper offset and a non-plated
/// slot's length and direction.
/// 10 adds the custom rules of a file that routing could break, which
/// `route_specctra_dsn` hands to Freerouting, and the file's hash,
/// `custom_rules_for_router`.
/// 11 adds the nets the export left out of routing, `unrouted_nets` (#1654).
/// 12 adds padstacks of the purpose `UNUSED_VIA` (#1918).
/// 13 adds a via's diameter and drill to the nanometre, `size_nm` and `drill_nm`
/// (#1935).
pub const MANIFEST_SCHEMA_VERSION: u32 = 13;

/// The `purpose` of a via padstack that an adopted native DSN lists and no net's class
/// uses. Freerouting repeats it in the session's library, but a route may not use it, so
/// it has no drill.
pub(crate) const UNUSED_VIA: &str = "unused_via";

#[derive(Debug, Deserialize, Serialize)]
struct Manifest {
    schema_version: u32,
    board_path: String,
    source_sha256: String,
    coordinate_unit: String,
    resolution: u32,
    supported_profile: SupportedProfile,
    layers: Vec<ManifestLayer>,
    components: Vec<ManifestComponent>,
    nets: Vec<ManifestNet>,
    padstacks: Vec<ManifestPadstack>,
    /// Absent before schema 3, which had no copper zones (#430).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    zones: Vec<ManifestZoneCount>,
    /// Absent before schema 5, which had no rule areas (#81).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    rule_areas: Vec<ManifestRuleArea>,
    /// Whose names the pins of a repeated pad number carry. Absent, and
    /// Copperpour's, unless an adopted native DSN renamed one (#386).
    #[serde(default, skip_serializing_if = "DsnPinNames::is_copperpour")]
    dsn_pin_names: DsnPinNames,
    /// Nets the export left out of routing: still in the DSN with their pins,
    /// planes and locked copper, in classes the router is told to ignore.
    /// Absent before schema 11, and when every net is routed (#1654).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unrouted_nets: Vec<String>,
}

/// Who named the DSN pins of a pad number that several pads share. Both give
/// the first pad the number and the others `@1`, `@2`; Copperpour orders them
/// by pad UUID, KiCad's exporter by its in-memory pad order, which the saved
/// file does not record (#386).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DsnPinNames {
    #[default]
    Copperpour,
    /// Matched to the physical pads by position when the native DSN was
    /// adopted.
    Kicad,
}

impl DsnPinNames {
    fn is_copperpour(&self) -> bool {
        *self == Self::Copperpour
    }
}

/// How many copper zones of one net cover one copper layer.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestZoneCount {
    pub layer: String,
    pub net: String,
    pub count: usize,
}

/// One DSN polygon vertex in micrometres (Specctra Y-up coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestPointUm {
    pub x_um: i64,
    pub y_um: i64,
}

/// One validated rule-area keep-out on the board, in canonical order (#81).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestRuleArea {
    pub kind: RuleAreaKind,
    pub layers: Vec<String>,
    pub outline_um: Vec<ManifestPointUm>,
}

#[derive(Debug, Deserialize, Serialize)]
struct SupportedProfile {
    copper_layers: u32,
    component_side: String,
    pad_shapes: Vec<String>,
    existing_routing: bool,
    #[serde(default)]
    locked_track_count: usize,
    #[serde(default)]
    locked_via_count: usize,
    copper_zones: bool,
    /// Absent before schema 5, which had no rule areas (#81).
    #[serde(default)]
    rule_areas: bool,
    custom_rules: bool,
    outline: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct ManifestLayer {
    kicad_name: String,
    dsn_name: String,
    index: usize,
}

#[derive(Debug, Deserialize, Serialize)]
struct ManifestComponent {
    reference: String,
    kiid: String,
    image_name: String,
    x_um: i64,
    y_um: i64,
    rotation_degrees: f64,
    side: String,
    pads: Vec<ManifestPin>,
    /// Pads on no copper layer: not in the DSN, checked against the live
    /// board on import. Absent before schema 4 (#458).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    non_copper_pads: Vec<ManifestNonCopperPad>,
    /// Non-plated holes: image keep-outs in the DSN, checked against the
    /// live board on import. Absent before schema 6.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    holes: Vec<ManifestHole>,
}

/// A pad on no copper layer, recorded but not routed (#458).
#[derive(Debug, Deserialize, Serialize)]
struct ManifestNonCopperPad {
    pad_number: String,
    pad_uuid: String,
    layers: Vec<String>,
}

/// A non-plated hole, written as an image keep-out and not routed.
#[derive(Debug, Deserialize, Serialize)]
struct ManifestHole {
    pad_number: String,
    pad_uuid: String,
    /// Image position in nanometres, Specctra Y-up, as the DSN places it.
    x_nm: i64,
    y_nm: i64,
    /// The drill, not the keep-out's diameter: what the live board is
    /// compared by. A slot's is its width.
    drill_um: i64,
    /// A slot's length; absent for a round hole. From schema 9.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drill_length_um: Option<i64>,
    /// A slot's direction in the image, in degrees from 0 up to 180 (to a
    /// thousandth); absent for a round hole. From schema 9.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drill_direction_degrees: Option<f64>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ManifestPin {
    pad_number: String,
    /// Absent in a schema 1 manifest, written before repeated pad numbers
    /// were exported (#338).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pad_uuid: Option<String>,
    dsn_pin: String,
    net: Option<String>,
    padstack_name: String,
    /// A through-hole pad's drill: its diameter, or an oval drill's shorter
    /// side. Absent for an SMD pad and before schema 9, which recorded it on
    /// the padstack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drill_um: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ManifestNet {
    name: String,
    pins: Vec<String>,
    class_name: String,
}

#[derive(Debug, PartialEq, Deserialize, Serialize)]
struct ManifestPadstack {
    name: String,
    purpose: String,
    shape: PadShape,
    layers: Vec<String>,
    size_x_um: i64,
    size_y_um: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    corner_radius_um: Option<i64>,
    /// The copper's offset from the pad's position along x, in the padstack's
    /// frame; absent when it is zero. From schema 9.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offset_x_nm: Option<i64>,
    /// The same along y.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offset_y_nm: Option<i64>,
    /// A via's drill; absent for an `UNUSED_VIA`. A pad's is on its pin from schema 9,
    /// as one padstack serves pads of different drills.
    drill_um: Option<i64>,
    /// A via's diameter, which `size_x_um` rounds; from schema 13.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size_nm: Option<i64>,
    /// A via's drill, which `drill_um` rounds; from schema 13.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drill_nm: Option<i64>,
}

/// One pad as the export names it, which the SES importer checks a
/// manifest's pins against on the live board (#338).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PinIdentity {
    pub dsn_pin: String,
    pub pad_number: String,
    pub pad_uuid: String,
    pub net: Option<String>,
}

/// A pad on no copper layer as the manifest records it (#458).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NonCopperPadIdentity {
    pub pad_number: String,
    pub pad_uuid: String,
    pub layers: Vec<String>,
}

/// A non-plated hole as the manifest records it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct HoleIdentity {
    pub pad_number: String,
    pub pad_uuid: String,
    pub x_nm: i64,
    pub y_nm: i64,
    pub drill_um: i64,
    pub drill_length_um: Option<i64>,
    pub drill_direction_mdeg: Option<i64>,
}

/// A routed footprint of the live board: the side it sits on, its pins, its
/// pads on no copper layer, and its non-plated holes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFootprint {
    pub side: &'static str,
    pub pins: Vec<PinIdentity>,
    pub non_copper_pads: Vec<NonCopperPadIdentity>,
    pub holes: Vec<HoleIdentity>,
}

/// Import-owned snapshot model. No Rust boundary is generated or substituted.
pub struct RoutingSnapshot {
    board_path: std::path::PathBuf,
    tree: SexpNode,
    source_sha256: String,
    copper_layers: Vec<String>,
    power_layers: BTreeSet<String>,
    footprints: Vec<FootprintModel>,
    net_pins: BTreeMap<String, Vec<String>>,
    class_nets: RuleGroups,
    net_classes: NetClassNames,
    padstack_names: BTreeMap<PadstackKey, String>,
    via_names: BTreeMap<RuleKey, String>,
    locked_routing: LockedRouting,
    zones: Vec<CopperZoneModel>,
    rule_areas: Vec<RuleAreaModel>,
    /// Nets left out of routing (#1654); empty unless a selection was made.
    unrouted_nets: BTreeSet<String>,
}

pub fn prepare_export(
    board_path: &Path,
    board_source: &str,
    effective_rules: &IpcEffectiveRoutingRules,
) -> Result<RoutingSnapshot> {
    let tree = parse_sexp(board_source).context("parse KiCad IPC board snapshot")?;
    if tree.head() != Some("kicad_pcb") {
        bail!("KiCad IPC snapshot root is not 'kicad_pcb'");
    }

    let copper_layers = copper_layers(&tree)?;
    let power_layers = power_layers(&tree);
    let net_table = top_level_net_table(&tree);
    let locked_routing = locked_routing(&tree, &net_table, &copper_layers)?;
    let (zones, rule_areas) = board_zones_and_rule_areas(&tree, &net_table, &copper_layers)?;
    let footprints = footprints(&tree, &net_table, &copper_layers)?;
    if footprints.is_empty() {
        bail!(ExportRefusal::Profile(
            "supported routing profile requires at least one footprint".into()
        ));
    }

    let mut net_pins: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for footprint in &footprints {
        for pad in &footprint.pads {
            if let Some(net) = &pad.net {
                net_pins
                    .entry(net.clone())
                    .or_default()
                    .push(format!("{}-{}", footprint.reference, pad.pin));
            }
        }
    }
    if net_pins.is_empty() {
        bail!(ExportRefusal::Profile(
            "supported routing profile requires at least one connected pad".into()
        ));
    }
    for pins in net_pins.values_mut() {
        pins.sort();
        pins.dedup();
    }
    // A plane names a DSN net, and the DSN only has nets with pads.
    if let Some(zone) = zones.iter().find(|zone| !net_pins.contains_key(&zone.net)) {
        bail!(ExportRefusal::Profile(format!(
            "unsupported routing profile: copper zone on net '{}', which has no pad",
            zone.net
        )));
    }

    let (class_nets, net_classes) = normalize_rules(&net_pins, effective_rules)?;

    let mut padstack_keys = BTreeSet::new();
    for footprint in &footprints {
        for pad in &footprint.pads {
            padstack_keys.insert(pad.padstack.clone());
        }
    }
    let padstack_names: BTreeMap<PadstackKey, String> = padstack_keys
        .into_iter()
        .enumerate()
        .map(|(index, key)| (key, format!("copperpour_pad_{:04}", index + 1)))
        .collect();

    let via_keys: BTreeSet<RuleKey> = class_nets.keys().cloned().collect();
    let via_names: BTreeMap<RuleKey, String> = via_keys
        .into_iter()
        .enumerate()
        .map(|(index, key)| (key, format!("copperpour_via_{:04}", index + 1)))
        .collect();

    Ok(RoutingSnapshot {
        board_path: board_path.to_path_buf(),
        tree,
        source_sha256: sha256_hex(board_source.as_bytes()),
        copper_layers,
        power_layers,
        footprints,
        net_pins,
        class_nets,
        net_classes,
        padstack_names,
        via_names,
        locked_routing,
        zones,
        rule_areas,
        unrouted_nets: BTreeSet::new(),
    })
}

/// Rewrites the two-sided `TO-252-2` / `TO-252-2::1` fixture session as
/// Freerouting 2.5.0 wrote it, with both placements on one image (#462).
#[cfg(any(test, feature = "test-support"))]
pub fn test_collapse_second_to252_image(ses: &str) -> String {
    let from = "    (component \"TO-252-2\"\n      (place U1 1200000 -400000 front 0)\n    )\n    (component \"TO-252-2::1\"\n      (place U2 1180000 -600000 back 0)\n    )";
    let to = "    (component \"TO-252-2\"\n      (place U1 1200000 -400000 front 0)\n      (place U2 1180000 -600000 back 0)\n    )";
    assert!(ses.contains(from), "expected two-image placement in SES");
    let collapsed = ses.replacen(from, to, 1);
    assert!(!collapsed.contains("TO-252-2::1"));
    collapsed
}

#[cfg(any(test, feature = "test-support"))]
pub fn export_dsn(
    board_path: &Path,
    board_source: &str,
    effective_rules: &IpcEffectiveRoutingRules,
) -> Result<ExportBundle> {
    prepare_export(board_path, board_source, effective_rules)?.export_rust()
}

impl RoutingSnapshot {
    /// Route only the nets in `only`, or every net but those in `except`
    /// (#1654). Every named net must have a pad on the board, and at least
    /// one net must be left to route. The other nets keep their pins, planes
    /// and locked copper in the DSN: dropping a net's pins would leave its
    /// locked tracks as fragments joined only through its pads, which the
    /// router would reconnect.
    pub fn select_routed_nets(
        &mut self,
        only: Option<&BTreeSet<String>>,
        except: Option<&BTreeSet<String>>,
    ) -> Result<()> {
        let unknown = only
            .into_iter()
            .chain(except)
            .flatten()
            .filter(|net| !self.net_pins.contains_key(*net))
            .map(|net| format!("'{net}'"))
            .collect::<Vec<_>>();
        if !unknown.is_empty() {
            bail!("no pad on the board is on net(s) {}", unknown.join(", "));
        }
        let unrouted = match (only, except) {
            (Some(_), Some(_)) => bail!("give nets_to_route or nets_not_to_route, not both"),
            (Some(only), None) => self
                .net_pins
                .keys()
                .filter(|net| !only.contains(*net))
                .cloned()
                .collect(),
            (None, Some(except)) => except.clone(),
            (None, None) => BTreeSet::new(),
        };
        if unrouted.len() == self.net_pins.len() {
            bail!("the selection leaves no net to route");
        }
        self.unrouted_nets = unrouted;
        Ok(())
    }

    /// Nets the export leaves out of routing.
    pub fn unrouted_nets(&self) -> &BTreeSet<String> {
        &self.unrouted_nets
    }

    /// Each net's DSN class: its rule group's class, or that group's unrouted
    /// class for a net left out of routing.
    fn routed_net_classes(&self) -> NetClassNames {
        let mut classes = self.net_classes.clone();
        for (index, nets) in self.class_nets.values().enumerate() {
            for net in nets.iter().filter(|net| self.unrouted_nets.contains(*net)) {
                classes.insert(net.clone(), unrouted_class_name(index));
            }
        }
        classes
    }

    pub fn export_rust(&self) -> Result<ExportBundle> {
        if let Some((reference, pad)) = self.footprints.iter().find_map(|footprint| {
            footprint
                .pads
                .iter()
                .find(|pad| pad.padstack.shape == PadShape::Custom)
                .map(|pad| (&footprint.reference, pad))
        }) {
            return Err(NativeExportOnly(format!(
                "pad {reference}-{} has a custom shape, which only KiCad's native Specctra \
                 exporter writes",
                pad.number
            ))
            .into());
        }
        let boundary = board_boundary(&self.tree, || {
            Ok(project_arc_error_um(&self.board_path).map_err(ExportRefusal::Project)?)
        })?;
        let hole_clearance_um = if self.footprints.iter().any(|f| !f.holes.is_empty()) {
            hole_clearance_um(&self.board_path).map_err(ExportRefusal::Project)?
        } else {
            0
        };
        let pcb = build_pcb(
            &self.board_path,
            &self.copper_layers,
            &self.power_layers,
            &boundary,
            &self.footprints,
            &self.net_pins,
            &self.class_nets,
            &self.unrouted_nets,
            &self.padstack_names,
            &self.via_names,
            &self.locked_routing,
            &self.zones,
            &self.rule_areas,
            hole_clearance_um,
        )?;
        self.bundle(serialize_and_validate(pcb)?, RUST_OUTLINE)
    }

    fn bundle(&self, dsn: String, outline: &str) -> Result<ExportBundle> {
        let manifest = build_manifest(
            &self.board_path,
            &self.source_sha256,
            &self.copper_layers,
            &self.footprints,
            &self.net_pins,
            &self.routed_net_classes(),
            &self.unrouted_nets,
            &self.padstack_names,
            &self.via_names,
            &self.locked_routing,
            &self.zones,
            &self.rule_areas,
            outline,
        )?;
        Ok(ExportBundle {
            dsn,
            manifest,
            source_sha256: self.source_sha256.clone(),
            component_count: self.footprints.len(),
            pad_count: self.footprints.iter().map(|f| f.pads.len()).sum(),
            net_count: self.net_pins.len(),
            // The classes written: a rule group with nets on both sides of
            // a net selection is two (#1654).
            class_count: self
                .routed_net_classes()
                .values()
                .collect::<BTreeSet<_>>()
                .len(),
            copper_layer_count: self.copper_layers.len(),
            copper_zone_count: self.zones.len(),
            rule_area_count: self.rule_areas.len(),
            rule_areas_not_exported: self
                .rule_areas
                .iter()
                .filter(|area| area.kind == RuleAreaKind::FillOnly)
                .map(|area| NotExportedRuleArea {
                    label: area.label.clone(),
                    layers: area.layers.clone(),
                    reason: FILL_ONLY_REASON,
                })
                .collect(),
            native_keepouts_dropped: 0,
            component_side: component_side(&self.footprints),
        })
    }
}

const RUST_OUTLINE: &str = "one closed loop of Edge.Cuts shapes, with curves flattened within board max_error, and the loops inside it as keep-outs";

/// A board design rule in millimetres from the saved project file beside the
/// board, at `board.design_settings.rules.<key>`, with the label its
/// validation messages name. A missing project file or key is `None`, so the
/// caller can use KiCad's default; an unreadable or unparseable project, or a
/// value that is not a number, refuses the export. The saved `.kicad_pro` is
/// read, not the live editor, so a Board Setup change in KiCad applies only
/// after the project is saved.
fn project_rule_mm(board_path: &Path, key: &str) -> Result<Option<(f64, String)>> {
    let project_path = board_path.with_extension("kicad_pro");
    let bytes = match std::fs::read(&project_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("read project {}", project_path.display()));
        }
    };
    let project: serde_json::Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("parse project {}", project_path.display()))?;
    let Some(value) = project.pointer(&format!("/board/design_settings/rules/{key}")) else {
        return Ok(None);
    };
    let label = format!(
        "project {} board.design_settings.rules.{key}",
        project_path.display()
    );
    let mm = value
        .as_f64()
        .with_context(|| format!("{label} is not a number"))?;
    Ok(Some((mm, label)))
}

/// The board's minimum hole clearance in micrometres, from the project's
/// `board.design_settings.rules.min_hole_clearance` (KiCad's Board Setup >
/// Constraints > Copper hole clearance). KiCad's own Specctra export grows
/// every non-plated hole's keep-out by twice this, so a route kept the
/// router's clearance from the circle keeps the hole clearance DRC checks.
/// A missing project file or key is KiCad's default, 0.25 mm; a value that
/// is present but not a non-negative number refuses the export.
fn hole_clearance_um(board_path: &Path) -> Result<i64> {
    let Some((clearance_mm, label)) = project_rule_mm(board_path, "min_hole_clearance")? else {
        return Ok(DEFAULT_HOLE_CLEARANCE_UM);
    };
    if clearance_mm < 0.0 {
        bail!("{label} must be a non-negative finite number");
    }
    non_negative_um(Some(clearance_mm), &label)
}

/// The DSN name of the `index`th net class, shared with the manifest.
fn class_name(index: usize) -> String {
    format!("copperpour_class_{:04}", index + 1)
}

/// Prefix of the DSN classes that hold nets left out of routing (#1654), before
/// their number. `route_specctra_dsn` tells Freerouting to ignore every class
/// [`names_unrouted_class`] finds.
pub const UNROUTED_CLASS_PREFIX: &str = "copperpour_unrouted_";

/// The classes of `dsn` that hold nets an export left out of routing: the
/// names of its `(network (class NAME …))` declarations that are an unrouted
/// class's ([`names_unrouted_class`]), sorted, each once. Text in quoted
/// names elsewhere in the DSN is not read as a declaration.
///
/// Freerouting reads keywords in any case and skips comments, which this
/// reader does not know. So comments are blanked out first, as Freerouting
/// skips them ([`strip_dsn_comments`]), and every `network` list at any depth
/// counts, its keywords and the prefix in any case.
pub fn unrouted_classes_in_dsn(dsn: &str) -> Result<Vec<String>> {
    fn is(node: &SexpNode, keyword: &str) -> bool {
        node.head()
            .is_some_and(|head| head.eq_ignore_ascii_case(keyword))
    }
    fn networks<'a>(node: &'a SexpNode, found: &mut Vec<&'a SexpNode>) {
        if is(node, "network") {
            found.push(node);
        }
        for child in node.children().unwrap_or_default() {
            networks(child, found);
        }
    }
    let root = native::parse_dsn_sexp(&strip_dsn_comments(dsn))?;
    let mut found = Vec::new();
    networks(&root, &mut found);
    let classes = found
        .into_iter()
        .flat_map(|network| network.children().unwrap_or_default())
        .filter(|child| is(child, "class"))
        .filter_map(|class| class.get(1).and_then(SexpNode::as_str))
        .filter(|name| names_unrouted_class(name))
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
    Ok(classes.into_iter().collect())
}

/// The names of unrouted classes ([`names_unrouted_class`]) written
/// after a `class` keyword anywhere in `dsn`: in or out of `network`, a comment
/// or a string. It reads no structure, so nothing around a declaration can hide
/// it: a name here that [`unrouted_classes_in_dsn`] does not find may be a
/// class Freerouting reads.
pub fn unrouted_classes_written_in(dsn: &str) -> BTreeSet<String> {
    // ASCII lowercase keeps every byte offset.
    let lower = dsn.to_ascii_lowercase();
    let space = |c: char| c.is_whitespace() || c.is_control();
    lower
        .match_indices(UNROUTED_CLASS_PREFIX)
        .filter(|&(at, _)| {
            let before = &lower[..at];
            let before = before.strip_suffix(['"', '\'']).unwrap_or(before);
            let keyword = before.trim_end_matches(space);
            keyword.len() < before.len()
                && keyword.strip_suffix("class").is_some_and(|rest| {
                    !rest.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                })
        })
        .map(|(at, _)| {
            let name = &dsn[at..];
            let end = name
                .find(|c| space(c) || matches!(c, '(' | ')' | '"' | '\''))
                .unwrap_or(name.len());
            &name[..end]
        })
        .filter(|name| names_unrouted_class(name))
        .map(str::to_string)
        .collect()
}

/// The keywords after which Freerouting reads the next token as a name, in
/// which a `#` is a character, not a comment (its lexer's `NAME`,
/// `LAYER_NAME` and `IGNORE_QUOTE` states).
const DSN_NAMING_KEYWORDS: &[&str] = &[
    "circ",
    "circle",
    "class",
    "clearance_class",
    "comp",
    "component",
    "host_cad",
    "host_version",
    "image",
    "keepout",
    "layer",
    "layer_rule",
    "logical_part",
    "logical_part_mapping",
    "net",
    "padstack",
    "path",
    "place",
    "place_keepout",
    "plane",
    "poly",
    "polygon",
    "polyline_path",
    "rect",
    "rectangle",
    "string_quote",
    "use_layer",
    "use_net",
    "use_via",
    "via",
    "via_keepout",
    "wire",
    "wire_keepout",
];

/// How Freerouting reads the next token of a DSN.
#[derive(Clone, Copy, PartialEq)]
enum DsnReading {
    /// By its lexer, which skips comments and reads `"` and `'` strings.
    Lexer,
    /// Also by its lexer, as the one name after a keyword in
    /// [`DSN_NAMING_KEYWORDS`]: a `#` there is a character.
    Name,
    /// As `Name`, after `string_quote`: a quote is a character too.
    IgnoreQuote,
    /// Past its lexer, by `nextString`: no comments, and only `"` strings,
    /// which end at a line break. With `list`, up to the next parenthesis.
    Raw { list: bool },
}

/// How Freerouting reads on after the token `word` (lowercase). `lists` holds
/// the first token of each enclosing list, `None` until it is read. In
/// `network`, a class's name and nets and a net's name are read past the
/// lexer, and so are the pins of a net (`Network` and `NetClass` in its DSN
/// parser).
fn dsn_reading_after(reading: DsnReading, lists: &mut [Option<String>], word: &str) -> DsnReading {
    if let Some((first @ None, enclosing)) = lists.split_last_mut() {
        *first = Some(word.to_string());
        match (enclosing.last().and_then(Option::as_deref), word) {
            (Some("network"), "class") => return DsnReading::Raw { list: true },
            (Some("network"), "net") => return DsnReading::Raw { list: false },
            (Some("net"), "pins" | "order" | "fromto") => return DsnReading::Raw { list: true },
            _ => {}
        }
    }
    match reading {
        DsnReading::Raw { list: true } => reading,
        DsnReading::Lexer if word == "string_quote" => DsnReading::IgnoreQuote,
        DsnReading::Lexer if DSN_NAMING_KEYWORDS.contains(&word) => DsnReading::Name,
        _ => DsnReading::Lexer,
    }
}

/// Where the comment starting at `at` ends, if Freerouting's lexer reads one
/// there: `#` to the end of the line; `/*`, a character other than `*`, and
/// on to `*/`; or `/*`, only `*`s, and `/`. Without that end it is a name.
fn dsn_comment_end(chars: &[char], at: usize) -> Option<usize> {
    match chars.get(at..)? {
        ['#', ..] => (at..chars.len()).find(|&i| matches!(chars[i], '\n' | '\r')),
        ['/', '*', '*', ..] => {
            let end = (at + 2..chars.len()).find(|&i| chars[i] != '*')?;
            (chars[end] == '/').then_some(end + 1)
        }
        ['/', '*', _, ..] => (at + 3..chars.len())
            .find(|&i| chars[i] == '*' && chars.get(i + 1) == Some(&'/'))
            .map(|i| i + 2),
        _ => None,
    }
}

/// `dsn` with the comments Freerouting skips blanked out, each character a
/// space and line breaks kept. A comment starts only where a token would, and
/// only where Freerouting's lexer reads that token ([`DsnReading`]). Without
/// this, parentheses in comments could move a class out of `network` in this
/// reader while Freerouting still reads it there.
pub(crate) fn strip_dsn_comments(dsn: &str) -> String {
    let chars = dsn.chars().collect::<Vec<_>>();
    let blank = |c: char| if c == '\n' || c == '\r' { c } else { ' ' };
    let mut out = String::with_capacity(dsn.len());
    let mut token = String::new();
    let mut reading = DsnReading::Lexer;
    let mut lists = Vec::<Option<String>>::new();
    let mut at = 0;
    while at < chars.len() {
        let c = chars[at];
        if token.is_empty() {
            let comment = (reading == DsnReading::Lexer)
                .then(|| dsn_comment_end(&chars, at))
                .flatten();
            if let Some(end) = comment {
                out.extend(chars[at..end].iter().map(|&c| blank(c)));
                at = end;
                continue;
            }
            let string = match reading {
                DsnReading::Raw { .. } if c == '"' => (at + 1..chars.len())
                    .find(|&i| matches!(chars[i], '"' | '\n' | '\r'))
                    .map(|i| i + usize::from(chars[i] == '"')),
                DsnReading::Lexer | DsnReading::Name if c == '"' || c == '\'' => (at + 1
                    ..chars.len())
                    .find(|&i| chars[i] == c)
                    .map(|i| i + 1),
                _ => Some(at),
            }
            .unwrap_or(chars.len());
            if string > at {
                out.extend(&chars[at..string]);
                at = string;
                reading = dsn_reading_after(reading, &mut lists, "");
                continue;
            }
        }
        if c.is_whitespace() || c == '(' || c == ')' {
            if !token.is_empty() {
                let word = std::mem::take(&mut token).to_ascii_lowercase();
                reading = dsn_reading_after(reading, &mut lists, &word);
            }
            if c == '(' {
                lists.push(None);
                reading = DsnReading::Lexer;
            } else if c == ')' {
                lists.pop();
                reading = DsnReading::Lexer;
            }
        } else {
            token.push(c);
        }
        out.push(c);
        at += 1;
    }
    out
}

/// Whether `text` is a name [`unrouted_class_name`] writes, in any case, as
/// Freerouting matches class names. The prefix alone does not tell: KiCad's
/// own DSN export keeps the user's net class names (#1939).
pub fn names_unrouted_class(text: &str) -> bool {
    text.get(UNROUTED_CLASS_PREFIX.len()..)
        .and_then(|number| number.parse::<usize>().ok())
        .and_then(|number| number.checked_sub(1))
        .is_some_and(|index| text.eq_ignore_ascii_case(&unrouted_class_name(index)))
}

/// Whether `text` holds [`UNROUTED_CLASS_PREFIX`] anywhere, in any case.
pub fn mentions_unrouted_class(text: &str) -> bool {
    text.to_ascii_lowercase().contains(UNROUTED_CLASS_PREFIX)
}

/// The DSN name of the class holding the `index`th rule group's nets that are
/// left out of routing: the same rules, under a name the router ignores.
fn unrouted_class_name(index: usize) -> String {
    format!("{UNROUTED_CLASS_PREFIX}{:04}", index + 1)
}

fn rule_key(rules: &copperpour_ipc::IpcRoutingRules) -> Result<RuleKey> {
    let key = RuleKey {
        track_width_nm: positive(rule_nm(rules.track_width_mm, "track width")?, "track width")?,
        clearance_nm: non_negative(rule_nm(rules.clearance_mm, "clearance")?, "clearance")?,
        via_diameter_nm: positive_nm(rules.via_diameter_mm, "via diameter")?,
        via_drill_nm: positive_nm(rules.via_drill_mm, "via drill")?,
    };
    if key.via_drill_nm >= key.via_diameter_nm {
        bail!(
            "via drill {} um not smaller than diameter {} um",
            key.via_drill_nm as f64 / NM_PER_UM,
            key.via_diameter_nm as f64 / NM_PER_UM
        );
    }
    Ok(key)
}

fn normalize_rules(
    net_pins: &BTreeMap<String, Vec<String>>,
    effective_rules: &IpcEffectiveRoutingRules,
) -> Result<(RuleGroups, NetClassNames)> {
    let mut class_nets: BTreeMap<RuleKey, Vec<String>> = BTreeMap::new();
    for net in net_pins.keys() {
        // A missing net contradicts the IPC snapshot. A present class can lack a setting.
        let rules = effective_rules.get(net).with_context(|| {
            format!("KiCad returned no effective routing rules for net '{net}'")
        })?;
        let key = rule_key(rules).map_err(|error| {
            ExportRefusal::Profile(format!(
                "net '{net}', effective net class '{}': {error:#}",
                rules.class_name
            ))
        })?;
        class_nets.entry(key).or_default().push(net.clone());
    }
    for nets in class_nets.values_mut() {
        nets.sort();
    }
    let mut net_classes = BTreeMap::new();
    for (index, nets) in class_nets.values().enumerate() {
        let name = class_name(index);
        for net in nets {
            net_classes.insert(net.clone(), name.clone());
        }
    }
    Ok((class_nets, net_classes))
}

/// A board point in whole nanometres, in the DSN's axes (y up).
fn point_nm(node: &SexpNode, tag: &str) -> Result<(i64, i64)> {
    let point = node.find(tag).with_context(|| format!("missing '{tag}'"))?;
    let y = finite_nm(point.get_f64(2), tag)?
        .checked_neg()
        .with_context(|| format!("{tag} is outside the supported coordinate range"))?;
    Ok((finite_nm(point.get_f64(1), tag)?, y))
}

fn finite_number(value: Option<f64>, label: &str) -> Result<f64> {
    let value = value.with_context(|| format!("missing {label}"))?;
    if !value.is_finite() {
        bail!("{label} is not finite");
    }
    Ok(value)
}

fn finite_um(value: Option<f64>, label: &str) -> Result<i64> {
    let value = finite_number(value, label)? * UM_PER_MM;
    if value < i64::MIN as f64 || value >= I64_UPPER_EXCLUSIVE {
        bail!("{label} is outside the supported coordinate range");
    }
    Ok(value.round() as i64)
}

fn finite_um_f64(value: Option<f64>, label: &str) -> Result<f64> {
    let value_um = finite_number(value, label)? * UM_PER_MM;
    if !value_um.is_finite() || value_um < i64::MIN as f64 || value_um >= I64_UPPER_EXCLUSIVE {
        bail!("{label} is outside the supported coordinate range");
    }
    Ok(value_um)
}

/// Millimetres as whole nanometres, KiCad's own unit.
fn finite_nm(value: Option<f64>, label: &str) -> Result<i64> {
    Ok((finite_um_f64(value, label)? * NM_PER_UM).round() as i64)
}

/// Pin-coordinate tolerance (one DSN resolution step, 0.1 um, plus float
/// rounding margin) so KiCad's `%.6g` pin rounding matches Copperpour's
/// nanometre-accurate pad offsets.
const PIN_POSITION_TOLERANCE_UM: f64 = 1.0 / DSN_RESOLUTION as f64 + 1e-9;

/// Pin-turn tolerance: one step of the last digit KiCad's `%.6g` prints at 100 degrees and
/// over, plus float noise. The saved angles' own rounding can tip the two prints to either
/// side of a step, or of a full turn (#1933).
const PIN_TURN_TOLERANCE_DEGREES: f64 = 0.001 + 1e-9;

/// Whether two angles are within `tolerance` degrees of each other, modulo a full turn.
pub(crate) fn same_direction(a: f64, b: f64, tolerance: f64) -> bool {
    let turn = (a - b).rem_euclid(360.0);
    turn <= tolerance || 360.0 - turn <= tolerance
}

fn snap_nm_um(value_um: f64) -> f64 {
    // `+ 0.0` turns `-0.0` into `0.0` so DSN writes `0` and `OrderedF64` matches.
    (value_um * 1000.0).round() / 1000.0 + 0.0
}

/// A routing rule in millimetres, in nanometres rounded to the DSN's
/// resolution.
fn rule_nm(value: Option<f64>, label: &str) -> Result<i64> {
    Ok(dsn_resolution_nm(finite_um_f64(value, label)?))
}

/// Micrometres rounded to one step of the DSN's `(resolution um 10)`, in
/// nanometres. Whole nanometres first, so KiCad's millimetres and its DSN
/// text round alike.
fn dsn_resolution_nm(value_um: f64) -> i64 {
    let step_nm = NM_PER_UM / f64::from(DSN_RESOLUTION);
    (((value_um * NM_PER_UM).round() / step_nm).round() * step_nm) as i64
}

fn positive_um(value: Option<f64>, label: &str) -> Result<i64> {
    positive(finite_um(value, label)?, label)
}

fn positive_nm(value: Option<f64>, label: &str) -> Result<i64> {
    positive(finite_nm(value, label)?, label)
}

/// Whole nanometres rounded to the micrometre as `finite_um` rounds the board's
/// millimetres, for the manifest.
fn rounded_um(value_nm: i64) -> i64 {
    (copperpour_ipc::builders::nm_to_mm(value_nm) * UM_PER_MM).round() as i64
}

fn positive(value: i64, label: &str) -> Result<i64> {
    if value <= 0 {
        bail!("{label} must be greater than zero");
    }
    Ok(value)
}

fn non_negative_um(value: Option<f64>, label: &str) -> Result<i64> {
    non_negative(finite_um(value, label)?, label)
}

fn non_negative(value: i64, label: &str) -> Result<i64> {
    if value < 0 {
        bail!("{label} must not be negative");
    }
    Ok(value)
}
