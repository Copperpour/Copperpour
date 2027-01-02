//! Protobuf message builders for KiCAD 10 IPC API.
//!
//! These helpers construct the protobuf messages needed to create, update, and
//! delete PCB items via the IPC API.

use crate::proto::kiapi;

/// Converts millimeters to KiCAD nanometers, rounded to the nearest one.
///
/// Most decimal millimetres are not exact in binary: `4.1 * 1e6` is
/// `4099999.9999999995`, and `128.2 - 5.9` mm is `122.29999999999998`. A bare
/// cast truncated those toward zero, KiCad stored the value 1 nm off, and it
/// showed in read-back, the position file and DRC's `lib_footprint_mismatch`
/// for a library pad of 1.025 mm (#84, #238). Rounding leaves an exact
/// product alone and gives any other at most 1 nm from what the cast gave.
///
/// A product exactly half-way between two nanometres rounds away from zero
/// (`f64::round`), the same for both signs: 7812.5 nm becomes 7813 and
/// −7812.5 nm becomes −7813.
///
/// No value is refused here: the cast saturates, so a product beyond `i64`,
/// and an infinity, becomes `i64::MAX` or `i64::MIN`, and NaN becomes 0.
/// Callers that must refuse such input check it before converting.
pub fn mm_to_nm(mm: f64) -> i64 {
    (mm * 1_000_000.0).round() as i64
}

/// Converts KiCAD nanometers to millimeters.
pub fn nm_to_mm(nm: i64) -> f64 {
    nm as f64 / 1_000_000.0
}

/// Build a Vector2 in nanometers from mm coordinates.
pub fn vec2(x_mm: f64, y_mm: f64) -> kiapi::common::types::Vector2 {
    kiapi::common::types::Vector2 {
        x_nm: mm_to_nm(x_mm),
        y_nm: mm_to_nm(y_mm),
    }
}

/// Build a Distance in nanometers from mm.
pub fn distance(mm: f64) -> kiapi::common::types::Distance {
    kiapi::common::types::Distance {
        value_nm: mm_to_nm(mm),
    }
}

/// Build a Net message.
pub fn net(name: &str, code: i32) -> kiapi::board::types::Net {
    kiapi::board::types::Net {
        code: Some(kiapi::board::types::NetCode { value: code }),
        name: name.to_string(),
    }
}

/// Map a layer name string to the BoardLayer enum value, or `BlUndefined` when
/// this build has no representation for it.
///
/// Covers every layer a KiCAD 10 board or footprint can legally draw on. It
/// used to stop at `In2.Cu` and omit the four user layers, the two adhesive
/// layers, `Margin` and `Rescue`, so an ordinary official footprint with a
/// `Dwgs.User` outline serialised as `BL_UNDEFINED` (#237).
///
/// Callers building a message for KiCAD want [`try_layer_from_name`] instead:
/// `BL_UNDEFINED` is not something KiCAD rejects, it is something it crashes
/// on.
pub fn layer_from_name(name: &str) -> kiapi::board::types::BoardLayer {
    use kiapi::board::types::BoardLayer;

    // `In1.Cu`..=`In30.Cu` are contiguous from `BL_F_Cu`, which is why they are
    // computed rather than listed: `BL_F_Cu = 3`, `BL_In1_Cu = 4`, …,
    // `BL_In30_Cu = 33` (board_types.proto).
    if let Some(number) = name
        .strip_prefix("In")
        .and_then(|value| value.strip_suffix(".Cu"))
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|number| (1..=30).contains(number))
    {
        return BoardLayer::try_from(BoardLayer::BlFCu as i32 + number)
            .unwrap_or(BoardLayer::BlUndefined);
    }
    // `User.1`..=`User.45` are contiguous in two runs: `BL_User_1 = 53` …
    // `BL_User_9 = 61`, then `BL_Rescue = 62` interrupts, and `BL_User_10 = 63`
    // … `BL_User_45 = 98`. Stepping over that hole is the whole reason for the
    // split.
    if let Some(number) = name
        .strip_prefix("User.")
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|number| (1..=45).contains(number))
    {
        let value = if number <= 9 {
            BoardLayer::BlUser1 as i32 + number - 1
        } else {
            BoardLayer::BlUser10 as i32 + number - 10
        };
        return BoardLayer::try_from(value).unwrap_or(BoardLayer::BlUndefined);
    }

    match name {
        "F.Cu" => BoardLayer::BlFCu,
        "B.Cu" => BoardLayer::BlBCu,
        "F.Adhes" | "F.Adhesive" => BoardLayer::BlFAdhes,
        "B.Adhes" | "B.Adhesive" => BoardLayer::BlBAdhes,
        "F.SilkS" | "F.Silkscreen" => BoardLayer::BlFSilkS,
        "B.SilkS" | "B.Silkscreen" => BoardLayer::BlBSilkS,
        "F.Mask" => BoardLayer::BlFMask,
        "B.Mask" => BoardLayer::BlBMask,
        "F.Paste" => BoardLayer::BlFPaste,
        "B.Paste" => BoardLayer::BlBPaste,
        "F.CrtYd" | "F.Courtyard" => BoardLayer::BlFCrtYd,
        "B.CrtYd" | "B.Courtyard" => BoardLayer::BlBCrtYd,
        "F.Fab" => BoardLayer::BlFFab,
        "B.Fab" => BoardLayer::BlBFab,
        "Dwgs.User" | "User.Drawings" => BoardLayer::BlDwgsUser,
        "Cmts.User" | "User.Comments" => BoardLayer::BlCmtsUser,
        "Eco1.User" | "User.Eco1" => BoardLayer::BlEco1User,
        "Eco2.User" | "User.Eco2" => BoardLayer::BlEco2User,
        "Edge.Cuts" => BoardLayer::BlEdgeCuts,
        "Margin" => BoardLayer::BlMargin,
        "Rescue" => BoardLayer::BlRescue,
        _ => BoardLayer::BlUndefined,
    }
}

/// The canonical KiCAD name for a board layer — the exact inverse of
/// [`layer_from_name`] over every layer it can represent.
///
/// `None` for a value with no name (including `BL_UNDEFINED`); callers
/// rendering a response decide how to say "unknown" rather than this map
/// quietly inventing one. Kept next to the forward map because #237's fix
/// widened only the forward direction, and the narrow reverse map surfaced
/// as 28 `"Unknown"` strings in every through-hole pad's `layers` list.
pub fn layer_name(layer: kiapi::board::types::BoardLayer) -> Option<&'static str> {
    use kiapi::board::types::BoardLayer;

    const IN_CU: [&str; 30] = [
        "In1.Cu", "In2.Cu", "In3.Cu", "In4.Cu", "In5.Cu", "In6.Cu", "In7.Cu", "In8.Cu", "In9.Cu",
        "In10.Cu", "In11.Cu", "In12.Cu", "In13.Cu", "In14.Cu", "In15.Cu", "In16.Cu", "In17.Cu",
        "In18.Cu", "In19.Cu", "In20.Cu", "In21.Cu", "In22.Cu", "In23.Cu", "In24.Cu", "In25.Cu",
        "In26.Cu", "In27.Cu", "In28.Cu", "In29.Cu", "In30.Cu",
    ];
    const USER: [&str; 45] = [
        "User.1", "User.2", "User.3", "User.4", "User.5", "User.6", "User.7", "User.8", "User.9",
        "User.10", "User.11", "User.12", "User.13", "User.14", "User.15", "User.16", "User.17",
        "User.18", "User.19", "User.20", "User.21", "User.22", "User.23", "User.24", "User.25",
        "User.26", "User.27", "User.28", "User.29", "User.30", "User.31", "User.32", "User.33",
        "User.34", "User.35", "User.36", "User.37", "User.38", "User.39", "User.40", "User.41",
        "User.42", "User.43", "User.44", "User.45",
    ];

    let value = layer as i32;
    // The same contiguous runs the forward map computes over: In1..=In30
    // directly after BL_F_Cu, and User.1..=User.45 split around BL_Rescue.
    if value > BoardLayer::BlFCu as i32 && value <= BoardLayer::BlFCu as i32 + 30 {
        return Some(IN_CU[(value - BoardLayer::BlFCu as i32 - 1) as usize]);
    }
    if (BoardLayer::BlUser1 as i32..=BoardLayer::BlUser9 as i32).contains(&value) {
        return Some(USER[(value - BoardLayer::BlUser1 as i32) as usize]);
    }
    if (BoardLayer::BlUser10 as i32..=BoardLayer::BlUser10 as i32 + 35).contains(&value) {
        return Some(USER[(value - BoardLayer::BlUser10 as i32 + 9) as usize]);
    }

    match layer {
        BoardLayer::BlFCu => Some("F.Cu"),
        BoardLayer::BlBCu => Some("B.Cu"),
        BoardLayer::BlFAdhes => Some("F.Adhes"),
        BoardLayer::BlBAdhes => Some("B.Adhes"),
        BoardLayer::BlFSilkS => Some("F.SilkS"),
        BoardLayer::BlBSilkS => Some("B.SilkS"),
        BoardLayer::BlFMask => Some("F.Mask"),
        BoardLayer::BlBMask => Some("B.Mask"),
        BoardLayer::BlFPaste => Some("F.Paste"),
        BoardLayer::BlBPaste => Some("B.Paste"),
        BoardLayer::BlFCrtYd => Some("F.CrtYd"),
        BoardLayer::BlBCrtYd => Some("B.CrtYd"),
        BoardLayer::BlFFab => Some("F.Fab"),
        BoardLayer::BlBFab => Some("B.Fab"),
        BoardLayer::BlDwgsUser => Some("Dwgs.User"),
        BoardLayer::BlCmtsUser => Some("Cmts.User"),
        BoardLayer::BlEco1User => Some("Eco1.User"),
        BoardLayer::BlEco2User => Some("Eco2.User"),
        BoardLayer::BlEdgeCuts => Some("Edge.Cuts"),
        BoardLayer::BlMargin => Some("Margin"),
        BoardLayer::BlRescue => Some("Rescue"),
        _ => None,
    }
}

/// Whether `layer` is a copper layer. `BL_F_Cu`, `BL_In1_Cu` … `BL_In30_Cu`,
/// `BL_B_Cu` are contiguous in `board_types.proto` (3 to 34).
pub fn is_copper_layer(layer: kiapi::board::types::BoardLayer) -> bool {
    use kiapi::board::types::BoardLayer;

    (BoardLayer::BlFCu as i32..=BoardLayer::BlBCu as i32).contains(&(layer as i32))
}

/// As [`layer_from_name`], but refusing a name this build cannot represent.
///
/// Use this on every path that puts a layer into a message bound for KiCAD.
/// KiCAD 10.0.5 does not validate a scalar layer field: it indexes its layer
/// bitset with whatever arrives, so `BL_UNDEFINED` is not received as an error
/// but as an access violation that terminates the process and discards the
/// user's unsaved board (#237). An unrepresentable layer has to stop here,
/// where it can still be reported, rather than downstream where it cannot.
pub fn try_layer_from_name(name: &str) -> anyhow::Result<kiapi::board::types::BoardLayer> {
    match layer_from_name(name) {
        kiapi::board::types::BoardLayer::BlUndefined => anyhow::bail!(
            "layer '{name}' has no KiCAD board layer this build can represent, so the \
             request was not sent"
        ),
        layer => Ok(layer),
    }
}

/// Build a Track protobuf message.
#[allow(clippy::too_many_arguments)]
pub fn build_track(
    net_name: &str,
    net_code: i32,
    layer: &str,
    width_mm: f64,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
) -> kiapi::board::types::Track {
    kiapi::board::types::Track {
        id: None, // KiCAD assigns the ID
        start: Some(vec2(x1, y1)),
        end: Some(vec2(x2, y2)),
        width: Some(distance(width_mm)),
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        layer: layer_from_name(layer) as i32,
        net: Some(net(net_name, net_code)),
        parent: None,
        solder_mask: None, // KiCad 10.0.7+; absent, as before the sync
        custom_properties: vec![],
    }
}

