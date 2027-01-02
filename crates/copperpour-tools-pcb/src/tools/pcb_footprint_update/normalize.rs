use super::plan::ChangedDomain;
use crate::tools::library_footprint::default_thermal_spoke_angle;
use anyhow::{Context, Result};
use copperpour_ipc::builders::field_text;
use copperpour_ipc::proto::kiapi;
use copperpour_ipc::transform::{FootprintZoneFrame, rotate_point, within_a_turn};
use kiapi::common::types::{Angle, PolySet, Vector2, graphic_shape::Geometry, poly_line_node};
use prost::Message;
use std::collections::BTreeSet;

pub(super) fn changed_domains(
    current: &kiapi::board::types::FootprintInstance,
    updated: &kiapi::board::types::FootprintInstance,
) -> Result<BTreeSet<ChangedDomain>> {
    compare_domains(current, updated, None).map(|(domains, _)| domains)
}

pub(super) fn planned_changed_domains(
    current: &kiapi::board::types::FootprintInstance,
    updated: &kiapi::board::types::FootprintInstance,
    zone_frame: FootprintZoneFrame,
) -> Result<(BTreeSet<ChangedDomain>, bool)> {
    let reload = off_axis_pose(updated).map(|(origin, angle)| (origin, angle, zone_frame));
    let (mut domains, graphics_match_after_reload) = compare_domains(current, updated, reload)?;
    if graphics_match_after_reload {
        domains.remove(&ChangedDomain::Graphics);
    }
    Ok((domains, graphics_match_after_reload))
}

/// Where a footprint sits and how far it is turned, off the right angles. At
/// a right angle KiCad's turns are exact.
fn off_axis_pose(footprint: &kiapi::board::types::FootprintInstance) -> Option<(Vector2, Angle)> {
    footprint
        .position
        .zip(footprint.orientation)
        .filter(|(_, angle)| angle.value_degrees.is_finite() && angle.value_degrees % 90.0 != 0.0)
}

fn compare_domains(
    current: &kiapi::board::types::FootprintInstance,
    updated: &kiapi::board::types::FootprintInstance,
    reload: Option<(Vector2, Angle, FootprintZoneFrame)>,
) -> Result<(BTreeSet<ChangedDomain>, bool)> {
    let mut changed = BTreeSet::new();
    let current_definition = current
        .definition
        .as_ref()
        .context("missing current definition")?;
    let updated_definition = updated
        .definition
        .as_ref()
        .context("missing updated definition")?;
    let updated_definition = &with_drifted_texts(current_definition, updated_definition)?;

    if !pads_as_saved(updated)?.contains(&normalized_items(current_definition, "Pad")?) {
        changed.insert(ChangedDomain::Pads);
    }
    let current_graphics = normalized_graphics(current_definition, None)?;
    let updated_graphics = normalized_graphics(updated_definition, None)?;
    let graphics_match_after_reload = if current_graphics != updated_graphics {
        changed.insert(ChangedDomain::Graphics);
        match reload {
            Some((origin, angle, _)) => {
                normalized_graphics(updated_definition, Some((origin, angle)))? == current_graphics
            }
            None => false,
        }
    } else {
        false
    };
    if normalized_items(current_definition, "Footprint3DModel")?
        != normalized_items(updated_definition, "Footprint3DModel")?
    {
        changed.insert(ChangedDomain::Models);
    }
    if current_definition.attributes != updated_definition.attributes
        || normalized_private_layers(&current_definition.private_layers)
            != normalized_private_layers(&updated_definition.private_layers)
        // KiCad serializes these fields on the placed instance and need not
        // repeat them under the definition.
        || field_text(current.datasheet_field.as_ref())
            != field_text(updated.datasheet_field.as_ref())
        || field_text(current.description_field.as_ref())
            != field_text(updated.description_field.as_ref())
        || normalized_items(current_definition, "Field")?
            != normalized_items(updated_definition, "Field")?
    {
        changed.insert(ChangedDomain::Metadata);
    }
    if library_owned_attributes(current.attributes.as_ref())
        != library_owned_attributes(updated.attributes.as_ref())
    {
        changed.insert(ChangedDomain::Attributes);
    }
    if current.reference_field != updated.reference_field
        || current.value_field != updated.value_field
    {
        changed.insert(ChangedDomain::TextEffects);
    }
    if normalized_overrides(current.overrides.as_ref())
        != normalized_overrides(updated.overrides.as_ref())
    {
        changed.insert(ChangedDomain::ClearanceOverrides);
    }
    // Compared in order, groups and pad numbers alike: KiCad's library
    // check compares each group's text in turn
    // (`drc_test_provider_library_parity.cpp`).
    if current_definition.net_ties != updated_definition.net_ties {
        changed.insert(ChangedDomain::NetTies);
    }
    let current_areas = normalized_items(current_definition, "Zone")?;
    if current_areas != normalized_items(updated_definition, "Zone")? {
        let match_after_reload = match reload {
            Some((_, angle, FootprintZoneFrame::Footprint)) => {
                reloaded_rule_areas(updated_definition, angle)? == current_areas
            }
            _ => false,
        };
        if !match_after_reload {
            changed.insert(ChangedDomain::RuleAreas);
        }
    }
    Ok((changed, graphics_match_after_reload))
}

