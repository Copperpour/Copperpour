use super::library_footprint::{LibraryFootprint, ReplacementFootprint};
use super::normalize::{
    normalized_field_for_compare, normalized_items, pads_as_saved, planned_changed_domains,
};
use super::plan::{ChangedDomain, PreservedState};
use crate::tools::library_footprint::{
    PadZoneSettings, apply_pad_margins, apply_reference_points, apply_rule_areas, fab_property,
    on_board,
};
use anyhow::{Context, Result, bail};
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::transform::{FootprintZoneFrame, within_a_turn};
use copperpour_sexp::layers::{CopperStack, flip_layer};
use prost::Message;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug)]
pub(super) struct PreparedUpdate {
    pub(super) item: prost_types::Any,
    pub(super) expected_pads: Option<Vec<Vec<Vec<u8>>>>,
    /// Normalized rule areas to confirm after the update, when either side
    /// has any.
    pub(super) expected_rule_areas: Option<Vec<Vec<u8>>>,
    pub(super) changed_domains: BTreeSet<ChangedDomain>,
    pub(super) verify_reloaded_graphics: bool,
    pub(super) preserved: PreservedState,
    pub(super) text_effects: Vec<FieldEffectsChange>,
    pub(super) old_nets: BTreeMap<String, kiapi::board::types::Net>,
    /// Whether `item` holds a polygon sent open (#949), so an applied
    /// refresh notes that DRC sees it only after a save and reopen.
    pub(super) sends_open_polygon: bool,
}

/// A field's text effects, in board millimetres and degrees. A `None`
/// thickness is KiCad's default, one eighth of the text height; KiCad reports
/// it over IPC as a zero stroke width.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct TextEffects {
    pub(super) position_mm: [f64; 2],
    pub(super) angle_degrees: f64,
    pub(super) size_mm: [f64; 2],
    pub(super) thickness_mm: Option<f64>,
    pub(super) bold: bool,
    pub(super) italic: bool,
    pub(super) mirrored: bool,
    pub(super) keep_upright: bool,
    pub(super) horizontal_alignment: &'static str,
    pub(super) vertical_alignment: &'static str,
}

/// Which of KiCad's Update Footprints reset options apply. Each is off by
/// default, so a refresh keeps what they cover; KiCad's update dialog
/// (`dialog_exchange_footprints.cpp`, update mode) leaves each unchecked but
/// the last:
/// - "Update/reset text sizes and styles" (every text attribute, angle
///   included) and "Update/reset text positions" apply to Reference and
///   Value.
/// - "Update/reset text content" gives Datasheet, Description and each
///   custom field the library also has the library's text.
/// - "Update/reset fabrication attributes" gives the footprint the
///   library's mounting type and BOM and position-file exclusions. DNP and
///   "not in schematic" stay with the placed footprint either way: the
///   schematic sets them.
/// - "Update/reset clearance overrides", which the dialog checks by default,
///   gives the footprint the library's own clearance, zone connection,
///   solder mask and paste margins and solder mask bridge setting
///   (`PCB_EDIT_FRAME::ExchangeFootprint`). Pads take the library's margins
///   either way, as KiCad replaces every pad.
///
/// Flattened into the plan inputs, an unset flag is left out, so a call
/// without one keeps the revision it had before the flags existed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(super) struct Resets {
    #[serde(
        rename = "reset_text_sizes_and_styles",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(super) sizes_and_styles: bool,
    #[serde(
        rename = "reset_text_positions",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(super) positions: bool,
    #[serde(
        rename = "reset_text_content",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(super) content: bool,
    #[serde(
        rename = "reset_fabrication_attributes",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(super) fabrication_attributes: bool,
    #[serde(
        rename = "reset_clearance_overrides",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(super) clearance_overrides: bool,
}

impl Resets {
    /// Whether a reset covers Reference and Value text effects.
    pub(super) fn reference_and_value(self) -> bool {
        self.sizes_and_styles || self.positions
    }
}

/// The two fields a text reset covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) enum FieldName {
    Reference,
    Value,
}

impl FieldName {
    pub(super) fn of(
        self,
        instance: &kiapi::board::types::FootprintInstance,
    ) -> Option<&kiapi::board::types::Field> {
        match self {
            Self::Reference => instance.reference_field.as_ref(),
            Self::Value => instance.value_field.as_ref(),
        }
    }
}

impl std::fmt::Display for FieldName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Reference => "Reference",
            Self::Value => "Value",
        })
    }
}

/// A Reference or Value field whose effects a text reset replaces.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(super) struct FieldEffectsChange {
    pub(super) field: FieldName,
    pub(super) before: TextEffects,
    pub(super) after: TextEffects,
}