/// Build an arc-shaped copper track from KiCad's native start/mid/end form.
#[allow(clippy::too_many_arguments)]
pub fn build_track_arc(
    net_name: &str,
    net_code: i32,
    layer: &str,
    width_mm: f64,
    start_x: f64,
    start_y: f64,
    mid_x: f64,
    mid_y: f64,
    end_x: f64,
    end_y: f64,
) -> kiapi::board::types::Arc {
    kiapi::board::types::Arc {
        id: None,
        start: Some(vec2(start_x, start_y)),
        mid: Some(vec2(mid_x, mid_y)),
        end: Some(vec2(end_x, end_y)),
        width: Some(distance(width_mm)),
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        layer: layer_from_name(layer) as i32,
        net: Some(net(net_name, net_code)),
        parent: None,
        solder_mask: None, // KiCad 10.0.7+; absent, as before the sync
        custom_properties: vec![],
    }
}

/// Build a through-via `Via` protobuf message (F.Cu → B.Cu).
///
/// Mirrors [`build_track`]: the caller `pack_any`s the result and hands it to
/// `create_items`. The earlier implementation built a bare `(via …)`
/// S-expression string and fed it to `ParseAndCreateItemsFromString`; that
/// paste path silently created nothing (the command returns a
/// `CreateItemsResponse` whose overall status is `IRS_OK` even when zero items
/// are created), so `add_via` reported success while no via ever appeared.
/// Building the protobuf and going through `create_items` is the same path that
/// `add_track` (and the reference `kipy` client) use, and it actually persists.
pub fn build_via(
    net_name: &str,
    net_code: i32,
    x: f64,
    y: f64,
    drill_mm: f64,
    size_mm: f64,
) -> kiapi::board::types::Via {
    use kiapi::board::types::{
        BoardLayer, DrillProperties, DrillShape, PadStack, PadStackLayer, PadStackShape,
        PadStackType, ViaType,
    };

    // A PST_NORMAL padstack carries exactly ONE copper-layer entry, keyed to
    // KiCad's ALL_LAYERS sentinel (== F_Cu). PADSTACK::unpackCopperLayer
    // rejects any other layer while the mode is NORMAL, which fails the whole
    // PCB_VIA deserialization ("could not unpack PCB_VIA", AS_BAD_REQUEST) —
    // sending an F.Cu + B.Cu pair here is what broke add_via in v0.2.1 (#117).
    // The through span is defined by the drill's start/end layers, not by the
    // copper entries.
    let copper_pad = PadStackLayer {
        layer: BoardLayer::BlFCu as i32,
        shape: PadStackShape::PssCircle as i32,
        size: Some(vec2(size_mm, size_mm)),
        ..PadStackLayer::default()
    };

    let pad_stack = PadStack {
        r#type: PadStackType::PstNormal as i32,
        layers: vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32],
        drill: Some(DrillProperties {
            start_layer: BoardLayer::BlFCu as i32,
            end_layer: BoardLayer::BlBCu as i32,
            diameter: Some(vec2(drill_mm, drill_mm)),
            shape: DrillShape::DsCircle as i32,
            ..DrillProperties::default()
        }),
        copper_layers: vec![copper_pad],
        ..PadStack::default()
    };

    kiapi::board::types::Via {
        id: None, // KiCAD assigns the ID
        position: Some(vec2(x, y)),
        pad_stack: Some(pad_stack),
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        net: Some(net(net_name, net_code)),
        r#type: ViaType::VtThrough as i32,
        parent: None,
        // KiCad 10.0.7+ fields, left at their wire defaults so a new via is
        // sent exactly as before the sync.
        teardrop: None,
        zone_layer_overrides: vec![],
        is_free: false,
        custom_properties: vec![],
    }
}

/// KiCad's default thermal-relief gap and spoke width for a new zone, and
/// `add_zone`'s default for both on its IPC and S-expression paths alike — the
/// two paths must produce the same zone or a board grown half over IPC and
/// half over the file would fill differently.
pub const ZONE_THERMAL_RELIEF_MM: f64 = 0.5;

/// `(hatch edge 0.508)` — the border hatch pcbnew gives a freshly drawn zone.
pub const ZONE_BORDER_PITCH_MM: f64 = 0.508;

/// Everything a caller may choose about a copper pour. The net *code* is not
/// in here: it is resolved from `net_name` against the live board by
/// [`crate::client::KiCadIpcClient::add_zone`], which keeps this a pure
/// builder that unit tests can drive without a socket.
pub struct ZoneSpec<'a> {
    /// Copper layer name, e.g. `"F.Cu"`.
    pub layer: &'a str,
    /// Net the pour is bound to.
    pub net_name: &'a str,
    /// Outline vertices in mm. The loop is closed for you.
    pub points: &'a [(f64, f64)],
    pub clearance_mm: f64,
    pub min_thickness_mm: f64,
    /// Zone name as shown in pcbnew's zone properties; empty leaves it unnamed.
    pub name: &'a str,
    /// Higher priority wins where two zones overlap. KiCad's default is 0.
    pub priority: u32,
    /// How the pour attaches to pads on its net.
    pub connection: kiapi::board::types::ZoneConnectionStyle,
    /// Gap between a pad and the pour round its thermal relief.
    pub thermal_gap_mm: f64,
    /// Width of a thermal relief's spokes.
    pub thermal_spoke_width_mm: f64,
    /// Which isolated islands KiCad's fill removes.
    pub island_mode: kiapi::board::types::IslandRemovalMode,
    /// The smallest island kept under `IrmArea`.
    pub min_island_area_mm2: f64,
}

pub(crate) fn closed_polygon_outline(
    points: impl Iterator<Item = kiapi::common::types::Vector2>,
) -> kiapi::common::types::PolySet {
    kiapi::common::types::PolySet {
        polygons: vec![kiapi::common::types::PolygonWithHoles {
            outline: Some(kiapi::common::types::PolyLine {
                nodes: points
                    .map(|point| kiapi::common::types::PolyLineNode {
                        geometry: Some(kiapi::common::types::poly_line_node::Geometry::Point(
                            point,
                        )),
                    })
                    .collect(),
                closed: true,
            }),
            holes: vec![],
        }],
    }
}

/// Build a copper `Zone` protobuf message for `create_items`.
///
/// The zone is deliberately sent **unfilled** (`filled: false`, no
/// `filled_polygons`): the fill polygons are KiCad's to compute from the
/// outline and the design rules, so [`crate::client::KiCadIpcClient::add_zone`]
/// follows the create with a `RefillZones`. Sending our own polygons would
/// hand KiCad a fill that ignores every clearance it knows about.
pub fn build_zone(spec: &ZoneSpec<'_>, net_code: i32) -> kiapi::board::types::Zone {
    use kiapi::board::types::{
        CopperZoneSettings, ThermalSpokeSettings, ZoneBorderSettings, ZoneBorderStyle,
        ZoneConnectionSettings, ZoneCornerSmoothingMode, ZoneFillMode, ZoneTeardropSettings,
        ZoneTeardropType, ZoneType,
    };

    let outline = closed_polygon_outline(spec.points.iter().map(|&(x, y)| vec2(x, y)));

    let copper = CopperZoneSettings {
        connection: Some(ZoneConnectionSettings {
            zone_connection: spec.connection as i32,
            thermal_spokes: Some(ThermalSpokeSettings {
                width: Some(distance(spec.thermal_spoke_width_mm)),
                gap: Some(distance(spec.thermal_gap_mm)),
                angle: Some(kiapi::common::types::Angle {
                    value_degrees: 45.0,
                }),
            }),
        }),
        clearance: Some(distance(spec.clearance_mm)),
        min_thickness: Some(distance(spec.min_thickness_mm)),
        island_mode: spec.island_mode as i32,
        // In nm². A board file keeps the area to 10⁻⁶ mm² (KiCad 10.0.8
        // `pcb_io_kicad_sexpr_parser.cpp:8271-8276`), so it is sent at that
        // resolution and the live zone holds what its save reloads.
        min_island_area: ((spec.min_island_area_mm2 * 1_000_000.0).round() as u64)
            .saturating_mul(1_000_000),
        fill_mode: ZoneFillMode::ZfmSolid as i32,
        // Only read when fill_mode is ZFM_HATCHED.
        hatch_settings: None,
        net: Some(net(spec.net_name, net_code)),
        teardrop: Some(ZoneTeardropSettings {
            r#type: ZoneTeardropType::ZtdtNone as i32,
        }),
        // KiCad 10.0.7+ fields, absent on the wire as before the sync: KiCad
        // reads an unknown smoothing mode as none.
        corner_smoothing: ZoneCornerSmoothingMode::ZcsmUnknown as i32,
        corner_radius: None,
        thieving_settings: None,
    };

    kiapi::board::types::Zone {
        id: None, // KiCAD assigns the ID
        r#type: ZoneType::ZtCopper as i32,
        layers: vec![layer_from_name(spec.layer) as i32],
        outline: Some(outline),
        name: spec.name.to_string(),
        priority: spec.priority,
        filled: false,
        filled_polygons: vec![],
        border: Some(ZoneBorderSettings {
            style: ZoneBorderStyle::ZbsDiagonalEdge as i32,
            pitch: Some(distance(ZONE_BORDER_PITCH_MM)),
        }),
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        layer_properties: vec![],
        settings: Some(kiapi::board::types::zone::Settings::CopperSettings(copper)),
        parent: None,
        custom_properties: vec![],
    }
}

/// Everything a caller may choose about a KiCad rule area (keep-out zone).
pub struct RuleAreaSpec<'a> {
    /// Enabled copper layers (`BoardLayer`) the rule area applies to.
    pub layers: &'a [kiapi::board::types::BoardLayer],
    /// Outline vertices in KiCad nanometres. The loop is closed for you.
    pub points_nm: &'a [(i64, i64)],
    /// Rule-area name as shown in pcbnew's rule-area properties; empty leaves it unnamed.
    pub name: &'a str,
    pub keepout_tracks: bool,
    pub keepout_vias: bool,
    pub keepout_pads: bool,
    pub keepout_copper_pours: bool,
    pub keepout_footprints: bool,
}

/// Build a rule-area `Zone` (`ZT_RULE_AREA`) protobuf message for `CreateItems`.
pub fn build_rule_area(spec: &RuleAreaSpec<'_>) -> kiapi::board::types::Zone {
    use kiapi::board::types::{
        PlacementRuleSourceType, RuleAreaSettings, ZoneBorderSettings, ZoneBorderStyle, ZoneType,
    };

    let outline = closed_polygon_outline(
        spec.points_nm
            .iter()
            .map(|&(x_nm, y_nm)| kiapi::common::types::Vector2 { x_nm, y_nm }),
    );
    let settings = RuleAreaSettings {
        keepout_copper: spec.keepout_copper_pours,
        keepout_vias: spec.keepout_vias,
        keepout_tracks: spec.keepout_tracks,
        keepout_pads: spec.keepout_pads,
        keepout_footprints: spec.keepout_footprints,
        placement_enabled: false,
        placement_source_type: PlacementRuleSourceType::PrstUnknown as i32,
        placement_source: String::new(),
    };

    kiapi::board::types::Zone {
        id: None, // KiCad assigns the ID
        r#type: ZoneType::ZtRuleArea as i32,
        layers: spec.layers.iter().map(|layer| *layer as i32).collect(),
        outline: Some(outline),
        name: spec.name.to_string(),
        priority: 0,
        filled: false,
        filled_polygons: vec![],
        border: Some(ZoneBorderSettings {
            style: ZoneBorderStyle::ZbsDiagonalFull as i32,
            pitch: Some(distance(ZONE_BORDER_PITCH_MM)),
        }),
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        layer_properties: vec![],
        settings: Some(kiapi::board::types::zone::Settings::RuleAreaSettings(
            settings,
        )),
        parent: None,
        custom_properties: vec![],
    }
}

/// Pack a protobuf message into a prost_types::Any.
pub fn pack_any<M: prost::Message>(msg: &M, type_name: &str) -> prost_types::Any {
    let mut buf = Vec::new();
    msg.encode(&mut buf).expect("protobuf encode failed");
    prost_types::Any {
        type_url: format!("type.googleapis.com/{}", type_name),
        value: buf,
    }
}