pub(super) fn normalized_items(
    definition: &kiapi::board::types::Footprint,
    suffix: &str,
) -> Result<Vec<Vec<u8>>> {
    let mut items = definition
        .items
        .iter()
        .filter(|item| item.type_url.ends_with(suffix))
        .map(|item| {
            if suffix == "Pad" {
                let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice())?;
                pad.id = None;
                // KiCad names the footprint as each child's parent; a built
                // child has none until KiCad adds it.
                pad.parent = None;
                // KiCad's `PAD::IsLocked()` inherits its parent footprint's
                // lock, so `PAD::Serialize()` reports `LS_LOCKED` on every pad
                // of a locked footprint even though the pad itself is unlocked
                // in the board file (#1569). `FootprintInstance.locked` is
                // verified separately by `PreservedState`.
                pad.locked = kiapi::common::types::LockedState::LsUnlocked as i32;
                pad.net = None;
                pad.pad_to_die_length = None;
                pad.symbol_pin = None;
                pad.pad_to_die_delay = None;
                // KiCad before 10.0.7 doesn't send the fabrication property,
                // so a pad without one reads `PFP_UNKNOWN` there and
                // `PFP_NONE` on 10.0.7+.
                if pad.fab_property
                    == kiapi::board::types::PadFabricationProperty::PfpUnknown as i32
                {
                    pad.fab_property = kiapi::board::types::PadFabricationProperty::PfpNone as i32;
                }
                // KiCad 10.0.7+ reports these, but the library pad builder
                // doesn't read them from a .kicad_mod yet, so a built pad
                // never has them. Compare without them, as before the proto
                // sync, when Copperpour couldn't see them at all.
                pad.teardrop = None;
                pad.zone_layer_overrides.clear();
                if let Some(stack) = pad.pad_stack.as_mut() {
                    stack.layers.sort_unstable();
                    // KiCad reports a custom stack's copper in no set order
                    // (`PADSTACK::ForEachUniqueLayer`); F_Cu, whose shape
                    // gives the default spoke angle below, sorts first.
                    stack.copper_layers.sort_by_key(|layer| layer.layer);
                    if let Some(angle) = stack.angle.as_mut() {
                        angle.value_degrees = within_a_turn(angle.value_degrees);
                    }
                    // A zero-size drill is no hole, whatever layers it names:
                    // KiCad reports an SMD pad's as F.Cu to B.Cu.
                    if stack.drill.as_ref().is_some_and(|drill| {
                        drill
                            .diameter
                            .as_ref()
                            .is_none_or(|diameter| diameter.x_nm == 0 && diameter.y_nm == 0)
                    }) {
                        stack.drill = None;
                    }
                    // Rounding, chamfer and anchor settings only mean something
                    // for the shapes that use them, and KiCad saves them only
                    // there. It reports its default rounding, 0.25, on
                    // circles and rectangles too (#254).
                    for layer in &mut stack.copper_layers {
                        use kiapi::board::types::PadStackShape;
                        if !matches!(
                            layer.shape(),
                            PadStackShape::PssRoundrect | PadStackShape::PssChamferedrect
                        ) {
                            layer.corner_rounding_ratio = 0.0;
                        }
                        if layer.shape() != PadStackShape::PssChamferedrect {
                            layer.chamfer_ratio = 0.0;
                            layer.chamfered_corners = None;
                        }
                        if layer.shape() != PadStackShape::PssCustom {
                            layer.custom_anchor_shape = PadStackShape::PssUnknown as i32;
                        }
                        // A custom pad's primitives come back with the id,
                        // parent and empty net KiCad assigns; a built one has
                        // none until KiCad adds them (`custom_pads_ipc.README.md`).
                        // A primitive's layer means nothing: `PCB_SHAPE::Flip`
                        // moves it to B.Cu, a reloaded board holds F.Cu, and
                        // KiCad's library check does not compare it
                        // (`primitiveNeedsUpdate`).
                        for shape in &mut layer.custom_shapes {
                            shape.id = None;
                            shape.parent = None;
                            shape.net = None;
                            shape.layer = 0;
                            // A polygon that repeats its first point is sent
                            // open with every point and held open until the
                            // board is reloaded, then closed: the same loop.
                            // One placed before #1216 was held closed without
                            // the point, which KiCad's parity check counts as
                            // a change (`primitiveNeedsUpdate`), as for
                            // graphics (#1288).
                            if let Some(kiapi::common::types::graphic_shape::Geometry::Polygon(
                                polyset,
                            )) = shape
                                .shape
                                .as_mut()
                                .and_then(|shape| shape.geometry.as_mut())
                            {
                                normalize_polyset(polyset);
                            }
                        }
                    }
                    // KiCad holds a zone connection and a spoke angle for
                    // every pad, and reads missing settings as an inherited
                    // connection and the shape's default angle
                    // (`PADSTACK::Deserialize`). Compare them that way.
                    let (shape, anchor) = stack.copper_layers.first().map_or(
                        (
                            kiapi::board::types::PadStackShape::PssUnknown as i32,
                            kiapi::board::types::PadStackShape::PssUnknown as i32,
                        ),
                        |layer| (layer.shape, layer.custom_anchor_shape),
                    );
                    let settings = stack.zone_settings.get_or_insert_with(Default::default);
                    if settings.zone_connection
                        == kiapi::board::types::ZoneConnectionStyle::ZcsUnknown as i32
                    {
                        settings.zone_connection =
                            kiapi::board::types::ZoneConnectionStyle::ZcsInherited as i32;
                    }
                    let spokes = settings.thermal_spokes.get_or_insert_with(Default::default);
                    spokes.angle.get_or_insert(kiapi::common::types::Angle {
                        value_degrees: default_thermal_spoke_angle(shape, anchor),
                    });
                }
                Ok(pad.encode_to_vec())
            } else if suffix == "Zone" {
                let mut zone = kiapi::board::types::Zone::decode(item.value.as_slice())?;
                zone.id = None;
                // KiCad names the footprint as each child's parent.
                zone.parent = None;
                zone.layers.sort_unstable();
                // A library outline that repeats its first point is sent
                // closed, and KiCad drops the point (see `normalize_polyline`).
                // Its point count is left out of the comparison: KiCad
                // would never hold the point after a refresh, and the zone
                // would be planned again after every one.
                if let Some(outline) = zone.outline.as_mut() {
                    normalize_zone_polyset(outline);
                }
                // KiCad reports an empty fill per layer for a rule area,
                // which it never fills.
                if !zone.filled {
                    zone.filled_polygons.clear();
                }
                Ok(zone.encode_to_vec())
            } else if suffix == "Field" {
                let mut field = kiapi::board::types::Field::decode(item.value.as_slice())?;
                field.id = None;
                if let Some(text) = field.text.as_mut() {
                    text.id = None;
                    text.parent = None;
                    normalize_board_text_angle(text);
                }
                Ok(field.encode_to_vec())
            } else if suffix == "Footprint3DModel" {
                // Stock libraries hold `-0` in a model's vectors, and KiCad
                // sends it on. It is the same number as `0`, and re-encoding
                // leaves out both.
                let model = kiapi::board::types::Footprint3DModel::decode(item.value.as_slice())?;
                Ok(model.encode_to_vec())
            } else {
                Ok(item.value.clone())
            }
        })
        .collect::<Result<Vec<_>>>()?;
    items.sort();
    Ok(items)
}

