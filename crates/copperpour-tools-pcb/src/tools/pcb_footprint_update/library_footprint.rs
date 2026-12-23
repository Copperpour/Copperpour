use crate::tools::library::PadFabricationProperty;
use crate::tools::library_footprint::{
    LibraryPoint, LibraryRuleArea, PadZoneSettings, SolderMargins, footprint_clearance,
    footprint_private_layers, footprint_zone_connection, needs_kicad_10_0_7_summary, pad_margins,
    pad_zones, points, rule_areas, validate_supported_children,
};
use anyhow::{Context, Result, bail};
use copperpour_ipc::proto::kiapi;
use std::collections::BTreeSet;

#[derive(Debug, Clone)]
pub(super) struct LibraryFootprint {
    pub(super) library_id: String,
    pub(super) definition: kiapi::board::types::Footprint,
    pub(super) attributes: kiapi::board::types::FootprintAttributes,
    pub(super) datasheet: Option<String>,
    pub(super) description_field: Option<String>,
    pub(super) reference_field: Option<kiapi::board::types::Field>,
    pub(super) value_field: Option<kiapi::board::types::Field>,
    pub(super) properties: Vec<kiapi::board::types::Field>,
    pub(super) pads: Vec<copperpour_ipc::IpcPadDefinition>,
    /// Each pad's fabrication property, in the order of `pads`.
    pub(super) pad_properties: Vec<PadFabricationProperty>,
    /// Each pad's zone connection and thermal relief clauses, in the order
    /// of `pads`.
    pub(super) pad_zones: Vec<PadZoneSettings>,
    /// Each pad's own solder mask and paste margins, in the order of `pads`.
    pub(super) pad_margins: Vec<SolderMargins>,
    /// The footprint's own solder mask and paste margins.
    pub(super) margins: SolderMargins,
    /// The footprint's own copper clearance override, `None` when inherited.
    pub(super) copper_clearance: Option<kiapi::common::types::Distance>,
    /// The footprint's own zone connection, `None` without the clause.
    pub(super) zone_connection: Option<kiapi::board::types::ZoneConnectionStyle>,
    /// The footprint's private layers, sorted as KiCad serializes `LSET`.
    pub(super) private_layers: Vec<i32>,
    pub(super) graphics: Vec<copperpour_ipc::IpcGraphicDefinition>,
    pub(super) points: Vec<LibraryPoint>,
    /// The footprint's net-tie pad groups, which a refresh takes, as KiCad's
    /// `ExchangeFootprint` keeps the new footprint's (#85).
    pub(super) net_ties: Vec<kiapi::board::types::NetTieDefinition>,
    pub(super) models: Vec<kiapi::board::types::Footprint3DModel>,
    /// The footprint's rule areas, which a refresh takes, as KiCad's
    /// `ExchangeFootprint` keeps the new footprint's zones (#1047).
    pub(super) rule_areas: Vec<LibraryRuleArea>,
}

impl LibraryFootprint {
    /// What this footprint has that KiCad's API carries only from 10.0.7
    /// (`PadFabricationProperty`, `ReferencePoint` and
    /// `BoardGraphicShape.solder_mask` are `Since: 10.0.7`), or `None` when
    /// it has none of it.
    pub(super) fn needs_kicad_10_0_7(&self) -> Option<String> {
        needs_kicad_10_0_7_summary(&self.pad_properties, &self.points, &self.graphics)
    }
}

pub(super) fn parse_library_footprint(library_id: &str, source: &str) -> Result<LibraryFootprint> {
    let (library_nickname, entry_name) = library_id
        .split_once(':')
        .filter(|(nickname, entry)| !nickname.is_empty() && !entry.is_empty())
        .context("footprint identifier must use non-empty Library:Footprint syntax")?;
    let source = &*crate::tools::footprint_text(source);
    let root = copperpour_sexp::parse_sexp(source).context("invalid footprint S-expression")?;
    if root.head() != Some("footprint") {
        bail!("library source root must be a footprint");
    }

    validate_supported_children(&root)?;
    let properties = crate::tools::library_footprint::properties(&root)?;
    let pads = crate::tools::pcb_components::extract_pad_definitions(source)?;
    let pad_nodes = root.find_all("pad");
    let pad_properties = crate::tools::library_footprint::pad_properties(&pad_nodes, pads.len())?;
    // Read from the same nodes, so there is one per pad.
    let pad_zones = pad_zones(&root, &pad_nodes)?;
    let pad_margins = pad_margins(&root, &pad_nodes)?;
    let margins = SolderMargins::of_footprint(&root)?;
    let copper_clearance = footprint_clearance(&root)?;
    let zone_connection = footprint_zone_connection(&root)?;
    let private_layers = footprint_private_layers(&root)?;
    let points = points(&root)?;
    let net_ties = crate::tools::library_footprint::net_ties(&root)?;
    // Custom properties travel as typed Field items below. Treating visible
    // properties as generic graphics as well would duplicate their text.
    let graphics =
        crate::tools::pcb_components::extract_graphic_definitions_without_properties(source)?;
    let models = crate::tools::library_footprint::models(&root)?;
    let rule_areas = rule_areas(&root)?;
    let attributes = crate::tools::library_footprint::attributes(&root)?;
    let definition = kiapi::board::types::Footprint {
        id: Some(kiapi::common::types::LibraryIdentifier {
            library_nickname: library_nickname.to_string(),
            entry_name: entry_name.to_string(),
        }),
        attributes: Some(crate::tools::library_footprint::description_and_keywords(
            &root,
        )),
        ..Default::default()
    };

    Ok(LibraryFootprint {
        library_id: library_id.to_string(),
        definition,
        attributes,
        datasheet: properties.datasheet_value,
        description_field: properties.description_value,
        reference_field: properties.reference,
        value_field: properties.value,
        properties: properties.custom,
        pads,
        pad_properties,
        pad_zones,
        pad_margins,
        margins,
        copper_clearance,
        zone_connection,
        private_layers,
        graphics,
        points,
        net_ties,
        models,
        rule_areas,
    })
}

/// A library footprint read for `update_pcb_from_schematic` to replace a
/// placed footprint with, as KiCad's Update PCB does when the schematic names
/// another footprint. It is read with the refresh's lossless checks, so a
/// footprint the refresh would refuse is refused for a replacement too.
#[derive(Debug, Clone)]
pub struct ReplacementFootprint(pub(super) LibraryFootprint);

impl ReplacementFootprint {
    pub fn parse(library_id: &str, source: &str) -> Result<Self> {
        parse_library_footprint(library_id, source).map(Self)
    }

    /// The pad numbers the footprint has.
    pub fn pad_numbers(&self) -> BTreeSet<String> {
        self.0.pads.iter().map(|pad| pad.number.clone()).collect()
    }

    /// What the footprint has that KiCad's API carries only from 10.0.7, as
    /// the refresh refuses it on an older KiCad.
    pub fn needs_kicad_10_0_7(&self) -> Option<String> {
        self.0.needs_kicad_10_0_7()
    }

    /// Whether the footprint has net-tie pad groups, which KiCad's API
    /// carries only from 10.0.1, as the refresh refuses them on an older
    /// KiCad.
    pub fn has_net_ties(&self) -> bool {
        !self.0.net_ties.is_empty()
    }
}