/// Whether a packed `Any` carries the named KiCAD message type.
///
/// A footprint definition keeps its pads, graphic shapes, text, fields and
/// zones in **one** repeated `Any` field, so anything picking a particular kind
/// out of that list has to discriminate first — and the only honest
/// discriminator is the type URL.
///
/// Decoding is not a discriminator. proto3 skips field numbers it does not
/// recognise instead of failing, so a `BoardGraphicShape` decodes cleanly as a
/// near-empty `Pad`. Code that used `Pad::decode(...)` as its filter therefore
/// accepted every graphic in the footprint and wrote each one back *as a pad*,
/// which is how `update_pcb_from_schematic` silently destroyed the artwork of
/// every footprint it touched (#244).
pub fn any_is(item: &prost_types::Any, type_name: &str) -> bool {
    any_type_name(item) == type_name
}

/// The text carried by an optional KiCad board field, or `""` when the field
/// or its text payload is absent.
pub fn field_text(field: Option<&crate::proto::kiapi::board::types::Field>) -> &str {
    field
        .and_then(|field| field.text.as_ref())
        .and_then(|text| text.text.as_ref())
        .map(|text| text.text.as_str())
        .unwrap_or("")
}

/// True when KiCad reports `footprint` as locked (`LS_LOCKED`), matching
/// `edit_component`'s lock-state readback.
pub fn footprint_is_locked(footprint: &kiapi::board::types::FootprintInstance) -> bool {
    footprint.locked == kiapi::common::types::LockedState::LsLocked as i32
}

/// The reference designator text of a placed footprint, or `""` when the
/// instance carries no reference field.
pub(crate) fn footprint_reference(
    footprint: &crate::proto::kiapi::board::types::FootprintInstance,
) -> &str {
    field_text(footprint.reference_field.as_ref())
}

/// Whether `footprint` is the one `reference` names. An empty reference names
/// no footprint, not even one whose own reference is empty.
pub(crate) fn footprint_is_named(
    footprint: &crate::proto::kiapi::board::types::FootprintInstance,
    reference: &str,
) -> bool {
    !reference.is_empty() && footprint_reference(footprint) == reference
}

/// The fully-qualified message name a packed `Any` declares, without the
/// `type.googleapis.com/` prefix.
///
/// Compare this for equality rather than testing the raw `type_url` with
/// `ends_with`: a suffix test also accepts a differently-namespaced message
/// whose qualified name happens to end the same way.
pub fn any_type_name(item: &prost_types::Any) -> &str {
    item.type_url.rsplit('/').next().unwrap_or("")
}

// --- Graphic primitive builders (BoardGraphicShape + BoardText) --------------
//
// All wrap a common `stroke(width_mm)` + `fill(filled)` into `GraphicAttributes`,
// then pack the geometry into `GraphicShape::geometry` (a oneof). Callers `pack_any`
// the result and hand it to `create_items` / `update_items`, same shape as
// `add_track` already uses.

fn stroke(width_mm: f64) -> kiapi::common::types::StrokeAttributes {
    kiapi::common::types::StrokeAttributes {
        width: Some(distance(width_mm)),
        // KiCad's `(type default)`; `with_line_style` sets another. Color stays
        // the board default.
        style: kiapi::common::types::StrokeLineStyle::SlsDefault as i32,
        color: None,
    }
}

/// Give a shape built by the `board_*` builders the line style `style`.
pub fn with_line_style(
    mut shape: kiapi::board::types::BoardGraphicShape,
    style: crate::IpcLineStyle,
) -> kiapi::board::types::BoardGraphicShape {
    use crate::IpcLineStyle;
    use kiapi::common::types::StrokeLineStyle;
    let style = match style {
        IpcLineStyle::Default => StrokeLineStyle::SlsDefault,
        IpcLineStyle::Solid => StrokeLineStyle::SlsSolid,
        IpcLineStyle::Dash => StrokeLineStyle::SlsDash,
        IpcLineStyle::Dot => StrokeLineStyle::SlsDot,
        IpcLineStyle::DashDot => StrokeLineStyle::SlsDashdot,
        IpcLineStyle::DashDotDot => StrokeLineStyle::SlsDashdotdot,
    };
    if let Some(stroke) = shape
        .shape
        .as_mut()
        .and_then(|shape| shape.attributes.as_mut())
        .and_then(|attributes| attributes.stroke.as_mut())
    {
        stroke.style = style as i32;
    }
    shape
}

fn attrs(width_mm: f64, filled: bool) -> kiapi::common::types::GraphicAttributes {
    kiapi::common::types::GraphicAttributes {
        stroke: Some(stroke(width_mm)),
        fill: Some(kiapi::common::types::GraphicFillAttributes {
            fill_type: if filled {
                kiapi::common::types::GraphicFillType::GftFilled as i32
            } else {
                kiapi::common::types::GraphicFillType::GftUnfilled as i32
            },
            color: None,
        }),
    }
}

fn board_shape(
    layer: &str,
    attrs: kiapi::common::types::GraphicAttributes,
    geometry: kiapi::common::types::graphic_shape::Geometry,
) -> kiapi::board::types::BoardGraphicShape {
    kiapi::board::types::BoardGraphicShape {
        shape: Some(kiapi::common::types::GraphicShape {
            attributes: Some(attrs),
            geometry: Some(geometry),
            start_ending: None,
            end_ending: None,
        }),
        layer: layer_from_name(layer) as i32,
        net: None,
        id: None, // KiCAD assigns
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        parent: None,
        solder_mask: None, // KiCad 10.0.7+; absent, as before the sync
        pad_custom_shape_options: None,
        custom_properties: vec![],
    }
}

/// One custom pad primitive as KiCad 10 serializes it in a pad stack's
/// `custom_shapes`: on F.Cu (the stack's `ALL_LAYERS`), with a solid stroke,
/// pad-local coordinates, and the id left to KiCad.
pub fn pad_primitive(primitive: &crate::IpcPadPrimitive) -> kiapi::board::types::BoardGraphicShape {
    use crate::IpcPadPrimitive;
    let shape = match primitive {
        IpcPadPrimitive::Segment { start, end, width } => {
            board_segment("F.Cu", *width, start.0, start.1, end.0, end.1)
        }
        IpcPadPrimitive::Arc {
            start,
            mid,
            end,
            width,
        } => board_arc("F.Cu", *width, start.0, start.1, mid.0, mid.1, end.0, end.1),
        IpcPadPrimitive::Rectangle {
            start,
            end,
            width,
            filled,
        } => {
            let mut shape =
                board_rectangle("F.Cu", *width, start.0, start.1, end.0, end.1, *filled);
            // KiCad reports a pad primitive's corner radius as 0, not absent.
            if let Some(kiapi::common::types::graphic_shape::Geometry::Rectangle(rectangle)) = shape
                .shape
                .as_mut()
                .and_then(|shape| shape.geometry.as_mut())
            {
                rectangle.corner_radius = Some(distance(0.0));
            }
            shape
        }
        IpcPadPrimitive::Circle {
            center,
            radius,
            width,
            filled,
        } => board_circle("F.Cu", *width, center.0, center.1, *radius, *filled),
        IpcPadPrimitive::Polygon {
            points,
            width,
            filled,
        } => board_polygon("F.Cu", *width, *filled, std::slice::from_ref(points)),
    };
    with_line_style(shape, crate::IpcLineStyle::Solid)
}

/// Build a BoardGraphicShape for a straight segment.
#[allow(clippy::too_many_arguments)]
pub fn board_segment(
    layer: &str,
    width_mm: f64,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
) -> kiapi::board::types::BoardGraphicShape {
    board_shape(
        layer,
        attrs(width_mm, false),
        kiapi::common::types::graphic_shape::Geometry::Segment(
            kiapi::common::types::GraphicSegmentAttributes {
                start: Some(vec2(x1, y1)),
                end: Some(vec2(x2, y2)),
            },
        ),
    )
}

/// Build a BoardGraphicShape rectangle. Corners are (x1,y1) and (x2,y2) in mm.
#[allow(clippy::too_many_arguments)]
pub fn board_rectangle(
    layer: &str,
    width_mm: f64,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    filled: bool,
) -> kiapi::board::types::BoardGraphicShape {
    board_shape(
        layer,
        attrs(width_mm, filled),
        kiapi::common::types::graphic_shape::Geometry::Rectangle(
            kiapi::common::types::GraphicRectangleAttributes {
                top_left: Some(vec2(x1, y1)),
                bottom_right: Some(vec2(x2, y2)),
                corner_radius: None,
            },
        ),
    )
}

/// Build a BoardGraphicShape circle at (cx,cy) with radius r_mm.
pub fn board_circle(
    layer: &str,
    width_mm: f64,
    cx: f64,
    cy: f64,
    r_mm: f64,
    filled: bool,
) -> kiapi::board::types::BoardGraphicShape {
    board_circle_through(layer, width_mm, (cx, cy), (cx + r_mm, cy), filled)
}

/// Build a BoardGraphicShape circle around `center` through `point`, both in
/// mm. KiCAD stores a point on the circumference rather than a radius, and
/// compares that point when it checks a footprint against its library, so a
/// circle copied from a library keeps the library's point.
pub fn board_circle_through(
    layer: &str,
    width_mm: f64,
    center: (f64, f64),
    point: (f64, f64),
    filled: bool,
) -> kiapi::board::types::BoardGraphicShape {
    board_shape(
        layer,
        attrs(width_mm, filled),
        kiapi::common::types::graphic_shape::Geometry::Circle(
            kiapi::common::types::GraphicCircleAttributes {
                center: Some(vec2(center.0, center.1)),
                radius_point: Some(vec2(point.0, point.1)),
            },
        ),
    )
}

/// Build a BoardGraphicShape arc from start / mid / end points.
#[allow(clippy::too_many_arguments)]
pub fn board_arc(
    layer: &str,
    width_mm: f64,
    sx: f64,
    sy: f64,
    mx: f64,
    my: f64,
    ex: f64,
    ey: f64,
) -> kiapi::board::types::BoardGraphicShape {
    board_shape(
        layer,
        attrs(width_mm, false),
        kiapi::common::types::graphic_shape::Geometry::Arc(
            kiapi::common::types::GraphicArcAttributes {
                start: Some(vec2(sx, sy)),
                mid: Some(vec2(mx, my)),
                end: Some(vec2(ex, ey)),
            },
        ),
    )
}

/// Build a `BoardGraphicShape` polygon from closed point loops in mm — one
/// `PolygonWithHoles` per outline, no holes. KiCad's `PCB_SHAPE` keeps only
/// the first outline of a `PolySet`, so callers placing multiple separate
/// polygons (such as `import_svg_logo`, #988) must build one
/// `BoardGraphicShape` per polygon rather than passing all outlines in one
/// call. Used by `import_svg_logo` to place flattened SVG artwork as filled
/// board graphics (stroke width 0) and by footprint placement for `fp_poly`
/// outlines and non-cardinal-rotation rectangles, which keep their stroke
/// width.
///
/// An outline whose last point repeats its first goes out open, so KiCad
/// keeps that point, as it does when it loads the footprint from its file
/// (#949). KiCad 10.0.8's `UnpackPolyLine` (`common/api/api_utils.cpp`)
/// appends the nodes, then calls `SetClosed( closed )`, and on a closed chain
/// `SHAPE_LINE_CHAIN::SetClosed` runs `mergeFirstLastPointIfNeeded`, which
/// drops that point. KiCad's parity check (`shapeNeedsUpdate`) compares point
/// counts, so a footprint sent closed is reported as `lib_footprint_mismatch`.
/// The file parser (`parsePCB_SHAPE`) starts from `EDA_SHAPE::SetPolyPoints( {} )`,
/// a closed outline from `SHAPE_POLY_SET::NewOutline`, and only appends, so the
/// merge never runs there; a board saved after an open send holds the same
/// points as KiCad's own save.
pub fn board_polygon(
    layer: &str,
    width_mm: f64,
    filled: bool,
    outlines: &[Vec<(f64, f64)>],
) -> kiapi::board::types::BoardGraphicShape {
    let polygons = outlines
        .iter()
        .map(|pts| {
            let nodes: Vec<kiapi::common::types::PolyLineNode> = pts
                .iter()
                .map(|&(x, y)| kiapi::common::types::PolyLineNode {
                    geometry: Some(kiapi::common::types::poly_line_node::Geometry::Point(vec2(
                        x, y,
                    ))),
                })
                .collect();
            // Compared in nanometres, as KiCad compares the points it merges.
            let repeats_first = nodes.len() > 1 && nodes.first() == nodes.last();
            kiapi::common::types::PolygonWithHoles {
                outline: Some(kiapi::common::types::PolyLine {
                    nodes,
                    closed: !repeats_first,
                }),
                holes: vec![],
            }
        })
        .collect();

    board_shape(
        layer,
        attrs(width_mm, filled),
        kiapi::common::types::graphic_shape::Geometry::Polygon(kiapi::common::types::PolySet {
            polygons,
        }),
    )
}

