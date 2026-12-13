//! Field placement and zone interpretation shared by PCB sync, placement and library refresh.
use anyhow::{Context, Result};
use prost::Message;

/// Give an added footprint its library's fields (#789):
/// - Reference and Value with the library's layer, visibility, font and lock
///   (their text is the schematic's, set by `apply_footprint_fields`);
/// - Datasheet and Description where the library has them;
/// - every custom property, such as `KiLib_Generator`.
///
/// They are placed with the library refresh's own transform, so both tools
/// put a library field in the same place. The sync places on the front only.
/// Live placement (`PreparedFootprintPlacement::ipc_item`) gives its parts the
/// same fields.
pub(crate) fn apply_library_fields(
    footprint: &mut copperpour_ipc::gen::kiapi::board::types::FootprintInstance,
    fields: &crate::tools::library_footprint::LibraryProperties,
) -> Result<()> {
    let position = footprint
        .position
        .context("built footprint has no position")?;
    let rotation = footprint
        .orientation
        .as_ref()
        .map(|angle| angle.value_degrees)
        .unwrap_or(0.0);
    let place = |field: &copperpour_ipc::gen::kiapi::board::types::Field| {
        super::transform_library_property(field, &position, rotation, None)
    };
    let definition = footprint
        .definition
        .as_mut()
        .context("built footprint has no definition")?;
    if let Some(field) = &fields.reference {
        let placed = place(field)?;
        definition.reference_field = Some(placed.clone());
        footprint.reference_field = Some(placed);
    }
    if let Some(field) = &fields.value {
        let placed = place(field)?;
        definition.value_field = Some(placed.clone());
        footprint.value_field = Some(placed);
    }
    if let Some(field) = &fields.datasheet {
        let placed = place(field)?;
        definition.datasheet_field = Some(placed.clone());
        footprint.datasheet_field = Some(placed);
    }
    if let Some(field) = &fields.description {
        let placed = place(field)?;
        definition.description_field = Some(placed.clone());
        footprint.description_field = Some(placed);
    }
    for field in &fields.custom {
        definition.items.push(copperpour_ipc::builders::pack_any(
            &place(field)?,
            "kiapi.board.types.Field",
        ));
    }
    Ok(())
}

/// What a zone pours: a copper zone its own net (`Zone.copper_settings.net`,
/// empty for a zone on no net), a rule area nothing (#779). Shared with
/// `update_footprints_from_library`'s routed-net snapshot (#102).
#[derive(Debug, PartialEq)]
pub(crate) enum ZoneNet {
    Copper(copperpour_ipc::gen::kiapi::board::types::Net),
    RuleArea,
    Unreadable,
}

pub(crate) fn zone_net(bytes: &[u8]) -> ZoneNet {
    use copperpour_ipc::gen::kiapi::board::types::Zone;
    zone_net_from_settings(Zone::decode(bytes).ok().and_then(|zone| zone.settings))
}

pub(crate) fn zone_net_from_settings(
    settings: Option<copperpour_ipc::gen::kiapi::board::types::zone::Settings>,
) -> ZoneNet {
    use copperpour_ipc::gen::kiapi::board::types::zone::Settings;
    match settings {
        Some(Settings::CopperSettings(copper)) => {
            copper.net.map_or(ZoneNet::Unreadable, ZoneNet::Copper)
        }
        Some(Settings::RuleAreaSettings(_)) => ZoneNet::RuleArea,
        _ => ZoneNet::Unreadable,
    }
}
