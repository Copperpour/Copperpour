//! Serialize the Rust DSN and its routing manifest.

use super::board::{rule_area_inventory, zone_inventory};
use super::outline::{Boundary, closed_outline};
use super::{
    CopperZoneModel, DSN_RESOLUTION, DsnPinNames, ExportRefusal, FootprintModel, LockedRouting,
    MANIFEST_SCHEMA_VERSION, Manifest, ManifestComponent, ManifestHole, ManifestLayer, ManifestNet,
    ManifestNonCopperPad, ManifestPadstack, ManifestPin, NM_PER_UM, PadShape, PadstackKey,
    RuleAreaModel, RuleKey, Side, SupportedProfile, class_name, rounded_um, unrouted_class_name,
};
use anyhow::{Context, Result, bail};
use specctra::read::{ListTokenizer, ReadDsn};
use specctra::structure as dsn;
use specctra::write::{ListWriter, WriteSes};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufReader, Cursor};
use std::path::Path;

fn dsn_closed_polygon(layer: &str, outline: &[(i64, i64)]) -> dsn::Polygon {
    dsn::Polygon {
        layer: layer.to_string(),
        width: 0.0,
        // Closed, as KiCad writes it.
        coords: closed_outline(outline)
            .into_iter()
            .map(|(x, y)| dsn::Point {
                x: x as f64,
                y: y as f64,
            })
            .collect(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_pcb(
    board_path: &Path,
    copper_layers: &[String],
    power_layers: &BTreeSet<String>,
    board: &Boundary,
    footprints: &[FootprintModel],
    net_pins: &BTreeMap<String, Vec<String>>,
    class_nets: &BTreeMap<RuleKey, Vec<String>>,
    unrouted_nets: &BTreeSet<String>,
    padstack_names: &BTreeMap<PadstackKey, String>,
    via_names: &BTreeMap<RuleKey, String>,
    locked_routing: &LockedRouting,
    zones: &[CopperZoneModel],
    rule_areas: &[RuleAreaModel],
    hole_clearance_um: i64,
) -> Result<dsn::Pcb> {
    let default_rule = class_nets
        .keys()
        .next()
        .context("routing model has no rule class")?;
    let layers = copper_layers
        .iter()
        .enumerate()
        .map(|(index, name)| dsn::Layer {
            name: name.clone(),
            r#type: if power_layers.contains(name) {
                "power"
            } else {
                "signal"
            }
            .to_string(),
            property: Some(dsn::Property { index }),
        })
        .collect();
    let boundary = dsn::Boundary::Path(dsn::Path {
        layer: "pcb".to_string(),
        width: 0.0,
        coords: board
            .outline
            .iter()
            .map(|(x, y)| dsn::Point {
                x: *x as f64,
                y: *y as f64,
            })
            .collect(),
    });

    let components = footprints
        .iter()
        .map(|footprint| dsn::Component {
            name: footprint.image_name.clone(),
            places: vec![dsn::Place {
                name: footprint.reference.clone(),
                x: footprint.x_um as f64,
                y: footprint.y_um as f64,
                side: footprint.side.name().to_string(),
                rotation: footprint.rotation_degrees,
                PN: None,
            }],
        })
        .collect();
    let images = footprints
        .iter()
        .map(|footprint| dsn::Image {
            name: footprint.image_name.clone(),
            outlines: Vec::new(),
            pins: footprint
                .pads
                .iter()
                .map(|pad| dsn::Pin {
                    name: padstack_names[&pad.padstack].clone(),
                    rotate: (pad.rotation_degrees != 0.0).then_some(pad.rotation_degrees),
                    id: pad.pin.clone(),
                    x: pad.x_um,
                    y: pad.y_um,
                })
                .collect(),
            // `(keepout "" (circle signal <diameter> <x> <y>))` on every
            // signal layer. KiCad's own Specctra export writes the drill
            // grown by twice the board's minimum hole clearance, one circle
            // per copper layer; `signal` names the same layers. A slot is
            // the same grown by that clearance, as a `path` of its width
            // between its two centres, the form of an oval pad's copper.
            keepouts: dsn::Keepouts(
                footprint
                    .holes
                    .iter()
                    .map(|hole| dsn::Keepout {
                        kind: dsn::KeepoutKind::Normal,
                        id_: String::new(),
                        sequence_number: None,
                        shape: match hole.slot_ends() {
                            Some(ends) => dsn::Shape::Path(dsn::Path {
                                layer: "signal".to_string(),
                                width: (hole.drill_um + 2 * hole_clearance_um) as f64,
                                coords: ends.map(|(x, y)| dsn::Point { x, y }).to_vec(),
                            }),
                            None => dsn::Shape::Circle(dsn::Circle {
                                layer: "signal".to_string(),
                                diameter: (hole.drill_um + 2 * hole_clearance_um) as f64,
                                offset: Some(dsn::Point {
                                    x: hole.x_um,
                                    y: hole.y_um,
                                }),
                            }),
                        },
                        rule: None,
                    })
                    .collect(),
            ),
        })
        .collect();

    let mut padstacks = padstack_names
        .iter()
        .map(|(key, name)| padstack(name, key))
        .collect::<Vec<_>>();
    padstacks.extend(
        via_names
            .iter()
            .map(|(rule, name)| via_padstack(name, rule.via_diameter_nm, copper_layers)),
    );

    let nets = net_pins
        .iter()
        .map(|(name, pins)| dsn::NetPinAssignments {
            name: name.clone(),
            pins: Some(dsn::Pins {
                names: pins.clone(),
            }),
        })
        .collect();
    // A net left out of routing keeps its pins, so its locked copper stays
    // joined through its pads, but moves to its rule group's unrouted class:
    // the same rules, under a name route_specctra_dsn tells Freerouting to
    // ignore (#1654). A class left with no net is not written.
    let classes = class_nets
        .iter()
        .enumerate()
        .flat_map(|(index, (rule, nets))| {
            let (unrouted, routed): (Vec<String>, Vec<String>) = nets
                .iter()
                .cloned()
                .partition(|net| unrouted_nets.contains(net));
            [
                (class_name(index), routed),
                (unrouted_class_name(index), unrouted),
            ]
            .into_iter()
            .filter(|(_, nets)| !nets.is_empty())
            .map(move |(name, nets)| dsn::Class {
                name,
                nets,
                circuit: dsn::Circuit {
                    use_via: via_names[rule].clone(),
                },
                rule: dsn::Rule {
                    width: dsn_um(rule.track_width_nm),
                    clearances: vec![dsn::Clearance {
                        value: dsn_um(rule.clearance_nm),
                        r#type: None,
                    }],
                },
            })
        })
        .collect();

    let net_rules = class_nets
        .iter()
        .flat_map(|(rule, nets)| nets.iter().map(move |net| (net, rule)))
        .collect::<BTreeMap<_, _>>();
    let wires = locked_routing
        .tracks
        .iter()
        .map(|track| {
            if !net_rules.contains_key(&track.net) {
                bail!(ExportRefusal::Profile(format!(
                    "locked track uses unknown routing net '{}'",
                    track.net
                )));
            }
            Ok(dsn::Wire {
                path: dsn::Path {
                    layer: track.layer.clone(),
                    width: kicad_text(track.width_nm as f64 / NM_PER_UM),
                    coords: [track.start_nm, track.end_nm]
                        .map(|point| {
                            let (x, y) = point_text(point);
                            dsn::Point { x, y }
                        })
                        .to_vec(),
                },
                net: track.net.clone(),
                r#type: "fix".to_string(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    // A locked via of another size than its class's via gets a padstack of its own size and
    // drill, as KiCad's exporter registers one per size and drill
    // (`specctra_export.cpp:1641-1666` at 10.0.8). Only the wiring names it: Freerouting
    // writes the structure's and the classes' vias to the session's `library_out`
    // (`Network.java:1502-1544`, `SesWriter.java:236-245` at v2.6.0) and leaves a `fix` via
    // out of its routes (`SesWriter.java:325-327`), so the via list and the manifest keep the
    // classes' vias alone.
    let locked_via_names = locked_routing
        .vias
        .iter()
        .filter_map(|via| {
            let rule = net_rules.get(&via.net)?;
            ((via.diameter_nm, via.drill_nm) != (rule.via_diameter_nm, rule.via_drill_nm))
                .then_some((via.diameter_nm, via.drill_nm))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .enumerate()
        .map(|(index, size)| (size, format!("copperpour_locked_via_{:04}", index + 1)))
        .collect::<BTreeMap<_, _>>();
    padstacks.extend(
        locked_via_names
            .iter()
            .map(|(&(diameter_nm, _), name)| via_padstack(name, diameter_nm, copper_layers)),
    );
    padstacks.sort_by(|left, right| left.name.cmp(&right.name));
    let fixed_vias = locked_routing
        .vias
        .iter()
        .map(|via| {
            let rule = net_rules.get(&via.net).with_context(|| {
                ExportRefusal::Profile(format!("locked via uses unknown routing net '{}'", via.net))
            })?;
            let size = (via.diameter_nm, via.drill_nm);
            let name = if size == (rule.via_diameter_nm, rule.via_drill_nm) {
                &via_names[*rule]
            } else {
                &locked_via_names[&size]
            };
            let (x, y) = point_text(via.at_nm);
            Ok(dsn::Via {
                name: name.clone(),
                x,
                y,
                net: via.net.clone(),
                r#type: Some("fix".to_string()),
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(dsn::Pcb {
        name: board_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("board.kicad_pcb")
            .to_string(),
        parser: Some(dsn::Parser {
            string_quote: Some('"'),
            space_in_quoted_tokens: Some(true),
            host_cad: Some("Copperpour".to_string()),
            host_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        }),
        resolution: dsn::Resolution {
            unit: "um".to_string(),
            value: DSN_RESOLUTION,
        },
        unit: Some("um".to_string()),
        structure: dsn::Structure {
            layers,
            boundary,
            place_boundary: None,
            planes: zones
                .iter()
                .flat_map(|zone| {
                    zone.layers.iter().map(|layer| dsn::Plane {
                        net: zone.net.clone(),
                        polygon: dsn_closed_polygon(layer, &zone.outline),
                    })
                })
                .collect(),
            // KiCad writes each hole of its boundary as a keep-out on every signal layer,
            // before the rule areas: `fillBOUNDARY` writes the holes
            // (`specctra_export.cpp:1040-1061`), called at `:1167`, and the rule areas
            // follow (`:1311-1339`).
            keepouts: dsn::Keepouts(
                board
                    .holes
                    .iter()
                    .map(|hole| dsn::Keepout {
                        kind: dsn::KeepoutKind::Normal,
                        id_: String::new(),
                        sequence_number: None,
                        shape: dsn::Shape::Polygon(dsn_closed_polygon("signal", hole)),
                        rule: None,
                    })
                    .chain(
                        rule_areas
                            .iter()
                            .filter_map(|area| area.kind.dsn_kind().map(|kind| (area, kind)))
                            .flat_map(|(area, kind)| {
                                area.layers.iter().map(move |layer| dsn::Keepout {
                                    kind: kind.clone(),
                                    id_: String::new(),
                                    sequence_number: None,
                                    shape: dsn::Shape::Polygon(dsn_closed_polygon(
                                        layer,
                                        &area.outline,
                                    )),
                                    rule: None,
                                })
                            }),
                    )
                    .collect(),
            ),
            via: dsn::ViaNames {
                names: via_names.values().cloned().collect(),
            },
            grids: Vec::new(),
            rules: vec![dsn::StructureRule {
                width: Some(dsn_um(default_rule.track_width_nm)),
                clearances: vec![dsn::Clearance {
                    value: dsn_um(default_rule.clearance_nm),
                    r#type: None,
                }],
            }],
        },
        placement: dsn::Placement { components },
        library: dsn::Library { images, padstacks },
        network: dsn::Network { nets, classes },
        wiring: dsn::Wiring {
            wires,
            vias: fixed_vias,
        },
    })
}

/// A coordinate as KiCad's Specctra writer prints it, `%.6g` (six significant figures;
/// `RECTANGLE::Format`, `PATH::Format` and `CIRCLE::Format`, specctra.h:467-478, :610-636,
/// :746-749), read back. A sum with
/// an offset can differ from it in the last bit or print as 17 digits.
pub(crate) fn kicad_text(value: f64) -> f64 {
    format!("{value:.5e}").parse().unwrap_or(value) + 0.0
}

/// A point in nanometres as KiCad's Specctra writer prints it, in micrometres.
pub(crate) fn point_text((x_nm, y_nm): (i64, i64)) -> (f64, f64) {
    (
        kicad_text(x_nm as f64 / NM_PER_UM),
        kicad_text(y_nm as f64 / NM_PER_UM),
    )
}

/// A padstack's copper offset in DSN micrometres, as KiCad's exporter computes it.
pub(super) fn offset_um(key: &PadstackKey) -> (f64, f64) {
    (
        key.offset_x_nm as f64 / NM_PER_UM,
        key.offset_y_nm as f64 / NM_PER_UM,
    )
}

/// A pad's size in DSN micrometres, fraction kept.
pub(super) fn size_um(key: &PadstackKey) -> (f64, f64) {
    (
        key.size_x_nm as f64 / NM_PER_UM,
        key.size_y_nm as f64 / NM_PER_UM,
    )
}

fn padstack(name: &str, key: &PadstackKey) -> dsn::Padstack {
    let (offset_x, offset_y) = offset_um(key);
    let (size_x, size_y) = size_um(key);
    let shapes = key
        .layers
        .iter()
        .map(|layer| match key.shape {
            PadShape::Circle => dsn::Shape::Circle(dsn::Circle {
                layer: layer.clone(),
                diameter: kicad_text(size_x),
                offset: (key.offset_x_nm != 0 || key.offset_y_nm != 0).then_some(dsn::Point {
                    x: kicad_text(offset_x),
                    y: kicad_text(offset_y),
                }),
            }),
            PadShape::Rect => dsn::Shape::Rect(dsn::Rect {
                layer: layer.clone(),
                x1: kicad_text(-size_x / 2.0 + offset_x),
                y1: kicad_text(-size_y / 2.0 + offset_y),
                x2: kicad_text(size_x / 2.0 + offset_x),
                y2: kicad_text(size_y / 2.0 + offset_y),
            }),
            PadShape::Oval => dsn::Shape::Path(dsn::Path {
                layer: layer.clone(),
                width: kicad_text(size_x.min(size_y)),
                coords: oval_spine(size_x, size_y)
                    .into_iter()
                    .map(|(x, y)| dsn::Point {
                        x: kicad_text(x + offset_x),
                        y: kicad_text(y + offset_y),
                    })
                    .collect(),
            }),
            // Specctra has no rounded rectangle, so KiCad writes a polygon too.
            PadShape::RoundRect => dsn::Shape::Polygon(dsn::Polygon {
                layer: layer.clone(),
                width: 0.0,
                coords: roundrect_outline(
                    size_x,
                    size_y,
                    key.corner_radius_nm.unwrap_or(0) as f64 / NM_PER_UM,
                )
                .into_iter()
                .map(|(x, y)| dsn::Point {
                    x: kicad_text(x + offset_x),
                    y: kicad_text(y + offset_y),
                })
                .collect(),
            }),
            PadShape::Custom => unreachable!("export_rust refuses a custom pad before writing"),
        })
        .collect();
    dsn::Padstack {
        name: name.to_string(),
        shapes,
        attach: Some(false),
    }
}

/// A through via's padstack: a circle of its diameter on every copper layer.
fn via_padstack(name: &str, diameter_nm: i64, copper_layers: &[String]) -> dsn::Padstack {
    dsn::Padstack {
        name: name.to_string(),
        shapes: copper_layers
            .iter()
            .map(|layer| {
                dsn::Shape::Circle(dsn::Circle {
                    layer: layer.clone(),
                    diameter: kicad_text(diameter_nm as f64 / NM_PER_UM),
                    offset: None,
                })
            })
            .collect(),
        attach: Some(false),
    }
}

/// An oval pad's spine, as KiCad's Specctra export writes it: the segment a
/// round pen of the shorter side's width sweeps to cover the pad, along the
/// longer axis and centred on the pad; zero length for an equal-sided one.
pub(super) fn oval_spine(size_x: f64, size_y: f64) -> [(f64, f64); 2] {
    let half = (size_x - size_y).abs() / 2.0;
    if size_y > size_x {
        [(0.0, -half), (0.0, half)]
    } else if size_x > size_y {
        [(-half, 0.0), (half, 0.0)]
    } else {
        [(0.0, 0.0), (0.0, 0.0)]
    }
}

/// Furthest a rounded corner's straight edges may stand outside its arc.
const ROUNDRECT_MAX_ERROR_UM: f64 = 1.0;

/// A closed, counter-clockwise outline of a rounded rectangle centred on the
/// origin. Each corner's edges are tangent to its arc, so the outline encloses
/// it and stands at most `ROUNDRECT_MAX_ERROR_UM` outside, before rounding to
/// the DSN's 0.1 um resolution.
pub(super) fn roundrect_outline(size_x: f64, size_y: f64, radius: f64) -> Vec<(f64, f64)> {
    use std::f64::consts::FRAC_PI_2;
    let half_x = size_x / 2.0 - radius;
    let half_y = size_y / 2.0 - radius;
    let segments = if radius == 0.0 {
        1
    } else {
        let max_half_step = (radius / (radius + ROUNDRECT_MAX_ERROR_UM)).acos();
        (FRAC_PI_2 / (2.0 * max_half_step)).ceil() as usize
    };
    let step = FRAC_PI_2 / segments as f64;
    let reach = radius / (step / 2.0).cos();
    let resolution = f64::from(DSN_RESOLUTION);
    // `+ 0.0` writes -0 as 0.
    let snap = |value: f64| (value * resolution).round() / resolution + 0.0;
    let mut points = Vec::new();
    for (quadrant, (centre_x, centre_y)) in [
        (half_x, half_y),
        (-half_x, half_y),
        (-half_x, -half_y),
        (half_x, -half_y),
    ]
    .into_iter()
    .enumerate()
    {
        for segment in 0..segments {
            let angle = quadrant as f64 * FRAC_PI_2 + (segment as f64 + 0.5) * step;
            points.push((
                snap(centre_x + reach * angle.cos()),
                snap(centre_y + reach * angle.sin()),
            ));
        }
    }
    points.dedup();
    points.push(points[0]);
    points
}

/// Nanometres as DSN micrometres, fraction kept: 152400 is 152.4.
fn dsn_um(value_nm: i64) -> f32 {
    (value_nm as f64 / NM_PER_UM) as f32
}

pub(super) fn serialize_and_validate(pcb: dsn::Pcb) -> Result<String> {
    let file = dsn::DsnFile { pcb };
    let mut bytes = Vec::new();
    {
        let mut writer = ListWriter::new(&mut bytes);
        file.write_dsn(&mut writer)
            .context("serialize Specctra DSN")?;
    }
    let mut text = String::from_utf8(bytes).context("Specctra writer emitted non-UTF-8")?;
    if text.starts_with('\n') {
        text.remove(0);
    }
    text.push('\n');

    let cursor = Cursor::new(text.as_bytes());
    let mut tokenizer = ListTokenizer::new(BufReader::new(cursor));
    dsn::DsnFile::read_dsn(&mut tokenizer)
        .map_err(|error| anyhow::anyhow!("generated DSN failed parser round-trip: {error}"))?;
    Ok(text)
}

/// The sides the board's footprints sit on, derived from them: `front`,
/// `back`, or `both`, the words `export_position_file` uses.
pub(super) fn component_side(footprints: &[FootprintModel]) -> &'static str {
    let front = footprints
        .iter()
        .any(|footprint| footprint.side == Side::Front);
    let back = footprints
        .iter()
        .any(|footprint| footprint.side == Side::Back);
    match (front, back) {
        (true, true) => "both",
        (false, true) => "back",
        _ => "front",
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_manifest(
    board_path: &Path,
    source_sha256: &str,
    copper_layers: &[String],
    footprints: &[FootprintModel],
    net_pins: &BTreeMap<String, Vec<String>>,
    net_classes: &BTreeMap<String, String>,
    unrouted_nets: &BTreeSet<String>,
    padstack_names: &BTreeMap<PadstackKey, String>,
    via_names: &BTreeMap<RuleKey, String>,
    locked_routing: &LockedRouting,
    zones: &[CopperZoneModel],
    rule_areas: &[RuleAreaModel],
    outline: &str,
) -> Result<String> {
    let components = footprints
        .iter()
        .map(|footprint| ManifestComponent {
            reference: footprint.reference.clone(),
            kiid: footprint.kiid.clone(),
            image_name: footprint.image_name.clone(),
            x_um: footprint.x_um,
            y_um: footprint.y_um,
            rotation_degrees: footprint.rotation_degrees,
            side: footprint.side.name().to_string(),
            pads: footprint
                .pads
                .iter()
                .map(|pad| ManifestPin {
                    pad_number: pad.number.clone(),
                    pad_uuid: Some(pad.uuid.clone()),
                    dsn_pin: format!("{}-{}", footprint.reference, pad.pin),
                    net: pad.net.clone(),
                    padstack_name: padstack_names[&pad.padstack].clone(),
                    drill_um: pad.drill_um,
                })
                .collect(),
            non_copper_pads: footprint
                .non_copper_pads
                .iter()
                .map(|pad| ManifestNonCopperPad {
                    pad_number: pad.number.clone(),
                    pad_uuid: pad.uuid.clone(),
                    layers: pad.layers.clone(),
                })
                .collect(),
            holes: footprint
                .holes
                .iter()
                .map(|hole| {
                    let (x_nm, y_nm) = hole.position_nm();
                    ManifestHole {
                        pad_number: hole.number.clone(),
                        pad_uuid: hole.uuid.clone(),
                        x_nm,
                        y_nm,
                        drill_um: hole.drill_um,
                        drill_length_um: hole.slot.as_ref().map(|slot| slot.length_um),
                        drill_direction_degrees: hole
                            .slot
                            .as_ref()
                            .map(|slot| slot.direction_mdeg() as f64 / 1_000.0),
                    }
                })
                .collect(),
        })
        .collect();
    let nets = net_pins
        .iter()
        .map(|(name, pins)| ManifestNet {
            name: name.clone(),
            pins: pins.clone(),
            class_name: net_classes[name].clone(),
        })
        .collect();
    let mut padstacks = padstack_names
        .iter()
        .map(|(key, name)| ManifestPadstack {
            name: name.clone(),
            purpose: "pad".to_string(),
            shape: key.shape,
            layers: key.layers.clone(),
            size_x_um: rounded_um(key.size_x_nm),
            size_y_um: rounded_um(key.size_y_nm),
            corner_radius_um: key.corner_radius_nm.map(|radius| radius / 1_000),
            offset_x_nm: (key.offset_x_nm != 0 || key.offset_y_nm != 0).then_some(key.offset_x_nm),
            offset_y_nm: (key.offset_x_nm != 0 || key.offset_y_nm != 0).then_some(key.offset_y_nm),
            drill_um: None,
            size_nm: None,
            drill_nm: None,
        })
        .collect::<Vec<_>>();
    padstacks.extend(via_names.iter().map(|(rule, name)| ManifestPadstack {
        name: name.clone(),
        purpose: "via".to_string(),
        shape: PadShape::Circle,
        layers: copper_layers.to_vec(),
        size_x_um: rounded_um(rule.via_diameter_nm),
        size_y_um: rounded_um(rule.via_diameter_nm),
        corner_radius_um: None,
        offset_x_nm: None,
        offset_y_nm: None,
        drill_um: Some(rounded_um(rule.via_drill_nm)),
        size_nm: Some(rule.via_diameter_nm),
        drill_nm: Some(rule.via_drill_nm),
    }));
    padstacks.sort_by(|left, right| left.name.cmp(&right.name));

    serde_json::to_string_pretty(&Manifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        board_path: board_path.display().to_string(),
        source_sha256: source_sha256.to_string(),
        coordinate_unit: "um".to_string(),
        resolution: DSN_RESOLUTION as u32,
        supported_profile: SupportedProfile {
            copper_layers: u32::try_from(copper_layers.len())
                .context("copper layer count does not fit the manifest")?,
            component_side: component_side(footprints).to_string(),
            pad_shapes: ["circle", "rect", "roundrect", "oval"]
                .into_iter()
                // Only an adopted native DSN carries custom pads (#1465).
                .chain(
                    padstack_names
                        .keys()
                        .any(|key| key.shape == PadShape::Custom)
                        .then_some("custom"),
                )
                .map(String::from)
                .collect(),
            existing_routing: !locked_routing.tracks.is_empty() || !locked_routing.vias.is_empty(),
            locked_track_count: locked_routing.tracks.len(),
            locked_via_count: locked_routing.vias.len(),
            copper_zones: !zones.is_empty(),
            rule_areas: !rule_areas.is_empty(),
            custom_rules: false,
            outline: outline.to_string(),
        },
        layers: copper_layers
            .iter()
            .enumerate()
            .map(|(index, layer)| ManifestLayer {
                kicad_name: layer.clone(),
                dsn_name: layer.clone(),
                index,
            })
            .collect(),
        components,
        nets,
        padstacks,
        zones: zone_inventory(zones),
        rule_areas: rule_area_inventory(rule_areas),
        dsn_pin_names: DsnPinNames::Copperpour,
        unrouted_nets: unrouted_nets.iter().cloned().collect(),
    })
    .context("serialize routing manifest")
}