/// `current` rebuilt from another library footprint, as KiCad's Update PCB
/// replaces a footprint (`PCB_EDIT_FRAME::ExchangeFootprint` with its
/// defaults): it keeps its KIID, position, rotation, side, lock, symbol link,
/// DNP, and each pad's net and schematic pin by pad number; everything else
/// comes from the new footprint. That includes the Reference and Value text
/// positions and styles, the attributes, the clearance and margin overrides,
/// the 3D models, and the custom properties: the old ones go, whether the old
/// library or the board gave them, and the caller sets the symbol's fields
/// again, as Update PCB does.
/// The text of Reference and Value is kept; the caller sets it from the
/// schematic.
///
/// The caller has checked that no pad carrying a net disappears; this
/// refuses such a replacement as the refresh does.
pub fn replace_footprint(
    current: &kiapi::board::types::FootprintInstance,
    library: &ReplacementFootprint,
    copper_layers: u32,
    net_codes: &BTreeMap<String, i32>,
    zone_frame: FootprintZoneFrame,
) -> Result<kiapi::board::types::FootprintInstance> {
    let library = &library.0;
    let (library_nickname, entry_name) = library
        .library_id
        .split_once(':')
        .context("footprint identifier must use Library:Footprint syntax")?;
    let stack = CopperStack::new(copper_layers)?;
    // The refresh insists on the same library id; a replacement is exactly
    // the case where it differs, so the placed footprint is relabelled first,
    // and its custom properties dropped so only the new footprint's remain.
    let mut relabelled = current.clone();
    let definition = relabelled
        .definition
        .as_mut()
        .context("board footprint has no embedded definition")?;
    definition.id = Some(kiapi::common::types::LibraryIdentifier {
        library_nickname: library_nickname.to_string(),
        entry_name: entry_name.to_string(),
    });
    definition
        .items
        .retain(|item| !item.type_url.ends_with("kiapi.board.types.Field"));
    // The library reader reads Reference and Value from the `(property …)`
    // form KiCad 8 and later write. A footprint in the older `fp_text
    // reference` / `fp_text value` form has neither, and the placed text then
    // keeps its position and style, as a refresh without a reset keeps it.
    // Update PCB resets everything else (`board_netlist_updater.cpp`
    // `replaceFootprint`): the field text and the fabrication attributes come
    // from the new footprint, DNP and "not in schematic" kept as always.
    let reference_and_value = library.reference_field.is_some() && library.value_field.is_some();
    let resets = Resets {
        sizes_and_styles: reference_and_value,
        positions: reference_and_value,
        content: true,
        fabrication_attributes: true,
        clearance_overrides: true,
    };
    let prepared = build_updated_instance(
        &relabelled,
        library,
        stack,
        net_codes,
        &BTreeSet::new(),
        resets,
        zone_frame,
    )?;
    kiapi::board::types::FootprintInstance::decode(prepared.item.value.as_slice())
        .context("typed footprint builder returned an invalid item")
}