/// How many of KiCad's roundings [`pads_as_saved`] follows a pad through. Each
/// moves it by 1 nm on an axis at most, and KiCad's library check allows 10 nm
/// (`EPSILON`, `drc_test_provider_library_parity.cpp`).
const PAD_ROUNDS: usize = 10;

/// The footprint's pads as [`normalized_items`] gives them, first as they are
/// and then as each further rounding by KiCad leaves them, until they stay put.
/// KiCad saves a pad's place in whole nanometres in the footprint's frame, and
/// KiCad 11 holds it so (`PAD::SetPosition`), so off the right angles a pad can
/// come back 1 nm from where it was sent. Saving and reopening a board rounds
/// once on KiCad 10 and twice on KiCad 11.
pub(super) fn pads_as_saved(
    footprint: &kiapi::board::types::FootprintInstance,
) -> Result<Vec<Vec<Vec<u8>>>> {
    let mut definition = footprint
        .definition
        .clone()
        .context("footprint has no definition")?;
    let mut saves = vec![normalized_items(&definition, "Pad")?];
    let Some((origin, angle)) = off_axis_pose(footprint) else {
        return Ok(saves);
    };
    for _ in 0..PAD_ROUNDS {
        for item in &mut definition.items {
            if !item.type_url.ends_with("Pad") {
                continue;
            }
            let mut pad = kiapi::board::types::Pad::decode(item.value.as_slice())?;
            if let Some(position) = pad.position.as_mut()
                && let Some(rounded) = reloaded_point(*position, origin, angle)
            {
                *position = rounded;
            }
            item.value = pad.encode_to_vec();
        }
        let pads = normalized_items(&definition, "Pad")?;
        if saves.last() == Some(&pads) {
            break;
        }
        saves.push(pads);
    }
    Ok(saves)
}