/// Whether `footprint` holds a polygon outline sent open, as [`board_polygon`]
/// sends one whose last point repeats its first (#949), among its graphics or
/// its custom pads' primitives.
///
/// KiCad holds such an outline open until the board is saved and reopened.
/// Its library parity check (`shapeNeedsUpdate` for graphics and
/// `primitiveNeedsUpdate` for pad primitives, KiCad 10.0.8
/// `pcbnew/drc/drc_test_provider_library_parity.cpp`) compares outlines with
/// `SHAPE_LINE_CHAIN::CompareGeometry`, whose `Simplify` drops a closed
/// outline's repeated point but keeps an open one's, so the PCB Editor's DRC
/// can report `lib_footprint_mismatch` for the footprint until then.
pub fn footprint_holds_open_polygon(footprint: &kiapi::board::types::FootprintInstance) -> bool {
    use prost::Message;

    fn open(shape: &kiapi::board::types::BoardGraphicShape) -> bool {
        matches!(
            shape.shape.as_ref().and_then(|shape| shape.geometry.as_ref()),
            Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set))
                if set.polygons.iter().any(|polygon| {
                    polygon.outline.as_ref().is_some_and(|outline| !outline.closed)
                })
        )
    }
    let Some(definition) = footprint.definition.as_ref() else {
        return false;
    };
    definition.items.iter().any(|item| {
        if any_is(item, "kiapi.board.types.BoardGraphicShape") {
            kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                .is_ok_and(|shape| open(&shape))
        } else if any_is(item, "kiapi.board.types.Pad") {
            kiapi::board::types::Pad::decode(item.value.as_slice()).is_ok_and(|pad| {
                pad.pad_stack.as_ref().is_some_and(|stack| {
                    stack
                        .copper_layers
                        .iter()
                        .flat_map(|layer| &layer.custom_shapes)
                        .any(open)
                })
            })
        } else {
            false
        }
    })
}

/// Mark open each closed outline and hole of a polygon `shape` whose last
/// point repeats its first, so that KiCad keeps that point when the shape is
/// sent back; returns whether it changed one. A board-level graphic (#1362)
/// and a footprint's graphics and custom pad primitives
/// ([`open_repeated_closing_points`]) are `EDA_SHAPE`s alike in KiCad 10.0.8,
/// read by the same `EDA_SHAPE::Deserialize` (`common/eda_shape.cpp`), so
/// both lose the point the same way when sent closed. Any other shape is left
/// as it is.
pub fn open_graphic_repeated_closing_points(
    shape: &mut kiapi::board::types::BoardGraphicShape,
) -> bool {
    let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(set)) = shape
        .shape
        .as_mut()
        .and_then(|shape| shape.geometry.as_mut())
    else {
        return false;
    };
    let mut opened = false;
    for polygon in &mut set.polygons {
        for line in polygon.outline.iter_mut().chain(polygon.holes.iter_mut()) {
            let repeats =
                line.closed && line.nodes.len() > 1 && line.nodes.first() == line.nodes.last();
            if repeats {
                line.closed = false;
                opened = true;
            }
        }
    }
    opened
}

/// Mark open each closed outline and hole of `footprint` whose last point
/// repeats its first, among its graphics and its custom pads' primitives, so
/// that KiCad keeps that point when the footprint is sent back (#1326).
/// Returns whether it changed one.
///
/// KiCad 10.0.8 sends a polygon loaded from a file with its repeated point
/// and `closed` set (`PackPolyLine`, `common/api/api_utils.cpp`). Sent back
/// that way, as a move or any other whole-footprint update does,
/// `UnpackPolyLine` calls `SHAPE_LINE_CHAIN::SetClosed( true )`, whose
/// `mergeFirstLastPointIfNeeded` (`libs/kimath/src/geometry/shape_line_chain.cpp`)
/// drops the point, and `shapeNeedsUpdate` then counts fewer vertices than the
/// library has. Sent open, the point stays, as [`board_polygon`] sends one
/// (#949). Nodes are compared whole, as there, so an outline that starts or
/// ends with an arc is left as it is, although KiCad compares only the points
/// (`m_points`) and would also drop a last point equal to a first arc's start.
/// A shape or pad that does not decode is left alone.
pub fn open_repeated_closing_points(
    footprint: &mut kiapi::board::types::FootprintInstance,
) -> bool {
    use prost::Message;

    let open_shape = open_graphic_repeated_closing_points;
    let Some(definition) = footprint.definition.as_mut() else {
        return false;
    };
    let mut changed = false;
    for item in &mut definition.items {
        if any_is(item, "kiapi.board.types.BoardGraphicShape") {
            let Ok(mut shape) =
                kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
            else {
                continue;
            };
            if open_shape(&mut shape) {
                item.value = shape.encode_to_vec();
                changed = true;
            }
        } else if any_is(item, "kiapi.board.types.Pad") {
            let Ok(mut pad) = kiapi::board::types::Pad::decode(item.value.as_slice()) else {
                continue;
            };
            let mut opened = false;
            for layer in pad
                .pad_stack
                .iter_mut()
                .flat_map(|stack| &mut stack.copper_layers)
            {
                for shape in &mut layer.custom_shapes {
                    opened |= open_shape(shape);
                }
            }
            if opened {
                item.value = pad.encode_to_vec();
                changed = true;
            }
        }
    }
    changed
}

/// Whether `footprint`, once [`open_repeated_closing_points`] has run on it as
/// `update_items_in` runs it before sending, holds an open polygon outline
/// ([`footprint_holds_open_polygon`]): whether KiCad holds one open after it
/// is sent, until the board is saved and reopened.
pub fn footprint_sends_open_polygon(footprint: &kiapi::board::types::FootprintInstance) -> bool {
    let mut sent = footprint.clone();
    open_repeated_closing_points(&mut sent);
    footprint_holds_open_polygon(&sent)
}

/// Styling flags and stroke width for a [`kiapi::board::types::BoardText`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoardTextStyle {
    pub stroke_width_mm: f64,
    pub mirror: bool,
    pub bold: bool,
    pub italic: bool,
}

/// Build a BoardText. `size_mm` sets both width and height of the glyphs.
#[allow(clippy::too_many_arguments)]
pub fn board_text(
    layer: &str,
    text: &str,
    x: f64,
    y: f64,
    size_mm: f64,
    rotation_deg: f64,
    mirror: bool,
) -> kiapi::board::types::BoardText {
    board_text_with_stroke_width(
        layer,
        text,
        x,
        y,
        size_mm,
        size_mm * 0.15,
        rotation_deg,
        mirror,
    )
}

/// Build a BoardText while preserving an explicit font stroke width.
#[allow(clippy::too_many_arguments)]
pub fn board_text_with_stroke_width(
    layer: &str,
    text: &str,
    x: f64,
    y: f64,
    size_mm: f64,
    stroke_width_mm: f64,
    rotation_deg: f64,
    mirror: bool,
) -> kiapi::board::types::BoardText {
    board_text_with_style(
        layer,
        text,
        x,
        y,
        size_mm,
        rotation_deg,
        BoardTextStyle {
            stroke_width_mm,
            mirror,
            bold: false,
            italic: false,
        },
    )
}

/// Build a BoardText with explicit stroke width and style flags.
#[allow(clippy::too_many_arguments)]
pub fn board_text_with_style(
    layer: &str,
    text: &str,
    x: f64,
    y: f64,
    size_mm: f64,
    rotation_deg: f64,
    style: BoardTextStyle,
) -> kiapi::board::types::BoardText {
    kiapi::board::types::BoardText {
        id: None,
        text: Some(kiapi::common::types::Text {
            position: Some(vec2(x, y)),
            attributes: Some(kiapi::common::types::TextAttributes {
                // font face and alignment stay at proto default; edit_board_text
                // can change them in place on a live board.
                font_name: String::new(),
                horizontal_alignment: kiapi::common::types::HorizontalAlignment::HaCenter as i32,
                vertical_alignment: kiapi::common::types::VerticalAlignment::VaCenter as i32,
                angle: Some(kiapi::common::types::Angle {
                    value_degrees: rotation_deg,
                }),
                line_spacing: Some(1.0),
                stroke_width: Some(distance(style.stroke_width_mm)),
                italic: style.italic,
                bold: style.bold,
                underlined: false,
                visible: true,
                mirrored: style.mirror,
                multiline: false,
                keep_upright: false,
                size: Some(vec2(size_mm, size_mm)),
                color: None,
            }),
            text: text.to_string(),
            hyperlink: String::new(),
        }),
        layer: layer_from_name(layer) as i32,
        knockout: false,
        locked: kiapi::common::types::LockedState::LsUnlocked as i32,
        parent: None,
        custom_properties: vec![],
    }
}

/// Border and separator stroke width KiCad gives a generated stackup table
/// (0.1 mm).
pub const BOARD_TABLE_BORDER_WIDTH_NM: i64 = 100_000;

/// Legacy cell text margin KiCad gives a generated stackup table cell
/// (`0.1 / 2 + 1.27 * 0.75 = 1.0025 mm`).
pub const BOARD_TABLE_CELL_MARGIN_NM: i64 = 1_002_500;

/// Text glyph size KiCad gives a generated stackup table (1.5 mm).
pub const BOARD_TABLE_TEXT_SIZE_NM: i64 = 1_500_000;

/// Text stroke width KiCad gives a stackup table header cell (0.3 mm).
pub const BOARD_TABLE_HEADER_STROKE_NM: i64 = 300_000;

/// Text stroke width KiCad gives a stackup table data cell (0.2 mm).
pub const BOARD_TABLE_DATA_STROKE_NM: i64 = 200_000;

/// One cell of a board [`kiapi::board::types::Table`] message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardTableCellSpec {
    pub text: String,
    pub top_left_nm: (i64, i64),
    pub bottom_right_nm: (i64, i64),
    pub right_aligned: bool,
    pub header: bool,
}

/// Parameters for building a [`kiapi::board::types::Table`] message.
pub struct BoardTableSpec<'a> {
    pub layer: &'a str,
    pub column_count: i32,
    pub column_widths_nm: &'a [i32],
    pub row_heights_nm: &'a [i32],
    pub cells: &'a [BoardTableCellSpec],
}