pub(super) fn build_updated_instance(
    current: &kiapi::board::types::FootprintInstance,
    library: &LibraryFootprint,
    stack: CopperStack,
    net_codes: &BTreeMap<String, i32>,
    routed_nets: &BTreeSet<String>,
    resets: Resets,
    zone_frame: FootprintZoneFrame,
) -> Result<PreparedUpdate> {
    if current.id.as_ref().is_none_or(|id| id.value.is_empty()) {
        bail!("board footprint has no KIID");
    }
    let current_definition = current
        .definition
        .as_ref()
        .context("board footprint has no embedded definition")?;
    let current_id = current_definition
        .id
        .as_ref()
        .map(|id| format!("{}:{}", id.library_nickname, id.entry_name))
        .unwrap_or_default();
    if current_id != library.library_id {
        bail!(
            "board footprint library id '{current_id}' does not match '{}'",
            library.library_id
        );
    }

    use kiapi::board::types::{PadStackShape, UnconnectedLayerRemoval};

    let mut verify_pads = library
        .pads
        .iter()
        .any(|pad| pad.metadata != Default::default());
    let mut old_nets = BTreeMap::<String, kiapi::board::types::Net>::new();
    // The schematic pin each pad belongs to (pin function and type), which
    // Update PCB from Schematic writes and the library does not carry. KiCad's
    // own footprint exchange copies it to each new pad from the old pad it
    // pairs it with (`PCB_EDIT_FRAME::ExchangeFootprint`), pairing pads by
    // number, position and padstack (`matchItemsBySimilarity`). This builder
    // carries it by pad number alone, its rule for the net: where pads share
    // a number, the first of them speaks for every new pad with that number.
    let mut old_pins = BTreeMap::<String, kiapi::board::types::SymbolPinInfo>::new();
    let mut old_pad_custom_props =
        BTreeMap::<String, Vec<kiapi::common::types::CustomProperty>>::new();
    let mut old_pad_sim_roles = BTreeMap::<String, i32>::new();
    let has_unsupported_graphic_data = |graphic: &kiapi::board::types::BoardGraphicShape| {
        !graphic.custom_properties.is_empty()
            || graphic.pad_custom_shape_options.is_some()
            || graphic
                .shape
                .as_ref()
                .is_some_and(|shape| shape.start_ending.is_some() || shape.end_ending.is_some())
    };
    for item in &current_definition.items {
        let url = item.type_url.as_str();
        if url.ends_with("kiapi.board.types.Body3D") {
            bail!(
                "footprint '{}' holds a KiCad 11 Body3D extrusion body that library refresh \
                 cannot preserve; update it in KiCad",
                copperpour_ipc::builders::field_text(current.reference_field.as_ref())
            );
        }
        if url.ends_with("kiapi.board.types.Field") {
            let field = kiapi::board::types::Field::decode(item.value.as_slice())
                .context("board footprint contains an invalid field")?;
            if !field.custom_properties.is_empty()
                || field
                    .text
                    .as_ref()
                    .is_some_and(|text| !text.custom_properties.is_empty())
            {
                bail!(
                    "footprint '{}' holds KiCad 11 field custom properties that library refresh \
                     cannot preserve; update it in KiCad",
                    copperpour_ipc::builders::field_text(current.reference_field.as_ref())
                );
            }
            continue;
        }
        if url.ends_with("kiapi.board.types.BoardGraphicShape") {
            let graphic = kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice())
                .context("board footprint contains an invalid graphic")?;
            if has_unsupported_graphic_data(&graphic) {
                bail!(
                    "footprint '{}' holds KiCad 11 graphic data that library refresh cannot \
                     preserve; update it in KiCad",
                    copperpour_ipc::builders::field_text(current.reference_field.as_ref())
                );
            }
            continue;
        }
        if url.ends_with("kiapi.board.types.BoardText") {
            let text = kiapi::board::types::BoardText::decode(item.value.as_slice())
                .context("board footprint contains an invalid text item")?;
            if !text.custom_properties.is_empty() {
                bail!(
                    "footprint '{}' holds KiCad 11 text custom properties that library refresh \
                     cannot preserve; update it in KiCad",
                    copperpour_ipc::builders::field_text(current.reference_field.as_ref())
                );
            }
            continue;
        }
        if url.ends_with("kiapi.board.types.BoardTextBox") {
            let tb = kiapi::board::types::BoardTextBox::decode(item.value.as_slice())
                .context("board footprint contains an invalid text box")?;
            if !tb.custom_properties.is_empty() {
                bail!(
                    "footprint '{}' holds KiCad 11 text-box custom properties that library \
                     refresh cannot preserve; update it in KiCad",
                    copperpour_ipc::builders::field_text(current.reference_field.as_ref())
                );
            }
            continue;
        }
        if url.ends_with("kiapi.board.types.ReferencePoint") {
            let point = kiapi::board::types::ReferencePoint::decode(item.value.as_slice())
                .context("board footprint contains an invalid reference point")?;
            if !point.custom_properties.is_empty() {
                bail!(
                    "footprint '{}' holds KiCad 11 reference-point custom properties that library \
                     refresh cannot preserve; update it in KiCad",
                    copperpour_ipc::builders::field_text(current.reference_field.as_ref())
                );
            }
            continue;
        }
        if url.ends_with("kiapi.board.types.Zone") {
            let zone = kiapi::board::types::Zone::decode(item.value.as_slice())
                .context("board footprint contains an invalid zone")?;
            if !zone.custom_properties.is_empty() {
                bail!(
                    "footprint '{}' holds KiCad 11 zone custom properties that library refresh \
                     cannot preserve; update it in KiCad",
                    copperpour_ipc::builders::field_text(current.reference_field.as_ref())
                );
            }
            continue;
        }
        if !url.ends_with("kiapi.board.types.Pad") {
            continue;
        }
        let pad = kiapi::board::types::Pad::decode(item.value.as_slice())
            .context("board footprint contains an invalid pad")?;
        if pad.pad_stack.as_ref().is_some_and(|stack| {
            stack
                .copper_layers
                .iter()
                .flat_map(|layer| &layer.custom_shapes)
                .any(has_unsupported_graphic_data)
        }) {
            bail!(
                "footprint '{}' pad {} holds KiCad 11 custom-shape data that library refresh \
                 cannot preserve; update it in KiCad",
                copperpour_ipc::builders::field_text(current.reference_field.as_ref()),
                pad.number
            );
        }
        // Check removal as well as addition, including when other fields in
        // the same footprint triggered the rebuild.
        verify_pads |= pad.copper_clearance_override.is_some()
            || pad.pad_stack.as_ref().is_some_and(|stack| {
                stack.r#type != kiapi::board::types::PadStackType::PstNormal as i32
                    || matches!(
                        stack.unconnected_layer_removal(),
                        UnconnectedLayerRemoval::UlrRemove
                            | UnconnectedLayerRemoval::UlrRemoveExceptStartAndEnd
                    )
                    || stack.copper_layers.iter().any(|layer| {
                        layer
                            .offset
                            .is_some_and(|offset| offset != Default::default())
                            || matches!(
                                layer.shape(),
                                PadStackShape::PssChamferedrect | PadStackShape::PssTrapezoid
                            )
                    })
            });
        if let Some(pin) = pad.symbol_pin.clone() {
            old_pins.entry(pad.number.clone()).or_insert(pin);
        }
        if let Some(existing) =
            old_pad_custom_props.insert(pad.number.clone(), pad.custom_properties.clone())
            && existing != pad.custom_properties
        {
            bail!(
                "logical pad {} carries conflicting KiCad 11 custom properties",
                pad.number
            );
        }
        if let Some(existing) =
            old_pad_sim_roles.insert(pad.number.clone(), pad.sim_electrical_type)
            && existing != pad.sim_electrical_type
        {
            bail!(
                "logical pad {} carries conflicting KiCad 11 simulation roles",
                pad.number
            );
        }
        let Some(net) = pad.net.filter(|net| !net.name.is_empty()) else {
            continue;
        };
        if let Some(existing) = old_nets.insert(pad.number.clone(), net.clone())
            && existing.name != net.name
        {
            bail!(
                "logical pad {} carries multiple nets ('{}' and '{}')",
                pad.number,
                existing.name,
                net.name
            );
        }
    }
    let new_numbers = library
        .pads
        .iter()
        .map(|pad| pad.number.as_str())
        .collect::<BTreeSet<_>>();
    for (number, net) in &old_nets {
        if !new_numbers.contains(number.as_str()) {
            let routed = routed_nets.contains(&net.name);
            bail!(
                "library update removes connected pad {number} on net '{}'{}",
                net.name,
                if routed { " with routed copper" } else { "" }
            );
        }
    }
    for number in old_pad_custom_props
        .iter()
        .filter(|(_, props)| !props.is_empty())
        .map(|(number, _)| number)
        .chain(
            old_pad_sim_roles
                .iter()
                .filter(|(_, role)| **role != 0)
                .map(|(number, _)| number),
        )
        .collect::<BTreeSet<_>>()
    {
        if !new_numbers.contains(number.as_str()) {
            bail!(
                "library update removes pad {number}, which holds KiCad 11 data that cannot \
                 be preserved; update it in KiCad"
            );
        }
    }

    let position = current.position.as_ref().cloned().unwrap_or_default();
    let rotation = current
        .orientation
        .as_ref()
        .map(|angle| angle.value_degrees)
        .unwrap_or(0.0);
    let is_back = current.layer == kiapi::board::types::BoardLayer::BlBCu as i32;
    let layer = if is_back { "B.Cu" } else { "F.Cu" };
    let (pads, graphics) = if is_back {
        (
            library
                .pads
                .iter()
                .map(|pad| mirror_pad(pad, stack))
                .collect::<Result<Vec<_>>>()?,
            library
                .graphics
                .iter()
                .map(|graphic| mirror_graphic(graphic, stack))
                .collect::<Result<Vec<_>>>()?,
        )
    } else {
        for pad in &library.pads {
            for layer in &pad.layers {
                stack.checked_inner_copper_index(layer)?;
            }
        }
        for graphic in &library.graphics {
            stack.checked_inner_copper_index(graphic.layer())?;
        }
        for property in &library.properties {
            let text = property
                .text
                .as_ref()
                .with_context(|| format!("property '{}' has no board text", property.name))?;
            stack.checked_inner_copper_index(property_layer_name(&property.name, text.layer)?)?;
        }
        for point in &library.points {
            stack.checked_inner_copper_index(&point.layer)?;
        }
        (library.pads.clone(), library.graphics.clone())
    };
    let packed = copperpour_ipc::KiCadIpcClient::build_footprint_item(
        &library.library_id,
        copperpour_ipc::builders::field_text(current.reference_field.as_ref()),
        copperpour_ipc::builders::field_text(current.value_field.as_ref()),
        &pads,
        &graphics,
        &Default::default(),
        copperpour_ipc::builders::nm_to_mm(position.x_nm),
        copperpour_ipc::builders::nm_to_mm(position.y_nm),
        rotation,
        layer,
    )?;
    let built = kiapi::board::types::FootprintInstance::decode(packed.value.as_slice())
        .context("typed footprint builder returned an invalid item")?;

    let mut updated = current.clone();
    let mut definition = built
        .definition
        .context("typed footprint builder returned no definition")?;
    definition.attributes = library.definition.attributes.clone();
    definition.height = current_definition.height;
    if !resets.fabrication_attributes
        && let Some(cur_def_attrs) = current_definition.attributes.as_ref()
    {
        definition
            .attributes
            .get_or_insert_default()
            .exclude_from_simulation = cur_def_attrs.exclude_from_simulation;
    }
    // The library's groups and private layers, as KiCad's `ExchangeFootprint`
    // keeps the new footprint's and copies none from the old one.
    definition.net_ties = library.net_ties.clone();
    definition.private_layers = library.private_layers.clone();
    definition.reference_field = current_definition.reference_field.clone();
    definition.value_field = current_definition.value_field.clone();
    definition.datasheet_field = current_definition.datasheet_field.clone();
    definition.description_field = current_definition.description_field.clone();
    if resets.content {
        apply_field_value(
            &mut definition.datasheet_field,
            library.datasheet.as_deref(),
        );
        apply_field_value(
            &mut definition.description_field,
            library.description_field.as_deref(),
        );
    }
    definition.items.extend(library.models.iter().map(|model| {
        copperpour_ipc::builders::pack_any(model, "kiapi.board.types.Footprint3DModel")
    }));
    apply_reference_points(
        &mut definition,
        &library.points,
        &position,
        rotation,
        is_back.then_some(stack),
    )?;
    apply_rule_areas(
        &mut definition,
        &library.rule_areas,
        &position,
        rotation,
        Some(stack),
        is_back,
        Some(zone_frame),
    )?;
    // The builder emits the pads in the library's order.
    let mut pad_properties = library
        .pad_properties
        .iter()
        .zip(&library.pad_zones)
        .zip(&library.pad_margins);
    let board_stack = stack;
    for item in &mut definition.items {
        if item.type_url.ends_with("kiapi.board.types.Pad") {
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice())?;
            let ((property, zone), margins) = pad_properties
                .next()
                .context("typed footprint builder returned more pads than the library has")?;
            pad.fab_property = fab_property(*property) as i32;
            let stack = pad
                .pad_stack
                .as_mut()
                .context("typed footprint builder returned a pad without a pad stack")?;
            trim_to_board(stack, board_stack);
            let layer = stack
                .copper_layers
                .first()
                .context("typed footprint builder returned a pad without a copper layer")?;
            let (shape, anchor) = (layer.shape, layer.custom_anchor_shape);
            let flipped_padstack =
                is_back && stack.r#type != kiapi::board::types::PadStackType::PstNormal as i32;
            let zone = if flipped_padstack {
                PadZoneSettings::of_flipped_padstack(shape)
            } else {
                *zone
            };
            stack.zone_settings = Some(zone.zone_connection_settings(shape, anchor));
            apply_pad_margins(stack, margins);
            pad.net = old_nets
                .get(&pad.number)
                .map(|old| kiapi::board::types::Net {
                    code: net_codes
                        .get(&old.name)
                        .copied()
                        .or_else(|| old.code.as_ref().map(|code| code.value))
                        .map(|value| kiapi::board::types::NetCode { value }),
                    name: old.name.clone(),
                });
            pad.symbol_pin = old_pins.get(&pad.number).cloned();
            if let Some(props) = old_pad_custom_props.get(&pad.number) {
                pad.custom_properties = props.clone();
            }
            if let Some(&role) = old_pad_sim_roles.get(&pad.number) {
                pad.sim_electrical_type = role;
            }
            *item = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
        } else if is_back && item.type_url.ends_with("kiapi.board.types.BoardText") {
            let mut text = kiapi::board::types::BoardText::decode(item.value.as_slice())?;
            // KiCad's `PCB_TEXT::Flip` toggles the flag, so a library text
            // with `(justify mirror)` reads unmirrored on the back.
            if is_side_specific_layer(text.layer)
                && let Some(attributes) =
                    text.text.as_mut().and_then(|text| text.attributes.as_mut())
            {
                attributes.mirrored = !attributes.mirrored;
            }
            *item = copperpour_ipc::builders::pack_any(&text, "kiapi.board.types.BoardText");
        }
    }
    if pad_properties.next().is_some() {
        bail!("typed footprint builder returned fewer pads than the library has");
    }
    merge_custom_properties(
        &mut definition,
        current_definition,
        &library.properties,
        &position,
        rotation,
        is_back.then_some(stack),
        !resets.content,
    )?;
    updated.definition = Some(definition);
    if resets.content {
        apply_field_value(&mut updated.datasheet_field, library.datasheet.as_deref());
        apply_field_value(
            &mut updated.description_field,
            library.description_field.as_deref(),
        );
    }
    let mut attributes = library.attributes.clone();
    if let Some(current_attributes) = current.attributes.as_ref() {
        attributes.not_in_schematic = current_attributes.not_in_schematic;
        attributes.do_not_populate = current_attributes.do_not_populate;
        if !resets.fabrication_attributes {
            attributes.mounting_style = current_attributes.mounting_style;
            attributes.exclude_from_position_files = current_attributes.exclude_from_position_files;
            attributes.exclude_from_bill_of_materials =
                current_attributes.exclude_from_bill_of_materials;
            attributes.exclude_from_simulation = current_attributes.exclude_from_simulation;
        }
        if !resets.clearance_overrides {
            attributes.allow_soldermask_bridges = current_attributes.allow_soldermask_bridges;
        }
    }
    updated.attributes = Some(attributes);
    if resets.clearance_overrides {
        updated.overrides = Some(kiapi::board::types::FootprintDesignRuleOverrides {
            solder_mask: library.margins.mask_overrides(),
            solder_paste: library.margins.paste_overrides(),
            copper_clearance: library.copper_clearance,
            zone_connection: library
                .zone_connection
                .unwrap_or(kiapi::board::types::ZoneConnectionStyle::ZcsInherited)
                as i32,
        });
    }

    let mut text_effects = Vec::new();
    if resets.reference_and_value() {
        for (name, library_field, placed) in [
            (
                FieldName::Reference,
                &library.reference_field,
                &mut updated.reference_field,
            ),
            (
                FieldName::Value,
                &library.value_field,
                &mut updated.value_field,
            ),
        ] {
            let library_field = library_field.as_ref().with_context(|| {
                format!("library {name} field has no position, layer or effects to reset from")
            })?;
            if let Some((field, change)) = reset_field_effects(
                name,
                placed.as_ref(),
                library_field,
                &position,
                rotation,
                is_back.then_some(stack),
                resets,
            )? {
                *placed = Some(field);
                text_effects.push(change);
            }
        }
        // The definition carries the same two fields as the instance.
        let definition = updated
            .definition
            .as_mut()
            .context("updated footprint has no definition")?;
        definition.reference_field = updated.reference_field.clone();
        definition.value_field = updated.value_field.clone();
    }

    let expected_pads = if verify_pads {
        Some(pads_as_saved(&updated)?)
    } else {
        None
    };
    let expected_rule_areas = {
        let definition = updated
            .definition
            .as_ref()
            .context("updated footprint has no definition")?;
        let expected = normalized_items(definition, "Zone")?;
        let had = normalized_items(current_definition, "Zone")?;
        (!expected.is_empty() || !had.is_empty()).then_some(expected)
    };
    // The board's footprint as KiCad holds it once it has saved the board
    // and loaded it, when the library has a custom stack to compare with.
    let mut compared = current.clone();
    let custom = library
        .pads
        .iter()
        .any(|pad| pad.metadata.custom_stack.is_some());
    if custom {
        for item in compared
            .definition
            .iter_mut()
            .flat_map(|definition| definition.items.iter_mut())
        {
            if item.type_url.ends_with("kiapi.board.types.Pad") {
                let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice())?;
                if pad
                    .pad_stack
                    .as_mut()
                    .is_some_and(|pad_stack| trim_to_board(pad_stack, stack))
                {
                    *item = copperpour_ipc::builders::pack_any(&pad, "kiapi.board.types.Pad");
                }
            }
        }
    }
    let (changed_domains, verify_reloaded_graphics) =
        planned_changed_domains(&compared, &updated, zone_frame)?;
    let preserved = PreservedState::derive(current, &updated, &old_nets);
    Ok(PreparedUpdate {
        item: copperpour_ipc::builders::pack_any(&updated, "kiapi.board.types.FootprintInstance"),
        expected_pads,
        expected_rule_areas,
        changed_domains,
        verify_reloaded_graphics,
        preserved,
        text_effects,
        old_nets,
        sends_open_polygon: copperpour_ipc::builders::footprint_sends_open_polygon(&updated),
    })
}