/// The definition's rule areas as [`normalized_items`] gives them, where KiCad
/// 11 puts them when it loads a KiCad 10 board. That file has the corners in
/// whole nanometres on the board, and KiCad 11 turns them back into the
/// footprint's frame, where it reports them.
fn reloaded_rule_areas(
    definition: &kiapi::board::types::Footprint,
    angle: Angle,
) -> Result<Vec<Vec<u8>>> {
    let back = Angle {
        value_degrees: -angle.value_degrees,
    };
    let mut definition = definition.clone();
    for item in &mut definition.items {
        if item.type_url.ends_with("Zone") {
            let mut zone = kiapi::board::types::Zone::decode(item.value.as_slice())?;
            if let Some(outline) = zone.outline.as_mut() {
                reload_polyset(outline, Vector2::default(), back);
            }
            item.value = zone.encode_to_vec();
        }
    }
    normalized_items(&definition, "Zone")
}

/// The farthest, on each axis, that KiCad 11 puts a footprint text from its
/// saved place when it loads a KiCad 10 board. It holds the text in the
/// footprint's frame and rounds it there after each step of
/// `PCB_IO_KICAD_SEXPR_PARSER::parsePCB_TEXT_effects` (11.0.0-rc1): a million
/// random placements put through that arithmetic moved by 3 nm at most. The
/// shift depends on where the footprint was at the time and stays when it is
/// moved, so it cannot be worked out from the board. Turning the footprint
/// afterwards made it 4 nm in 6 of two million, which are still planned.
const TEXT_LOAD_DRIFT_NM: u64 = 3;

/// `updated` with each text and custom field within [`TEXT_LOAD_DRIFT_NM`] of
/// the same one in `current` put at that one's position.
fn with_drifted_texts(
    current: &kiapi::board::types::Footprint,
    updated: &kiapi::board::types::Footprint,
) -> Result<kiapi::board::types::Footprint> {
    let mut placed = Vec::new();
    let mut current = current.clone();
    for item in &mut current.items {
        edit_text_position(item, |key, position| placed.push((key, *position)))?;
    }
    let mut updated = updated.clone();
    for item in &mut updated.items {
        edit_text_position(item, |key, position| {
            if let Some((_, held)) = placed.iter().find(|(held_key, held)| {
                *held_key == key
                    && held.x_nm.abs_diff(position.x_nm) <= TEXT_LOAD_DRIFT_NM
                    && held.y_nm.abs_diff(position.y_nm) <= TEXT_LOAD_DRIFT_NM
            }) {
                *position = *held;
            }
        })?;
    }
    Ok(updated)
}

/// What tells a footprint's texts apart, as several often share the origin:
/// a custom field's name, or a text's content and layer.
type TextKey = (String, Option<i32>);

/// Run `edit` on the position of a `BoardText` or `Field` item; other items
/// are left alone.
fn edit_text_position(
    item: &mut prost_types::Any,
    edit: impl FnOnce(TextKey, &mut Vector2),
) -> Result<()> {
    use kiapi::board::types::{BoardText, Field};

    if item.type_url.ends_with("BoardText") {
        let mut board_text = BoardText::decode(item.value.as_slice())?;
        let layer = board_text.layer;
        if let Some(text) = board_text.text.as_mut()
            && let Some(position) = text.position.as_mut()
        {
            edit((text.text.clone(), Some(layer)), position);
        }
        item.value = board_text.encode_to_vec();
    } else if item.type_url.ends_with("Field") {
        let mut field = Field::decode(item.value.as_slice())?;
        if let Some(text) = field.text.as_mut().and_then(|text| text.text.as_mut())
            && let Some(position) = text.position.as_mut()
        {
            edit((field.name.clone(), None), position);
        }
        item.value = field.encode_to_vec();
    }
    Ok(())
}

/// A rectangle's corners, smallest coordinates first. KiCad 11 reports a
/// footprint's upright rectangle that way however it is turned or flipped
/// (`PCB_SHAPE::rebakeFromTransform`), KiCad 10 the corners it was drawn from,
/// and KiCad's library check ignores the order (`shapeNeedsUpdate`).
fn sort_corners(rectangle: &mut kiapi::common::types::GraphicRectangleAttributes) {
    if let (Some(first), Some(last)) = (&mut rectangle.top_left, &mut rectangle.bottom_right) {
        (first.x_nm, last.x_nm) = (first.x_nm.min(last.x_nm), first.x_nm.max(last.x_nm));
        (first.y_nm, last.y_nm) = (first.y_nm.min(last.y_nm), first.y_nm.max(last.y_nm));
    }
}