/// Build a `kiapi.board.types.Table` protobuf message for `CreateItems`.
///
/// Validates `layer` with [`try_layer_from_name`] so an unknown name is
/// refused before it can become `BL_UNDEFINED`.
pub fn build_board_table(spec: &BoardTableSpec<'_>) -> anyhow::Result<kiapi::board::types::Table> {
    use kiapi::board::types::{BoardTextBox, Table, TableCell, TableStrokeMode};
    use kiapi::common::types::{
        Angle, Distance, HorizontalAlignment, LockedState, StrokeAttributes, StrokeLineStyle,
        TextAttributes, TextBox, Vector2, VerticalAlignment,
    };

    let layer = try_layer_from_name(spec.layer)?;
    let cols = usize::try_from(spec.column_count)
        .ok()
        .filter(|&c| c > 0)
        .ok_or_else(|| anyhow::anyhow!("table column_count must be positive"))?;
    anyhow::ensure!(
        spec.column_widths_nm.len() == cols,
        "table has {} column widths for {cols} columns",
        spec.column_widths_nm.len()
    );
    let expected_cells = cols * spec.row_heights_nm.len();
    anyhow::ensure!(
        spec.cells.len() == expected_cells,
        "table has {} cells for {expected_cells} grid slots",
        spec.cells.len()
    );

    let stroke = || StrokeAttributes {
        width: Some(Distance {
            value_nm: BOARD_TABLE_BORDER_WIDTH_NM,
        }),
        style: StrokeLineStyle::SlsDefault as i32,
        color: None,
    };
    let margin = || Distance {
        value_nm: BOARD_TABLE_CELL_MARGIN_NM,
    };

    let cells = spec
        .cells
        .iter()
        .map(|cell| TableCell {
            text_box: Some(BoardTextBox {
                id: None,
                textbox: Some(TextBox {
                    top_left: Some(Vector2 {
                        x_nm: cell.top_left_nm.0,
                        y_nm: cell.top_left_nm.1,
                    }),
                    bottom_right: Some(Vector2 {
                        x_nm: cell.bottom_right_nm.0,
                        y_nm: cell.bottom_right_nm.1,
                    }),
                    attributes: Some(TextAttributes {
                        font_name: String::new(),
                        horizontal_alignment: if cell.right_aligned {
                            HorizontalAlignment::HaRight as i32
                        } else {
                            HorizontalAlignment::HaLeft as i32
                        },
                        vertical_alignment: VerticalAlignment::VaCenter as i32,
                        angle: Some(Angle { value_degrees: 0.0 }),
                        line_spacing: Some(1.0),
                        stroke_width: Some(Distance {
                            value_nm: if cell.header {
                                BOARD_TABLE_HEADER_STROKE_NM
                            } else {
                                BOARD_TABLE_DATA_STROKE_NM
                            },
                        }),
                        italic: false,
                        bold: false,
                        underlined: false,
                        visible: true,
                        mirrored: false,
                        multiline: true,
                        keep_upright: false,
                        size: Some(Vector2 {
                            x_nm: BOARD_TABLE_TEXT_SIZE_NM,
                            y_nm: BOARD_TABLE_TEXT_SIZE_NM,
                        }),
                        color: None,
                    }),
                    text: cell.text.clone(),
                    border_enabled: true,
                    margin_left: Some(margin()),
                    margin_top: Some(margin()),
                    margin_right: Some(margin()),
                    margin_bottom: Some(margin()),
                }),
                layer: layer as i32,
                locked: LockedState::LsUnlocked as i32,
                parent: None,
                knockout: false,
                custom_properties: vec![],
                border_stroke: None,
            }),
            column_span: 1,
            row_span: 1,
            custom_properties: vec![],
        })
        .collect();

    Ok(Table {
        id: None,
        column_count: spec.column_count,
        column_widths: spec.column_widths_nm.to_vec(),
        row_heights: spec.row_heights_nm.to_vec(),
        layer: layer as i32,
        locked: LockedState::LsUnlocked as i32,
        cells,
        external_border: TableStrokeMode::TsmEnabled as i32,
        header_separator: TableStrokeMode::TsmEnabled as i32,
        border_stroke: Some(stroke()),
        row_separators: TableStrokeMode::TsmEnabled as i32,
        column_separators: TableStrokeMode::TsmEnabled as i32,
        separators_stroke: Some(stroke()),
        parent: None,
        custom_properties: vec![],
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kiapi::common::types::graphic_shape::Geometry;

    /// #84: 2⁻⁷ mm and 1 + 2⁻⁷ mm are exact in binary, and so are their
    /// products, 7812.5 and 1007812.5 nm. Exactly half-way rounds away from
    /// zero; one ulp either side rounds to the nearer nanometre; a negative
    /// input mirrors its positive one.
    #[test]
    fn mm_to_nm_rounds_half_a_nanometre_away_from_zero_for_both_signs() {
        const SMALL: f64 = 0.0078125;
        const LARGE: f64 = 1.0078125;
        for (mm, nm) in [
            (SMALL.next_down(), 7812),
            (SMALL, 7813),
            (SMALL.next_up(), 7813),
            (-SMALL.next_down(), -7812),
            (-SMALL, -7813),
            (-SMALL.next_up(), -7813),
            (LARGE.next_down(), 1_007_812),
            (LARGE, 1_007_813),
            (LARGE.next_up(), 1_007_813),
            (-LARGE.next_down(), -1_007_812),
            (-LARGE, -1_007_813),
            (-LARGE.next_up(), -1_007_813),
        ] {
            assert_eq!(mm_to_nm(mm), nm, "{mm:e} mm");
        }
    }

    /// #84, #238: decimals that binary cannot hold exactly land on the
    /// nanometre they name, for both signs, and so does a value KiCad
    /// reported back. The exact values are controls the change must leave
    /// alone.
    #[test]
    fn mm_to_nm_lands_inexact_decimals_on_the_nanometre_they_name() {
        for (mm, nm) in [
            // 4099999.9999999995, 122299999.99999999, 1024999.9999999999,
            // 7592499.999999999 and 264649999.99999997 nm as products.
            (4.1, 4_100_000),
            (128.2 - 5.9, 122_300_000),
            (1.025, 1_025_000),
            (6.68 + 0.9125, 7_592_500),
            (264.65, 264_650_000),
            // Exact as products.
            (0.0, 0),
            (0.000_001, 1),
            (0.9125, 912_500),
            (1.0, 1_000_000),
            (122.3, 122_300_000),
            (146.268, 146_268_000),
        ] {
            assert_eq!(mm_to_nm(mm), nm, "{mm} mm");
            assert_eq!(mm_to_nm(-mm), -nm, "-{mm} mm");
            assert_eq!(mm_to_nm(nm_to_mm(nm)), nm, "{nm} nm read back");
        }
    }

    /// What the doc comment promises for input no board can hold: the cast
    /// saturates and NaN becomes 0. Callers that must refuse such input
    /// check before converting; this conversion decides nothing.
    #[test]
    fn mm_to_nm_saturates_beyond_i64_and_maps_nan_to_zero() {
        assert_eq!(mm_to_nm(f64::NAN), 0);
        assert_eq!(mm_to_nm(f64::INFINITY), i64::MAX);
        assert_eq!(mm_to_nm(f64::NEG_INFINITY), i64::MIN);
        assert_eq!(mm_to_nm(1e300), i64::MAX);
        assert_eq!(mm_to_nm(-1e300), i64::MIN);
    }

    /// A shape built without a style asks for KiCad's `default`, not the
    /// proto's `SLS_UNKNOWN` (#970).
    #[test]
    fn shapes_default_to_kicads_default_line_style() {
        let shape = board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0);
        let stroke = shape.shape.unwrap().attributes.unwrap().stroke.unwrap();
        assert_eq!(
            stroke.style(),
            kiapi::common::types::StrokeLineStyle::SlsDefault
        );
    }

    /// `layer_name` is the exact inverse of `layer_from_name` over every
    /// representable layer — computed runs included. The forward map was
    /// widened for #237; a reverse map that lags it turns real layers into
    /// "Unknown" in pad and track responses.
    #[test]
    fn layer_name_round_trips_every_representable_layer() {
        use kiapi::board::types::BoardLayer;
        let mut named = 0;
        for value in 0..=200 {
            let Ok(layer) = BoardLayer::try_from(value) else {
                continue;
            };
            if layer == BoardLayer::BlUndefined {
                assert_eq!(layer_name(layer), None, "BL_UNDEFINED has no name");
                continue;
            }
            if let Some(name) = layer_name(layer) {
                named += 1;
                assert_eq!(
                    layer_from_name(name),
                    layer,
                    "'{name}' must map back to {layer:?}"
                );
            }
        }
        // 2 outer + 30 inner copper, 45 user, and the 19 named non-copper
        // layers the forward map lists.
        assert_eq!(named, 96, "every representable layer carries a name");

        for (name, expected) in [
            ("In3.Cu", true),
            ("In30.Cu", true),
            ("User.9", true),
            ("User.10", true),
            ("User.45", true),
            ("Rescue", true),
        ] {
            let layer = layer_from_name(name);
            assert_eq!(
                layer_name(layer) == Some(name),
                expected,
                "spot check {name} -> {layer:?}"
            );
        }
    }

    /// The builder is the only thing standing between an `add_zone` request
    /// and the board, so every user-visible choice is asserted here: the mock
    /// server echoes requests back rather than running KiCad's parser, so no
    /// transport test can check a zone's contents for us.
    #[test]
    fn build_zone_carries_layer_net_outline_and_the_caller_s_choices() {
        use kiapi::board::types::{IslandRemovalMode, ZoneConnectionStyle, ZoneFillMode, ZoneType};

        let points = [(1.0, 2.0), (11.0, 2.0), (11.0, 7.5)];
        let zone = build_zone(
            &ZoneSpec {
                layer: "In1.Cu",
                net_name: "GND",
                points: &points,
                clearance_mm: 0.3,
                min_thickness_mm: 0.25,
                name: "ground pour",
                priority: 2,
                connection: ZoneConnectionStyle::ZcsPthThermal,
                thermal_gap_mm: 0.3,
                thermal_spoke_width_mm: 0.4,
                island_mode: IslandRemovalMode::IrmArea,
                min_island_area_mm2: 0.1234567,
            },
            7,
        );

        assert_eq!(zone.r#type, ZoneType::ZtCopper as i32);
        assert_eq!(
            zone.layers,
            vec![kiapi::board::types::BoardLayer::BlIn1Cu as i32]
        );
        assert_eq!(zone.name, "ground pour");
        assert_eq!(zone.priority, 2);
        assert!(zone.id.is_none(), "KiCAD assigns the id");

        // mm → nm, and the loop is closed for the caller.
        let outline = zone.outline.expect("outline");
        assert_eq!(outline.polygons.len(), 1);
        let line = outline.polygons[0].outline.clone().expect("polyline");
        assert!(line.closed);
        let coords: Vec<(i64, i64)> = line
            .nodes
            .iter()
            .map(
                |node| match node.geometry.as_ref().expect("node geometry") {
                    kiapi::common::types::poly_line_node::Geometry::Point(p) => (p.x_nm, p.y_nm),
                    other => panic!("expected a point node, got {other:?}"),
                },
            )
            .collect();
        assert_eq!(
            coords,
            vec![
                (1_000_000, 2_000_000),
                (11_000_000, 2_000_000),
                (11_000_000, 7_500_000)
            ]
        );

        let settings = match zone.settings.expect("settings") {
            kiapi::board::types::zone::Settings::CopperSettings(s) => s,
            other => panic!("a copper zone must carry CopperZoneSettings, got {other:?}"),
        };
        let net = settings.net.expect("net");
        assert_eq!(net.name, "GND");
        assert_eq!(net.code.expect("net code").value, 7);
        assert_eq!(settings.clearance.expect("clearance").value_nm, 300_000);
        assert_eq!(
            settings.min_thickness.expect("min thickness").value_nm,
            250_000
        );
        let connection = settings.connection.expect("connection");
        assert_eq!(
            connection.zone_connection,
            ZoneConnectionStyle::ZcsPthThermal as i32
        );
        let spokes = connection.thermal_spokes.expect("thermal spokes");
        assert_eq!(spokes.gap.expect("thermal gap").value_nm, 300_000);
        assert_eq!(spokes.width.expect("spoke width").value_nm, 400_000);
        assert_eq!(settings.fill_mode, ZoneFillMode::ZfmSolid as i32);
        assert_eq!(settings.island_mode, IslandRemovalMode::IrmArea as i32);
        // nm², at the 10⁻⁶ mm² a board file keeps.
        assert_eq!(settings.min_island_area, 123_457_000_000);
    }

    /// A zone must go over the wire unfilled: the fill polygons are KiCad's to
    /// compute against the design rules, which is why `add_zone` follows the
    /// create with a RefillZones. Sending our own would be a fill that honours
    /// no clearance KiCad knows about.
    #[test]
    fn build_zone_leaves_the_fill_for_kicad() {
        let zone = build_zone(
            &ZoneSpec {
                layer: "F.Cu",
                net_name: "GND",
                points: &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
                clearance_mm: 0.2,
                min_thickness_mm: 0.2,
                name: "",
                priority: 0,
                connection: kiapi::board::types::ZoneConnectionStyle::ZcsThermal,
                thermal_gap_mm: ZONE_THERMAL_RELIEF_MM,
                thermal_spoke_width_mm: ZONE_THERMAL_RELIEF_MM,
                island_mode: kiapi::board::types::IslandRemovalMode::IrmAlways,
                min_island_area_mm2: 0.0,
            },
            1,
        );
        assert!(!zone.filled);
        assert!(zone.filled_polygons.is_empty());
    }

    /// `BL_UNDEFINED` is not something KiCad rejects, it is something it
    /// crashes on (see `try_layer_from_name`), and a zone names its layer in a
    /// repeated field where a bad value is easy to miss.
    #[test]
    fn build_zone_resolves_every_copper_layer_name_it_is_given() {
        for layer in ["F.Cu", "In1.Cu", "In14.Cu", "B.Cu"] {
            let zone = build_zone(
                &ZoneSpec {
                    layer,
                    net_name: "GND",
                    points: &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
                    clearance_mm: 0.2,
                    min_thickness_mm: 0.2,
                    name: "",
                    priority: 0,
                    connection: kiapi::board::types::ZoneConnectionStyle::ZcsThermal,
                    thermal_gap_mm: ZONE_THERMAL_RELIEF_MM,
                    thermal_spoke_width_mm: ZONE_THERMAL_RELIEF_MM,
                    island_mode: kiapi::board::types::IslandRemovalMode::IrmAlways,
                    min_island_area_mm2: 0.0,
                },
                1,
            );
            assert_eq!(
                zone.layers,
                vec![try_layer_from_name(layer).expect("known layer") as i32],
                "{layer}"
            );
        }
    }

    #[test]
    fn build_rule_area_carries_layers_outline_and_keepout_flags() {
        use kiapi::board::types::{BoardLayer, ZoneBorderStyle, ZoneType};

        let points = [
            (10_000_000, 20_000_000),
            (30_000_000, 20_000_000),
            (30_000_000, 25_000_000),
            (10_000_000, 25_000_000),
        ];
        let zone = build_rule_area(&RuleAreaSpec {
            layers: &[BoardLayer::BlFCu, BoardLayer::BlIn1Cu, BoardLayer::BlBCu],
            points_nm: &points,
            name: "antenna keepout",
            keepout_tracks: true,
            keepout_vias: false,
            keepout_pads: true,
            keepout_copper_pours: true,
            keepout_footprints: false,
        });

        assert!(zone.id.is_none(), "KiCad assigns the id");
        assert_eq!(zone.r#type, ZoneType::ZtRuleArea as i32);
        assert_eq!(
            zone.layers,
            vec![
                BoardLayer::BlFCu as i32,
                BoardLayer::BlIn1Cu as i32,
                BoardLayer::BlBCu as i32,
            ]
        );
        assert_eq!(zone.name, "antenna keepout");
        assert!(!zone.filled);
        assert!(zone.filled_polygons.is_empty());
        assert_eq!(
            zone.border.expect("border").style,
            ZoneBorderStyle::ZbsDiagonalFull as i32
        );

        let line = zone
            .outline
            .expect("outline")
            .polygons
            .into_iter()
            .next()
            .expect("polygon")
            .outline
            .expect("polyline");
        assert!(line.closed);
        let coords: Vec<(i64, i64)> = line
            .nodes
            .into_iter()
            .map(|node| match node.geometry.expect("node geometry") {
                kiapi::common::types::poly_line_node::Geometry::Point(p) => (p.x_nm, p.y_nm),
                other => panic!("expected point node, got {other:?}"),
            })
            .collect();
        assert_eq!(coords, points);

        let settings = match zone.settings.expect("settings") {
            kiapi::board::types::zone::Settings::RuleAreaSettings(s) => s,
            other => panic!("rule area must carry RuleAreaSettings, got {other:?}"),
        };
        assert!(settings.keepout_tracks);
        assert!(!settings.keepout_vias);
        assert!(settings.keepout_pads);
        assert!(settings.keepout_copper);
        assert!(!settings.keepout_footprints);
        assert!(!settings.placement_enabled);
    }

    /// `any_is` compares the whole message name, not a suffix of the URL.
    ///
    /// A suffix test accepts anything whose qualified name merely *ends* the
    /// same way — a different package with the same tail decodes as something
    /// else entirely. Being exact costs nothing and removes the question.
    #[test]
    fn any_is_matches_the_whole_type_name_not_a_suffix() {
        let pad = prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.Pad".to_string(),
            value: Vec::new(),
        };
        assert!(any_is(&pad, "kiapi.board.types.Pad"));
        assert!(!any_is(&pad, "kiapi.board.types.BoardGraphicShape"));
        assert_eq!(any_type_name(&pad), "kiapi.board.types.Pad");

        let other_package = prost_types::Any {
            type_url: "type.googleapis.com/vendorx.kiapi.board.types.Pad".to_string(),
            value: Vec::new(),
        };
        assert!(
            !any_is(&other_package, "kiapi.board.types.Pad"),
            "a different package that ends in the same name is not the same message"
        );

        // A bare name with no domain prefix still resolves.
        let bare = prost_types::Any {
            type_url: "kiapi.board.types.Pad".to_string(),
            value: Vec::new(),
        };
        assert!(any_is(&bare, "kiapi.board.types.Pad"));
    }

    #[test]
    fn field_text_reads_text_and_defaults_to_empty() {
        assert_eq!(field_text(None), "");
        let empty = kiapi::board::types::Field::default();
        assert_eq!(field_text(Some(&empty)), "");
        let no_body = kiapi::board::types::Field {
            text: Some(kiapi::board::types::BoardText::default()),
            ..Default::default()
        };
        assert_eq!(field_text(Some(&no_body)), "");
        let populated = kiapi::board::types::Field {
            text: Some(kiapi::board::types::BoardText {
                text: Some(kiapi::common::types::Text {
                    text: "R1".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(field_text(Some(&populated)), "R1");
    }

    /// Every layer a KiCAD 10 footprint may legally draw on has a `BoardLayer`.
    ///
    /// `Dwgs.User` is the one that mattered: two official library footprints
    /// (`Connector_USB:USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal`
    /// and `Connector:BJB_Pico_46.110.1001_Receptacle_Horizontal`) carry
    /// `Dwgs.User` children, this map returned `BL_UNDEFINED` for them, and
    /// KiCAD 10.0.5 faults consuming that value rather than refusing the
    /// message — taking the user's unsaved board with it (#237).
    #[test]
    fn every_footprint_drawing_layer_maps_to_a_real_board_layer() {
        use kiapi::board::types::BoardLayer;

        for (name, expected) in [
            ("Dwgs.User", BoardLayer::BlDwgsUser),
            ("Cmts.User", BoardLayer::BlCmtsUser),
            ("Eco1.User", BoardLayer::BlEco1User),
            ("Eco2.User", BoardLayer::BlEco2User),
            ("F.Adhes", BoardLayer::BlFAdhes),
            ("B.Adhes", BoardLayer::BlBAdhes),
            ("Margin", BoardLayer::BlMargin),
            ("Rescue", BoardLayer::BlRescue),
        ] {
            assert_eq!(layer_from_name(name), expected, "{name}");
        }
    }

    /// Inner copper and user layers are numbered, not enumerable by hand: a
    /// board may have up to `In30.Cu`, and `User.1`–`User.45` exist too. The
    /// enum is contiguous for both runs *except* that `BL_Rescue = 62` sits
    /// between `BL_User_9 = 61` and `BL_User_10 = 63`.
    #[test]
    fn numbered_copper_and_user_layers_step_over_the_rescue_hole() {
        use kiapi::board::types::BoardLayer;

        assert_eq!(layer_from_name("In1.Cu"), BoardLayer::BlIn1Cu);
        assert_eq!(layer_from_name("In3.Cu"), BoardLayer::BlIn3Cu);
        assert_eq!(layer_from_name("In30.Cu"), BoardLayer::BlIn30Cu);
        assert_eq!(layer_from_name("User.1"), BoardLayer::BlUser1);
        assert_eq!(layer_from_name("User.9"), BoardLayer::BlUser9);
        assert_eq!(layer_from_name("User.10"), BoardLayer::BlUser10);
        assert_eq!(layer_from_name("User.45"), BoardLayer::BlUser45);

        // Out of range on either side stays unrepresentable rather than
        // wrapping onto an unrelated layer.
        for out_of_range in ["In0.Cu", "In31.Cu", "User.0", "User.46"] {
            assert_eq!(
                layer_from_name(out_of_range),
                BoardLayer::BlUndefined,
                "{out_of_range}"
            );
        }
    }

    /// A name with no `BoardLayer` is refused rather than converted to
    /// `BL_UNDEFINED`, because nothing downstream of here can tell the two
    /// apart and KiCAD does not validate the field.
    #[test]
    fn an_unrepresentable_layer_is_refused_not_silently_undefined() {
        assert!(try_layer_from_name("F.Cu").is_ok());
        assert!(try_layer_from_name("Dwgs.User").is_ok());

        let error = try_layer_from_name("Not.A.Layer").expect_err("must refuse");
        let message = format!("{error:#}");
        assert!(message.contains("Not.A.Layer"), "{message}");
    }

    #[test]
    fn build_board_table_sets_kicad_defaults_and_refuses_unknown_layer() {
        use kiapi::board::types::{BoardLayer, TableStrokeMode};
        use kiapi::common::types::{
            HorizontalAlignment, LockedState, StrokeLineStyle, VerticalAlignment,
        };

        let cells = [
            BoardTableCellSpec {
                text: "Layer Name".to_string(),
                top_left_nm: (10_000_000, 20_000_000),
                bottom_right_nm: (30_000_000, 24_000_000),
                right_aligned: false,
                header: true,
            },
            BoardTableCellSpec {
                text: "Thickness".to_string(),
                top_left_nm: (30_000_000, 20_000_000),
                bottom_right_nm: (50_000_000, 24_000_000),
                right_aligned: false,
                header: true,
            },
            BoardTableCellSpec {
                text: "F.Cu".to_string(),
                top_left_nm: (10_000_000, 24_000_000),
                bottom_right_nm: (30_000_000, 28_000_000),
                right_aligned: false,
                header: false,
            },
            BoardTableCellSpec {
                text: "0.035 mm".to_string(),
                top_left_nm: (30_000_000, 24_000_000),
                bottom_right_nm: (50_000_000, 28_000_000),
                right_aligned: true,
                header: false,
            },
        ];
        let table = build_board_table(&BoardTableSpec {
            layer: "Dwgs.User",
            column_count: 2,
            column_widths_nm: &[20_000_000, 20_000_000],
            row_heights_nm: &[4_000_000, 4_000_000],
            cells: &cells,
        })
        .expect("table builds");

        assert!(table.id.is_none());
        assert_eq!(table.layer, BoardLayer::BlDwgsUser as i32);
        assert_eq!(table.locked, LockedState::LsUnlocked as i32);
        assert_eq!(table.column_count, 2);
        assert_eq!(table.external_border, TableStrokeMode::TsmEnabled as i32);
        assert_eq!(table.header_separator, TableStrokeMode::TsmEnabled as i32);
        assert_eq!(table.row_separators, TableStrokeMode::TsmEnabled as i32);
        assert_eq!(table.column_separators, TableStrokeMode::TsmEnabled as i32);
        let border = table.border_stroke.expect("border stroke");
        assert_eq!(border.width.unwrap().value_nm, 100_000);
        assert_eq!(border.style, StrokeLineStyle::SlsDefault as i32);
        assert!(border.color.is_none());

        let header = table.cells[0].text_box.as_ref().expect("header cell");
        assert_eq!(header.layer, BoardLayer::BlDwgsUser as i32);
        assert_eq!(table.cells[0].column_span, 1);
        assert_eq!(table.cells[0].row_span, 1);
        let header_tb = header.textbox.as_ref().expect("header textbox");
        assert!(header_tb.border_enabled);
        assert_eq!(header_tb.margin_left.as_ref().unwrap().value_nm, 1_002_500);
        let header_attrs = header_tb.attributes.as_ref().expect("header attrs");
        assert_eq!(
            header_attrs.horizontal_alignment,
            HorizontalAlignment::HaLeft as i32
        );
        assert_eq!(
            header_attrs.vertical_alignment,
            VerticalAlignment::VaCenter as i32
        );
        assert_eq!(
            header_attrs.stroke_width.as_ref().unwrap().value_nm,
            300_000
        );
        assert_eq!(header_attrs.size.as_ref().unwrap().x_nm, 1_500_000);
        let header_thickness_attrs = table.cells[1]
            .text_box
            .as_ref()
            .unwrap()
            .textbox
            .as_ref()
            .unwrap()
            .attributes
            .as_ref()
            .unwrap();
        assert_eq!(
            header_thickness_attrs.horizontal_alignment,
            HorizontalAlignment::HaLeft as i32,
            "header cells stay left-aligned in KiCad"
        );

        let data = table.cells[3].text_box.as_ref().expect("data cell");
        let data_attrs = data.textbox.as_ref().unwrap().attributes.as_ref().unwrap();
        assert_eq!(
            data_attrs.horizontal_alignment,
            HorizontalAlignment::HaRight as i32
        );
        assert_eq!(data_attrs.stroke_width.as_ref().unwrap().value_nm, 200_000);

        let err = build_board_table(&BoardTableSpec {
            layer: "No.Such.Layer",
            column_count: 2,
            column_widths_nm: &[20_000_000, 20_000_000],
            row_heights_nm: &[4_000_000, 4_000_000],
            cells: &cells,
        })
        .expect_err("must refuse unknown layer");
        assert!(format!("{err:#}").contains("No.Such.Layer"));

        let err = build_board_table(&BoardTableSpec {
            layer: "Dwgs.User",
            column_count: 0,
            column_widths_nm: &[],
            row_heights_nm: &[4_000_000],
            cells: &[],
        })
        .expect_err("must refuse non-positive column_count");
        assert!(format!("{err:#}").contains("column_count"));

        let err = build_board_table(&BoardTableSpec {
            layer: "Dwgs.User",
            column_count: 2,
            column_widths_nm: &[20_000_000],
            row_heights_nm: &[4_000_000, 4_000_000],
            cells: &cells,
        })
        .expect_err("must refuse mismatched column_widths length");
        assert!(format!("{err:#}").contains("column widths"));

        let err = build_board_table(&BoardTableSpec {
            layer: "Dwgs.User",
            column_count: 2,
            column_widths_nm: &[20_000_000, 20_000_000],
            row_heights_nm: &[4_000_000, 4_000_000],
            cells: &cells[..3],
        })
        .expect_err("must refuse mismatched cell count");
        assert!(format!("{err:#}").contains("grid slots"));
    }

    #[test]
    fn track_arc_carries_route_geometry_layer_width_and_net() {
        let arc = build_track_arc("GND", 3, "B.Cu", 0.25, 10.0, 20.0, 11.0, 21.0, 12.0, 20.0);
        assert_eq!(arc.start.unwrap().x_nm, 10_000_000);
        assert_eq!(arc.mid.unwrap().y_nm, 21_000_000);
        assert_eq!(arc.end.unwrap().x_nm, 12_000_000);
        assert_eq!(arc.width.unwrap().value_nm, 250_000);
        assert_eq!(arc.layer, kiapi::board::types::BoardLayer::BlBCu as i32);
        assert_eq!(arc.net.unwrap().name, "GND");
    }

    #[test]
    fn segment_populates_start_end_and_layer() {
        let s = board_segment("Edge.Cuts", 0.05, 1.0, 2.0, 3.0, 4.0);
        assert_eq!(s.layer, kiapi::board::types::BoardLayer::BlEdgeCuts as i32);
        let shape = s.shape.expect("shape");
        match shape.geometry.expect("geometry") {
            Geometry::Segment(g) => {
                assert_eq!(g.start.unwrap().x_nm, 1_000_000);
                assert_eq!(g.start.unwrap().y_nm, 2_000_000);
                assert_eq!(g.end.unwrap().x_nm, 3_000_000);
                assert_eq!(g.end.unwrap().y_nm, 4_000_000);
            }
            _ => panic!("expected Segment geometry"),
        }
        let a = shape.attributes.expect("attrs");
        assert_eq!(a.stroke.unwrap().width.unwrap().value_nm, 50_000);
        assert_eq!(
            a.fill.unwrap().fill_type,
            kiapi::common::types::GraphicFillType::GftUnfilled as i32
        );
    }

    #[test]
    fn rectangle_variant_and_filled_flag() {
        let s = board_rectangle("F.SilkS", 0.1, 0.0, 0.0, 10.0, 5.0, true);
        assert_eq!(s.layer, kiapi::board::types::BoardLayer::BlFSilkS as i32);
        let shape = s.shape.expect("shape");
        assert!(matches!(shape.geometry, Some(Geometry::Rectangle(_))));
        assert_eq!(
            shape.attributes.unwrap().fill.unwrap().fill_type,
            kiapi::common::types::GraphicFillType::GftFilled as i32
        );
    }

    #[test]
    fn circle_radius_point_is_center_plus_radius() {
        let s = board_circle("F.SilkS", 0.1, 5.0, 5.0, 2.5, false);
        match s.shape.unwrap().geometry.unwrap() {
            Geometry::Circle(c) => {
                assert_eq!(c.center.unwrap().x_nm, 5_000_000);
                assert_eq!(c.radius_point.unwrap().x_nm, 7_500_000);
                assert_eq!(c.radius_point.unwrap().y_nm, 5_000_000);
            }
            _ => panic!("expected Circle geometry"),
        }
    }

    #[test]
    fn arc_start_mid_end_populated() {
        let s = board_arc("F.SilkS", 0.1, 0.0, 0.0, 1.0, 1.0, 2.0, 0.0);
        match s.shape.unwrap().geometry.unwrap() {
            Geometry::Arc(a) => {
                assert_eq!(a.start.unwrap().x_nm, 0);
                assert_eq!(a.mid.unwrap().x_nm, 1_000_000);
                assert_eq!(a.end.unwrap().x_nm, 2_000_000);
            }
            _ => panic!("expected Arc geometry"),
        }
    }

    #[test]
    fn text_carries_position_size_layer_and_rotation() {
        let t = board_text("F.SilkS", "hi", 12.0, 34.0, 1.5, 90.0, false);
        assert_eq!(t.layer, kiapi::board::types::BoardLayer::BlFSilkS as i32);
        let text = t.text.expect("text");
        assert_eq!(text.text, "hi");
        assert_eq!(text.position.unwrap().x_nm, 12_000_000);
        let attrs = text.attributes.expect("attrs");
        assert_eq!(attrs.size.unwrap().x_nm, 1_500_000);
        assert!((attrs.stroke_width.unwrap().value_nm - 225_000).abs() <= 1);
        assert_eq!(attrs.angle.unwrap().value_degrees, 90.0);
        assert!(!attrs.mirrored);

        let explicit =
            board_text_with_stroke_width("F.Fab", "${REFERENCE}", 0.0, 0.0, 0.8, 0.11, 0.0, false);
        assert_eq!(
            explicit
                .text
                .unwrap()
                .attributes
                .unwrap()
                .stroke_width
                .unwrap()
                .value_nm,
            110_000
        );

        let styled = board_text_with_style(
            "B.SilkS",
            "REV B",
            10.0,
            20.0,
            1.5,
            90.0,
            BoardTextStyle {
                stroke_width_mm: 0.25,
                mirror: true,
                bold: true,
                italic: true,
            },
        );
        let styled_attrs = styled.text.unwrap().attributes.unwrap();
        assert_eq!(styled_attrs.size.unwrap().x_nm, 1_500_000);
        assert_eq!(styled_attrs.stroke_width.unwrap().value_nm, 250_000);
        assert!(styled_attrs.mirrored);
        assert!(styled_attrs.bold);
        assert!(styled_attrs.italic);
    }

    #[test]
    fn polygon_builds_one_polygon_with_holes_per_outline() {
        let outlines = vec![
            vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0)],
            vec![(5.0, 5.0), (6.0, 5.0), (6.0, 6.0)],
        ];
        let s = board_polygon("F.SilkS", 0.0, true, &outlines);
        assert_eq!(s.layer, kiapi::board::types::BoardLayer::BlFSilkS as i32);
        let shape = s.shape.expect("shape");
        assert_eq!(
            shape.attributes.unwrap().fill.unwrap().fill_type,
            kiapi::common::types::GraphicFillType::GftFilled as i32
        );
        match shape.geometry.expect("geometry") {
            Geometry::Polygon(poly_set) => {
                assert_eq!(poly_set.polygons.len(), 2);
                let first = &poly_set.polygons[0];
                assert!(first.holes.is_empty());
                let outline = first.outline.as_ref().expect("outline");
                assert!(outline.closed);
                assert_eq!(outline.nodes.len(), 3);
            }
            _ => panic!("expected Polygon geometry"),
        }
    }

    /// #949: an outline whose last point repeats its first goes out open
    /// with every point, so KiCad keeps the point; any other stays closed.
    /// Equal is judged in nanometres, as KiCad merges points.
    #[test]
    fn polygon_repeating_its_first_point_goes_out_open_with_every_point() {
        let outline = |points: Vec<(f64, f64)>| match board_polygon("F.SilkS", 0.0, true, &[points])
            .shape
            .unwrap()
            .geometry
            .unwrap()
        {
            Geometry::Polygon(poly_set) => poly_set.polygons[0].outline.clone().unwrap(),
            _ => panic!("expected Polygon geometry"),
        };
        let repeated = outline(vec![
            (-3.18, 7.52),
            (-3.18, 8.0),
            (-3.66, 7.52),
            (-3.18, 7.52),
        ]);
        assert!(!repeated.closed);
        assert_eq!(repeated.nodes.len(), 4);
        assert_eq!(repeated.nodes.first(), repeated.nodes.last());
        let within_a_nanometre = outline(vec![
            (-3.18, 7.52),
            (-3.18, 8.0),
            (-3.66, 7.52),
            (-3.180_000_000_1, 7.52),
        ]);
        assert!(!within_a_nanometre.closed);
        assert_eq!(within_a_nanometre.nodes.len(), 4);
        let plain = outline(vec![(-3.18, 7.52), (-3.18, 8.0), (-3.66, 7.52)]);
        assert!(plain.closed);
        assert_eq!(plain.nodes.len(), 3);
        let one_point = outline(vec![(1.0, 2.0)]);
        assert!(one_point.closed);
    }

    /// #949: a footprint holds an open polygon when one of its graphics, or
    /// a custom pad's primitive, repeats its first point; KiCad's parity
    /// check compares both the same way.
    #[test]
    fn a_footprint_holds_an_open_polygon_in_its_graphics_or_its_pad_primitives() {
        let repeated = vec![(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.0)];
        let plain = vec![(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)];
        let graphic = |points: &Vec<(f64, f64)>| {
            pack_any(
                &board_polygon("F.SilkS", 0.12, true, std::slice::from_ref(points)),
                "kiapi.board.types.BoardGraphicShape",
            )
        };
        let pad = |points: &Vec<(f64, f64)>| {
            pack_any(
                &kiapi::board::types::Pad {
                    pad_stack: Some(kiapi::board::types::PadStack {
                        copper_layers: vec![kiapi::board::types::PadStackLayer {
                            custom_shapes: vec![board_polygon(
                                "F.Cu",
                                0.0,
                                true,
                                std::slice::from_ref(points),
                            )],
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "kiapi.board.types.Pad",
            )
        };
        let footprint = |items: Vec<prost_types::Any>| kiapi::board::types::FootprintInstance {
            definition: Some(kiapi::board::types::Footprint {
                items,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(footprint_holds_open_polygon(&footprint(vec![
            graphic(&plain),
            graphic(&repeated),
        ])));
        assert!(footprint_holds_open_polygon(&footprint(vec![
            graphic(&plain),
            pad(&repeated),
        ])));
        assert!(!footprint_holds_open_polygon(&footprint(vec![
            graphic(&plain),
            pad(&plain),
        ])));
        assert!(!footprint_holds_open_polygon(&footprint(Vec::new())));
        assert!(!footprint_holds_open_polygon(
            &kiapi::board::types::FootprintInstance::default()
        ));
    }

    /// #1326: each closed outline or hole whose last point repeats its first
    /// is marked open, with every point kept, in graphics and in custom pads'
    /// primitives; everything else is left byte for byte.
    #[test]
    fn repeated_closing_points_are_opened_and_nothing_else_changes() {
        use kiapi::common::types::{PolyLine, PolygonWithHoles};
        use prost::Message;
        let repeated = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.0)];
        let plain = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)];
        let line = |points: &[(f64, f64)], closed: bool| PolyLine {
            nodes: points
                .iter()
                .map(|&(x, y)| kiapi::common::types::PolyLineNode {
                    geometry: Some(kiapi::common::types::poly_line_node::Geometry::Point(vec2(
                        x, y,
                    ))),
                })
                .collect(),
            closed,
        };
        // As KiCad 10.0.8 sends a polygon it loaded from a file: closed.
        let shape = |outline: &[(f64, f64)], hole: &[(f64, f64)]| {
            board_shape(
                "F.SilkS",
                attrs(0.12, true),
                Geometry::Polygon(kiapi::common::types::PolySet {
                    polygons: vec![PolygonWithHoles {
                        outline: Some(line(outline, true)),
                        holes: vec![line(hole, true)],
                    }],
                }),
            )
        };
        let graphic = |shape: kiapi::board::types::BoardGraphicShape| {
            pack_any(&shape, "kiapi.board.types.BoardGraphicShape")
        };
        let pad = |shape: kiapi::board::types::BoardGraphicShape| {
            pack_any(
                &kiapi::board::types::Pad {
                    pad_stack: Some(kiapi::board::types::PadStack {
                        copper_layers: vec![kiapi::board::types::PadStackLayer {
                            custom_shapes: vec![shape],
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                "kiapi.board.types.Pad",
            )
        };
        let footprint = |items: Vec<prost_types::Any>| kiapi::board::types::FootprintInstance {
            definition: Some(kiapi::board::types::Footprint {
                items,
                ..Default::default()
            }),
            ..Default::default()
        };
        // An outline that ends in an arc back at its first point, and one of a
        // single point: nodes are compared whole and a single point is no
        // repeat, so both stay closed.
        let mut arc_ending = line(&plain, true);
        arc_ending.nodes.push(kiapi::common::types::PolyLineNode {
            geometry: Some(kiapi::common::types::poly_line_node::Geometry::Arc(
                kiapi::common::types::ArcStartMidEnd {
                    start: Some(vec2(0.0, 1.0)),
                    mid: Some(vec2(-0.3, 0.5)),
                    end: Some(vec2(0.0, 0.0)),
                },
            )),
        });
        let one_point = line(&plain[..1], true);
        let with_lines = |outline: PolyLine| {
            board_shape(
                "F.SilkS",
                attrs(0.12, true),
                Geometry::Polygon(kiapi::common::types::PolySet {
                    polygons: vec![PolygonWithHoles {
                        outline: Some(outline),
                        holes: vec![],
                    }],
                }),
            )
        };
        let undecodable = prost_types::Any {
            type_url: "type.googleapis.com/kiapi.board.types.BoardGraphicShape".to_string(),
            value: vec![0xff],
        };
        let untouched = vec![
            graphic(shape(&plain, &plain)),
            pad(shape(&plain, &plain)),
            graphic(board_segment("F.SilkS", 0.12, 0.0, 0.0, 1.0, 0.0)),
            graphic(with_lines(arc_ending)),
            graphic(with_lines(one_point)),
            undecodable,
        ];
        let mut fp = footprint(
            [
                graphic(shape(&repeated, &plain)),
                graphic(shape(&plain, &repeated)),
                pad(shape(&repeated, &repeated)),
            ]
            .into_iter()
            .chain(untouched.clone())
            .collect(),
        );

        assert!(open_repeated_closing_points(&mut fp));

        let items = &fp.definition.as_ref().unwrap().items;
        let polygon = |shape: &kiapi::board::types::BoardGraphicShape| match shape
            .shape
            .as_ref()
            .and_then(|shape| shape.geometry.clone())
        {
            Some(Geometry::Polygon(set)) => set.polygons[0].clone(),
            other => panic!("expected a polygon, got {other:?}"),
        };
        let graphic_at = |index: usize| {
            polygon(
                &kiapi::board::types::BoardGraphicShape::decode(items[index].value.as_slice())
                    .unwrap(),
            )
        };
        assert_eq!(
            graphic_at(0),
            PolygonWithHoles {
                outline: Some(line(&repeated, false)),
                holes: vec![line(&plain, true)],
            }
        );
        assert_eq!(
            graphic_at(1),
            PolygonWithHoles {
                outline: Some(line(&plain, true)),
                holes: vec![line(&repeated, false)],
            }
        );
        let held_pad = kiapi::board::types::Pad::decode(items[2].value.as_slice()).unwrap();
        assert_eq!(
            polygon(&held_pad.pad_stack.unwrap().copper_layers[0].custom_shapes[0]),
            PolygonWithHoles {
                outline: Some(line(&repeated, false)),
                holes: vec![line(&repeated, false)],
            }
        );
        assert_eq!(items[3..], untouched[..]);

        // Already open: a second pass changes nothing.
        let opened = fp.clone();
        assert!(!open_repeated_closing_points(&mut fp));
        assert_eq!(fp, opened);
        let mut plain_only = footprint(untouched.clone());
        assert!(!open_repeated_closing_points(&mut plain_only));
        assert_eq!(plain_only, footprint(untouched));
        assert!(!open_repeated_closing_points(
            &mut kiapi::board::types::FootprintInstance::default()
        ));
    }

    /// #1326: a footprint KiCad sent with a closed outline that repeats its
    /// first point is not held open, but it is sent open.
    #[test]
    fn a_closed_repeated_closing_point_is_sent_open() {
        let mut shape = board_polygon(
            "F.SilkS",
            0.12,
            true,
            &[vec![(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (0.0, 0.0)]],
        );
        let footprint = |shape: &kiapi::board::types::BoardGraphicShape| {
            kiapi::board::types::FootprintInstance {
                definition: Some(kiapi::board::types::Footprint {
                    items: vec![pack_any(shape, "kiapi.board.types.BoardGraphicShape")],
                    ..Default::default()
                }),
                ..Default::default()
            }
        };
        assert!(footprint_sends_open_polygon(&footprint(&shape)));
        if let Some(Geometry::Polygon(set)) = shape.shape.as_mut().and_then(|s| s.geometry.as_mut())
        {
            set.polygons[0].outline.as_mut().unwrap().closed = true;
        }
        assert!(!footprint_holds_open_polygon(&footprint(&shape)));
        assert!(footprint_sends_open_polygon(&footprint(&shape)));
        let plain = board_polygon(
            "F.SilkS",
            0.12,
            true,
            &[vec![(0.0, 0.0), (1.0, 0.0), (0.0, 1.0)]],
        );
        assert!(!footprint_sends_open_polygon(&footprint(&plain)));
    }

    #[test]
    fn polygon_nodes_carry_point_coordinates_in_nanometers() {
        let outlines = vec![vec![(1.0, 2.0)]];
        let s = board_polygon("F.Cu", 0.0, false, &outlines);
        match s.shape.unwrap().geometry.unwrap() {
            Geometry::Polygon(poly_set) => {
                let node = &poly_set.polygons[0].outline.as_ref().unwrap().nodes[0];
                match node.geometry.as_ref().expect("node geometry") {
                    kiapi::common::types::poly_line_node::Geometry::Point(p) => {
                        assert_eq!(p.x_nm, 1_000_000);
                        assert_eq!(p.y_nm, 2_000_000);
                    }
                    _ => panic!("expected Point node"),
                }
            }
            _ => panic!("expected Polygon geometry"),
        }
    }

    #[test]
    fn polygon_empty_outlines_produces_empty_polyset() {
        let s = board_polygon("F.SilkS", 0.0, true, &[]);
        match s.shape.unwrap().geometry.unwrap() {
            Geometry::Polygon(poly_set) => assert!(poly_set.polygons.is_empty()),
            _ => panic!("expected Polygon geometry"),
        }
    }

    #[test]
    fn via_is_a_through_via_with_position_drill_size_and_net() {
        use kiapi::board::types::{BoardLayer, PadStackShape, PadStackType, ViaType};

        let v = build_via("VCC_BATT", 7, 146.268, 89.194, 0.2, 0.45);

        // Position, in nanometers.
        let pos = v.position.expect("position");
        assert_eq!(pos.x_nm, 146_268_000);
        assert_eq!(pos.y_nm, 89_194_000);

        // Net carried through.
        let net = v.net.expect("net");
        assert_eq!(net.name, "VCC_BATT");
        assert_eq!(net.code.unwrap().value, 7);

        // Through via (F.Cu → B.Cu), normal pad stack.
        assert_eq!(v.r#type, ViaType::VtThrough as i32);
        let ps = v.pad_stack.expect("pad_stack");
        assert_eq!(ps.r#type, PadStackType::PstNormal as i32);
        assert_eq!(
            ps.layers,
            vec![BoardLayer::BlFCu as i32, BoardLayer::BlBCu as i32]
        );

        // The drill's start/end layers are what make it a through via.
        let drill = ps.drill.expect("drill");
        assert_eq!(drill.start_layer, BoardLayer::BlFCu as i32);
        assert_eq!(drill.end_layer, BoardLayer::BlBCu as i32);
        assert_eq!(drill.diameter.unwrap().x_nm, 200_000);
        assert_eq!(
            drill.shape,
            kiapi::board::types::DrillShape::DsCircle as i32,
            "leaving the drill shape at the proto default (DS_UNKNOWN) is what \
             the working footprint-pad path avoids"
        );

        // Exactly one copper entry — see assert_normal_padstack_is_unpackable.
        assert_eq!(ps.copper_layers.len(), 1);
        assert_eq!(ps.copper_layers[0].shape, PadStackShape::PssCircle as i32);
        assert_eq!(ps.copper_layers[0].size.unwrap().x_nm, 450_000);

        assert_normal_padstack_is_unpackable(&ps, "build_via");
    }

    /// KiCad's own rule, enforceable without a running KiCAD.
    ///
    /// `PADSTACK::unpackCopperLayer` bails when `m_mode == MODE::NORMAL` and
    /// the entry's layer is not `ALL_LAYERS` (`== F_Cu`), which fails the
    /// enclosing `PCB_VIA::Deserialize` / `PAD::Deserialize` and comes back as
    /// `AS_BAD_REQUEST "could not unpack …"`. Sending F.Cu *and* B.Cu entries
    /// is what broke `add_via` in v0.2.1 (#117); the through span belongs to
    /// the drill, not to the copper list.
    ///
    /// Anything constructing a PST_NORMAL padstack should assert this — the
    /// mock server echoes requests back rather than running KiCad's parser, so
    /// no transport test can catch a malformed padstack for us.
    pub(crate) fn assert_normal_padstack_is_unpackable(
        ps: &kiapi::board::types::PadStack,
        what: &str,
    ) {
        use kiapi::board::types::{BoardLayer, PadStackType};

        if ps.r#type != PadStackType::PstNormal as i32 {
            return;
        }
        assert_eq!(
            ps.copper_layers.len(),
            1,
            "{what}: a PST_NORMAL padstack must carry exactly one copper layer, \
             got {} — KiCad rejects the whole message",
            ps.copper_layers.len()
        );
        assert_eq!(
            ps.copper_layers[0].layer,
            BoardLayer::BlFCu as i32,
            "{what}: the single copper entry of a PST_NORMAL padstack must be \
             keyed to F_Cu (KiCad's ALL_LAYERS sentinel)"
        );
    }
}