/// The placed field with the library field's text attributes and/or
/// position, keeping its text, layer and visibility, and what that changes.
/// `None` when the field already has them.
pub(super) fn reset_field_effects(
    name: FieldName,
    placed: Option<&kiapi::board::types::Field>,
    library: &kiapi::board::types::Field,
    footprint_position: &kiapi::common::types::Vector2,
    footprint_rotation: f64,
    mirror: Option<CopperStack>,
    resets: Resets,
) -> Result<Option<(kiapi::board::types::Field, FieldEffectsChange)>> {
    let placed = placed.with_context(|| format!("placed footprint has no {name} field"))?;
    let library =
        transform_library_property(library, footprint_position, footprint_rotation, mirror)?;
    let library_text = library
        .text
        .as_ref()
        .and_then(|text| text.text.as_ref())
        .with_context(|| format!("library {name} field has no text"))?;
    let mut field = placed.clone();
    let text = field
        .text
        .as_mut()
        .and_then(|text| text.text.as_mut())
        .with_context(|| format!("placed {name} field has no text"))?;
    if resets.positions {
        text.position = library_text.position;
    }
    if resets.sizes_and_styles {
        // The deprecated per-text `visible` is visibility, which is kept.
        let visible = text
            .attributes
            .as_ref()
            .is_some_and(|attributes| attributes.visible);
        text.attributes = library_text.attributes.clone();
        if let Some(attributes) = text.attributes.as_mut() {
            attributes.visible = visible;
        }
    }
    if normalized_field_for_compare(&field) == normalized_field_for_compare(placed) {
        return Ok(None);
    }
    let change = FieldEffectsChange {
        field: name,
        before: text_effects(placed)?,
        after: text_effects(&field)?,
    };
    Ok(Some((field, change)))
}