/// The PCB writer saves integer points in the footprint frame. The parser
/// turns them back into board points. Each rotation rounds to nanometres.
/// Work within KiCad's native integer coordinate range on both frames.
fn reloaded_point(point: Vector2, origin: Vector2, angle: Angle) -> Option<Vector2> {
    let native = |coordinate| i32::try_from(coordinate).ok();
    let origin_x = native(origin.x_nm)?;
    let origin_y = native(origin.y_nm)?;
    let x = native(point.x_nm)?.checked_sub(origin_x)?;
    let y = native(point.y_nm)?.checked_sub(origin_y)?;
    let (x, y) = rotate_point(x.into(), y.into(), -angle.value_degrees);
    let (x, y) = rotate_point(native(x)?.into(), native(y)?.into(), angle.value_degrees);
    Some(Vector2 {
        x_nm: native(x)?.checked_add(origin_x)?.into(),
        y_nm: native(y)?.checked_add(origin_y)?.into(),
    })
}

#[cfg(test)]
#[test]
fn rotated_graphics_do_not_project_unrepresentable_points() {
    // At 37°, the C1 vector (194653, 491907) reloads 1 nm lower on Y.
    // Near the native range limit this would pull an invalid point into range.
    let origin = Vector2 {
        x_nm: 0,
        y_nm: i64::from(i32::MAX) - 491_906,
    };
    let point = Vector2 {
        x_nm: 194_653,
        y_nm: i64::from(i32::MAX) + 1,
    };
    assert_eq!(
        reloaded_point(
            point,
            origin,
            Angle {
                value_degrees: 37.0
            }
        ),
        None
    );
}

fn reload_graphic_points(geometry: &mut Geometry, origin: Vector2, angle: Angle) {
    let reload = |point: &mut Vector2| {
        if let Some(reloaded) = reloaded_point(*point, origin, angle) {
            *point = reloaded;
        }
    };
    let reload_points = |points: &mut [&mut Option<Vector2>]| {
        for point in points.iter_mut().filter_map(|point| point.as_mut()) {
            reload(point);
        }
    };
    match geometry {
        Geometry::Segment(segment) => reload_points(&mut [&mut segment.start, &mut segment.end]),
        Geometry::Circle(circle) => {
            reload_points(&mut [&mut circle.center, &mut circle.radius_point])
        }
        Geometry::Arc(arc) => reload_points(&mut [&mut arc.start, &mut arc.mid, &mut arc.end]),
        Geometry::Polygon(polyset) => reload_polyset(polyset, origin, angle),
        // The builder represents off-axis rectangles as polygons.
        Geometry::Rectangle(_)
        | Geometry::Bezier(_)
        | Geometry::Ellipse(_)
        | Geometry::EllipseArc(_) => {}
    }
}

/// The library builder emits outlines of plain vertices, without holes.
fn reload_polyset(polyset: &mut PolySet, origin: Vector2, angle: Angle) {
    for node in polyset
        .polygons
        .iter_mut()
        .filter_map(|polygon| polygon.outline.as_mut())
        .flat_map(|outline| &mut outline.nodes)
    {
        if let Some(poly_line_node::Geometry::Point(point)) = node.geometry.as_mut()
            && let Some(reloaded) = reloaded_point(*point, origin, angle)
        {
            *point = reloaded;
        }
    }
}