pub(super) fn text_effects(field: &kiapi::board::types::Field) -> Result<TextEffects> {
    let text = field
        .text
        .as_ref()
        .and_then(|text| text.text.as_ref())
        .with_context(|| format!("{} field has no text", field.name))?;
    let attributes = text.attributes.clone().unwrap_or_default();
    let mm = copperpour_ipc::builders::nm_to_mm;
    let position = text.position.unwrap_or_default();
    let size = attributes.size.unwrap_or_default();
    Ok(TextEffects {
        position_mm: [mm(position.x_nm), mm(position.y_nm)],
        angle_degrees: attributes.angle.map_or(0.0, |angle| angle.value_degrees),
        size_mm: [mm(size.x_nm), mm(size.y_nm)],
        thickness_mm: attributes
            .stroke_width
            .filter(|width| width.value_nm != 0)
            .map(|width| mm(width.value_nm)),
        bold: attributes.bold,
        italic: attributes.italic,
        mirrored: attributes.mirrored,
        keep_upright: attributes.keep_upright,
        horizontal_alignment: attributes.horizontal_alignment().as_str_name(),
        vertical_alignment: attributes.vertical_alignment().as_str_name(),
    })
}

pub(super) fn apply_field_value(
    field: &mut Option<kiapi::board::types::Field>,
    value: Option<&str>,
) {
    let Some(value) = value else {
        return;
    };
    field
        .get_or_insert_with(Default::default)
        .text
        .get_or_insert_with(Default::default)
        .text
        .get_or_insert_with(Default::default)
        .text = value.to_string();
}

/// The library's custom properties, plus each placed one the library does
/// not have. With `keep_text`, a library property the placed footprint also
/// has keeps the placed text.
pub(super) fn merge_custom_properties(
    updated: &mut kiapi::board::types::Footprint,
    current: &kiapi::board::types::Footprint,
    library_properties: &[kiapi::board::types::Field],
    footprint_position: &kiapi::common::types::Vector2,
    footprint_rotation: f64,
    mirror: Option<CopperStack>,
    keep_text: bool,
) -> Result<()> {
    let library_names = library_properties
        .iter()
        .map(|field| field.name.as_str())
        .collect::<BTreeSet<_>>();
    let mut current_names = BTreeSet::new();
    let mut placed_text = BTreeMap::new();
    for item in current
        .items
        .iter()
        .filter(|item| item.type_url.ends_with("kiapi.board.types.Field"))
    {
        let field = kiapi::board::types::Field::decode(item.value.as_slice())
            .context("board footprint contains an invalid custom property")?;
        if field.name.is_empty() {
            bail!("board footprint contains a custom property without a name");
        }
        if !current_names.insert(field.name.clone()) {
            bail!(
                "board footprint contains more than one custom property named '{}'",
                field.name
            );
        }
        if !library_names.contains(field.name.as_str()) {
            // A field that exists only on the placed instance belongs to that
            // instance. Preserve its complete typed representation verbatim.
            updated.items.push(item.clone());
        } else if keep_text {
            let text = copperpour_ipc::builders::field_text(Some(&field)).to_string();
            placed_text.insert(field.name, text);
        }
    }
    for property in library_properties {
        let mut property =
            transform_library_property(property, footprint_position, footprint_rotation, mirror)?;
        if let Some(text) = placed_text.get(&property.name) {
            let mut field = Some(property);
            apply_field_value(&mut field, Some(text));
            property = field.context("a library property was lost while keeping its text")?;
        }
        updated.items.push(copperpour_ipc::builders::pack_any(
            &property,
            "kiapi.board.types.Field",
        ));
    }
    Ok(())
}

pub(super) fn property_layer_name(name: &str, layer: i32) -> Result<&'static str> {
    let layer = kiapi::board::types::BoardLayer::try_from(layer)
        .with_context(|| format!("property '{name}' has an invalid layer"))?;
    copperpour_ipc::builders::layer_name(layer)
        .with_context(|| format!("property '{name}' has an unnamed layer"))
}