/// The footprint's rule areas as [`normalized_items`] gives them, without
/// any copper zone it holds.
pub fn normalized_rule_areas(definition: &kiapi::board::types::Footprint) -> Result<Vec<Vec<u8>>> {
    let mut zones = normalized_items(definition, "Zone")?;
    zones.retain(|zone| {
        kiapi::board::types::Zone::decode(zone.as_slice())
            .is_ok_and(|zone| zone.r#type == kiapi::board::types::ZoneType::ZtRuleArea as i32)
    });
    Ok(zones)
}

#[cfg(test)]
#[test]
fn only_rule_areas_are_compared() {
    use kiapi::board::types::{Footprint, Zone, ZoneType};
    let zone = |kind: ZoneType, name: &str| {
        copperpour_ipc::builders::pack_any(
            &Zone {
                r#type: kind as i32,
                name: name.to_string(),
                ..Default::default()
            },
            "kiapi.board.types.Zone",
        )
    };
    let footprint = Footprint {
        items: vec![
            zone(ZoneType::ZtCopper, "pour"),
            zone(ZoneType::ZtRuleArea, "keepout"),
        ],
        ..Default::default()
    };

    let areas = normalized_rule_areas(&footprint).unwrap();

    assert_eq!(areas.len(), 1);
    assert_eq!(Zone::decode(areas[0].as_slice()).unwrap().name, "keepout");
}

#[cfg(test)]
#[test]
fn a_rule_area_outline_kicad_closed_matches_the_one_sent() {
    use kiapi::board::types::{Footprint, Zone, ZoneType};
    use kiapi::common::types::{PolyLine, PolyLineNode, PolygonWithHoles};
    let footprint = |points: &[(f64, f64)]| Footprint {
        items: vec![copperpour_ipc::builders::pack_any(
            &Zone {
                r#type: ZoneType::ZtRuleArea as i32,
                outline: Some(PolySet {
                    polygons: vec![PolygonWithHoles {
                        outline: Some(PolyLine {
                            nodes: points
                                .iter()
                                .map(|&(x, y)| PolyLineNode {
                                    geometry: Some(poly_line_node::Geometry::Point(
                                        copperpour_ipc::builders::vec2(x, y),
                                    )),
                                })
                                .collect(),
                            closed: true,
                        }),
                        holes: Vec::new(),
                    }],
                }),
                ..Default::default()
            },
            "kiapi.board.types.Zone",
        )],
        ..Default::default()
    };
    let sent = footprint(&[(0.0, 0.0), (5.0, 0.0), (5.0, 5.0), (0.0, 0.0)]);
    let kept = footprint(&[(0.0, 0.0), (5.0, 0.0), (5.0, 5.0)]);

    assert_eq!(
        normalized_rule_areas(&sent).unwrap(),
        normalized_rule_areas(&kept).unwrap()
    );
}

fn normalized_graphics(
    definition: &kiapi::board::types::Footprint,
    reload: Option<(Vector2, Angle)>,
) -> Result<Vec<Vec<u8>>> {
    let mut graphics = definition
        .items
        .iter()
        .filter_map(|item| {
            if item.type_url.ends_with("BoardGraphicShape") {
                Some(
                    kiapi::board::types::BoardGraphicShape::decode(item.value.as_slice()).map(
                        |mut shape| {
                            shape.id = None;
                            shape.parent = None;
                            shape.net = None;
                            shape.locked = kiapi::common::types::LockedState::LsUnlocked as i32;
                            if let Some(graphic) = shape.shape.as_mut() {
                                if let (Some((origin, angle)), Some(geometry)) =
                                    (reload, graphic.geometry.as_mut())
                                {
                                    reload_graphic_points(geometry, origin, angle);
                                }
                                if let Some(stroke) = graphic
                                    .attributes
                                    .as_mut()
                                    .and_then(|attributes| attributes.stroke.as_mut())
                                {
                                    // KiCad 10.0.6 reports a `(type default)`
                                    // stroke as solid, so a read cannot tell
                                    // the two apart.
                                    if matches!(
                                        stroke.style(),
                                        kiapi::common::types::StrokeLineStyle::SlsUnknown
                                            | kiapi::common::types::StrokeLineStyle::SlsDefault
                                            | kiapi::common::types::StrokeLineStyle::SlsSolid
                                    ) {
                                        stroke.style =
                                            kiapi::common::types::StrokeLineStyle::SlsSolid as i32;
                                    }
                                    stroke.color = None;
                                }
                                if let Some(
                                    kiapi::common::types::graphic_shape::Geometry::Polygon(polyset),
                                ) = graphic.geometry.as_mut()
                                {
                                    normalize_polyset(polyset);
                                }
                                if let Some(
                                    kiapi::common::types::graphic_shape::Geometry::Rectangle(
                                        rectangle,
                                    ),
                                ) = graphic.geometry.as_mut()
                                {
                                    if rectangle
                                        .corner_radius
                                        .as_ref()
                                        .is_some_and(|radius| radius.value_nm == 0)
                                    {
                                        rectangle.corner_radius = None;
                                    }
                                    sort_corners(rectangle);
                                }
                            }
                            shape.encode_to_vec()
                        },
                    ),
                )
            } else if item.type_url.ends_with("BoardText") {
                Some(
                    kiapi::board::types::BoardText::decode(item.value.as_slice()).map(
                        |mut text| {
                            text.id = None;
                            text.parent = None;
                            normalize_board_text_angle(&mut text);
                            text.encode_to_vec()
                        },
                    ),
                )
            } else if item.type_url.ends_with("ReferencePoint") {
                // A fab-layer drawing aid like the shapes, so it counts as
                // `graphics` (#283).
                Some(
                    kiapi::board::types::ReferencePoint::decode(item.value.as_slice()).map(
                        |mut point| {
                            point.id = None;
                            point.parent = None;
                            point.locked = kiapi::common::types::LockedState::LsUnlocked as i32;
                            point.encode_to_vec()
                        },
                    ),
                )
            } else {
                None
            }
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    graphics.sort();
    Ok(graphics)
}

/// `degrees` in [0°, `period`). `rem_euclid` alone rounds a tiny negative angle
/// up to `period`.
pub(super) fn degrees_modulo(degrees: f64, period: f64) -> f64 {
    let degrees = degrees.rem_euclid(period);
    if degrees >= period { 0.0 } else { degrees }
}

/// `degrees` in [0°, 180°).
pub(super) fn degrees_in_half_turn(degrees: f64) -> f64 {
    degrees_modulo(degrees, 180.0)
}

/// Fold a text's angle for comparison: modulo 180° when `keep_upright` is set
/// (KiCad draws keep-upright text the same at θ and θ + 180° and can store
/// either depending on flip direction, #319), modulo 360° otherwise.
///
/// A keep-upright text turned by 180° also swaps both justifications, as
/// KiCad's `PCB_TEXT::KeepUpright` does when `FOOTPRINT::Rotate` (and so a
/// left-right flip) leaves it at 180° or more: `right bottom` at 270° draws as
/// `left top` at 90°.
pub(super) fn normalize_board_text_angle(board_text: &mut kiapi::board::types::BoardText) {
    use kiapi::common::types::{HorizontalAlignment, VerticalAlignment};

    let Some(attributes) = board_text
        .text
        .as_mut()
        .and_then(|text| text.attributes.as_mut())
    else {
        return;
    };
    let degrees = attributes.angle.map_or(0.0, |angle| angle.value_degrees);
    let normalized = if attributes.keep_upright {
        if within_a_turn(degrees) >= 180.0 {
            attributes.horizontal_alignment = match attributes.horizontal_alignment() {
                HorizontalAlignment::HaLeft => HorizontalAlignment::HaRight,
                HorizontalAlignment::HaRight => HorizontalAlignment::HaLeft,
                other => other,
            } as i32;
            attributes.vertical_alignment = match attributes.vertical_alignment() {
                VerticalAlignment::VaTop => VerticalAlignment::VaBottom,
                VerticalAlignment::VaBottom => VerticalAlignment::VaTop,
                other => other,
            } as i32;
        }
        degrees_in_half_turn(degrees)
    } else {
        within_a_turn(degrees)
    };
    attributes.angle = Some(kiapi::common::types::Angle {
        value_degrees: normalized,
    });
}

pub(super) fn normalized_field_for_compare(
    field: &kiapi::board::types::Field,
) -> kiapi::board::types::Field {
    let mut normalized = field.clone();
    if let Some(text) = normalized.text.as_mut() {
        normalize_board_text_angle(text);
    }
    normalized
}

/// The form a graphic's or a custom pad primitive's polygon is compared in,
/// as KiCad's library parity check compares it (`shapeNeedsUpdate` and
/// `primitiveNeedsUpdate`, `pcbnew/drc/drc_test_provider_library_parity.cpp`):
/// first `TotalVertices()`, which counts a repeated closing point, then each
/// outline with `SHAPE_LINE_CHAIN::CompareGeometry( .., true, .. )`, which
/// does not care where the loop starts. So a loop that lost its repeated
/// closing point differs from one that has it (#1288), and two loops that
/// repeat their first point at different starts do not.
pub(super) fn normalize_polyset(polyset: &mut kiapi::common::types::PolySet) {
    normalize_polyset_with(polyset, true);
}

/// As [`normalize_polyset`], but a repeated closing point does not count: a
/// footprint zone is sent closed, so KiCad drops the point (see
/// [`normalize_polyline`]).
pub(super) fn normalize_zone_polyset(polyset: &mut kiapi::common::types::PolySet) {
    normalize_polyset_with(polyset, false);
}

fn normalize_polyset_with(polyset: &mut kiapi::common::types::PolySet, count_repeat: bool) {
    for polygon in &mut polyset.polygons {
        if let Some(outline) = polygon.outline.as_mut() {
            normalize_polyline(outline, count_repeat);
        }
        for hole in &mut polygon.holes {
            normalize_polyline(hole, count_repeat);
        }
        polygon.holes.sort_by_key(prost::Message::encode_to_vec);
    }
    polyset.polygons.sort_by_key(prost::Message::encode_to_vec);
}

/// A loop in one canonical form: closed, its least rotation in either
/// direction, and, when `count_repeat` and its last node repeated its first,
/// that canonical first node once more at the end.
pub(super) fn normalize_polyline(
    polyline: &mut kiapi::common::types::PolyLine,
    count_repeat: bool,
) {
    let repeats_first = polyline.nodes.len() > 1 && polyline.nodes.first() == polyline.nodes.last();
    // An open outline whose last node repeats its first is the same loop:
    // `board_polygon` sends a closed outline that way so KiCad keeps the
    // point (#949), and KiCad holds it open until the board is reloaded.
    if !polyline.closed && !repeats_first {
        return;
    }
    polyline.closed = true;
    // KiCad keeps the repeated node when it loads the loop from a file or
    // receives it open, and drops it when it receives the loop closed
    // (`SHAPE_LINE_CHAIN::SetClosed`). It is taken off to find the rotation
    // and put back after it.
    if repeats_first {
        polyline.nodes.pop();
    }
    canonical_rotation(polyline);
    if repeats_first && count_repeat {
        let first = polyline.nodes[0];
        polyline.nodes.push(first);
    }
}

/// Rotate and, if that is less, reverse `polyline`'s nodes to the least
/// sequence of [`node_key`]s, so a loop compares equal wherever it starts and
/// whichever way it runs.
///
/// Linear in the node count (#1260): [`least_rotation`] finds the start in
/// each direction without building the 2·n candidates.
pub(super) fn canonical_rotation(polyline: &mut kiapi::common::types::PolyLine) {
    let n = polyline.nodes.len();
    if n < 2 {
        return;
    }
    let forward = polyline.nodes.iter().map(node_key).collect::<Vec<_>>();
    let backward = forward.iter().rev().copied().collect::<Vec<_>>();
    let forward_start = least_rotation(&forward);
    let backward_start = least_rotation(&backward);
    let rotated = |keys: &[NodeKey], start: usize| {
        let (head, tail) = keys.split_at(start);
        tail.iter().chain(head).copied().collect::<Vec<_>>()
    };
    if rotated(&backward, backward_start) < rotated(&forward, forward_start) {
        polyline.nodes.reverse();
        polyline.nodes.rotate_left(backward_start);
    } else {
        polyline.nodes.rotate_left(forward_start);
    }
}

/// A node's place in the canonical order: a node without geometry, then a
/// point, then an arc, each by its coordinates in nm, a missing one first. Every field of the node is in the
/// key, so two nodes have equal keys only when they are equal, and the least
/// rotation by key gives one form to every rotation and reversal of a loop
/// and to nothing else.
type NodeKey = (u8, [Option<(i64, i64)>; 3]);

fn node_key(node: &kiapi::common::types::PolyLineNode) -> NodeKey {
    let xy = |point: &Option<Vector2>| point.as_ref().map(|point| (point.x_nm, point.y_nm));
    match &node.geometry {
        None => (0, [None; 3]),
        Some(poly_line_node::Geometry::Point(point)) => {
            (1, [Some((point.x_nm, point.y_nm)), None, None])
        }
        Some(poly_line_node::Geometry::Arc(arc)) => {
            (2, [xy(&arc.start), xy(&arc.mid), xy(&arc.end)])
        }
    }
}

/// The start of the lexicographically least rotation of `keys`, in O(n)
/// comparisons: the two-candidate scan for the minimum cyclic shift. A run
/// of `k` equal keys from candidates `i` and `j` that ends with `keys` at
/// `i + k` greater rules out every start from `i` to `i + k`, since each of
/// them is beaten by the start the same distance after `j`.
fn least_rotation<T: Ord>(keys: &[T]) -> usize {
    let n = keys.len();
    let (mut i, mut j, mut k) = (0, 1, 0);
    while i < n && j < n && k < n {
        match keys[(i + k) % n].cmp(&keys[(j + k) % n]) {
            std::cmp::Ordering::Equal => {
                k += 1;
                continue;
            }
            std::cmp::Ordering::Greater => i += k + 1,
            std::cmp::Ordering::Less => j += k + 1,
        }
        if i == j {
            j += 1;
        }
        k = 0;
    }
    i.min(j)
}

pub(super) fn library_owned_attributes(
    attributes: Option<&kiapi::board::types::FootprintAttributes>,
) -> Option<(bool, bool, bool, bool, i32, bool)> {
    attributes.map(|attributes| {
        let mounting_style = match attributes.mounting_style() {
            kiapi::board::types::FootprintMountingStyle::FmsUnknown
            | kiapi::board::types::FootprintMountingStyle::FmsUnspecified => {
                kiapi::board::types::FootprintMountingStyle::FmsUnspecified as i32
            }
            style => style as i32,
        };
        (
            attributes.exclude_from_position_files,
            attributes.exclude_from_bill_of_materials,
            attributes.exempt_from_courtyard_requirement,
            attributes.allow_soldermask_bridges,
            mounting_style,
            attributes.not_in_schematic,
        )
    })
}

/// A footprint's clearance and margin overrides as KiCad reads them
/// (`FOOTPRINT::Deserialize`, 10.0.8): none, an unknown zone connection and
/// settings without a margin all mean inherited. `expose_copper` has no
/// meaning for a footprint.
pub(super) fn normalized_overrides(
    overrides: Option<&kiapi::board::types::FootprintDesignRuleOverrides>,
) -> kiapi::board::types::FootprintDesignRuleOverrides {
    use kiapi::board::types::ZoneConnectionStyle;
    let mut overrides = overrides.copied().unwrap_or_default();
    if overrides.zone_connection == ZoneConnectionStyle::ZcsUnknown as i32 {
        overrides.zone_connection = ZoneConnectionStyle::ZcsInherited as i32;
    }
    overrides.solder_mask = overrides
        .solder_mask
        .and_then(|mask| mask.solder_mask_margin)
        .map(|margin| kiapi::board::types::SolderMaskOverrides {
            solder_mask_margin: Some(margin),
            ..Default::default()
        });
    overrides.solder_paste = overrides.solder_paste.filter(|paste| {
        paste.solder_paste_margin.is_some() || paste.solder_paste_margin_ratio.is_some()
    });
    overrides
}

pub(super) fn normalized_private_layers(layers: &[i32]) -> Vec<i32> {
    let mut normalized = layers.to_vec();
    normalized.sort_unstable();
    normalized.dedup();
    normalized
}