pub(in crate::tools) fn transform_library_property(
    property: &kiapi::board::types::Field,
    footprint_position: &kiapi::common::types::Vector2,
    footprint_rotation: f64,
    mirror: Option<CopperStack>,
) -> Result<kiapi::board::types::Field> {
    let mut property = property.clone();
    property.id = None;
    let board_text = property
        .text
        .as_mut()
        .with_context(|| format!("property '{}' has no board text", property.name))?;
    board_text.id = None;
    let text = board_text
        .text
        .as_mut()
        .with_context(|| format!("property '{}' has no text value", property.name))?;
    let local_position = text
        .position
        .as_ref()
        .with_context(|| format!("property '{}' has no position", property.name))?;
    let local_x = copperpour_ipc::builders::nm_to_mm(local_position.x_nm);
    let mut local_y = copperpour_ipc::builders::nm_to_mm(local_position.y_nm);
    if mirror.is_some() {
        local_y = -local_y;
    }
    let (board_x, board_y) = copperpour_sexp::geometry::transform_pad(
        local_x,
        local_y,
        copperpour_ipc::builders::nm_to_mm(footprint_position.x_nm),
        copperpour_ipc::builders::nm_to_mm(footprint_position.y_nm),
        footprint_rotation,
    );
    text.position = Some(copperpour_ipc::builders::vec2(board_x, board_y));

    let attributes = text
        .attributes
        .as_mut()
        .with_context(|| format!("property '{}' has no text attributes", property.name))?;
    let local_angle = attributes
        .angle
        .as_ref()
        .map(|angle| angle.value_degrees)
        .unwrap_or(0.0);
    let local_angle = if mirror.is_some() {
        180.0 - local_angle
    } else {
        local_angle
    };
    // KiCad keeps the angle as placed and turns keep-upright text itself.
    attributes.angle = Some(kiapi::common::types::Angle {
        value_degrees: within_a_turn(local_angle + footprint_rotation),
    });
    if let Some(stack) = mirror {
        attributes.mirrored = !attributes.mirrored;
        let layer_name = property_layer_name(&property.name, board_text.layer)?;
        board_text.layer =
            copperpour_ipc::builders::try_layer_from_name(&flip_layer(layer_name, stack)?)? as i32;
    }
    Ok(property)
}

pub(crate) fn mirror_pad(
    pad: &copperpour_ipc::IpcPadDefinition,
    stack: CopperStack,
) -> Result<copperpour_ipc::IpcPadDefinition> {
    let mut mirrored = pad.clone();
    mirrored.y = -mirrored.y;
    mirrored.rotation = -mirrored.rotation;
    // PAD::Flip mirrors the same pad-local axis as the footprint position.
    mirrored.metadata.offset.y_nm = -mirrored.metadata.offset.y_nm;
    if let Some(delta) = &mut mirrored.metadata.trapezoid_delta {
        delta.y_nm = -delta.y_nm;
    }
    if let Some(corners) = &mut mirrored.metadata.chamfered_corners {
        std::mem::swap(&mut corners.top_left, &mut corners.bottom_left);
        std::mem::swap(&mut corners.top_right, &mut corners.bottom_right);
    }
    // `PAD::FlipPrimitives` mirrors a custom shape's primitives across the
    // pad's X axis (`EDA_SHAPE::flip`: an arc's ends swap).
    for primitive in mirrored
        .custom
        .iter_mut()
        .flat_map(|custom| &mut custom.primitives)
    {
        mirror_primitive(primitive);
    }
    // PAD::Flip mirrors every copper layer of a front/inner/back padstack the
    // same way, then `PADSTACK::FlipLayers` swaps the front's copper with the
    // back's, which the builder does. The pad's clearance lives on the front
    // copper and goes to the back with it, where KiCad's API does not report
    // it (`padstacks_ipc.README.md`).
    let mirror_copper = |layer: &mut kiapi::board::types::PadStackLayer| {
        if let Some(offset) = &mut layer.offset {
            offset.y_nm = -offset.y_nm;
        }
        if let Some(delta) = &mut layer.trapezoid_delta {
            delta.y_nm = -delta.y_nm;
        }
        if let Some(corners) = &mut layer.chamfered_corners {
            std::mem::swap(&mut corners.top_left, &mut corners.bottom_left);
            std::mem::swap(&mut corners.top_right, &mut corners.bottom_right);
        }
        layer.custom_shapes.iter_mut().for_each(mirror_shape);
    };
    if let Some(layers) = &mut mirrored.metadata.front_inner_back {
        mirror_copper(&mut layers.inner);
        mirror_copper(&mut layers.back);
        layers.flipped = true;
        mirrored.metadata.clearance = None;
    }
    // A custom stack's copper moves to each layer's flipped layer
    // (`PADSTACK::FlipLayers` with `BOARD::FlipLayer`), the pad's own to B_Cu
    // with its clearance, as for front/inner/back. A layer the board lacks
    // holds no copper and is left out ([`on_board`]).
    if let Some(custom) = &mut mirrored.metadata.custom_stack {
        let mut flipped = Vec::new();
        for mut layer in std::mem::take(&mut custom.layers) {
            if !on_board(&layer, stack) {
                continue;
            }
            let name = copperpour_ipc::builders::layer_name(layer.layer())
                .context("custom pad stack layer has no name")?;
            mirror_copper(&mut layer);
            layer.layer =
                copperpour_ipc::builders::layer_from_name(&flip_layer(name, stack)?) as i32;
            flipped.push(layer);
        }
        custom.layers = flipped;
        custom.flipped = true;
        mirrored.metadata.clearance = None;
    }
    mirrored.layers = mirrored
        .layers
        .iter()
        .map(|layer| flip_layer(layer, stack))
        .collect::<Result<_, _>>()?;
    Ok(mirrored)
}

/// A custom pad primitive mirrored across the pad's X axis, as
/// `EDA_SHAPE::flip` mirrors it: every point's Y negated, and an arc's start
/// and end swapped.
fn mirror_primitive(primitive: &mut copperpour_ipc::IpcPadPrimitive) {
    use copperpour_ipc::IpcPadPrimitive as Primitive;
    let mirror = |point: &mut (f64, f64)| point.1 = -point.1;
    match primitive {
        Primitive::Segment { start, end, .. } | Primitive::Rectangle { start, end, .. } => {
            mirror(start);
            mirror(end);
        }
        Primitive::Arc {
            start, mid, end, ..
        } => {
            mirror(start);
            mirror(mid);
            mirror(end);
            std::mem::swap(start, end);
        }
        Primitive::Circle { center, .. } => mirror(center),
        Primitive::Polygon { points, .. } => points.iter_mut().for_each(mirror),
    }
}

/// [`mirror_primitive`] for a primitive the reader has already built, on a
/// custom-shaped pad stack layer. The reader builds polygons from points
/// alone (`builders::pad_primitive`).
fn mirror_shape(shape: &mut kiapi::board::types::BoardGraphicShape) {
    use kiapi::common::types::graphic_shape::Geometry;
    let mirror = |point: &mut Option<kiapi::common::types::Vector2>| {
        if let Some(point) = point {
            point.y_nm = -point.y_nm;
        }
    };
    match shape
        .shape
        .as_mut()
        .and_then(|shape| shape.geometry.as_mut())
    {
        Some(Geometry::Segment(segment)) => {
            mirror(&mut segment.start);
            mirror(&mut segment.end);
        }
        Some(Geometry::Rectangle(rectangle)) => {
            mirror(&mut rectangle.top_left);
            mirror(&mut rectangle.bottom_right);
        }
        Some(Geometry::Arc(arc)) => {
            mirror(&mut arc.start);
            mirror(&mut arc.mid);
            mirror(&mut arc.end);
            std::mem::swap(&mut arc.start, &mut arc.end);
        }
        Some(Geometry::Circle(circle)) => {
            mirror(&mut circle.center);
            mirror(&mut circle.radius_point);
        }
        Some(Geometry::Polygon(polygons)) => {
            let outlines = polygons
                .polygons
                .iter_mut()
                .flat_map(|polygon| polygon.outline.iter_mut().chain(&mut polygon.holes));
            for node in outlines.flat_map(|line| &mut line.nodes) {
                if let Some(kiapi::common::types::poly_line_node::Geometry::Point(point)) =
                    &mut node.geometry
                {
                    point.y_nm = -point.y_nm;
                }
            }
        }
        _ => {}
    }
}

/// Drop the copper a custom pad stack holds for copper layers the board
/// lacks ([`on_board`]), and say whether any went. The refresh sends and
/// compares the board's alone.
fn trim_to_board(pad_stack: &mut kiapi::board::types::PadStack, stack: CopperStack) -> bool {
    if pad_stack.r#type != kiapi::board::types::PadStackType::PstCustom as i32 {
        return false;
    }
    let before = pad_stack.copper_layers.len();
    pad_stack
        .copper_layers
        .retain(|layer| on_board(layer, stack));
    pad_stack.copper_layers.len() != before
}

pub(crate) fn mirror_graphic(
    graphic: &copperpour_ipc::IpcGraphicDefinition,
    stack: CopperStack,
) -> Result<copperpour_ipc::IpcGraphicDefinition> {
    use copperpour_ipc::IpcGraphicDefinition as Graphic;

    let point = |(x, y): (f64, f64)| (x, -y);
    Ok(match graphic {
        Graphic::Line {
            start,
            end,
            layer,
            width,
            line_style,
            solder_mask,
        } => Graphic::Line {
            start: point(*start),
            end: point(*end),
            layer: flip_layer(layer, stack)?,
            width: *width,
            line_style: *line_style,
            solder_mask: *solder_mask,
        },
        Graphic::Rect {
            start,
            end,
            layer,
            width,
            line_style,
            filled,
            solder_mask,
        } => Graphic::Rect {
            start: point(*start),
            end: point(*end),
            layer: flip_layer(layer, stack)?,
            width: *width,
            line_style: *line_style,
            filled: *filled,
            solder_mask: *solder_mask,
        },
        Graphic::Circle {
            center,
            end,
            layer,
            width,
            line_style,
            filled,
            solder_mask,
        } => Graphic::Circle {
            center: point(*center),
            end: point(*end),
            layer: flip_layer(layer, stack)?,
            width: *width,
            line_style: *line_style,
            filled: *filled,
            solder_mask: *solder_mask,
        },
        Graphic::Arc {
            start,
            mid,
            end,
            layer,
            width,
            line_style,
            solder_mask,
        } => Graphic::Arc {
            start: point(*end),
            mid: point(*mid),
            end: point(*start),
            layer: flip_layer(layer, stack)?,
            width: *width,
            line_style: *line_style,
            solder_mask: *solder_mask,
        },
        Graphic::Poly {
            points,
            layer,
            width,
            line_style,
            filled,
            solder_mask,
        } => Graphic::Poly {
            points: points.iter().copied().map(point).collect(),
            layer: flip_layer(layer, stack)?,
            width: *width,
            line_style: *line_style,
            filled: *filled,
            solder_mask: *solder_mask,
        },
        Graphic::Text {
            text,
            position,
            rotation,
            layer,
            size,
            stroke_width_mm,
            keep_upright,
            style,
        } => Graphic::Text {
            text: text.clone(),
            position: point(*position),
            rotation: 180.0 - rotation,
            layer: flip_layer(layer, stack)?,
            size: *size,
            stroke_width_mm: *stroke_width_mm,
            keep_upright: *keep_upright,
            // KiCad's `PCB_TEXT::Flip` keeps the justification; the
            // mirror flag is toggled where the built text is mirrored.
            style: style.clone(),
        },
    })
}

/// KiCad's `SideSpecificMask`: every copper layer, inner ones included, plus
/// the front and back technical layers.
pub(super) fn is_side_specific_layer(layer: i32) -> bool {
    kiapi::board::types::BoardLayer::try_from(layer)
        .ok()
        .and_then(copperpour_ipc::builders::layer_name)
        .is_some_and(|name| {
            copperpour_sexp::layers::is_copper_name(name)
                || name.starts_with("F.")
                || name.starts_with("B.")
        })
}
